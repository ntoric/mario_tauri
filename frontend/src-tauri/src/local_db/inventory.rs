//! Native raw materials, purchases (batches), stock ledger and item recipes.
//!
//! The cloud is authoritative for derived inventory state (current stock,
//! running balance, average cost, FIFO batch remainders), so writes here are
//! *optimistic*: they update the local DB with the same formulas the cloud
//! uses (`backend/internal/repository/inventory.go`) and queue an operation
//! in the outbox. The cloud applies the operation with its own code and the
//! resulting rows sync back, replacing the optimistic values.
//!
//! Differences while offline, all corrected on sync:
//! - a purchase is always a new local batch; the cloud may merge it into an
//!   existing batch with the same unit cost and expiry;
//! - "adjust stock to X" is recorded as the delta from the local stock.

use std::collections::HashSet;

use rusqlite::{params, Connection, OptionalExtension, Row, Transaction};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tauri::{AppHandle, State};

use super::catalog::{enqueue, now_iso, with_conn, write};
use super::LocalDb;

pub const E_MATERIAL: &str = "raw_material";
pub const E_PURCHASE: &str = "raw_material_purchase";
pub const E_TXN: &str = "raw_material_transaction";
pub const E_RECIPE: &str = "item_recipe";

const ISO: &str = "%Y-%m-%dT%H:%M:%SZ";

// ---------------------------------------------------------------- DTOs

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MaterialDto {
    pub id: String,
    pub store_id: String,
    pub name: String,
    pub unit: String,
    pub description: String,
    pub current_stock: f64,
    pub min_stock: f64,
    pub avg_cost: f64,
    pub is_active: bool,
    pub created_at: Option<String>,
    pub updated_at: Option<String>,
    pub created_by: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PurchaseDto {
    pub id: String,
    pub store_id: String,
    pub material_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub material_name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub material_unit: String,
    pub quantity: f64,
    pub unit_cost: f64,
    pub total_cost: f64,
    pub remaining_qty: f64,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub expiry_date: String,
    pub vendor: String,
    pub invoice_number: String,
    pub purchase_date: String,
    pub payment_method: String,
    pub notes: String,
    pub is_active: bool,
    pub created_at: Option<String>,
    pub updated_at: Option<String>,
    pub created_by: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TxnDto {
    pub id: String,
    pub store_id: String,
    pub material_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub material_name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub material_unit: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub quantity: f64,
    pub stock_after: f64,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub reference_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub item_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub item_name: String,
    pub unit_cost: f64,
    pub notes: String,
    pub transaction_date: String,
    pub is_active: bool,
    pub created_at: Option<String>,
    pub created_by: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecipeLineDto {
    pub id: String,
    pub store_id: String,
    pub item_id: String,
    pub material_id: String,
    pub material_name: String,
    pub material_unit: String,
    pub material_avg_cost: f64,
    pub quantity: f64,
    pub line_cost: f64,
    pub is_active: bool,
    pub created_at: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MaterialInput {
    pub name: Option<String>,
    pub unit: Option<String>,
    pub description: Option<String>,
    pub min_stock: Option<f64>,
    pub avg_cost: Option<f64>,
    pub opening_stock: Option<f64>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PurchaseInput {
    pub material_id: Option<String>,
    pub quantity: Option<f64>,
    pub unit_cost: Option<f64>,
    pub total_cost: Option<f64>,
    pub vendor: Option<String>,
    pub invoice_number: Option<String>,
    pub purchase_date: Option<String>,
    pub payment_method: Option<String>,
    pub notes: Option<String>,
    pub expiry_date: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TxnInput {
    pub material_id: Option<String>,
    #[serde(rename = "type")]
    pub kind: Option<String>,
    pub quantity: Option<f64>,
    pub unit_cost: Option<f64>,
    pub notes: Option<String>,
    pub transaction_date: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecipeLineInput {
    pub material_id: String,
    pub quantity: f64,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TxnQuery {
    pub material_id: Option<String>,
    #[serde(rename = "type")]
    pub kind: Option<String>,
    pub start_date: Option<String>,
    pub end_date: Option<String>,
    pub page: Option<i64>,
    pub limit: Option<i64>,
}

// ---------------------------------------------------------- formulas

fn e(err: rusqlite::Error) -> String {
    err.to_string()
}

/// Normalise any ISO/SQL timestamp, keeping milliseconds (ledger ordering).
fn ts_ms(conn: &Connection, s: &str) -> Result<String, String> {
    conn.query_row(
        "SELECT strftime('%Y-%m-%dT%H:%M:%f', ?1)",
        [s.trim()],
        |r| r.get::<_, Option<String>>(0),
    )
    .map_err(e)?
    .ok_or_else(|| format!("Invalid date: {s}"))
}

fn ts_or_now(conn: &Connection, s: Option<&str>) -> Result<String, String> {
    match s.map(str::trim).filter(|s| !s.is_empty()) {
        Some(v) => ts_ms(conn, v),
        None => ts_ms(conn, "now"),
    }
}

fn valid_ymd(s: &str) -> bool {
    let b = s.as_bytes();
    s.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && s.chars()
            .enumerate()
            .all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit())
}

/// Same as the cloud's recomputeMaterial: running balance per ledger row
/// (ordered by date, created_at, id), stock = ledger sum, avg cost =
/// weighted average of active purchases.
pub fn recompute_material(tx: &Connection, material_id: &str) -> rusqlite::Result<()> {
    tx.execute(
        "WITH b AS (
            SELECT id, SUM(quantity) OVER (ORDER BY transaction_date, created_at, id) AS bal
            FROM raw_material_transactions WHERE material_id = ?1 AND is_active = 1)
         UPDATE raw_material_transactions SET stock_after = (SELECT bal FROM b WHERE b.id = raw_material_transactions.id)
         WHERE material_id = ?1 AND is_active = 1",
        [material_id],
    )?;
    tx.execute(
        "UPDATE raw_materials SET
            current_stock = COALESCE((SELECT SUM(quantity) FROM raw_material_transactions
                                      WHERE material_id = ?1 AND is_active = 1), 0),
            avg_cost = COALESCE((SELECT SUM(total_cost) / NULLIF(SUM(quantity), 0) FROM raw_material_purchases
                                 WHERE material_id = ?1 AND is_active = 1), 0)
         WHERE id = ?1",
        [material_id],
    )?;
    Ok(())
}

/// Recompute every material of a store (after a snapshot).
pub fn recompute_store(tx: &Connection, store_id: &str) -> rusqlite::Result<()> {
    let ids: Vec<String> = {
        let mut st = tx.prepare("SELECT id FROM raw_materials WHERE store_id = ?1")?;
        let rows = st.query_map([store_id], |r| r.get(0))?;
        rows.collect::<Result<_, _>>()?
    };
    for id in ids {
        recompute_material(tx, &id)?;
    }
    Ok(())
}

/// Cloud's allocateStockOut: drain batches oldest-first.
fn allocate_stock_out(tx: &Transaction, material_id: &str, amount: f64) -> rusqlite::Result<()> {
    if amount <= 0.0 {
        return Ok(());
    }
    let batches: Vec<(String, f64)> = {
        let mut st = tx.prepare(
            "SELECT id, remaining_qty FROM raw_material_purchases
             WHERE material_id = ?1 AND is_active = 1 AND remaining_qty > 0
             ORDER BY expiry_date NULLS LAST, purchase_date, created_at, id",
        )?;
        let rows = st.query_map([material_id], |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.collect::<Result<_, _>>()?
    };
    let mut left = amount;
    for (id, rem) in batches {
        if left <= 0.0 {
            break;
        }
        let take = rem.min(left);
        tx.execute(
            "UPDATE raw_material_purchases SET remaining_qty = remaining_qty - ?1 WHERE id = ?2",
            params![take, id],
        )?;
        left -= take;
    }
    Ok(())
}

fn material_store_active(
    conn: &Connection,
    material_id: &str,
) -> rusqlite::Result<Option<(String, bool, f64, f64)>> {
    conn.query_row(
        "SELECT store_id, is_active, current_stock, avg_cost FROM raw_materials WHERE id = ?1",
        [material_id],
        |r| {
            Ok((
                r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                r.get::<_, i64>(1)? != 0,
                r.get(2)?,
                r.get(3)?,
            ))
        },
    )
    .optional()
}

fn require_material(
    conn: &Connection,
    material_id: &str,
    store_id: &str,
) -> Result<(f64, f64), String> {
    match material_store_active(conn, material_id).map_err(e)? {
        Some((s, true, stock, avg)) if s == store_id => Ok((stock, avg)),
        _ => Err("Invalid material".into()),
    }
}

// ------------------------------------------------------------- readers

fn material_from_row(r: &Row) -> rusqlite::Result<MaterialDto> {
    Ok(MaterialDto {
        id: r.get("id")?,
        store_id: r.get::<_, Option<String>>("store_id")?.unwrap_or_default(),
        name: r.get::<_, Option<String>>("name")?.unwrap_or_default(),
        unit: r
            .get::<_, Option<String>>("unit")?
            .unwrap_or_else(|| "pcs".into()),
        description: r
            .get::<_, Option<String>>("description")?
            .unwrap_or_default(),
        current_stock: r.get::<_, Option<f64>>("current_stock")?.unwrap_or(0.0),
        min_stock: r.get::<_, Option<f64>>("min_stock")?.unwrap_or(0.0),
        avg_cost: r.get::<_, Option<f64>>("avg_cost")?.unwrap_or(0.0),
        is_active: r.get::<_, Option<i64>>("is_active")?.unwrap_or(1) != 0,
        created_at: r.get("created_at_iso")?,
        updated_at: r.get("updated_at_iso")?,
        created_by: r
            .get::<_, Option<String>>("created_by")?
            .unwrap_or_default(),
    })
}

fn purchase_from_row(r: &Row) -> rusqlite::Result<PurchaseDto> {
    Ok(PurchaseDto {
        id: r.get("id")?,
        store_id: r.get::<_, Option<String>>("store_id")?.unwrap_or_default(),
        material_id: r
            .get::<_, Option<String>>("material_id")?
            .unwrap_or_default(),
        material_name: r
            .get::<_, Option<String>>("material_name")?
            .unwrap_or_default(),
        material_unit: r
            .get::<_, Option<String>>("material_unit")?
            .unwrap_or_default(),
        quantity: r.get::<_, Option<f64>>("quantity")?.unwrap_or(0.0),
        unit_cost: r.get::<_, Option<f64>>("unit_cost")?.unwrap_or(0.0),
        total_cost: r.get::<_, Option<f64>>("total_cost")?.unwrap_or(0.0),
        remaining_qty: r.get::<_, Option<f64>>("remaining_qty")?.unwrap_or(0.0),
        expiry_date: r
            .get::<_, Option<String>>("expiry_date")?
            .map(|d| d.chars().take(10).collect())
            .unwrap_or_default(),
        vendor: r.get::<_, Option<String>>("vendor")?.unwrap_or_default(),
        invoice_number: r
            .get::<_, Option<String>>("invoice_number")?
            .unwrap_or_default(),
        purchase_date: r
            .get::<_, Option<String>>("purchase_date_iso")?
            .unwrap_or_default(),
        payment_method: r
            .get::<_, Option<String>>("payment_method")?
            .unwrap_or_default(),
        notes: r.get::<_, Option<String>>("notes")?.unwrap_or_default(),
        is_active: r.get::<_, Option<i64>>("is_active")?.unwrap_or(1) != 0,
        created_at: r.get("created_at_iso")?,
        updated_at: r.get("updated_at_iso")?,
        created_by: r
            .get::<_, Option<String>>("created_by")?
            .unwrap_or_default(),
    })
}

fn txn_from_row(r: &Row) -> rusqlite::Result<TxnDto> {
    Ok(TxnDto {
        id: r.get("id")?,
        store_id: r.get::<_, Option<String>>("store_id")?.unwrap_or_default(),
        material_id: r
            .get::<_, Option<String>>("material_id")?
            .unwrap_or_default(),
        material_name: r
            .get::<_, Option<String>>("material_name")?
            .unwrap_or_default(),
        material_unit: r
            .get::<_, Option<String>>("material_unit")?
            .unwrap_or_default(),
        kind: r.get::<_, Option<String>>("type")?.unwrap_or_default(),
        quantity: r.get::<_, Option<f64>>("quantity")?.unwrap_or(0.0),
        stock_after: r.get::<_, Option<f64>>("stock_after")?.unwrap_or(0.0),
        reference_id: r
            .get::<_, Option<String>>("reference_id")?
            .unwrap_or_default(),
        item_id: r.get::<_, Option<String>>("item_id")?.unwrap_or_default(),
        item_name: r.get::<_, Option<String>>("item_name")?.unwrap_or_default(),
        unit_cost: r.get::<_, Option<f64>>("unit_cost")?.unwrap_or(0.0),
        notes: r.get::<_, Option<String>>("notes")?.unwrap_or_default(),
        transaction_date: r
            .get::<_, Option<String>>("transaction_date_iso")?
            .unwrap_or_default(),
        is_active: r.get::<_, Option<i64>>("is_active")?.unwrap_or(1) != 0,
        created_at: r.get("created_at_iso")?,
        created_by: r
            .get::<_, Option<String>>("created_by")?
            .unwrap_or_default(),
    })
}

fn material_select() -> String {
    format!(
        "SELECT *, strftime('{ISO}', created_at) AS created_at_iso, strftime('{ISO}', updated_at) AS updated_at_iso
         FROM raw_materials"
    )
}

fn purchase_select() -> String {
    format!(
        "SELECT p.*, m.name AS material_name, m.unit AS material_unit,
                strftime('{ISO}', p.purchase_date) AS purchase_date_iso,
                strftime('{ISO}', p.created_at) AS created_at_iso,
                strftime('{ISO}', p.updated_at) AS updated_at_iso
         FROM raw_material_purchases p LEFT JOIN raw_materials m ON m.id = p.material_id"
    )
}

fn txn_select() -> String {
    format!(
        "SELECT t.*, m.name AS material_name, m.unit AS material_unit, i.name AS item_name,
                strftime('{ISO}', t.transaction_date) AS transaction_date_iso,
                strftime('{ISO}', t.created_at) AS created_at_iso
         FROM raw_material_transactions t
         LEFT JOIN raw_materials m ON m.id = t.material_id
         LEFT JOIN items i ON i.id = t.item_id"
    )
}

pub fn get_material(conn: &Connection, id: &str) -> rusqlite::Result<Option<MaterialDto>> {
    conn.query_row(
        &format!("{} WHERE id = ?1", material_select()),
        [id],
        material_from_row,
    )
    .optional()
}

fn get_purchase(conn: &Connection, id: &str) -> rusqlite::Result<Option<PurchaseDto>> {
    conn.query_row(
        &format!("{} WHERE p.id = ?1", purchase_select()),
        [id],
        purchase_from_row,
    )
    .optional()
}

pub fn list_materials(conn: &Connection, store_id: &str) -> rusqlite::Result<Vec<MaterialDto>> {
    let mut st = conn.prepare(&format!(
        "{} WHERE store_id = ?1 AND is_active = 1 ORDER BY name",
        material_select()
    ))?;
    let rows = st.query_map([store_id], material_from_row)?;
    rows.collect()
}

pub fn list_purchases(
    conn: &Connection,
    store_id: &str,
    material_id: Option<&str>,
    start: Option<&str>,
    end: Option<&str>,
) -> Result<Vec<PurchaseDto>, String> {
    let norm = |v: Option<&str>| -> Result<Option<String>, String> {
        v.filter(|s| !s.trim().is_empty())
            .map(|s| ts_ms(conn, s))
            .transpose()
    };
    let (start, end) = (norm(start)?, norm(end)?);
    let mut st = conn
        .prepare(&format!(
            "{} WHERE p.store_id = ?1 AND p.is_active = 1
               AND (?2 IS NULL OR p.material_id = ?2)
               AND (?3 IS NULL OR p.purchase_date >= ?3)
               AND (?4 IS NULL OR p.purchase_date <= ?4)
             ORDER BY p.purchase_date DESC, p.created_at DESC",
            purchase_select()
        ))
        .map_err(e)?;
    let mat = material_id.filter(|s| !s.is_empty());
    let rows = st
        .query_map(params![store_id, mat, start, end], purchase_from_row)
        .map_err(e)?;
    rows.collect::<Result<_, _>>().map_err(e)
}

/// Like the cloud: an array, or `{ items, total }` when page/limit is given.
pub fn list_transactions(conn: &Connection, store_id: &str, q: &TxnQuery) -> Result<Value, String> {
    let norm = |v: &Option<String>| -> Result<Option<String>, String> {
        v.as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(|s| ts_ms(conn, s))
            .transpose()
    };
    let (start, end) = (norm(&q.start_date)?, norm(&q.end_date)?);
    let mat = q.material_id.as_deref().filter(|s| !s.is_empty());
    let kind = q.kind.as_deref().filter(|s| !s.is_empty());
    let filter = "WHERE t.store_id = ?1 AND t.is_active = 1
                    AND (?2 IS NULL OR t.material_id = ?2)
                    AND (?3 IS NULL OR t.type = ?3)
                    AND (?4 IS NULL OR t.transaction_date >= ?4)
                    AND (?5 IS NULL OR t.transaction_date <= ?5)";
    let order = "ORDER BY t.transaction_date DESC, t.created_at DESC";
    let paged = q.page.is_some() || q.limit.is_some();
    let (limit, offset) = if paged {
        let page = q.page.unwrap_or(1).max(1);
        let limit = q.limit.unwrap_or(50).clamp(1, 500);
        (limit, (page - 1) * limit)
    } else {
        (-1, 0)
    };
    let mut st = conn
        .prepare(&format!(
            "{} {filter} {order} LIMIT ?6 OFFSET ?7",
            txn_select()
        ))
        .map_err(e)?;
    let rows = st
        .query_map(
            params![store_id, mat, kind, start, end, limit, offset],
            txn_from_row,
        )
        .map_err(e)?;
    let items: Vec<TxnDto> = rows.collect::<Result<_, _>>().map_err(e)?;
    if !paged {
        return Ok(json!(items));
    }
    let total: i64 = conn
        .query_row(
            &format!("SELECT COUNT(*) FROM raw_material_transactions t {filter}"),
            params![store_id, mat, kind, start, end],
            |r| r.get(0),
        )
        .map_err(e)?;
    Ok(json!({ "items": items, "total": total }))
}

pub fn get_recipe(conn: &Connection, item_id: &str) -> rusqlite::Result<Vec<RecipeLineDto>> {
    let mut st = conn.prepare(&format!(
        "SELECT rc.*, COALESCE(m.name, '') AS material_name, COALESCE(m.unit, '') AS material_unit,
                COALESCE(m.avg_cost, 0) AS material_avg_cost, strftime('{ISO}', rc.created_at) AS created_at_iso
         FROM item_recipes rc LEFT JOIN raw_materials m ON m.id = rc.material_id
         WHERE rc.item_id = ?1 AND rc.is_active = 1 ORDER BY m.name"
    ))?;
    let rows = st.query_map([item_id], |r| {
        let qty: f64 = r.get::<_, Option<f64>>("quantity")?.unwrap_or(0.0);
        let avg: f64 = r.get("material_avg_cost")?;
        Ok(RecipeLineDto {
            id: r.get("id")?,
            store_id: r.get::<_, Option<String>>("store_id")?.unwrap_or_default(),
            item_id: r.get::<_, Option<String>>("item_id")?.unwrap_or_default(),
            material_id: r
                .get::<_, Option<String>>("material_id")?
                .unwrap_or_default(),
            material_name: r.get("material_name")?,
            material_unit: r.get("material_unit")?,
            material_avg_cost: avg,
            quantity: qty,
            line_cost: qty * avg,
            is_active: r.get::<_, Option<i64>>("is_active")?.unwrap_or(1) != 0,
            created_at: r.get("created_at_iso")?,
        })
    })?;
    rows.collect()
}

/// Recipe cost per item (sum of qty x material avg cost) for items that have
/// a recipe — the cloud's recipe-first item cost.
pub fn recipe_costs(conn: &Connection, store_id: &str) -> rusqlite::Result<Vec<(String, f64)>> {
    let mut st = conn.prepare(
        "SELECT rc.item_id, SUM(rc.quantity * COALESCE(m.avg_cost, 0))
         FROM item_recipes rc JOIN raw_materials m ON m.id = rc.material_id
         WHERE rc.store_id = ?1 AND rc.is_active = 1 GROUP BY rc.item_id",
    )?;
    let rows = st.query_map([store_id], |r| Ok((r.get(0)?, r.get(1)?)))?;
    rows.collect()
}

// ------------------------------------------------------------ writers

/// A new ledger row.
struct NewTxn<'a> {
    id: &'a str,
    store_id: &'a str,
    material_id: &'a str,
    kind: &'a str,
    qty: f64,
    unit_cost: f64,
    reference_id: Option<&'a str>,
    notes: &'a str,
    date: &'a str,
    user: &'a str,
}

fn insert_txn(tx: &Transaction, t: NewTxn) -> rusqlite::Result<()> {
    let now = now_iso(tx)?;
    tx.execute(
        "INSERT INTO raw_material_transactions (id, store_id, material_id, type, quantity, unit_cost, reference_id,
            notes, transaction_date, is_active, created_at, created_by, modified_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 1, strftime('%Y-%m-%dT%H:%M:%f', ?10), ?11, ?10)",
        params![t.id, t.store_id, t.material_id, t.kind, t.qty, t.unit_cost, t.reference_id, t.notes, t.date, now, t.user],
    )?;
    Ok(())
}

pub fn create_material(
    conn: &mut Connection,
    store_id: &str,
    user: &str,
    input: MaterialInput,
) -> Result<MaterialDto, String> {
    let name = input.name.unwrap_or_default().trim().to_string();
    if name.is_empty() {
        return Err("Name is required".into());
    }
    let unit = input
        .unit
        .filter(|u| !u.trim().is_empty())
        .unwrap_or_else(|| "pcs".into());
    let (min, avg, opening) = (
        input.min_stock.unwrap_or(0.0),
        input.avg_cost.unwrap_or(0.0),
        input.opening_stock.unwrap_or(0.0),
    );
    if opening < 0.0 || min < 0.0 || avg < 0.0 {
        return Err("Stock values cannot be negative".into());
    }
    let description = input.description.unwrap_or_default();
    let tx = conn.transaction().map_err(e)?;
    let id = uuid::Uuid::new_v4().to_string();
    let now = now_iso(&tx).map_err(e)?;
    tx.execute(
        "INSERT INTO raw_materials (id, store_id, name, unit, description, current_stock, min_stock, avg_cost, is_active,
            created_at, updated_at, created_by, modified_at)
         VALUES (?1, ?2, ?3, ?4, ?5, 0, ?6, ?7, 1, strftime('%Y-%m-%dT%H:%M:%S', ?8), strftime('%Y-%m-%dT%H:%M:%S', ?8), ?9, ?8)",
        params![id, store_id, name, unit, description, min, avg, now, user],
    )
    .map_err(e)?;
    let opening_txn_id = uuid::Uuid::new_v4().to_string();
    let date = ts_ms(&tx, "now")?;
    if opening != 0.0 {
        // Unit cost snapshot = material avg cost, like the cloud.
        insert_txn(
            &tx,
            NewTxn {
                id: &opening_txn_id,
                store_id,
                material_id: &id,
                kind: "adjustment",
                qty: opening,
                unit_cost: avg,
                reference_id: None,
                notes: "Opening stock",
                date: &date,
                user,
            },
        )
        .map_err(e)?;
        recompute_material(&tx, &id).map_err(e)?;
    }
    enqueue(
        &tx,
        store_id,
        E_MATERIAL,
        &id,
        "create",
        &json!({ "name": name, "unit": unit, "description": description, "min_stock": min, "avg_cost": avg,
                 "opening_stock": opening, "opening_txn_id": opening_txn_id, "transaction_date": format!("{date}Z") }),
    )
    .map_err(e)?;
    let m = get_material(&tx, &id)
        .map_err(e)?
        .ok_or("Material not saved")?;
    tx.commit().map_err(e)?;
    Ok(m)
}

pub fn update_material(
    conn: &mut Connection,
    id: &str,
    user: &str,
    input: MaterialInput,
) -> Result<MaterialDto, String> {
    let tx = conn.transaction().map_err(e)?;
    let mut m = get_material(&tx, id)
        .map_err(e)?
        .ok_or("Raw material not found")?;
    if let Some(n) = input.name {
        m.name = n.trim().to_string();
    }
    if m.name.is_empty() {
        return Err("Name is required".into());
    }
    if let Some(u) = input.unit {
        m.unit = if u.trim().is_empty() { "pcs".into() } else { u };
    }
    if let Some(d) = input.description {
        m.description = d;
    }
    if let Some(v) = input.min_stock {
        m.min_stock = v;
    }
    if let Some(v) = input.avg_cost {
        m.avg_cost = v;
    }
    if m.min_stock < 0.0 || m.avg_cost < 0.0 {
        return Err("Minimum stock cannot be negative".into());
    }
    let now = now_iso(&tx).map_err(e)?;
    tx.execute(
        "UPDATE raw_materials SET name = ?2, unit = ?3, description = ?4, min_stock = ?5, avg_cost = ?6,
            updated_at = strftime('%Y-%m-%dT%H:%M:%S', ?7), modified_at = ?7, modified_by = ?8 WHERE id = ?1",
        params![id, m.name, m.unit, m.description, m.min_stock, m.avg_cost, now, user],
    )
    .map_err(e)?;
    enqueue(
        &tx,
        &m.store_id,
        E_MATERIAL,
        id,
        "update",
        &json!({ "name": m.name, "unit": m.unit, "description": m.description, "min_stock": m.min_stock, "avg_cost": m.avg_cost }),
    )
    .map_err(e)?;
    let out = get_material(&tx, id)
        .map_err(e)?
        .ok_or("Material not saved")?;
    tx.commit().map_err(e)?;
    Ok(out)
}

pub fn delete_material(conn: &mut Connection, id: &str) -> Result<(), String> {
    let tx = conn.transaction().map_err(e)?;
    let m = get_material(&tx, id)
        .map_err(e)?
        .ok_or("Raw material not found")?;
    tx.execute("UPDATE raw_materials SET is_active = 0 WHERE id = ?1", [id])
        .map_err(e)?;
    enqueue(
        &tx,
        &m.store_id,
        E_MATERIAL,
        id,
        "delete",
        &json!({ "id": id }),
    )
    .map_err(e)?;
    tx.commit().map_err(e)
}

struct PurchaseFields {
    material_id: String,
    quantity: f64,
    unit_cost: f64,
    total_cost: f64,
    vendor: String,
    invoice_number: String,
    purchase_date: String,
    payment_method: String,
    notes: String,
    expiry_date: String,
}

fn purchase_payload(f: &PurchaseFields, txn_id: Option<&str>) -> Value {
    let mut v = json!({
        "material_id": f.material_id, "quantity": f.quantity, "unit_cost": f.unit_cost, "total_cost": f.total_cost,
        "vendor": f.vendor, "invoice_number": f.invoice_number, "purchase_date": format!("{}Z", f.purchase_date),
        "payment_method": f.payment_method, "notes": f.notes, "expiry_date": f.expiry_date,
    });
    if let Some(t) = txn_id {
        v["txn_id"] = json!(t);
    }
    v
}

fn validate_purchase(f: &mut PurchaseFields) -> Result<(), String> {
    if f.quantity <= 0.0 || !f.quantity.is_finite() {
        return Err("Quantity must be greater than zero".into());
    }
    if f.unit_cost < 0.0 {
        return Err("Unit cost cannot be negative".into());
    }
    if f.total_cost <= 0.0 {
        f.total_cost = f.quantity * f.unit_cost;
    }
    if !f.expiry_date.is_empty() && !valid_ymd(&f.expiry_date) {
        return Err("Invalid expiry date (use YYYY-MM-DD)".into());
    }
    Ok(())
}

fn opt(s: &str) -> Option<&str> {
    (!s.is_empty()).then_some(s)
}

pub fn create_purchase(
    conn: &mut Connection,
    store_id: &str,
    user: &str,
    input: PurchaseInput,
) -> Result<PurchaseDto, String> {
    let tx = conn.transaction().map_err(e)?;
    let mut f = PurchaseFields {
        material_id: input.material_id.unwrap_or_default(),
        quantity: input.quantity.unwrap_or(0.0),
        unit_cost: input.unit_cost.unwrap_or(0.0),
        total_cost: input.total_cost.unwrap_or(0.0),
        vendor: input.vendor.unwrap_or_default(),
        invoice_number: input.invoice_number.unwrap_or_default(),
        purchase_date: ts_or_now(&tx, input.purchase_date.as_deref())?,
        payment_method: input.payment_method.unwrap_or_default(),
        notes: input.notes.unwrap_or_default(),
        expiry_date: input.expiry_date.unwrap_or_default().trim().to_string(),
    };
    if f.material_id.is_empty() {
        return Err("Material and a quantity greater than zero are required".into());
    }
    validate_purchase(&mut f)?;
    require_material(&tx, &f.material_id, store_id)?;
    let id = uuid::Uuid::new_v4().to_string();
    let txn_id = uuid::Uuid::new_v4().to_string();
    let now = now_iso(&tx).map_err(e)?;
    tx.execute(
        "INSERT INTO raw_material_purchases (id, store_id, material_id, quantity, remaining_qty, unit_cost, total_cost,
            vendor, invoice_number, purchase_date, expiry_date, payment_method, notes, is_active,
            created_at, updated_at, created_by, modified_at)
         VALUES (?1, ?2, ?3, ?4, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, 1,
            strftime('%Y-%m-%dT%H:%M:%f', ?13), strftime('%Y-%m-%dT%H:%M:%S', ?13), ?14, ?13)",
        params![
            id, store_id, f.material_id, f.quantity, f.unit_cost, f.total_cost, opt(&f.vendor), opt(&f.invoice_number),
            f.purchase_date, opt(&f.expiry_date), opt(&f.payment_method), opt(&f.notes), now, user
        ],
    )
    .map_err(e)?;
    insert_txn(
        &tx,
        NewTxn {
            id: &txn_id,
            store_id,
            material_id: &f.material_id,
            kind: "purchase",
            qty: f.quantity,
            unit_cost: f.unit_cost,
            reference_id: Some(&id),
            notes: &f.notes,
            date: &f.purchase_date,
            user,
        },
    )
    .map_err(e)?;
    recompute_material(&tx, &f.material_id).map_err(e)?;
    enqueue(
        &tx,
        store_id,
        E_PURCHASE,
        &id,
        "create",
        &purchase_payload(&f, Some(&txn_id)),
    )
    .map_err(e)?;
    let out = get_purchase(&tx, &id)
        .map_err(e)?
        .ok_or("Purchase not saved")?;
    tx.commit().map_err(e)?;
    Ok(out)
}

pub fn update_purchase(
    conn: &mut Connection,
    id: &str,
    user: &str,
    input: PurchaseInput,
) -> Result<PurchaseDto, String> {
    let tx = conn.transaction().map_err(e)?;
    let old = get_purchase(&tx, id)
        .map_err(e)?
        .filter(|p| p.is_active)
        .ok_or("Purchase not found")?;
    let old_date: String = tx
        .query_row(
            "SELECT purchase_date FROM raw_material_purchases WHERE id = ?1",
            [id],
            |r| r.get(0),
        )
        .map_err(e)?;
    let mut f = PurchaseFields {
        material_id: input
            .material_id
            .filter(|m| !m.is_empty())
            .unwrap_or_else(|| old.material_id.clone()),
        quantity: input.quantity.unwrap_or(old.quantity),
        unit_cost: input.unit_cost.unwrap_or(old.unit_cost),
        total_cost: input.total_cost.unwrap_or(0.0),
        vendor: input.vendor.unwrap_or(old.vendor.clone()),
        invoice_number: input.invoice_number.unwrap_or(old.invoice_number.clone()),
        purchase_date: match input
            .purchase_date
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        {
            Some(d) => ts_ms(&tx, d)?,
            None => old_date,
        },
        payment_method: input.payment_method.unwrap_or(old.payment_method.clone()),
        notes: input.notes.unwrap_or(old.notes.clone()),
        expiry_date: input
            .expiry_date
            .unwrap_or(old.expiry_date.clone())
            .trim()
            .to_string(),
    };
    validate_purchase(&mut f)?;
    if f.material_id != old.material_id {
        require_material(&tx, &f.material_id, &old.store_id)?;
    }
    let now = now_iso(&tx).map_err(e)?;
    // Shift remaining_qty by the quantity change on this batch (cloud logic).
    tx.execute(
        "UPDATE raw_material_purchases SET
            remaining_qty = MAX(0, COALESCE(remaining_qty, quantity) + (?2 - quantity)),
            material_id = ?3, quantity = ?2, unit_cost = ?4, total_cost = ?5, vendor = ?6, invoice_number = ?7,
            purchase_date = ?8, payment_method = ?9, notes = ?10, expiry_date = ?11,
            updated_at = strftime('%Y-%m-%dT%H:%M:%S', ?12), modified_at = ?12, modified_by = ?13
         WHERE id = ?1",
        params![
            id, f.quantity, f.material_id, f.unit_cost, f.total_cost, opt(&f.vendor), opt(&f.invoice_number),
            f.purchase_date, opt(&f.payment_method), opt(&f.notes), opt(&f.expiry_date), now, user
        ],
    )
    .map_err(e)?;
    tx.execute(
        "UPDATE raw_material_transactions SET material_id = ?1, transaction_date = ?2
         WHERE reference_id = ?3 AND type = 'purchase' AND is_active = 1",
        params![f.material_id, f.purchase_date, id],
    )
    .map_err(e)?;
    set_purchase_ledger_qty(&tx, id, f.quantity).map_err(e)?;
    recompute_material(&tx, &f.material_id).map_err(e)?;
    if f.material_id != old.material_id {
        recompute_material(&tx, &old.material_id).map_err(e)?;
    }
    enqueue(
        &tx,
        &old.store_id,
        E_PURCHASE,
        id,
        "update",
        &purchase_payload(&f, None),
    )
    .map_err(e)?;
    let out = get_purchase(&tx, id)
        .map_err(e)?
        .ok_or("Purchase not saved")?;
    tx.commit().map_err(e)?;
    Ok(out)
}

/// Make a batch's 'purchase' ledger rows add up to its quantity (a merged
/// batch has several). Same rule as the cloud: increases go to the newest
/// row, decreases come off newest-first without taking a row below zero.
fn set_purchase_ledger_qty(tx: &Transaction, purchase_id: &str, qty: f64) -> rusqlite::Result<()> {
    let rows: Vec<(String, f64)> = {
        let mut st = tx.prepare(
            "SELECT id, quantity FROM raw_material_transactions
             WHERE reference_id = ?1 AND type = 'purchase' AND is_active = 1
             ORDER BY transaction_date DESC, created_at DESC, id DESC",
        )?;
        let r = st.query_map([purchase_id], |r| Ok((r.get(0)?, r.get(1)?)))?;
        r.collect::<Result<_, _>>()?
    };
    let mut delta = qty - rows.iter().map(|(_, q)| q).sum::<f64>();
    let last = rows.len().saturating_sub(1);
    for (i, (id, q)) in rows.iter().enumerate() {
        if delta == 0.0 {
            break;
        }
        let mut next = q + delta;
        if next < 0.0 && i < last {
            next = 0.0;
        }
        delta -= next - q;
        tx.execute("UPDATE raw_material_transactions SET quantity = ?1 WHERE id = ?2", params![next, id])?;
    }
    Ok(())
}

pub fn delete_purchase(conn: &mut Connection, id: &str) -> Result<(), String> {
    let tx = conn.transaction().map_err(e)?;
    let p = get_purchase(&tx, id)
        .map_err(e)?
        .ok_or("Purchase not found")?;
    tx.execute(
        "UPDATE raw_material_purchases SET is_active = 0 WHERE id = ?1",
        [id],
    )
    .map_err(e)?;
    tx.execute(
        "UPDATE raw_material_transactions SET is_active = 0 WHERE reference_id = ?1 AND type = 'purchase'",
        [id],
    )
    .map_err(e)?;
    recompute_material(&tx, &p.material_id).map_err(e)?;
    enqueue(
        &tx,
        &p.store_id,
        E_PURCHASE,
        id,
        "delete",
        &json!({ "id": id }),
    )
    .map_err(e)?;
    tx.commit().map_err(e)
}

/// Manual stock movement. `usage`/`wastage` take a positive quantity that is
/// recorded as a stock-out; `adjustment` takes the counted stock and records
/// the difference from the current (local) stock.
pub fn create_transaction(
    conn: &mut Connection,
    store_id: &str,
    user: &str,
    input: TxnInput,
) -> Result<TxnDto, String> {
    let material_id = input.material_id.unwrap_or_default();
    let kind = input.kind.unwrap_or_default();
    if material_id.is_empty() || !["usage", "wastage", "adjustment"].contains(&kind.as_str()) {
        return Err("Material and a valid type (usage, wastage, adjustment) are required".into());
    }
    let qty_in = input.quantity.unwrap_or(0.0);
    if kind != "adjustment" && qty_in <= 0.0 {
        return Err("Quantity must be greater than zero".into());
    }
    if kind == "adjustment" && qty_in < 0.0 {
        return Err("Adjusted stock cannot be negative".into());
    }
    let tx = conn.transaction().map_err(e)?;
    let (stock, avg) = require_material(&tx, &material_id, store_id)?;
    let qty = if kind == "adjustment" {
        qty_in - stock
    } else {
        -qty_in
    };
    let unit_cost = input.unit_cost.filter(|c| *c != 0.0).unwrap_or(avg);
    let date = ts_or_now(&tx, input.transaction_date.as_deref())?;
    let notes = input.notes.unwrap_or_default();
    let id = uuid::Uuid::new_v4().to_string();
    insert_txn(
        &tx,
        NewTxn {
            id: &id,
            store_id,
            material_id: &material_id,
            kind: &kind,
            qty,
            unit_cost,
            reference_id: None,
            notes: &notes,
            date: &date,
            user,
        },
    )
    .map_err(e)?;
    if qty < 0.0 {
        allocate_stock_out(&tx, &material_id, -qty).map_err(e)?;
    }
    recompute_material(&tx, &material_id).map_err(e)?;
    enqueue(
        &tx,
        store_id,
        E_TXN,
        &id,
        "create",
        &json!({ "material_id": material_id, "type": kind, "quantity": qty, "unit_cost": unit_cost,
                 "notes": notes, "transaction_date": format!("{date}Z") }),
    )
    .map_err(e)?;
    let out = tx
        .query_row(
            &format!("{} WHERE t.id = ?1", txn_select()),
            [&id],
            txn_from_row,
        )
        .map_err(e)?;
    tx.commit().map_err(e)?;
    Ok(out)
}

pub fn delete_transaction(conn: &mut Connection, id: &str) -> Result<(), String> {
    let tx = conn.transaction().map_err(e)?;
    let (store, material, kind): (String, String, String) = tx
        .query_row(
            "SELECT store_id, material_id, type FROM raw_material_transactions WHERE id = ?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .map_err(e)?
        .ok_or("Transaction not found")?;
    if kind == "purchase" {
        return Err("Purchase entries must be deleted from the purchases list".into());
    }
    tx.execute(
        "UPDATE raw_material_transactions SET is_active = 0 WHERE id = ?1",
        [id],
    )
    .map_err(e)?;
    recompute_material(&tx, &material).map_err(e)?;
    enqueue(&tx, &store, E_TXN, id, "delete", &json!({ "id": id })).map_err(e)?;
    tx.commit().map_err(e)
}

pub fn set_recipe(
    conn: &mut Connection,
    store_id: &str,
    item_id: &str,
    lines: Vec<RecipeLineInput>,
) -> Result<Vec<RecipeLineDto>, String> {
    let tx = conn.transaction().map_err(e)?;
    let item_store: Option<String> = tx
        .query_row("SELECT store_id FROM items WHERE id = ?1", [item_id], |r| {
            r.get(0)
        })
        .optional()
        .map_err(e)?;
    if item_store.as_deref() != Some(store_id) {
        return Err("Item not found in this store".into());
    }
    let mut seen = HashSet::new();
    for l in &lines {
        if l.material_id.is_empty() || l.quantity <= 0.0 {
            return Err(
                "Each recipe line needs a material and a quantity greater than zero".into(),
            );
        }
        if !seen.insert(l.material_id.clone()) {
            return Err("Duplicate material in recipe".into());
        }
        require_material(&tx, &l.material_id, store_id)
            .map_err(|_| "Invalid material in recipe".to_string())?;
    }
    let now = now_iso(&tx).map_err(e)?;
    tx.execute("DELETE FROM item_recipes WHERE item_id = ?1", [item_id])
        .map_err(e)?;
    for l in &lines {
        tx.execute(
            "INSERT INTO item_recipes (id, store_id, item_id, material_id, quantity, is_active, created_at, modified_at)
             VALUES (?1, ?2, ?3, ?4, ?5, 1, strftime('%Y-%m-%dT%H:%M:%S', ?6), ?6)",
            params![uuid::Uuid::new_v4().to_string(), store_id, item_id, l.material_id, l.quantity, now],
        )
        .map_err(e)?;
    }
    let payload: Vec<Value> = lines
        .iter()
        .map(|l| json!({ "material_id": l.material_id, "quantity": l.quantity }))
        .collect();
    enqueue(
        &tx,
        store_id,
        E_RECIPE,
        item_id,
        "set",
        &json!({ "lines": payload }),
    )
    .map_err(e)?;
    let out = get_recipe(&tx, item_id).map_err(e)?;
    tx.commit().map_err(e)?;
    Ok(out)
}

// ------------------------------------------------------- Tauri commands

#[tauri::command]
pub async fn inventory_list_materials(
    db: State<'_, LocalDb>,
    store_id: String,
) -> Result<Vec<MaterialDto>, String> {
    with_conn(&db, |c| list_materials(c, &store_id).map_err(e))
}

#[tauri::command]
pub async fn inventory_create_material(
    app: AppHandle,
    db: State<'_, LocalDb>,
    store_id: String,
    user_id: String,
    material: MaterialInput,
) -> Result<MaterialDto, String> {
    write(&app, &db, |c| {
        create_material(c, &store_id, &user_id, material)
    })
}

#[tauri::command]
pub async fn inventory_update_material(
    app: AppHandle,
    db: State<'_, LocalDb>,
    id: String,
    user_id: String,
    material: MaterialInput,
) -> Result<MaterialDto, String> {
    write(&app, &db, |c| update_material(c, &id, &user_id, material))
}

#[tauri::command]
pub async fn inventory_delete_material(
    app: AppHandle,
    db: State<'_, LocalDb>,
    id: String,
) -> Result<(), String> {
    write(&app, &db, |c| delete_material(c, &id))
}

#[tauri::command]
pub async fn inventory_list_purchases(
    db: State<'_, LocalDb>,
    store_id: String,
    material_id: Option<String>,
    start_date: Option<String>,
    end_date: Option<String>,
) -> Result<Vec<PurchaseDto>, String> {
    with_conn(&db, |c| {
        list_purchases(
            c,
            &store_id,
            material_id.as_deref(),
            start_date.as_deref(),
            end_date.as_deref(),
        )
    })
}

#[tauri::command]
pub async fn inventory_create_purchase(
    app: AppHandle,
    db: State<'_, LocalDb>,
    store_id: String,
    user_id: String,
    purchase: PurchaseInput,
) -> Result<PurchaseDto, String> {
    write(&app, &db, |c| {
        create_purchase(c, &store_id, &user_id, purchase)
    })
}

#[tauri::command]
pub async fn inventory_update_purchase(
    app: AppHandle,
    db: State<'_, LocalDb>,
    id: String,
    user_id: String,
    purchase: PurchaseInput,
) -> Result<PurchaseDto, String> {
    write(&app, &db, |c| update_purchase(c, &id, &user_id, purchase))
}

#[tauri::command]
pub async fn inventory_delete_purchase(
    app: AppHandle,
    db: State<'_, LocalDb>,
    id: String,
) -> Result<(), String> {
    write(&app, &db, |c| delete_purchase(c, &id))
}

#[tauri::command]
pub async fn inventory_list_transactions(
    db: State<'_, LocalDb>,
    store_id: String,
    query: Option<TxnQuery>,
) -> Result<Value, String> {
    with_conn(&db, |c| {
        list_transactions(c, &store_id, &query.unwrap_or_default())
    })
}

#[tauri::command]
pub async fn inventory_create_transaction(
    app: AppHandle,
    db: State<'_, LocalDb>,
    store_id: String,
    user_id: String,
    transaction: TxnInput,
) -> Result<TxnDto, String> {
    write(&app, &db, |c| {
        create_transaction(c, &store_id, &user_id, transaction)
    })
}

#[tauri::command]
pub async fn inventory_delete_transaction(
    app: AppHandle,
    db: State<'_, LocalDb>,
    id: String,
) -> Result<(), String> {
    write(&app, &db, |c| delete_transaction(c, &id))
}

#[tauri::command]
pub async fn inventory_get_recipe(
    db: State<'_, LocalDb>,
    item_id: String,
) -> Result<Vec<RecipeLineDto>, String> {
    with_conn(&db, |c| get_recipe(c, &item_id).map_err(e))
}

#[tauri::command]
pub async fn inventory_set_recipe(
    app: AppHandle,
    db: State<'_, LocalDb>,
    store_id: String,
    item_id: String,
    lines: Vec<RecipeLineInput>,
) -> Result<Vec<RecipeLineDto>, String> {
    write(&app, &db, |c| set_recipe(c, &store_id, &item_id, lines))
}

/// `{ itemId: recipeCost }` for items with a recipe (local profit figures).
#[tauri::command]
pub async fn inventory_recipe_costs(
    db: State<'_, LocalDb>,
    store_id: String,
) -> Result<Value, String> {
    with_conn(&db, |c| {
        let map: serde_json::Map<String, Value> = recipe_costs(c, &store_id)
            .map_err(e)?
            .into_iter()
            .map(|(k, v)| (k, json!(v)))
            .collect();
        Ok(Value::Object(map))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> Connection {
        let p = std::env::temp_dir().join(format!(
            "mario_inv_{}_{}.db",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        crate::local_db::open_at(&p)
            .unwrap()
            .conn
            .into_inner()
            .unwrap()
    }

    fn material(c: &mut Connection, name: &str, opening: f64) -> MaterialDto {
        create_material(
            c,
            "s1",
            "u1",
            MaterialInput {
                name: Some(name.into()),
                unit: Some("kg".into()),
                opening_stock: Some(opening),
                ..Default::default()
            },
        )
        .unwrap()
    }

    fn buy(c: &mut Connection, m: &str, qty: f64, cost: f64, date: &str) -> PurchaseDto {
        create_purchase(
            c,
            "s1",
            "u1",
            PurchaseInput {
                material_id: Some(m.into()),
                quantity: Some(qty),
                unit_cost: Some(cost),
                purchase_date: Some(date.into()),
                ..Default::default()
            },
        )
        .unwrap()
    }

    fn stock(c: &Connection, id: &str) -> (f64, f64) {
        let m = get_material(c, id).unwrap().unwrap();
        (m.current_stock, m.avg_cost)
    }

    fn outbox(c: &Connection) -> Vec<(String, String, Value)> {
        let mut st = c
            .prepare("SELECT entity, operation, payload FROM outbox ORDER BY created_at, rowid")
            .unwrap();
        st.query_map([], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                serde_json::from_str::<Value>(&r.get::<_, String>(2)?).unwrap(),
            ))
        })
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
    }

    #[test]
    fn ledger_stock_avg_cost_and_fifo_match_cloud_formulas() {
        let mut c = db();
        let sugar = material(&mut c, "Sugar", 2.0);
        assert_eq!(stock(&c, &sugar.id).0, 2.0);
        let b1 = buy(&mut c, &sugar.id, 10.0, 40.0, "2026-12-01");
        let b2 = buy(&mut c, &sugar.id, 10.0, 50.0, "2026-12-03");
        let (s, avg) = stock(&c, &sugar.id);
        assert_eq!(s, 22.0);
        assert!(
            (avg - 45.0).abs() < 1e-9,
            "weighted average of purchases, got {avg}"
        );

        // Usage of 12 drains the oldest batch first.
        create_transaction(
            &mut c,
            "s1",
            "u1",
            TxnInput {
                material_id: Some(sugar.id.clone()),
                kind: Some("usage".into()),
                quantity: Some(12.0),
                transaction_date: Some("2026-12-05".into()),
                ..Default::default()
            },
        )
        .unwrap();
        let rem = |id: &str, c: &Connection| get_purchase(c, id).unwrap().unwrap().remaining_qty;
        assert_eq!((rem(&b1.id, &c), rem(&b2.id, &c)), (0.0, 8.0));
        assert_eq!(stock(&c, &sugar.id).0, 10.0);

        // Adjustment records the delta to the counted stock.
        let adj = create_transaction(
            &mut c,
            "s1",
            "u1",
            TxnInput {
                material_id: Some(sugar.id.clone()),
                kind: Some("adjustment".into()),
                quantity: Some(7.5),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(adj.quantity, -2.5);
        assert_eq!(stock(&c, &sugar.id).0, 7.5);

        // Running balance per ledger row, in date order.
        let txns = list_transactions(
            &c,
            "s1",
            &TxnQuery {
                material_id: Some(sugar.id.clone()),
                ..Default::default()
            },
        )
        .unwrap();
        let balances: Vec<f64> = txns
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["stockAfter"].as_f64().unwrap())
            .collect();
        // Newest first. Dated rows: +10 (Dec 1) -> 10, +10 (Dec 3) -> 20, -12 (Dec 5) -> 8,
        // then the opening stock (dated today) -> 10 and the adjustment -> 7.5.
        assert_eq!(balances, vec![7.5, 10.0, 8.0, 20.0, 10.0]);

        // Paged form returns { items, total }.
        let page = list_transactions(
            &c,
            "s1",
            &TxnQuery {
                page: Some(1),
                limit: Some(2),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(
            (
                page["items"].as_array().unwrap().len(),
                page["total"].as_i64().unwrap()
            ),
            (2, 5)
        );
    }

    #[test]
    fn purchase_update_and_delete_keep_ledger_in_step() {
        let mut c = db();
        let milk = material(&mut c, "Milk", 0.0);
        let p = buy(&mut c, &milk.id, 10.0, 30.0, "2026-12-01");
        create_transaction(
            &mut c,
            "s1",
            "u1",
            TxnInput {
                material_id: Some(milk.id.clone()),
                kind: Some("wastage".into()),
                quantity: Some(4.0),
                ..Default::default()
            },
        )
        .unwrap();
        let p2 = update_purchase(
            &mut c,
            &p.id,
            "u1",
            PurchaseInput {
                quantity: Some(12.0),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(
            (p2.quantity, p2.remaining_qty, p2.total_cost),
            (12.0, 8.0, 360.0)
        );
        assert_eq!(stock(&c, &milk.id).0, 8.0);
        let purchase_txn: String = c
            .query_row(
                "SELECT id FROM raw_material_transactions WHERE reference_id = ?1",
                [&p.id],
                |r| r.get(0),
            )
            .unwrap();
        assert!(
            delete_transaction(&mut c, &purchase_txn).is_err(),
            "purchase rows are removed via the purchase"
        );
        delete_purchase(&mut c, &p.id).unwrap();
        assert_eq!(stock(&c, &milk.id), (-4.0, 0.0));
        let ops: Vec<String> = outbox(&c)
            .iter()
            .map(|(e, o, _)| format!("{e}:{o}"))
            .collect();
        assert_eq!(
            ops,
            [
                "raw_material:create",
                "raw_material_purchase:create",
                "raw_material_transaction:create",
                "raw_material_purchase:update",
                "raw_material_purchase:delete"
            ]
        );
    }

    #[test]
    fn editing_a_merged_batch_keeps_ledger_sum_equal_to_quantity() {
        let mut c = db();
        let m = material(&mut c, "Rice", 0.0);
        let p = buy(&mut c, &m.id, 10.0, 50.0, "2026-12-01");
        // A second buy the cloud merged into this batch: extra ledger row, batch 15.
        c.execute("UPDATE raw_material_purchases SET quantity = 15, remaining_qty = 15, total_cost = 750 WHERE id = ?1", [&p.id]).unwrap();
        c.execute(
            "INSERT INTO raw_material_transactions (id, store_id, material_id, type, quantity, reference_id, transaction_date, created_at, is_active)
             VALUES ('t2', 's1', ?1, 'purchase', 5, ?2, '2026-12-02T00:00:00.000', '2026-12-02T00:00:00.000', 1)",
            params![m.id, p.id],
        ).unwrap();
        recompute_material(&c, &m.id).unwrap();
        assert_eq!(stock(&c, &m.id).0, 15.0);
        let sum = |c: &Connection| -> f64 {
            c.query_row("SELECT SUM(quantity) FROM raw_material_transactions WHERE reference_id = ?1 AND is_active = 1", [&p.id], |r| r.get(0)).unwrap()
        };
        update_purchase(&mut c, &p.id, "u1", PurchaseInput { quantity: Some(20.0), ..Default::default() }).unwrap();
        assert_eq!((sum(&c), stock(&c, &m.id).0), (20.0, 20.0), "not 20 + 20");
        update_purchase(&mut c, &p.id, "u1", PurchaseInput { quantity: Some(3.0), ..Default::default() }).unwrap();
        assert_eq!((sum(&c), stock(&c, &m.id).0), (3.0, 3.0));
        let min: f64 = c.query_row("SELECT MIN(quantity) FROM raw_material_transactions WHERE reference_id = ?1", [&p.id], |r| r.get(0)).unwrap();
        assert!(min >= 0.0, "no negative purchase rows");
    }

    #[test]
    fn validation_mirrors_cloud_handlers() {
        let mut c = db();
        assert!(create_material(&mut c, "s1", "u1", MaterialInput::default()).is_err());
        assert!(create_material(
            &mut c,
            "s1",
            "u1",
            MaterialInput {
                name: Some("X".into()),
                opening_stock: Some(-1.0),
                ..Default::default()
            }
        )
        .is_err());
        let m = material(&mut c, "Tea", 0.0);
        let bad = |c: &mut Connection, i: PurchaseInput| create_purchase(c, "s1", "u1", i).is_err();
        assert!(bad(
            &mut c,
            PurchaseInput {
                material_id: Some(m.id.clone()),
                quantity: Some(0.0),
                ..Default::default()
            }
        ));
        assert!(bad(
            &mut c,
            PurchaseInput {
                material_id: Some(m.id.clone()),
                quantity: Some(1.0),
                unit_cost: Some(-1.0),
                ..Default::default()
            }
        ));
        assert!(bad(
            &mut c,
            PurchaseInput {
                material_id: Some(m.id.clone()),
                quantity: Some(1.0),
                expiry_date: Some("31/12/2026".into()),
                ..Default::default()
            }
        ));
        assert!(bad(
            &mut c,
            PurchaseInput {
                material_id: Some("nope".into()),
                quantity: Some(1.0),
                ..Default::default()
            }
        ));
        let t = |k: &str, q: f64| TxnInput {
            material_id: Some(m.id.clone()),
            kind: Some(k.into()),
            quantity: Some(q),
            ..Default::default()
        };
        assert!(create_transaction(&mut c, "s1", "u1", t("consumption", 1.0)).is_err());
        assert!(create_transaction(&mut c, "s1", "u1", t("usage", 0.0)).is_err());
        assert!(create_transaction(&mut c, "s1", "u1", t("adjustment", -1.0)).is_err());
        // Total cost defaults to qty x unit cost.
        let p = create_purchase(
            &mut c,
            "s1",
            "u1",
            PurchaseInput {
                material_id: Some(m.id.clone()),
                quantity: Some(3.0),
                unit_cost: Some(5.0),
                expiry_date: Some("2027-01-31".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!((p.total_cost, p.expiry_date.as_str()), (15.0, "2027-01-31"));
    }

    #[test]
    fn recipes_replace_validate_and_cost() {
        let mut c = db();
        c.execute(
            "INSERT INTO items (id, store_id, name, price) VALUES ('i1', 's1', 'Lemonade', 60)",
            [],
        )
        .unwrap();
        let lemon = material(&mut c, "Lemon", 0.0);
        let sugar = material(&mut c, "Sugar", 0.0);
        buy(&mut c, &lemon.id, 10.0, 5.0, "2026-12-01");
        buy(&mut c, &sugar.id, 10.0, 40.0, "2026-12-01");
        let line = |m: &str, q: f64| RecipeLineInput {
            material_id: m.into(),
            quantity: q,
        };
        assert!(set_recipe(
            &mut c,
            "s1",
            "i1",
            vec![line(&lemon.id, 1.0), line(&lemon.id, 2.0)]
        )
        .is_err());
        assert!(set_recipe(&mut c, "s1", "i1", vec![line(&lemon.id, 0.0)]).is_err());
        assert!(set_recipe(&mut c, "s2", "i1", vec![line(&lemon.id, 1.0)]).is_err());
        set_recipe(
            &mut c,
            "s1",
            "i1",
            vec![line(&lemon.id, 2.0), line(&sugar.id, 0.05)],
        )
        .unwrap();
        let lines = set_recipe(
            &mut c,
            "s1",
            "i1",
            vec![line(&lemon.id, 2.0), line(&sugar.id, 0.1)],
        )
        .unwrap();
        assert_eq!(lines.len(), 2, "replace, not append");
        let cost = recipe_costs(&c, "s1").unwrap();
        assert_eq!(cost.len(), 1);
        assert!((cost[0].1 - (2.0 * 5.0 + 0.1 * 40.0)).abs() < 1e-9);
        let (_, op, p) = outbox(&c).pop().unwrap();
        assert_eq!(op, "set");
        assert_eq!(p["lines"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn cloud_echo_replaces_optimistic_state() {
        let mut c = db();
        c.execute(
            "INSERT INTO items (id, store_id, name, price) VALUES ('i1', 's1', 'Lemonade', 60)",
            [],
        )
        .unwrap();
        let lemon = material(&mut c, "Lemon", 0.0);
        let local = buy(&mut c, &lemon.id, 4.0, 5.0, "2026-12-02");
        set_recipe(
            &mut c,
            "s1",
            "i1",
            vec![RecipeLineInput {
                material_id: lemon.id.clone(),
                quantity: 2.0,
            }],
        )
        .unwrap();
        // Push acknowledged; the cloud merged our purchase into batch "b0".
        let ob: Vec<String> = {
            let mut st = c.prepare("SELECT id FROM outbox ORDER BY rowid").unwrap();
            st.query_map([], |r| r.get(0))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap()
        };
        let results: Vec<Value> = ob
            .iter()
            .map(|id| json!({"id": id, "status": "applied"}))
            .collect::<Vec<_>>();
        let mut results = results;
        results[1]["canonicalId"] = json!("b0");
        let out = crate::sync::record_push_results(&mut c, &results).unwrap();
        assert!(out.inventory_applied);
        assert!(
            get_purchase(&c, &local.id).unwrap().is_none(),
            "merged copy dropped"
        );
        // Echo from the cloud: merged batch, ledger row now pointing at it, a
        // server-id recipe line for the same item+material (unique clash).
        let txn_id: String = c
            .query_row(
                "SELECT id FROM raw_material_transactions WHERE type = 'purchase'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let events = vec![
            json!({"id": 1, "entity": "raw_material_purchase", "op": "upsert", "entityId": "b0", "payload": {
                "id": "b0", "store_id": "s1", "material_id": lemon.id, "quantity": 9, "remaining_qty": 9, "unit_cost": 5,
                "total_cost": 45, "purchase_date": "2026-12-01T00:00:00", "expiry_date": null, "is_active": true,
                "created_at": "2026-12-01T10:00:00.123456"}}),
            json!({"id": 2, "entity": "raw_material_transaction", "op": "upsert", "entityId": "t0", "payload": {
                "id": "t0", "store_id": "s1", "material_id": lemon.id, "type": "purchase", "quantity": 5, "reference_id": "b0",
                "transaction_date": "2026-12-01T00:00:00", "is_active": true, "created_at": "2026-12-01T10:00:00.123456"}}),
            json!({"id": 3, "entity": "raw_material_transaction", "op": "upsert", "entityId": txn_id, "payload": {
                "id": txn_id, "store_id": "s1", "material_id": lemon.id, "type": "purchase", "quantity": 4, "reference_id": "b0",
                "transaction_date": "2026-12-02T00:00:00", "is_active": true, "created_at": "2026-12-07T10:00:00.5"}}),
            json!({"id": 4, "entity": "item_recipe", "op": "upsert", "entityId": "r-cloud", "payload": {
                "id": "r-cloud", "store_id": "s1", "item_id": "i1", "material_id": lemon.id, "quantity": 2, "is_active": true}}),
        ];
        crate::sync::apply_events(&mut c, &events).unwrap();
        assert_eq!(stock(&c, &lemon.id), (9.0, 5.0));
        let recipe = get_recipe(&c, "i1").unwrap();
        assert_eq!((recipe.len(), recipe[0].id.as_str()), (1, "r-cloud"));
        let bal: Vec<f64> = list_transactions(&c, "s1", &TxnQuery::default())
            .unwrap()
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["stockAfter"].as_f64().unwrap())
            .collect();
        assert_eq!(bal, vec![9.0, 5.0]);
    }
}
