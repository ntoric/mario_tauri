package repository

import (
	"context"
	"database/sql"
	"encoding/json"
	"errors"
	"time"

	"cafe-backend/internal/models"

	"github.com/google/uuid"
)

// ==========================================
// DESKTOP SYNC — INVENTORY (raw materials, purchases, stock ledger, recipes)
// ==========================================
//
// Unlike menu/expense rows, inventory has derived state (current_stock,
// stock_after, avg_cost, FIFO remaining_qty) and a purchase can merge into an
// existing batch. Desktops therefore push *operations*, which are applied here
// with the same repository code the REST API uses, inside the push
// transaction (so each event is still applied exactly once). The resulting
// rows are NOT tagged with the pushing device, so the authoritative values
// flow back to every device, including the one that pushed.

const (
	entityRawMaterial = "raw_material"
	entityPurchase    = "raw_material_purchase"
	entityStockTxn    = "raw_material_transaction"
	entityRecipe      = "item_recipe"
)

// isInventoryEntity reports entities handled by applyInventory.
func isInventoryEntity(e string) bool {
	switch e {
	case entityRawMaterial, entityPurchase, entityStockTxn, entityRecipe:
		return true
	}
	return false
}

var manualTxnTypes = map[string]bool{"usage": true, "wastage": true, "adjustment": true}

type pushedMaterial struct {
	Name            string  `json:"name"`
	Unit            string  `json:"unit"`
	Description     string  `json:"description"`
	MinStock        float64 `json:"min_stock"`
	AvgCost         float64 `json:"avg_cost"`
	OpeningStock    float64 `json:"opening_stock"`
	OpeningTxnID    string  `json:"opening_txn_id"`
	TransactionDate string  `json:"transaction_date"`
}

type pushedPurchase struct {
	TxnID         string  `json:"txn_id"`
	MaterialID    string  `json:"material_id"`
	Quantity      float64 `json:"quantity"`
	UnitCost      float64 `json:"unit_cost"`
	TotalCost     float64 `json:"total_cost"`
	Vendor        string  `json:"vendor"`
	InvoiceNumber string  `json:"invoice_number"`
	PurchaseDate  string  `json:"purchase_date"`
	PaymentMethod string  `json:"payment_method"`
	Notes         string  `json:"notes"`
	ExpiryDate    string  `json:"expiry_date"`
}

type pushedStockTxn struct {
	MaterialID      string  `json:"material_id"`
	Type            string  `json:"type"`
	Quantity        float64 `json:"quantity"` // signed delta, as recorded on the device
	UnitCost        float64 `json:"unit_cost"`
	Notes           string  `json:"notes"`
	TransactionDate string  `json:"transaction_date"`
}

type pushedRecipe struct {
	Lines []struct {
		MaterialID string  `json:"material_id"`
		Quantity   float64 `json:"quantity"`
	} `json:"lines"`
}

func decode(payload json.RawMessage, v interface{}, what string) error {
	if err := json.Unmarshal(payload, v); err != nil {
		return ErrSyncRejected{"invalid " + what + " payload: " + err.Error()}
	}
	return nil
}

func timeOrNow(s string) (time.Time, error) {
	if s == "" {
		return time.Now(), nil
	}
	t, ok := parseSyncTime(s)
	if !ok {
		return time.Time{}, ErrSyncRejected{"invalid date " + s}
	}
	return t, nil
}

// storeOf returns the store of a row (or "" if missing) and locks it.
func storeOf(ctx context.Context, tx *sql.Tx, table, id string) (string, bool, error) {
	var store sql.NullString
	err := tx.QueryRowContext(ctx, `SELECT store_id FROM `+table+` WHERE id = $1 FOR UPDATE`, id).Scan(&store)
	if errors.Is(err, sql.ErrNoRows) {
		return "", false, nil
	}
	return store.String, err == nil, err
}

// activeMaterialInStore validates a material reference like the REST handlers.
func activeMaterialInStore(ctx context.Context, tx *sql.Tx, materialID, storeID string) error {
	var ok bool
	if err := tx.QueryRowContext(ctx,
		`SELECT EXISTS(SELECT 1 FROM raw_materials WHERE id = $1 AND store_id = $2 AND is_active = true)`,
		materialID, storeID).Scan(&ok); err != nil {
		return err
	}
	if !ok {
		return ErrSyncRejected{"Invalid material"}
	}
	return nil
}

// resolveAlias maps a device-side purchase id to the batch it was merged into.
func resolveAlias(ctx context.Context, tx *sql.Tx, storeID, id string) (string, error) {
	var canonical string
	err := tx.QueryRowContext(ctx,
		`SELECT canonical_id FROM sync_id_aliases WHERE store_id = $1 AND alias_id = $2`, storeID, id).Scan(&canonical)
	if errors.Is(err, sql.ErrNoRows) {
		return id, nil
	}
	return canonical, err
}

// applyInventory applies one inventory operation. It returns the canonical
// id of the affected record when it differs from the pushed one (a purchase
// merged into an existing batch).
func (r *SyncRepository) applyInventory(ctx context.Context, tx *sql.Tx, storeID, userID string, ev SyncPushEvent) (string, error) {
	inv := &InventoryRepository{db: r.db, redis: r.redis}

	switch ev.Entity {
	// ------------------------------------------------------------ materials
	case entityRawMaterial:
		owner, exists, err := storeOf(ctx, tx, "raw_materials", ev.EntityID)
		if err != nil {
			return "", err
		}
		if exists && owner != storeID {
			return "", ErrSyncRejected{"record belongs to another store"}
		}
		if ev.Op == "delete" {
			if !exists {
				return "", nil
			}
			return "", inv.DeleteMaterialTx(ctx, tx, ev.EntityID, userID)
		}
		var m pushedMaterial
		if err := decode(ev.Payload, &m, "raw material"); err != nil {
			return "", err
		}
		if m.Name == "" {
			return "", ErrSyncRejected{"Name is required"}
		}
		if m.Unit == "" {
			m.Unit = "pcs"
		}
		if m.OpeningStock < 0 || m.MinStock < 0 || m.AvgCost < 0 {
			return "", ErrSyncRejected{"Stock values cannot be negative"}
		}
		model := models.RawMaterial{ID: ev.EntityID, StoreID: storeID, Name: m.Name, Unit: m.Unit,
			Description: m.Description, MinStock: m.MinStock, AvgCost: m.AvgCost, CreatedBy: userID, ModifiedBy: userID}
		switch ev.Op {
		case "update":
			if !exists {
				return "", ErrSyncRejected{"Raw material not found"}
			}
			return "", inv.UpdateMaterialTx(ctx, tx, model)
		case "create":
			if exists { // defensive: treat a repeated create as an update
				return "", inv.UpdateMaterialTx(ctx, tx, model)
			}
			var opening *models.RawMaterialTransaction
			if m.OpeningStock != 0 {
				when, err := timeOrNow(m.TransactionDate)
				if err != nil {
					return "", err
				}
				id := m.OpeningTxnID
				if id == "" {
					id = uuid.New().String()
				}
				opening = &models.RawMaterialTransaction{ID: id, StoreID: storeID, MaterialID: ev.EntityID,
					Type: "adjustment", Quantity: m.OpeningStock, Notes: "Opening stock", TransactionDate: when, CreatedBy: userID}
			}
			return "", inv.CreateMaterialTx(ctx, tx, model, opening)
		}

	// ------------------------------------------------------------ purchases
	case entityPurchase:
		id, err := resolveAlias(ctx, tx, storeID, ev.EntityID)
		if err != nil {
			return "", err
		}
		if ev.Op == "delete" {
			owner, exists, err := storeOf(ctx, tx, "raw_material_purchases", id)
			if err != nil || !exists {
				return "", err
			}
			if owner != storeID {
				return "", ErrSyncRejected{"record belongs to another store"}
			}
			_, err = inv.DeletePurchaseTx(ctx, tx, id, userID)
			return "", err
		}
		var p pushedPurchase
		if err := decode(ev.Payload, &p, "purchase"); err != nil {
			return "", err
		}
		if p.Quantity <= 0 {
			return "", ErrSyncRejected{"Material and a quantity greater than zero are required"}
		}
		if p.UnitCost < 0 {
			return "", ErrSyncRejected{"Unit cost cannot be negative"}
		}
		if p.TotalCost <= 0 {
			p.TotalCost = p.Quantity * p.UnitCost
		}
		if p.ExpiryDate != "" {
			if _, err := time.Parse("2006-01-02", p.ExpiryDate); err != nil {
				return "", ErrSyncRejected{"Invalid expiry date (use YYYY-MM-DD)"}
			}
		}
		model := models.RawMaterialPurchase{ID: id, StoreID: storeID, MaterialID: p.MaterialID, Quantity: p.Quantity,
			UnitCost: p.UnitCost, TotalCost: p.TotalCost, Vendor: p.Vendor, InvoiceNumber: p.InvoiceNumber,
			PaymentMethod: p.PaymentMethod, Notes: p.Notes, ExpiryDate: p.ExpiryDate, CreatedBy: userID, ModifiedBy: userID}

		if ev.Op == "update" {
			var oldMaterial, owner string
			var active bool
			var oldDate time.Time
			err := tx.QueryRowContext(ctx, `SELECT material_id, store_id, is_active, purchase_date FROM raw_material_purchases WHERE id = $1 FOR UPDATE`, id).
				Scan(&oldMaterial, &owner, &active, &oldDate)
			if errors.Is(err, sql.ErrNoRows) || (err == nil && !active) {
				return "", ErrSyncRejected{"Purchase not found"}
			}
			if err != nil {
				return "", err
			}
			if owner != storeID {
				return "", ErrSyncRejected{"record belongs to another store"}
			}
			if model.MaterialID == "" {
				model.MaterialID = oldMaterial
			}
			if model.MaterialID != oldMaterial {
				if err := activeMaterialInStore(ctx, tx, model.MaterialID, storeID); err != nil {
					return "", err
				}
			}
			model.PurchaseDate = oldDate
			if p.PurchaseDate != "" {
				if model.PurchaseDate, err = timeOrNow(p.PurchaseDate); err != nil {
					return "", err
				}
			}
			return "", inv.UpdatePurchaseTx(ctx, tx, model, oldMaterial)
		}
		if ev.Op != "create" {
			break
		}
		if p.MaterialID == "" {
			return "", ErrSyncRejected{"Material and a quantity greater than zero are required"}
		}
		if err := activeMaterialInStore(ctx, tx, p.MaterialID, storeID); err != nil {
			return "", err
		}
		if model.PurchaseDate, err = timeOrNow(p.PurchaseDate); err != nil {
			return "", err
		}
		txnID := p.TxnID
		if txnID == "" {
			txnID = uuid.New().String()
		}
		txn := models.RawMaterialTransaction{ID: txnID, StoreID: storeID, MaterialID: p.MaterialID, Type: "purchase",
			Quantity: p.Quantity, Notes: p.Notes, TransactionDate: model.PurchaseDate, CreatedBy: userID}
		batch, err := inv.CreatePurchaseTx(ctx, tx, model, txn)
		if err != nil {
			return "", err
		}
		if batch != ev.EntityID {
			// Merged into an existing batch: later ops for the device's id
			// (update/delete pushed before it saw the merge) resolve here.
			if _, err := tx.ExecContext(ctx, `
				INSERT INTO sync_id_aliases (store_id, alias_id, canonical_id) VALUES ($1, $2, $3)
				ON CONFLICT (alias_id) DO UPDATE SET canonical_id = EXCLUDED.canonical_id`,
				storeID, ev.EntityID, batch); err != nil {
				return "", err
			}
			return batch, nil
		}
		return "", nil

	// ---------------------------------------------------------- stock ledger
	case entityStockTxn:
		owner, exists, err := storeOf(ctx, tx, "raw_material_transactions", ev.EntityID)
		if err != nil {
			return "", err
		}
		if exists && owner != storeID {
			return "", ErrSyncRejected{"record belongs to another store"}
		}
		if ev.Op == "delete" {
			if !exists {
				return "", nil
			}
			var typ string
			if err := tx.QueryRowContext(ctx, `SELECT type FROM raw_material_transactions WHERE id = $1`, ev.EntityID).Scan(&typ); err != nil {
				return "", err
			}
			if typ == "purchase" {
				return "", ErrSyncRejected{"Purchase entries must be deleted from the purchases list"}
			}
			return "", inv.DeleteTransactionTx(ctx, tx, ev.EntityID, userID)
		}
		if ev.Op != "create" {
			break
		}
		if exists {
			return "", nil // already recorded
		}
		var t pushedStockTxn
		if err := decode(ev.Payload, &t, "stock transaction"); err != nil {
			return "", err
		}
		if t.MaterialID == "" || !manualTxnTypes[t.Type] {
			return "", ErrSyncRejected{"Material and a valid type (usage, wastage, adjustment) are required"}
		}
		if (t.Type == "usage" || t.Type == "wastage") && t.Quantity >= 0 {
			return "", ErrSyncRejected{"Quantity must be greater than zero"}
		}
		if err := activeMaterialInStore(ctx, tx, t.MaterialID, storeID); err != nil {
			return "", err
		}
		when, err := timeOrNow(t.TransactionDate)
		if err != nil {
			return "", err
		}
		return "", inv.CreateTransactionTx(ctx, tx, models.RawMaterialTransaction{ID: ev.EntityID, StoreID: storeID,
			MaterialID: t.MaterialID, Type: t.Type, Quantity: t.Quantity, UnitCost: t.UnitCost, Notes: t.Notes,
			TransactionDate: when, CreatedBy: userID})

	// --------------------------------------------------------------- recipes
	case entityRecipe:
		// entityId is the item; the op replaces its whole recipe.
		if ev.Op != "set" {
			break
		}
		owner, exists, err := storeOf(ctx, tx, "items", ev.EntityID)
		if err != nil {
			return "", err
		}
		if !exists || owner != storeID {
			return "", ErrSyncRejected{"Item not found in this store"}
		}
		var rc pushedRecipe
		if err := decode(ev.Payload, &rc, "recipe"); err != nil {
			return "", err
		}
		seen := map[string]bool{}
		lines := make([]models.ItemRecipeLineInput, 0, len(rc.Lines))
		for _, l := range rc.Lines {
			if l.MaterialID == "" || l.Quantity <= 0 {
				return "", ErrSyncRejected{"Each recipe line needs a material and a quantity greater than zero"}
			}
			if seen[l.MaterialID] {
				return "", ErrSyncRejected{"Duplicate material in recipe"}
			}
			seen[l.MaterialID] = true
			if err := activeMaterialInStore(ctx, tx, l.MaterialID, storeID); err != nil {
				return "", ErrSyncRejected{"Invalid material in recipe"}
			}
			lines = append(lines, models.ItemRecipeLineInput{MaterialID: l.MaterialID, Quantity: l.Quantity})
		}
		return "", inv.SetItemRecipeTx(ctx, tx, storeID, ev.EntityID, lines, userID)
	}
	return "", ErrSyncRejected{"unsupported op " + ev.Op + " for " + ev.Entity}
}
