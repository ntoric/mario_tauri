package repository

import (
	"context"
	"database/sql"
	"encoding/json"
	"errors"
	"fmt"
	"time"

	"github.com/lib/pq"
)

// ==========================================
// DESKTOP OFFLINE SYNC REPOSITORY
// ==========================================
//
// Cloud -> desktop: triggers on synced tables append to change_events. A device
// pulls events it has not acked (excluding its own pushes) and acks each one
// after applying it locally, so every event is applied once per device.
//
// Desktop -> cloud: the device pushes outbox events with client-generated ids.
// sync_inbox records each applied id, so a re-sent event (e.g. the ack was
// lost to a network drop) is acknowledged again without being re-applied.

type SyncRepository struct {
	db    *sql.DB
	redis *RedisCache
}

type SyncEvent struct {
	ID        int64           `json:"id"`
	Entity    string          `json:"entity"`
	EntityID  string          `json:"entityId"`
	Op        string          `json:"op"`
	Payload   json.RawMessage `json:"payload"`
	CreatedAt time.Time       `json:"createdAt"`
}

// SyncPushEvent is one desktop outbox entry. Payload is the local row
// (snake_case columns, booleans as 0/1 or true/false).
type SyncPushEvent struct {
	ID       string          `json:"id"`
	Entity   string          `json:"entity"`
	Op       string          `json:"op"`
	EntityID string          `json:"entityId"`
	Payload  json.RawMessage `json:"payload"`
}

const (
	SyncApplied   = "applied"
	SyncDuplicate = "duplicate"
	SyncRejected  = "rejected"
	SyncError     = "error"
)

// ErrSyncRejected marks a permanent, client-caused failure (bad data, wrong
// store). The device should stop retrying the event.
type ErrSyncRejected struct{ Msg string }

func (e ErrSyncRejected) Error() string { return e.Msg }

// Snapshot returns every category and item of the store (including
// soft-deleted rows) and marks all currently visible events as acked for the
// device, all in one REPEATABLE READ transaction so the snapshot and the acked
// set describe exactly the same state. Events still in flight are not visible
// here, stay un-acked, and are delivered by the next pull.
// SyncedTables maps each synced entity to its table and its key in the
// snapshot response. Adding an entity: add it here, add a trigger in db.go
// and an apply case below.
var SyncedTables = []struct{ Entity, Table, SnapshotKey string }{
	// Reference data the desktop needs offline (pull-only).
	{"store", "stores", "stores"},
	{"table", "tables", "tables"},
	{"table_section", "table_sections", "tableSections"},
	{"category", "categories", "categories"},
	{"item", "items", "items"},
	{"expense_category", "expense_categories", "expenseCategories"},
	{"expense", "expenses", "expenses"},
	{"raw_material", "raw_materials", "rawMaterials"},
	{"raw_material_purchase", "raw_material_purchases", "rawMaterialPurchases"},
	{"raw_material_transaction", "raw_material_transactions", "rawMaterialTransactions"},
	{"item_recipe", "item_recipes", "itemRecipes"},
	{"order", "orders", "orders"},
	{"bill", "bills", "bills"},
}

// SnapshotDays bounds order/bill history sent to a desktop: active orders
// plus the last SnapshotDays days. The cloud keeps (and serves) the rest.
const SnapshotDays = 60

// snapshotQuery returns the snapshot SELECT for a synced table ($1 = store).
func snapshotQuery(table string) string {
	switch table {
	case "stores":
		return `SELECT to_jsonb(t) FROM stores t WHERE t.id = $1`
	case "orders":
		return `SELECT to_jsonb(o) || jsonb_build_object('items', COALESCE(
		          (SELECT jsonb_agg(to_jsonb(oi) ORDER BY oi.id) FROM order_items oi WHERE oi.order_id = o.id), '[]'::jsonb))
		        FROM orders o WHERE o.store_id = $1
		          AND (o.status = 'active' OR o.created_at >= NOW() - INTERVAL '` + fmt.Sprint(SnapshotDays) + ` days')`
	case "bills":
		return `SELECT to_jsonb(b) || jsonb_build_object('lines', COALESCE(
		          (SELECT jsonb_agg(to_jsonb(bl) ORDER BY bl.id) FROM bill_lines bl WHERE bl.bill_id = b.id), '[]'::jsonb))
		        FROM bills b WHERE b.store_id = $1
		          AND (b.generated_at >= NOW() - INTERVAL '` + fmt.Sprint(SnapshotDays) + ` days'
		               OR b.order_id IN (SELECT id FROM orders WHERE store_id = $1 AND status = 'active'))`
	}
	return `SELECT to_jsonb(t) FROM ` + table + ` t WHERE t.store_id = $1`
}

func tableForEntity(entity string) (string, bool) {
	for _, t := range SyncedTables {
		if t.Entity == entity {
			return t.Table, true
		}
	}
	return "", false
}

func (r *SyncRepository) Snapshot(ctx context.Context, storeID, deviceID string) (map[string][]json.RawMessage, error) {
	tx, err := r.db.BeginTx(ctx, &sql.TxOptions{Isolation: sql.LevelRepeatableRead})
	if err != nil {
		return nil, err
	}
	defer tx.Rollback()

	collect := func(q string) ([]json.RawMessage, error) {
		rows, err := tx.QueryContext(ctx, q, storeID)
		if err != nil {
			return nil, err
		}
		defer rows.Close()
		out := []json.RawMessage{}
		for rows.Next() {
			var raw []byte
			if err := rows.Scan(&raw); err != nil {
				return nil, err
			}
			out = append(out, json.RawMessage(raw))
		}
		return out, rows.Err()
	}

	out := map[string][]json.RawMessage{}
	for _, t := range SyncedTables {
		// Table names come from the fixed list above, never from input.
		rows, err := collect(snapshotQuery(t.Table))
		if err != nil {
			return nil, err
		}
		out[t.SnapshotKey] = rows
	}
	if _, err = tx.ExecContext(ctx, `
		INSERT INTO change_event_acks (device_id, event_id)
		SELECT $2, id FROM change_events WHERE store_id = $1
		ON CONFLICT DO NOTHING`, storeID, deviceID); err != nil {
		return nil, err
	}
	return out, tx.Commit()
}

// Pull returns up to limit un-acked events for the device, oldest first.
func (r *SyncRepository) Pull(ctx context.Context, storeID, deviceID string, limit int) ([]SyncEvent, error) {
	rows, err := r.db.QueryContext(ctx, `
		SELECT e.id, e.entity, e.entity_id, e.op, e.payload, e.created_at
		FROM change_events e
		WHERE e.store_id = $1
		  AND e.origin_device IS DISTINCT FROM $2
		  AND NOT EXISTS (SELECT 1 FROM change_event_acks a WHERE a.device_id = $2 AND a.event_id = e.id)
		ORDER BY e.id
		LIMIT $3`, storeID, deviceID, limit)
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	events := []SyncEvent{}
	for rows.Next() {
		var e SyncEvent
		var payload []byte
		if err := rows.Scan(&e.ID, &e.Entity, &e.EntityID, &e.Op, &payload, &e.CreatedAt); err != nil {
			return nil, err
		}
		e.Payload = payload
		events = append(events, e)
	}
	return events, rows.Err()
}

// Ack records that the device applied the given events. Ids that don't
// belong to the store are ignored; re-acks are no-ops.
func (r *SyncRepository) Ack(ctx context.Context, storeID, deviceID string, ids []int64) (int64, error) {
	if len(ids) == 0 {
		return 0, nil
	}
	res, err := r.db.ExecContext(ctx, `
		INSERT INTO change_event_acks (device_id, event_id)
		SELECT $1, id FROM change_events WHERE id = ANY($2) AND store_id = $3
		ON CONFLICT DO NOTHING`, deviceID, pq.Array(ids), storeID)
	if err != nil {
		return 0, err
	}
	return res.RowsAffected()
}

// PushedCategory / PushedItem are the fields a desktop may write.
type PushedCategory struct {
	Name        string   `json:"name"`
	Description *string  `json:"description"`
	IsActive    flexBool `json:"is_active"`
	Enabled     flexBool `json:"enabled"`
	IsFavourite flexBool `json:"is_favourite"`
	SortOrder   int      `json:"sort_order"`
}

type PushedExpenseCategory struct {
	Name        string   `json:"name"`
	Description *string  `json:"description"`
	IsActive    flexBool `json:"is_active"`
}

type PushedExpense struct {
	CategoryID    string          `json:"category_id"`
	Title         string          `json:"title"`
	Description   *string         `json:"description"`
	Amount        float64         `json:"amount"`
	ExpenseDate   string          `json:"expense_date"`
	PaymentMethod *string         `json:"payment_method"`
	ReceiptNumber *string         `json:"receipt_number"`
	Vendor        *string         `json:"vendor"`
	Attachments   json.RawMessage `json:"attachments"`
	IsActive      flexBool        `json:"is_active"`
}

// parseSyncTime accepts the timestamp shapes desktops send.
func parseSyncTime(s string) (time.Time, bool) {
	for _, layout := range []string{time.RFC3339Nano, "2006-01-02T15:04:05", "2006-01-02 15:04:05", "2006-01-02"} {
		if t, err := time.Parse(layout, s); err == nil {
			return t.UTC(), true
		}
	}
	return time.Time{}, false
}

func nullIfEmpty(s *string) interface{} {
	if s == nil || *s == "" {
		return nil
	}
	return *s
}

type PushedItem struct {
	CategoryID  string   `json:"category_id"`
	Name        string   `json:"name"`
	Description *string  `json:"description"`
	Price       float64  `json:"price"`
	HSNCode     *string  `json:"hsn_code"`
	TaxPercent  float64  `json:"tax_percent"`
	TaxCategory string   `json:"tax_category"`
	IsActive    flexBool `json:"is_active"`
	Enabled     flexBool `json:"enabled"`
	IsFavourite flexBool `json:"is_favourite"`
}

// flexBool accepts JSON true/false, 0/1 and null (SQLite stores booleans as ints).
type flexBool struct {
	Set   bool
	Value bool
}

func (b *flexBool) UnmarshalJSON(data []byte) error {
	switch string(data) {
	case "null":
		return nil
	case "true", "1":
		b.Set, b.Value = true, true
	case "false", "0":
		b.Set, b.Value = true, false
	default:
		return fmt.Errorf("invalid boolean %s", data)
	}
	return nil
}

func (b flexBool) Or(def bool) bool {
	if b.Set {
		return b.Value
	}
	return def
}

func strOrEmpty(s *string) string {
	if s == nil {
		return ""
	}
	return *s
}

// ApplyPush applies one pushed event exactly once. validate is called with
// the decoded item (if any) so handler-level GST rules are reused. The
// second return value is the canonical record id when it differs from the
// pushed one (a purchase merged into an existing batch).
func (r *SyncRepository) ApplyPush(ctx context.Context, storeID, deviceID, userID string, ev SyncPushEvent, validateItem func(*PushedItem) string) (string, string, error) {
	tx, err := r.db.BeginTx(ctx, nil)
	if err != nil {
		return SyncError, "", err
	}
	defer tx.Rollback()

	// Serialize concurrent re-sends of the same event id.
	if _, err := tx.ExecContext(ctx, `SELECT pg_advisory_xact_lock(hashtext($1))`, ev.ID); err != nil {
		return SyncError, "", err
	}
	var prevStatus string
	var prevErr sql.NullString
	err = tx.QueryRowContext(ctx, `SELECT status, error FROM sync_inbox WHERE event_id = $1`, ev.ID).Scan(&prevStatus, &prevErr)
	if err == nil {
		if prevStatus == SyncRejected {
			return SyncRejected, "", ErrSyncRejected{prevErr.String}
		}
		return SyncDuplicate, "", nil
	}
	if !errors.Is(err, sql.ErrNoRows) {
		return SyncError, "", err
	}

	var canonical string
	var applyErr error
	if isStoreEntity(ev.Entity) {
		// Not origin-tagged: the device receives the normalised row back.
		applyErr = r.applyStore(ctx, tx, storeID, userID, ev)
	} else if isTableEntity(ev.Entity) {
		// Not origin-tagged: cascades (section rename/delete) sync back too.
		if ev.EntityID == "" {
			applyErr = ErrSyncRejected{"entityId is required"}
		} else {
			applyErr = r.applyTables(ctx, tx, storeID, userID, ev)
		}
	} else if isOrderEntity(ev.Entity) {
		// Not origin-tagged: the device receives the cloud's resulting order,
		// bill and stock-consumption rows.
		if ev.EntityID == "" {
			applyErr = ErrSyncRejected{"entityId is required"}
		} else {
			applyErr = r.applyOrders(ctx, tx, storeID, deviceID, userID, ev)
		}
	} else if isInventoryEntity(ev.Entity) {
		// No origin tag: inventory has server-computed state (stock, avg
		// cost, batches), so the pushing device must receive the result too.
		if ev.EntityID == "" {
			applyErr = ErrSyncRejected{"entityId is required"}
		} else {
			canonical, applyErr = r.applyInventory(ctx, tx, storeID, userID, ev)
		}
	} else {
		// Tag trigger-generated change_events with this device so it doesn't
		// pull its own change back.
		if _, err := tx.ExecContext(ctx, `SELECT set_config('mario.sync_origin', $1, true)`, deviceID); err != nil {
			return SyncError, "", err
		}
		applyErr = r.applyEvent(ctx, tx, storeID, userID, ev, validateItem)
	}
	var rejected ErrSyncRejected
	if applyErr != nil && !errors.As(applyErr, &rejected) {
		return SyncError, "", applyErr
	}

	status, errText := SyncApplied, sql.NullString{}
	if applyErr != nil {
		// Roll back any partial write but still record the rejection so
		// re-sends get the same answer.
		tx.Rollback()
		tx, err = r.db.BeginTx(ctx, nil)
		if err != nil {
			return SyncError, "", err
		}
		defer tx.Rollback()
		status, errText = SyncRejected, sql.NullString{String: rejected.Msg, Valid: true}
	}
	if _, err := tx.ExecContext(ctx, `
		INSERT INTO sync_inbox (event_id, device_id, store_id, entity, entity_id, op, status, error)
		VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
		ON CONFLICT (event_id) DO NOTHING`,
		ev.ID, deviceID, storeID, ev.Entity, ev.EntityID, ev.Op, status, errText); err != nil {
		return SyncError, "", err
	}
	if err := tx.Commit(); err != nil {
		return SyncError, "", err
	}

	if status == SyncApplied {
		r.invalidate(ctx, storeID, ev.Entity)
		return SyncApplied, canonical, nil
	}
	return SyncRejected, "", rejected
}

func (r *SyncRepository) invalidate(ctx context.Context, storeID, entity string) {
	if r.redis == nil {
		return
	}
	if isInventoryEntity(entity) {
		// Item cost/profit derives from recipes and material costs.
		(&InventoryRepository{db: r.db, redis: r.redis}).invalidateItemCostCache(ctx, storeID)
		return
	}
	if entity == "expense_category" || entity == "expense" {
		r.redis.Delete(ctx, "expense_categories:"+storeID)
		return
	}
	// Item listings embed category names, so both change together.
	r.redis.Delete(ctx, "categories:"+storeID)
	r.redis.Delete(ctx, itemsCacheKey(storeID, false))
	r.redis.Delete(ctx, itemsCacheKey(storeID, true))
	r.redis.Delete(ctx, "items:"+storeID)
}

func (r *SyncRepository) applyEvent(ctx context.Context, tx *sql.Tx, storeID, userID string, ev SyncPushEvent, validateItem func(*PushedItem) string) error {
	if ev.EntityID == "" {
		return ErrSyncRejected{"entityId is required"}
	}
	table, known := tableForEntity(ev.Entity)
	if !known {
		return ErrSyncRejected{"unsupported entity " + ev.Entity}
	}

	// The record, if it exists, must belong to the store being synced.
	var ownerStore sql.NullString
	err := tx.QueryRowContext(ctx, `SELECT store_id FROM `+table+` WHERE id = $1 FOR UPDATE`, ev.EntityID).Scan(&ownerStore)
	exists := err == nil
	if err != nil && !errors.Is(err, sql.ErrNoRows) {
		return err
	}
	if exists && ownerStore.String != storeID {
		return ErrSyncRejected{"record belongs to another store"}
	}

	switch ev.Op {
	case "delete":
		if !exists {
			return nil // already gone — nothing to do
		}
		_, err := tx.ExecContext(ctx, `UPDATE `+table+` SET is_active = false, modified_by = $2 WHERE id = $1`, ev.EntityID, userID)
		return err
	case "upsert":
	default:
		return ErrSyncRejected{"unsupported op " + ev.Op}
	}

	switch ev.Entity {
	case "category":
		var c PushedCategory
		if err := json.Unmarshal(ev.Payload, &c); err != nil {
			return ErrSyncRejected{"invalid category payload: " + err.Error()}
		}
		if c.Name == "" {
			return ErrSyncRejected{"category name is required"}
		}
		_, err := tx.ExecContext(ctx, `
			INSERT INTO categories (id, store_id, name, description, is_active, enabled, is_favourite, sort_order, modified_by)
			VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
			ON CONFLICT (id) DO UPDATE SET
				name = EXCLUDED.name, description = EXCLUDED.description,
				is_active = EXCLUDED.is_active, enabled = EXCLUDED.enabled,
				is_favourite = EXCLUDED.is_favourite, sort_order = EXCLUDED.sort_order,
				modified_by = EXCLUDED.modified_by`,
			ev.EntityID, storeID, c.Name, strOrEmpty(c.Description), c.IsActive.Or(true), c.Enabled.Or(true),
			c.IsFavourite.Or(false), c.SortOrder, userID)
		return err

	case "item":
		var it PushedItem
		if err := json.Unmarshal(ev.Payload, &it); err != nil {
			return ErrSyncRejected{"invalid item payload: " + err.Error()}
		}
		if it.Name == "" {
			return ErrSyncRejected{"item name is required"}
		}
		if it.CategoryID != "" {
			var ok bool
			if err := tx.QueryRowContext(ctx, `SELECT EXISTS(SELECT 1 FROM categories WHERE id = $1 AND store_id = $2)`, it.CategoryID, storeID).Scan(&ok); err != nil {
				return err
			}
			if !ok {
				return ErrSyncRejected{"category not found in this store"}
			}
		}
		if validateItem != nil {
			if msg := validateItem(&it); msg != "" {
				return ErrSyncRejected{msg}
			}
		}
		var categoryID interface{}
		if it.CategoryID != "" {
			categoryID = it.CategoryID
		}
		_, err := tx.ExecContext(ctx, `
			INSERT INTO items (id, store_id, category_id, name, description, price, hsn_code, tax_percent, tax_category, is_active, enabled, is_favourite, modified_by)
			VALUES ($1, $2, $3, $4, $5, $6, $7, $8, COALESCE(NULLIF($9, ''), 'taxable'), $10, $11, $12, $13)
			ON CONFLICT (id) DO UPDATE SET
				category_id = EXCLUDED.category_id, name = EXCLUDED.name, description = EXCLUDED.description,
				price = EXCLUDED.price, hsn_code = EXCLUDED.hsn_code, tax_percent = EXCLUDED.tax_percent,
				tax_category = EXCLUDED.tax_category, is_active = EXCLUDED.is_active,
				enabled = EXCLUDED.enabled, is_favourite = EXCLUDED.is_favourite,
				modified_by = EXCLUDED.modified_by`,
			ev.EntityID, storeID, categoryID, it.Name, strOrEmpty(it.Description), it.Price, strOrEmpty(it.HSNCode),
			it.TaxPercent, it.TaxCategory, it.IsActive.Or(true), it.Enabled.Or(true), it.IsFavourite.Or(false), userID)
		return err

	case "expense_category":
		var c PushedExpenseCategory
		if err := json.Unmarshal(ev.Payload, &c); err != nil {
			return ErrSyncRejected{"invalid expense category payload: " + err.Error()}
		}
		if c.Name == "" {
			return ErrSyncRejected{"Name is required"}
		}
		_, err := tx.ExecContext(ctx, `
			INSERT INTO expense_categories (id, store_id, name, description, is_active, modified_by)
			VALUES ($1, $2, $3, $4, $5, $6)
			ON CONFLICT (id) DO UPDATE SET
				name = EXCLUDED.name, description = EXCLUDED.description,
				is_active = EXCLUDED.is_active, modified_by = EXCLUDED.modified_by`,
			ev.EntityID, storeID, c.Name, strOrEmpty(c.Description), c.IsActive.Or(true), userID)
		return err

	case "expense":
		var e PushedExpense
		if err := json.Unmarshal(ev.Payload, &e); err != nil {
			return ErrSyncRejected{"invalid expense payload: " + err.Error()}
		}
		if e.Title == "" || e.Amount == 0 {
			return ErrSyncRejected{"Title and amount are required"}
		}
		when, ok := parseSyncTime(e.ExpenseDate)
		if !ok {
			return ErrSyncRejected{"invalid expense_date " + e.ExpenseDate}
		}
		if e.CategoryID != "" {
			var ok bool
			if err := tx.QueryRowContext(ctx, `SELECT EXISTS(SELECT 1 FROM expense_categories WHERE id = $1 AND store_id = $2)`, e.CategoryID, storeID).Scan(&ok); err != nil {
				return err
			}
			if !ok {
				return ErrSyncRejected{"expense category not found in this store"}
			}
		}
		attachments := "[]"
		if len(e.Attachments) > 0 && string(e.Attachments) != "null" {
			var list []string
			if err := json.Unmarshal(e.Attachments, &list); err != nil {
				return ErrSyncRejected{"attachments must be a list of strings"}
			}
			b, _ := json.Marshal(list)
			attachments = string(b)
		}
		var categoryID interface{}
		if e.CategoryID != "" {
			categoryID = e.CategoryID
		}
		// created_by is set once, from the pushing user; updates keep it.
		_, err := tx.ExecContext(ctx, `
			INSERT INTO expenses (id, store_id, category_id, title, description, amount, expense_date,
				payment_method, receipt_number, vendor, attachments, is_active, created_by, modified_by)
			VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11::jsonb, $12, $13, $13)
			ON CONFLICT (id) DO UPDATE SET
				category_id = EXCLUDED.category_id, title = EXCLUDED.title, description = EXCLUDED.description,
				amount = EXCLUDED.amount, expense_date = EXCLUDED.expense_date,
				payment_method = EXCLUDED.payment_method, receipt_number = EXCLUDED.receipt_number,
				vendor = EXCLUDED.vendor, attachments = EXCLUDED.attachments, is_active = EXCLUDED.is_active,
				modified_by = EXCLUDED.modified_by, updated_at = CURRENT_TIMESTAMP`,
			ev.EntityID, storeID, categoryID, e.Title, strOrEmpty(e.Description), e.Amount, when,
			nullIfEmpty(e.PaymentMethod), nullIfEmpty(e.ReceiptNumber), nullIfEmpty(e.Vendor), attachments,
			e.IsActive.Or(true), userID)
		return err
	}
	return nil
}
