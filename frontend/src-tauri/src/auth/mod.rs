//! Native desktop authentication with a cloud-issued device key.
//!
//! - Login always goes to the cloud (`POST /auth/device/login`). Besides the
//!   normal session token, the cloud issues a long-lived *device key*. It is
//!   stored encrypted in the local DB (see `vault.rs`) and never handed to
//!   the web layer.
//! - On startup and whenever a session expires, the key is exchanged for a
//!   fresh session (`/auth/device/session`). Offline, the app stays signed in
//!   with the cached user — the key is kept until the cloud rejects it.
//! - A background worker re-checks the key every few minutes while the
//!   server is reachable (`/auth/device/verify`). If the cloud rejects it
//!   (logout elsewhere, password change, deactivation …) the key is wiped and
//!   `auth-revoked` is emitted so the UI signs the user out.
//! - Logout revokes the key in the cloud. If offline, the key is kept only as
//!   "logout pending" (unusable for sign-in) and revoked when back online.

pub mod vault;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use rusqlite::{Connection, OptionalExtension};
use serde::Serialize;
use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, Manager};

use crate::local_db::LocalDb;
use vault::Vault;

const CHECK_INTERVAL: Duration = Duration::from_secs(5 * 60);

const K_KEY: &str = "auth_device_key"; // encrypted
const K_STATE: &str = "auth_state"; // active | logout_pending
const K_USER: &str = "auth_user"; // cached user JSON (no secrets)
const K_API: &str = "auth_api_url";

const STATE_ACTIVE: &str = "active";
const STATE_LOGOUT_PENDING: &str = "logout_pending";

pub struct AuthEngine {
    http: reqwest::Client,
    device_id: String,
    vault_dir: PathBuf,
    wake: tokio::sync::Notify,
    want_session: AtomicBool,
    session_lock: tokio::sync::Mutex<()>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RestoreResult {
    pub authenticated: bool,
    pub token: Option<String>,
    pub user: Option<Value>,
    /// Signed in from the local key while the cloud was unreachable.
    pub offline: bool,
    /// Why the user must sign in again (key rejected).
    pub reason: Option<String>,
}

// --------------------------------------------------------- storage

fn meta_get(c: &Connection, k: &str) -> rusqlite::Result<Option<String>> {
    c.query_row("SELECT value FROM app_meta WHERE key = ?1", [k], |r| {
        r.get(0)
    })
    .optional()
}

fn meta_set(c: &Connection, k: &str, v: &str) -> rusqlite::Result<()> {
    c.execute(
        "INSERT OR REPLACE INTO app_meta (key, value) VALUES (?1, ?2)",
        [k, v],
    )
    .map(|_| ())
}

fn meta_del(c: &Connection, k: &str) -> rusqlite::Result<()> {
    c.execute("DELETE FROM app_meta WHERE key = ?1", [k])
        .map(|_| ())
}

/// Stored credential: (device key, state).
pub(crate) fn load_key(c: &Connection, vault: &Vault, device_id: &str) -> Option<(String, String)> {
    let enc = meta_get(c, K_KEY).ok()??;
    let state = meta_get(c, K_STATE)
        .ok()
        .flatten()
        .unwrap_or_else(|| STATE_ACTIVE.into());
    match vault.decrypt(&enc, device_id) {
        Ok(k) => Some((k, state)),
        Err(e) => {
            // Unusable (e.g. vault.key lost): forget it; the user signs in again.
            eprintln!("[auth] Discarding stored device key: {e}");
            let _ = wipe(c);
            None
        }
    }
}

pub(crate) fn store_key(
    c: &Connection,
    vault: &Vault,
    device_id: &str,
    key: &str,
) -> Result<(), String> {
    let enc = vault.encrypt(key, device_id)?;
    meta_set(c, K_KEY, &enc).map_err(|e| e.to_string())?;
    meta_set(c, K_STATE, STATE_ACTIVE).map_err(|e| e.to_string())
}

pub(crate) fn wipe(c: &Connection) -> rusqlite::Result<()> {
    for k in [K_KEY, K_STATE, K_USER] {
        meta_del(c, k)?;
    }
    Ok(())
}

fn cache_user(c: &Connection, user: Option<&Value>) {
    if let Some(u) = user {
        let _ = meta_set(c, K_USER, &u.to_string());
    }
}

pub(crate) fn cached_user(c: &Connection) -> Option<Value> {
    meta_get(c, K_USER)
        .ok()?
        .and_then(|s| serde_json::from_str(&s).ok())
}

// ------------------------------------------------------------ HTTP

enum Outcome {
    Ok(Value),
    /// Cloud explicitly rejected the device key.
    Rejected(String),
    /// Request refused for another reason (e.g. wrong password).
    Failed(String),
    /// Couldn't get an answer (offline, timeout, 5xx).
    Unavailable(String),
}

async fn post(
    http: &reqwest::Client,
    api: &str,
    path: &str,
    body: Value,
    bearer: Option<&str>,
) -> Outcome {
    let mut req = http
        .post(format!("{}{}", api.trim_end_matches('/'), path))
        .json(&body);
    if let Some(t) = bearer.filter(|t| !t.is_empty()) {
        req = req.bearer_auth(t);
    }
    let resp = match req.send().await {
        Ok(r) => r,
        Err(e) => return Outcome::Unavailable(e.to_string()),
    };
    let status = resp.status();
    let v: Value = resp.json().await.unwrap_or(Value::Null);
    let msg = v
        .get("error")
        .and_then(Value::as_str)
        .unwrap_or("Request failed")
        .to_string();
    if status.is_success() {
        Outcome::Ok(v)
    } else if status == reqwest::StatusCode::NOT_FOUND {
        Outcome::Failed(
            "This server doesn't support desktop sign-in yet — the backend needs to be updated."
                .into(),
        )
    } else if status == reqwest::StatusCode::UNAUTHORIZED
        && v.get("code").and_then(Value::as_str) == Some("device_key_rejected")
    {
        Outcome::Rejected(msg)
    } else if status.is_client_error() {
        Outcome::Failed(msg)
    } else {
        Outcome::Unavailable(format!("{status}: {msg}"))
    }
}

// ----------------------------------------------------------- engine

fn with_db<T>(app: &AppHandle, f: impl FnOnce(&Connection) -> T) -> Result<T, String> {
    let db = app
        .try_state::<LocalDb>()
        .ok_or("Local database unavailable")?;
    let conn = db
        .conn
        .lock()
        .map_err(|_| "Local DB lock poisoned".to_string())?;
    Ok(f(&conn))
}

fn engine(app: &AppHandle) -> Result<Arc<AuthEngine>, String> {
    app.try_state::<Arc<AuthEngine>>()
        .map(|e| e.inner().clone())
        .ok_or_else(|| {
            "Native sign-in is unavailable (local database could not be opened)".to_string()
        })
}

fn device_name() -> String {
    let host = std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .ok()
        .or_else(|| {
            std::process::Command::new("hostname")
                .output()
                .ok()
                .and_then(|o| String::from_utf8(o.stdout).ok())
        })
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    match host {
        Some(h) => format!("{h} ({})", std::env::consts::OS),
        None => format!("Desktop ({})", std::env::consts::OS),
    }
}

impl AuthEngine {
    fn vault(&self) -> Result<Vault, String> {
        Vault::open(&self.vault_dir)
    }

    fn key(&self, app: &AppHandle) -> Option<(String, String)> {
        let vault = self.vault().ok()?;
        with_db(app, |c| load_key(c, &vault, &self.device_id))
            .ok()
            .flatten()
    }

    fn api_url(&self, app: &AppHandle) -> Option<String> {
        with_db(app, |c| meta_get(c, K_API).ok().flatten())
            .ok()
            .flatten()
    }

    /// The cloud rejected our key: forget it and sign the user out.
    fn on_rejected(&self, app: &AppHandle, reason: &str) {
        eprintln!("[auth] Device key rejected: {reason}");
        let _ = with_db(app, wipe);
        let _ = app.emit("auth-revoked", json!({ "reason": reason }));
    }

    /// Exchange the device key for a fresh session. Serialized so concurrent
    /// 401s trigger a single exchange.
    async fn exchange_session(&self, app: &AppHandle) -> Result<Value, Outcome> {
        let _g = self.session_lock.lock().await;
        let Some((key, _)) = self.key(app).filter(|(_, s)| s == STATE_ACTIVE) else {
            return Err(Outcome::Rejected("Not signed in on this device".into()));
        };
        let Some(api) = self.api_url(app) else {
            return Err(Outcome::Unavailable("Server address unknown".into()));
        };
        match post(
            &self.http,
            &api,
            "/auth/device/session",
            json!({ "deviceId": self.device_id, "deviceKey": key }),
            None,
        )
        .await
        {
            Outcome::Ok(v) => {
                let _ = with_db(app, |c| cache_user(c, v.get("user")));
                Ok(json!({ "token": v.get("token"), "user": v.get("user") }))
            }
            Outcome::Rejected(m) => {
                self.on_rejected(app, &m);
                Err(Outcome::Rejected(m))
            }
            other => Err(other),
        }
    }

    async fn try_pending_revoke(&self, app: &AppHandle, key: &str) {
        let Some(api) = self.api_url(app) else { return };
        match post(
            &self.http,
            &api,
            "/auth/device/revoke",
            json!({ "deviceId": self.device_id, "deviceKey": key }),
            None,
        )
        .await
        {
            Outcome::Ok(_) | Outcome::Rejected(_) | Outcome::Failed(_) => {
                let _ = with_db(app, wipe);
                eprintln!("[auth] Pending logout completed");
            }
            Outcome::Unavailable(_) => {}
        }
    }

    /// One background pass: finish pending logouts, refresh a session if one
    /// was requested, verify the key.
    async fn check(&self, app: &AppHandle) {
        let Some((key, state)) = self.key(app) else {
            return;
        };
        if state == STATE_LOGOUT_PENDING {
            self.try_pending_revoke(app, &key).await;
            return;
        }
        if self.want_session.swap(false, Ordering::SeqCst) {
            match self.exchange_session(app).await {
                Ok(v) => {
                    let _ = app.emit("auth-session", v);
                }
                Err(Outcome::Rejected(_)) => return, // already signed out
                Err(_) => self.want_session.store(true, Ordering::SeqCst), // retry later
            }
        }
        let Some(api) = self.api_url(app) else { return };
        match post(
            &self.http,
            &api,
            "/auth/device/verify",
            json!({ "deviceId": self.device_id, "deviceKey": key }),
            None,
        )
        .await
        {
            Outcome::Ok(v) => {
                let _ = with_db(app, |c| cache_user(c, v.get("user")));
                // Keep roles/stores fresh in the UI.
                if let Some(u) = v.get("user") {
                    let _ = app.emit("auth-user", u.clone());
                }
            }
            Outcome::Rejected(m) => self.on_rejected(app, &m),
            Outcome::Failed(_) | Outcome::Unavailable(_) => {} // not a verdict on the key
        }
    }
}

/// Start the auth engine + validity worker. Requires `LocalDb` state.
pub fn start(app: &AppHandle) -> Result<(), String> {
    let db = app.state::<LocalDb>();
    let vault_dir = db
        .path
        .parent()
        .map(PathBuf::from)
        .ok_or("DB path has no folder")?;
    let device_id = {
        let conn = db.conn.lock().map_err(|_| "Local DB lock poisoned")?;
        crate::sync::device_id(&conn).map_err(|e| e.to_string())?
    };
    // Fail early if the vault can't be created (permissions).
    Vault::open(&vault_dir)?;
    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .connect_timeout(Duration::from_secs(5))
        .build()
        .map_err(|e| e.to_string())?;
    let engine = Arc::new(AuthEngine {
        http,
        device_id,
        vault_dir,
        wake: tokio::sync::Notify::new(),
        want_session: AtomicBool::new(false),
        session_lock: tokio::sync::Mutex::new(()),
    });
    app.manage(engine.clone());

    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        loop {
            let _ = tokio::time::timeout(CHECK_INTERVAL, engine.wake.notified()).await;
            engine.check(&app).await;
        }
    });
    Ok(())
}

/// Ask the worker for a fresh session soon (e.g. sync got a 401). The new
/// token is delivered to the UI via the `auth-session` event.
pub fn request_session_refresh(app: &AppHandle) {
    if let Ok(e) = engine(app) {
        e.want_session.store(true, Ordering::SeqCst);
        e.wake.notify_one();
    }
}

// ------------------------------------------------------- commands

/// Cloud login. Returns `{ token, user }`; the device key stays native.
#[tauri::command]
pub async fn auth_login(
    app: AppHandle,
    api_url: String,
    username: String,
    password: String,
) -> Result<Value, String> {
    let e = engine(&app)?;
    let body = json!({
        "username": username, "password": password,
        "deviceId": e.device_id, "deviceName": device_name(),
    });
    match post(&e.http, &api_url, "/auth/device/login", body, None).await {
        Outcome::Ok(v) => {
            let key = v
                .get("deviceKey")
                .and_then(Value::as_str)
                .ok_or("Server did not issue a device key")?;
            let vault = e.vault()?;
            with_db(&app, |c| -> Result<(), String> {
                store_key(c, &vault, &e.device_id, key)?;
                meta_set(c, K_API, &api_url).map_err(|e| e.to_string())?;
                cache_user(c, v.get("user"));
                Ok(())
            })??;
            e.wake.notify_one();
            Ok(json!({ "token": v.get("token"), "user": v.get("user") }))
        }
        Outcome::Rejected(m) | Outcome::Failed(m) => Err(m),
        Outcome::Unavailable(_) => {
            Err("Cannot reach the server. Signing in needs an internet connection.".into())
        }
    }
}

/// App start: is this device signed in? Online, also returns a fresh session.
#[tauri::command]
pub async fn auth_restore(app: AppHandle, api_url: String) -> Result<RestoreResult, String> {
    let e = engine(&app)?;
    with_db(&app, |c| meta_set(c, K_API, &api_url))?.map_err(|e| e.to_string())?;
    let signed_out = RestoreResult {
        authenticated: false,
        token: None,
        user: None,
        offline: false,
        reason: None,
    };

    match e.key(&app) {
        None => return Ok(signed_out),
        Some((key, state)) if state == STATE_LOGOUT_PENDING => {
            e.try_pending_revoke(&app, &key).await;
            return Ok(signed_out);
        }
        Some(_) => {}
    }
    match e.exchange_session(&app).await {
        Ok(v) => {
            e.wake.notify_one();
            Ok(RestoreResult {
                authenticated: true,
                token: v.get("token").and_then(Value::as_str).map(String::from),
                user: v.get("user").cloned(),
                offline: false,
                reason: None,
            })
        }
        Err(Outcome::Rejected(m)) => Ok(RestoreResult {
            reason: Some(m),
            ..signed_out
        }),
        Err(_) => {
            // Can't reach the cloud: stay signed in with the cached user.
            let user = with_db(&app, cached_user)?;
            Ok(RestoreResult {
                authenticated: user.is_some(),
                token: None,
                user,
                offline: true,
                reason: None,
            })
        }
    }
}

/// Session expired (API returned 401): get a new one from the device key.
/// Errors with "rejected" when the key itself is no longer valid.
#[tauri::command]
pub async fn auth_refresh_session(app: AppHandle) -> Result<Value, String> {
    let e = engine(&app)?;
    match e.exchange_session(&app).await {
        Ok(v) => Ok(v),
        Err(Outcome::Rejected(_)) => Err("rejected".into()),
        Err(Outcome::Failed(m)) | Err(Outcome::Unavailable(m)) => Err(m),
        Err(Outcome::Ok(_)) => Err("unexpected".into()),
    }
}

/// Logout: revoke the key (and session) in the cloud and forget it locally.
#[tauri::command]
pub async fn auth_logout(app: AppHandle, token: Option<String>) -> Result<(), String> {
    let e = engine(&app)?;
    let Some((key, _)) = e.key(&app) else {
        return Ok(());
    };
    // Unusable for sign-in from now on, whatever happens next.
    with_db(&app, |c| {
        let _ = meta_set(c, K_STATE, STATE_LOGOUT_PENDING);
        let _ = meta_del(c, K_USER);
    })?;
    let api = e.api_url(&app).unwrap_or_default();
    let body = json!({ "deviceId": e.device_id, "deviceKey": key });
    match post(&e.http, &api, "/auth/device/revoke", body, token.as_deref()).await {
        Outcome::Unavailable(_) => {
            eprintln!("[auth] Offline at logout; key will be revoked when back online");
        }
        _ => {
            let _ = with_db(&app, wipe);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup(tag: &str) -> (Connection, Vault, PathBuf) {
        let d = std::env::temp_dir().join(format!("mario_auth_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let db = crate::local_db::open_at(&d.join("mario_local.db")).unwrap();
        (db.conn.into_inner().unwrap(), Vault::open(&d).unwrap(), d)
    }

    #[test]
    fn key_is_stored_encrypted_and_restored() {
        let (c, v, d) = setup("store");
        store_key(&c, &v, "dev-1", "mdk_abc").unwrap();
        let raw: String = c
            .query_row("SELECT value FROM app_meta WHERE key = ?1", [K_KEY], |r| {
                r.get(0)
            })
            .unwrap();
        assert!(
            !raw.contains("mdk_abc"),
            "key must not be stored in plaintext"
        );
        assert_eq!(
            load_key(&c, &v, "dev-1"),
            Some(("mdk_abc".into(), STATE_ACTIVE.into()))
        );
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn undecryptable_key_is_discarded() {
        let (c, v, d) = setup("bad");
        store_key(&c, &v, "dev-1", "mdk_abc").unwrap();
        cache_user(&c, Some(&json!({"id": "u1"})));
        // Different device id => AAD mismatch => treated as signed out.
        assert_eq!(load_key(&c, &v, "dev-2"), None);
        assert!(meta_get(&c, K_KEY).unwrap().is_none());
        assert!(cached_user(&c).is_none());
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn wipe_clears_credential_and_user() {
        let (c, v, d) = setup("wipe");
        store_key(&c, &v, "dev-1", "mdk_abc").unwrap();
        cache_user(&c, Some(&json!({"id": "u1"})));
        meta_set(&c, K_API, "http://x/api").unwrap();
        wipe(&c).unwrap();
        assert_eq!(load_key(&c, &v, "dev-1"), None);
        assert!(cached_user(&c).is_none());
        // Server address is not a secret and is kept for the next login.
        assert!(meta_get(&c, K_API).unwrap().is_some());
        let _ = std::fs::remove_dir_all(d);
    }
}
