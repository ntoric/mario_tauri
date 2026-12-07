//! End-to-end tests of the local-network server: a real HTTP/WebSocket
//! server on a loopback port, over a seeded local DB, called the way the
//! mobile app calls it.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::StreamExt;
use serde_json::{json, Value};

use super::*;
use crate::local_db::{bills, open_at};

struct TestHost {
    lan: Arc<Lan>,
    db: LocalDb,
    emitted: Mutex<Vec<(String, Value)>>,
    reserve_ok: bool,
}

impl Host for TestHost {
    fn lan(&self) -> Option<Arc<Lan>> {
        Some(self.lan.clone())
    }
    fn db(&self) -> Option<&LocalDb> {
        Some(&self.db)
    }
    fn emit(&self, event: &str, payload: Value) {
        self.emitted.lock().unwrap().push((event.into(), payload));
    }
    fn request_sync(&self) {}
    fn reserve_numbers(&self, store_id: String) -> BoxFut<Result<(), String>> {
        // Stands in for reserving a block from the cloud.
        let r = if self.reserve_ok {
            let fy = crate::local_db::gst::fy_code(crate::local_db::gst::now_unix());
            with_conn(&self.db, |c| {
                bills::add_block(c, &store_id, &json!({"id": "blk", "fy": fy, "prefix": "INV", "startSeq": 1, "endSeq": 100}))
                    .map_err(|e| e.to_string())
            })
        } else {
            Err("offline".into())
        };
        Box::pin(async move { r })
    }
}

impl TestHost {
    fn events(&self, name: &str) -> Vec<Value> {
        self.emitted.lock().unwrap().iter().filter(|(n, _)| n == name).map(|(_, v)| v.clone()).collect()
    }
    fn set_ctx(&self, store: Option<&str>, signed_in: bool) {
        let mut c = self.lan.ctx.lock().unwrap();
        c.store_id = store.map(String::from);
        c.signed_in = signed_in;
    }
}

fn host(reserve_ok: bool) -> Arc<TestHost> {
    let p = std::env::temp_dir().join(format!("mario_lan_{}_{}.db", std::process::id(), uuid::Uuid::new_v4()));
    let db = open_at(&p).unwrap();
    with_conn(&db, |c| {
        c.execute_batch(
            "INSERT INTO stores (id, name, branch, tax_enabled, gst_registration_type, state_code, gstin, prices_include_tax, default_sac_code, invoice_prefix, remote_billing_enabled)
               VALUES ('s1', 'Mario Juicy', 'MG Road', 1, 'regular', '29', '29ABCDE1234F1Z5', 0, '996331', 'INV', 1),
                      ('s2', 'Other', '', 0, 'regular', '', '', 0, '996331', 'INV', 0);
             INSERT INTO categories (id, store_id, name) VALUES ('c1', 's1', 'Drinks');
             INSERT INTO items (id, store_id, category_id, name, price, tax_percent, tax_category, hsn_code)
               VALUES ('i1', 's1', 'c1', 'Lemonade', 100, 5, 'taxable', '');
             INSERT INTO tables (id, store_id, number, name, seats, is_active) VALUES ('t7', 's1', 7, '7A', 4, 1), ('t8', 's1', 8, NULL, 2, 1);
             INSERT INTO table_sections (id, store_id, name, is_default) VALUES ('sec1', 's1', 'Hall', 1);
             INSERT INTO orders (id, store_id, table_number, status) VALUES ('o-other', 's2', 1, 'active');
             INSERT INTO app_meta (key, value) VALUES ('auth_user', '{\"id\":\"u1\",\"username\":\"owner\",\"name\":\"Owner\",\"role\":\"business_owner\"}');",
        )
        .map_err(|e| e.to_string())
    })
    .unwrap();
    let lan = Arc::new(Lan::new("srv-1".into(), "Front-Counter".into(), true));
    let h = Arc::new(TestHost { lan, db, emitted: Mutex::new(Vec::new()), reserve_ok });
    h.set_ctx(Some("s1"), true);
    h
}

async fn serve(h: Arc<TestHost>) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let hs: Hs = h;
    tokio::spawn(async move { axum::serve(listener, server::router(hs)).await.unwrap() });
    format!("127.0.0.1:{port}")
}

struct Client {
    base: String,
    http: reqwest::Client,
    token: Option<String>,
}

impl Client {
    async fn call(&self, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
        let url = format!("http://{}/api{}", self.base, path);
        let mut rq = self.http.request(method.parse().unwrap(), url);
        if let Some(t) = &self.token {
            rq = rq.bearer_auth(t);
        }
        if let Some(b) = body {
            rq = rq.json(&b);
        }
        let res = rq.send().await.unwrap();
        let status = res.status().as_u16();
        (status, res.json().await.unwrap_or(Value::Null))
    }
    async fn get(&self, path: &str) -> (u16, Value) {
        self.call("GET", path, None).await
    }
}

/// Next text message from the socket, skipping pings (2s timeout).
async fn next_msg<S>(ws: &mut S) -> Value
where
    S: futures_util::Stream<Item = Result<tokio_tungstenite::tungstenite::Message, tokio_tungstenite::tungstenite::Error>> + Unpin,
{
    loop {
        let msg = tokio::time::timeout(Duration::from_secs(2), ws.next()).await.expect("ws message").unwrap().unwrap();
        if let tokio_tungstenite::tungstenite::Message::Text(t) = msg {
            return serde_json::from_str(t.as_str()).unwrap();
        }
    }
}

#[tokio::test]
async fn phone_pairs_without_login_and_runs_the_full_order_flow() {
    let h = host(true);
    let base = serve(h.clone()).await;
    let mut cl = Client { base: base.clone(), http: reqwest::Client::new(), token: None };

    // Discovery info is public; the name is the store's, not an IP.
    let (st, info) = cl.get("/local/info").await;
    assert_eq!((st, info["name"].as_str(), info["ready"].as_bool()), (200, Some("Mario Juicy - MG Road"), Some(true)));
    assert_eq!(cl.get("/health").await.0, 200);

    // Not paired yet.
    let (st, err) = cl.get("/tables").await;
    assert_eq!((st, err["code"].as_str()), (401, Some("lan_unpaired")));

    // Pair: no username/password, but the code shown on the desktop.
    let (st, e) = cl.call("POST", "/local/pair", Some(json!({"deviceId": "ph1", "deviceName": "Asha's phone"}))).await;
    assert_eq!((st, e["code"].as_str()), (401, Some("pairing_code_required")));
    let (code, ttl) = h.lan.pairing_code();
    assert_eq!(code.len(), 6);
    assert!(ttl > 500 && ttl <= 600, "valid for 10 minutes");
    let wrong = if code == "000000" { "111111" } else { "000000" };
    let (st, e) = cl.call("POST", "/local/pair", Some(json!({"deviceId": "ph1", "code": wrong}))).await;
    assert_eq!((st, e["code"].as_str()), (401, Some("pairing_code_invalid")));
    let (st, p) = cl.call("POST", "/local/pair", Some(json!({"deviceId": "ph1", "deviceName": "Asha's phone", "code": code}))).await;
    assert_eq!(st, 200, "{p}");
    cl.token = p["token"].as_str().map(String::from);
    // Single use: the code changes once a phone has paired with it.
    assert_ne!(h.lan.pairing_code().0, code);
    let (st, _) = cl.call("POST", "/local/pair", Some(json!({"deviceId": "intruder", "code": code}))).await;
    assert_eq!(st, 401, "a used code can't pair another phone");
    assert!(h.events("lan-devices-changed").len() == 1);

    // Acts as the desktop's user and store.
    let (_, me) = cl.get("/auth/me").await;
    assert_eq!((me["role"].as_str(), me["storeId"].as_str(), me["stores"][0]["name"].as_str()), (Some("business_owner"), Some("s1"), Some("Mario Juicy")));
    assert_eq!(me["stores"][0]["remoteBillingEnabled"], json!(true));
    let (st, _) = cl.call("POST", "/stores/switch", Some(json!({"storeId": "s2"}))).await;
    assert_eq!(st, 400, "only the desktop's store");

    let (_, tables) = cl.get("/tables?storeId=s1").await;
    assert_eq!(tables.as_array().unwrap().len(), 2);
    let (_, sections) = cl.get("/tables/sections?storeId=s1").await;
    assert_eq!(sections[0]["isDefault"], json!(true));
    let (_, items) = cl.get("/items?storeId=s1").await;
    assert_eq!((items[0]["name"].as_str(), items[0]["price"].as_f64()), (Some("Lemonade"), Some(100.0)));
    assert_eq!(cl.get("/categories?storeId=s1").await.1[0]["name"], json!("Drinks"));
    assert_eq!(cl.get("/gst/meta").await.1["states"].as_array().map(|s| s.len() > 30), Some(true));

    // Realtime channel.
    let token = cl.token.clone().unwrap();
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{base}/api/local/ws?token={token}")).await.unwrap();
    assert_eq!(next_msg(&mut ws).await["type"], json!("hello"));

    // Dine-in order, the way the app sends it.
    let (st, order) = cl
        .call(
            "POST",
            "/orders",
            Some(json!({"tableId": "t7", "tableNumber": 7, "tableName": "7A", "storeId": "s1", "totalAmount": 200, "taxAmount": 10, "discountAmount": 0,
                        "items": [{"itemId": "i1", "quantity": 2, "item": {"id": "i1", "name": "Lemonade"}}]})),
        )
        .await;
    assert_eq!(st, 201, "{order}");
    let oid = order["id"].as_str().unwrap().to_string();
    let ev = next_msg(&mut ws).await;
    assert_eq!((ev["type"].as_str(), ev["entities"][0].as_str()), (Some("changed"), Some("order")));
    assert!(!h.events("catalog-changed").is_empty(), "desktop UI refreshes too");

    let (_, active) = cl.get("/orders?storeId=s1&status=active").await;
    assert_eq!(active.as_array().unwrap().iter().filter(|o| o["storeId"] == "s1").count(), 1);
    assert!(active.as_array().unwrap().iter().all(|o| o["id"] != "o-other"), "other store hidden");

    // Move to another table (PUT, app payload).
    let (st, moved) = cl
        .call("PUT", &format!("/orders/{oid}"), Some(json!({"tableId": "t8", "tableNumber": 8, "items": [{"itemId": "i1", "quantity": 3}], "totalAmount": 300, "taxAmount": 15})))
        .await;
    assert_eq!((st, moved["tableNumber"].as_i64()), (200, Some(8)), "{moved}");

    // Preview, then bill: no numbers reserved yet -> reserved through the desktop.
    let (_, pv) = cl.call("POST", "/bills/preview", Some(json!({"orderId": oid}))).await;
    assert_eq!(pv["total"].as_f64(), Some(315.0), "{pv}");
    let (st, bill) = cl.call("POST", "/bills", Some(json!({"orderId": oid, "storeId": "s1", "paymentMethod": "cash", "customerName": "Ravi"}))).await;
    assert_eq!(st, 201, "{bill}");
    assert!(bill["invoiceNo"].as_str().unwrap().starts_with("INV"), "{bill}");
    let (st, _) = cl.call("PATCH", &format!("/orders/{oid}/complete"), Some(json!({"paymentMethod": "cash"}))).await;
    assert_eq!(st, 200);
    let (_, fetched) = cl.get(&format!("/bills/{}", bill["id"].as_str().unwrap())).await;
    assert_eq!(fetched["invoiceNo"], bill["invoiceNo"]);
    assert_eq!(cl.get("/bills/next-invoice-no?storeId=s1").await.0, 200);

    // Parcel (order + bill + complete in one call).
    let (st, parcel) = cl
        .call("POST", "/orders/parcel", Some(json!({"storeId": "s1", "items": [{"itemId": "i1", "quantity": 1}], "paymentMethod": "upi", "customerName": "Walk-in Customer", "orderSource": "pos"})))
        .await;
    assert_eq!(st, 201, "{parcel}");
    let parcel_order = parcel.get("order").cloned().unwrap_or(parcel.clone());
    assert_eq!(parcel_order["status"], json!("completed"), "{parcel}");

    // Remote billing: issued here, printed by the desktop UI.
    let (_, o2) = cl.call("POST", "/orders", Some(json!({"tableId": "t7", "tableNumber": 7, "items": [{"itemId": "i1", "quantity": 1}]}))).await;
    let (st, q) = cl.call("POST", "/bills/queue", Some(json!({"orderId": o2["id"], "storeId": "s1", "paymentMethod": "card"}))).await;
    assert_eq!(st, 200, "{q}");
    let prints = h.events("lan-bill-print");
    assert_eq!((prints.len(), prints[0]["deviceName"].as_str()), (1, Some("Asha's phone")));
    assert!(prints[0]["bill"]["invoiceNo"].is_string());

    let (_, all_bills) = cl.get("/bills?storeId=s1").await;
    assert_eq!(all_bills.as_array().unwrap().len(), 3);
    let (_, history) = cl.get("/orders?storeId=s1&sort=paid&from=2020-01-01T00:00:00.000Z").await;
    assert!(history.as_array().unwrap().len() >= 3);

    // Statistics screen summary, from the desktop.
    let (st, stats) = cl.get("/system/stats").await;
    assert_eq!(st, 200, "{stats}");
    assert_eq!((stats["tables"].as_i64(), stats["items"].as_i64(), stats["categories"].as_i64()), (Some(2), Some(1), Some(1)));
    assert_eq!((stats["orders"].as_i64(), stats["bills"].as_i64()), (Some(3), Some(3)), "this store only");
    assert!(stats.get("users").is_none(), "user accounts live in the cloud");

    // Records of another store are not reachable.
    assert_eq!(cl.call("PATCH", "/orders/o-other/cancel", Some(json!({}))).await.0, 404);
    // Cloud-only features answer clearly.
    let (st, e) = cl.get("/users").await;
    assert_eq!((st, e["error"].as_str().map(|m| m.contains("local network"))), (404, Some(true)));
}

#[tokio::test]
async fn blocked_phones_and_signed_out_desktop_are_refused() {
    let h = host(false);
    let base = serve(h.clone()).await;
    let mut cl = Client { base: base.clone(), http: reqwest::Client::new(), token: None };
    // Guessing codes: after 5 wrong tries the code is replaced and pairing pauses.
    let code = h.lan.pairing_code().0;
    let wrong = |i: u32| format!("{:06}", (code.parse::<u32>().unwrap() + 1 + i) % 1_000_000);
    for i in 0..4 {
        let (st, _) = cl.call("POST", "/local/pair", Some(json!({"deviceId": "guesser", "code": wrong(i)}))).await;
        assert_eq!(st, 401);
    }
    let (st, e) = cl.call("POST", "/local/pair", Some(json!({"deviceId": "guesser", "code": wrong(4)}))).await;
    assert_eq!((st, e["code"].as_str()), (429, Some("pairing_locked")));
    let fresh = h.lan.pairing_code().0;
    assert_ne!(fresh, code, "code replaced");
    let (st, _) = cl.call("POST", "/local/pair", Some(json!({"deviceId": "guesser", "code": fresh}))).await;
    assert_eq!(st, 429, "even the right code waits out the pause");
    h.lan.new_pairing_code(); // desktop: "New code" lifts the pause

    let code = h.lan.pairing_code().0;
    let (_, p) = cl.call("POST", "/local/pair", Some(json!({"deviceId": "ph2", "deviceName": "Kitchen", "code": code}))).await;
    cl.token = p["token"].as_str().map(String::from);
    let token = cl.token.clone().unwrap();
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{base}/api/local/ws?token={token}")).await.unwrap();
    next_msg(&mut ws).await; // hello

    // No invoice numbers and the cloud unreachable: clear message.
    let (_, o) = cl.call("POST", "/orders", Some(json!({"tableId": "t7", "tableNumber": 7, "items": [{"itemId": "i1", "quantity": 1}]}))).await;
    let (st, e) = cl.call("POST", "/bills", Some(json!({"orderId": o["id"], "paymentMethod": "cash"}))).await;
    assert_eq!((st, e["code"].as_str()), (409, Some("no_invoice_numbers")));
    next_msg(&mut ws).await; // order changed

    // Desktop signs out: phones are told and refused.
    h.set_ctx(Some("s1"), false);
    let (st, e) = cl.get("/tables").await;
    assert_eq!((st, e["code"].as_str()), (503, Some("desktop_signed_out")));
    let (_, info) = cl.get("/local/info").await;
    assert_eq!(info["ready"], json!(false));
    h.set_ctx(Some("s1"), true);

    // Blocking cuts the live connection and further requests.
    with_conn(&h.db, |c| c.execute("UPDATE lan_devices SET blocked = 1 WHERE id = 'ph2'", []).map_err(|e| e.to_string())).unwrap();
    let _ = h.lan.events.send(json!({"type": "revoked", "deviceId": "ph2"}).to_string());
    assert_eq!(next_msg(&mut ws).await["type"], json!("revoked"));
    let (st, e) = cl.get("/tables").await;
    assert_eq!((st, e["code"].as_str()), (403, Some("lan_blocked")));
    let (st, _) = cl.call("POST", "/local/pair", Some(json!({"deviceId": "ph2", "code": h.lan.pairing_code().0}))).await;
    assert_eq!(st, 403, "a blocked phone can't re-pair");

    // Another phone's revoke doesn't affect this one.
    let mut other = Client { base: base.clone(), http: reqwest::Client::new(), token: None };
    let (_, p) = other.call("POST", "/local/pair", Some(json!({"deviceId": "ph3", "code": h.lan.pairing_code().0}))).await;
    other.token = p["token"].as_str().map(String::from);
    let (mut ws3, _) = tokio_tungstenite::connect_async(format!("ws://{base}/api/local/ws?token={}", other.token.clone().unwrap())).await.unwrap();
    next_msg(&mut ws3).await;
    let _ = h.lan.events.send(json!({"type": "revoked", "deviceId": "ph2"}).to_string());
    h.lan.notify(&["item"]);
    assert_eq!(next_msg(&mut ws3).await["entities"][0], json!("item"));

    // Turning mobile connections off on the desktop.
    h.lan.ctx.lock().unwrap().enabled = false;
    let (st, e) = other.get("/tables").await;
    assert_eq!((st, e["code"].as_str()), (503, Some("lan_disabled")));
}

/// Not a unit test: serves a seeded desktop for the mobile app's
/// integration test (`mario_app/test/local_mode_test.dart`).
/// Run: `LAN_TEST_SECS=90 cargo test --lib lan::tests::dev_server -- --ignored --nocapture`
#[tokio::test]
#[ignore]
async fn dev_server() {
    let h = host(true);
    // Fixed code for the mobile integration test.
    h.lan.set_pairing_code("123456");
    // Real mDNS announcement (as the app does) + UDP responder.
    h.lan.advert.lock().unwrap().update(&h.lan, Some(("Mario Juicy - MG Road".into(), 47890)));
    let listener = tokio::net::TcpListener::bind("0.0.0.0:47890").await.unwrap();
    let hs: Hs = h.clone();
    tokio::spawn(async move { axum::serve(listener, server::router(hs)).await.unwrap() });
    tokio::spawn(discovery::udp_responder(h.lan.clone(), 47801));
    eprintln!("LAN dev server on :47890 (UDP discovery :47801)");
    let secs = std::env::var("LAN_TEST_SECS").ok().and_then(|s| s.parse().ok()).unwrap_or(60);
    tokio::time::sleep(Duration::from_secs(secs)).await;
}

/// Not a unit test: browses the LAN for Mario desktops via mDNS (run while
/// `dev_server` or the app is running).
/// Run: `cargo test --lib lan::tests::mdns_browse -- --ignored --nocapture`
#[test]
#[ignore]
fn mdns_browse() {
    let d = mdns_sd::ServiceDaemon::new().unwrap();
    let rx = d.browse(SERVICE_TYPE).unwrap();
    let end = std::time::Instant::now() + Duration::from_secs(6);
    let mut found = Vec::new();
    while let Ok(ev) = rx.recv_timeout(end.saturating_duration_since(std::time::Instant::now())) {
        if let mdns_sd::ServiceEvent::ServiceResolved(info) = ev {
            let line = format!(
                "{} | id={:?} name={:?} port={} addrs={:?}",
                info.get_fullname(),
                info.get_property_val_str("id"),
                info.get_property_val_str("name"),
                info.get_port(),
                info.get_addresses()
            );
            eprintln!("FOUND {line}");
            found.push(line);
        }
    }
    assert!(!found.is_empty(), "no Mario desktop announced on the LAN");
}

#[test]
fn pair_link_carries_address_and_code() {
    let uri = pair_uri("srv-1", "Mario Juicy - MG Road", "192.168.1.20", 47800, "042137");
    assert_eq!(
        uri,
        "mario-pos://pair?v=1&id=srv-1&name=Mario%20Juicy%20-%20MG%20Road&host=192.168.1.20&port=47800&code=042137"
    );
    let svg = qr_svg(&uri).unwrap();
    assert!(svg.starts_with("<?xml") && svg.contains("<svg"));
}
