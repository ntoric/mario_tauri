//! Local SQLite database for offline-first support.
//!
//! On every app start, `init` looks for `mario_local.db` in the app data
//! folder (falling back to other folders on permission problems — see
//! `location.rs`). If it does not exist it is created. Then, on every launch:
//!   1. `schema::ensure` creates any missing tables, columns and indexes
//!      (declared in `schema.rs`, mirroring the cloud Postgres schema).
//!   2. Pending versioned data migrations in `MIGRATIONS` are applied,
//!      tracked via `PRAGMA user_version`.
//!
//! The connection is held in Tauri state so native Rust backend logic
//! (commands, the planned LAN API server, sync) can share it.

pub mod business;
pub mod catalog;
pub mod expenses;
pub mod gst;
pub mod bills;
pub mod inventory;
pub mod orders;
pub mod pos;
pub mod tables;
mod location;
mod schema;

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use rusqlite::Connection;
use serde::Serialize;
use tauri::{AppHandle, Manager};

pub const DB_FILE_NAME: &str = "mario_local.db";

/// Versioned one-off migrations for things `schema::ensure` can't express
/// declaratively (data backfills, column renames, table rebuilds).
/// Each entry is (version, sql); versions must be strictly increasing.
/// Append new entries; never edit or renumber an applied one.
/// Version 1 is reserved (the initial schema, now handled by `schema.rs`).
const MIGRATIONS: &[(i64, &str)] = &[];

/// Shared handle stored in Tauri state.
pub struct LocalDb {
    pub path: PathBuf,
    pub created: bool,
    pub schema_report: schema::SchemaReport,
    pub conn: Mutex<Connection>,
}

#[derive(Debug, Serialize)]
pub struct LocalDbInfo {
    path: String,
    created_this_launch: bool,
    schema_version: i64,
    created_tables: Vec<String>,
    added_columns: Vec<String>,
}

/// Outcome of local DB startup, always available to the UI (even when the
/// DB could not be opened and the app runs cloud-only).
#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct LocalDbStatus {
    pub available: bool,
    pub path: Option<String>,
    /// DB is not in the preferred app data folder.
    pub fallback: bool,
    /// Data was copied here from an unusable location.
    pub migrated_from: Option<String>,
    pub error: Option<String>,
    pub notes: Vec<String>,
}

/// Folders to try, preferred first (duplicates removed — on macOS the data
/// and local-data dirs are the same).
fn candidate_dirs(app: &AppHandle) -> Vec<PathBuf> {
    let p = app.path();
    let mut dirs: Vec<PathBuf> = [
        p.app_data_dir().ok(),
        p.app_local_data_dir().ok(),
        dirs::data_local_dir().map(|d| d.join("MarioJuicy")),
        dirs::home_dir().map(|d| d.join(".mario-juicy")),
    ]
    .into_iter()
    .flatten()
    .collect();
    let mut seen = Vec::new();
    dirs.retain(|d| {
        let dup = seen.contains(d);
        seen.push(d.clone());
        !dup
    });
    dirs
}

/// Locate (or create) the local database and bring its schema up to date.
/// Returns the DB plus a status describing where/how it was opened.
pub fn init(app: &AppHandle) -> (Option<LocalDb>, LocalDbStatus) {
    let dirs = candidate_dirs(app);
    if dirs.is_empty() {
        let error = "Could not resolve any data folder for the local database".to_string();
        return (
            None,
            LocalDbStatus {
                error: Some(error),
                ..Default::default()
            },
        );
    }
    match location::open_best(&dirs) {
        Ok(o) => {
            for n in &o.notes {
                eprintln!("[local_db] {n}");
            }
            if o.fallback {
                eprintln!("[local_db] Using fallback location {}", o.db.path.display());
            }
            let status = LocalDbStatus {
                available: true,
                path: Some(o.db.path.display().to_string()),
                fallback: o.fallback,
                migrated_from: o.migrated_from.map(|p| p.display().to_string()),
                error: None,
                notes: o.notes,
            };
            (Some(o.db), status)
        }
        Err(e) => (
            None,
            LocalDbStatus {
                error: Some(e),
                ..Default::default()
            },
        ),
    }
}

/// Why an open attempt failed.
pub(crate) enum OpenError {
    /// Another process (e.g. a second app window) holds the DB — retrying
    /// elsewhere would split the data, so this is never a reason to fall back.
    Busy(String),
    /// Permission / read-only / I/O problem with this location.
    Unusable(String),
}

fn classify(msg: String) -> OpenError {
    // SQLite's messages for SQLITE_BUSY / SQLITE_LOCKED.
    let m = msg.to_ascii_lowercase();
    if m.contains("database is locked") || m.contains("database table is locked") {
        OpenError::Busy(format!(
            "The local database is in use by another Mario Juicy window or process: {msg}"
        ))
    } else {
        OpenError::Unusable(msg)
    }
}

#[cfg(test)]
pub(crate) fn open_at(path: &Path) -> Result<LocalDb, String> {
    open_checked(path).map_err(|e| match e {
        OpenError::Busy(m) | OpenError::Unusable(m) => m,
    })
}

/// Open, configure, migrate and *prove the DB is writable*. A DB can open
/// fine yet be unwritable (read-only file, or a folder where SQLite can't
/// create its -wal/-shm files), which would otherwise only surface on the
/// first save.
pub(crate) fn open_checked(path: &Path) -> Result<LocalDb, OpenError> {
    let created = !path.exists();
    if created {
        println!(
            "[local_db] No local database found, creating {}",
            path.display()
        );
    } else {
        println!(
            "[local_db] Using existing local database {}",
            path.display()
        );
    }

    let mut conn = Connection::open(path)
        .map_err(|e| classify(format!("Failed to open local database: {e}")))?;

    // busy_timeout first so the other pragmas also wait for a briefly held lock.
    conn.execute_batch(
        "PRAGMA busy_timeout = 5000;
         PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;
         PRAGMA foreign_keys = ON;",
    )
    .map_err(|e| classify(format!("Failed to configure local database: {e}")))?;

    let schema_report = schema::ensure(&mut conn).map_err(classify)?;
    if !schema_report.created_tables.is_empty() {
        println!(
            "[local_db] Created tables: {}",
            schema_report.created_tables.join(", ")
        );
    }
    if !schema_report.added_columns.is_empty() {
        println!(
            "[local_db] Added columns: {}",
            schema_report.added_columns.join(", ")
        );
    }
    migrate(&mut conn).map_err(classify)?;

    // Write probe: must succeed for this location to be usable.
    conn.execute(
        "INSERT OR REPLACE INTO app_meta (key, value) VALUES ('last_opened_at', strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))",
        [],
    )
    .map_err(|e| classify(format!("Local database is not writable: {e}")))?;

    Ok(LocalDb {
        path: path.to_path_buf(),
        created,
        schema_report,
        conn: Mutex::new(conn),
    })
}

fn schema_version(conn: &Connection) -> Result<i64, String> {
    conn.query_row("PRAGMA user_version", [], |r| r.get(0))
        .map_err(|e| format!("Failed to read schema version: {e}"))
}

fn migrate(conn: &mut Connection) -> Result<(), String> {
    let current = schema_version(conn)?;
    for &(version, sql) in MIGRATIONS {
        if version <= current {
            continue;
        }
        let tx = conn
            .transaction()
            .map_err(|e| format!("Failed to start migration {version}: {e}"))?;
        tx.execute_batch(sql)
            .map_err(|e| format!("Migration {version} failed: {e}"))?;
        tx.pragma_update(None, "user_version", version)
            .map_err(|e| format!("Failed to set schema version {version}: {e}"))?;
        tx.commit()
            .map_err(|e| format!("Failed to commit migration {version}: {e}"))?;
        println!("[local_db] Applied migration {version}");
    }
    Ok(())
}

/// Startup outcome of the local DB — works even when no DB could be opened.
#[tauri::command]
pub fn local_db_status(state: tauri::State<'_, LocalDbStatus>) -> LocalDbStatus {
    state.inner().clone()
}

/// Lets the frontend check where the DB lives and whether it was just created.
#[tauri::command]
pub fn local_db_info(state: tauri::State<'_, LocalDb>) -> Result<LocalDbInfo, String> {
    let conn = state
        .conn
        .lock()
        .map_err(|_| "Local DB lock poisoned".to_string())?;
    Ok(LocalDbInfo {
        path: state.path.display().to_string(),
        created_this_launch: state.created,
        schema_version: schema_version(&conn)?,
        created_tables: state.schema_report.created_tables.clone(),
        added_columns: state.schema_report.added_columns.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_db(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("mario_local_db_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join(DB_FILE_NAME)
    }

    #[test]
    fn creates_all_tables_then_reopen_is_noop() {
        let path = temp_db("fresh");
        let db = open_at(&path).unwrap();
        assert!(db.created);
        assert_eq!(db.schema_report.created_tables.len(), schema::TABLES.len());
        drop(db);

        let db = open_at(&path).unwrap();
        assert!(!db.created);
        assert!(db.schema_report.created_tables.is_empty());
        assert!(db.schema_report.added_columns.is_empty());
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn adds_missing_tables_and_columns_to_old_db() {
        let path = temp_db("old");
        {
            // Simulate an older local DB with a partial schema and data.
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE items (id TEXT PRIMARY KEY, name TEXT, price REAL);
                 INSERT INTO items VALUES ('i1', 'Juice', 50);
                 PRAGMA user_version = 1;",
            )
            .unwrap();
        }
        let db = open_at(&path).unwrap();
        let r = &db.schema_report;
        assert!(!r.created_tables.contains(&"items".to_string()));
        assert!(r.created_tables.contains(&"orders".to_string()));
        assert!(r.added_columns.contains(&"items.tax_category".to_string()));
        assert!(r.added_columns.contains(&"items.created_at".to_string()));
        assert!(r.added_columns.contains(&"items.modified_at".to_string()));

        let conn = db.conn.lock().unwrap();
        let (name, enabled, cat): (String, i64, String) = conn
            .query_row(
                "SELECT name, enabled, tax_category FROM items WHERE id = 'i1'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(
            (name.as_str(), enabled, cat.as_str()),
            ("Juice", 1, "taxable")
        );
        drop(conn);
        drop(db);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }
}
