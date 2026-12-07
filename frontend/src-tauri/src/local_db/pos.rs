//! Tauri commands for native orders and billing (see `orders.rs`, `bills.rs`).

use serde::Deserialize;
use serde_json::{json, Value};
use tauri::{AppHandle, State};

use super::bills::{self, BillOptions, BillQuery, PreviewRequest, NO_INVOICE_NUMBERS};
use super::catalog::{with_conn, write};
use super::orders::{self, OrderInput, OrderQuery};
use super::LocalDb;

const NO_NUMBERS_MSG: &str = "No invoice numbers are reserved on this device yet. Connect to the internet once so it can reserve a block of invoice numbers for offline billing.";

/// Run a bill-issuing write; if this device has no reserved invoice numbers,
/// reserve a block from the cloud and retry once.
async fn with_invoice_numbers<T>(
    app: &AppHandle,
    db: &LocalDb,
    store_id: &str,
    f: impl Fn(&mut rusqlite::Connection) -> Result<T, String>,
) -> Result<T, String> {
    match write(app, db, &f) {
        Err(e) if e == NO_INVOICE_NUMBERS => {
            crate::sync::reserve_invoice_block(app, store_id)
                .await
                .map_err(|_| NO_NUMBERS_MSG.to_string())?;
            write(app, db, &f).map_err(|e| if e == NO_INVOICE_NUMBERS { NO_NUMBERS_MSG.to_string() } else { e })
        }
        other => other,
    }
}

#[tauri::command]
pub async fn pos_list_orders(db: State<'_, LocalDb>, store_id: String, query: Option<OrderQuery>) -> Result<Vec<Value>, String> {
    with_conn(&db, |c| orders::list_orders(c, &store_id, &query.unwrap_or_default()))
}

#[tauri::command]
pub async fn pos_get_order(db: State<'_, LocalDb>, id: String) -> Result<Option<Value>, String> {
    with_conn(&db, |c| orders::get_order(c, &id).map_err(|e| e.to_string()))
}

#[tauri::command]
pub async fn pos_create_order(app: AppHandle, db: State<'_, LocalDb>, store_id: String, user_id: String, order: OrderInput) -> Result<Value, String> {
    write(&app, &db, |c| orders::create_order(c, &store_id, &user_id, order.clone()))
}

#[tauri::command]
pub async fn pos_update_order(app: AppHandle, db: State<'_, LocalDb>, id: String, user_id: String, patch: Value) -> Result<Value, String> {
    write(&app, &db, |c| orders::update_order(c, &id, &user_id, &patch))
}

#[tauri::command]
pub async fn pos_complete_order(
    app: AppHandle,
    db: State<'_, LocalDb>,
    id: String,
    user_id: String,
    payment_method: Option<String>,
) -> Result<Value, String> {
    write(&app, &db, |c| orders::complete_order(c, &id, payment_method.as_deref().unwrap_or_default(), &user_id))
}

#[tauri::command]
pub async fn pos_cancel_order(app: AppHandle, db: State<'_, LocalDb>, id: String, user_id: String, reason: Option<String>) -> Result<Value, String> {
    write(&app, &db, |c| orders::cancel_order(c, &id, &user_id, reason.as_deref().unwrap_or_default()))
}

#[tauri::command]
pub async fn pos_merge_orders(app: AppHandle, db: State<'_, LocalDb>, id: String, merge_order_id: String, user_id: String) -> Result<Value, String> {
    write(&app, &db, |c| orders::merge_orders(c, &id, &merge_order_id, &user_id))
}

/// Order fields plus bill options in one object (e-bill / parcel payloads).
#[derive(Debug, Deserialize, Clone)]
pub struct OrderAndBill {
    #[serde(flatten)]
    pub order: OrderInput,
    #[serde(flatten)]
    pub bill: BillOptions,
}

impl OrderAndBill {
    /// serde's flatten hands a shared key (paymentMethod, customer details)
    /// to the first struct only, so copy those across to the bill options.
    fn bill_options(&self) -> BillOptions {
        BillOptions {
            payment_method: self.bill.payment_method.clone().or(self.order.payment_method.clone()),
            customer_name: self.bill.customer_name.clone().or(self.order.customer_name.clone()),
            customer_mobile: self.bill.customer_mobile.clone().or(self.order.customer_mobile.clone()),
            discount: self.bill.discount.or(self.order.discount_amount),
            ..self.bill.clone()
        }
    }
}

#[tauri::command]
pub async fn pos_save_ebill(app: AppHandle, db: State<'_, LocalDb>, store_id: String, user_id: String, payload: OrderAndBill) -> Result<Value, String> {
    let bill = payload.bill_options();
    with_invoice_numbers(&app, &db, &store_id, |c| {
        bills::order_bill_complete(c, &store_id, &user_id, payload.order.clone(), bill.clone(), false)
    })
    .await
}

#[tauri::command]
pub async fn pos_create_parcel(app: AppHandle, db: State<'_, LocalDb>, store_id: String, user_id: String, payload: OrderAndBill) -> Result<Value, String> {
    let bill = payload.bill_options();
    with_invoice_numbers(&app, &db, &store_id, |c| {
        bills::order_bill_complete(c, &store_id, &user_id, payload.order.clone(), bill.clone(), true)
    })
    .await
}

#[tauri::command]
pub async fn pos_save_print(
    app: AppHandle,
    db: State<'_, LocalDb>,
    store_id: String,
    user_id: String,
    order_id: String,
    bill: BillOptions,
) -> Result<Value, String> {
    with_invoice_numbers(&app, &db, &store_id, |c| bills::save_print(c, &store_id, &user_id, &order_id, bill.clone())).await
}

#[tauri::command]
pub async fn pos_create_bill(
    app: AppHandle,
    db: State<'_, LocalDb>,
    store_id: String,
    user_id: String,
    order_id: String,
    bill: BillOptions,
) -> Result<Value, String> {
    with_invoice_numbers(&app, &db, &store_id, |c| bills::create_bill(c, &store_id, &user_id, &order_id, bill.clone())).await
}

#[tauri::command]
pub async fn pos_list_bills(db: State<'_, LocalDb>, store_id: String, query: Option<BillQuery>) -> Result<Vec<Value>, String> {
    with_conn(&db, |c| bills::list_bills(c, &store_id, &query.unwrap_or_default()))
}

#[tauri::command]
pub async fn pos_get_bill(db: State<'_, LocalDb>, id: String) -> Result<Option<Value>, String> {
    with_conn(&db, |c| bills::get_bill(c, &id).map_err(|e| e.to_string()))
}

#[tauri::command]
pub async fn pos_preview_bill(db: State<'_, LocalDb>, store_id: String, request: PreviewRequest) -> Result<Value, String> {
    with_conn(&db, |c| bills::preview(c, &store_id, &request).map(|r| json!(r)))
}

#[tauri::command]
pub async fn pos_next_invoice_no(db: State<'_, LocalDb>, store_id: String) -> Result<Option<String>, String> {
    with_conn(&db, |c| bills::peek_invoice_no(c, &store_id).map_err(|e| e.to_string()))
}

/// Tables and sections from the local DB (managed online, synced down).
#[tauri::command]
pub async fn pos_list_tables(db: State<'_, LocalDb>, store_id: String) -> Result<Value, String> {
    with_conn(&db, |c| {
        let mut st = c
            .prepare(
                "SELECT id, store_id, number, name, seats, COALESCE(position_x, 0), COALESCE(position_y, 0), section, COALESCE(is_active, 1)
                 FROM tables WHERE store_id = ?1 AND COALESCE(is_active, 1) = 1 ORDER BY number",
            )
            .map_err(|e| e.to_string())?;
        let rows = st
            .query_map([&store_id], |r| {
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
    })
}

#[tauri::command]
pub async fn pos_list_table_sections(db: State<'_, LocalDb>, store_id: String) -> Result<Value, String> {
    with_conn(&db, |c| {
        let mut st = c
            .prepare(
                "SELECT id, store_id, name, COALESCE(is_default, 0), strftime('%Y-%m-%dT%H:%M:%SZ', created_at)
                 FROM table_sections WHERE store_id = ?1 ORDER BY name",
            )
            .map_err(|e| e.to_string())?;
        let rows = st
            .query_map([&store_id], |r| {
                Ok(json!({ "id": r.get::<_, String>(0)?, "storeId": r.get::<_, String>(1)?, "name": r.get::<_, String>(2)?,
                           "isDefault": r.get::<_, i64>(3)? != 0, "createdAt": r.get::<_, Option<String>>(4)? }))
            })
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<Vec<_>, _>>().map(Value::from).map_err(|e| e.to_string())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flattened_payload_keeps_payment_and_customer_for_the_bill() {
        let p: OrderAndBill = serde_json::from_value(json!({
            "items": [{"itemId": "i1", "quantity": 1}], "paymentMethod": "card", "customerName": "Asha",
            "discountAmount": 5, "buyerGstin": "29AAACT2727Q1ZS"
        }))
        .unwrap();
        let b = p.bill_options();
        assert_eq!(b.payment_method.as_deref(), Some("card"));
        assert_eq!(b.customer_name.as_deref(), Some("Asha"));
        assert_eq!(b.discount, Some(5.0));
        assert_eq!(b.buyer_gstin.as_deref(), Some("29AAACT2727Q1ZS"));
        assert_eq!(p.order.items.len(), 1);
    }
}
