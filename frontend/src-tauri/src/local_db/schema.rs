//! Declarative local schema, mirroring the cloud Postgres schema
//! (`backend/internal/db/db.go`) translated to SQLite types.
//!
//! On every launch `ensure` reconciles the live database against this
//! definition: missing tables are created, missing columns are added and
//! missing indexes are created. To evolve the schema, add a table/column/index
//! here; existing installs pick it up on their next start.
//!
//! Type mapping: VARCHAR/TEXT/TIMESTAMP/DATE -> TEXT, DECIMAL -> REAL,
//! BOOLEAN -> INTEGER (0/1), JSONB -> TEXT (JSON), SERIAL -> INTEGER PRIMARY KEY.
//! Foreign keys and CHECK constraints are intentionally omitted: the cloud
//! enforces them, and sync may deliver rows in any order.

use rusqlite::{Connection, OptionalExtension};

pub struct Table {
    pub name: &'static str,
    pub columns: &'static [(&'static str, &'static str)],
    /// Table-level constraints (only used when the table is first created).
    pub constraints: &'static [&'static str],
    /// Cloud-mirrored tables get the cloud's audit columns.
    pub audited: bool,
}

const AUDIT_COLUMNS: &[(&str, &str)] = &[
    ("modified_at", "TEXT DEFAULT CURRENT_TIMESTAMP"),
    ("modified_by", "TEXT"),
];

/// Local-only bookkeeping columns on rows that can be written offline.
const LOCAL_SYNC_COLUMNS: &[(&str, &str)] = &[
    ("is_local", "INTEGER NOT NULL DEFAULT 0"),
    ("sync_status", "TEXT NOT NULL DEFAULT 'synced'"),
];

pub const TABLES: &[Table] = &[
    // ---------------------------------------------------------------- sync
    Table {
        name: "sync_meta",
        columns: &[
            ("entity", "TEXT PRIMARY KEY"),
            ("last_sync_at", "TEXT NOT NULL"),
        ],
        constraints: &[],
        audited: false,
    },
    Table {
        name: "app_meta",
        columns: &[("key", "TEXT PRIMARY KEY"), ("value", "TEXT")],
        constraints: &[],
        audited: false,
    },
    Table {
        // Phones paired with this desktop's local-network server.
        name: "lan_devices",
        columns: &[
            ("id", "TEXT PRIMARY KEY"),
            ("name", "TEXT NOT NULL DEFAULT ''"),
            ("token", "TEXT NOT NULL"),
            ("blocked", "INTEGER NOT NULL DEFAULT 0"),
            ("paired_at", "TEXT DEFAULT CURRENT_TIMESTAMP"),
            ("last_seen", "TEXT"),
        ],
        constraints: &[],
        audited: false,
    },
    Table {
        // Invoice numbers reserved from the cloud series for offline billing.
        name: "invoice_blocks",
        columns: &[
            ("id", "TEXT PRIMARY KEY"),
            ("store_id", "TEXT NOT NULL"),
            ("fy", "TEXT NOT NULL"),
            ("prefix", "TEXT NOT NULL"),
            ("start_seq", "INTEGER NOT NULL"),
            ("end_seq", "INTEGER NOT NULL"),
            ("next_seq", "INTEGER NOT NULL"),
            ("created_at", "TEXT DEFAULT CURRENT_TIMESTAMP"),
        ],
        constraints: &[],
        audited: false,
    },
    Table {
        name: "outbox",
        columns: &[
            ("id", "TEXT PRIMARY KEY"),
            ("store_id", "TEXT"),
            ("entity", "TEXT NOT NULL"),
            ("entity_id", "TEXT"),
            ("operation", "TEXT NOT NULL"),
            ("payload", "TEXT NOT NULL"),
            ("status", "TEXT NOT NULL DEFAULT 'pending'"),
            ("created_at", "TEXT NOT NULL"),
            ("synced_at", "TEXT"),
            ("retries", "INTEGER NOT NULL DEFAULT 0"),
            ("error", "TEXT"),
        ],
        constraints: &[],
        audited: false,
    },
    // -------------------------------------------------------- stores/users
    Table {
        name: "stores",
        columns: &[
            ("id", "TEXT PRIMARY KEY"),
            ("name", "TEXT NOT NULL DEFAULT ''"),
            ("branch", "TEXT"),
            ("location", "TEXT"),
            ("gstin", "TEXT"),
            ("fssai_no", "TEXT"),
            ("phone", "TEXT"),
            ("secondary_phone", "TEXT"),
            ("printer_name", "TEXT"),
            ("printer_vendor_id", "TEXT"),
            ("printer_product_id", "TEXT"),
            ("remote_printer_device_id", "TEXT"),
            ("invoice_size", "TEXT DEFAULT '3inch'"),
            ("kot_print_enabled", "INTEGER DEFAULT 1"),
            ("remote_billing_enabled", "INTEGER DEFAULT 0"),
            ("logo_url", "TEXT"),
            ("theme_color", "TEXT"),
            ("tax_enabled", "INTEGER DEFAULT 0"),
            ("default_tax_percent", "REAL DEFAULT 0"),
            ("gst_registration_type", "TEXT DEFAULT 'regular'"),
            ("state_code", "TEXT"),
            ("prices_include_tax", "INTEGER DEFAULT 0"),
            ("invoice_prefix", "TEXT DEFAULT 'INV'"),
            ("credit_note_prefix", "TEXT DEFAULT 'CN'"),
            ("default_sac_code", "TEXT DEFAULT '996331'"),
            ("swiggy_gstin", "TEXT"),
            ("zomato_gstin", "TEXT"),
            ("other_eco_gstin", "TEXT"),
            ("data_retention_days", "INTEGER NOT NULL DEFAULT 0"),
            ("my_plan_enabled", "INTEGER DEFAULT 0"),
            ("app_version", "TEXT"),
            ("app_version_seen_at", "TEXT"),
            ("is_active", "INTEGER DEFAULT 1"),
            ("created_at", "TEXT DEFAULT CURRENT_TIMESTAMP"),
            ("updated_at", "TEXT DEFAULT CURRENT_TIMESTAMP"),
        ],
        constraints: &[],
        audited: true,
    },
    Table {
        name: "users",
        columns: &[
            ("id", "TEXT PRIMARY KEY"),
            ("username", "TEXT NOT NULL DEFAULT ''"),
            // Password hash from the cloud — used for offline login.
            ("password", "TEXT NOT NULL DEFAULT ''"),
            ("name", "TEXT NOT NULL DEFAULT ''"),
            ("email", "TEXT"),
            ("role", "TEXT NOT NULL DEFAULT 'staff'"),
            ("store_id", "TEXT"),
            ("is_active", "INTEGER DEFAULT 1"),
            ("created_at", "TEXT DEFAULT CURRENT_TIMESTAMP"),
            ("updated_at", "TEXT DEFAULT CURRENT_TIMESTAMP"),
        ],
        constraints: &[],
        audited: true,
    },
    Table {
        name: "user_stores",
        columns: &[
            ("id", "INTEGER PRIMARY KEY"),
            ("user_id", "TEXT"),
            ("store_id", "TEXT"),
            ("created_at", "TEXT DEFAULT CURRENT_TIMESTAMP"),
        ],
        constraints: &["UNIQUE(user_id, store_id)"],
        audited: true,
    },
    // ---------------------------------------------------------- settings
    Table {
        name: "settings",
        columns: &[
            ("id", "INTEGER PRIMARY KEY"),
            ("store_id", "TEXT"),
            ("key", "TEXT NOT NULL DEFAULT ''"),
            ("value", "TEXT"),
        ],
        constraints: &["UNIQUE(store_id, key)"],
        audited: true,
    },
    Table {
        name: "global_settings",
        columns: &[
            ("key", "TEXT PRIMARY KEY"),
            ("value", "TEXT NOT NULL DEFAULT ''"),
            ("updated_at", "TEXT DEFAULT CURRENT_TIMESTAMP"),
        ],
        constraints: &[],
        audited: true,
    },
    // -------------------------------------------------------------- menu
    Table {
        name: "categories",
        columns: &[
            ("id", "TEXT PRIMARY KEY"),
            ("store_id", "TEXT"),
            ("name", "TEXT NOT NULL DEFAULT ''"),
            ("description", "TEXT"),
            ("is_active", "INTEGER DEFAULT 1"),
            ("enabled", "INTEGER DEFAULT 1"),
            ("is_favourite", "INTEGER DEFAULT 0"),
            ("sort_order", "INTEGER DEFAULT 0"),
            ("created_at", "TEXT DEFAULT CURRENT_TIMESTAMP"),
            ("updated_at", "TEXT"),
        ],
        constraints: &[],
        audited: true,
    },
    Table {
        name: "items",
        columns: &[
            ("id", "TEXT PRIMARY KEY"),
            ("store_id", "TEXT"),
            ("category_id", "TEXT"),
            ("name", "TEXT NOT NULL DEFAULT ''"),
            ("description", "TEXT"),
            ("price", "REAL NOT NULL DEFAULT 0"),
            ("hsn_code", "TEXT"),
            ("tax_percent", "REAL DEFAULT 0"),
            ("tax_category", "TEXT DEFAULT 'taxable'"),
            ("is_active", "INTEGER DEFAULT 1"),
            ("enabled", "INTEGER DEFAULT 1"),
            ("is_favourite", "INTEGER DEFAULT 0"),
            ("created_at", "TEXT DEFAULT CURRENT_TIMESTAMP"),
            ("updated_at", "TEXT"),
        ],
        constraints: &[],
        audited: true,
    },
    // ---------------------------------------------------- tables/sections
    Table {
        name: "table_sections",
        columns: &[
            ("id", "TEXT PRIMARY KEY"),
            ("store_id", "TEXT"),
            ("name", "TEXT NOT NULL DEFAULT ''"),
            ("is_default", "INTEGER NOT NULL DEFAULT 0"),
            ("created_at", "TEXT DEFAULT CURRENT_TIMESTAMP"),
        ],
        constraints: &[],
        audited: true,
    },
    Table {
        name: "tables",
        columns: &[
            ("id", "TEXT PRIMARY KEY"),
            ("store_id", "TEXT"),
            ("number", "INTEGER NOT NULL DEFAULT 0"),
            ("name", "TEXT"),
            ("seats", "INTEGER NOT NULL DEFAULT 0"),
            ("position_x", "INTEGER DEFAULT 0"),
            ("position_y", "INTEGER DEFAULT 0"),
            ("section", "TEXT"),
            ("is_active", "INTEGER DEFAULT 1"),
            ("updated_at", "TEXT"),
        ],
        constraints: &[],
        audited: true,
    },
    // ------------------------------------------------------ orders/bills
    Table {
        name: "orders",
        columns: &[
            ("id", "TEXT PRIMARY KEY"),
            ("store_id", "TEXT"),
            ("table_id", "TEXT"),
            ("table_number", "INTEGER NOT NULL DEFAULT 0"),
            ("table_name", "TEXT"),
            ("status", "TEXT NOT NULL DEFAULT 'active'"),
            ("order_type", "TEXT DEFAULT 'dine_in'"),
            ("order_source", "TEXT DEFAULT 'pos'"),
            ("customer_name", "TEXT"),
            ("customer_mobile", "TEXT"),
            ("total_amount", "REAL NOT NULL DEFAULT 0"),
            ("tax_amount", "REAL DEFAULT 0"),
            ("discount_amount", "REAL DEFAULT 0"),
            ("payment_method", "TEXT"),
            ("payment_status", "TEXT DEFAULT 'pending'"),
            ("created_by", "TEXT"),
            ("cancelled_at", "TEXT"),
            ("created_at", "TEXT DEFAULT CURRENT_TIMESTAMP"),
            ("updated_at", "TEXT DEFAULT CURRENT_TIMESTAMP"),
        ],
        constraints: &[],
        audited: true,
    },
    Table {
        name: "order_items",
        columns: &[
            ("id", "INTEGER PRIMARY KEY AUTOINCREMENT"),
            ("order_id", "TEXT"),
            ("item_id", "TEXT"),
            ("quantity", "INTEGER NOT NULL DEFAULT 0"),
            ("unit_price", "REAL NOT NULL DEFAULT 0"),
            ("tax_percent", "REAL DEFAULT 0"),
            ("notes", "TEXT"),
            ("created_at", "TEXT DEFAULT CURRENT_TIMESTAMP"),
        ],
        constraints: &[],
        audited: true,
    },
    Table {
        name: "bills",
        columns: &[
            ("id", "TEXT PRIMARY KEY"),
            ("store_id", "TEXT"),
            ("order_id", "TEXT"),
            ("table_number", "INTEGER NOT NULL DEFAULT 0"),
            ("table_name", "TEXT"),
            ("invoice_no", "TEXT"),
            ("subtotal", "REAL NOT NULL DEFAULT 0"),
            ("tax_total", "REAL NOT NULL DEFAULT 0"),
            ("discount", "REAL DEFAULT 0"),
            ("total", "REAL NOT NULL DEFAULT 0"),
            ("payment_method", "TEXT"),
            ("customer_name", "TEXT"),
            ("customer_mobile", "TEXT"),
            ("status", "TEXT DEFAULT 'active'"),
            ("is_printed", "INTEGER DEFAULT 0"),
            ("generated_at", "TEXT DEFAULT CURRENT_TIMESTAMP"),
            ("generated_by", "TEXT"),
            // GST document fields
            ("fy", "TEXT"),
            ("invoice_seq", "INTEGER"),
            ("document_type", "TEXT"),
            ("supply_type", "TEXT"),
            ("place_of_supply", "TEXT"),
            ("supplier_gstin", "TEXT"),
            ("supplier_state_code", "TEXT"),
            ("buyer_gstin", "TEXT"),
            ("buyer_name", "TEXT"),
            ("buyer_address", "TEXT"),
            ("buyer_state_code", "TEXT"),
            ("eco_gstin", "TEXT"),
            ("order_source", "TEXT DEFAULT 'pos'"),
            ("prices_include_tax", "INTEGER DEFAULT 0"),
            ("taxable_value", "REAL DEFAULT 0"),
            ("cgst", "REAL DEFAULT 0"),
            ("sgst", "REAL DEFAULT 0"),
            ("igst", "REAL DEFAULT 0"),
            ("cess", "REAL DEFAULT 0"),
            ("round_off", "REAL DEFAULT 0"),
            ("is_utgst", "INTEGER DEFAULT 0"),
            ("cancelled_at", "TEXT"),
            ("cancel_reason", "TEXT"),
        ],
        constraints: &[],
        audited: true,
    },
    Table {
        name: "bill_lines",
        columns: &[
            ("id", "INTEGER PRIMARY KEY"),
            ("bill_id", "TEXT"),
            ("item_id", "TEXT"),
            ("name", "TEXT"),
            ("hsn_code", "TEXT"),
            ("unit", "TEXT"),
            ("tax_category", "TEXT DEFAULT 'taxable'"),
            ("quantity", "REAL NOT NULL DEFAULT 0"),
            ("unit_price", "REAL NOT NULL DEFAULT 0"),
            ("gross", "REAL DEFAULT 0"),
            ("discount", "REAL DEFAULT 0"),
            ("taxable_value", "REAL DEFAULT 0"),
            ("tax_rate", "REAL DEFAULT 0"),
            ("cgst_rate", "REAL DEFAULT 0"),
            ("cgst", "REAL DEFAULT 0"),
            ("sgst_rate", "REAL DEFAULT 0"),
            ("sgst", "REAL DEFAULT 0"),
            ("igst_rate", "REAL DEFAULT 0"),
            ("igst", "REAL DEFAULT 0"),
            ("cess", "REAL DEFAULT 0"),
            ("total", "REAL DEFAULT 0"),
        ],
        constraints: &[],
        audited: true,
    },
    Table {
        name: "doc_series",
        columns: &[
            ("store_id", "TEXT NOT NULL"),
            ("doc_type", "TEXT NOT NULL"),
            ("fy", "TEXT NOT NULL"),
            ("prefix", "TEXT"),
            ("last_seq", "INTEGER NOT NULL DEFAULT 0"),
        ],
        constraints: &["PRIMARY KEY (store_id, doc_type, fy)"],
        audited: true,
    },
    Table {
        name: "credit_notes",
        columns: &[
            ("id", "TEXT PRIMARY KEY"),
            ("store_id", "TEXT"),
            ("bill_id", "TEXT"),
            ("credit_note_no", "TEXT"),
            ("fy", "TEXT"),
            ("seq", "INTEGER"),
            ("reason", "TEXT NOT NULL DEFAULT ''"),
            ("supply_type", "TEXT"),
            ("place_of_supply", "TEXT"),
            ("buyer_gstin", "TEXT"),
            ("is_utgst", "INTEGER DEFAULT 0"),
            ("taxable_value", "REAL DEFAULT 0"),
            ("cgst", "REAL DEFAULT 0"),
            ("sgst", "REAL DEFAULT 0"),
            ("igst", "REAL DEFAULT 0"),
            ("cess", "REAL DEFAULT 0"),
            ("round_off", "REAL DEFAULT 0"),
            ("total", "REAL DEFAULT 0"),
            ("status", "TEXT DEFAULT 'active'"),
            ("issued_at", "TEXT DEFAULT CURRENT_TIMESTAMP"),
            ("issued_by", "TEXT"),
        ],
        constraints: &[],
        audited: true,
    },
    Table {
        name: "credit_note_lines",
        columns: &[
            ("id", "INTEGER PRIMARY KEY"),
            ("credit_note_id", "TEXT"),
            ("bill_line_id", "INTEGER"),
            ("item_id", "TEXT"),
            ("name", "TEXT"),
            ("hsn_code", "TEXT"),
            ("unit", "TEXT"),
            ("quantity", "REAL NOT NULL DEFAULT 0"),
            ("taxable_value", "REAL DEFAULT 0"),
            ("tax_rate", "REAL DEFAULT 0"),
            ("cgst", "REAL DEFAULT 0"),
            ("sgst", "REAL DEFAULT 0"),
            ("igst", "REAL DEFAULT 0"),
            ("cess", "REAL DEFAULT 0"),
            ("total", "REAL DEFAULT 0"),
        ],
        constraints: &[],
        audited: true,
    },
    // ---------------------------------------------------------- expenses
    Table {
        name: "expense_categories",
        columns: &[
            ("id", "TEXT PRIMARY KEY"),
            ("store_id", "TEXT"),
            ("name", "TEXT NOT NULL DEFAULT ''"),
            ("description", "TEXT"),
            ("is_active", "INTEGER DEFAULT 1"),
            ("created_at", "TEXT DEFAULT CURRENT_TIMESTAMP"),
        ],
        constraints: &[],
        audited: true,
    },
    Table {
        name: "expenses",
        columns: &[
            ("id", "TEXT PRIMARY KEY"),
            ("store_id", "TEXT"),
            ("category_id", "TEXT"),
            ("title", "TEXT NOT NULL DEFAULT ''"),
            ("description", "TEXT"),
            ("amount", "REAL NOT NULL DEFAULT 0"),
            ("expense_date", "TEXT NOT NULL DEFAULT ''"),
            ("payment_method", "TEXT"),
            ("receipt_number", "TEXT"),
            ("vendor", "TEXT"),
            ("attachments", "TEXT DEFAULT '[]'"),
            ("is_active", "INTEGER DEFAULT 1"),
            ("created_at", "TEXT DEFAULT CURRENT_TIMESTAMP"),
            ("updated_at", "TEXT DEFAULT CURRENT_TIMESTAMP"),
            ("created_by", "TEXT"),
        ],
        constraints: &[],
        audited: true,
    },
    Table {
        name: "item_expenses",
        columns: &[
            ("id", "TEXT PRIMARY KEY"),
            ("store_id", "TEXT"),
            ("item_id", "TEXT"),
            ("name", "TEXT NOT NULL DEFAULT ''"),
            ("description", "TEXT"),
            ("amount", "REAL NOT NULL DEFAULT 0"),
            ("is_active", "INTEGER DEFAULT 1"),
            ("created_at", "TEXT DEFAULT CURRENT_TIMESTAMP"),
        ],
        constraints: &[],
        audited: true,
    },
    // -------------------------------------------- raw materials/recipes
    Table {
        name: "raw_materials",
        columns: &[
            ("id", "TEXT PRIMARY KEY"),
            ("store_id", "TEXT"),
            ("name", "TEXT NOT NULL DEFAULT ''"),
            ("unit", "TEXT NOT NULL DEFAULT 'pcs'"),
            ("description", "TEXT"),
            ("current_stock", "REAL NOT NULL DEFAULT 0"),
            ("min_stock", "REAL NOT NULL DEFAULT 0"),
            ("avg_cost", "REAL DEFAULT 0"),
            ("is_active", "INTEGER DEFAULT 1"),
            ("created_at", "TEXT DEFAULT CURRENT_TIMESTAMP"),
            ("updated_at", "TEXT DEFAULT CURRENT_TIMESTAMP"),
            ("created_by", "TEXT"),
        ],
        constraints: &[],
        audited: true,
    },
    Table {
        name: "raw_material_purchases",
        columns: &[
            ("id", "TEXT PRIMARY KEY"),
            ("store_id", "TEXT"),
            ("material_id", "TEXT"),
            ("quantity", "REAL NOT NULL DEFAULT 0"),
            ("remaining_qty", "REAL"),
            ("unit_cost", "REAL NOT NULL DEFAULT 0"),
            ("total_cost", "REAL NOT NULL DEFAULT 0"),
            ("vendor", "TEXT"),
            ("invoice_number", "TEXT"),
            ("purchase_date", "TEXT NOT NULL DEFAULT ''"),
            ("expiry_date", "TEXT"),
            ("payment_method", "TEXT"),
            ("notes", "TEXT"),
            ("is_active", "INTEGER DEFAULT 1"),
            ("created_at", "TEXT DEFAULT CURRENT_TIMESTAMP"),
            ("updated_at", "TEXT DEFAULT CURRENT_TIMESTAMP"),
            ("created_by", "TEXT"),
        ],
        constraints: &[],
        audited: true,
    },
    Table {
        name: "raw_material_transactions",
        columns: &[
            ("id", "TEXT PRIMARY KEY"),
            ("store_id", "TEXT"),
            ("material_id", "TEXT"),
            ("item_id", "TEXT"),
            // purchase | usage | wastage | adjustment | consumption
            ("type", "TEXT NOT NULL DEFAULT 'adjustment'"),
            ("quantity", "REAL NOT NULL DEFAULT 0"),
            ("unit_cost", "REAL DEFAULT 0"),
            ("stock_after", "REAL"),
            ("reference_id", "TEXT"),
            ("notes", "TEXT"),
            ("transaction_date", "TEXT NOT NULL DEFAULT ''"),
            ("is_active", "INTEGER DEFAULT 1"),
            ("created_at", "TEXT DEFAULT CURRENT_TIMESTAMP"),
            ("created_by", "TEXT"),
        ],
        constraints: &[],
        audited: true,
    },
    Table {
        name: "item_recipes",
        columns: &[
            ("id", "TEXT PRIMARY KEY"),
            ("store_id", "TEXT"),
            ("item_id", "TEXT"),
            ("material_id", "TEXT"),
            ("quantity", "REAL NOT NULL DEFAULT 0"),
            ("is_active", "INTEGER DEFAULT 1"),
            ("created_at", "TEXT DEFAULT CURRENT_TIMESTAMP"),
        ],
        constraints: &["UNIQUE(item_id, material_id)"],
        audited: true,
    },
    // ----------------------------------------- subscriptions/payments
    Table {
        name: "subscription_plans",
        columns: &[
            ("id", "TEXT PRIMARY KEY"),
            ("name", "TEXT NOT NULL DEFAULT ''"),
            ("price", "REAL NOT NULL DEFAULT 0"),
            ("features", "TEXT DEFAULT '[]'"),
            ("recurring_type", "TEXT NOT NULL DEFAULT 'monthly'"),
            ("is_active", "INTEGER DEFAULT 1"),
            ("created_at", "TEXT DEFAULT CURRENT_TIMESTAMP"),
            ("updated_at", "TEXT DEFAULT CURRENT_TIMESTAMP"),
        ],
        constraints: &[],
        audited: true,
    },
    Table {
        name: "store_subscriptions",
        columns: &[
            ("id", "TEXT PRIMARY KEY"),
            ("store_id", "TEXT NOT NULL DEFAULT ''"),
            ("plan_id", "TEXT"),
            ("plan_name", "TEXT NOT NULL DEFAULT ''"),
            ("plan_price", "REAL NOT NULL DEFAULT 0"),
            ("recurring_type", "TEXT NOT NULL DEFAULT 'monthly'"),
            ("status", "TEXT NOT NULL DEFAULT 'active'"),
            ("start_date", "TEXT NOT NULL DEFAULT ''"),
            ("end_date", "TEXT NOT NULL DEFAULT ''"),
            ("auto_renew", "INTEGER DEFAULT 1"),
            ("renewal_count", "INTEGER NOT NULL DEFAULT 0"),
            ("show_price", "INTEGER NOT NULL DEFAULT 0"),
            ("created_by", "TEXT"),
            ("created_at", "TEXT DEFAULT CURRENT_TIMESTAMP"),
            ("updated_at", "TEXT DEFAULT CURRENT_TIMESTAMP"),
        ],
        constraints: &[],
        audited: true,
    },
    Table {
        name: "subscription_events",
        columns: &[
            ("id", "INTEGER PRIMARY KEY"),
            ("store_id", "TEXT NOT NULL DEFAULT ''"),
            ("subscription_id", "TEXT"),
            ("action", "TEXT NOT NULL DEFAULT ''"),
            ("from_plan_id", "TEXT"),
            ("from_plan_name", "TEXT"),
            ("to_plan_id", "TEXT"),
            ("to_plan_name", "TEXT"),
            ("notes", "TEXT"),
            ("created_by", "TEXT"),
            ("created_at", "TEXT DEFAULT CURRENT_TIMESTAMP"),
        ],
        constraints: &[],
        audited: true,
    },
    Table {
        name: "subscription_requests",
        columns: &[
            ("id", "TEXT PRIMARY KEY"),
            ("store_id", "TEXT NOT NULL DEFAULT ''"),
            ("subscription_id", "TEXT NOT NULL DEFAULT ''"),
            ("type", "TEXT NOT NULL DEFAULT ''"),
            ("current_plan_name", "TEXT"),
            ("requested_plan_id", "TEXT"),
            ("requested_plan_name", "TEXT"),
            ("requested_plan_price", "REAL"),
            ("requested_recurring_type", "TEXT"),
            ("effective_date", "TEXT"),
            ("status", "TEXT NOT NULL DEFAULT 'pending'"),
            ("note", "TEXT"),
            ("requested_by", "TEXT"),
            ("created_at", "TEXT DEFAULT CURRENT_TIMESTAMP"),
            ("resolved_by", "TEXT"),
            ("resolved_at", "TEXT"),
            ("updated_at", "TEXT"),
        ],
        constraints: &[],
        audited: true,
    },
    Table {
        name: "subscription_payments",
        columns: &[
            ("id", "TEXT PRIMARY KEY"),
            ("store_id", "TEXT NOT NULL DEFAULT ''"),
            ("subscription_id", "TEXT NOT NULL DEFAULT ''"),
            ("amount", "REAL NOT NULL DEFAULT 0"),
            ("method", "TEXT NOT NULL DEFAULT 'manual'"),
            ("status", "TEXT NOT NULL DEFAULT 'paid'"),
            ("period_start", "TEXT"),
            ("period_end", "TEXT"),
            ("paid_at", "TEXT DEFAULT CURRENT_TIMESTAMP"),
            ("recorded_by", "TEXT"),
            ("notes", "TEXT"),
            ("created_at", "TEXT DEFAULT CURRENT_TIMESTAMP"),
        ],
        constraints: &[],
        audited: true,
    },
    Table {
        name: "payment_orders",
        columns: &[
            ("id", "TEXT PRIMARY KEY"),
            ("gateway", "TEXT NOT NULL DEFAULT 'cashfree'"),
            ("store_id", "TEXT NOT NULL DEFAULT ''"),
            ("subscription_id", "TEXT"),
            ("plan_id", "TEXT"),
            ("plan_name", "TEXT NOT NULL DEFAULT ''"),
            ("plan_price", "REAL NOT NULL DEFAULT 0"),
            ("recurring_type", "TEXT NOT NULL DEFAULT ''"),
            ("amount", "REAL NOT NULL DEFAULT 0"),
            ("currency", "TEXT NOT NULL DEFAULT 'INR'"),
            ("status", "TEXT NOT NULL DEFAULT 'created'"),
            ("payment_session_id", "TEXT"),
            ("cf_payment_id", "TEXT"),
            ("payment_id", "TEXT"),
            ("created_by", "TEXT"),
            ("created_at", "TEXT DEFAULT CURRENT_TIMESTAMP"),
            ("updated_at", "TEXT DEFAULT CURRENT_TIMESTAMP"),
        ],
        constraints: &[],
        audited: true,
    },
];

/// Tables whose rows can be created/changed offline and pushed via the outbox.
const LOCALLY_WRITTEN: &[&str] = &[
    "orders",
    "order_items",
    "bills",
    "bill_lines",
    "expenses",
    "raw_material_purchases",
    "raw_material_transactions",
];

pub const INDEXES: &[&str] = &[
    "CREATE INDEX IF NOT EXISTS idx_outbox_status ON outbox (status, created_at)",
    "CREATE INDEX IF NOT EXISTS idx_outbox_store_status ON outbox (store_id, status)",
    "CREATE INDEX IF NOT EXISTS idx_outbox_entity ON outbox (entity, entity_id, status)",
    "CREATE INDEX IF NOT EXISTS idx_users_store ON users (store_id)",
    "CREATE INDEX IF NOT EXISTS idx_users_username ON users (username)",
    "CREATE INDEX IF NOT EXISTS idx_categories_store_id ON categories (store_id)",
    "CREATE INDEX IF NOT EXISTS idx_items_store_id ON items (store_id)",
    "CREATE INDEX IF NOT EXISTS idx_items_category_id ON items (category_id)",
    "CREATE INDEX IF NOT EXISTS idx_tables_store_id ON tables (store_id)",
    "CREATE INDEX IF NOT EXISTS idx_table_sections_store ON table_sections (store_id)",
    "CREATE INDEX IF NOT EXISTS idx_orders_store_status_created ON orders (store_id, status, created_at)",
    "CREATE INDEX IF NOT EXISTS idx_orders_store_created ON orders (store_id, created_at)",
    "CREATE INDEX IF NOT EXISTS idx_orders_table_id ON orders (table_id)",
    "CREATE INDEX IF NOT EXISTS idx_orders_sync ON orders (sync_status)",
    "CREATE INDEX IF NOT EXISTS idx_order_items_order_id ON order_items (order_id)",
    "CREATE INDEX IF NOT EXISTS idx_order_items_item_id ON order_items (item_id)",
    "CREATE INDEX IF NOT EXISTS idx_bills_store_id ON bills (store_id)",
    "CREATE INDEX IF NOT EXISTS idx_bills_order_id ON bills (order_id)",
    "CREATE INDEX IF NOT EXISTS idx_bills_store_generated ON bills (store_id, generated_at)",
    "CREATE INDEX IF NOT EXISTS idx_bills_store_invoice_no ON bills (store_id, invoice_no)",
    "CREATE INDEX IF NOT EXISTS idx_bills_sync ON bills (sync_status)",
    "CREATE INDEX IF NOT EXISTS idx_bill_lines_bill_id ON bill_lines (bill_id)",
    "CREATE INDEX IF NOT EXISTS idx_credit_notes_bill ON credit_notes (bill_id)",
    "CREATE INDEX IF NOT EXISTS idx_credit_notes_store_issued ON credit_notes (store_id, issued_at)",
    "CREATE INDEX IF NOT EXISTS idx_credit_note_lines_cn ON credit_note_lines (credit_note_id)",
    "CREATE INDEX IF NOT EXISTS idx_expenses_store_date ON expenses (store_id, expense_date)",
    "CREATE INDEX IF NOT EXISTS idx_expense_categories_store ON expense_categories (store_id)",
    "CREATE INDEX IF NOT EXISTS idx_item_expenses_item ON item_expenses (item_id)",
    "CREATE INDEX IF NOT EXISTS idx_raw_materials_store ON raw_materials (store_id)",
    "CREATE INDEX IF NOT EXISTS idx_raw_material_purchases_store ON raw_material_purchases (store_id, purchase_date)",
    "CREATE INDEX IF NOT EXISTS idx_raw_material_purchases_material ON raw_material_purchases (material_id)",
    "CREATE INDEX IF NOT EXISTS idx_raw_material_txns_store ON raw_material_transactions (store_id, transaction_date)",
    "CREATE INDEX IF NOT EXISTS idx_raw_material_txns_material ON raw_material_transactions (material_id, transaction_date)",
    "CREATE INDEX IF NOT EXISTS idx_raw_material_txns_ref ON raw_material_transactions (reference_id)",
    "CREATE INDEX IF NOT EXISTS idx_raw_material_txns_item ON raw_material_transactions (item_id)",
    "CREATE INDEX IF NOT EXISTS idx_item_recipes_store ON item_recipes (store_id)",
    "CREATE INDEX IF NOT EXISTS idx_item_recipes_item ON item_recipes (item_id)",
    "CREATE INDEX IF NOT EXISTS idx_item_recipes_material ON item_recipes (material_id)",
    "CREATE INDEX IF NOT EXISTS idx_store_subscriptions_store ON store_subscriptions (store_id)",
    "CREATE INDEX IF NOT EXISTS idx_subscription_events_store ON subscription_events (store_id, created_at)",
    "CREATE INDEX IF NOT EXISTS idx_subscription_requests_store ON subscription_requests (store_id, created_at)",
    "CREATE INDEX IF NOT EXISTS idx_subscription_payments_sub ON subscription_payments (subscription_id, created_at)",
    "CREATE INDEX IF NOT EXISTS idx_payment_orders_store ON payment_orders (store_id, created_at)",
];

/// What `ensure` changed on this run.
#[derive(Debug, Default, serde::Serialize)]
pub struct SchemaReport {
    pub created_tables: Vec<String>,
    pub added_columns: Vec<String>,
}

fn all_columns(t: &Table) -> Vec<(&'static str, &'static str)> {
    let mut cols: Vec<_> = t.columns.to_vec();
    if LOCALLY_WRITTEN.contains(&t.name) {
        cols.extend_from_slice(LOCAL_SYNC_COLUMNS);
    }
    if t.audited {
        cols.extend_from_slice(AUDIT_COLUMNS);
    }
    cols
}

/// SQLite's ALTER TABLE ADD COLUMN cannot add PRIMARY KEY/UNIQUE columns,
/// non-constant defaults (CURRENT_TIMESTAMP), or NOT NULL without a default.
/// Returns a declaration safe for ALTER, or None if the column can't be added.
fn alter_safe_decl(decl: &str) -> Option<String> {
    let upper = decl.to_ascii_uppercase();
    if upper.contains("PRIMARY KEY") || upper.contains("UNIQUE") {
        return None;
    }
    let mut d = decl.replace("DEFAULT CURRENT_TIMESTAMP", "");
    if d.to_ascii_uppercase().contains("NOT NULL") && !d.to_ascii_uppercase().contains("DEFAULT") {
        d = d.replace("NOT NULL", "");
    }
    Some(d.split_whitespace().collect::<Vec<_>>().join(" "))
}

fn table_exists(conn: &Connection, name: &str) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1",
        [name],
        |_| Ok(()),
    )
    .optional()
    .map(|r| r.is_some())
}

fn existing_columns(conn: &Connection, table: &str) -> rusqlite::Result<Vec<String>> {
    let mut stmt = conn.prepare(&format!("PRAGMA table_info(\"{table}\")"))?;
    let cols = stmt
        .query_map([], |r| r.get::<_, String>(1))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(cols)
}

/// Create missing tables, add missing columns and create missing indexes.
pub fn ensure(conn: &mut Connection) -> Result<SchemaReport, String> {
    let tx = conn
        .transaction()
        .map_err(|e| format!("Failed to start schema transaction: {e}"))?;
    let mut report = SchemaReport::default();

    for t in TABLES {
        let cols = all_columns(t);
        let exists = table_exists(&tx, t.name).map_err(|e| format!("Inspect {}: {e}", t.name))?;

        if !exists {
            let mut parts: Vec<String> = cols.iter().map(|(n, d)| format!("\"{n}\" {d}")).collect();
            parts.extend(t.constraints.iter().map(|c| c.to_string()));
            let sql = format!(
                "CREATE TABLE \"{}\" (\n  {}\n)",
                t.name,
                parts.join(",\n  ")
            );
            tx.execute_batch(&sql)
                .map_err(|e| format!("Create table {} failed: {e}", t.name))?;
            report.created_tables.push(t.name.to_string());
            continue;
        }

        let have = existing_columns(&tx, t.name).map_err(|e| format!("Inspect {}: {e}", t.name))?;
        for (name, decl) in cols {
            if have.iter().any(|c| c.eq_ignore_ascii_case(name)) {
                continue;
            }
            let Some(safe) = alter_safe_decl(decl) else {
                eprintln!(
                    "[local_db] Cannot add key column {}.{} via ALTER; skipped",
                    t.name, name
                );
                continue;
            };
            tx.execute_batch(&format!(
                "ALTER TABLE \"{}\" ADD COLUMN \"{name}\" {safe}",
                t.name
            ))
            .map_err(|e| format!("Add column {}.{name} failed: {e}", t.name))?;
            report.added_columns.push(format!("{}.{name}", t.name));
        }
    }

    for sql in INDEXES {
        tx.execute_batch(sql)
            .map_err(|e| format!("Index failed ({sql}): {e}"))?;
    }

    tx.commit()
        .map_err(|e| format!("Failed to commit schema: {e}"))?;
    Ok(report)
}
