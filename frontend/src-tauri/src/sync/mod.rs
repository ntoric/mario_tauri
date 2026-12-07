//! Background two-way sync of categories & items between the local SQLite DB
//! and the cloud backend.
//!
//! Each cycle (on start, every 30s, and right after any local change):
//!   1. Check connectivity (`GET /health`). Offline → stop, retry later.
//!   2. First sync of a store on this device → `POST /sync/snapshot`.
//!   3. Pull cloud change events (`GET /sync/pull`), apply each locally in one
//!      transaction, then acknowledge them (`POST /sync/ack`). An event stays
//!      pending on the server until acked, so it is applied exactly once per
//!      device; a lost ack only re-delivers events whose apply is idempotent.
//!   4. Push pending outbox entries (`POST /sync/push`). The server records
//!      each event id, so a re-sent event is acknowledged without being
//!      applied twice. Entries are marked synced only after that ack.
//!
//! Conflicts: a cloud event for a record that still has a pending local change
//! is acknowledged but not applied — the local change is pushed afterwards
//! and wins (last write wins, per record).
//!
//! Progress is published to the UI as `sync-status` events; applied cloud
//! changes emit `catalog-changed { storeId, entities }` so the UI refreshes.
//! Which entities sync is declared in `entities.rs`.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use rusqlite::{params, Connection, OptionalExtension, Transaction};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, Manager};

use crate::local_db::catalog::now_iso;

pub mod entities;
use crate::local_db::LocalDb;

const INTERVAL: Duration = Duration::from_secs(30);
const PULL_BATCH: usize = 200;
const PUSH_BATCH: i64 = 100;

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncContext {
    pub api_url: String,
    pub token: Option<String>,
    pub store_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct SyncStatus {
    /// idle | offline | syncing | synced | error
    pub state: String,
    pub phase: Option<String>,
    pub done: u64,
    pub total: u64,
    pub pending: i64,
    pub failed: i64,
    pub last_synced_at: Option<String>,
    pub message: Option<String>,
}

pub struct SyncEngine {
    ctx: Mutex<Option<SyncContext>>,
    status: Mutex<SyncStatus>,
    notify: tokio::sync::Notify,
    run_lock: tokio::sync::Mutex<()>,
    http: reqwest::Client,
    device_id: String,
}

enum HttpErr {
    Offline(String),
    Unauthorized,
    Server(String),
}

impl HttpErr {
    fn message(&self) -> String {
        match self {
            HttpErr::Offline(m) => format!("Offline: {m}"),
            HttpErr::Unauthorized => "Session expired — sign in again to sync".into(),
            HttpErr::Server(m) => m.clone(),
        }
    }
}

/// Wake the engine for an immediate cycle (no-op if sync isn't running).
pub fn request_sync(app: &AppHandle) {
    if let Some(engine) = app.try_state::<Arc<SyncEngine>>() {
        engine.notify.notify_one();
    }
}

/// Create the engine and start the background loop. Requires `LocalDb` state.
pub fn start(app: &AppHandle) -> Result<(), String> {
    let device_id = {
        let db = app.state::<LocalDb>();
        let conn = db.conn.lock().map_err(|_| "Local DB lock poisoned")?;
        device_id(&conn).map_err(|e| format!("device id: {e}"))?
    };
    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .connect_timeout(Duration::from_secs(5))
        .build()
        .map_err(|e| e.to_string())?;
    let engine = Arc::new(SyncEngine {
        ctx: Mutex::new(None),
        status: Mutex::new(SyncStatus {
            state: "idle".into(),
            ..Default::default()
        }),
        notify: tokio::sync::Notify::new(),
        run_lock: tokio::sync::Mutex::new(()),
        http,
        device_id,
    });
    app.manage(engine.clone());

    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        loop {
            run_cycle(&app, &engine).await;
            // Next cycle after the interval, or sooner when woken.
            let _ = tokio::time::timeout(INTERVAL, engine.notify.notified()).await;
        }
    });
    Ok(())
}

pub(crate) fn device_id(conn: &Connection) -> rusqlite::Result<String> {
    if let Some(id) = conn
        .query_row(
            "SELECT value FROM app_meta WHERE key = 'device_id'",
            [],
            |r| r.get::<_, String>(0),
        )
        .optional()?
    {
        return Ok(id);
    }
    let id = uuid::Uuid::new_v4().to_string();
    conn.execute(
        "INSERT INTO app_meta (key, value) VALUES ('device_id', ?1)",
        [&id],
    )?;
    Ok(id)
}

// ------------------------------------------------------------- status

impl SyncEngine {
    fn set_status(&self, app: &AppHandle, f: impl FnOnce(&mut SyncStatus)) {
        let snapshot = {
            let mut s = self.status.lock().unwrap_or_else(|e| e.into_inner());
            f(&mut s);
            s.clone()
        };
        let _ = app.emit("sync-status", snapshot);
    }

    fn current_status(&self) -> SyncStatus {
        self.status
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
}

fn with_db<T>(
    app: &AppHandle,
    f: impl FnOnce(&mut Connection) -> rusqlite::Result<T>,
) -> Result<T, String> {
    let db = app.state::<LocalDb>();
    let mut conn = db
        .conn
        .lock()
        .map_err(|_| "Local DB lock poisoned".to_string())?;
    f(&mut conn).map_err(|e| e.to_string())
}

fn outbox_counts(conn: &Connection, store_id: &str) -> rusqlite::Result<(i64, i64)> {
    conn.query_row(
        "SELECT COALESCE(SUM(status = 'pending'), 0), COALESCE(SUM(status = 'failed'), 0)
         FROM outbox WHERE store_id = ?1",
        [store_id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
}

fn refresh_counts(app: &AppHandle, engine: &SyncEngine, store_id: &str) {
    if let Ok((pending, failed)) = with_db(app, |c| outbox_counts(c, store_id)) {
        engine.set_status(app, |s| {
            s.pending = pending;
            s.failed = failed;
        });
    }
}

// --------------------------------------------------------------- HTTP

fn url(ctx: &SyncContext, path: &str) -> String {
    format!("{}{}", ctx.api_url.trim_end_matches('/'), path)
}

async fn send_json(req: reqwest::RequestBuilder) -> Result<Value, HttpErr> {
    // No response at all (DNS, refused, TLS, timeout) means we can't reach
    // the server: treat as offline so changes just wait in the outbox.
    let resp = req
        .send()
        .await
        .map_err(|e| HttpErr::Offline(e.to_string()))?;
    let status = resp.status();
    if status == reqwest::StatusCode::UNAUTHORIZED {
        return Err(HttpErr::Unauthorized);
    }
    let body: Value = resp.json().await.unwrap_or(Value::Null);
    if !status.is_success() {
        let msg = body
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("request failed");
        return Err(HttpErr::Server(format!("{status}: {msg}")));
    }
    Ok(body)
}

fn authed(ctx: &SyncContext, req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
    req.bearer_auth(ctx.token.as_deref().unwrap_or_default())
}

// -------------------------------------------------------------- cycle

async fn run_cycle(app: &AppHandle, engine: &SyncEngine) -> SyncStatus {
    let _guard = engine.run_lock.lock().await;

    let ctx = engine.ctx.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let Some(ctx) = ctx.filter(|c| c.token.is_some() && c.store_id.is_some()) else {
        engine.set_status(app, |s| {
            *s = SyncStatus {
                state: "idle".into(),
                message: Some("Sign in to sync".into()),
                last_synced_at: s.last_synced_at.clone(),
                ..Default::default()
            }
        });
        return engine.current_status();
    };
    let store_id = ctx.store_id.clone().unwrap_or_default();
    refresh_counts(app, engine, &store_id);

    // 1. Connectivity: can we reach our server?
    if let Err(e) = send_json(
        engine
            .http
            .get(url(&ctx, "/health"))
            .timeout(Duration::from_secs(5)),
    )
    .await
    {
        engine.set_status(app, |s| {
            s.state = "offline".into();
            s.phase = None;
            s.message = Some(match e {
                HttpErr::Offline(_) => "No connection to server — changes are saved locally".into(),
                other => other.message(),
            });
        });
        return engine.current_status();
    }

    engine.set_status(app, |s| {
        s.state = "syncing".into();
        s.message = None;
        s.done = 0;
        s.total = 0;
    });

    let result = sync_store(app, engine, &ctx, &store_id).await;
    refresh_counts(app, engine, &store_id);
    match result {
        Ok(()) => {
            let now = with_db(app, |c| now_iso(c)).ok();
            engine.set_status(app, |s| {
                s.state = if s.failed > 0 {
                    "error".into()
                } else {
                    "synced".into()
                };
                s.message =
                    (s.failed > 0).then(|| format!("{} change(s) rejected by server", s.failed));
                s.phase = None;
                s.last_synced_at = now;
            });
        }
        Err(e) => {
            // Session expired: get a new one from the device key; the UI
            // receives it and hands it back to us via sync_set_context.
            if matches!(e, HttpErr::Unauthorized) {
                crate::auth::request_session_refresh(app);
            }
            let offline = matches!(e, HttpErr::Offline(_));
            engine.set_status(app, |s| {
                s.state = if offline {
                    "offline".into()
                } else {
                    "error".into()
                };
                s.phase = None;
                s.message = Some(e.message());
            });
        }
    }
    // Housekeeping: drop acknowledged outbox rows after a week.
    let _ = with_db(app, |c| {
        c.execute(
            "DELETE FROM outbox WHERE status = 'synced' AND synced_at < strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-7 days')",
            [],
        )
    });
    engine.current_status()
}

async fn sync_store(
    app: &AppHandle,
    engine: &SyncEngine,
    ctx: &SyncContext,
    store_id: &str,
) -> Result<(), HttpErr> {
    let db_err = |e: String| HttpErr::Server(format!("Local DB: {e}"));
    // Bump the version whenever entities are added (v2: expenses, v3:
    // inventory, v4: store/tables/orders/bills) so existing installs fetch
    // one fresh snapshot (pending local changes are preserved).
    let boot_key = format!("catalog_bootstrapped:v4:{store_id}");

    // 2. First sync for this store on this device: full snapshot.
    let bootstrapped = with_db(app, |c| {
        c.query_row("SELECT 1 FROM app_meta WHERE key = ?1", [&boot_key], |_| {
            Ok(())
        })
        .optional()
        .map(|r| r.is_some())
    })
    .map_err(db_err)?;
    if !bootstrapped {
        engine.set_status(app, |s| s.phase = Some("Downloading store data".into()));
        let body = send_json(
            authed(ctx, engine.http.post(url(ctx, "/sync/snapshot")))
                .json(&json!({ "storeId": store_id, "deviceId": engine.device_id })),
        )
        .await?;
        with_db(app, |c| apply_snapshot(c, store_id, &body, &boot_key)).map_err(db_err)?;
        let all: Vec<&str> = entities::ENTITIES.iter().map(|e| e.name).collect();
        let _ = app.emit(
            "catalog-changed",
            json!({ "storeId": store_id, "entities": all }),
        );
        crate::lan::on_cloud_changes(app, &all);
    }

    // 3. Pull cloud changes, apply, acknowledge.
    engine.set_status(app, |s| s.phase = Some("Receiving changes".into()));
    let mut received = 0u64;
    loop {
        let body = send_json(
            authed(ctx, engine.http.get(url(ctx, "/sync/pull"))).query(&[
                ("storeId", store_id),
                ("deviceId", engine.device_id.as_str()),
                ("limit", &PULL_BATCH.to_string()),
            ]),
        )
        .await?;
        let events = body
            .get("events")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if events.is_empty() {
            break;
        }
        let (ids, changed) = with_db(app, |c| apply_events(c, &events)).map_err(db_err)?;
        send_json(
            authed(ctx, engine.http.post(url(ctx, "/sync/ack"))).json(
                &json!({ "storeId": store_id, "deviceId": engine.device_id, "eventIds": ids }),
            ),
        )
        .await?;
        received += events.len() as u64;
        engine.set_status(app, |s| s.done = received);
        if !changed.is_empty() {
            let _ = app.emit(
                "catalog-changed",
                json!({ "storeId": store_id, "entities": changed }),
            );
            let names: Vec<&str> = changed.iter().map(|s| s.as_ref()).collect();
            crate::lan::on_cloud_changes(app, &names);
        }
        if !body
            .get("hasMore")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            break;
        }
    }

    // 3b. Keep invoice numbers reserved for offline billing.
    if let Err(e) = top_up_invoice_blocks(app, engine, ctx, store_id).await {
        eprintln!("[sync] invoice block top-up failed: {}", e.message());
    }

    // 4. Push local changes.
    let total = with_db(app, |c| outbox_counts(c, store_id))
        .map_err(db_err)?
        .0
        .max(0) as u64;
    engine.set_status(app, |s| {
        s.phase = Some("Sending changes".into());
        s.done = 0;
        s.total = total;
    });
    let mut sent = 0u64;
    let mut rejected_any = false;
    loop {
        let batch = with_db(app, |c| pending_batch(c, store_id)).map_err(db_err)?;
        if batch.is_empty() {
            break;
        }
        let events: Vec<Value> = batch
            .iter()
            .map(|(id, entity, entity_id, op, payload)| {
                json!({
                    "id": id, "entity": entity, "entityId": entity_id, "op": op,
                    "payload": serde_json::from_str::<Value>(payload).unwrap_or(Value::Null),
                })
            })
            .collect();
        let body =
            send_json(authed(ctx, engine.http.post(url(ctx, "/sync/push"))).json(
                &json!({ "storeId": store_id, "deviceId": engine.device_id, "events": events }),
            ))
            .await?;
        let results = body
            .get("results")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let outcome = with_db(app, |c| record_push_results(c, &results)).map_err(db_err)?;
        sent += outcome.acked;
        rejected_any |= outcome.rejected > 0;
        if outcome.inventory_applied {
            // Pull the authoritative inventory rows on the next cycle, now.
            engine.notify.notify_one();
        }
        engine.set_status(app, |s| s.done = sent);
        if let Some(err) = outcome.transient_error {
            return Err(HttpErr::Server(format!(
                "Server could not apply a change: {err}"
            )));
        }
        if outcome.acked + outcome.rejected == 0 {
            break; // no progress — avoid a hot loop
        }
    }

    // A rejected change means local data differs from the cloud: re-download
    // the snapshot next cycle (records with pending changes are preserved).
    if rejected_any {
        let _ = with_db(app, |c| {
            c.execute("DELETE FROM app_meta WHERE key = ?1", [&boot_key])
        });
        engine.notify.notify_one();
    }
    Ok(())
}

// ---------------------------------------------------- invoice numbers

/// Reserve when fewer than this many numbers are left for the current FY.
const INVOICE_LOW_WATER: i64 = 20;
const INVOICE_BLOCK_SIZE: i64 = 100;

async fn reserve_block(engine: &SyncEngine, ctx: &SyncContext, app: &AppHandle, store_id: &str, fy: &str) -> Result<(), HttpErr> {
    let body = send_json(
        authed(ctx, engine.http.post(url(ctx, "/sync/invoice-block"))).json(&json!({
            "storeId": store_id, "deviceId": engine.device_id, "fy": fy, "size": INVOICE_BLOCK_SIZE
        })),
    )
    .await?;
    let block = body.get("block").cloned().unwrap_or(Value::Null);
    with_db(app, |c| crate::local_db::bills::add_block(c, store_id, &block))
        .map_err(|e| HttpErr::Server(format!("Local DB: {e}")))
}

async fn top_up_invoice_blocks(app: &AppHandle, engine: &SyncEngine, ctx: &SyncContext, store_id: &str) -> Result<(), HttpErr> {
    let now = crate::local_db::gst::now_unix();
    let mut fys = vec![crate::local_db::gst::fy_code(now)];
    // In March, also hold numbers for the coming FY so billing keeps working
    // offline across 1 April.
    if crate::local_db::gst::ist_year_month(now).1 == 3 {
        fys.push(crate::local_db::gst::fy_code(now + 40 * 86_400));
    }
    for fy in fys {
        let left = with_db(app, |c| crate::local_db::bills::remaining_numbers(c, store_id, &fy))
            .map_err(|e| HttpErr::Server(format!("Local DB: {e}")))?;
        if left < INVOICE_LOW_WATER {
            reserve_block(engine, ctx, app, store_id, &fy).await?;
        }
    }
    Ok(())
}

/// Reserve a block for the current FY right now (a bill found none left).
pub async fn reserve_invoice_block(app: &AppHandle, store_id: &str) -> Result<(), String> {
    let engine = app.try_state::<Arc<SyncEngine>>().ok_or("Sync engine not running")?.inner().clone();
    let ctx = engine.ctx.lock().map_err(|_| "lock poisoned")?.clone().ok_or("Not signed in")?;
    if ctx.store_id.as_deref() != Some(store_id) {
        return Err("Store mismatch".into());
    }
    let fy = crate::local_db::gst::fy_code(crate::local_db::gst::now_unix());
    reserve_block(&engine, &ctx, app, store_id, &fy).await.map_err(|e| e.message())
}

// ------------------------------------------------- local apply (pure)

fn has_pending(tx: &Transaction, entity: &str, id: &str) -> rusqlite::Result<bool> {
    tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM outbox WHERE entity = ?1 AND entity_id = ?2 AND status = 'pending')",
        params![entity, id],
        |r| r.get(0),
    )
}

/// Apply a full snapshot (`{ categories: [...], items: [...], expenses: [...], ... }`).
/// Records with a pending local change are kept as they are; local rows the
/// cloud doesn't have (and that aren't waiting to be pushed, e.g. a rejected
/// create) are removed so the local copy matches.
pub(crate) fn apply_snapshot(
    conn: &mut Connection,
    store_id: &str,
    body: &Value,
    boot_key: &str,
) -> rusqlite::Result<()> {
    let tx = conn.transaction()?;
    for ent in entities::ENTITIES {
        let Some(rows) = body.get(ent.snapshot_key).and_then(Value::as_array) else {
            continue; // older server without this entity: leave local rows alone
        };
        let mut seen = std::collections::HashSet::new();
        for row in rows {
            let Some(id) = row.get("id").and_then(Value::as_str) else {
                continue;
            };
            if !has_pending(&tx, ent.name, id)? {
                ent.upsert(&tx, row)?;
            }
            seen.insert(id.to_string());
        }
        let mut stmt = tx.prepare(&format!("SELECT id FROM {} WHERE {} = ?1", ent.table, ent.scope_col))?;
        let local: Vec<String> = stmt
            .query_map([store_id], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        drop(stmt);
        for id in local.iter().filter(|id| !seen.contains(*id)) {
            // Optimistic consumption rows survive while their order's
            // completion hasn't reached the cloud yet.
            if ent.table == "raw_material_transactions" && id.starts_with("opt-") {
                let order: Option<String> = tx
                    .query_row("SELECT reference_id FROM raw_material_transactions WHERE id = ?1", [id], |r| r.get(0))
                    .optional()?;
                if let Some(o) = order {
                    if has_pending(&tx, "order", &o)? {
                        continue;
                    }
                }
            }
            if !has_pending(&tx, ent.name, id)? {
                tx.execute(&format!("DELETE FROM {} WHERE id = ?1", ent.table), [id])?;
            }
        }
    }
    // Local optimistic inventory changes still pending are folded in.
    crate::local_db::inventory::recompute_store(&tx, store_id)?;
    tx.execute(
        "INSERT OR REPLACE INTO app_meta (key, value) VALUES (?1, strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))",
        [boot_key],
    )?;
    tx.commit()
}

/// Apply pulled events in one transaction. Returns the ids to acknowledge
/// and the entity names that changed (for UI refresh).
pub(crate) fn apply_events(
    conn: &mut Connection,
    events: &[Value],
) -> rusqlite::Result<(Vec<i64>, Vec<String>)> {
    let tx = conn.transaction()?;
    let mut ids = Vec::with_capacity(events.len());
    let mut changed: Vec<String> = Vec::new();
    let mut materials: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for ev in events {
        let Some(event_id) = ev.get("id").and_then(Value::as_i64) else {
            continue;
        };
        let entity = ev.get("entity").and_then(Value::as_str).unwrap_or_default();
        let op = ev.get("op").and_then(Value::as_str).unwrap_or_default();
        let entity_id = ev
            .get("entityId")
            .and_then(Value::as_str)
            .unwrap_or_default();
        // Unknown to this app version: acknowledge and ignore.
        if let Some(ent) = entities::by_name(entity) {
            // A pending local change to this record wins; skip the cloud copy.
            if !has_pending(&tx, entity, entity_id)? {
                let payload = ev.get("payload").unwrap_or(&Value::Null);
                if op == "delete" {
                    tx.execute(
                        &format!("DELETE FROM {} WHERE id = ?1", ent.table),
                        [entity_id],
                    )?;
                } else {
                    ent.upsert(&tx, payload)?;
                }
                // The cloud's consumption rows for an order replace the
                // optimistic ones written locally on completion.
                if entity == "raw_material_transaction"
                    && payload.get("type").and_then(Value::as_str) == Some("consumption")
                {
                    if let Some(order) = payload.get("reference_id").and_then(Value::as_str) {
                        tx.execute(
                            "DELETE FROM raw_material_transactions WHERE id LIKE 'opt-%' AND reference_id = ?1",
                            [order],
                        )?;
                    }
                }
                if ent.inventory {
                    let material = if entity == "raw_material" {
                        Some(entity_id.to_string())
                    } else {
                        payload
                            .get("material_id")
                            .and_then(Value::as_str)
                            .map(String::from)
                    };
                    materials.extend(material);
                }
                if !changed.iter().any(|c| c == entity) {
                    changed.push(entity.to_string());
                }
            }
        }
        ids.push(event_id);
    }
    // Rebuild derived stock from the (now updated) local ledger. Without
    // pending local changes this reproduces the cloud's values exactly.
    for m in &materials {
        crate::local_db::inventory::recompute_material(&tx, m)?;
    }
    tx.commit()?;
    Ok((ids, changed))
}

type OutboxRow = (String, String, String, String, String);

fn pending_batch(conn: &mut Connection, store_id: &str) -> rusqlite::Result<Vec<OutboxRow>> {
    let mut stmt = conn.prepare(
        "SELECT id, entity, entity_id, operation, payload FROM outbox
         WHERE store_id = ?1 AND status = 'pending' ORDER BY created_at, rowid LIMIT ?2",
    )?;
    let rows = stmt.query_map(params![store_id, PUSH_BATCH], |r| {
        Ok((
            r.get(0)?,
            r.get(1)?,
            r.get::<_, Option<String>>(2)?.unwrap_or_default(),
            r.get(3)?,
            r.get(4)?,
        ))
    })?;
    rows.collect()
}

#[derive(Default)]
pub(crate) struct PushOutcome {
    pub acked: u64,
    pub rejected: u64,
    pub transient_error: Option<String>,
    /// Inventory ops were applied: the cloud's recomputed rows (stock, avg
    /// cost, batches) should be pulled right away.
    pub inventory_applied: bool,
}

/// Mark outbox rows from the server's per-event results.
pub(crate) fn record_push_results(
    conn: &mut Connection,
    results: &[Value],
) -> rusqlite::Result<PushOutcome> {
    let tx = conn.transaction()?;
    let now = now_iso(&tx)?;
    let mut out = PushOutcome::default();
    for r in results {
        let Some(id) = r.get("id").and_then(Value::as_str) else {
            continue;
        };
        let err = r.get("error").and_then(Value::as_str);
        match r.get("status").and_then(Value::as_str).unwrap_or_default() {
            "applied" | "duplicate" => {
                tx.execute(
                    "UPDATE outbox SET status = 'synced', synced_at = ?2, error = NULL WHERE id = ?1",
                    params![id, now],
                )?;
                out.acked += 1;
                let row: Option<(String, String)> = tx
                    .query_row(
                        "SELECT entity, COALESCE(entity_id, '') FROM outbox WHERE id = ?1",
                        [id],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .optional()?;
                if let Some((entity, entity_id)) = row {
                    if entities::by_name(&entity).is_some_and(|e| e.inventory) {
                        out.inventory_applied = true;
                    }
                    // The cloud merged a pushed purchase into an existing
                    // batch: drop our optimistic copy; the batch syncs back.
                    if let Some(canonical) = r.get("canonicalId").and_then(Value::as_str) {
                        if canonical != entity_id
                            && entity == crate::local_db::inventory::E_PURCHASE
                        {
                            let material: Option<String> = tx
                                .query_row(
                                    "SELECT material_id FROM raw_material_purchases WHERE id = ?1",
                                    [&entity_id],
                                    |r| r.get(0),
                                )
                                .optional()?;
                            tx.execute(
                                "DELETE FROM raw_material_purchases WHERE id = ?1",
                                [&entity_id],
                            )?;
                            if let Some(m) = material {
                                crate::local_db::inventory::recompute_material(&tx, &m)?;
                            }
                        }
                    }
                }
            }
            "rejected" => {
                tx.execute(
                    "UPDATE outbox SET status = 'failed', error = ?2, retries = retries + 1 WHERE id = ?1",
                    params![id, err],
                )?;
                out.rejected += 1;
            }
            _ => {
                tx.execute(
                    "UPDATE outbox SET retries = retries + 1, error = ?2 WHERE id = ?1",
                    params![id, err],
                )?;
                out.transient_error = Some(err.unwrap_or("unknown error").to_string());
            }
        }
    }
    tx.commit()?;
    Ok(out)
}

// ------------------------------------------------------ Tauri commands

/// The UI provides server URL, session token and current store whenever they
/// change (startup, login, logout, store switch).
#[tauri::command]
pub async fn sync_set_context(app: AppHandle, context: SyncContext) -> Result<(), String> {
    let engine = app
        .try_state::<Arc<SyncEngine>>()
        .ok_or("Sync engine not running")?;
    let changed = {
        let mut ctx = engine.ctx.lock().map_err(|_| "lock poisoned")?;
        let changed = ctx.as_ref() != Some(&context);
        crate::lan::set_context(&app, context.store_id.clone(), context.token.is_some());
        *ctx = Some(context);
        changed
    };
    if changed {
        engine.notify.notify_one();
    }
    Ok(())
}

/// Run a sync cycle now and return its final status.
#[tauri::command]
pub async fn sync_now(app: AppHandle) -> Result<SyncStatus, String> {
    let engine = app
        .try_state::<Arc<SyncEngine>>()
        .ok_or("Sync engine not running")?
        .inner()
        .clone();
    Ok(run_cycle(&app, &engine).await)
}

#[tauri::command]
pub async fn sync_get_status(app: AppHandle) -> Result<SyncStatus, String> {
    let engine = app
        .try_state::<Arc<SyncEngine>>()
        .ok_or("Sync engine not running")?;
    Ok(engine.current_status())
}

#[cfg(test)]
mod tests;
