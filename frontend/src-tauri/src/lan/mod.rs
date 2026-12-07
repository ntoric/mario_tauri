//! Local-network server for the Mario mobile app.
//!
//! While the desktop app is open and signed in, phones on the same Wi-Fi can
//! use it directly — no internet and no login on the phone:
//! - `server.rs` serves the same `/api/...` paths the mobile app already
//!   calls on the cloud (tables, menu, orders, bills…), backed by the local
//!   DB, plus `/api/local/ws`: a WebSocket that pushes `changed` events so
//!   every phone and the desktop UI update in real time;
//! - `discovery.rs` announces the server under the store's name via mDNS
//!   (`_mario-pos._tcp`) and answers UDP broadcasts as a fallback for
//!   networks that block multicast;
//! - a phone pairs automatically (`POST /api/local/pair`) and gets a device
//!   token; the desktop lists paired phones and can block one.

mod discovery;
mod server;

use std::future::Future;
use std::net::UdpSocket;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, Manager};
use tokio::sync::broadcast;

use crate::local_db::catalog::with_conn;
use crate::local_db::LocalDb;

/// Preferred TCP port (a free one is used if taken; discovery reports it).
pub const PORT: u16 = 47800;
/// UDP discovery port (broadcast fallback).
pub const DISCOVERY_PORT: u16 = 47801;
pub const SERVICE_TYPE: &str = "_mario-pos._tcp.local.";
const K_ENABLED: &str = "lan_enabled";

#[derive(Default, Clone)]
struct Ctx {
    store_id: Option<String>,
    signed_in: bool,
    port: Option<u16>,
    enabled: bool,
}

pub struct Lan {
    pub server_id: String,
    pub host: String,
    ctx: Mutex<Ctx>,
    events: broadcast::Sender<String>,
    advert: Mutex<discovery::Advert>,
    pairing: Mutex<Pairing>,
}

/// How long a pairing code stays valid.
const CODE_TTL: std::time::Duration = std::time::Duration::from_secs(10 * 60);
/// Wrong codes allowed before the code is replaced and pairing pauses.
const MAX_WRONG_CODES: u32 = 5;
const LOCKOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// The 6-digit code a phone must enter (or scan) to pair the first time.
/// It is single-use, expires, and is replaced after repeated wrong guesses,
/// so it can't be brute-forced from the network.
struct Pairing {
    code: String,
    expires: std::time::Instant,
    wrong: u32,
    locked_until: Option<std::time::Instant>,
}

impl Pairing {
    fn new() -> Self {
        Pairing { code: new_code(), expires: std::time::Instant::now() + CODE_TTL, wrong: 0, locked_until: None }
    }

    fn rotate(&mut self) {
        self.code = new_code();
        self.expires = std::time::Instant::now() + CODE_TTL;
        self.wrong = 0;
    }

    /// The current code, replacing an expired one.
    fn current(&mut self) -> (String, u64) {
        let now = std::time::Instant::now();
        if now >= self.expires {
            self.rotate();
        }
        (self.code.clone(), self.expires.saturating_duration_since(now).as_secs())
    }
}

fn new_code() -> String {
    format!("{:06}", uuid::Uuid::new_v4().as_u128() % 1_000_000)
}

/// Why a pairing attempt was refused (`code` is machine-readable).
pub struct PairRefusal {
    pub code: &'static str,
    pub message: &'static str,
    pub locked: bool,
}

impl Lan {
    /// Check a phone's pairing code; a correct code is used up.
    pub fn check_pairing_code(&self, entered: &str) -> Result<(), PairRefusal> {
        let mut p = self.pairing.lock().map_err(|_| PairRefusal {
            code: "pairing_unavailable",
            message: "Pairing is unavailable right now",
            locked: false,
        })?;
        let now = std::time::Instant::now();
        if p.locked_until.is_some_and(|t| now < t) {
            return Err(PairRefusal {
                code: "pairing_locked",
                message: "Too many wrong codes. Wait a moment, then enter the new code shown on the desktop.",
                locked: true,
            });
        }
        let entered: String = entered.chars().filter(|c| c.is_ascii_digit()).collect();
        if entered.is_empty() {
            return Err(PairRefusal {
                code: "pairing_code_required",
                message: "Enter the 6-digit code shown on the desktop (Settings → Business Settings → Mobile Devices).",
                locked: false,
            });
        }
        let (code, _) = p.current();
        if entered == code {
            p.rotate(); // single use
            p.locked_until = None;
            return Ok(());
        }
        p.wrong += 1;
        if p.wrong >= MAX_WRONG_CODES {
            p.rotate();
            p.locked_until = Some(now + LOCKOUT);
            return Err(PairRefusal {
                code: "pairing_locked",
                message: "Too many wrong codes. Wait a moment, then enter the new code shown on the desktop.",
                locked: true,
            });
        }
        Err(PairRefusal {
            code: "pairing_code_invalid",
            message: "That code is not right. Check the 6-digit code on the desktop and try again.",
            locked: false,
        })
    }

    /// (code, seconds until it changes).
    pub fn pairing_code(&self) -> (String, u64) {
        self.pairing.lock().map(|mut p| p.current()).unwrap_or_default()
    }

    pub fn new_pairing_code(&self) {
        if let Ok(mut p) = self.pairing.lock() {
            p.rotate();
            p.locked_until = None;
        }
    }

    #[cfg(test)]
    pub fn set_pairing_code(&self, code: &str) {
        let mut p = self.pairing.lock().unwrap();
        p.code = code.into();
        p.expires = std::time::Instant::now() + CODE_TTL;
    }

    fn new(server_id: String, host: String, enabled: bool) -> Self {
        Lan {
            server_id,
            host,
            ctx: Mutex::new(Ctx { enabled, ..Default::default() }),
            events: broadcast::channel(256).0,
            advert: Mutex::new(discovery::Advert::default()),
            pairing: Mutex::new(Pairing::new()),
        }
    }

    fn ctx(&self) -> Ctx {
        self.ctx.lock().map(|c| c.clone()).unwrap_or_default()
    }

    /// Tell connected phones what changed (empty = reload everything).
    pub fn notify(&self, entities: &[&str]) {
        let _ = self.events.send(json!({ "type": "changed", "entities": entities }).to_string());
    }

    /// The name phones see: the store's name and branch, e.g.
    /// "Mario Juicy - MG Road" (or "Mario POS (<computer>)" before a store opens).
    fn name(&self, db: Option<&LocalDb>) -> String {
        let named = self.ctx().store_id.zip(db).and_then(|(id, db)| {
            with_conn(db, |c| {
                c.query_row("SELECT name, COALESCE(branch, '') FROM stores WHERE id = ?1", [&id], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                })
                .optional()
                .map_err(|e| e.to_string())
            })
            .ok()
            .flatten()
        });
        match named {
            Some((n, b)) if !n.trim().is_empty() && !b.trim().is_empty() => format!("{} - {}", n.trim(), b.trim()),
            Some((n, _)) if !n.trim().is_empty() => n.trim().to_string(),
            _ => format!("Mario POS ({})", self.host),
        }
    }
}

type BoxFut<T> = Pin<Box<dyn Future<Output = T> + Send>>;

/// What the server needs from the app; the Tauri app in production, an
/// in-memory stand-in in tests.
pub trait Host: Send + Sync + 'static {
    fn lan(&self) -> Option<Arc<Lan>>;
    fn db(&self) -> Option<&LocalDb>;
    /// Emit an event to the desktop UI.
    fn emit(&self, event: &str, payload: Value);
    /// Wake the cloud sync (a phone wrote something).
    fn request_sync(&self);
    /// Reserve a block of invoice numbers from the cloud.
    fn reserve_numbers(&self, store_id: String) -> BoxFut<Result<(), String>>;
    fn server_name(&self) -> String {
        self.lan().map(|l| l.name(self.db())).unwrap_or_else(|| "Mario POS".into())
    }
}

pub type Hs = Arc<dyn Host>;

impl Host for AppHandle {
    fn lan(&self) -> Option<Arc<Lan>> {
        self.try_state::<Arc<Lan>>().map(|s| s.inner().clone())
    }
    fn db(&self) -> Option<&LocalDb> {
        self.try_state::<LocalDb>().map(|s| s.inner())
    }
    fn emit(&self, event: &str, payload: Value) {
        let _ = Emitter::emit(self, event, payload);
    }
    fn request_sync(&self) {
        crate::sync::request_sync(self);
    }
    fn reserve_numbers(&self, store_id: String) -> BoxFut<Result<(), String>> {
        let app = self.clone();
        Box::pin(async move { crate::sync::reserve_invoice_block(&app, &store_id).await })
    }
}

fn lan(app: &AppHandle) -> Option<Arc<Lan>> {
    Host::lan(app)
}

fn with_db<T>(app: &AppHandle, f: impl FnOnce(&mut Connection) -> Result<T, String>) -> Result<T, String> {
    with_conn(Host::db(app).ok_or("Local database unavailable")?, f)
}

fn meta_get(c: &Connection, k: &str) -> Option<String> {
    c.query_row("SELECT value FROM app_meta WHERE key = ?1", [k], |r| r.get(0)).optional().ok().flatten()
}

/// The machine's name without domain, e.g. "Front-Counter".
fn host_name() -> String {
    let h = gethostname::gethostname().to_string_lossy().to_string();
    let h = h.trim_end_matches(".local").to_string();
    if h.is_empty() { "Desktop".into() } else { h }
}

pub fn start(app: &AppHandle) -> Result<(), String> {
    let (server_id, enabled) = with_db(app, |c| {
        let id = crate::sync::device_id(c).map_err(|e| e.to_string())?;
        Ok((id, meta_get(c, K_ENABLED).as_deref() != Some("0")))
    })?;
    app.manage(Arc::new(Lan::new(server_id, host_name(), enabled)));
    let a = app.clone();
    tauri::async_runtime::spawn(async move {
        let host: Hs = Arc::new(a.clone());
        let bound = a.clone();
        if let Err(e) = server::serve(host, move |port| set_port(&bound, port)).await {
            eprintln!("[lan] server stopped: {e}");
        }
    });
    if let Some(l) = lan(app) {
        tauri::async_runtime::spawn(async move { discovery::udp_responder(l, DISCOVERY_PORT).await });
    }
    // Re-announce when the network changes or multicast starts working
    // (e.g. after the user allows Local Network access on macOS).
    let a = app.clone();
    tauri::async_runtime::spawn(async move {
        let mut last = (primary_ip(), discovery::multicast_ok());
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(15)).await;
            let now = (primary_ip(), discovery::multicast_ok());
            if now != last && now.1 {
                if let Some(l) = lan(&a) {
                    if let Ok(mut adv) = l.advert.lock() {
                        adv.restart(&l);
                    }
                }
            }
            last = now;
        }
    });
    Ok(())
}

fn set_port(app: &AppHandle, port: u16) {
    if let Some(l) = lan(app) {
        if let Ok(mut c) = l.ctx.lock() {
            c.port = Some(port);
        }
    }
    refresh(app);
}

/// The desktop UI's session/store changed (called from `sync_set_context`).
pub fn set_context(app: &AppHandle, store_id: Option<String>, signed_in: bool) {
    let Some(l) = lan(app) else { return };
    let changed = {
        let Ok(mut c) = l.ctx.lock() else { return };
        let changed = c.store_id != store_id || c.signed_in != signed_in;
        c.store_id = store_id;
        c.signed_in = signed_in;
        changed
    };
    if changed {
        refresh(app);
        l.notify(&[]); // phones reload (store switched / signed out)
    }
}

/// Re-announce (or withdraw) the server after anything that affects it,
/// e.g. the store being renamed.
pub fn refresh(app: &AppHandle) {
    let Some(l) = lan(app) else { return };
    let c = l.ctx();
    let live = match (c.enabled && c.signed_in, c.store_id.as_ref(), c.port) {
        (true, Some(_), Some(port)) => Some((l.name(Host::db(app)), port)),
        _ => None,
    };
    let Ok(mut adv) = l.advert.lock() else { return };
    adv.update(&l, live);
}

/// Tell connected phones what changed (empty = reload everything).
pub fn notify(app: &AppHandle, entities: &[&str]) {
    if let Some(l) = lan(app) {
        l.notify(entities);
    }
}

/// Changes pulled from the cloud were applied locally.
pub fn on_cloud_changes(app: &AppHandle, entities: &[&str]) {
    notify(app, entities);
    if entities.contains(&"store") {
        refresh(app);
    }
}

/// The primary LAN IPv4 address (no packet is sent).
fn primary_ip() -> Option<String> {
    let s = UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect("10.255.255.255:1").ok()?;
    s.local_addr().ok().map(|a| a.ip().to_string()).filter(|ip| ip != "0.0.0.0")
}

// ------------------------------------------------------- Tauri commands

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LanDevice {
    id: String,
    name: String,
    blocked: bool,
    paired_at: Option<String>,
    last_seen: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LanStatus {
    enabled: bool,
    /// Visible to phones right now (enabled, signed in, store selected).
    available: bool,
    name: String,
    address: Option<String>,
    port: Option<u16>,
    /// Phones with a live connection right now.
    connected: usize,
    devices: Vec<LanDevice>,
    /// One-time code a phone enters to pair the first time.
    pairing_code: String,
    /// Seconds until the code changes.
    code_expires_in: u64,
    /// `mario-pos://pair?...` link the QR code encodes (address + code).
    pair_uri: Option<String>,
    /// The QR code as SVG markup.
    pair_qr_svg: Option<String>,
}

/// Percent-encode a query value.
fn enc(v: &str) -> String {
    v.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// The link a phone scans: everything needed to find and pair this desktop.
pub fn pair_uri(server_id: &str, name: &str, host: &str, port: u16, code: &str) -> String {
    format!(
        "mario-pos://pair?v=1&id={}&name={}&host={}&port={port}&code={code}",
        enc(server_id),
        enc(name),
        enc(host)
    )
}

fn qr_svg(data: &str) -> Option<String> {
    let qr = qrcode::QrCode::new(data.as_bytes()).ok()?;
    Some(
        qr.render::<qrcode::render::svg::Color>()
            .min_dimensions(220, 220)
            .dark_color(qrcode::render::svg::Color("#000000"))
            .light_color(qrcode::render::svg::Color("#ffffff"))
            .build(),
    )
}

#[tauri::command]
pub async fn lan_status(app: AppHandle) -> Result<LanStatus, String> {
    let l = lan(&app).ok_or("Local network server not running")?;
    let c = l.ctx();
    let devices = with_db(&app, |c| {
        let mut st = c
            .prepare("SELECT id, name, blocked, paired_at, last_seen FROM lan_devices ORDER BY COALESCE(last_seen, paired_at) DESC")
            .map_err(|e| e.to_string())?;
        let rows = st
            .query_map([], |r| {
                Ok(LanDevice {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    blocked: r.get::<_, i64>(2)? != 0,
                    paired_at: r.get(3)?,
                    last_seen: r.get(4)?,
                })
            })
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())
    })?;
    let available = c.enabled && c.signed_in && c.store_id.is_some() && c.port.is_some();
    let name = l.name(Host::db(&app));
    let address = primary_ip();
    let (pairing_code, code_expires_in) = l.pairing_code();
    let pair_uri = match (&address, c.port) {
        (Some(ip), Some(port)) if available => Some(pair_uri(&l.server_id, &name, ip, port, &pairing_code)),
        _ => None,
    };
    Ok(LanStatus {
        enabled: c.enabled,
        available,
        pair_qr_svg: pair_uri.as_deref().and_then(qr_svg),
        pair_uri,
        name,
        address,
        port: c.port,
        connected: l.events.receiver_count(),
        devices,
        pairing_code,
        code_expires_in,
    })
}

#[tauri::command]
pub async fn lan_set_enabled(app: AppHandle, enabled: bool) -> Result<(), String> {
    let l = lan(&app).ok_or("Local network server not running")?;
    with_db(&app, |c| {
        c.execute(
            "INSERT INTO app_meta (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![K_ENABLED, if enabled { "1" } else { "0" }],
        )
        .map(|_| ())
        .map_err(|e| e.to_string())
    })?;
    if let Ok(mut c) = l.ctx.lock() {
        c.enabled = enabled;
    }
    refresh(&app);
    if !enabled {
        let _ = l.events.send(json!({ "type": "disabled" }).to_string());
    }
    Ok(())
}

/// Replace the pairing code (e.g. after showing it to the wrong person).
#[tauri::command]
pub async fn lan_new_pairing_code(app: AppHandle) -> Result<(), String> {
    lan(&app).ok_or("Local network server not running")?.new_pairing_code();
    Ok(())
}

#[tauri::command]
pub async fn lan_set_device_blocked(app: AppHandle, id: String, blocked: bool) -> Result<(), String> {
    with_db(&app, |c| {
        c.execute("UPDATE lan_devices SET blocked = ?2 WHERE id = ?1", params![id, blocked as i64])
            .map(|_| ())
            .map_err(|e| e.to_string())
    })?;
    if blocked {
        if let Some(l) = lan(&app) {
            let _ = l.events.send(json!({ "type": "revoked", "deviceId": id }).to_string());
        }
    }
    Ok(())
}

#[tauri::command]
pub async fn lan_forget_device(app: AppHandle, id: String) -> Result<(), String> {
    with_db(&app, |c| c.execute("DELETE FROM lan_devices WHERE id = ?1", [&id]).map(|_| ()).map_err(|e| e.to_string()))?;
    if let Some(l) = lan(&app) {
        let _ = l.events.send(json!({ "type": "revoked", "deviceId": id }).to_string());
    }
    Ok(())
}

#[cfg(test)]
mod tests;
