//! Native table & section management, mirroring the cloud handlers in
//! `backend/internal/handler/table.go`:
//! - a table is unique per (store, section) by number and by name; numbers
//!   and names may repeat across sections;
//! - creating with number 0 takes the next free number in that section;
//! - renaming a section moves its tables; deleting one moves its tables to
//!   the default (no-section) bucket; one section can be the default;
//! - deleting a table is a hard delete and its orders keep their label.
//!
//! Writes queue an operation; the cloud applies it with the same repository
//! code and keeps the ids given here, then the rows sync back.

use rusqlite::{params, Connection, OptionalExtension, Transaction};
use serde::Deserialize;
use serde_json::{json, Value};
use tauri::{AppHandle, State};

use super::catalog::{enqueue, write};
use super::orders::now_ms;
use super::LocalDb;

pub const E_TABLE: &str = "table";
pub const E_SECTION: &str = "table_section";

fn e(err: rusqlite::Error) -> String {
    err.to_string()
}

#[derive(Debug, Default, Deserialize, Clone)]
pub struct Position {
    pub x: Option<f64>,
    pub y: Option<f64>,
}

#[derive(Debug, Default, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct TableInput {
    pub number: Option<f64>,
    pub name: Option<String>,
    pub seats: Option<f64>,
    pub position: Option<Position>,
    pub section: Option<String>,
}

fn table_json(conn: &Connection, id: &str) -> rusqlite::Result<Option<Value>> {
    conn.query_row(
        "SELECT id, store_id, number, name, seats, COALESCE(position_x, 0), COALESCE(position_y, 0), section FROM tables WHERE id = ?1",
        [id],
        |r| {
            let mut t = serde_json::Map::new();
            t.insert("id".into(), json!(r.get::<_, String>(0)?));
            t.insert("storeId".into(), json!(r.get::<_, Option<String>>(1)?.unwrap_or_default()));
            t.insert("number".into(), json!(r.get::<_, Option<i64>>(2)?.unwrap_or(0)));
            if let Some(n) = r.get::<_, Option<String>>(3)?.filter(|n| !n.is_empty()) {
                t.insert("name".into(), json!(n));
            }
            t.insert("seats".into(), json!(r.get::<_, Option<i64>>(4)?.unwrap_or(0)));
            t.insert("position".into(), json!({ "x": r.get::<_, i64>(5)?, "y": r.get::<_, i64>(6)? }));
            t.insert("isActive".into(), json!(true));
            if let Some(s) = r.get::<_, Option<String>>(7)? {
                t.insert("section".into(), json!(s));
            }
            Ok(Value::Object(t))
        },
    )
    .optional()
}

/// Same rules (and messages) as the cloud's unique indexes on tables.
fn check_unique(tx: &Transaction, store: &str, section: Option<&str>, number: i64, name: Option<&str>, except: &str) -> Result<(), String> {
    let sec = section.unwrap_or_default();
    let dup_num: bool = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM tables WHERE store_id = ?1 AND COALESCE(section, '') = ?2 AND number = ?3 AND id <> ?4)",
            params![store, sec, number, except],
            |r| r.get(0),
        )
        .map_err(e)?;
    if dup_num {
        return Err("A table with this number already exists in this section".into());
    }
    if let Some(n) = name.filter(|n| !n.is_empty()) {
        let dup_name: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM tables WHERE store_id = ?1 AND COALESCE(section, '') = ?2 AND name = ?3 AND id <> ?4)",
                params![store, sec, n, except],
                |r| r.get(0),
            )
            .map_err(e)?;
        if dup_name {
            return Err("A table with this name already exists in this section".into());
        }
    }
    Ok(())
}

/// Would moving `store`'s tables from section `from` into `to` clash?
fn bucket_clash(tx: &Transaction, store: &str, from: &str, to: &str) -> Result<bool, String> {
    tx.query_row(
        "SELECT EXISTS(
            SELECT 1 FROM tables a JOIN tables b ON a.store_id = b.store_id AND a.id <> b.id
            WHERE a.store_id = ?1 AND COALESCE(a.section, '') = ?2 AND COALESCE(b.section, '') = ?3
              AND (a.number = b.number OR (a.name IS NOT NULL AND a.name <> '' AND a.name = b.name)))",
        params![store, from, to],
        |r| r.get(0),
    )
    .map_err(e)
}

fn payload(number: i64, name: &Option<String>, seats: i64, x: i64, y: i64, section: &Option<String>) -> Value {
    json!({ "number": number, "name": name, "seats": seats, "position_x": x, "position_y": y, "section": section })
}

pub fn create_table(conn: &mut Connection, store: &str, input: TableInput) -> Result<Value, String> {
    let tx = conn.transaction().map_err(e)?;
    let name = input.name.as_deref().map(str::trim).filter(|n| !n.is_empty()).map(String::from);
    let section = input.section.clone().filter(|s| !s.is_empty());
    let mut number = input.number.unwrap_or(0.0) as i64;
    if number <= 0 {
        // Next free number within the target section (cloud: NextNumber).
        number = tx
            .query_row(
                "SELECT COALESCE(MAX(number), 0) + 1 FROM tables WHERE store_id = ?1 AND COALESCE(section, '') = ?2",
                params![store, section.as_deref().unwrap_or_default()],
                |r| r.get(0),
            )
            .map_err(e)?;
    }
    check_unique(&tx, store, section.as_deref(), number, name.as_deref(), "")?;
    let pos = input.position.clone().unwrap_or_default();
    let (x, y) = (pos.x.unwrap_or(0.0) as i64, pos.y.unwrap_or(0.0) as i64);
    let seats = input.seats.unwrap_or(0.0) as i64;
    let id = uuid::Uuid::new_v4().to_string();
    let now = now_ms(&tx).map_err(e)?;
    tx.execute(
        "INSERT INTO tables (id, store_id, number, name, seats, position_x, position_y, section, is_active, modified_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 1, ?9)",
        params![id, store, number, name, seats, x, y, section, now],
    )
    .map_err(e)?;
    enqueue(&tx, store, E_TABLE, &id, "create", &payload(number, &name, seats, x, y, &section)).map_err(e)?;
    let out = table_json(&tx, &id).map_err(e)?.ok_or("Table not saved")?;
    tx.commit().map_err(e)?;
    Ok(out)
}

/// PUT /tables/:id semantics: number, seats, position and section are taken
/// as given (absent section = default bucket); an absent name is kept.
pub fn update_table(conn: &mut Connection, id: &str, input: TableInput) -> Result<Value, String> {
    let tx = conn.transaction().map_err(e)?;
    let (store, old_name): (String, Option<String>) = tx
        .query_row("SELECT store_id, name FROM tables WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()
        .map_err(e)?
        .ok_or("Table not found")?;
    let name = match &input.name {
        Some(n) => Some(n.trim().to_string()),
        None => old_name,
    };
    let section = input.section.clone().filter(|s| !s.is_empty());
    let number = input.number.unwrap_or(0.0) as i64;
    check_unique(&tx, &store, section.as_deref(), number, name.as_deref(), id)?;
    let pos = input.position.clone().unwrap_or_default();
    let (x, y) = (pos.x.unwrap_or(0.0) as i64, pos.y.unwrap_or(0.0) as i64);
    let seats = input.seats.unwrap_or(0.0) as i64;
    let now = now_ms(&tx).map_err(e)?;
    tx.execute(
        "UPDATE tables SET number = ?2, seats = ?3, position_x = ?4, position_y = ?5, section = ?6, name = ?7, modified_at = ?8 WHERE id = ?1",
        params![id, number, seats, x, y, section, name, now],
    )
    .map_err(e)?;
    let push_name = input.name.as_ref().map(|n| n.trim().to_string());
    enqueue(&tx, &store, E_TABLE, id, "update", &payload(number, &push_name, seats, x, y, &section)).map_err(e)?;
    let out = table_json(&tx, id).map_err(e)?.ok_or("Table not found")?;
    tx.commit().map_err(e)?;
    Ok(out)
}

pub fn delete_table(conn: &mut Connection, id: &str) -> Result<(), String> {
    let tx = conn.transaction().map_err(e)?;
    let store: String = tx
        .query_row("SELECT store_id FROM tables WHERE id = ?1", [id], |r| r.get(0))
        .optional()
        .map_err(e)?
        .ok_or("Table not found")?;
    // Orders keep their table number/name snapshot (cloud: ON DELETE SET NULL).
    tx.execute("UPDATE orders SET table_id = NULL WHERE table_id = ?1", [id]).map_err(e)?;
    tx.execute("DELETE FROM tables WHERE id = ?1", [id]).map_err(e)?;
    enqueue(&tx, &store, E_TABLE, id, "delete", &json!({})).map_err(e)?;
    tx.commit().map_err(e)
}

fn section_id(tx: &Transaction, store: &str, name: &str) -> rusqlite::Result<Option<String>> {
    tx.query_row("SELECT id FROM table_sections WHERE store_id = ?1 AND name = ?2", params![store, name], |r| r.get(0))
        .optional()
}

pub fn create_section(conn: &mut Connection, store: &str, name: &str) -> Result<(), String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("Section name is required".into());
    }
    let tx = conn.transaction().map_err(e)?;
    if section_id(&tx, store, name).map_err(e)?.is_some() {
        return Ok(()); // like the cloud: an existing name is ignored
    }
    let id = uuid::Uuid::new_v4().to_string();
    let now = now_ms(&tx).map_err(e)?;
    tx.execute(
        "INSERT INTO table_sections (id, store_id, name, is_default, created_at, modified_at) VALUES (?1, ?2, ?3, 0, ?4, ?4)",
        params![id, store, name, now],
    )
    .map_err(e)?;
    enqueue(&tx, store, E_SECTION, &id, "create", &json!({ "name": name })).map_err(e)?;
    tx.commit().map_err(e)
}

/// `old_name` "" targets the default bucket (tables without a section).
pub fn rename_section(conn: &mut Connection, store: &str, old_name: &str, new_name: &str) -> Result<(), String> {
    if new_name.is_empty() {
        return Err("New section name is required".into());
    }
    let tx = conn.transaction().map_err(e)?;
    let existing = if old_name.is_empty() { None } else { section_id(&tx, store, old_name).map_err(e)? };
    if old_name != new_name {
        // Cloud: renaming the section row onto a taken name violates the unique key.
        if existing.is_some() && section_id(&tx, store, new_name).map_err(e)?.is_some() {
            return Err("A section with this name already exists".into());
        }
        if bucket_clash(&tx, store, old_name, new_name)? {
            return Err("Renaming would create tables with duplicate numbers or names in the target section".into());
        }
    }
    let now = now_ms(&tx).map_err(e)?;
    tx.execute(
        "UPDATE tables SET section = ?3, modified_at = ?4 WHERE store_id = ?1 AND COALESCE(section, '') = ?2",
        params![store, old_name, new_name, now],
    )
    .map_err(e)?;
    if !old_name.is_empty() {
        tx.execute(
            "UPDATE table_sections SET name = ?3, modified_at = ?4 WHERE store_id = ?1 AND name = ?2",
            params![store, old_name, new_name, now],
        )
        .map_err(e)?;
    }
    let key = existing.unwrap_or_else(|| format!("default:{store}"));
    enqueue(&tx, store, E_SECTION, &key, "rename", &json!({ "old_name": old_name, "new_name": new_name })).map_err(e)?;
    tx.commit().map_err(e)
}

pub fn set_default_section(conn: &mut Connection, store: &str, name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("Section name is required".into());
    }
    let tx = conn.transaction().map_err(e)?;
    let now = now_ms(&tx).map_err(e)?;
    let id = match section_id(&tx, store, name).map_err(e)? {
        Some(id) => id,
        None => {
            let id = uuid::Uuid::new_v4().to_string();
            tx.execute(
                "INSERT INTO table_sections (id, store_id, name, is_default, created_at, modified_at) VALUES (?1, ?2, ?3, 0, ?4, ?4)",
                params![id, store, name, now],
            )
            .map_err(e)?;
            id
        }
    };
    tx.execute(
        "UPDATE table_sections SET is_default = (name = ?2), modified_at = ?3 WHERE store_id = ?1",
        params![store, name, now],
    )
    .map_err(e)?;
    // The id is sent so a section created here keeps it in the cloud.
    enqueue(&tx, store, E_SECTION, &id, "set_default", &json!({ "name": name })).map_err(e)?;
    tx.commit().map_err(e)
}

/// Moves the section's tables to the default bucket and removes the section.
pub fn delete_section(conn: &mut Connection, store: &str, name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("Section name required".into());
    }
    let tx = conn.transaction().map_err(e)?;
    if bucket_clash(&tx, store, name, "")? {
        return Err("Deleting this section would create duplicate table numbers or names in the default section".into());
    }
    let key = section_id(&tx, store, name).map_err(e)?.unwrap_or_else(|| format!("section:{store}:{name}"));
    let now = now_ms(&tx).map_err(e)?;
    tx.execute(
        "UPDATE tables SET section = NULL, modified_at = ?3 WHERE store_id = ?1 AND COALESCE(section, '') = ?2",
        params![store, name, now],
    )
    .map_err(e)?;
    tx.execute("DELETE FROM table_sections WHERE store_id = ?1 AND name = ?2", params![store, name]).map_err(e)?;
    enqueue(&tx, store, E_SECTION, &key, "delete", &json!({ "name": name })).map_err(e)?;
    tx.commit().map_err(e)
}

/// Active tables of the store (frontend `Table` JSON).
pub fn list_tables(c: &Connection, store_id: &str) -> Result<Value, String> {
    let mut st = c
        .prepare(
            "SELECT id, store_id, number, name, seats, COALESCE(position_x, 0), COALESCE(position_y, 0), section, COALESCE(is_active, 1)
             FROM tables WHERE store_id = ?1 AND COALESCE(is_active, 1) = 1 ORDER BY number",
        )
        .map_err(|e| e.to_string())?;
    let rows = st
        .query_map([store_id], |r| {
            let mut t = serde_json::Map::new();
            t.insert("id".into(), json!(r.get::<_, String>(0)?));
            t.insert("storeId".into(), json!(r.get::<_, Option<String>>(1)?.unwrap_or_default()));
            t.insert("number".into(), json!(r.get::<_, Option<i64>>(2)?.unwrap_or(0)));
            if let Some(n) = r.get::<_, Option<String>>(3)? {
                t.insert("name".into(), json!(n));
            }
            t.insert("seats".into(), json!(r.get::<_, Option<i64>>(4)?.unwrap_or(0)));
            t.insert("position".into(), json!({ "x": r.get::<_, i64>(5)?, "y": r.get::<_, i64>(6)? }));
            if let Some(s) = r.get::<_, Option<String>>(7)? {
                t.insert("section".into(), json!(s));
            }
            t.insert("isActive".into(), json!(r.get::<_, i64>(8)? != 0));
            Ok(serde_json::Value::Object(t))
        })
        .map_err(|e| e.to_string())?;
    rows.collect::<Result<Vec<_>, _>>().map(Value::from).map_err(|e| e.to_string())
}

/// The store's table sections (frontend `TableSection` JSON).
pub fn list_sections(c: &Connection, store_id: &str) -> Result<Value, String> {
    let mut st = c
        .prepare(
            "SELECT id, store_id, name, COALESCE(is_default, 0), strftime('%Y-%m-%dT%H:%M:%SZ', created_at)
             FROM table_sections WHERE store_id = ?1 ORDER BY name",
        )
        .map_err(|e| e.to_string())?;
    let rows = st
        .query_map([store_id], |r| {
            Ok(json!({ "id": r.get::<_, String>(0)?, "storeId": r.get::<_, String>(1)?, "name": r.get::<_, String>(2)?,
                       "isDefault": r.get::<_, i64>(3)? != 0, "createdAt": r.get::<_, Option<String>>(4)? }))
        })
        .map_err(|e| e.to_string())?;
    rows.collect::<Result<Vec<_>, _>>().map(Value::from).map_err(|e| e.to_string())
}

// ------------------------------------------------------- Tauri commands

#[tauri::command]
pub async fn tables_create(app: AppHandle, db: State<'_, LocalDb>, store_id: String, table: TableInput) -> Result<Value, String> {
    write(&app, &db, |c| create_table(c, &store_id, table))
}

#[tauri::command]
pub async fn tables_update(app: AppHandle, db: State<'_, LocalDb>, id: String, table: TableInput) -> Result<Value, String> {
    write(&app, &db, |c| update_table(c, &id, table))
}

#[tauri::command]
pub async fn tables_delete(app: AppHandle, db: State<'_, LocalDb>, id: String) -> Result<(), String> {
    write(&app, &db, |c| delete_table(c, &id))
}

#[tauri::command]
pub async fn sections_create(app: AppHandle, db: State<'_, LocalDb>, store_id: String, name: String) -> Result<(), String> {
    write(&app, &db, |c| create_section(c, &store_id, &name))
}

#[tauri::command]
pub async fn sections_rename(
    app: AppHandle,
    db: State<'_, LocalDb>,
    store_id: String,
    old_name: String,
    new_name: String,
) -> Result<(), String> {
    write(&app, &db, |c| rename_section(c, &store_id, &old_name, &new_name))
}

#[tauri::command]
pub async fn sections_set_default(app: AppHandle, db: State<'_, LocalDb>, store_id: String, name: String) -> Result<(), String> {
    write(&app, &db, |c| set_default_section(c, &store_id, &name))
}

#[tauri::command]
pub async fn sections_delete(app: AppHandle, db: State<'_, LocalDb>, store_id: String, name: String) -> Result<(), String> {
    write(&app, &db, |c| delete_section(c, &store_id, &name))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> Connection {
        let p = std::env::temp_dir().join(format!("mario_tbl_{}_{}.db", std::process::id(), uuid::Uuid::new_v4()));
        crate::local_db::open_at(&p).unwrap().conn.into_inner().unwrap()
    }

    fn t(number: f64, name: Option<&str>, section: Option<&str>) -> TableInput {
        TableInput {
            number: Some(number),
            name: name.map(String::from),
            seats: Some(4.0),
            position: None,
            section: section.map(String::from),
        }
    }

    fn sections(c: &Connection) -> Vec<(String, bool)> {
        let mut st = c.prepare("SELECT name, is_default FROM table_sections ORDER BY name").unwrap();
        st.query_map([], |r| Ok((r.get(0)?, r.get::<_, i64>(1)? != 0))).unwrap().collect::<Result<_, _>>().unwrap()
    }

    fn ops(c: &Connection) -> Vec<String> {
        let mut st = c.prepare("SELECT entity || ':' || operation FROM outbox ORDER BY created_at, rowid").unwrap();
        st.query_map([], |r| r.get(0)).unwrap().collect::<Result<_, _>>().unwrap()
    }

    #[test]
    fn uniqueness_per_section_and_auto_number() {
        let mut c = db();
        create_table(&mut c, "s1", t(5.0, Some("5A"), Some("Patio"))).unwrap();
        let auto = create_table(&mut c, "s1", t(0.0, Some("P-B"), Some("Patio"))).unwrap();
        assert_eq!(auto["number"], 6, "next free number in the section");
        assert_eq!(create_table(&mut c, "s1", t(5.0, None, Some("Patio"))).unwrap_err(), "A table with this number already exists in this section");
        assert_eq!(create_table(&mut c, "s1", t(9.0, Some("5A"), Some("Patio"))).unwrap_err(), "A table with this name already exists in this section");
        let other = create_table(&mut c, "s1", t(5.0, Some("5A"), None)).unwrap();
        assert_eq!(other["position"], json!({"x": 0, "y": 0}));
        assert!(other.get("section").is_none(), "default bucket");
        // Update keeps an absent name, moves sections, checks clashes.
        let id = other["id"].as_str().unwrap().to_string();
        let moved = update_table(&mut c, &id, TableInput { number: Some(8.0), seats: Some(2.0), ..Default::default() }).unwrap();
        assert_eq!((moved["number"].as_i64(), moved["name"].as_str()), (Some(8), Some("5A")));
        assert!(update_table(&mut c, &id, t(6.0, None, Some("Patio"))).is_err(), "6 taken in Patio");
    }

    #[test]
    fn section_rename_delete_and_default() {
        let mut c = db();
        create_section(&mut c, "s1", "Patio").unwrap();
        create_section(&mut c, "s1", "Patio").unwrap(); // ignored
        create_table(&mut c, "s1", t(1.0, None, Some("Patio"))).unwrap();
        create_table(&mut c, "s1", t(2.0, None, Some("Patio"))).unwrap();
        create_table(&mut c, "s1", t(1.0, None, None)).unwrap();
        create_section(&mut c, "s1", "Hall").unwrap();
        assert_eq!(rename_section(&mut c, "s1", "Patio", "Hall").unwrap_err(), "A section with this name already exists");
        rename_section(&mut c, "s1", "Patio", "Garden").unwrap();
        let in_garden: i64 = c.query_row("SELECT COUNT(*) FROM tables WHERE section = 'Garden'", [], |r| r.get(0)).unwrap();
        assert_eq!(in_garden, 2);
        set_default_section(&mut c, "s1", "Garden").unwrap();
        set_default_section(&mut c, "s1", "Hall").unwrap();
        assert_eq!(sections(&c), [("Garden".to_string(), false), ("Hall".to_string(), true)]);
        // Garden's table 1 would clash with the default bucket's table 1.
        assert!(delete_section(&mut c, "s1", "Garden").unwrap_err().contains("duplicate"));
        c.execute("UPDATE tables SET number = 9 WHERE section = 'Garden' AND number = 1", []).unwrap();
        delete_section(&mut c, "s1", "Garden").unwrap();
        let unsectioned: i64 = c.query_row("SELECT COUNT(*) FROM tables WHERE section IS NULL", [], |r| r.get(0)).unwrap();
        assert_eq!(unsectioned, 3);
        assert_eq!(
            ops(&c),
            ["table_section:create", "table:create", "table:create", "table:create", "table_section:create",
             "table_section:rename", "table_section:set_default", "table_section:set_default", "table_section:delete"]
        );
    }

    #[test]
    fn delete_table_releases_orders() {
        let mut c = db();
        let tb = create_table(&mut c, "s1", t(7.0, Some("7A"), None)).unwrap();
        let id = tb["id"].as_str().unwrap();
        c.execute("INSERT INTO orders (id, store_id, table_id, table_number, table_name, status) VALUES ('o1', 's1', ?1, 7, '7A', 'active')", [id]).unwrap();
        delete_table(&mut c, id).unwrap();
        let (tid, label): (Option<String>, String) =
            c.query_row("SELECT table_id, table_name FROM orders WHERE id = 'o1'", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        assert_eq!((tid, label.as_str()), (None, "7A"));
    }
}
