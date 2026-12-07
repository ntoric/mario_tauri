//! Native expenses and expense categories backed by the local SQLite DB.
//!
//! Same model as the menu (`catalog.rs`): every write goes into one
//! transaction together with an `outbox` entry, and the sync engine pushes
//! it to the cloud. Behaviour mirrors the cloud handlers:
//! - soft delete (`is_active = 0`)
//! - an expense needs a title and a non-zero amount
//! - `expense_date` is a UTC timestamp; date filters compare like Postgres
//!   (`endDate = 2026-12-07` means up to 2026-12-07 00:00:00)

use rusqlite::{params, Connection, OptionalExtension, Row, Transaction};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tauri::{AppHandle, State};

use super::catalog::{enqueue, now_iso, with_conn, write};
use super::LocalDb;

// ---------------------------------------------------------------- DTOs

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExpenseCategoryDto {
    pub id: String,
    pub store_id: String,
    pub name: String,
    pub description: String,
    pub is_active: bool,
    pub created_at: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExpenseDto {
    pub id: String,
    pub store_id: String,
    pub category_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub category_name: String,
    pub title: String,
    pub description: String,
    pub amount: f64,
    /// ISO-8601 UTC, e.g. `2026-12-07T00:00:00Z` (same shape as the cloud API).
    pub expense_date: String,
    pub payment_method: String,
    pub receipt_number: String,
    pub vendor: String,
    pub attachments: Vec<String>,
    pub is_active: bool,
    pub created_at: Option<String>,
    pub updated_at: Option<String>,
    pub created_by: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExpenseCategoryInput {
    pub name: Option<String>,
    pub description: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExpenseInput {
    pub category_id: Option<String>,
    pub title: Option<String>,
    pub description: Option<String>,
    pub amount: Option<f64>,
    pub expense_date: Option<String>,
    pub payment_method: Option<String>,
    pub receipt_number: Option<String>,
    pub vendor: Option<String>,
    pub attachments: Option<Vec<String>>,
}

// ------------------------------------------------------------- helpers

const ISO_OUT: &str = "%Y-%m-%dT%H:%M:%SZ";

/// Normalise any ISO / SQL date or timestamp to `YYYY-MM-DDTHH:MM:SS` (UTC).
fn normalize_ts(conn: &Connection, s: &str) -> Result<String, String> {
    conn.query_row(
        "SELECT strftime('%Y-%m-%dT%H:%M:%S', ?1)",
        [s.trim()],
        |r| r.get::<_, Option<String>>(0),
    )
    .map_err(|e| e.to_string())?
    .ok_or_else(|| format!("Invalid date: {s}"))
}

fn category_from_row(r: &Row) -> rusqlite::Result<ExpenseCategoryDto> {
    Ok(ExpenseCategoryDto {
        id: r.get("id")?,
        store_id: r.get::<_, Option<String>>("store_id")?.unwrap_or_default(),
        name: r.get::<_, Option<String>>("name")?.unwrap_or_default(),
        description: r
            .get::<_, Option<String>>("description")?
            .unwrap_or_default(),
        is_active: r.get::<_, Option<i64>>("is_active")?.unwrap_or(1) != 0,
        created_at: r.get("created_at_iso")?,
    })
}

fn expense_from_row(r: &Row) -> rusqlite::Result<ExpenseDto> {
    let attachments: Option<String> = r.get("attachments")?;
    Ok(ExpenseDto {
        id: r.get("id")?,
        store_id: r.get::<_, Option<String>>("store_id")?.unwrap_or_default(),
        category_id: r
            .get::<_, Option<String>>("category_id")?
            .unwrap_or_default(),
        category_name: r
            .get::<_, Option<String>>("category_name")?
            .unwrap_or_default(),
        title: r.get::<_, Option<String>>("title")?.unwrap_or_default(),
        description: r
            .get::<_, Option<String>>("description")?
            .unwrap_or_default(),
        amount: r.get::<_, Option<f64>>("amount")?.unwrap_or(0.0),
        expense_date: r
            .get::<_, Option<String>>("expense_date_iso")?
            .unwrap_or_default(),
        payment_method: r
            .get::<_, Option<String>>("payment_method")?
            .unwrap_or_default(),
        receipt_number: r
            .get::<_, Option<String>>("receipt_number")?
            .unwrap_or_default(),
        vendor: r.get::<_, Option<String>>("vendor")?.unwrap_or_default(),
        attachments: attachments
            .and_then(|a| serde_json::from_str(&a).ok())
            .unwrap_or_default(),
        is_active: r.get::<_, Option<i64>>("is_active")?.unwrap_or(1) != 0,
        created_at: r.get("created_at_iso")?,
        updated_at: r.get("updated_at_iso")?,
        created_by: r
            .get::<_, Option<String>>("created_by")?
            .unwrap_or_default(),
    })
}

const CATEGORY_SELECT: &str = "SELECT *, strftime('%Y-%m-%dT%H:%M:%SZ', created_at) AS created_at_iso FROM expense_categories";

fn expense_select() -> String {
    format!(
        "SELECT e.*, c.name AS category_name,
                strftime('{ISO_OUT}', e.expense_date) AS expense_date_iso,
                strftime('{ISO_OUT}', e.created_at) AS created_at_iso,
                strftime('{ISO_OUT}', e.updated_at) AS updated_at_iso
         FROM expenses e LEFT JOIN expense_categories c ON c.id = e.category_id"
    )
}

fn get_category(conn: &Connection, id: &str) -> rusqlite::Result<Option<ExpenseCategoryDto>> {
    conn.query_row(
        &format!("{CATEGORY_SELECT} WHERE id = ?1"),
        [id],
        category_from_row,
    )
    .optional()
}

fn get_expense(conn: &Connection, id: &str) -> rusqlite::Result<Option<ExpenseDto>> {
    conn.query_row(
        &format!("{} WHERE e.id = ?1", expense_select()),
        [id],
        expense_from_row,
    )
    .optional()
}

fn category_payload(c: &ExpenseCategoryDto) -> Value {
    json!({ "id": c.id, "store_id": c.store_id, "name": c.name, "description": c.description, "is_active": c.is_active })
}

fn expense_payload(e: &ExpenseDto) -> Value {
    json!({
        "id": e.id, "store_id": e.store_id, "category_id": e.category_id, "title": e.title,
        "description": e.description, "amount": e.amount, "expense_date": e.expense_date,
        "payment_method": e.payment_method, "receipt_number": e.receipt_number, "vendor": e.vendor,
        "attachments": e.attachments, "is_active": e.is_active, "created_by": e.created_by,
    })
}

fn opt(s: &str) -> Option<&str> {
    (!s.is_empty()).then_some(s)
}

fn save_category(tx: &Transaction, c: &ExpenseCategoryDto) -> rusqlite::Result<()> {
    let now = now_iso(tx)?;
    tx.execute(
        "INSERT INTO expense_categories (id, store_id, name, description, is_active, created_at, modified_at)
         VALUES (?1, ?2, ?3, ?4, ?5, strftime('%Y-%m-%dT%H:%M:%S', ?6), ?6)
         ON CONFLICT(id) DO UPDATE SET name = excluded.name, description = excluded.description,
           is_active = excluded.is_active, modified_at = excluded.modified_at",
        params![c.id, c.store_id, c.name, c.description, c.is_active as i64, now],
    )?;
    Ok(())
}

/// `e.expense_date` must already be normalised (`...Z` accepted).
fn save_expense(tx: &Transaction, e: &ExpenseDto) -> rusqlite::Result<()> {
    let now = now_iso(tx)?;
    tx.execute(
        "INSERT INTO expenses (id, store_id, category_id, title, description, amount, expense_date,
            payment_method, receipt_number, vendor, attachments, is_active, created_by,
            created_at, updated_at, modified_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, strftime('%Y-%m-%dT%H:%M:%S', ?7), ?8, ?9, ?10, ?11, ?12, ?13,
            strftime('%Y-%m-%dT%H:%M:%S', ?14), strftime('%Y-%m-%dT%H:%M:%S', ?14), ?14)
         ON CONFLICT(id) DO UPDATE SET
           category_id = excluded.category_id, title = excluded.title, description = excluded.description,
           amount = excluded.amount, expense_date = excluded.expense_date,
           payment_method = excluded.payment_method, receipt_number = excluded.receipt_number,
           vendor = excluded.vendor, attachments = excluded.attachments, is_active = excluded.is_active,
           updated_at = excluded.updated_at, modified_at = excluded.modified_at",
        params![
            e.id, e.store_id, opt(&e.category_id), e.title, e.description, e.amount, e.expense_date,
            opt(&e.payment_method), opt(&e.receipt_number), opt(&e.vendor),
            serde_json::to_string(&e.attachments).unwrap_or_else(|_| "[]".into()),
            e.is_active as i64, opt(&e.created_by), now
        ],
    )?;
    Ok(())
}

fn validate_expense(conn: &Connection, store_id: &str, e: &mut ExpenseDto) -> Result<(), String> {
    e.title = e.title.trim().to_string();
    if e.title.is_empty() || e.amount == 0.0 || !e.amount.is_finite() {
        return Err("Title and amount are required".into());
    }
    if !e.category_id.is_empty() {
        let ok: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM expense_categories WHERE id = ?1 AND store_id = ?2)",
                params![e.category_id, store_id],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
        if !ok {
            return Err("Category not found in this store".into());
        }
    }
    Ok(())
}

// ---------------------------------------------------- core operations

pub fn list_categories(
    conn: &Connection,
    store_id: &str,
) -> rusqlite::Result<Vec<ExpenseCategoryDto>> {
    let mut st = conn.prepare(&format!(
        "{CATEGORY_SELECT} WHERE store_id = ?1 AND is_active = 1 ORDER BY name"
    ))?;
    let rows = st.query_map([store_id], category_from_row)?;
    rows.collect()
}

/// Active expenses, newest first. `start`/`end` are inclusive bounds compared
/// as timestamps (a bare date means midnight). `min_date` is the store's
/// data-retention cutoff for non-superadmins; it narrows `start`.
pub fn list_expenses(
    conn: &Connection,
    store_id: &str,
    start: Option<&str>,
    end: Option<&str>,
    min_date: Option<&str>,
) -> Result<Vec<ExpenseDto>, String> {
    let norm = |v: Option<&str>| -> Result<Option<String>, String> {
        v.filter(|s| !s.trim().is_empty())
            .map(|s| normalize_ts(conn, s))
            .transpose()
    };
    let (start, end, min_date) = (norm(start)?, norm(end)?, norm(min_date)?);
    let mut st = conn
        .prepare(&format!(
            "{} WHERE e.store_id = ?1 AND e.is_active = 1
               AND (?2 IS NULL OR e.expense_date >= ?2)
               AND (?3 IS NULL OR e.expense_date <= ?3)
               AND (?4 IS NULL OR e.expense_date >= ?4)
             ORDER BY e.expense_date DESC, e.rowid DESC",
            expense_select()
        ))
        .map_err(|e| e.to_string())?;
    let rows = st
        .query_map(params![store_id, start, end, min_date], expense_from_row)
        .map_err(|e| e.to_string())?;
    rows.collect::<Result<_, _>>().map_err(|e| e.to_string())
}

pub fn create_category(
    conn: &mut Connection,
    store_id: &str,
    input: ExpenseCategoryInput,
) -> Result<ExpenseCategoryDto, String> {
    let name = input.name.unwrap_or_default().trim().to_string();
    if name.is_empty() {
        return Err("Name is required".into());
    }
    let tx = conn.transaction().map_err(|e| e.to_string())?;
    let mut c = ExpenseCategoryDto {
        id: uuid::Uuid::new_v4().to_string(),
        store_id: store_id.into(),
        name,
        description: input.description.unwrap_or_default(),
        is_active: true,
        created_at: None,
    };
    save_category(&tx, &c).map_err(|e| e.to_string())?;
    enqueue(
        &tx,
        store_id,
        "expense_category",
        &c.id,
        "upsert",
        &category_payload(&c),
    )
    .map_err(|e| e.to_string())?;
    c = get_category(&tx, &c.id)
        .map_err(|e| e.to_string())?
        .ok_or("Category not saved")?;
    tx.commit().map_err(|e| e.to_string())?;
    Ok(c)
}

pub fn update_category(
    conn: &mut Connection,
    id: &str,
    input: ExpenseCategoryInput,
) -> Result<ExpenseCategoryDto, String> {
    let tx = conn.transaction().map_err(|e| e.to_string())?;
    let mut c = get_category(&tx, id)
        .map_err(|e| e.to_string())?
        .ok_or("Expense category not found")?;
    if let Some(n) = input.name {
        let n = n.trim().to_string();
        if n.is_empty() {
            return Err("Name is required".into());
        }
        c.name = n;
    }
    if let Some(d) = input.description {
        c.description = d;
    }
    save_category(&tx, &c).map_err(|e| e.to_string())?;
    enqueue(
        &tx,
        &c.store_id,
        "expense_category",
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
        .ok_or("Expense category not found")?;
    let now = now_iso(&tx).map_err(|e| e.to_string())?;
    tx.execute(
        "UPDATE expense_categories SET is_active = 0, modified_at = ?2 WHERE id = ?1",
        params![id, now],
    )
    .map_err(|e| e.to_string())?;
    enqueue(
        &tx,
        &c.store_id,
        "expense_category",
        id,
        "delete",
        &json!({ "id": id }),
    )
    .map_err(|e| e.to_string())?;
    tx.commit().map_err(|e| e.to_string())
}

pub fn create_expense(
    conn: &mut Connection,
    store_id: &str,
    user_id: &str,
    input: ExpenseInput,
) -> Result<ExpenseDto, String> {
    let tx = conn.transaction().map_err(|e| e.to_string())?;
    let date = match input
        .expense_date
        .as_deref()
        .filter(|s| !s.trim().is_empty())
    {
        Some(d) => normalize_ts(&tx, d)?,
        None => normalize_ts(&tx, "now")?,
    };
    let mut e = ExpenseDto {
        id: uuid::Uuid::new_v4().to_string(),
        store_id: store_id.into(),
        category_id: input.category_id.unwrap_or_default(),
        category_name: String::new(),
        title: input.title.unwrap_or_default(),
        description: input.description.unwrap_or_default(),
        amount: input.amount.unwrap_or(0.0),
        expense_date: format!("{date}Z"),
        payment_method: input.payment_method.unwrap_or_default(),
        receipt_number: input.receipt_number.unwrap_or_default(),
        vendor: input.vendor.unwrap_or_default(),
        attachments: input.attachments.unwrap_or_default(),
        is_active: true,
        created_at: None,
        updated_at: None,
        created_by: user_id.into(),
    };
    validate_expense(&tx, store_id, &mut e)?;
    save_expense(&tx, &e).map_err(|e| e.to_string())?;
    enqueue(
        &tx,
        store_id,
        "expense",
        &e.id,
        "upsert",
        &expense_payload(&e),
    )
    .map_err(|e| e.to_string())?;
    let saved = get_expense(&tx, &e.id)
        .map_err(|e| e.to_string())?
        .ok_or("Expense not saved")?;
    tx.commit().map_err(|e| e.to_string())?;
    Ok(saved)
}

pub fn update_expense(
    conn: &mut Connection,
    id: &str,
    input: ExpenseInput,
) -> Result<ExpenseDto, String> {
    let tx = conn.transaction().map_err(|e| e.to_string())?;
    let mut e = get_expense(&tx, id)
        .map_err(|e| e.to_string())?
        .ok_or("Expense not found")?;
    if let Some(v) = input.category_id {
        e.category_id = v;
    }
    if let Some(v) = input.title {
        e.title = v;
    }
    if let Some(v) = input.description {
        e.description = v;
    }
    if let Some(v) = input.amount {
        e.amount = v;
    }
    if let Some(v) = input.expense_date.filter(|s| !s.trim().is_empty()) {
        e.expense_date = format!("{}Z", normalize_ts(&tx, &v)?);
    }
    if let Some(v) = input.payment_method {
        e.payment_method = v;
    }
    if let Some(v) = input.receipt_number {
        e.receipt_number = v;
    }
    if let Some(v) = input.vendor {
        e.vendor = v;
    }
    if let Some(v) = input.attachments {
        e.attachments = v;
    }
    let store_id = e.store_id.clone();
    validate_expense(&tx, &store_id, &mut e)?;
    save_expense(&tx, &e).map_err(|e| e.to_string())?;
    enqueue(
        &tx,
        &store_id,
        "expense",
        &e.id,
        "upsert",
        &expense_payload(&e),
    )
    .map_err(|e| e.to_string())?;
    let saved = get_expense(&tx, id)
        .map_err(|e| e.to_string())?
        .ok_or("Expense not saved")?;
    tx.commit().map_err(|e| e.to_string())?;
    Ok(saved)
}

pub fn delete_expense(conn: &mut Connection, id: &str) -> Result<(), String> {
    let tx = conn.transaction().map_err(|e| e.to_string())?;
    let e = get_expense(&tx, id)
        .map_err(|e| e.to_string())?
        .ok_or("Expense not found")?;
    let now = now_iso(&tx).map_err(|e| e.to_string())?;
    tx.execute(
        "UPDATE expenses SET is_active = 0, updated_at = strftime('%Y-%m-%dT%H:%M:%S', ?2), modified_at = ?2 WHERE id = ?1",
        params![id, now],
    )
    .map_err(|e| e.to_string())?;
    enqueue(
        &tx,
        &e.store_id,
        "expense",
        id,
        "delete",
        &json!({ "id": id }),
    )
    .map_err(|e| e.to_string())?;
    tx.commit().map_err(|e| e.to_string())
}

// ------------------------------------------------------- Tauri commands

#[tauri::command]
pub async fn expense_list_categories(
    db: State<'_, LocalDb>,
    store_id: String,
) -> Result<Vec<ExpenseCategoryDto>, String> {
    with_conn(&db, |c| {
        list_categories(c, &store_id).map_err(|e| e.to_string())
    })
}

#[tauri::command]
pub async fn expense_create_category(
    app: AppHandle,
    db: State<'_, LocalDb>,
    store_id: String,
    category: ExpenseCategoryInput,
) -> Result<ExpenseCategoryDto, String> {
    write(&app, &db, |c| create_category(c, &store_id, category))
}

#[tauri::command]
pub async fn expense_update_category(
    app: AppHandle,
    db: State<'_, LocalDb>,
    id: String,
    category: ExpenseCategoryInput,
) -> Result<ExpenseCategoryDto, String> {
    write(&app, &db, |c| update_category(c, &id, category))
}

#[tauri::command]
pub async fn expense_delete_category(
    app: AppHandle,
    db: State<'_, LocalDb>,
    id: String,
) -> Result<(), String> {
    write(&app, &db, |c| delete_category(c, &id))
}

#[tauri::command]
pub async fn expense_list(
    db: State<'_, LocalDb>,
    store_id: String,
    start_date: Option<String>,
    end_date: Option<String>,
    min_date: Option<String>,
) -> Result<Vec<ExpenseDto>, String> {
    with_conn(&db, |c| {
        list_expenses(
            c,
            &store_id,
            start_date.as_deref(),
            end_date.as_deref(),
            min_date.as_deref(),
        )
    })
}

#[tauri::command]
pub async fn expense_create(
    app: AppHandle,
    db: State<'_, LocalDb>,
    store_id: String,
    user_id: String,
    expense: ExpenseInput,
) -> Result<ExpenseDto, String> {
    write(&app, &db, |c| {
        create_expense(c, &store_id, &user_id, expense)
    })
}

#[tauri::command]
pub async fn expense_update(
    app: AppHandle,
    db: State<'_, LocalDb>,
    id: String,
    expense: ExpenseInput,
) -> Result<ExpenseDto, String> {
    write(&app, &db, |c| update_expense(c, &id, expense))
}

#[tauri::command]
pub async fn expense_delete(
    app: AppHandle,
    db: State<'_, LocalDb>,
    id: String,
) -> Result<(), String> {
    write(&app, &db, |c| delete_expense(c, &id))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> Connection {
        let p = std::env::temp_dir().join(format!(
            "mario_exp_{}_{}.db",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        crate::local_db::open_at(&p)
            .unwrap()
            .conn
            .into_inner()
            .unwrap()
    }

    fn input(title: &str, amount: f64, date: &str) -> ExpenseInput {
        ExpenseInput {
            title: Some(title.into()),
            amount: Some(amount),
            expense_date: Some(date.into()),
            ..Default::default()
        }
    }

    #[test]
    fn crud_writes_outbox_with_cloud_shaped_payload() {
        let mut c = db();
        let cat = create_category(
            &mut c,
            "s1",
            ExpenseCategoryInput {
                name: Some("Rent".into()),
                ..Default::default()
            },
        )
        .unwrap();
        let mut inp = input("April rent", 15000.0, "2026-12-07T00:00:00.000Z");
        inp.category_id = Some(cat.id.clone());
        let e = create_expense(&mut c, "s1", "u1", inp).unwrap();
        assert_eq!(e.expense_date, "2026-12-07T00:00:00Z");
        assert_eq!(e.category_name, "Rent");
        assert_eq!(e.created_by, "u1");
        update_expense(
            &mut c,
            &e.id,
            ExpenseInput {
                vendor: Some("Landlord".into()),
                ..Default::default()
            },
        )
        .unwrap();
        delete_expense(&mut c, &e.id).unwrap();
        assert!(list_expenses(&c, "s1", None, None, None)
            .unwrap()
            .is_empty());

        let mut st = c
            .prepare("SELECT entity, operation, payload FROM outbox ORDER BY created_at, rowid")
            .unwrap();
        let rows: Vec<(String, String, String)> = st
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        let ops: Vec<String> = rows.iter().map(|(e, o, _)| format!("{e}:{o}")).collect();
        assert_eq!(
            ops,
            [
                "expense_category:upsert",
                "expense:upsert",
                "expense:upsert",
                "expense:delete"
            ]
        );
        let p: Value = serde_json::from_str(&rows[2].2).unwrap();
        assert_eq!(p["vendor"], "Landlord");
        assert_eq!(p["expense_date"], "2026-12-07T00:00:00Z");
        assert_eq!(p["attachments"], json!([]));
    }

    #[test]
    fn validation_matches_cloud() {
        let mut c = db();
        assert!(create_expense(&mut c, "s1", "u1", input("", 10.0, "2026-12-07")).is_err());
        assert!(create_expense(&mut c, "s1", "u1", input("Zero", 0.0, "2026-12-07")).is_err());
        assert!(create_expense(&mut c, "s1", "u1", input("Bad date", 5.0, "not a date")).is_err());
        assert!(create_category(&mut c, "s1", ExpenseCategoryInput::default()).is_err());
        let other = create_category(
            &mut c,
            "s2",
            ExpenseCategoryInput {
                name: Some("X".into()),
                ..Default::default()
            },
        )
        .unwrap();
        let mut inp = input("Wrong store", 5.0, "2026-12-07");
        inp.category_id = Some(other.id);
        assert!(create_expense(&mut c, "s1", "u1", inp).is_err());
        // Negative amounts are allowed (refunds), like the cloud.
        assert!(create_expense(&mut c, "s1", "u1", input("Refund", -5.0, "2026-12-07")).is_ok());
    }

    #[test]
    fn date_filters_behave_like_postgres() {
        let mut c = db();
        create_expense(
            &mut c,
            "s1",
            "u1",
            input("Nov 30", 1.0, "2026-11-30T10:00:00Z"),
        )
        .unwrap();
        create_expense(
            &mut c,
            "s1",
            "u1",
            input("Dec 1", 2.0, "2026-12-01T00:00:00Z"),
        )
        .unwrap();
        create_expense(
            &mut c,
            "s1",
            "u1",
            input("Dec 7 midnight", 3.0, "2026-12-07"),
        )
        .unwrap();
        create_expense(
            &mut c,
            "s1",
            "u1",
            input("Dec 7 noon", 4.0, "2026-12-07T12:00:00Z"),
        )
        .unwrap();
        let titles = |s, e, m| -> Vec<String> {
            list_expenses(&c, "s1", s, e, m)
                .unwrap()
                .into_iter()
                .map(|x| x.title)
                .collect()
        };
        // Newest first.
        assert_eq!(
            titles(None, None, None),
            ["Dec 7 noon", "Dec 7 midnight", "Dec 1", "Nov 30"]
        );
        // endDate = a bare date is midnight (same as the cloud query).
        assert_eq!(
            titles(Some("2026-12-01"), Some("2026-12-07"), None),
            ["Dec 7 midnight", "Dec 1"]
        );
        // Retention cutoff narrows the start.
        assert_eq!(
            titles(Some("2026-11-01"), None, Some("2026-12-02")),
            ["Dec 7 noon", "Dec 7 midnight"]
        );
        assert!(list_expenses(&c, "s1", Some("garbage"), None, None).is_err());
    }

    #[test]
    fn cloud_rows_are_normalised_on_apply() {
        let mut c = db();
        let rows = json!({
            "expenseCategories": [{"id": "ec1", "store_id": "s1", "name": "Utilities", "is_active": true,
                                   "created_at": "2026-12-01T09:15:00.123456"}],
            "expenses": [{"id": "e1", "store_id": "s1", "category_id": "ec1", "title": "Power", "amount": "1250.50",
                          "expense_date": "2026-12-05T00:00:00", "attachments": [], "is_active": true,
                          "created_by": "u9", "created_at": "2026-12-05T08:00:00.5", "updated_at": "2026-12-05T08:00:00.5"}]
        });
        crate::sync::apply_snapshot(&mut c, "s1", &rows, "boot").unwrap();
        let list = list_expenses(&c, "s1", Some("2026-12-05"), Some("2026-12-05"), None).unwrap();
        assert_eq!(list.len(), 1);
        let e = &list[0];
        assert_eq!(
            (e.title.as_str(), e.amount, e.category_name.as_str()),
            ("Power", 1250.5, "Utilities")
        );
        assert_eq!(e.expense_date, "2026-12-05T00:00:00Z");
        assert_eq!(e.created_at.as_deref(), Some("2026-12-05T08:00:00Z"));
        assert_eq!(
            list_categories(&c, "s1").unwrap()[0].created_at.as_deref(),
            Some("2026-12-01T09:15:00Z")
        );
    }
}
