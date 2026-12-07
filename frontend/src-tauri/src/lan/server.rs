//! The HTTP + WebSocket API phones use on the local network. Paths, request
//! bodies and responses mirror the cloud API the mobile app already speaks,
//! so it only swaps its base URL. Every request acts for the store and user
//! signed in on the desktop; the phone is identified by its device token.

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Deserialize;
use serde_json::{json, Value};

use super::{Hs, PORT};
use crate::local_db::bills::{self, BillOptions, BillQuery, PreviewRequest};
use crate::local_db::orders::{self, OrderInput, OrderQuery};
use crate::local_db::pos::OrderAndBill;
use crate::local_db::{business, catalog, tables};

// ------------------------------------------------------------ errors

pub struct ApiErr(StatusCode, String, Option<&'static str>);

impl ApiErr {
    fn bad(msg: impl Into<String>) -> Self {
        ApiErr(StatusCode::BAD_REQUEST, msg.into(), None)
    }
    fn not_found(msg: &str) -> Self {
        ApiErr(StatusCode::NOT_FOUND, msg.into(), None)
    }
}

impl From<String> for ApiErr {
    fn from(m: String) -> Self {
        // Domain errors from the local DB layer are user-facing messages.
        let status = if m.ends_with("not found") || m.ends_with("Not found") { StatusCode::NOT_FOUND } else { StatusCode::BAD_REQUEST };
        ApiErr(status, m, None)
    }
}

impl IntoResponse for ApiErr {
    fn into_response(self) -> Response {
        let mut body = json!({ "error": self.1 });
        if let Some(code) = self.2 {
            body["code"] = json!(code);
        }
        (self.0, Json(body)).into_response()
    }
}

type ApiResult = Result<Response, ApiErr>;

fn ok(v: impl serde::Serialize) -> ApiResult {
    Ok(Json(v).into_response())
}

// ------------------------------------------------------------ request context

/// Who a request acts as: the desktop's store and signed-in user.
struct Cx {
    store: String,
    user_id: String,
    role: String,
    user: Value,
    device: String,
}

fn bearer(headers: &HeaderMap) -> Option<String> {
    headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
}

/// The desktop must be ready (enabled, signed in, store open).
fn desktop(app: &Hs) -> Result<(String, Value), ApiErr> {
    let l = app.lan().ok_or_else(|| ApiErr(StatusCode::SERVICE_UNAVAILABLE, "Server not running".into(), None))?;
    let c = l.ctx();
    if !c.enabled {
        return Err(ApiErr(StatusCode::SERVICE_UNAVAILABLE, "Mobile connections are turned off on the desktop".into(), Some("lan_disabled")));
    }
    let user = hdb(app, |c| Ok(crate::auth::cached_user(c)))?.filter(|_| c.signed_in);
    match (c.store_id, user) {
        (Some(store), Some(user)) => Ok((store, user)),
        _ => Err(ApiErr(
            StatusCode::SERVICE_UNAVAILABLE,
            "The desktop app is not signed in. Sign in on the desktop to continue.".into(),
            Some("desktop_signed_out"),
        )),
    }
}

/// Resolve a paired device from its token.
fn device_for(app: &Hs, token: Option<String>) -> Result<String, ApiErr> {
    let unpaired = || ApiErr(StatusCode::UNAUTHORIZED, "This phone is not connected to the desktop".into(), Some("lan_unpaired"));
    let token = token.ok_or_else(unpaired)?;
    let row: Option<(String, bool)> = hdb(app, |c| {
        let row = c
            .query_row("SELECT id, blocked FROM lan_devices WHERE token = ?1", [&token], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? != 0))
            })
            .optional()
            .map_err(|e| e.to_string())?;
        if let Some((id, false)) = &row {
            let _ = c.execute(
                "UPDATE lan_devices SET last_seen = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = ?1",
                [id],
            );
        }
        Ok(row)
    })?;
    match row {
        Some((id, false)) => Ok(id),
        Some((_, true)) => Err(ApiErr(StatusCode::FORBIDDEN, "This phone has been blocked on the desktop".into(), Some("lan_blocked"))),
        None => Err(unpaired()),
    }
}

fn guard(app: &Hs, headers: &HeaderMap) -> Result<Cx, ApiErr> {
    let device = device_for(app, bearer(headers))?;
    let (store, user) = desktop(app)?;
    Ok(Cx {
        store,
        user_id: user.get("id").and_then(Value::as_str).unwrap_or_default().to_string(),
        role: user.get("role").and_then(Value::as_str).unwrap_or_default().to_string(),
        user,
        device,
    })
}

/// A phone changed something: push it, refresh the desktop UI and peers.
fn changed(app: &Hs, store: &str, entities: &[&str]) {
    app.request_sync();
    if let Some(l) = app.lan() {
        l.notify(entities);
    }
    app.emit("catalog-changed", json!({ "storeId": store, "entities": entities }));
}

/// Orders/bills older than the store's retention aren't shown to store users.
fn retention_min(c: &Connection, cx: &Cx) -> Option<String> {
    if cx.role == "superadmin" {
        return None;
    }
    let days: i64 = c
        .query_row("SELECT COALESCE(data_retention_days, 0) FROM stores WHERE id = ?1", [&cx.store], |r| r.get(0))
        .unwrap_or(0);
    (days > 0)
        .then(|| c.query_row("SELECT date('now', ?1)", [format!("-{days} days")], |r| r.get(0)).ok())
        .flatten()
}

/// A record id from the URL must belong to the desktop's store.
fn owned(c: &Connection, table: &str, id: &str, store: &str, what: &str) -> Result<(), ApiErr> {
    let found: Option<String> = c
        .query_row(&format!("SELECT store_id FROM {table} WHERE id = ?1"), [id], |r| r.get(0))
        .optional()
        .map_err(|e| ApiErr::bad(e.to_string()))?;
    match found {
        Some(s) if s == store => Ok(()),
        _ => Err(ApiErr::not_found(&format!("{what} not found"))),
    }
}

fn hdb<T>(app: &Hs, f: impl FnOnce(&mut Connection) -> Result<T, String>) -> Result<T, String> {
    let db = app.db().ok_or("Local database unavailable")?;
    crate::local_db::catalog::with_conn(db, f)
}

/// Run a bill-issuing write; if no invoice numbers are reserved yet, reserve
/// a block from the cloud through the desktop and retry once.
async fn numbers<T>(app: &Hs, store: &str, f: impl Fn(&mut Connection) -> Result<T, String>) -> Result<T, ApiErr> {
    match hdb(app, &f) {
        Err(e) if e == bills::NO_INVOICE_NUMBERS => {
            let no_numbers = || {
                ApiErr(
                    StatusCode::CONFLICT,
                    "No invoice numbers are reserved on the desktop yet. Connect the desktop to the internet once.".into(),
                    Some("no_invoice_numbers"),
                )
            };
            app.reserve_numbers(store.to_string()).await.map_err(|_| no_numbers())?;
            hdb(app, &f).map_err(|e| if e == bills::NO_INVOICE_NUMBERS { no_numbers() } else { e.into() })
        }
        other => other.map_err(Into::into),
    }
}

// ------------------------------------------------------------ router

pub fn router(app: Hs) -> Router {
    Router::new()
        .route("/api/health", get(|| async { Json(json!({ "status": "ok" })) }))
        .route("/api/local/info", get(info))
        .route("/api/local/pair", post(pair))
        .route("/api/local/ws", get(ws))
        .route("/api/auth/me", get(me))
        .route("/api/auth/logout", post(|| async { Json(json!({ "message": "ok" })) }))
        .route("/api/stores", get(stores))
        .route("/api/stores/switch", post(switch_store))
        .route("/api/tables", get(list_tables))
        .route("/api/tables/sections", get(list_sections))
        .route("/api/categories", get(list_categories))
        .route("/api/items", get(list_items))
        .route("/api/orders", get(list_orders).post(create_order))
        .route("/api/orders/parcel", post(create_parcel))
        .route("/api/orders/{id}", get(get_order).put(update_order))
        .route("/api/orders/{id}/complete", patch(complete_order))
        .route("/api/orders/{id}/cancel", patch(cancel_order))
        .route("/api/orders/{id}/merge", post(merge_orders))
        .route("/api/bills", get(list_bills).post(create_bill))
        .route("/api/bills/next-invoice-no", get(next_invoice_no))
        .route("/api/bills/preview", post(preview_bill))
        .route("/api/bills/queue", get(|| async { Json(json!([])) }).post(queue_bill))
        .route("/api/bills/{id}", get(get_bill))
        .route("/api/gst/meta", get(gst_meta))
        .route("/api/system/stats", get(system_stats))
        .fallback(|| async {
            ApiErr::not_found("Not available when connected to the desktop over the local network")
        })
        .with_state(app)
}

/// Bind (preferred port, else any free one) and serve until the app exits.
pub async fn serve(app: Hs, on_bound: impl FnOnce(u16)) -> Result<(), String> {
    let listener = match tokio::net::TcpListener::bind(("0.0.0.0", PORT)).await {
        Ok(l) => l,
        Err(_) => tokio::net::TcpListener::bind(("0.0.0.0", 0)).await.map_err(|e| e.to_string())?,
    };
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    on_bound(port);
    eprintln!("[lan] serving on port {port}");
    axum::serve(listener, router(app)).await.map_err(|e| e.to_string())
}

// ------------------------------------------------------------ pairing & identity

async fn info(State(app): State<Hs>) -> ApiResult {
    let l = app.lan().ok_or_else(|| ApiErr::not_found("Server not running"))?;
    let ready = desktop(&app);
    ok(json!({
        "serverId": l.server_id,
        "name": app.server_name(),
        "host": l.host,
        "version": env!("CARGO_PKG_VERSION"),
        "ready": ready.is_ok(),
        "message": ready.err().map(|e| e.1),
    }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PairReq {
    device_id: String,
    device_name: Option<String>,
    /// The 6-digit code shown on the desktop (typed or from the QR code).
    code: Option<String>,
}

/// Phones connect without a login: each gets a token the desktop can revoke.
async fn pair(State(app): State<Hs>, Json(req): Json<PairReq>) -> ApiResult {
    desktop(&app)?;
    let id = req.device_id.trim().to_string();
    if id.is_empty() || id.len() > 128 {
        return Err(ApiErr::bad("deviceId is required"));
    }
    let name = req.device_name.unwrap_or_default().trim().chars().take(60).collect::<String>();
    let token = format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple());
    let blocked: Option<i64> = hdb(&app, |c| {
        c.query_row("SELECT blocked FROM lan_devices WHERE id = ?1", [&id], |r| r.get(0)).optional().map_err(|e| e.to_string())
    })?;
    if blocked == Some(1) {
        return Err(ApiErr(StatusCode::FORBIDDEN, "This phone has been blocked on the desktop".into(), Some("lan_blocked")));
    }
    // First connection: the code shown on the desktop proves the phone is
    // in the shop (anyone on the Wi-Fi could otherwise pair).
    let l = app.lan().ok_or_else(|| ApiErr::not_found("Server not running"))?;
    if let Err(r) = l.check_pairing_code(req.code.as_deref().unwrap_or_default()) {
        let status = if r.locked { StatusCode::TOO_MANY_REQUESTS } else { StatusCode::UNAUTHORIZED };
        return Err(ApiErr(status, r.message.into(), Some(r.code)));
    }
    hdb(&app, |c| {
        c.execute(
            "INSERT INTO lan_devices (id, name, token, last_seen) VALUES (?1, ?2, ?3, strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
             ON CONFLICT(id) DO UPDATE SET name = excluded.name, token = excluded.token, last_seen = excluded.last_seen",
            params![id, name, token],
        )
        .map(|_| ())
        .map_err(|e| e.to_string())
    })?;
    app.emit("lan-devices-changed", json!({}));
    ok(json!({ "token": token, "serverId": l.server_id, "name": app.server_name() }))
}

fn store_json(app: &Hs, store: &str) -> Result<Value, ApiErr> {
    hdb(app, |c| business::get_store(c, store))?.ok_or_else(|| ApiErr::not_found("Store not found"))
}

async fn me(State(app): State<Hs>, headers: HeaderMap) -> ApiResult {
    let cx = guard(&app, &headers)?;
    let mut user = cx.user.clone();
    let store = store_json(&app, &cx.store)?;
    user["storeId"] = json!(cx.store);
    user["stores"] = json!([store]);
    ok(user)
}

async fn stores(State(app): State<Hs>, headers: HeaderMap) -> ApiResult {
    let cx = guard(&app, &headers)?;
    ok(json!([store_json(&app, &cx.store)?]))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SwitchReq {
    store_id: String,
}

async fn switch_store(State(app): State<Hs>, headers: HeaderMap, Json(req): Json<SwitchReq>) -> ApiResult {
    let cx = guard(&app, &headers)?;
    if req.store_id != cx.store {
        return Err(ApiErr::bad("Only the store open on the desktop is available on the local network"));
    }
    ok(json!({ "store": store_json(&app, &cx.store)? }))
}

// ------------------------------------------------------------ realtime

#[derive(Deserialize)]
struct WsQuery {
    token: Option<String>,
}

async fn ws(State(app): State<Hs>, Query(q): Query<WsQuery>, headers: HeaderMap, up: WebSocketUpgrade) -> ApiResult {
    let device = device_for(&app, q.token.or_else(|| bearer(&headers)))?;
    let l = app.lan().ok_or_else(|| ApiErr::not_found("Server not running"))?;
    let rx = l.events.subscribe();
    let name = app.server_name();
    Ok(up.on_upgrade(move |socket| run_ws(socket, rx, device, name)))
}

/// Push change events to one phone until it disconnects or is revoked.
async fn run_ws(mut socket: WebSocket, mut rx: tokio::sync::broadcast::Receiver<String>, device: String, name: String) {
    let hello = json!({ "type": "hello", "name": name }).to_string();
    if socket.send(Message::Text(hello.into())).await.is_err() {
        return;
    }
    let mut ping = tokio::time::interval(std::time::Duration::from_secs(20));
    loop {
        tokio::select! {
            ev = rx.recv() => match ev {
                Ok(msg) => {
                    let v: Value = serde_json::from_str(&msg).unwrap_or_default();
                    let kind = v.get("type").and_then(Value::as_str).unwrap_or_default();
                    let for_me = v.get("deviceId").and_then(Value::as_str).is_none_or(|d| d == device);
                    if kind == "revoked" && !for_me {
                        continue;
                    }
                    if socket.send(Message::Text(msg.into())).await.is_err() {
                        return;
                    }
                    if kind == "revoked" || kind == "disabled" {
                        let _ = socket.send(Message::Close(None)).await;
                        return;
                    }
                }
                // Fell behind: ask the phone to reload everything.
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                    let all = json!({ "type": "changed", "entities": [] }).to_string();
                    if socket.send(Message::Text(all.into())).await.is_err() {
                        return;
                    }
                }
                Err(_) => return,
            },
            _ = ping.tick() => {
                if socket.send(Message::Ping(Vec::new().into())).await.is_err() {
                    return;
                }
            }
            incoming = socket.recv() => match incoming {
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => return,
                _ => {}
            },
        }
    }
}

// ------------------------------------------------------------ catalog & tables

async fn list_tables(State(app): State<Hs>, headers: HeaderMap) -> ApiResult {
    let cx = guard(&app, &headers)?;
    ok(hdb(&app, |c| tables::list_tables(c, &cx.store))?)
}

async fn list_sections(State(app): State<Hs>, headers: HeaderMap) -> ApiResult {
    let cx = guard(&app, &headers)?;
    ok(hdb(&app, |c| tables::list_sections(c, &cx.store))?)
}

async fn list_categories(State(app): State<Hs>, headers: HeaderMap) -> ApiResult {
    let cx = guard(&app, &headers)?;
    ok(hdb(&app, |c| catalog::list_categories(c, &cx.store).map_err(|e| e.to_string()))?)
}

async fn list_items(State(app): State<Hs>, headers: HeaderMap) -> ApiResult {
    let cx = guard(&app, &headers)?;
    ok(hdb(&app, |c| catalog::list_items(c, &cx.store).map_err(|e| e.to_string()))?)
}

async fn gst_meta() -> ApiResult {
    use crate::local_db::gst::STATES;
    let states: Vec<Value> = STATES.iter().map(|s| json!({ "code": s.0, "name": s.1, "utgst": s.2 })).collect();
    ok(json!({
        "states": states,
        "rates": [0, 0.25, 3, 5, 12, 18, 28, 40],
        "taxCategories": ["taxable", "nil_rated", "exempt", "non_gst"],
        "registrationTypes": ["regular", "composition", "unregistered"],
        "orderSources": [
            { "id": "pos", "label": "Counter / POS" },
            { "id": "swiggy", "label": "Swiggy" },
            { "id": "zomato", "label": "Zomato" },
            { "id": "other_eco", "label": "Other e-commerce" },
        ],
    }))
}

/// GET /system/stats for the desktop's store (statistics screen). Same roles
/// and retention rule as the cloud; there's no user count — user accounts
/// live in the cloud only.
async fn system_stats(State(app): State<Hs>, headers: HeaderMap) -> ApiResult {
    let cx = guard(&app, &headers)?;
    if !matches!(cx.role.as_str(), "superadmin" | "business_owner" | "business_admin") {
        return Err(ApiErr(StatusCode::FORBIDDEN, "Access denied".into(), None));
    }
    ok(hdb(&app, |c| {
        let min = retention_min(c, &cx);
        let count = |sql: &str, with_min: bool| -> Result<i64, String> {
            let r = if with_min {
                c.query_row(sql, params![cx.store, min.clone().unwrap_or_default()], |r| r.get(0))
            } else {
                c.query_row(sql, params![cx.store], |r| r.get(0))
            };
            r.map_err(|e| e.to_string())
        };
        Ok(json!({
            "stores": 1,
            "categories": count("SELECT COUNT(*) FROM categories WHERE store_id = ?1 AND COALESCE(is_active, 1) = 1", false)?,
            "items": count("SELECT COUNT(*) FROM items WHERE store_id = ?1 AND COALESCE(is_active, 1) = 1", false)?,
            "tables": count("SELECT COUNT(*) FROM tables WHERE store_id = ?1 AND COALESCE(is_active, 1) = 1", false)?,
            "orders": count("SELECT COUNT(*) FROM orders WHERE store_id = ?1 AND COALESCE(created_at, '') >= ?2", true)?,
            "bills": count("SELECT COUNT(*) FROM bills WHERE store_id = ?1 AND COALESCE(generated_at, '') >= ?2", true)?,
        }))
    })?)
}

// ------------------------------------------------------------ orders

#[derive(Deserialize, Default)]
struct ListQuery {
    status: Option<String>,
    from: Option<String>,
    to: Option<String>,
    limit: Option<i64>,
    sort: Option<String>,
}

async fn list_orders(State(app): State<Hs>, headers: HeaderMap, Query(q): Query<ListQuery>) -> ApiResult {
    let cx = guard(&app, &headers)?;
    ok(hdb(&app, |c| {
        let query = OrderQuery { status: q.status, from: q.from, to: q.to, limit: q.limit, sort: q.sort, min_date: retention_min(c, &cx) };
        orders::list_orders(c, &cx.store, &query)
    })?)
}

async fn get_order(State(app): State<Hs>, headers: HeaderMap, Path(id): Path<String>) -> ApiResult {
    let cx = guard(&app, &headers)?;
    hdb(&app, |c| {
        owned(c, "orders", &id, &cx.store, "Order").map_err(|e| e.1)?;
        orders::get_order(c, &id).map_err(|e| e.to_string())
    })?
    .map(|o| Json(o).into_response())
    .ok_or_else(|| ApiErr::not_found("Order not found"))
}

async fn create_order(State(app): State<Hs>, headers: HeaderMap, Json(input): Json<OrderInput>) -> ApiResult {
    let cx = guard(&app, &headers)?;
    let order = hdb(&app, |c| orders::create_order(c, &cx.store, &cx.user_id, input))?;
    changed(&app, &cx.store, &["order", "table"]);
    Ok((StatusCode::CREATED, Json(order)).into_response())
}

async fn create_parcel(State(app): State<Hs>, headers: HeaderMap, Json(payload): Json<OrderAndBill>) -> ApiResult {
    let cx = guard(&app, &headers)?;
    let bill = payload.bill_options();
    let out = numbers(&app, &cx.store, |c| {
        bills::order_bill_complete(c, &cx.store, &cx.user_id, payload.order.clone(), bill.clone(), true)
    })
    .await?;
    changed(&app, &cx.store, &["order", "bill"]);
    Ok((StatusCode::CREATED, Json(out)).into_response())
}

async fn update_order(State(app): State<Hs>, headers: HeaderMap, Path(id): Path<String>, Json(patch): Json<Value>) -> ApiResult {
    let cx = guard(&app, &headers)?;
    let order = hdb(&app, |c| {
        owned(c, "orders", &id, &cx.store, "Order").map_err(|e| e.1)?;
        orders::update_order(c, &id, &cx.user_id, &patch)
    })?;
    changed(&app, &cx.store, &["order", "table"]);
    ok(order)
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct CompleteReq {
    payment_method: Option<String>,
    reason: Option<String>,
    merge_order_id: Option<String>,
}

async fn complete_order(State(app): State<Hs>, headers: HeaderMap, Path(id): Path<String>, body: Option<Json<CompleteReq>>) -> ApiResult {
    let cx = guard(&app, &headers)?;
    let req = body.map(|b| b.0).unwrap_or_default();
    let order = hdb(&app, |c| {
        owned(c, "orders", &id, &cx.store, "Order").map_err(|e| e.1)?;
        orders::complete_order(c, &id, req.payment_method.as_deref().unwrap_or_default(), &cx.user_id)
    })?;
    changed(&app, &cx.store, &["order", "table"]);
    ok(order)
}

async fn cancel_order(State(app): State<Hs>, headers: HeaderMap, Path(id): Path<String>, body: Option<Json<CompleteReq>>) -> ApiResult {
    let cx = guard(&app, &headers)?;
    let req = body.map(|b| b.0).unwrap_or_default();
    let order = hdb(&app, |c| {
        owned(c, "orders", &id, &cx.store, "Order").map_err(|e| e.1)?;
        orders::cancel_order(c, &id, &cx.user_id, req.reason.as_deref().unwrap_or_default())
    })?;
    changed(&app, &cx.store, &["order", "table"]);
    ok(order)
}

async fn merge_orders(State(app): State<Hs>, headers: HeaderMap, Path(id): Path<String>, Json(req): Json<CompleteReq>) -> ApiResult {
    let cx = guard(&app, &headers)?;
    let other = req.merge_order_id.ok_or_else(|| ApiErr::bad("mergeOrderId is required"))?;
    let order = hdb(&app, |c| {
        owned(c, "orders", &id, &cx.store, "Order").map_err(|e| e.1)?;
        owned(c, "orders", &other, &cx.store, "Order").map_err(|e| e.1)?;
        orders::merge_orders(c, &id, &other, &cx.user_id)
    })?;
    changed(&app, &cx.store, &["order", "table"]);
    ok(order)
}

// ------------------------------------------------------------ bills

async fn list_bills(State(app): State<Hs>, headers: HeaderMap, Query(q): Query<ListQuery>) -> ApiResult {
    let cx = guard(&app, &headers)?;
    ok(hdb(&app, |c| {
        let query = BillQuery { from: q.from, to: q.to, limit: q.limit, min_date: retention_min(c, &cx) };
        bills::list_bills(c, &cx.store, &query)
    })?)
}

async fn get_bill(State(app): State<Hs>, headers: HeaderMap, Path(id): Path<String>) -> ApiResult {
    let cx = guard(&app, &headers)?;
    hdb(&app, |c| {
        owned(c, "bills", &id, &cx.store, "Bill").map_err(|e| e.1)?;
        bills::get_bill(c, &id).map_err(|e| e.to_string())
    })?
    .map(|b| Json(b).into_response())
    .ok_or_else(|| ApiErr::not_found("Bill not found"))
}

async fn next_invoice_no(State(app): State<Hs>, headers: HeaderMap) -> ApiResult {
    let cx = guard(&app, &headers)?;
    let peek = |app: &Hs| hdb(app, |c| bills::peek_invoice_no(c, &cx.store).map_err(|e| e.to_string()));
    let mut no = peek(&app)?;
    if no.is_none() && app.reserve_numbers(cx.store.clone()).await.is_ok() {
        no = peek(&app)?;
    }
    match no {
        Some(n) => ok(json!({ "invoiceNo": n })),
        None => Err(ApiErr(
            StatusCode::CONFLICT,
            "No invoice numbers are reserved on the desktop yet. Connect the desktop to the internet once.".into(),
            None,
        )),
    }
}

async fn preview_bill(State(app): State<Hs>, headers: HeaderMap, Json(req): Json<PreviewRequest>) -> ApiResult {
    let cx = guard(&app, &headers)?;
    ok(hdb(&app, |c| bills::preview(c, &cx.store, &req).map(|r| json!(r)))?)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BillReq {
    order_id: String,
    #[serde(flatten)]
    options: BillOptions,
}

async fn issue(app: &Hs, cx: &Cx, req: BillReq) -> Result<Value, ApiErr> {
    hdb(app, |c| owned(c, "orders", &req.order_id, &cx.store, "Order").map_err(|e| e.1))?;
    let bill = numbers(app, &cx.store, |c| {
        bills::create_bill(c, &cx.store, &cx.user_id, &req.order_id, req.options.clone())
    })
    .await?;
    changed(app, &cx.store, &["bill", "order"]);
    Ok(bill)
}

async fn create_bill(State(app): State<Hs>, headers: HeaderMap, Json(req): Json<BillReq>) -> ApiResult {
    let cx = guard(&app, &headers)?;
    let bill = issue(&app, &cx, req).await?;
    Ok((StatusCode::CREATED, Json(bill)).into_response())
}

/// Remote billing: issue the bill here and print it on this desktop.
async fn queue_bill(State(app): State<Hs>, headers: HeaderMap, Json(req): Json<BillReq>) -> ApiResult {
    let cx = guard(&app, &headers)?;
    let bill = issue(&app, &cx, req).await?;
    let device: Option<String> = hdb(&app, |c| {
        c.query_row("SELECT name FROM lan_devices WHERE id = ?1", [&cx.device], |r| r.get(0)).optional().map_err(|e| e.to_string())
    })?;
    app.emit("lan-bill-print", json!({ "bill": bill, "deviceName": device }));
    ok(json!({ "message": "Bill queued", "queueId": bill.get("id") }))
}

