//! Choosing a writable location for the local database, with recovery from
//! permission problems.
//!
//! Why this exists: the app data folder or DB file can end up unwritable —
//! e.g. the app was once run as admin/sudo (files owned by root/Administrator),
//! the file was restored with a read-only flag, Windows Controlled Folder
//! Access / antivirus blocks AppData, or a locked-down profile. SQLite also
//! needs to create `-wal`/`-shm` files next to the DB, so a writable file in
//! a read-only folder still fails — but only on the first write.
//!
//! Strategy, in order:
//!   1. Prefer the candidate that already holds the newest DB (so data is
//!      never silently left behind), opening it with a real write probe.
//!   2. If it fails, try to repair permissions we're allowed to change
//!      (clear read-only flags on files/folder we own) and retry once.
//!   3. Otherwise fall back to the next candidate folder, copying the
//!      existing DB (+ WAL) there first so pending offline changes survive.
//!   4. If every location fails, report all reasons; the app then runs in
//!      cloud-only mode and the UI shows why.
//!
//! "Database is locked" (another app instance) is *not* a permission problem:
//! we never fall back for it, since a second copy would split the data.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use super::{open_checked, LocalDb, OpenError, DB_FILE_NAME};

pub struct Opened {
    pub db: LocalDb,
    /// True when the DB isn't in the preferred (first) location.
    pub fallback: bool,
    /// Set when data was copied from an unusable location.
    pub migrated_from: Option<PathBuf>,
    /// Human-readable record of what failed along the way.
    pub notes: Vec<String>,
}

fn sidecar(db: &Path, suffix: &str) -> PathBuf {
    let mut s = db.as_os_str().to_owned();
    s.push(suffix);
    PathBuf::from(s)
}

/// Newest modification time of the DB or its WAL (recent writes live in the WAL).
fn newest_mtime(db: &Path) -> SystemTime {
    [db.to_path_buf(), sidecar(db, "-wal")]
        .iter()
        .filter_map(|p| std::fs::metadata(p).and_then(|m| m.modified()).ok())
        .max()
        .unwrap_or(SystemTime::UNIX_EPOCH)
}

/// Clear read-only bits on the DB, its sidecars and its folder. Only succeeds
/// for paths the current user owns. Returns true if anything was changed.
fn repair_permissions(db: &Path) -> bool {
    let mut changed = false;
    let dir = db.parent().map(Path::to_path_buf);
    let targets = [
        Some(db.to_path_buf()),
        Some(sidecar(db, "-wal")),
        Some(sidecar(db, "-shm")),
        dir,
    ];
    for (i, p) in targets.iter().flatten().enumerate() {
        let Ok(meta) = std::fs::metadata(p) else {
            continue;
        };
        let mut perms = meta.permissions();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let is_dir = i == 3;
            // Owner needs write (+ search for the folder).
            let need = if is_dir { 0o300 } else { 0o200 };
            if perms.mode() & need != need {
                perms.set_mode(perms.mode() | need);
                if std::fs::set_permissions(p, perms).is_ok() {
                    eprintln!(
                        "[local_db] Restored owner write permission on {}",
                        p.display()
                    );
                    changed = true;
                }
            }
        }
        #[cfg(not(unix))]
        {
            let _ = i;
            // On Windows the read-only attribute only matters for files.
            if meta.is_file() && perms.readonly() {
                perms.set_readonly(false);
                if std::fs::set_permissions(p, perms).is_ok() {
                    eprintln!("[local_db] Cleared read-only attribute on {}", p.display());
                    changed = true;
                }
            }
        }
    }
    changed
}

/// Open with a write probe; on a permission-type failure, repair and retry once.
fn try_open(db: &Path, repair: bool, notes: &mut Vec<String>) -> Result<LocalDb, OpenError> {
    match open_checked(db) {
        Ok(d) => Ok(d),
        Err(OpenError::Busy(m)) => Err(OpenError::Busy(m)),
        Err(OpenError::Unusable(first)) => {
            if repair && db.exists() && repair_permissions(db) {
                match open_checked(db) {
                    Ok(d) => {
                        notes.push(format!("{}: repaired permissions ({first})", db.display()));
                        return Ok(d);
                    }
                    Err(OpenError::Busy(m)) => return Err(OpenError::Busy(m)),
                    Err(OpenError::Unusable(second)) => {
                        notes.push(format!(
                            "{}: {second} (after permission repair)",
                            db.display()
                        ));
                        return Err(OpenError::Unusable(second));
                    }
                }
            }
            notes.push(format!("{}: {first}", db.display()));
            Err(OpenError::Unusable(first))
        }
    }
}

/// Copy a DB and its WAL (read access is enough). `-shm` is rebuilt by SQLite.
/// `fs::copy` carries over the source's permission bits, so a read-only
/// source would yield a read-only copy — make each copy owner-writable.
fn copy_db(src: &Path, dst: &Path) -> std::io::Result<()> {
    copy_writable(src, dst)?;
    let wal = sidecar(src, "-wal");
    if wal.exists() {
        copy_writable(&wal, &sidecar(dst, "-wal"))?;
    }
    Ok(())
}

fn copy_writable(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::fs::copy(src, dst)?;
    let mut perms = std::fs::metadata(dst)?.permissions();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        perms.set_mode(perms.mode() | 0o600);
    }
    #[cfg(not(unix))]
    perms.set_readonly(false);
    std::fs::set_permissions(dst, perms)
}

fn remove_db(db: &Path) {
    for p in [db.to_path_buf(), sidecar(db, "-wal"), sidecar(db, "-shm")] {
        let _ = std::fs::remove_file(p);
    }
}

/// Open the local DB in the best usable folder of `dirs` (preferred first).
pub fn open_best(dirs: &[PathBuf]) -> Result<Opened, String> {
    open_best_with(dirs, true)
}

/// `repair = false` simulates files we may not chmod (owned by another user).
fn open_best_with(dirs: &[PathBuf], repair: bool) -> Result<Opened, String> {
    let files: Vec<PathBuf> = dirs.iter().map(|d| d.join(DB_FILE_NAME)).collect();
    let mut notes = Vec::new();

    // 1–2. Existing databases, newest first.
    let mut existing: Vec<(usize, SystemTime)> = files
        .iter()
        .enumerate()
        .filter(|(_, f)| f.exists())
        .map(|(i, f)| (i, newest_mtime(f)))
        .collect();
    existing.sort_by_key(|&(_, t)| std::cmp::Reverse(t));
    for &(i, _) in &existing {
        match try_open(&files[i], repair, &mut notes) {
            Ok(db) => {
                return Ok(Opened {
                    db,
                    fallback: i > 0,
                    migrated_from: None,
                    notes,
                })
            }
            Err(OpenError::Busy(m)) => return Err(m),
            Err(OpenError::Unusable(_)) => {}
        }
    }

    // 3. Create in the first workable folder, carrying the newest data along.
    let source = existing.first().map(|&(i, _)| files[i].clone());
    for (i, f) in files.iter().enumerate() {
        if f.exists() {
            continue; // already tried above
        }
        if let Err(e) = std::fs::create_dir_all(&dirs[i]) {
            notes.push(format!("{}: cannot create folder: {e}", dirs[i].display()));
            continue;
        }
        let mut migrated_from = None;
        if let Some(src) = &source {
            match copy_db(src, f) {
                Ok(()) => migrated_from = Some(src.clone()),
                Err(e) => {
                    remove_db(f);
                    notes.push(format!(
                        "{}: could not copy existing data ({e}); starting a fresh database — the old file is left untouched",
                        src.display()
                    ));
                }
            }
        }
        match try_open(f, repair, &mut notes) {
            Ok(db) => {
                if let Some(src) = &migrated_from {
                    eprintln!(
                        "[local_db] Moved database from unusable {} to {}",
                        src.display(),
                        f.display()
                    );
                }
                return Ok(Opened {
                    db,
                    fallback: i > 0,
                    migrated_from,
                    notes,
                });
            }
            Err(OpenError::Busy(m)) => return Err(m),
            Err(OpenError::Unusable(_)) => remove_db(f), // don't leave a half-made copy behind
        }
    }

    Err(format!(
        "No writable location for the local database. Tried:\n- {}",
        notes.join("\n- ")
    ))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn root(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("mario_loc_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn chmod(p: &Path, mode: u32) {
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    /// Root ignores permission bits; these tests are meaningless then.
    fn perms_enforced(dir: &Path) -> bool {
        chmod(dir, 0o500);
        let enforced = std::fs::write(dir.join("probe"), b"x").is_err();
        chmod(dir, 0o700);
        let _ = std::fs::remove_file(dir.join("probe"));
        enforced
    }

    fn seed(db: &LocalDb, name: &str) {
        let c = db.conn.lock().unwrap();
        c.execute(
            "INSERT INTO categories (id, store_id, name) VALUES (?1, 's1', ?1)",
            [name],
        )
        .unwrap();
        c.execute(
            "INSERT INTO outbox (id, store_id, entity, entity_id, operation, payload, created_at) VALUES ('o1','s1','category',?1,'upsert','{}','now')",
            [name],
        )
        .unwrap();
    }

    fn count(db: &LocalDb, sql: &str) -> i64 {
        db.conn
            .lock()
            .unwrap()
            .query_row(sql, [], |r| r.get(0))
            .unwrap()
    }

    #[test]
    fn creates_in_preferred_folder_normally() {
        let r = root("normal");
        let dirs = [r.join("primary"), r.join("fallback")];
        let o = open_best(&dirs).unwrap();
        assert!(!o.fallback);
        assert_eq!(o.db.path, dirs[0].join(DB_FILE_NAME));
        let _ = std::fs::remove_dir_all(&r);
    }

    #[test]
    fn falls_back_when_preferred_folder_is_not_writable() {
        let r = root("rodir");
        if !perms_enforced(&r) {
            return;
        }
        let dirs = [r.join("primary"), r.join("fallback")];
        std::fs::create_dir_all(&dirs[0]).unwrap();
        chmod(&dirs[0], 0o500); // e.g. folder owned by Administrator/root
        let o = open_best_with(&dirs, false).unwrap();
        assert!(o.fallback);
        assert_eq!(o.db.path, dirs[1].join(DB_FILE_NAME));
        assert!(o.migrated_from.is_none());
        assert!(!o.notes.is_empty());
        chmod(&dirs[0], 0o700);
        let _ = std::fs::remove_dir_all(&r);
    }

    #[test]
    fn writable_file_in_read_only_folder_is_detected() {
        // The DB file itself is writable, but SQLite can't create -wal/-shm
        // next to it: must be caught at startup by the write probe.
        let r = root("wal");
        if !perms_enforced(&r) {
            return;
        }
        let dirs = [r.join("primary"), r.join("fallback")];
        drop(open_best(&dirs).unwrap());
        for sfx in ["-wal", "-shm"] {
            let _ = std::fs::remove_file(sidecar(&dirs[0].join(DB_FILE_NAME), sfx));
        }
        chmod(&dirs[0], 0o500);
        let o = open_best_with(&dirs, false).unwrap();
        assert!(o.fallback, "read-only folder must not be accepted");
        chmod(&dirs[0], 0o700);
        let _ = std::fs::remove_dir_all(&r);
    }

    #[test]
    fn repairs_read_only_db_file_in_place_and_keeps_data() {
        let r = root("rofile");
        if !perms_enforced(&r) {
            return;
        }
        let dirs = [r.join("primary"), r.join("fallback")];
        {
            let o = open_best(&dirs).unwrap();
            seed(&o.db, "keep-me");
        }
        let f = dirs[0].join(DB_FILE_NAME);
        chmod(&f, 0o444);
        chmod(&dirs[0], 0o500);
        let o = open_best(&dirs).unwrap();
        assert!(!o.fallback, "should repair in place: {:?}", o.notes);
        assert_eq!(
            count(
                &o.db,
                "SELECT COUNT(*) FROM categories WHERE name='keep-me'"
            ),
            1
        );
        assert!(o.notes.iter().any(|n| n.contains("repaired permissions")));
        let _ = std::fs::remove_dir_all(&r);
    }

    #[test]
    fn migrates_pending_data_when_existing_db_cannot_be_fixed() {
        let r = root("migrate");
        if !perms_enforced(&r) {
            return;
        }
        let dirs = [r.join("primary"), r.join("fallback")];
        {
            let o = open_best(&dirs).unwrap();
            seed(&o.db, "pending-change");
        }
        let f = dirs[0].join(DB_FILE_NAME);
        chmod(&f, 0o444);
        chmod(&dirs[0], 0o500);
        let o = open_best_with(&dirs, false).unwrap();
        assert!(o.fallback);
        assert_eq!(o.migrated_from.as_deref(), Some(f.as_path()));
        assert_eq!(
            count(
                &o.db,
                "SELECT COUNT(*) FROM categories WHERE name='pending-change'"
            ),
            1
        );
        assert_eq!(
            count(&o.db, "SELECT COUNT(*) FROM outbox WHERE status='pending'"),
            1
        );
        drop(o);
        // Next launch keeps using the migrated copy (it's the newest).
        let again = open_best_with(&dirs, false).unwrap();
        assert_eq!(again.db.path, dirs[1].join(DB_FILE_NAME));
        assert!(again.migrated_from.is_none());
        chmod(&dirs[0], 0o700);
        let _ = std::fs::remove_dir_all(&r);
    }

    #[test]
    fn prefers_newest_existing_database() {
        let r = root("newest");
        let dirs = [r.join("primary"), r.join("fallback")];
        std::fs::create_dir_all(&dirs[0]).unwrap();
        std::fs::create_dir_all(&dirs[1]).unwrap();
        {
            let old = super::super::open_at(&dirs[0].join(DB_FILE_NAME)).unwrap();
            seed(&old, "old");
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
        {
            let new = super::super::open_at(&dirs[1].join(DB_FILE_NAME)).unwrap();
            seed(&new, "new");
        }
        let o = open_best(&dirs).unwrap();
        assert!(o.fallback);
        assert_eq!(
            count(&o.db, "SELECT COUNT(*) FROM categories WHERE name='new'"),
            1
        );
        let _ = std::fs::remove_dir_all(&r);
    }

    #[test]
    fn reports_every_reason_when_nothing_is_writable() {
        let r = root("none");
        if !perms_enforced(&r) {
            return;
        }
        // Folders that can never be created: their parent is a regular file.
        std::fs::write(r.join("blocker"), b"x").unwrap();
        let dirs = [r.join("blocker").join("a"), r.join("blocker").join("b")];
        let err = open_best(&dirs).err().expect("should fail");
        assert!(err.contains("No writable location"));
        assert!(err.matches("cannot create folder").count() == 2, "{err}");
        let _ = std::fs::remove_dir_all(&r);
    }
}
