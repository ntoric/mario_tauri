//! Registry of entities synced with the cloud, and the generic code that
//! applies cloud rows (Postgres `to_jsonb` output, snake_case) to SQLite.
//!
//! Adding an entity to sync: add an `Entity` here (columns = what the local
//! copy keeps), a trigger + apply case in the backend, and local CRUD that
//! writes the outbox. Pull/ack/snapshot handling is then automatic.

use rusqlite::{params_from_iter, types::Value as Sql, Transaction};
use serde_json::Value;

#[derive(Clone, Copy)]
pub enum Col {
    /// Nullable text.
    Text,
    /// Text with a default when missing/null.
    TextOr(&'static str),
    /// Boolean stored as 0/1, with default.
    Bool(bool),
    Real,
    Int,
    /// JSON value stored as JSON text, with default (e.g. "[]").
    Json(&'static str),
    /// Timestamp normalised to `YYYY-MM-DDTHH:MM:SS` (UTC, no zone suffix).
    Ts,
    /// Timestamp normalised keeping milliseconds (`YYYY-MM-DDTHH:MM:SS.SSS`),
    /// for columns used to order the stock ledger / FIFO batches.
    TsMs,
}

pub struct Entity {
    /// Name used in events/outbox (e.g. "expense_category").
    pub name: &'static str,
    pub table: &'static str,
    /// Key of this entity's rows in the snapshot response.
    pub snapshot_key: &'static str,
    /// Columns copied from cloud rows. The first must be `id`.
    pub cols: &'static [(&'static str, Col)],
    /// Use `INSERT OR REPLACE` (drops local rows that clash on another unique
    /// key, e.g. a locally saved recipe line for the same item + material).
    pub replace: bool,
    /// Inventory entities: after applying, local stock/avg cost is recomputed.
    pub inventory: bool,
    /// Column that ties a row to a store ("id" for the stores table itself).
    pub scope_col: &'static str,
    /// Child rows embedded in the cloud payload (an order's items, a bill's
    /// lines), replaced wholesale on every upsert.
    pub children: Option<Children>,
}

pub struct Children {
    /// Key of the child array in the payload.
    pub key: &'static str,
    pub table: &'static str,
    /// Child column referencing the parent id.
    pub fk: &'static str,
    /// Columns copied from each child (its cloud `id` is not kept: local ids
    /// are assigned in payload order, which preserves display order).
    pub cols: &'static [(&'static str, Col)],
}

pub const ENTITIES: &[Entity] = &[
    Entity {
        name: "category",
        table: "categories",
        snapshot_key: "categories",
        cols: &[
            ("id", Col::Text),
            ("store_id", Col::Text),
            ("name", Col::TextOr("")),
            ("description", Col::Text),
            ("is_active", Col::Bool(true)),
            ("enabled", Col::Bool(true)),
            ("is_favourite", Col::Bool(false)),
            ("sort_order", Col::Int),
            ("created_at", Col::Text),
            ("modified_at", Col::Text),
            ("modified_by", Col::Text),
        ],
        replace: false,
        inventory: false,
        scope_col: "store_id",
        children: None,
    },
    Entity {
        name: "item",
        table: "items",
        snapshot_key: "items",
        cols: &[
            ("id", Col::Text),
            ("store_id", Col::Text),
            ("category_id", Col::Text),
            ("name", Col::TextOr("")),
            ("description", Col::Text),
            ("price", Col::Real),
            ("hsn_code", Col::Text),
            ("tax_percent", Col::Real),
            ("tax_category", Col::TextOr("taxable")),
            ("is_active", Col::Bool(true)),
            ("enabled", Col::Bool(true)),
            ("is_favourite", Col::Bool(false)),
            ("created_at", Col::Text),
            ("modified_at", Col::Text),
            ("modified_by", Col::Text),
        ],
        replace: false,
        inventory: false,
        scope_col: "store_id",
        children: None,
    },
    Entity {
        name: "expense_category",
        table: "expense_categories",
        snapshot_key: "expenseCategories",
        cols: &[
            ("id", Col::Text),
            ("store_id", Col::Text),
            ("name", Col::TextOr("")),
            ("description", Col::Text),
            ("is_active", Col::Bool(true)),
            ("created_at", Col::Ts),
            ("modified_at", Col::Text),
            ("modified_by", Col::Text),
        ],
        replace: false,
        inventory: false,
        scope_col: "store_id",
        children: None,
    },
    Entity {
        name: "expense",
        table: "expenses",
        snapshot_key: "expenses",
        cols: &[
            ("id", Col::Text),
            ("store_id", Col::Text),
            ("category_id", Col::Text),
            ("title", Col::TextOr("")),
            ("description", Col::Text),
            ("amount", Col::Real),
            ("expense_date", Col::Ts),
            ("payment_method", Col::Text),
            ("receipt_number", Col::Text),
            ("vendor", Col::Text),
            ("attachments", Col::Json("[]")),
            ("is_active", Col::Bool(true)),
            ("created_at", Col::Ts),
            ("updated_at", Col::Ts),
            ("created_by", Col::Text),
            ("modified_at", Col::Text),
            ("modified_by", Col::Text),
        ],
        replace: false,
        inventory: false,
        scope_col: "store_id",
        children: None,
    },
    Entity {
        name: "raw_material",
        table: "raw_materials",
        snapshot_key: "rawMaterials",
        cols: &[
            ("id", Col::Text),
            ("store_id", Col::Text),
            ("name", Col::TextOr("")),
            ("unit", Col::TextOr("pcs")),
            ("description", Col::Text),
            ("current_stock", Col::Real),
            ("min_stock", Col::Real),
            ("avg_cost", Col::Real),
            ("is_active", Col::Bool(true)),
            ("created_at", Col::Ts),
            ("updated_at", Col::Ts),
            ("created_by", Col::Text),
            ("modified_at", Col::Text),
            ("modified_by", Col::Text),
        ],
        replace: false,
        inventory: true,
        scope_col: "store_id",
        children: None,
    },
    Entity {
        name: "raw_material_purchase",
        table: "raw_material_purchases",
        snapshot_key: "rawMaterialPurchases",
        cols: &[
            ("id", Col::Text),
            ("store_id", Col::Text),
            ("material_id", Col::Text),
            ("quantity", Col::Real),
            ("remaining_qty", Col::Real),
            ("unit_cost", Col::Real),
            ("total_cost", Col::Real),
            ("vendor", Col::Text),
            ("invoice_number", Col::Text),
            ("purchase_date", Col::TsMs),
            ("expiry_date", Col::Text),
            ("payment_method", Col::Text),
            ("notes", Col::Text),
            ("is_active", Col::Bool(true)),
            ("created_at", Col::TsMs),
            ("updated_at", Col::Ts),
            ("created_by", Col::Text),
            ("modified_at", Col::Text),
            ("modified_by", Col::Text),
        ],
        replace: false,
        inventory: true,
        scope_col: "store_id",
        children: None,
    },
    Entity {
        name: "raw_material_transaction",
        table: "raw_material_transactions",
        snapshot_key: "rawMaterialTransactions",
        cols: &[
            ("id", Col::Text),
            ("store_id", Col::Text),
            ("material_id", Col::Text),
            ("item_id", Col::Text),
            ("type", Col::TextOr("adjustment")),
            ("quantity", Col::Real),
            ("unit_cost", Col::Real),
            ("stock_after", Col::Real),
            ("reference_id", Col::Text),
            ("notes", Col::Text),
            ("transaction_date", Col::TsMs),
            ("is_active", Col::Bool(true)),
            ("created_at", Col::TsMs),
            ("created_by", Col::Text),
            ("modified_at", Col::Text),
            ("modified_by", Col::Text),
        ],
        replace: false,
        inventory: true,
        scope_col: "store_id",
        children: None,
    },
    Entity {
        name: "item_recipe",
        table: "item_recipes",
        snapshot_key: "itemRecipes",
        cols: &[
            ("id", Col::Text),
            ("store_id", Col::Text),
            ("item_id", Col::Text),
            ("material_id", Col::Text),
            ("quantity", Col::Real),
            ("is_active", Col::Bool(true)),
            ("created_at", Col::Ts),
            ("modified_at", Col::Text),
            ("modified_by", Col::Text),
        ],
        replace: true,
        inventory: true,
        scope_col: "store_id",
        children: None,
    },
    Entity {
        name: "store",
        table: "stores",
        snapshot_key: "stores",
        cols: &[
            ("id", Col::Text),
            ("name", Col::TextOr("")),
            ("branch", Col::Text),
            ("location", Col::Text),
            ("gstin", Col::Text),
            ("fssai_no", Col::Text),
            ("phone", Col::Text),
            ("secondary_phone", Col::Text),
            ("printer_name", Col::Text),
            ("printer_vendor_id", Col::Text),
            ("printer_product_id", Col::Text),
            ("remote_printer_device_id", Col::Text),
            ("invoice_size", Col::TextOr("3inch")),
            ("kot_print_enabled", Col::Bool(true)),
            ("remote_billing_enabled", Col::Bool(false)),
            ("logo_url", Col::Text),
            ("theme_color", Col::Text),
            ("tax_enabled", Col::Bool(false)),
            ("default_tax_percent", Col::Real),
            ("gst_registration_type", Col::TextOr("regular")),
            ("state_code", Col::Text),
            ("prices_include_tax", Col::Bool(false)),
            ("invoice_prefix", Col::TextOr("INV")),
            ("credit_note_prefix", Col::TextOr("CN")),
            ("default_sac_code", Col::TextOr("996331")),
            ("swiggy_gstin", Col::Text),
            ("zomato_gstin", Col::Text),
            ("other_eco_gstin", Col::Text),
            ("data_retention_days", Col::Int),
            ("my_plan_enabled", Col::Bool(false)),
            ("is_active", Col::Bool(true)),
            ("created_at", Col::Ts),
            ("updated_at", Col::Ts),
            ("modified_at", Col::Text),
            ("modified_by", Col::Text),
        ],
        replace: false,
        inventory: false,
        scope_col: "id",
        children: None,
    },
    Entity {
        name: "table",
        table: "tables",
        snapshot_key: "tables",
        cols: &[
            ("id", Col::Text),
            ("store_id", Col::Text),
            ("number", Col::Int),
            ("name", Col::Text),
            ("seats", Col::Int),
            ("position_x", Col::Int),
            ("position_y", Col::Int),
            ("section", Col::Text),
            ("is_active", Col::Bool(true)),
            ("modified_at", Col::Text),
            ("modified_by", Col::Text),
        ],
        replace: false,
        inventory: false,
        scope_col: "store_id",
        children: None,
    },
    Entity {
        name: "table_section",
        table: "table_sections",
        snapshot_key: "tableSections",
        cols: &[
            ("id", Col::Text),
            ("store_id", Col::Text),
            ("name", Col::TextOr("")),
            ("is_default", Col::Bool(false)),
            ("created_at", Col::Ts),
            ("modified_at", Col::Text),
            ("modified_by", Col::Text),
        ],
        // A renamed/recreated section can clash on (store, name).
        replace: true,
        inventory: false,
        scope_col: "store_id",
        children: None,
    },
    Entity {
        name: "order",
        table: "orders",
        snapshot_key: "orders",
        cols: &[
            ("id", Col::Text),
            ("store_id", Col::Text),
            ("table_id", Col::Text),
            ("table_number", Col::Int),
            ("table_name", Col::Text),
            ("status", Col::TextOr("active")),
            ("order_type", Col::TextOr("dine_in")),
            ("order_source", Col::TextOr("pos")),
            ("customer_name", Col::Text),
            ("customer_mobile", Col::Text),
            ("total_amount", Col::Real),
            ("tax_amount", Col::Real),
            ("discount_amount", Col::Real),
            ("payment_method", Col::Text),
            ("payment_status", Col::TextOr("pending")),
            ("created_by", Col::Text),
            ("cancelled_at", Col::TsMs),
            ("created_at", Col::TsMs),
            ("updated_at", Col::TsMs),
            ("modified_at", Col::Text),
            ("modified_by", Col::Text),
        ],
        replace: false,
        inventory: false,
        scope_col: "store_id",
        children: Some(Children {
            key: "items",
            table: "order_items",
            fk: "order_id",
            cols: &[
                ("item_id", Col::Text),
                ("quantity", Col::Int),
                ("unit_price", Col::Real),
                ("tax_percent", Col::Real),
                ("notes", Col::Text),
                ("created_at", Col::TsMs),
            ],
        }),
    },
    Entity {
        name: "bill",
        table: "bills",
        snapshot_key: "bills",
        cols: &[
            ("id", Col::Text),
            ("store_id", Col::Text),
            ("order_id", Col::Text),
            ("table_number", Col::Int),
            ("table_name", Col::Text),
            ("invoice_no", Col::Text),
            ("subtotal", Col::Real),
            ("tax_total", Col::Real),
            ("discount", Col::Real),
            ("total", Col::Real),
            ("payment_method", Col::Text),
            ("customer_name", Col::Text),
            ("customer_mobile", Col::Text),
            ("status", Col::TextOr("active")),
            ("is_printed", Col::Bool(false)),
            ("generated_at", Col::TsMs),
            ("generated_by", Col::Text),
            ("fy", Col::Text),
            ("invoice_seq", Col::Int),
            ("document_type", Col::Text),
            ("supply_type", Col::Text),
            ("place_of_supply", Col::Text),
            ("supplier_gstin", Col::Text),
            ("supplier_state_code", Col::Text),
            ("buyer_gstin", Col::Text),
            ("buyer_name", Col::Text),
            ("buyer_address", Col::Text),
            ("buyer_state_code", Col::Text),
            ("eco_gstin", Col::Text),
            ("order_source", Col::TextOr("pos")),
            ("prices_include_tax", Col::Bool(false)),
            ("taxable_value", Col::Real),
            ("cgst", Col::Real),
            ("sgst", Col::Real),
            ("igst", Col::Real),
            ("cess", Col::Real),
            ("round_off", Col::Real),
            ("is_utgst", Col::Bool(false)),
            ("cancelled_at", Col::TsMs),
            ("cancel_reason", Col::Text),
            ("modified_at", Col::Text),
            ("modified_by", Col::Text),
        ],
        replace: false,
        inventory: false,
        scope_col: "store_id",
        children: Some(Children {
            key: "lines",
            table: "bill_lines",
            fk: "bill_id",
            cols: &[
                ("item_id", Col::Text),
                ("name", Col::Text),
                ("hsn_code", Col::Text),
                ("unit", Col::Text),
                ("tax_category", Col::TextOr("taxable")),
                ("quantity", Col::Real),
                ("unit_price", Col::Real),
                ("gross", Col::Real),
                ("discount", Col::Real),
                ("taxable_value", Col::Real),
                ("tax_rate", Col::Real),
                ("cgst_rate", Col::Real),
                ("cgst", Col::Real),
                ("sgst_rate", Col::Real),
                ("sgst", Col::Real),
                ("igst_rate", Col::Real),
                ("igst", Col::Real),
                ("cess", Col::Real),
                ("total", Col::Real),
            ],
        }),
    },
];

pub fn by_name(name: &str) -> Option<&'static Entity> {
    ENTITIES.iter().find(|e| e.name == name)
}

fn text(v: &Value, k: &str) -> Option<String> {
    match v.get(k)? {
        Value::Null => None,
        Value::String(s) => Some(s.clone()),
        other => Some(other.to_string()),
    }
}

fn num(v: &Value, k: &str) -> f64 {
    match v.get(k) {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
        Some(Value::String(s)) => s.parse().unwrap_or(0.0),
        _ => 0.0,
    }
}

fn to_sql(v: &Value, k: &str, col: Col) -> Sql {
    match col {
        Col::Text | Col::Ts | Col::TsMs => text(v, k).map(Sql::Text).unwrap_or(Sql::Null),
        Col::TextOr(d) => Sql::Text(text(v, k).unwrap_or_else(|| d.to_string())),
        Col::Bool(d) => Sql::Integer(match v.get(k) {
            Some(Value::Bool(x)) => *x as i64,
            Some(Value::Number(n)) => (n.as_f64().unwrap_or(0.0) != 0.0) as i64,
            _ => d as i64,
        }),
        Col::Real => Sql::Real(num(v, k)),
        Col::Int => Sql::Integer(num(v, k) as i64),
        Col::Json(d) => Sql::Text(match v.get(k) {
            None | Some(Value::Null) => d.to_string(),
            Some(Value::String(s)) => s.clone(), // already JSON text
            Some(other) => other.to_string(),
        }),
    }
}

impl Entity {
    /// Insert or update one cloud row.
    pub fn upsert(&self, tx: &Transaction, row: &Value) -> rusqlite::Result<()> {
        if text(row, "id").is_none() {
            return Ok(());
        }
        let names: Vec<&str> = self.cols.iter().map(|(n, _)| *n).collect();
        let placeholders: Vec<String> = self
            .cols
            .iter()
            .enumerate()
            .map(|(i, (_, c))| match c {
                // Normalise any ISO/SQL timestamp shape; NULL stays NULL.
                Col::Ts => format!("strftime('%Y-%m-%dT%H:%M:%S', ?{})", i + 1),
                Col::TsMs => format!("strftime('%Y-%m-%dT%H:%M:%f', ?{})", i + 1),
                _ => format!("?{}", i + 1),
            })
            .collect();
        let updates: Vec<String> = names[1..]
            .iter()
            .map(|n| format!("{n} = excluded.{n}"))
            .collect();
        let sql = if self.replace {
            format!(
                "INSERT OR REPLACE INTO {} ({}) VALUES ({})",
                self.table,
                names.join(", "),
                placeholders.join(", ")
            )
        } else {
            format!(
                "INSERT INTO {} ({}) VALUES ({}) ON CONFLICT(id) DO UPDATE SET {}",
                self.table,
                names.join(", "),
                placeholders.join(", "),
                updates.join(", ")
            )
        };
        let values: Vec<Sql> = self.cols.iter().map(|(n, c)| to_sql(row, n, *c)).collect();
        tx.execute(&sql, params_from_iter(values))?;
        if let Some(ch) = &self.children {
            let parent = text(row, "id").unwrap_or_default();
            tx.execute(&format!("DELETE FROM {} WHERE {} = ?1", ch.table, ch.fk), [&parent])?;
            let names: Vec<&str> = std::iter::once(ch.fk).chain(ch.cols.iter().map(|(n, _)| *n)).collect();
            let placeholders: Vec<String> = std::iter::once("?1".to_string())
                .chain(ch.cols.iter().enumerate().map(|(i, (_, c))| match c {
                    Col::Ts => format!("strftime('%Y-%m-%dT%H:%M:%S', ?{})", i + 2),
                    Col::TsMs => format!("strftime('%Y-%m-%dT%H:%M:%f', ?{})", i + 2),
                    _ => format!("?{}", i + 2),
                }))
                .collect();
            let sql = format!("INSERT INTO {} ({}) VALUES ({})", ch.table, names.join(", "), placeholders.join(", "));
            let empty = vec![];
            for child in row.get(ch.key).and_then(Value::as_array).unwrap_or(&empty) {
                let vals: Vec<Sql> = std::iter::once(Sql::Text(parent.clone()))
                    .chain(ch.cols.iter().map(|(n, c)| to_sql(child, n, *c)))
                    .collect();
                tx.execute(&sql, params_from_iter(vals))?;
            }
        }
        Ok(())
    }
}
