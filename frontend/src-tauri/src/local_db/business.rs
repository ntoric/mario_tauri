//! Native business details & settings (the `stores` row): name, contact,
//! tax/GST, invoice numbering prefixes, printer and billing options.
//!
//! An edit is validated with the cloud's rules (`BuildStoreUpdates` in
//! `backend/internal/repository/store_update.go`): superadmin-only keys are
//! dropped for other roles, GST fields are normalised and checked. Only the
//! fields whose value actually changes are written and queued, so an edit
//! made here and another made on the web to different fields both survive.
//! The logo is uploaded to the cloud directly (it isn't edited offline).

use rusqlite::types::Value as Sql;
use rusqlite::{params_from_iter, Connection, OptionalExtension};
use serde_json::{json, Map, Value};
use tauri::{AppHandle, State};

use super::catalog::{enqueue, with_conn, write};
use super::gst;
use super::orders::now_ms;
use super::LocalDb;

pub const E_STORE: &str = "store";

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Text,
    Bool,
    Real,
    Int,
}

/// (JSON key, column, kind, editable). Mirrors the cloud's storeKeyMapping;
/// read-only fields are only returned.
const FIELDS: &[(&str, &str, Kind, bool)] = &[
    ("name", "name", Kind::Text, true),
    ("branch", "branch", Kind::Text, true),
    ("location", "location", Kind::Text, true),
    ("gstin", "gstin", Kind::Text, true),
    ("fssaiNo", "fssai_no", Kind::Text, true),
    ("phone", "phone", Kind::Text, true),
    ("secondaryPhone", "secondary_phone", Kind::Text, true),
    ("printerName", "printer_name", Kind::Text, true),
    ("printerVendorId", "printer_vendor_id", Kind::Text, true),
    ("printerProductId", "printer_product_id", Kind::Text, true),
    ("invoiceSize", "invoice_size", Kind::Text, true),
    ("kotPrintEnabled", "kot_print_enabled", Kind::Bool, true),
    ("remoteBillingEnabled", "remote_billing_enabled", Kind::Bool, true),
    ("remotePrinterDeviceId", "remote_printer_device_id", Kind::Text, true),
    ("isActive", "is_active", Kind::Bool, true),
    ("themeColor", "theme_color", Kind::Text, true),
    ("taxEnabled", "tax_enabled", Kind::Bool, true),
    ("defaultTaxPercent", "default_tax_percent", Kind::Real, true),
    ("gstRegistrationType", "gst_registration_type", Kind::Text, true),
    ("stateCode", "state_code", Kind::Text, true),
    ("pricesIncludeTax", "prices_include_tax", Kind::Bool, true),
    ("invoicePrefix", "invoice_prefix", Kind::Text, true),
    ("creditNotePrefix", "credit_note_prefix", Kind::Text, true),
    ("defaultSacCode", "default_sac_code", Kind::Text, true),
    ("swiggyGstin", "swiggy_gstin", Kind::Text, true),
    ("zomatoGstin", "zomato_gstin", Kind::Text, true),
    ("otherEcoGstin", "other_eco_gstin", Kind::Text, true),
    ("dataRetentionDays", "data_retention_days", Kind::Int, true),
    ("myPlanEnabled", "my_plan_enabled", Kind::Bool, true),
    ("logoUrl", "logo_url", Kind::Text, false),
    ("appVersion", "app_version", Kind::Text, false),
    ("appVersionSeenAt", "app_version_seen_at", Kind::Text, false),
    ("createdAt", "created_at", Kind::Text, false),
];

const GST_KEYS: &[&str] = &[
    "gstin", "gstRegistrationType", "stateCode", "invoicePrefix", "creditNotePrefix",
    "defaultSacCode", "swiggyGstin", "zomatoGstin", "otherEcoGstin",
];

/// Defaults the cloud applies when a column is empty (models.Store).
fn default_for(key: &str) -> Option<&'static str> {
    match key {
        "gstRegistrationType" => Some("regular"),
        "invoicePrefix" => Some("INV"),
        "creditNotePrefix" => Some("CN"),
        "defaultSacCode" => Some("996331"),
        "invoiceSize" => Some("3inch"),
        _ => None,
    }
}

fn e(err: rusqlite::Error) -> String {
    err.to_string()
}

fn select_cols() -> String {
    FIELDS.iter().map(|f| f.1).collect::<Vec<_>>().join(", ")
}

fn to_json(kind: Kind, key: &str, v: Sql) -> Value {
    match (kind, v) {
        (Kind::Bool, Sql::Integer(i)) => json!(i != 0),
        (Kind::Bool, Sql::Real(f)) => json!(f != 0.0),
        (Kind::Bool, _) => json!(false),
        (Kind::Real, Sql::Integer(i)) => json!(i as f64),
        (Kind::Real, Sql::Real(f)) => json!(f),
        (Kind::Real, _) => json!(0.0),
        (Kind::Int, Sql::Integer(i)) => json!(i),
        (Kind::Int, Sql::Real(f)) => json!(f as i64),
        (Kind::Int, _) => json!(0),
        (Kind::Text, Sql::Text(s)) if !s.is_empty() => json!(s),
        (Kind::Text, _) => default_for(key).map(|d| json!(d)).unwrap_or(json!("")),
    }
}

/// The store as the frontend's `Store` type (same keys as GET /stores).
pub fn get_store(conn: &Connection, id: &str) -> Result<Option<Value>, String> {
    let sql = format!("SELECT id, {} FROM stores WHERE id = ?1", select_cols());
    conn.query_row(&sql, [id], |r| {
        let mut m = Map::new();
        m.insert("id".into(), json!(r.get::<_, String>(0)?));
        for (i, (key, _, kind, _)) in FIELDS.iter().enumerate() {
            let v: Sql = r.get(i + 1)?;
            m.insert((*key).into(), to_json(*kind, key, v));
        }
        Ok(Value::Object(m))
    })
    .optional()
    .map_err(e)
}

pub fn list_stores(conn: &Connection) -> Result<Vec<Value>, String> {
    let mut st = conn.prepare("SELECT id FROM stores ORDER BY name").map_err(e)?;
    let ids: Vec<String> = st.query_map([], |r| r.get(0)).map_err(e)?.collect::<Result<_, _>>().map_err(e)?;
    ids.iter().filter_map(|id| get_store(conn, id).transpose()).collect()
}

fn has(raw: &Map<String, Value>, k: &str) -> bool {
    raw.contains_key(k)
}

fn str_of<'a>(raw: &'a Map<String, Value>, k: &str) -> &'a str {
    raw.get(k).and_then(Value::as_str).unwrap_or("")
}

fn valid_prefix(p: &str) -> bool {
    (1..=5).contains(&p.len()) && p.bytes().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == b'-')
}

fn valid_hsn_len(s: &str) -> bool {
    matches!(s.len(), 4 | 6 | 8) && s.bytes().all(|c| c.is_ascii_digit())
}

struct Existing {
    gstin: String,
    state_code: String,
    reg: String,
    tax_enabled: bool,
}

/// Port of ValidateGSTStoreFields: validates the GST keys present in `raw`
/// and writes their normalised values back into it. Same messages.
fn validate_gst(raw: &mut Map<String, Value>, ex: &Existing) -> Result<(), String> {
    let mut gstin = ex.gstin.clone();
    let mut state = ex.state_code.clone();
    let mut reg = if ex.reg.is_empty() { gst::REG_REGULAR.to_string() } else { ex.reg.clone() };
    let mut norm: Vec<(&str, String)> = Vec::new();

    let gstin_touched = has(raw, "gstin");
    if gstin_touched {
        let s = gst::normalize_gstin(str_of(raw, "gstin"));
        if !s.is_empty() {
            gst::validate_gstin(&s).map_err(|err| format!("Invalid GSTIN: {err}"))?;
        }
        gstin = s.clone();
        norm.push(("gstin", s));
    }
    if has(raw, "stateCode") {
        let s = str_of(raw, "stateCode").trim().to_uppercase();
        if !s.is_empty() && !gst::valid_state_code(&s) {
            return Err(format!("Invalid stateCode {s}"));
        }
        state = s.clone();
        norm.push(("stateCode", s));
    }
    if has(raw, "gstRegistrationType") {
        let mut s = str_of(raw, "gstRegistrationType").to_string();
        if s.is_empty() {
            s = gst::REG_REGULAR.into();
        }
        if !["regular", "composition", "unregistered"].contains(&s.as_str()) {
            return Err(format!("Invalid gstRegistrationType {s}"));
        }
        reg = s.clone();
        norm.push(("gstRegistrationType", s));
    }
    for key in ["invoicePrefix", "creditNotePrefix"] {
        if has(raw, key) {
            let s = str_of(raw, key).trim().to_uppercase();
            if !s.is_empty() && !valid_prefix(&s) {
                return Err(format!("Invalid {key} (1-5 chars of A-Z 0-9 -)"));
            }
            norm.push((key, s));
        }
    }
    for key in ["swiggyGstin", "zomatoGstin", "otherEcoGstin"] {
        if has(raw, key) {
            let s = gst::normalize_gstin(str_of(raw, key));
            if !s.is_empty() {
                gst::validate_eco_gstin(&s).map_err(|err| format!("Invalid {key}: {err}"))?;
            }
            norm.push((key, s));
        }
    }
    if has(raw, "defaultSacCode") {
        let s = str_of(raw, "defaultSacCode").trim().to_string();
        if !s.is_empty() && !valid_hsn_len(&s) {
            return Err("Invalid defaultSacCode (4, 6 or 8 digits)".into());
        }
        norm.push(("defaultSacCode", s));
    }
    // GSTIN ↔ state code: derive the state when none was sent, else they must agree.
    if gstin.len() >= 2 {
        let prefix = gstin[..2].to_string();
        if !has(raw, "stateCode") {
            norm.push(("stateCode", prefix));
        } else if state != prefix {
            return Err("stateCode does not match the GSTIN state prefix".into());
        }
    }
    let tax_enabled = raw.get("taxEnabled").and_then(Value::as_bool).unwrap_or(ex.tax_enabled);
    if tax_enabled
        && (gstin_touched || has(raw, "gstRegistrationType"))
        && (reg == gst::REG_REGULAR || reg == gst::REG_COMPOSITION)
        && gst::validate_gstin(&gstin).is_err()
    {
        return Err(format!("A valid GSTIN is required for registration type {reg}"));
    }
    for (k, v) in norm {
        raw.insert(k.into(), json!(v));
    }
    Ok(())
}

/// JSON patch value → column value, rejecting values of the wrong type.
fn to_sql(key: &str, kind: Kind, v: &Value) -> Result<Sql, String> {
    let bad = || Err(format!("Invalid value for {key}"));
    Ok(match (kind, v) {
        (_, Value::Null) => Sql::Null,
        (Kind::Text, Value::String(s)) => Sql::Text(s.clone()),
        (Kind::Bool, Value::Bool(b)) => Sql::Integer(*b as i64),
        (Kind::Real, Value::Number(n)) => Sql::Real(n.as_f64().unwrap_or(0.0)),
        (Kind::Int, Value::Number(n)) => match n.as_f64() {
            Some(f) if f >= 0.0 && f.fract() == 0.0 => Sql::Integer(f as i64),
            _ => return Err(format!("{key} must be a non-negative integer")),
        },
        _ => return bad(),
    })
}

fn same(kind: Kind, a: &Sql, b: &Sql) -> bool {
    let num = |v: &Sql| match v {
        Sql::Integer(i) => Some(*i as f64),
        Sql::Real(f) => Some(*f),
        _ => None,
    };
    match kind {
        Kind::Text => {
            let t = |v: &Sql| match v {
                Sql::Text(s) => s.clone(),
                _ => String::new(),
            };
            t(a) == t(b)
        }
        _ => num(a).unwrap_or(0.0) == num(b).unwrap_or(0.0),
    }
}

/// Apply a store patch (PUT /stores/:id body) locally and queue the changed
/// fields. Returns the updated store.
pub fn update_store(conn: &mut Connection, store_id: &str, role: &str, patch: &Value) -> Result<Value, String> {
    let mut raw = patch.as_object().cloned().ok_or("Invalid JSON payload")?;
    if role != "superadmin" {
        raw.remove("dataRetentionDays");
        raw.remove("myPlanEnabled");
    }
    let tx = conn.transaction().map_err(e)?;
    let current: Vec<Sql> = tx
        .query_row(&format!("SELECT {} FROM stores WHERE id = ?1", select_cols()), [store_id], |r| {
            (0..FIELDS.len()).map(|i| r.get::<_, Sql>(i)).collect()
        })
        .optional()
        .map_err(e)?
        .ok_or("Store not found")?;
    let col = |key: &str| FIELDS.iter().position(|f| f.0 == key).map(|i| &current[i]);
    let text = |key: &str| match col(key) {
        Some(Sql::Text(s)) => s.clone(),
        _ => String::new(),
    };
    if GST_KEYS.iter().any(|k| has(&raw, k)) {
        let ex = Existing {
            gstin: text("gstin"),
            state_code: text("stateCode"),
            reg: text("gstRegistrationType"),
            tax_enabled: matches!(col("taxEnabled"), Some(Sql::Integer(i)) if *i != 0),
        };
        validate_gst(&mut raw, &ex)?;
    }

    let mut sets: Vec<String> = Vec::new();
    let mut args: Vec<Sql> = Vec::new();
    let mut pushed = Map::new();
    for (i, (key, column, kind, editable)) in FIELDS.iter().enumerate() {
        let Some(v) = raw.get(*key).filter(|_| *editable) else { continue };
        let new = to_sql(key, *kind, v)?;
        if same(*kind, &current[i], &new) {
            continue;
        }
        sets.push(format!("{column} = ?{}", args.len() + 1));
        args.push(new);
        pushed.insert((*key).into(), v.clone());
    }
    if !sets.is_empty() {
        let now = now_ms(&tx).map_err(e)?;
        args.push(Sql::Text(now));
        args.push(Sql::Text(store_id.into()));
        let n = args.len();
        let sql = format!(
            "UPDATE stores SET {}, modified_at = ?{}, updated_at = ?{} WHERE id = ?{}",
            sets.join(", "),
            n - 1,
            n - 1,
            n
        );
        tx.execute(&sql, params_from_iter(args)).map_err(e)?;
        enqueue(&tx, store_id, E_STORE, store_id, "update", &Value::Object(pushed)).map_err(e)?;
    }
    let out = get_store(&tx, store_id)?.ok_or("Store not found")?;
    tx.commit().map_err(e)?;
    Ok(out)
}

// ------------------------------------------------------- Tauri commands

#[tauri::command]
pub async fn store_list(db: State<'_, LocalDb>) -> Result<Vec<Value>, String> {
    with_conn(&db, |c| list_stores(c))
}

#[tauri::command]
pub async fn store_get(db: State<'_, LocalDb>, id: String) -> Result<Option<Value>, String> {
    with_conn(&db, |c| get_store(c, &id))
}

#[tauri::command]
pub async fn store_update(app: AppHandle, db: State<'_, LocalDb>, store_id: String, role: String, patch: Value) -> Result<Value, String> {
    let out = write(&app, &db, |c| update_store(c, &store_id, &role, &patch))?;
    crate::lan::refresh(&app); // the announced name follows the store's name
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Valid test GSTINs (checksums verified by gst::validate_gstin).
    const KA: &str = "29AAACT2727Q1ZS";

    fn db() -> Connection {
        let p = std::env::temp_dir().join(format!("mario_biz_{}_{}.db", std::process::id(), uuid::Uuid::new_v4()));
        let c = crate::local_db::open_at(&p).unwrap().conn.into_inner().unwrap();
        c.execute("INSERT INTO stores (id, name, phone, tax_enabled) VALUES ('s1', 'Cafe', '111', 0)", []).unwrap();
        c
    }

    fn outbox(c: &Connection) -> Vec<Value> {
        let mut st = c.prepare("SELECT payload FROM outbox WHERE entity = 'store' ORDER BY rowid").unwrap();
        st.query_map([], |r| r.get::<_, String>(0)).unwrap().map(|p| serde_json::from_str(&p.unwrap()).unwrap()).collect()
    }

    #[test]
    fn only_changed_fields_are_queued() {
        let mut c = db();
        let s = update_store(&mut c, "s1", "business_owner", &json!({"name": "Cafe", "phone": "222", "branch": ""})).unwrap();
        assert_eq!((s["phone"].as_str(), s["invoicePrefix"].as_str()), (Some("222"), Some("INV")));
        assert_eq!(outbox(&c), [json!({"phone": "222"})], "unchanged name/empty branch not sent");
        update_store(&mut c, "s1", "business_owner", &json!({"phone": "222"})).unwrap();
        assert_eq!(outbox(&c).len(), 1, "no-op edit queues nothing");
    }

    #[test]
    fn gst_rules_match_the_cloud() {
        let mut c = db();
        let owner = "business_owner";
        assert_eq!(
            update_store(&mut c, "s1", owner, &json!({"gstin": "29AAACT2727Q1ZX"})).unwrap_err(),
            "Invalid GSTIN: invalid GSTIN checksum digit"
        );
        assert_eq!(
            update_store(&mut c, "s1", owner, &json!({"taxEnabled": true, "gstRegistrationType": "regular", "gstin": ""})).unwrap_err(),
            "A valid GSTIN is required for registration type regular"
        );
        assert_eq!(
            update_store(&mut c, "s1", owner, &json!({"gstin": KA, "stateCode": "27"})).unwrap_err(),
            "stateCode does not match the GSTIN state prefix"
        );
        assert!(update_store(&mut c, "s1", owner, &json!({"invoicePrefix": "toolong"})).unwrap_err().starts_with("Invalid invoicePrefix"));
        assert!(update_store(&mut c, "s1", owner, &json!({"swiggyGstin": "29AAACT2727Q1CX"})).unwrap_err().starts_with("Invalid swiggyGstin"));
        let s = update_store(&mut c, "s1", owner, &json!({"taxEnabled": true, "gstin": " 29aaact2727q1zs ", "invoicePrefix": "ab-1", "swiggyGstin": "29aaact2727q1zs", "defaultTaxPercent": 5})).unwrap();
        assert_eq!((s["gstin"].as_str(), s["stateCode"].as_str(), s["invoicePrefix"].as_str()), (Some(KA), Some("29"), Some("AB-1")));
        assert_eq!((s["defaultTaxPercent"].clone(), s["swiggyGstin"].clone()), (json!(5.0), json!(KA)));
        let last = outbox(&c).pop().unwrap();
        assert_eq!(last["gstin"], json!(KA), "normalised value is pushed");
        assert_eq!(last["stateCode"], json!("29"), "derived state code is pushed");
    }

    #[test]
    fn superadmin_only_keys_and_types() {
        let mut c = db();
        let s = update_store(&mut c, "s1", "business_admin", &json!({"dataRetentionDays": 30, "myPlanEnabled": true})).unwrap();
        assert_eq!((s["dataRetentionDays"].as_i64(), s["myPlanEnabled"].as_bool()), (Some(0), Some(false)));
        assert!(outbox(&c).is_empty());
        assert_eq!(update_store(&mut c, "s1", "superadmin", &json!({"dataRetentionDays": 1.5})).unwrap_err(), "dataRetentionDays must be a non-negative integer");
        let s = update_store(&mut c, "s1", "superadmin", &json!({"dataRetentionDays": 30})).unwrap();
        assert_eq!(s["dataRetentionDays"], json!(30));
        assert_eq!(update_store(&mut c, "s1", "staff", &json!({"kotPrintEnabled": "yes"})).unwrap_err(), "Invalid value for kotPrintEnabled");
        assert!(update_store(&mut c, "nope", "staff", &json!({"name": "x"})).is_err());
    }
}
