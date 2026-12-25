//! Native order taking and management (dine-in, parcel, edit, complete,
//! cancel, merge), mirroring the cloud handlers in
//! `backend/internal/handler/order_bill.go`.
//!
//! Every change is written with an outbox operation in one transaction; the
//! cloud applies the operation with its own repository code and the resulting
//! order syncs back. Completing an order deducts recipe stock locally
//! (rows with an `opt-` id) so stock stays right offline; the cloud's own
//! consumption rows replace them on sync.

use std::collections::BTreeSet;

use rusqlite::{params, Connection, OptionalExtension, Transaction};
use serde::Deserialize;
use serde_json::{json, Map, Value};

use super::catalog::enqueue;
use super::gst;
use super::inventory::recompute_material;

pub const E_ORDER: &str = "order";

fn e(err: rusqlite::Error) -> String {
    err.to_string()
}

/// Local timestamp (UTC, millisecond precision, no zone suffix).
pub(crate) fn now_ms(conn: &Connection) -> rusqlite::Result<String> {
    conn.query_row("SELECT strftime('%Y-%m-%dT%H:%M:%f', 'now')", [], |r| r.get(0))
}


// ----------------------------------------------------------------- input

#[derive(Debug, Default, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct NestedItemInput {
    pub price: Option<f64>,
    pub tax_percent: Option<f64>,
}

#[derive(Debug, Default, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct OrderItemInput {
    pub item_id: Option<String>,
    pub quantity: Option<f64>,
    pub unit_price: Option<f64>,
    pub tax_percent: Option<f64>,
    pub notes: Option<String>,
    pub item: Option<NestedItemInput>,
}

#[derive(Debug, Default, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct OrderInput {
    pub table_id: Option<String>,
    pub table_number: Option<f64>,
    pub table_name: Option<String>,
    pub order_type: Option<String>,
    pub customer_name: Option<String>,
    pub customer_mobile: Option<String>,
    pub total_amount: Option<f64>,
    pub tax_amount: Option<f64>,
    pub discount_amount: Option<f64>,
    pub payment_method: Option<String>,
    pub order_source: Option<String>,
    #[serde(default)]
    pub items: Vec<OrderItemInput>,
}

/// A resolved order line, as stored locally and pushed.
#[derive(Debug, Clone)]
struct Line {
    item_id: String,
    quantity: i64,
    unit_price: f64,
    tax_percent: f64,
    notes: String,
}

fn line_payload(lines: &[Line]) -> Value {
    json!(lines
        .iter()
        .map(|l| json!({ "item_id": l.item_id, "quantity": l.quantity, "unit_price": l.unit_price,
                          "tax_percent": l.tax_percent, "notes": l.notes }))
        .collect::<Vec<_>>())
}

/// Item ids must all belong to the store.
fn check_items(conn: &Connection, store_id: &str, items: &[OrderItemInput]) -> Result<(), String> {
    for it in items {
        let id = it.item_id.as_deref().unwrap_or_default();
        if id.is_empty() {
            return Err("Each order item needs an item".into());
        }
        let ok: bool = conn
            .query_row("SELECT EXISTS(SELECT 1 FROM items WHERE id = ?1 AND store_id = ?2)", params![id, store_id], |r| r.get(0))
            .map_err(e)?;
        if !ok {
            return Err("One or more items belong to a different store".into());
        }
    }
    Ok(())
}

fn table_name(conn: &Connection, store_id: &str, table_id: &str) -> Result<Option<String>, String> {
    conn.query_row("SELECT name FROM tables WHERE id = ?1 AND store_id = ?2", params![table_id, store_id], |r| {
        r.get::<_, Option<String>>(0)
    })
    .optional()
    .map_err(e)?
    .ok_or_else(|| "Table not found".to_string())
}

fn insert_lines(tx: &Transaction, order_id: &str, lines: &[Line], now: &str) -> rusqlite::Result<()> {
    tx.execute("DELETE FROM order_items WHERE order_id = ?1", [order_id])?;
    for l in lines {
        tx.execute(
            "INSERT INTO order_items (order_id, item_id, quantity, unit_price, tax_percent, notes, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![order_id, l.item_id, l.quantity, l.unit_price, l.tax_percent, (!l.notes.is_empty()).then_some(&l.notes), now],
        )?;
    }
    Ok(())
}

/// The cloud treats a 0 price/tax as "not given" and falls back.
fn or_if_zero(v: Option<f64>, fallback: Option<f64>) -> f64 {
    match v.unwrap_or(0.0) {
        x if x != 0.0 => x,
        _ => fallback.unwrap_or(0.0),
    }
}

fn trim_opt(s: Option<&str>) -> Option<String> {
    s.map(str::trim).filter(|s| !s.is_empty()).map(String::from)
}

// --------------------------------------------------------------- readers

fn items_json(conn: &Connection, order_id: &str) -> rusqlite::Result<Vec<Value>> {
    let mut st = conn.prepare(
        "SELECT oi.item_id, oi.quantity, oi.unit_price, oi.tax_percent, COALESCE(oi.notes, ''),
                i.id, i.name, i.price, COALESCE(i.description, ''), i.category_id, COALESCE(c.name, 'Uncategorised'),
                COALESCE(i.tax_percent, oi.tax_percent, 0), COALESCE(NULLIF(i.tax_category, ''), 'taxable')
         FROM order_items oi
         LEFT JOIN items i ON i.id = oi.item_id
         LEFT JOIN categories c ON c.id = i.category_id
         WHERE oi.order_id = ?1 ORDER BY oi.id",
    )?;
    let rows = st.query_map([order_id], |r| {
        Ok(json!({
            "itemId": r.get::<_, Option<String>>(0)?.unwrap_or_default(),
            "quantity": r.get::<_, Option<i64>>(1)?.unwrap_or(0),
            "unitPrice": r.get::<_, Option<f64>>(2)?.unwrap_or(0.0),
            "taxPercent": r.get::<_, Option<f64>>(3)?.unwrap_or(0.0),
            "notes": r.get::<_, String>(4)?,
            "item": {
                "id": r.get::<_, Option<String>>(5)?.unwrap_or_default(),
                "name": r.get::<_, Option<String>>(6)?.unwrap_or_default(),
                "price": r.get::<_, Option<f64>>(7)?.unwrap_or(0.0),
                "description": r.get::<_, String>(8)?,
                "categoryId": r.get::<_, Option<String>>(9)?.unwrap_or_default(),
                "categoryName": r.get::<_, String>(10)?,
                // The order screens recompute tax from these on every save.
                "taxPercent": r.get::<_, f64>(11)?,
                "taxCategory": r.get::<_, String>(12)?,
            }
        }))
    })?;
    rows.collect()
}

const ORDER_COLS: &str = "o.id, o.store_id, COALESCE(o.table_id, ''), COALESCE(o.table_number, 0), COALESCE(o.table_name, ''),
    o.status, COALESCE(o.order_type, ''), COALESCE(o.customer_name, ''), COALESCE(o.customer_mobile, ''),
    COALESCE(o.total_amount, 0), COALESCE(o.tax_amount, 0), COALESCE(o.discount_amount, 0),
    COALESCE(NULLIF(o.order_source, ''), 'pos'), COALESCE(o.payment_method, ''), COALESCE(o.payment_status, ''),
    COALESCE(o.created_by, ''), strftime('%Y-%m-%dT%H:%M:%fZ', o.created_at), strftime('%Y-%m-%dT%H:%M:%fZ', o.updated_at),
    strftime('%Y-%m-%dT%H:%M:%fZ', o.cancelled_at)";

/// Same JSON shape as the cloud's models.Order.
fn order_from_row(conn: &Connection, r: &rusqlite::Row) -> rusqlite::Result<Value> {
    let id: String = r.get(0)?;
    let mut o = Map::new();
    o.insert("id".into(), json!(id));
    o.insert("storeId".into(), json!(r.get::<_, String>(1)?));
    o.insert("tableId".into(), json!(r.get::<_, String>(2)?));
    o.insert("tableNumber".into(), json!(r.get::<_, i64>(3)?));
    let tn: String = r.get(4)?;
    if !tn.is_empty() {
        o.insert("tableName".into(), json!(tn));
    }
    for (i, k) in [(5, "status"), (6, "orderType"), (7, "customerName"), (8, "customerMobile")] {
        o.insert(k.into(), json!(r.get::<_, String>(i)?));
    }
    for (i, k) in [(9, "totalAmount"), (10, "taxAmount"), (11, "discountAmount")] {
        o.insert(k.into(), json!(r.get::<_, f64>(i)?));
    }
    for (i, k) in [(12, "orderSource"), (13, "paymentMethod"), (14, "paymentStatus"), (15, "createdBy")] {
        o.insert(k.into(), json!(r.get::<_, String>(i)?));
    }
    o.insert("createdAt".into(), json!(r.get::<_, Option<String>>(16)?));
    o.insert("updatedAt".into(), json!(r.get::<_, Option<String>>(17)?));
    if let Some(c) = r.get::<_, Option<String>>(18)? {
        o.insert("cancelledAt".into(), json!(c));
    }
    o.insert("items".into(), json!(items_json(conn, &id)?));
    Ok(Value::Object(o))
}

pub fn get_order(conn: &Connection, id: &str) -> rusqlite::Result<Option<Value>> {
    conn.query_row(&format!("SELECT {ORDER_COLS} FROM orders o WHERE o.id = ?1"), [id], |r| order_from_row(conn, r))
        .optional()
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrderQuery {
    /// Comma-separated statuses, like the cloud's `status` query.
    pub status: Option<String>,
    pub from: Option<String>,
    pub to: Option<String>,
    /// None: default 70; 0: no limit.
    pub limit: Option<i64>,
    pub sort: Option<String>,
    /// Retention cutoff for non-superadmins.
    pub min_date: Option<String>,
}

pub fn list_orders(conn: &Connection, store_id: &str, q: &OrderQuery) -> Result<Vec<Value>, String> {
    let statuses: Vec<String> = q
        .status
        .as_deref()
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .collect();
    let norm = |v: &Option<String>, end_of_day: bool| -> Result<Option<String>, String> {
        let Some(s) = v.as_deref().map(str::trim).filter(|s| !s.is_empty()) else { return Ok(None) };
        // A bare YYYY-MM-DD "to" covers the whole day (cloud: parseEndOfDayQuery).
        let expr = if end_of_day && s.len() == 10 { format!("{s} 23:59:59.999") } else { s.to_string() };
        conn.query_row("SELECT strftime('%Y-%m-%dT%H:%M:%f', ?1)", [expr], |r| r.get::<_, Option<String>>(0))
            .map_err(e)?
            .map(Some)
            .ok_or_else(|| format!("Invalid date: {s}"))
    };
    let from = norm(&q.from, false)?;
    let min = norm(&q.min_date, false)?;
    let from = match (from, min) {
        (Some(a), Some(b)) => Some(if a > b { a } else { b }),
        (a, b) => a.or(b),
    };
    let to = norm(&q.to, true)?;
    let limit = match q.limit {
        None => 70,
        Some(0) => -1,
        Some(n) => n.min(1000),
    };
    let status_filter = if statuses.is_empty() {
        String::new()
    } else {
        format!(" AND o.status IN ({})", statuses.iter().map(|_| "?").collect::<Vec<_>>().join(","))
    };
    let order = if q.sort.as_deref() == Some("paid") {
        "ORDER BY COALESCE(CASE WHEN o.status = 'cancelled' THEN o.cancelled_at END,
                           (SELECT MAX(b.generated_at) FROM bills b WHERE b.order_id = o.id),
                           o.updated_at, o.created_at) DESC, o.created_at DESC"
    } else {
        "ORDER BY o.created_at DESC"
    };
    let sql = format!(
        "SELECT {ORDER_COLS} FROM orders o WHERE o.store_id = ?
           AND (? IS NULL OR o.created_at >= ?) AND (? IS NULL OR o.created_at <= ?){status_filter}
         {order} LIMIT ?"
    );
    let mut args: Vec<rusqlite::types::Value> = vec![
        store_id.to_string().into(),
        from.clone().into(),
        from.into(),
        to.clone().into(),
        to.into(),
    ];
    args.extend(statuses.into_iter().map(Into::into));
    args.push(limit.into());
    let mut st = conn.prepare(&sql).map_err(e)?;
    let rows = st.query_map(rusqlite::params_from_iter(args), |r| order_from_row(conn, r)).map_err(e)?;
    rows.collect::<Result<_, _>>().map_err(e)
}

// --------------------------------------------- stock consumption (local)

/// Optimistic copy of the cloud's ConsumeOrderTx: one 'consumption' ledger
/// row per recipe line (recipe qty x item qty), FIFO draw-down, recompute.
/// No-op if the order already has active consumption rows.
pub(crate) fn consume_order(tx: &Transaction, order_id: &str, user: &str) -> rusqlite::Result<()> {
    let existing: i64 = tx.query_row(
        "SELECT COUNT(*) FROM raw_material_transactions WHERE reference_id = ?1 AND type = 'consumption' AND is_active = 1",
        [order_id],
        |r| r.get(0),
    )?;
    if existing > 0 {
        return Ok(());
    }
    struct RecipeUse {
        item_id: String,
        item_name: String,
        item_qty: f64,
        material: String,
        recipe_qty: f64,
        avg: f64,
        store: String,
        invoice: String,
        table: String,
    }
    let lines: Vec<RecipeUse> = {
        let mut st = tx.prepare(
            "SELECT oi.item_id, COALESCE(i.name, ''), oi.quantity, rc.material_id, rc.quantity, COALESCE(m.avg_cost, 0),
                    o.store_id, COALESCE((SELECT b.invoice_no FROM bills b WHERE b.order_id = o.id
                                          AND COALESCE(b.status, 'active') = 'active' LIMIT 1), ''),
                    COALESCE(o.table_name, '')
             FROM order_items oi
             JOIN orders o ON o.id = oi.order_id
             JOIN item_recipes rc ON rc.item_id = oi.item_id AND rc.is_active = 1
             JOIN raw_materials m ON m.id = rc.material_id AND m.is_active = 1
             LEFT JOIN items i ON i.id = oi.item_id
             WHERE oi.order_id = ?1 ORDER BY rc.material_id",
        )?;
        let rows = st.query_map([order_id], |r| {
            Ok(RecipeUse {
                item_id: r.get(0)?,
                item_name: r.get(1)?,
                item_qty: r.get(2)?,
                material: r.get(3)?,
                recipe_qty: r.get(4)?,
                avg: r.get(5)?,
                store: r.get(6)?,
                invoice: r.get(7)?,
                table: r.get(8)?,
            })
        })?;
        rows.collect::<Result<_, _>>()?
    };
    let now = now_ms(tx)?;
    let mut materials = BTreeSet::new();
    for RecipeUse { item_id, item_name, item_qty, material, recipe_qty, avg, store, invoice, table } in lines {
        let order_ref = if !invoice.is_empty() {
            invoice
        } else if !table.is_empty() {
            table
        } else {
            order_id.chars().take(8).collect()
        };
        let qty = recipe_qty * item_qty;
        drain_fifo(tx, &material, qty)?;
        tx.execute(
            "INSERT INTO raw_material_transactions (id, store_id, material_id, type, quantity, reference_id, item_id, unit_cost,
                notes, transaction_date, is_active, created_at, created_by)
             VALUES (?1, ?2, ?3, 'consumption', ?4, ?5, ?6, ?7, ?8, ?9, 1, ?9, ?10)",
            params![
                format!("opt-{}", uuid::Uuid::new_v4()), store, material, -qty, order_id, item_id, avg,
                format!("{item_name} ×{} (order {order_ref})", fmt_qty(item_qty)), now, user
            ],
        )?;
        materials.insert(material);
    }
    for m in materials {
        recompute_material(tx, &m)?;
    }
    Ok(())
}

fn fmt_qty(q: f64) -> String {
    if q.fract() == 0.0 {
        format!("{}", q as i64)
    } else {
        format!("{q}")
    }
}

fn drain_fifo(tx: &Transaction, material: &str, amount: f64) -> rusqlite::Result<()> {
    let batches: Vec<(String, f64)> = {
        let mut st = tx.prepare(
            "SELECT id, remaining_qty FROM raw_material_purchases WHERE material_id = ?1 AND is_active = 1 AND remaining_qty > 0
             ORDER BY expiry_date NULLS LAST, purchase_date, created_at, id",
        )?;
        let rows = st.query_map([material], |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.collect::<Result<_, _>>()?
    };
    let mut left = amount;
    for (id, rem) in batches {
        if left <= 0.0 {
            break;
        }
        let take = rem.min(left);
        tx.execute("UPDATE raw_material_purchases SET remaining_qty = remaining_qty - ?1 WHERE id = ?2", params![take, id])?;
        left -= take;
    }
    Ok(())
}

/// Copy of ReverseOrderConsumptionTx: deactivate the order's consumption
/// rows and give the quantities back to batches newest-first.
pub(crate) fn reverse_consumption(tx: &Transaction, order_id: &str) -> rusqlite::Result<()> {
    let per_material: Vec<(String, f64)> = {
        let mut st = tx.prepare(
            "SELECT material_id, -SUM(quantity) FROM raw_material_transactions
             WHERE reference_id = ?1 AND type = 'consumption' AND is_active = 1 GROUP BY material_id ORDER BY material_id",
        )?;
        let rows = st.query_map([order_id], |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.collect::<Result<_, _>>()?
    };
    tx.execute(
        "UPDATE raw_material_transactions SET is_active = 0 WHERE reference_id = ?1 AND type = 'consumption' AND is_active = 1",
        [order_id],
    )?;
    for (material, out_qty) in per_material {
        let batches: Vec<(String, f64)> = {
            let mut st = tx.prepare(
                "SELECT id, quantity - remaining_qty FROM raw_material_purchases
                 WHERE material_id = ?1 AND is_active = 1 AND remaining_qty < quantity
                 ORDER BY purchase_date DESC, created_at DESC, id DESC",
            )?;
            let rows = st.query_map([&material], |r| Ok((r.get(0)?, r.get(1)?)))?;
            rows.collect::<Result<_, _>>()?
        };
        let mut left = out_qty;
        for (id, gap) in batches {
            if left <= 0.0 {
                break;
            }
            let put = gap.min(left);
            tx.execute("UPDATE raw_material_purchases SET remaining_qty = remaining_qty + ?1 WHERE id = ?2", params![put, id])?;
            left -= put;
        }
        recompute_material(tx, &material)?;
    }
    Ok(())
}

// ------------------------------------------------------------- writers

/// Insert a new active order (the cloud's Create) and queue it. Returns the
/// order id. Used by plain order creation and by e-bill / parcel flows.
pub(crate) fn create_order_tx(tx: &Transaction, store_id: &str, user: &str, input: &OrderInput) -> Result<String, String> {
    let source = input.order_source.clone().filter(|s| !s.is_empty()).unwrap_or_else(|| gst::SOURCE_POS.into());
    if !["pos", "swiggy", "zomato", "other_eco"].contains(&source.as_str()) {
        return Err("Invalid orderSource".into());
    }
    let table_id = input.table_id.clone().filter(|t| !t.is_empty());
    let mut tname = trim_opt(input.table_name.as_deref());
    if let Some(t) = &table_id {
        let name = table_name(tx, store_id, t)?;
        if tname.is_none() {
            tname = name.filter(|n| !n.is_empty()); // snapshot the table's label
        }
    }
    check_items(tx, store_id, &input.items)?;
    // Cloud Create: 0 unit price / tax fall back to the nested item's values.
    let lines: Vec<Line> = input
        .items
        .iter()
        .map(|it| Line {
            item_id: it.item_id.clone().unwrap_or_default(),
            quantity: it.quantity.unwrap_or(0.0).round() as i64,
            unit_price: or_if_zero(it.unit_price, it.item.as_ref().and_then(|i| i.price)),
            tax_percent: or_if_zero(it.tax_percent, it.item.as_ref().and_then(|i| i.tax_percent)),
            notes: it.notes.clone().unwrap_or_default(),
        })
        .collect();

    let id = uuid::Uuid::new_v4().to_string();
    let now = now_ms(tx).map_err(e)?;
    tx.execute(
        "INSERT INTO orders (id, store_id, table_id, table_number, table_name, status, order_type, order_source, customer_name,
            customer_mobile, total_amount, tax_amount, discount_amount, payment_method, payment_status, created_by,
            created_at, updated_at, modified_at)
         VALUES (?1, ?2, ?3, ?4, ?5, 'active', ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, 'pending', ?14, ?15, ?15, ?15)",
        params![
            id, store_id, table_id, input.table_number.unwrap_or(0.0) as i64, tname,
            input.order_type.clone().filter(|s| !s.is_empty()), source, trim_opt(input.customer_name.as_deref()),
            trim_opt(input.customer_mobile.as_deref()), input.total_amount.unwrap_or(0.0), input.tax_amount.unwrap_or(0.0),
            input.discount_amount.unwrap_or(0.0), input.payment_method.clone().filter(|s| !s.is_empty()), user, now
        ],
    )
    .map_err(e)?;
    insert_lines(tx, &id, &lines, &now).map_err(e)?;
    enqueue(
        tx,
        store_id,
        E_ORDER,
        &id,
        "create",
        &json!({
            "table_id": table_id, "table_number": input.table_number.unwrap_or(0.0), "table_name": tname,
            "order_type": input.order_type, "customer_name": input.customer_name, "customer_mobile": input.customer_mobile,
            "total_amount": input.total_amount.unwrap_or(0.0), "tax_amount": input.tax_amount.unwrap_or(0.0),
            "discount_amount": input.discount_amount.unwrap_or(0.0), "payment_method": input.payment_method.clone().unwrap_or_default(),
            "order_source": source, "items": line_payload(&lines), "created_at": format!("{now}Z"),
        }),
    )
    .map_err(e)?;
    Ok(id)
}

pub fn create_order(conn: &mut Connection, store_id: &str, user: &str, input: OrderInput) -> Result<Value, String> {
    let tx = conn.transaction().map_err(e)?;
    let id = create_order_tx(&tx, store_id, user, &input)?;
    let out = get_order(&tx, &id).map_err(e)?.ok_or("Order not saved")?;
    tx.commit().map_err(e)?;
    Ok(out)
}

fn order_store_status(conn: &Connection, id: &str) -> Result<(String, String), String> {
    conn.query_row("SELECT store_id, status FROM orders WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()
        .map_err(e)?
        .ok_or_else(|| "Order not found".to_string())
}

/// PUT /orders/:id semantics: only keys present in `patch` change.
pub fn update_order(conn: &mut Connection, id: &str, user: &str, patch: &Value) -> Result<Value, String> {
    let tx = conn.transaction().map_err(e)?;
    let (store_id, status) = order_store_status(&tx, id)?;
    let obj = patch.as_object().cloned().unwrap_or_default();
    let mut sets: Vec<(String, rusqlite::types::Value)> = Vec::new();
    let mut push = Map::new();
    let num = |v: &Value| v.as_f64().unwrap_or(0.0);
    let text = |v: &Value| v.as_str().map(str::trim).filter(|s| !s.is_empty()).map(String::from);

    for (k, col) in [("totalAmount", "total_amount"), ("taxAmount", "tax_amount"), ("discountAmount", "discount_amount")] {
        if let Some(v) = obj.get(k) {
            sets.push((col.into(), num(v).into()));
            push.insert(col.into(), json!(num(v)));
        }
    }
    if let Some(v) = obj.get("tableId") {
        match v.as_str().filter(|s| !s.is_empty()) {
            None => {
                sets.push(("table_id".into(), rusqlite::types::Value::Null));
                sets.push(("table_name".into(), rusqlite::types::Value::Null));
                push.insert("table_id".into(), json!(""));
            }
            Some(t) => {
                let name = table_name(&tx, &store_id, t)?.filter(|n| !n.is_empty());
                sets.push(("table_id".into(), t.to_string().into()));
                sets.push(("table_name".into(), name.into()));
                push.insert("table_id".into(), json!(t));
            }
        }
    }
    if let Some(v) = obj.get("tableName") {
        sets.push(("table_name".into(), text(v).into()));
        push.insert("table_name".into(), json!(text(v).unwrap_or_default()));
    }
    if let Some(v) = obj.get("tableNumber") {
        sets.push(("table_number".into(), (num(v) as i64).into()));
        push.insert("table_number".into(), json!(num(v)));
    }
    for (k, col) in [("customerName", "customer_name"), ("customerMobile", "customer_mobile")] {
        if let Some(v) = obj.get(k) {
            sets.push((col.into(), text(v).into()));
            push.insert(col.into(), json!(text(v).unwrap_or_default()));
        }
    }
    let mut lines: Option<Vec<Line>> = None;
    if let Some(items) = obj.get("items").and_then(Value::as_array) {
        let inputs: Vec<OrderItemInput> = items.iter().filter_map(|i| serde_json::from_value(i.clone()).ok()).collect();
        check_items(&tx, &store_id, &inputs)?;
        // Cloud Update: unit price falls back to the nested item price; tax as given.
        let ls: Vec<Line> = inputs
            .iter()
            .map(|it| Line {
                item_id: it.item_id.clone().unwrap_or_default(),
                quantity: it.quantity.unwrap_or(0.0).round() as i64,
                unit_price: or_if_zero(it.unit_price, it.item.as_ref().and_then(|i| i.price)),
                tax_percent: it.tax_percent.unwrap_or(0.0),
                notes: it.notes.clone().unwrap_or_default(),
            })
            .collect();
        push.insert("items".into(), line_payload(&ls));
        lines = Some(ls);
    }

    let now = now_ms(&tx).map_err(e)?;
    if let Some(ls) = &lines {
        insert_lines(&tx, id, ls, &now).map_err(e)?;
    }
    let mut sql = String::from("UPDATE orders SET updated_at = ?1, modified_at = ?1, modified_by = ?2");
    let mut args: Vec<rusqlite::types::Value> = vec![now.clone().into(), user.to_string().into()];
    for (col, v) in sets {
        args.push(v);
        sql.push_str(&format!(", {col} = ?{}", args.len()));
    }
    args.push(id.to_string().into());
    sql.push_str(&format!(" WHERE id = ?{}", args.len()));
    tx.execute(&sql, rusqlite::params_from_iter(args)).map_err(e)?;
    // Editing a completed order's items re-syncs its stock consumption.
    if lines.is_some() && status == "completed" {
        reverse_consumption(&tx, id).map_err(e)?;
        consume_order(&tx, id, user).map_err(e)?;
    }
    enqueue(&tx, &store_id, E_ORDER, id, "update", &Value::Object(push)).map_err(e)?;
    let out = get_order(&tx, id).map_err(e)?.ok_or("Order not found")?;
    tx.commit().map_err(e)?;
    Ok(out)
}

pub(crate) fn complete_order_tx(tx: &Transaction, id: &str, payment_method: &str, user: &str) -> Result<(), String> {
    let (store_id, _) = order_store_status(tx, id)?;
    let now = now_ms(tx).map_err(e)?;
    tx.execute(
        "UPDATE orders SET status = 'completed', payment_status = 'paid', payment_method = ?2, updated_at = ?3,
            modified_at = ?3, modified_by = ?4 WHERE id = ?1",
        params![id, payment_method, now, user],
    )
    .map_err(e)?;
    consume_order(tx, id, user).map_err(e)?;
    enqueue(tx, &store_id, E_ORDER, id, "complete", &json!({ "payment_method": payment_method })).map_err(e)
}

pub fn complete_order(conn: &mut Connection, id: &str, payment_method: &str, user: &str) -> Result<Value, String> {
    let tx = conn.transaction().map_err(e)?;
    complete_order_tx(&tx, id, payment_method, user)?;
    let out = get_order(&tx, id).map_err(e)?.ok_or("Order not found")?;
    tx.commit().map_err(e)?;
    Ok(out)
}

pub fn cancel_order(conn: &mut Connection, id: &str, user: &str, reason: &str) -> Result<Value, String> {
    let tx = conn.transaction().map_err(e)?;
    let (store_id, status) = order_store_status(&tx, id)?;
    if status == "cancelled" {
        return Err("Order is already cancelled".into());
    }
    // GST guard: an invoice from a previous return period needs a credit note.
    let bill: Option<(Option<String>, String)> = tx
        .query_row(
            "SELECT fy, generated_at FROM bills WHERE order_id = ?1 AND COALESCE(status, 'active') = 'active' LIMIT 1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(e)?;
    if let Some((Some(fy), generated)) = bill {
        if !fy.is_empty() {
            let gen_unix: i64 = tx
                .query_row("SELECT CAST(strftime('%s', ?1) AS INTEGER)", [&generated], |r| r.get(0))
                .map_err(e)?;
            if gst::ist_year_month(gen_unix) != gst::ist_year_month(gst::now_unix()) {
                return Err("This invoice belongs to a previous return period. Issue a credit note instead.".into());
            }
        }
    }
    let now = now_ms(&tx).map_err(e)?;
    tx.execute(
        "UPDATE orders SET status = 'cancelled', cancelled_at = ?2, updated_at = ?2, modified_at = ?2, modified_by = ?3 WHERE id = ?1",
        params![id, now, user],
    )
    .map_err(e)?;
    tx.execute(
        "UPDATE bills SET status = 'cancelled', cancelled_at = ?2, cancel_reason = NULLIF(?3, ''), modified_by = ?4
         WHERE order_id = ?1 AND COALESCE(status, 'active') = 'active'",
        params![id, now, reason, user],
    )
    .map_err(e)?;
    reverse_consumption(&tx, id).map_err(e)?;
    enqueue(&tx, &store_id, E_ORDER, id, "cancel", &json!({ "reason": reason })).map_err(e)?;
    let out = get_order(&tx, id).map_err(e)?.ok_or("Order not found")?;
    tx.commit().map_err(e)?;
    Ok(out)
}

pub fn merge_orders(conn: &mut Connection, id: &str, other: &str, user: &str) -> Result<Value, String> {
    if other.is_empty() || other == id {
        return Err("A different order to combine is required".into());
    }
    let tx = conn.transaction().map_err(e)?;
    struct Side {
        store: String,
        status: String,
        total: f64,
        tax: f64,
        discount: f64,
        name: String,
        number: i64,
    }
    let read = |oid: &str| -> Result<Side, String> {
        tx.query_row(
            "SELECT store_id, status, COALESCE(total_amount,0), COALESCE(tax_amount,0), COALESCE(discount_amount,0),
                    COALESCE(table_name, ''), COALESCE(table_number, 0) FROM orders WHERE id = ?1",
            [oid],
            |r| {
                Ok(Side {
                    store: r.get(0)?,
                    status: r.get(1)?,
                    total: r.get(2)?,
                    tax: r.get(3)?,
                    discount: r.get(4)?,
                    name: r.get(5)?,
                    number: r.get(6)?,
                })
            },
        )
        .optional()
        .map_err(e)?
        .ok_or_else(|| "Order not found".to_string())
    };
    let p = read(id)?;
    let s = read(other)?;
    if p.store != s.store {
        return Err("Order not found".into());
    }
    if p.status != "active" || s.status != "active" {
        return Err("Only active orders can be combined".into());
    }
    let label = |name: &str, num: i64| if name.is_empty() { num.to_string() } else { name.to_string() };
    let combined = format!("{} + {}", label(&p.name, p.number), label(&s.name, s.number));
    let now = now_ms(&tx).map_err(e)?;
    tx.execute("UPDATE order_items SET order_id = ?1 WHERE order_id = ?2", params![id, other]).map_err(e)?;
    tx.execute(
        "UPDATE orders SET total_amount = COALESCE(total_amount,0) + ?2, tax_amount = COALESCE(tax_amount,0) + ?3,
            discount_amount = COALESCE(discount_amount,0) + ?4, table_name = ?5, updated_at = ?6, modified_at = ?6, modified_by = ?7
         WHERE id = ?1",
        params![id, s.total, s.tax, s.discount, combined, now, user],
    )
    .map_err(e)?;
    tx.execute(
        "UPDATE orders SET status = 'merged', updated_at = ?2, modified_at = ?2, modified_by = ?3 WHERE id = ?1",
        params![other, now, user],
    )
    .map_err(e)?;
    enqueue(&tx, &p.store, E_ORDER, id, "merge", &json!({ "merge_order_id": other })).map_err(e)?;
    let out = get_order(&tx, id).map_err(e)?.ok_or("Order not found")?;
    tx.commit().map_err(e)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local_db::bills::{self, BillOptions};

    pub(crate) fn db() -> Connection {
        let p = std::env::temp_dir().join(format!("mario_pos_{}_{}.db", std::process::id(), uuid::Uuid::new_v4()));
        let c = crate::local_db::open_at(&p).unwrap().conn.into_inner().unwrap();
        c.execute_batch(
            "INSERT INTO stores (id, name, tax_enabled, gst_registration_type, state_code, gstin, prices_include_tax, default_sac_code, invoice_prefix)
               VALUES ('s1', 'Cafe', 1, 'regular', '29', '29ABCDE1234F1Z5', 0, '996331', 'INV');
             INSERT INTO categories (id, store_id, name) VALUES ('c1', 's1', 'Drinks');
             INSERT INTO items (id, store_id, category_id, name, price, tax_percent, tax_category, hsn_code)
               VALUES ('i1', 's1', 'c1', 'Lemonade', 100, 5, 'taxable', ''),
                      ('i2', 's1', 'c1', 'Water', 20, 18, 'taxable', '2201'),
                      ('x1', 's2', NULL, 'Other store item', 10, 0, 'taxable', '');
             INSERT INTO tables (id, store_id, number, name, seats, is_active) VALUES ('t7', 's1', 7, '7A', 4, 1);
             INSERT INTO raw_materials (id, store_id, name, unit, current_stock, is_active) VALUES ('m1', 's1', 'Lemon', 'pcs', 0, 1);
             INSERT INTO item_recipes (id, store_id, item_id, material_id, quantity, is_active) VALUES ('r1', 's1', 'i1', 'm1', 2, 1);
             INSERT INTO raw_material_transactions (id, store_id, material_id, type, quantity, transaction_date, created_at, is_active)
               VALUES ('open', 's1', 'm1', 'adjustment', 50, '2026-01-01T00:00:00.000', '2026-01-01T00:00:00.000', 1);",
        )
        .unwrap();
        recompute_material(&c, "m1").unwrap();
        c
    }

    pub(crate) fn add_block(c: &Connection) {
        let fy = gst::fy_code(gst::now_unix());
        bills::add_block(c, "s1", &json!({"id": "blk1", "fy": fy, "prefix": "INV", "startSeq": 41, "endSeq": 43})).unwrap();
    }

    fn input(items: Value) -> OrderInput {
        serde_json::from_value(json!({ "tableId": "t7", "tableNumber": 7, "totalAmount": 220, "items": items })).unwrap()
    }

    fn outbox(c: &Connection) -> Vec<(String, String)> {
        let mut st = c.prepare("SELECT entity, operation FROM outbox ORDER BY created_at, rowid").unwrap();
        st.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().collect::<Result<_, _>>().unwrap()
    }

    fn stock(c: &Connection) -> f64 {
        c.query_row("SELECT current_stock FROM raw_materials WHERE id = 'm1'", [], |r| r.get(0)).unwrap()
    }

    #[test]
    fn create_update_and_json_shape() {
        let mut c = db();
        let o = create_order(&mut c, "s1", "u1", input(json!([
            {"itemId": "i1", "quantity": 2, "unitPrice": 0, "item": {"price": 100, "taxPercent": 5}},
            {"itemId": "i2", "quantity": 1, "unitPrice": 20, "notes": "cold"}]))).unwrap();
        assert_eq!(o["status"], "active");
        assert_eq!(o["tableName"], "7A", "table label snapshotted");
        assert_eq!(o["orderSource"], "pos");
        assert_eq!(o["items"][0]["unitPrice"], 100.0, "0 price falls back to nested item price");
        assert_eq!(o["items"][0]["taxPercent"], 5.0);
        assert_eq!(o["items"][1]["item"]["categoryName"], "Drinks");
        assert_eq!(o["items"][1]["item"]["taxPercent"], 18.0, "item tax rate survives the round trip");
        assert_eq!(o["items"][1]["item"]["taxCategory"], "taxable");
        let id = o["id"].as_str().unwrap().to_string();
        let u = update_order(&mut c, &id, "u1", &json!({"customerName": " Asha ", "items": [{"itemId": "i1", "quantity": 3, "unitPrice": 100}]})).unwrap();
        assert_eq!((u["customerName"].as_str(), u["items"].as_array().unwrap().len()), (Some("Asha"), 1));
        assert!(update_order(&mut c, &id, "u1", &json!({"items": [{"itemId": "x1", "quantity": 1}]})).is_err(), "foreign item");
        assert!(create_order(&mut c, "s1", "u1", serde_json::from_value(json!({"tableId": "nope"})).unwrap()).is_err());
        assert_eq!(outbox(&c), [("order".into(), "create".into()), ("order".into(), "update".into())]);
        let listed = list_orders(&c, "s1", &OrderQuery { status: Some("active".into()), ..Default::default() }).unwrap();
        assert_eq!(listed.len(), 1);
    }

    #[test]
    fn save_print_bills_from_reserved_block_and_consumes_stock() {
        let mut c = db();
        let o = create_order(&mut c, "s1", "u1", input(json!([{"itemId": "i1", "quantity": 2}, {"itemId": "i2", "quantity": 1}]))).unwrap();
        let id = o["id"].as_str().unwrap().to_string();
        // No numbers reserved yet: billing refuses (the command then reserves).
        assert_eq!(bills::save_print(&mut c, "s1", "u1", &id, BillOptions::default()).unwrap_err(), bills::NO_INVOICE_NUMBERS);
        assert_eq!(get_order(&c, &id).unwrap().unwrap()["status"], "active", "nothing half-done");
        add_block(&c);
        let done = bills::save_print(&mut c, "s1", "u1", &id, BillOptions { payment_method: Some("cash".into()), ..Default::default() }).unwrap();
        let fy = gst::fy_code(gst::now_unix());
        assert_eq!(done["status"], "completed");
        assert_eq!(done["paymentMethod"], "cash");
        let b = &done["bill"];
        assert_eq!(b["invoiceNo"], format!("INV/{fy}/00041"));
        // Same numbers as the engine: 200 @5% + 20 @18% exclusive, intra-state.
        let expect = gst::compute(&gst::Input {
            store: gst::StoreProfile { registration_type: "regular".into(), tax_enabled: true, prices_include_tax: false,
                                       state_code: "29".into(), gstin: "29ABCDE1234F1Z5".into() },
            lines: vec![
                gst::LineInput { item_id: "i1".into(), name: "Lemonade".into(), hsn: "996331".into(), quantity: 2.0, unit_price: 100.0, tax_rate: 5.0, tax_category: "taxable".into() },
                gst::LineInput { item_id: "i2".into(), name: "Water".into(), hsn: "2201".into(), quantity: 1.0, unit_price: 20.0, tax_rate: 18.0, tax_category: "taxable".into() },
            ],
            ..Default::default()
        }).unwrap();
        assert_eq!(b["total"], expect.total);
        assert_eq!(b["cgst"], expect.cgst);
        assert_eq!(b["documentType"], "tax_invoice");
        assert_eq!(b["placeOfSupplyName"], "Karnataka");
        assert_eq!(b["lines"][1]["unit"], "NOS");
        assert_eq!(b["taxSummary"].as_array().unwrap().len(), 2);
        assert_eq!(stock(&c), 46.0, "2 lemonades x 2 lemons consumed");
        // Idempotent: billing the same order again returns the same bill.
        let again = bills::create_bill(&mut c, "s1", "u1", &id, BillOptions::default()).unwrap();
        assert_eq!(again["invoiceNo"], b["invoiceNo"]);
        assert_eq!(bills::peek_invoice_no(&c, "s1").unwrap().unwrap(), format!("INV/{fy}/00042"));
        let ops: Vec<String> = outbox(&c).iter().map(|(e, o)| format!("{e}:{o}")).collect();
        assert_eq!(ops, ["order:create", "bill:issue", "order:complete"]);
    }

    #[test]
    fn parcel_and_ebill_are_all_or_nothing() {
        let mut c = db();
        let p: OrderInput = serde_json::from_value(json!({"items": [{"itemId": "i2", "quantity": 1}], "totalAmount": 20})).unwrap();
        assert!(bills::order_bill_complete(&mut c, "s1", "u1", p.clone(), BillOptions::default(), true).is_err());
        let n: i64 = c.query_row("SELECT COUNT(*) FROM orders", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 0, "failed bill leaves no orphan order");
        add_block(&c);
        let out = bills::order_bill_complete(&mut c, "s1", "u1", p, BillOptions { payment_method: Some("upi".into()), ..Default::default() }, true).unwrap();
        assert_eq!((out["orderType"].as_str(), out["status"].as_str(), out["tableNumber"].as_i64()), (Some("parcel"), Some("completed"), Some(0)));
        assert!(out["bill"]["invoiceNo"].as_str().unwrap().ends_with("/00041"));
        let bad_gstin = BillOptions { buyer_gstin: Some("29AAACT2727Q1ZX".into()), ..Default::default() };
        let e: OrderInput = serde_json::from_value(json!({"items": [{"itemId": "i1", "quantity": 1}]})).unwrap();
        let err = bills::order_bill_complete(&mut c, "s1", "u1", e, bad_gstin, false).unwrap_err();
        assert!(err.contains("invalid buyer GSTIN"), "{err}");
        assert!(bills::peek_invoice_no(&c, "s1").unwrap().unwrap().ends_with("/00042"), "failed bill burns no number");
    }

    #[test]
    fn cancel_restores_stock_cancels_bill_and_respects_gst_period() {
        let mut c = db();
        add_block(&c);
        let o = create_order(&mut c, "s1", "u1", input(json!([{"itemId": "i1", "quantity": 3}]))).unwrap();
        let id = o["id"].as_str().unwrap().to_string();
        let done = bills::save_print(&mut c, "s1", "u1", &id, BillOptions::default()).unwrap();
        assert_eq!(stock(&c), 44.0);
        let cancelled = cancel_order(&mut c, &id, "u1", "wrong table").unwrap();
        assert_eq!(cancelled["status"], "cancelled");
        assert_eq!(stock(&c), 50.0, "consumption reversed");
        let bill = bills::get_bill(&c, done["bill"]["id"].as_str().unwrap()).unwrap().unwrap();
        assert_eq!((bill["status"].as_str(), bill["cancelReason"].as_str()), (Some("cancelled"), Some("wrong table")));
        assert!(cancel_order(&mut c, &id, "u1", "").is_err(), "already cancelled");
        // A bill from a previous month can't be cancelled (credit note instead).
        let o2 = create_order(&mut c, "s1", "u1", input(json!([{"itemId": "i2", "quantity": 1}]))).unwrap();
        let id2 = o2["id"].as_str().unwrap().to_string();
        let b2 = bills::save_print(&mut c, "s1", "u1", &id2, BillOptions::default()).unwrap();
        c.execute("UPDATE bills SET generated_at = '2020-01-15T10:00:00.000' WHERE id = ?1", [b2["bill"]["id"].as_str().unwrap()]).unwrap();
        assert!(cancel_order(&mut c, &id2, "u1", "").unwrap_err().contains("credit note"));
    }

    #[test]
    fn merge_and_completed_item_edit() {
        let mut c = db();
        let a = create_order(&mut c, "s1", "u1", input(json!([{"itemId": "i1", "quantity": 1}]))).unwrap();
        let b: OrderInput = serde_json::from_value(json!({"tableNumber": 9, "totalAmount": 40, "items": [{"itemId": "i2", "quantity": 2}]})).unwrap();
        let b = create_order(&mut c, "s1", "u1", b).unwrap();
        let (ida, idb) = (a["id"].as_str().unwrap().to_string(), b["id"].as_str().unwrap().to_string());
        let m = merge_orders(&mut c, &ida, &idb, "u1").unwrap();
        assert_eq!((m["tableName"].as_str(), m["totalAmount"].as_f64(), m["items"].as_array().unwrap().len()), (Some("7A + 9"), Some(260.0), 2));
        assert_eq!(get_order(&c, &idb).unwrap().unwrap()["status"], "merged");
        assert!(merge_orders(&mut c, &ida, &idb, "u1").is_err(), "merged order is no longer active");
        // Editing a completed order's items re-syncs consumption.
        complete_order(&mut c, &ida, "cash", "u1").unwrap();
        assert_eq!(stock(&c), 48.0);
        update_order(&mut c, &ida, "u1", &json!({"items": [{"itemId": "i1", "quantity": 4, "unitPrice": 100}]})).unwrap();
        assert_eq!(stock(&c), 42.0);
    }

    #[test]
    fn cloud_order_echo_replaces_items_and_optimistic_consumption() {
        let mut c = db();
        let o = create_order(&mut c, "s1", "u1", input(json!([{"itemId": "i1", "quantity": 2}]))).unwrap();
        let id = o["id"].as_str().unwrap().to_string();
        complete_order(&mut c, &id, "cash", "u1").unwrap();
        assert_eq!(stock(&c), 46.0);
        c.execute("UPDATE outbox SET status = 'synced'", []).unwrap(); // pushed + acked
        let events = vec![
            json!({"id": 1, "entity": "order", "op": "upsert", "entityId": id, "payload": {
                "id": id, "store_id": "s1", "status": "completed", "table_number": 7, "total_amount": 200,
                "created_at": "2026-12-07T08:00:00.123456", "items": [
                    {"id": 901, "order_id": id, "item_id": "i1", "quantity": 2, "unit_price": 100, "tax_percent": 5},
                    {"id": 902, "order_id": id, "item_id": "i2", "quantity": 1, "unit_price": 20, "tax_percent": 18}]}}),
            json!({"id": 2, "entity": "raw_material_transaction", "op": "upsert", "entityId": "cloud-c1", "payload": {
                "id": "cloud-c1", "store_id": "s1", "material_id": "m1", "type": "consumption", "quantity": -4,
                "reference_id": id, "transaction_date": "2026-12-07T08:01:00", "created_at": "2026-12-07T08:01:00", "is_active": true}}),
        ];
        crate::sync::apply_events(&mut c, &events).unwrap();
        let got = get_order(&c, &id).unwrap().unwrap();
        assert_eq!(got["items"].as_array().unwrap().len(), 2, "children replaced from payload");
        let opt: i64 = c.query_row("SELECT COUNT(*) FROM raw_material_transactions WHERE id LIKE 'opt-%'", [], |r| r.get(0)).unwrap();
        assert_eq!(opt, 0, "optimistic consumption dropped");
        assert_eq!(stock(&c), 46.0, "cloud row now carries the deduction");
    }
}
