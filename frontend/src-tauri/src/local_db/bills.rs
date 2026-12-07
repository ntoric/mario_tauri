//! Native GST billing for offline use.
//!
//! A bill is computed with the ported GST engine (`gst.rs`, verified against
//! the cloud's golden fixtures) and numbered from an invoice block this
//! device reserved from the store's cloud series while online. The issued
//! bill is final: it is pushed with its number and amounts, and the cloud
//! checks the number belongs to this device's block before storing it.

use rusqlite::{params, Connection, OptionalExtension, Transaction};
use serde::Deserialize;
use serde_json::{json, Map, Value};

use super::catalog::enqueue;
use super::gst::{self, Buyer, ComputeResult, Input, LineInput, StoreProfile};
use super::orders::{self, OrderInput};

pub const E_BILL: &str = "bill";

/// Error text the UI/sync layer recognises: no reserved invoice numbers.
pub const NO_INVOICE_NUMBERS: &str = "NO_INVOICE_NUMBERS";

fn e(err: rusqlite::Error) -> String {
    err.to_string()
}

#[derive(Debug, Default, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct BillOptions {
    pub payment_method: Option<String>,
    pub customer_name: Option<String>,
    pub customer_mobile: Option<String>,
    pub discount: Option<f64>,
    pub buyer_gstin: Option<String>,
    pub buyer_name: Option<String>,
    pub buyer_address: Option<String>,
    pub buyer_state_code: Option<String>,
}

// ------------------------------------------------------- invoice blocks

/// Numbers still available in this store's blocks for `fy`.
pub fn remaining_numbers(conn: &Connection, store_id: &str, fy: &str) -> rusqlite::Result<i64> {
    conn.query_row(
        "SELECT COALESCE(SUM(end_seq - next_seq + 1), 0) FROM invoice_blocks WHERE store_id = ?1 AND fy = ?2 AND next_seq <= end_seq",
        params![store_id, fy],
        |r| r.get(0),
    )
}

/// Record a block reserved from the cloud (`{id, fy, prefix, startSeq, endSeq}`).
pub fn add_block(conn: &Connection, store_id: &str, b: &Value) -> rusqlite::Result<()> {
    let s = |k: &str| b.get(k).and_then(Value::as_str).unwrap_or_default().to_string();
    let n = |k: &str| b.get(k).and_then(Value::as_i64).unwrap_or(0);
    conn.execute(
        "INSERT OR IGNORE INTO invoice_blocks (id, store_id, fy, prefix, start_seq, end_seq, next_seq) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?5)",
        params![s("id"), store_id, s("fy"), s("prefix"), n("startSeq"), n("endSeq")],
    )?;
    Ok(())
}

/// Next number that would be used (informational, like GET next-invoice-no).
pub fn peek_invoice_no(conn: &Connection, store_id: &str) -> rusqlite::Result<Option<String>> {
    let fy = gst::fy_code(gst::now_unix());
    let row: Option<(String, i64)> = conn
        .query_row(
            "SELECT prefix, next_seq FROM invoice_blocks WHERE store_id = ?1 AND fy = ?2 AND next_seq <= end_seq
             ORDER BY start_seq LIMIT 1",
            params![store_id, fy],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    Ok(row.and_then(|(p, seq)| gst::format_doc_no(&p, &fy, seq).ok()))
}

/// Take the next number for the current FY (oldest block first).
fn allocate_number(tx: &Transaction, store_id: &str) -> Result<(String, String, i64), String> {
    let fy = gst::fy_code(gst::now_unix());
    let row: Option<(String, String, i64)> = tx
        .query_row(
            "SELECT id, prefix, next_seq FROM invoice_blocks WHERE store_id = ?1 AND fy = ?2 AND next_seq <= end_seq
             ORDER BY start_seq LIMIT 1",
            params![store_id, fy],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .map_err(e)?;
    let (block, prefix, seq) = row.ok_or_else(|| NO_INVOICE_NUMBERS.to_string())?;
    let no = gst::format_doc_no(&prefix, &fy, seq)?;
    tx.execute("UPDATE invoice_blocks SET next_seq = next_seq + 1 WHERE id = ?1", [&block]).map_err(e)?;
    Ok((no, fy, seq))
}

// ------------------------------------------------------------- compute

struct StoreGst {
    profile: StoreProfile,
    default_sac: String,
    swiggy: String,
    zomato: String,
    other_eco: String,
}

fn store_gst(conn: &Connection, store_id: &str) -> Result<StoreGst, String> {
    conn.query_row(
        "SELECT COALESCE(NULLIF(gst_registration_type, ''), 'regular'), COALESCE(tax_enabled, 0), COALESCE(prices_include_tax, 0),
                COALESCE(state_code, ''), COALESCE(gstin, ''), COALESCE(default_sac_code, ''),
                COALESCE(swiggy_gstin, ''), COALESCE(zomato_gstin, ''), COALESCE(other_eco_gstin, '')
         FROM stores WHERE id = ?1",
        [store_id],
        |r| {
            Ok(StoreGst {
                profile: StoreProfile {
                    registration_type: r.get(0)?,
                    tax_enabled: r.get::<_, i64>(1)? != 0,
                    prices_include_tax: r.get::<_, i64>(2)? != 0,
                    state_code: r.get(3)?,
                    gstin: r.get(4)?,
                },
                default_sac: r.get(5)?,
                swiggy: r.get(6)?,
                zomato: r.get(7)?,
                other_eco: r.get(8)?,
            })
        },
    )
    .optional()
    .map_err(e)?
    .ok_or_else(|| "Store details are not available offline yet — connect to the internet once to sync them.".into())
}

/// Same as the cloud's loadOrderLineInputs.
fn order_line_inputs(conn: &Connection, order_id: &str, default_sac: &str) -> rusqlite::Result<Vec<LineInput>> {
    let mut st = conn.prepare(
        "SELECT COALESCE(oi.item_id, ''), COALESCE(i.name, ''), oi.quantity,
                COALESCE(NULLIF(oi.unit_price, 0), i.price, 0),
                COALESCE(i.tax_percent, oi.tax_percent, 0),
                COALESCE(NULLIF(i.hsn_code, ''), ?2, '996331'),
                COALESCE(NULLIF(i.tax_category, ''), 'taxable')
         FROM order_items oi LEFT JOIN items i ON i.id = oi.item_id
         WHERE oi.order_id = ?1 ORDER BY oi.id",
    )?;
    let rows = st.query_map(params![order_id, default_sac], |r| {
        Ok(LineInput {
            item_id: r.get(0)?,
            name: r.get(1)?,
            quantity: r.get::<_, f64>(2)?,
            unit_price: r.get(3)?,
            tax_rate: r.get(4)?,
            hsn: r.get(5)?,
            tax_category: r.get(6)?,
        })
    })?;
    rows.collect()
}

fn eco_gstin(s: &StoreGst, source: &str) -> String {
    match source {
        "swiggy" => s.swiggy.clone(),
        "zomato" => s.zomato.clone(),
        "other_eco" => s.other_eco.clone(),
        _ => String::new(),
    }
}

fn opt(s: &str) -> Option<&str> {
    (!s.is_empty()).then_some(s)
}

/// IssueBill: idempotent per order (an active bill is returned as is).
pub(crate) fn issue_bill_tx(tx: &Transaction, store_id: &str, order_id: &str, o: &BillOptions, user: &str) -> Result<String, String> {
    let order: Option<(String, i64, String, String, String, String)> = tx
        .query_row(
            "SELECT store_id, COALESCE(table_number, 0), COALESCE(table_name, ''), COALESCE(NULLIF(order_source, ''), 'pos'),
                    COALESCE(customer_name, ''), COALESCE(customer_mobile, '')
             FROM orders WHERE id = ?1",
            [order_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
        )
        .optional()
        .map_err(e)?;
    let Some((ostore, table_number, table_name, source, cust_name, cust_mobile)) = order.filter(|x| x.0 == store_id) else {
        return Err("Order not found".into());
    };
    let _ = ostore;
    if let Some(existing) = tx
        .query_row(
            "SELECT id FROM bills WHERE order_id = ?1 AND COALESCE(status, 'active') = 'active' LIMIT 1",
            [order_id],
            |r| r.get::<_, String>(0),
        )
        .optional()
        .map_err(e)?
    {
        return Ok(existing);
    }
    let store = store_gst(tx, store_id)?;
    let lines = order_line_inputs(tx, order_id, &store.default_sac).map_err(e)?;
    if lines.is_empty() {
        return Err("Order has no items to bill".into());
    }
    let buyer = Buyer {
        gstin: o.buyer_gstin.clone().unwrap_or_default(),
        name: o.buyer_name.clone().unwrap_or_default(),
        address: o.buyer_address.clone().unwrap_or_default(),
        state_code: o.buyer_state_code.clone().unwrap_or_default(),
    };
    let res = gst::compute(&Input {
        store: store.profile.clone(),
        lines,
        discount: o.discount.unwrap_or(0.0),
        buyer: buyer.clone(),
        order_source: source.clone(),
    })?;
    let (invoice_no, fy, seq) = allocate_number(tx, store_id)?;
    let pm = o.payment_method.clone().filter(|p| !p.is_empty()).unwrap_or_else(|| "upi".into());
    let customer_name = o.customer_name.clone().filter(|s| !s.is_empty()).unwrap_or(cust_name);
    let customer_mobile = o.customer_mobile.clone().filter(|s| !s.is_empty()).unwrap_or(cust_mobile);
    let eco = eco_gstin(&store, &source);
    let id = uuid::Uuid::new_v4().to_string();
    let now = orders::now_ms(tx).map_err(e)?;

    tx.execute(
        "INSERT INTO bills (id, store_id, order_id, table_number, table_name, invoice_no, subtotal, tax_total, discount, total,
            payment_method, customer_name, customer_mobile, status, is_printed, generated_at, generated_by, fy, invoice_seq,
            document_type, supply_type, place_of_supply, supplier_gstin, supplier_state_code, buyer_gstin, buyer_name,
            buyer_address, buyer_state_code, eco_gstin, order_source, prices_include_tax, taxable_value, cgst, sgst, igst, cess,
            round_off, is_utgst, modified_at)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,'active',0,?14,?15,?16,?17,?18,?19,?20,?21,?22,?23,?24,?25,?26,?27,
                 ?28,?29,?30,?31,?32,?33,?34,?35,?36,?14)",
        params![
            id, store_id, order_id, table_number, opt(&table_name), invoice_no, res.gross, res.total_tax, res.discount, res.total,
            pm, opt(&customer_name), opt(&customer_mobile), now, user, fy, seq, res.document_type, res.supply_type,
            opt(&res.place_of_supply), opt(&store.profile.gstin), opt(&store.profile.state_code), opt(&buyer.gstin),
            opt(&buyer.name), opt(&buyer.address), opt(&buyer.state_code), opt(&eco), source,
            store.profile.prices_include_tax as i64, res.taxable_value, res.cgst, res.sgst, res.igst, res.cess,
            res.round_off, res.utgst as i64
        ],
    )
    .map_err(e)?;
    for l in &res.lines {
        tx.execute(
            "INSERT INTO bill_lines (bill_id, item_id, name, hsn_code, unit, tax_category, quantity, unit_price, gross, discount,
                taxable_value, tax_rate, cgst_rate, cgst, sgst_rate, sgst, igst_rate, igst, cess, total)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20)",
            params![
                id, opt(&l.item_id), l.name, l.hsn, l.unit, l.tax_category, l.quantity, l.unit_price, l.gross, l.discount,
                l.taxable_value, l.tax_rate, l.cgst_rate, l.cgst, l.sgst_rate, l.sgst, l.igst_rate, l.igst, l.cess, l.total
            ],
        )
        .map_err(e)?;
    }
    let lines: Vec<Value> = res
        .lines
        .iter()
        .map(|l| {
            json!({ "item_id": l.item_id, "name": l.name, "hsn_code": l.hsn, "unit": l.unit, "tax_category": l.tax_category,
                    "quantity": l.quantity, "unit_price": l.unit_price, "gross": l.gross, "discount": l.discount,
                    "taxable_value": l.taxable_value, "tax_rate": l.tax_rate, "cgst_rate": l.cgst_rate, "cgst": l.cgst,
                    "sgst_rate": l.sgst_rate, "sgst": l.sgst, "igst_rate": l.igst_rate, "igst": l.igst, "cess": l.cess,
                    "total": l.total })
        })
        .collect();
    enqueue(
        tx,
        store_id,
        E_BILL,
        &id,
        "issue",
        &json!({
            "order_id": order_id, "invoice_no": invoice_no, "fy": fy, "invoice_seq": seq, "generated_at": format!("{now}Z"),
            "payment_method": pm, "customer_name": customer_name, "customer_mobile": customer_mobile,
            "table_number": table_number, "table_name": table_name, "subtotal": res.gross, "tax_total": res.total_tax,
            "discount": res.discount, "total": res.total, "taxable_value": res.taxable_value, "cgst": res.cgst, "sgst": res.sgst,
            "igst": res.igst, "cess": res.cess, "round_off": res.round_off, "is_utgst": res.utgst,
            "prices_include_tax": store.profile.prices_include_tax, "document_type": res.document_type,
            "supply_type": res.supply_type, "place_of_supply": res.place_of_supply, "supplier_gstin": store.profile.gstin,
            "supplier_state_code": store.profile.state_code, "buyer_gstin": buyer.gstin, "buyer_name": buyer.name,
            "buyer_address": buyer.address, "buyer_state_code": buyer.state_code, "order_source": source, "eco_gstin": eco,
            "lines": lines,
        }),
    )
    .map_err(e)?;
    Ok(id)
}

// --------------------------------------------------------------- reads

fn summarize(lines: &[Value]) -> Vec<Value> {
    let mut rates: Vec<(f64, [f64; 5])> = Vec::new();
    for l in lines {
        let f = |k: &str| l.get(k).and_then(Value::as_f64).unwrap_or(0.0);
        let rate = f("taxRate");
        let i = match rates.iter().position(|(r, _)| *r == rate) {
            Some(i) => i,
            None => {
                rates.push((rate, [0.0; 5]));
                rates.len() - 1
            }
        };
        let acc = &mut rates[i].1;
        for (j, k) in ["taxableValue", "cgst", "sgst", "igst", "cess"].iter().enumerate() {
            acc[j] = gst::round2(acc[j] + f(k));
        }
    }
    rates.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    rates
        .into_iter()
        .map(|(rate, a)| json!({ "rate": rate, "taxableValue": a[0], "cgst": a[1], "sgst": a[2], "igst": a[3], "cess": a[4] }))
        .collect()
}

const BILL_TEXT: &[(&str, &str, bool)] = &[
    // (column, json key, omit when empty)
    ("fy", "fy", true),
    ("document_type", "documentType", true),
    ("supply_type", "supplyType", true),
    ("place_of_supply", "placeOfSupply", true),
    ("supplier_gstin", "supplierGstin", true),
    ("supplier_state_code", "supplierStateCode", true),
    ("buyer_gstin", "buyerGstin", true),
    ("buyer_name", "buyerName", true),
    ("buyer_address", "buyerAddress", true),
    ("buyer_state_code", "buyerStateCode", true),
    ("eco_gstin", "ecoGstin", true),
    ("cancel_reason", "cancelReason", true),
];

/// Same JSON shape as the cloud's models.Bill (credit notes are cloud-only,
/// so creditedTotal / creditedQuantity are 0 here).
pub fn get_bill(conn: &Connection, id: &str) -> rusqlite::Result<Option<Value>> {
    let row: Option<Map<String, Value>> = conn
        .query_row(
            "SELECT id, store_id, order_id, COALESCE(table_number, 0), COALESCE(table_name, ''), COALESCE(invoice_no, ''),
                    COALESCE(subtotal, 0), COALESCE(tax_total, 0), COALESCE(discount, 0), COALESCE(total, 0),
                    COALESCE(payment_method, ''), COALESCE(customer_name, ''), COALESCE(customer_mobile, ''),
                    COALESCE(is_printed, 0), COALESCE(NULLIF(status, ''), 'active'),
                    strftime('%Y-%m-%dT%H:%M:%fZ', generated_at), COALESCE(generated_by, ''), COALESCE(invoice_seq, 0),
                    COALESCE(NULLIF(order_source, ''), 'pos'), COALESCE(prices_include_tax, 0), COALESCE(taxable_value, 0),
                    COALESCE(cgst, 0), COALESCE(sgst, 0), COALESCE(igst, 0), COALESCE(cess, 0), COALESCE(round_off, 0),
                    COALESCE(is_utgst, 0), strftime('%Y-%m-%dT%H:%M:%fZ', cancelled_at)
             FROM bills WHERE id = ?1",
            [id],
            |r| {
                let mut b = Map::new();
                b.insert("id".into(), json!(r.get::<_, String>(0)?));
                b.insert("storeId".into(), json!(r.get::<_, Option<String>>(1)?.unwrap_or_default()));
                b.insert("orderId".into(), json!(r.get::<_, Option<String>>(2)?.unwrap_or_default()));
                b.insert("tableNumber".into(), json!(r.get::<_, i64>(3)?));
                let tn: String = r.get(4)?;
                if !tn.is_empty() {
                    b.insert("tableName".into(), json!(tn));
                }
                b.insert("invoiceNo".into(), json!(r.get::<_, String>(5)?));
                for (i, k) in [(6, "subtotal"), (7, "taxTotal"), (8, "discount"), (9, "total")] {
                    b.insert(k.into(), json!(r.get::<_, f64>(i)?));
                }
                for (i, k) in [(10, "paymentMethod"), (11, "customerName"), (12, "customerMobile")] {
                    b.insert(k.into(), json!(r.get::<_, String>(i)?));
                }
                b.insert("isPrinted".into(), json!(r.get::<_, i64>(13)? != 0));
                b.insert("status".into(), json!(r.get::<_, String>(14)?));
                b.insert("generatedAt".into(), json!(r.get::<_, Option<String>>(15)?));
                b.insert("generatedBy".into(), json!(r.get::<_, String>(16)?));
                let seq: i64 = r.get(17)?;
                if seq != 0 {
                    b.insert("invoiceSeq".into(), json!(seq));
                }
                b.insert("orderSource".into(), json!(r.get::<_, String>(18)?));
                b.insert("pricesIncludeTax".into(), json!(r.get::<_, i64>(19)? != 0));
                for (i, k) in [(20, "taxableValue"), (21, "cgst"), (22, "sgst"), (23, "igst"), (24, "cess"), (25, "roundOff")] {
                    b.insert(k.into(), json!(r.get::<_, f64>(i)?));
                }
                b.insert("isUtgst".into(), json!(r.get::<_, i64>(26)? != 0));
                if let Some(c) = r.get::<_, Option<String>>(27)? {
                    b.insert("cancelledAt".into(), json!(c));
                }
                b.insert("creditedTotal".into(), json!(0.0));
                Ok(b)
            },
        )
        .optional()?;
    let Some(mut b) = row else { return Ok(None) };
    // Optional text fields (omitempty in the cloud model).
    for (col, key, _) in BILL_TEXT {
        let v: Option<String> = conn.query_row(&format!("SELECT {col} FROM bills WHERE id = ?1"), [id], |r| r.get(0))?;
        if let Some(v) = v.filter(|v| !v.is_empty()) {
            b.insert((*key).into(), json!(v));
        }
    }
    if let Some(pos) = b.get("placeOfSupply").and_then(Value::as_str) {
        let name = gst::state_name(pos);
        if !name.is_empty() {
            b.insert("placeOfSupplyName".into(), json!(name));
        }
    }
    let order_id = b.get("orderId").and_then(Value::as_str).unwrap_or_default().to_string();
    let items: Vec<Value> = {
        let mut st = conn.prepare(
            "SELECT oi.item_id, oi.quantity, oi.unit_price, i.id, i.name, i.price, i.category_id, COALESCE(c.name, 'Uncategorised')
             FROM order_items oi LEFT JOIN items i ON i.id = oi.item_id LEFT JOIN categories c ON c.id = i.category_id
             WHERE oi.order_id = ?1 ORDER BY oi.id",
        )?;
        let rows = st.query_map([&order_id], |r| {
            Ok(json!({
                "itemId": r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                "quantity": r.get::<_, Option<i64>>(1)?.unwrap_or(0),
                "unitPrice": r.get::<_, Option<f64>>(2)?.unwrap_or(0.0),
                "taxPercent": 0, "notes": "",
                "item": { "id": r.get::<_, Option<String>>(3)?.unwrap_or_default(),
                          "name": r.get::<_, Option<String>>(4)?.unwrap_or_default(),
                          "price": r.get::<_, Option<f64>>(5)?.unwrap_or(0.0), "description": "",
                          "categoryId": r.get::<_, Option<String>>(6)?.unwrap_or_default(),
                          "categoryName": r.get::<_, String>(7)? }
            }))
        })?;
        rows.collect::<Result<_, _>>()?
    };
    let lines: Vec<Value> = {
        let mut st = conn.prepare(
            "SELECT id, COALESCE(item_id, ''), COALESCE(name, ''), COALESCE(hsn_code, ''), COALESCE(unit, ''),
                    COALESCE(tax_category, 'taxable'), quantity, unit_price, gross, discount, taxable_value, tax_rate,
                    cgst_rate, cgst, sgst_rate, sgst, igst_rate, igst, cess, total
             FROM bill_lines WHERE bill_id = ?1 ORDER BY id",
        )?;
        let rows = st.query_map([id], |r| {
            let f = |i: usize| -> rusqlite::Result<f64> { Ok(r.get::<_, Option<f64>>(i)?.unwrap_or(0.0)) };
            Ok(json!({
                "id": r.get::<_, i64>(0)?, "billId": id, "itemId": r.get::<_, String>(1)?, "name": r.get::<_, String>(2)?,
                "hsnCode": r.get::<_, String>(3)?, "unit": r.get::<_, String>(4)?, "taxCategory": r.get::<_, String>(5)?,
                "quantity": f(6)?, "unitPrice": f(7)?, "gross": f(8)?, "discount": f(9)?, "taxableValue": f(10)?,
                "taxRate": f(11)?, "cgstRate": f(12)?, "cgst": f(13)?, "sgstRate": f(14)?, "sgst": f(15)?,
                "igstRate": f(16)?, "igst": f(17)?, "cess": f(18)?, "total": f(19)?, "creditedQuantity": 0
            }))
        })?;
        rows.collect::<Result<_, _>>()?
    };
    b.insert("taxSummary".into(), json!(summarize(&lines)));
    b.insert("items".into(), json!(items));
    b.insert("lines".into(), json!(lines));
    Ok(Some(Value::Object(b)))
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BillQuery {
    pub from: Option<String>,
    pub to: Option<String>,
    /// None: default 50; 0: no limit.
    pub limit: Option<i64>,
    pub min_date: Option<String>,
}

pub fn list_bills(conn: &Connection, store_id: &str, q: &BillQuery) -> Result<Vec<Value>, String> {
    let ts = |v: &Option<String>, end: bool| -> Result<Option<String>, String> {
        let Some(s) = v.as_deref().map(str::trim).filter(|s| !s.is_empty()) else { return Ok(None) };
        let expr = if end && s.len() == 10 { format!("{s} 23:59:59.999") } else { s.to_string() };
        conn.query_row("SELECT strftime('%Y-%m-%dT%H:%M:%f', ?1)", [expr], |r| r.get::<_, Option<String>>(0))
            .map_err(e)?
            .map(Some)
            .ok_or_else(|| format!("Invalid date: {s}"))
    };
    let from = match (ts(&q.from, false)?, ts(&q.min_date, false)?) {
        (Some(a), Some(b)) => Some(if a > b { a } else { b }),
        (a, b) => a.or(b),
    };
    let to = ts(&q.to, true)?;
    let limit = match q.limit {
        None => 50,
        Some(0) => -1,
        Some(n) => n.min(1000),
    };
    let ids: Vec<String> = {
        let mut st = conn
            .prepare(
                "SELECT id FROM bills WHERE store_id = ?1 AND (?2 IS NULL OR generated_at >= ?2) AND (?3 IS NULL OR generated_at <= ?3)
                 ORDER BY generated_at DESC LIMIT ?4",
            )
            .map_err(e)?;
        let rows = st.query_map(params![store_id, from, to, limit], |r| r.get(0)).map_err(e)?;
        rows.collect::<Result<_, _>>().map_err(e)?
    };
    let mut out = Vec::with_capacity(ids.len());
    for id in ids {
        if let Some(b) = get_bill(conn, &id).map_err(e)? {
            out.push(b);
        }
    }
    Ok(out)
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreviewItem {
    pub item_id: String,
    pub quantity: f64,
    pub unit_price: Option<f64>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreviewRequest {
    pub order_id: Option<String>,
    #[serde(default)]
    pub items: Vec<PreviewItem>,
    pub discount: Option<f64>,
    pub buyer_gstin: Option<String>,
    pub buyer_state_code: Option<String>,
    pub order_source: Option<String>,
}

/// POST /bills/preview equivalent.
pub fn preview(conn: &Connection, store_id: &str, req: &PreviewRequest) -> Result<ComputeResult, String> {
    let store = store_gst(conn, store_id)?;
    let mut source = req.order_source.clone().unwrap_or_default();
    let lines = if let Some(oid) = req.order_id.as_deref().filter(|s| !s.is_empty()) {
        let os: String = conn
            .query_row("SELECT COALESCE(NULLIF(order_source, ''), 'pos') FROM orders WHERE id = ?1 AND store_id = ?2", params![oid, store_id], |r| r.get(0))
            .optional()
            .map_err(e)?
            .ok_or("Order not found")?;
        if source.is_empty() {
            source = os;
        }
        order_line_inputs(conn, oid, &store.default_sac).map_err(e)?
    } else {
        let mut v = Vec::new();
        for it in &req.items {
            let item: Option<(String, f64, String, f64, String)> = conn
                .query_row(
                    "SELECT name, price, COALESCE(hsn_code, ''), COALESCE(tax_percent, 0), COALESCE(NULLIF(tax_category, ''), 'taxable')
                     FROM items WHERE id = ?1 AND store_id = ?2",
                    params![it.item_id, store_id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
                )
                .optional()
                .map_err(e)?;
            let (name, price, hsn, rate, cat) = item.ok_or_else(|| format!("Invalid item {}", it.item_id))?;
            let hsn = if !hsn.is_empty() {
                hsn
            } else if !store.default_sac.is_empty() {
                store.default_sac.clone()
            } else {
                "996331".into()
            };
            v.push(LineInput {
                item_id: it.item_id.clone(),
                name,
                hsn,
                quantity: it.quantity,
                unit_price: it.unit_price.filter(|p| *p != 0.0).unwrap_or(price),
                tax_rate: rate,
                tax_category: cat,
            });
        }
        v
    };
    if lines.is_empty() {
        return Err("No items to compute".into());
    }
    gst::compute(&Input {
        store: store.profile,
        lines,
        discount: req.discount.unwrap_or(0.0),
        buyer: Buyer {
            gstin: req.buyer_gstin.clone().unwrap_or_default(),
            state_code: req.buyer_state_code.clone().unwrap_or_default(),
            ..Default::default()
        },
        order_source: source,
    })
}

// ---------------------------------------------------- composite flows

fn order_with_bill(conn: &Connection, order_id: &str, bill_id: &str) -> Result<Value, String> {
    let mut o = orders::get_order(conn, order_id).map_err(e)?.ok_or("Order not found")?;
    let b = get_bill(conn, bill_id).map_err(e)?.ok_or("Bill not found")?;
    o["bill"] = b;
    Ok(o)
}

/// POST /bills: issue a bill for an order (order stays as is).
pub fn create_bill(conn: &mut Connection, store_id: &str, user: &str, order_id: &str, o: BillOptions) -> Result<Value, String> {
    let tx = conn.transaction().map_err(e)?;
    let id = issue_bill_tx(&tx, store_id, order_id, &o, user)?;
    let out = get_bill(&tx, &id).map_err(e)?.ok_or("Bill not saved")?;
    tx.commit().map_err(e)?;
    Ok(out)
}

/// POST /orders/:id/save-print: bill + complete.
pub fn save_print(conn: &mut Connection, store_id: &str, user: &str, order_id: &str, o: BillOptions) -> Result<Value, String> {
    let tx = conn.transaction().map_err(e)?;
    let pm = o.payment_method.clone().filter(|p| !p.is_empty()).unwrap_or_else(|| "upi".into());
    let bill = issue_bill_tx(&tx, store_id, order_id, &BillOptions { payment_method: Some(pm.clone()), ..o }, user)?;
    orders::complete_order_tx(&tx, order_id, &pm, user)?;
    let out = order_with_bill(&tx, order_id, &bill)?;
    tx.commit().map_err(e)?;
    Ok(out)
}

/// POST /orders/save-ebill (dine-in record without a table) and
/// POST /orders/parcel: new order + bill + complete, all or nothing.
pub fn order_bill_complete(
    conn: &mut Connection,
    store_id: &str,
    user: &str,
    mut input: OrderInput,
    o: BillOptions,
    parcel: bool,
) -> Result<Value, String> {
    let tx = conn.transaction().map_err(e)?;
    let pm = if parcel {
        o.payment_method.clone().unwrap_or_default()
    } else {
        o.payment_method.clone().filter(|p| !p.is_empty()).unwrap_or_else(|| "upi".into())
    };
    if parcel {
        input.order_type = Some("parcel".into());
        input.table_id = None;
        input.table_number = Some(0.0);
    } else {
        input.order_type = Some("dine_in".into());
    }
    input.payment_method = Some(pm.clone());
    let order_id = orders::create_order_tx(&tx, store_id, user, &input)?;
    let bill = issue_bill_tx(&tx, store_id, &order_id, &BillOptions { payment_method: Some(pm.clone()), ..o }, user)?;
    orders::complete_order_tx(&tx, &order_id, &pm, user)?;
    let out = order_with_bill(&tx, &order_id, &bill)?;
    tx.commit().map_err(e)?;
    Ok(out)
}
