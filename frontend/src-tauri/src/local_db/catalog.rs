//! Native categories & items (menu) backed by the local SQLite DB.
//!
//! Every write happens in one transaction together with an `outbox` entry,
//! so a local change and its pending cloud sync can never diverge. The sync
//! engine (`crate::sync`) pushes the outbox and pulls cloud changes.
//!
//! Validation mirrors the cloud handlers so pushed events aren't rejected.

use rusqlite::{params, Connection, OptionalExtension, Row, Transaction};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tauri::{AppHandle, State};

use super::LocalDb;

// ---------------------------------------------------------------- DTOs

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CategoryDto {
    pub id: String,
    pub store_id: String,
    pub name: String,
    pub description: String,
    pub is_active: bool,
    pub enabled: bool,
    pub is_favourite: bool,
    pub sort_order: i64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemDto {
    pub id: String,
    pub store_id: String,
    pub category_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub category_name: String,
    pub name: String,
    pub description: String,
    pub price: f64,
    pub hsn_code: String,
    pub tax_percent: f64,
    pub tax_category: String,
    pub is_active: bool,
    pub enabled: bool,
    pub is_favourite: bool,
}

/// Partial category from the UI (camelCase). Missing fields keep their value.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CategoryInput {
    pub name: Option<String>,
    pub description: Option<String>,
    pub enabled: Option<bool>,
    pub is_favourite: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemInput {
    pub category_id: Option<String>,
    pub name: Option<String>,
    pub description: Option<String>,
    pub price: Option<f64>,
    pub hsn_code: Option<String>,
    pub tax_percent: Option<f64>,
    pub tax_category: Option<String>,
    pub enabled: Option<bool>,
    pub is_favourite: Option<bool>,
}

// ------------------------------------------------------------- helpers

pub(crate) fn now_iso(conn: &Connection) -> rusqlite::Result<String> {
    conn.query_row("SELECT strftime('%Y-%m-%dT%H:%M:%fZ', 'now')", [], |r| {
        r.get(0)
    })
}

pub(crate) fn enqueue(
    tx: &Transaction,
    store_id: &str,
    entity: &str,
    entity_id: &str,
    op: &str,
    payload: &Value,
) -> rusqlite::Result<()> {
    let now = now_iso(tx)?;
    tx.execute(
        "INSERT INTO outbox (id, store_id, entity, entity_id, operation, payload, status, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'pending', ?7)",
        params![
            uuid::Uuid::new_v4().to_string(),
            store_id,
            entity,
            entity_id,
            op,
            payload.to_string(),
            now
        ],
    )?;
    Ok(())
}

fn category_from_row(r: &Row) -> rusqlite::Result<CategoryDto> {
    Ok(CategoryDto {
        id: r.get("id")?,
        store_id: r.get::<_, Option<String>>("store_id")?.unwrap_or_default(),
        name: r.get::<_, Option<String>>("name")?.unwrap_or_default(),
        description: r
            .get::<_, Option<String>>("description")?
            .unwrap_or_default(),
        is_active: r.get::<_, Option<i64>>("is_active")?.unwrap_or(1) != 0,
        enabled: r.get::<_, Option<i64>>("enabled")?.unwrap_or(1) != 0,
        is_favourite: r.get::<_, Option<i64>>("is_favourite")?.unwrap_or(0) != 0,
        sort_order: r.get::<_, Option<i64>>("sort_order")?.unwrap_or(0),
    })
}

fn item_from_row(r: &Row) -> rusqlite::Result<ItemDto> {
    let cat: Option<String> = r.get("category_name")?;
    let tax_cat: Option<String> = r.get("tax_category")?;
    Ok(ItemDto {
        id: r.get("id")?,
        store_id: r.get::<_, Option<String>>("store_id")?.unwrap_or_default(),
        category_id: r
            .get::<_, Option<String>>("category_id")?
            .unwrap_or_default(),
        category_name: cat.unwrap_or_default(),
        name: r.get::<_, Option<String>>("name")?.unwrap_or_default(),
        description: r
            .get::<_, Option<String>>("description")?
            .unwrap_or_default(),
        price: r.get::<_, Option<f64>>("price")?.unwrap_or(0.0),
        hsn_code: r.get::<_, Option<String>>("hsn_code")?.unwrap_or_default(),
        tax_percent: r.get::<_, Option<f64>>("tax_percent")?.unwrap_or(0.0),
        tax_category: tax_cat
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "taxable".into()),
        is_active: r.get::<_, Option<i64>>("is_active")?.unwrap_or(1) != 0,
        enabled: r.get::<_, Option<i64>>("enabled")?.unwrap_or(1) != 0,
        is_favourite: r.get::<_, Option<i64>>("is_favourite")?.unwrap_or(0) != 0,
    })
}

const ITEM_SELECT: &str = "SELECT i.*, c.name AS category_name FROM items i
     LEFT JOIN categories c ON c.id = i.category_id";

fn get_category(conn: &Connection, id: &str) -> rusqlite::Result<Option<CategoryDto>> {
    conn.query_row(
        "SELECT * FROM categories WHERE id = ?1",
        [id],
        category_from_row,
    )
    .optional()
}

fn get_item(conn: &Connection, id: &str) -> rusqlite::Result<Option<ItemDto>> {
    conn.query_row(
        &format!("{ITEM_SELECT} WHERE i.id = ?1"),
        [id],
        item_from_row,
    )
    .optional()
}

/// Wire payload for a pushed category (snake_case, matches the cloud columns).
fn category_payload(c: &CategoryDto) -> Value {
    json!({
        "id": c.id, "store_id": c.store_id, "name": c.name, "description": c.description,
        "is_active": c.is_active, "enabled": c.enabled, "is_favourite": c.is_favourite,
        "sort_order": c.sort_order,
    })
}

fn item_payload(i: &ItemDto) -> Value {
    json!({
        "id": i.id, "store_id": i.store_id, "category_id": i.category_id, "name": i.name,
        "description": i.description, "price": i.price, "hsn_code": i.hsn_code,
        "tax_percent": i.tax_percent, "tax_category": i.tax_category,
        "is_active": i.is_active, "enabled": i.enabled, "is_favourite": i.is_favourite,
    })
}

// Mirrors backend/internal/gst (AllowedRates, tax categories, HSN length).
const GST_RATES: &[f64] = &[0.0, 0.25, 3.0, 5.0, 12.0, 18.0, 28.0, 40.0];
const TAX_CATEGORIES: &[&str] = &["taxable", "nil_rated", "exempt", "non_gst"];

fn validate_item(conn: &Connection, store_id: &str, i: &mut ItemDto) -> Result<(), String> {
    i.name = i.name.trim().to_string();
    if i.name.is_empty() {
        return Err("Item name is required".into());
    }
    if i.price.is_nan() || i.price < 0.0 {
        return Err("Price must be zero or more".into());
    }
    if !GST_RATES.contains(&i.tax_percent) {
        return Err("Invalid taxPercent — must be one of the GST slab rates".into());
    }
    if i.tax_category.is_empty() {
        i.tax_category = "taxable".into();
    }
    if !TAX_CATEGORIES.contains(&i.tax_category.as_str()) {
        return Err(format!("Invalid taxCategory {}", i.tax_category));
    }
    let hsn = i.hsn_code.trim();
    if !hsn.is_empty()
        && (![4, 6, 8].contains(&hsn.len()) || !hsn.bytes().all(|b| b.is_ascii_digit()))
    {
        return Err("Invalid hsnCode — must be 4, 6 or 8 digits".into());
    }
    i.hsn_code = hsn.to_string();
    if !i.category_id.is_empty() {
        let ok: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM categories WHERE id = ?1 AND store_id = ?2)",
                params![i.category_id, store_id],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
        if !ok {
            return Err("Category not found in this store".into());
        }
    }
    Ok(())
}

fn save_category(tx: &Transaction, c: &CategoryDto) -> rusqlite::Result<()> {
    let now = now_iso(tx)?;
    tx.execute(
        "INSERT INTO categories (id, store_id, name, description, is_active, enabled, is_favourite, sort_order, created_at, updated_at, modified_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9, ?9)
         ON CONFLICT(id) DO UPDATE SET
           name = excluded.name, description = excluded.description, is_active = excluded.is_active,
           enabled = excluded.enabled, is_favourite = excluded.is_favourite, sort_order = excluded.sort_order,
           updated_at = excluded.updated_at, modified_at = excluded.modified_at",
        params![
            c.id, c.store_id, c.name, c.description, c.is_active as i64, c.enabled as i64,
            c.is_favourite as i64, c.sort_order, now
        ],
    )?;
    Ok(())
}

fn save_item(tx: &Transaction, i: &ItemDto) -> rusqlite::Result<()> {
    let now = now_iso(tx)?;
    let cat: Option<&str> = (!i.category_id.is_empty()).then_some(i.category_id.as_str());
    tx.execute(
        "INSERT INTO items (id, store_id, category_id, name, description, price, hsn_code, tax_percent, tax_category, is_active, enabled, is_favourite, created_at, updated_at, modified_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?13, ?13)
         ON CONFLICT(id) DO UPDATE SET
           category_id = excluded.category_id, name = excluded.name, description = excluded.description,
           price = excluded.price, hsn_code = excluded.hsn_code, tax_percent = excluded.tax_percent,
           tax_category = excluded.tax_category, is_active = excluded.is_active, enabled = excluded.enabled,
           is_favourite = excluded.is_favourite, updated_at = excluded.updated_at, modified_at = excluded.modified_at",
        params![
            i.id, i.store_id, cat, i.name, i.description, i.price, i.hsn_code, i.tax_percent,
            i.tax_category, i.is_active as i64, i.enabled as i64, i.is_favourite as i64, now
        ],
    )?;
    Ok(())
}

// ---------------------------------------------------- core operations
// Plain functions on a connection so they are unit-testable without Tauri.

pub fn list_categories(conn: &Connection, store_id: &str) -> rusqlite::Result<Vec<CategoryDto>> {
    let mut stmt = conn.prepare(
        "SELECT * FROM categories WHERE store_id = ?1 AND is_active = 1
         ORDER BY is_favourite DESC, sort_order, name",
    )?;
    let rows = stmt.query_map([store_id], category_from_row)?;
    rows.collect()
}

pub fn list_items(conn: &Connection, store_id: &str) -> rusqlite::Result<Vec<ItemDto>> {
    let mut stmt = conn.prepare(&format!(
        "{ITEM_SELECT} WHERE i.store_id = ?1 AND i.is_active = 1 ORDER BY i.is_favourite DESC, i.name"
    ))?;
    let rows = stmt.query_map([store_id], item_from_row)?;
    rows.collect()
}

pub fn create_category(
    conn: &mut Connection,
    store_id: &str,
    input: CategoryInput,
) -> Result<CategoryDto, String> {
    let name = input.name.unwrap_or_default().trim().to_string();
    if name.is_empty() {
        return Err("Category name is required".into());
    }
    let tx = conn.transaction().map_err(|e| e.to_string())?;
    // New categories go to the end of the manual order (same as the cloud).
    let next: i64 = tx
        .query_row(
            "SELECT COALESCE(MAX(sort_order), 0) + 1 FROM categories WHERE store_id = ?1",
            [store_id],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    let c = CategoryDto {
        id: uuid::Uuid::new_v4().to_string(),
        store_id: store_id.to_string(),
        name,
        description: input.description.unwrap_or_default(),
        is_active: true,
        enabled: true,
        is_favourite: input.is_favourite.unwrap_or(false),
        sort_order: next,
    };
    save_category(&tx, &c).map_err(|e| e.to_string())?;
    enqueue(
        &tx,
        store_id,
        "category",
        &c.id,
        "upsert",
        &category_payload(&c),
    )
    .map_err(|e| e.to_string())?;
    tx.commit().map_err(|e| e.to_string())?;
    Ok(c)
}

pub fn update_category(
    conn: &mut Connection,
    id: &str,
    input: CategoryInput,
) -> Result<CategoryDto, String> {
    let tx = conn.transaction().map_err(|e| e.to_string())?;
    let mut c = get_category(&tx, id)
        .map_err(|e| e.to_string())?
        .ok_or("Category not found")?;
    if let Some(n) = input.name {
        let n = n.trim().to_string();
        if n.is_empty() {
            return Err("Category name is required".into());
        }
        c.name = n;
    }
    if let Some(d) = input.description {
        c.description = d;
    }
    if let Some(v) = input.enabled {
        c.enabled = v;
    }
    if let Some(v) = input.is_favourite {
        c.is_favourite = v;
    }
    save_category(&tx, &c).map_err(|e| e.to_string())?;
    enqueue(
        &tx,
        &c.store_id,
        "category",
        &c.id,
        "upsert",
        &category_payload(&c),
    )
    .map_err(|e| e.to_string())?;
    tx.commit().map_err(|e| e.to_string())?;
    Ok(c)
}

pub fn delete_category(conn: &mut Connection, id: &str) -> Result<(), String> {
    let tx = conn.transaction().map_err(|e| e.to_string())?;
    let c = get_category(&tx, id)
        .map_err(|e| e.to_string())?
        .ok_or("Category not found")?;
    // Soft delete, like the cloud.
    let now = now_iso(&tx).map_err(|e| e.to_string())?;
    tx.execute(
        "UPDATE categories SET is_active = 0, updated_at = ?2, modified_at = ?2 WHERE id = ?1",
        params![id, now],
    )
    .map_err(|e| e.to_string())?;
    enqueue(
        &tx,
        &c.store_id,
        "category",
        id,
        "delete",
        &json!({ "id": id }),
    )
    .map_err(|e| e.to_string())?;
    tx.commit().map_err(|e| e.to_string())
}

pub fn reorder_categories(
    conn: &mut Connection,
    store_id: &str,
    ids: &[String],
) -> Result<(), String> {
    let tx = conn.transaction().map_err(|e| e.to_string())?;
    for (pos, id) in ids.iter().enumerate() {
        let Some(mut c) = get_category(&tx, id).map_err(|e| e.to_string())? else {
            continue;
        };
        if c.store_id != store_id || c.sort_order == (pos as i64 + 1) {
            continue; // other store, or already in place — no event needed
        }
        c.sort_order = pos as i64 + 1;
        save_category(&tx, &c).map_err(|e| e.to_string())?;
        enqueue(
            &tx,
            store_id,
            "category",
            &c.id,
            "upsert",
            &category_payload(&c),
        )
        .map_err(|e| e.to_string())?;
    }
    tx.commit().map_err(|e| e.to_string())
}

pub fn create_item(
    conn: &mut Connection,
    store_id: &str,
    input: ItemInput,
) -> Result<ItemDto, String> {
    let tx = conn.transaction().map_err(|e| e.to_string())?;
    let mut i = ItemDto {
        id: uuid::Uuid::new_v4().to_string(),
        store_id: store_id.to_string(),
        category_id: input.category_id.unwrap_or_default(),
        category_name: String::new(),
        name: input.name.unwrap_or_default(),
        description: input.description.unwrap_or_default(),
        price: input.price.unwrap_or(0.0),
        hsn_code: input.hsn_code.unwrap_or_default(),
        tax_percent: input.tax_percent.unwrap_or(0.0),
        tax_category: input.tax_category.unwrap_or_default(),
        is_active: true,
        enabled: true,
        is_favourite: input.is_favourite.unwrap_or(false),
    };
    validate_item(&tx, store_id, &mut i)?;
    save_item(&tx, &i).map_err(|e| e.to_string())?;
    enqueue(&tx, store_id, "item", &i.id, "upsert", &item_payload(&i))
        .map_err(|e| e.to_string())?;
    let saved = get_item(&tx, &i.id)
        .map_err(|e| e.to_string())?
        .ok_or("Item not saved")?;
    tx.commit().map_err(|e| e.to_string())?;
    Ok(saved)
}

pub fn update_item(conn: &mut Connection, id: &str, input: ItemInput) -> Result<ItemDto, String> {
    let tx = conn.transaction().map_err(|e| e.to_string())?;
    let mut i = get_item(&tx, id)
        .map_err(|e| e.to_string())?
        .ok_or("Item not found")?;
    if let Some(v) = input.category_id {
        i.category_id = v;
    }
    if let Some(v) = input.name {
        i.name = v;
    }
    if let Some(v) = input.description {
        i.description = v;
    }
    if let Some(v) = input.price {
        i.price = v;
    }
    if let Some(v) = input.hsn_code {
        i.hsn_code = v;
    }
    if let Some(v) = input.tax_percent {
        i.tax_percent = v;
    }
    // Older callers omit taxCategory; keep the stored value (cloud does too).
    if let Some(v) = input.tax_category.filter(|s| !s.is_empty()) {
        i.tax_category = v;
    }
    if let Some(v) = input.enabled {
        i.enabled = v;
    }
    if let Some(v) = input.is_favourite {
        i.is_favourite = v;
    }
    let store_id = i.store_id.clone();
    validate_item(&tx, &store_id, &mut i)?;
    save_item(&tx, &i).map_err(|e| e.to_string())?;
    enqueue(&tx, &store_id, "item", &i.id, "upsert", &item_payload(&i))
        .map_err(|e| e.to_string())?;
    let saved = get_item(&tx, id)
        .map_err(|e| e.to_string())?
        .ok_or("Item not saved")?;
    tx.commit().map_err(|e| e.to_string())?;
    Ok(saved)
}

pub fn delete_item(conn: &mut Connection, id: &str) -> Result<(), String> {
    let tx = conn.transaction().map_err(|e| e.to_string())?;
    let i = get_item(&tx, id)
        .map_err(|e| e.to_string())?
        .ok_or("Item not found")?;
    let now = now_iso(&tx).map_err(|e| e.to_string())?;
    tx.execute(
        "UPDATE items SET is_active = 0, updated_at = ?2, modified_at = ?2 WHERE id = ?1",
        params![id, now],
    )
    .map_err(|e| e.to_string())?;
    enqueue(&tx, &i.store_id, "item", id, "delete", &json!({ "id": id }))
        .map_err(|e| e.to_string())?;
    tx.commit().map_err(|e| e.to_string())
}

// ------------------------------------------------------- Tauri commands

pub(crate) fn with_conn<T>(
    db: &LocalDb,
    f: impl FnOnce(&mut Connection) -> Result<T, String>,
) -> Result<T, String> {
    let mut conn = db
        .conn
        .lock()
        .map_err(|_| "Local DB lock poisoned".to_string())?;
    f(&mut conn)
}

/// Run a local write, then wake the sync engine so it's pushed promptly.
pub(crate) fn write<T>(
    app: &AppHandle,
    db: &LocalDb,
    f: impl FnOnce(&mut Connection) -> Result<T, String>,
) -> Result<T, String> {
    let out = with_conn(db, f)?;
    crate::sync::request_sync(app);
    // A desktop edit: connected phones reload what they show.
    crate::lan::notify(app, &[]);
    Ok(out)
}

#[tauri::command]
pub async fn catalog_list_categories(
    db: State<'_, LocalDb>,
    store_id: String,
) -> Result<Vec<CategoryDto>, String> {
    with_conn(&db, |c| {
        list_categories(c, &store_id).map_err(|e| e.to_string())
    })
}

#[tauri::command]
pub async fn catalog_list_items(
    db: State<'_, LocalDb>,
    store_id: String,
) -> Result<Vec<ItemDto>, String> {
    with_conn(&db, |c| list_items(c, &store_id).map_err(|e| e.to_string()))
}

#[tauri::command]
pub async fn catalog_create_category(
    app: AppHandle,
    db: State<'_, LocalDb>,
    store_id: String,
    category: CategoryInput,
) -> Result<CategoryDto, String> {
    write(&app, &db, |c| create_category(c, &store_id, category))
}

#[tauri::command]
pub async fn catalog_update_category(
    app: AppHandle,
    db: State<'_, LocalDb>,
    id: String,
    category: CategoryInput,
) -> Result<CategoryDto, String> {
    write(&app, &db, |c| update_category(c, &id, category))
}

#[tauri::command]
pub async fn catalog_delete_category(
    app: AppHandle,
    db: State<'_, LocalDb>,
    id: String,
) -> Result<(), String> {
    write(&app, &db, |c| delete_category(c, &id))
}

#[tauri::command]
pub async fn catalog_reorder_categories(
    app: AppHandle,
    db: State<'_, LocalDb>,
    store_id: String,
    category_ids: Vec<String>,
) -> Result<(), String> {
    write(&app, &db, |c| {
        reorder_categories(c, &store_id, &category_ids)
    })
}

#[tauri::command]
pub async fn catalog_create_item(
    app: AppHandle,
    db: State<'_, LocalDb>,
    store_id: String,
    item: ItemInput,
) -> Result<ItemDto, String> {
    write(&app, &db, |c| create_item(c, &store_id, item))
}

#[tauri::command]
pub async fn catalog_update_item(
    app: AppHandle,
    db: State<'_, LocalDb>,
    id: String,
    item: ItemInput,
) -> Result<ItemDto, String> {
    write(&app, &db, |c| update_item(c, &id, item))
}

#[tauri::command]
pub async fn catalog_delete_item(
    app: AppHandle,
    db: State<'_, LocalDb>,
    id: String,
) -> Result<(), String> {
    write(&app, &db, |c| delete_item(c, &id))
}
