package repository

import (
	"context"
	"database/sql"
	"encoding/json"
	"errors"
)

// ==========================================
// DESKTOP SYNC — BUSINESS DETAILS & SETTINGS
// ==========================================
//
// A desktop pushes edits to its store (business details, tax/GST, printer and
// billing settings) as a "store" "update" event whose payload is the same
// camelCase patch PUT /stores/:id takes. Only the fields that changed are
// sent, so concurrent edits to different fields on the web and the desktop
// both survive. BuildStoreUpdates applies the REST rules (role-limited keys,
// GST validation and normalisation). Not origin-tagged: the device receives
// the normalised row back.

const entityStore = "store"

func isStoreEntity(e string) bool { return e == entityStore }

func (r *SyncRepository) applyStore(ctx context.Context, tx *sql.Tx, storeID, userID string, ev SyncPushEvent) error {
	if ev.Op != "update" {
		return ErrSyncRejected{"unsupported op " + ev.Op + " for store"}
	}
	if ev.EntityID != storeID {
		return ErrSyncRejected{"record belongs to another store"}
	}
	var raw map[string]interface{}
	if err := json.Unmarshal(ev.Payload, &raw); err != nil || raw == nil {
		return ErrSyncRejected{"invalid store payload"}
	}
	var role string
	if err := tx.QueryRowContext(ctx, `SELECT role FROM users WHERE id = $1`, userID).Scan(&role); err != nil {
		if errors.Is(err, sql.ErrNoRows) {
			return ErrSyncRejected{"user not found"}
		}
		return err
	}
	stores := &StoreRepository{db: r.db}
	existing, err := stores.GetByIDTx(ctx, tx, storeID)
	if err != nil {
		return err
	}
	if existing == nil {
		return ErrSyncRejected{"Store not found"}
	}
	updates, errMsg := BuildStoreUpdates(raw, role, existing)
	if errMsg != "" {
		return ErrSyncRejected{errMsg}
	}
	if len(updates) == 0 {
		return nil
	}
	updates["modified_by"] = userID
	return stores.UpdateTx(ctx, tx, storeID, updates)
}
