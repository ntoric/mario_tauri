package repository

import (
	"context"
	"database/sql"
	"errors"
	"fmt"
	"math"
	"strings"
	"time"

	"cafe-backend/internal/gst"
	"cafe-backend/internal/models"

	"github.com/google/uuid"
	"github.com/lib/pq"
)

// ==========================================
// DESKTOP SYNC — ORDERS & BILLS
// ==========================================
//
// The desktop takes orders and issues bills offline and pushes them as
// operations. Order operations run through the same repository code as the
// REST API (inside the push transaction, so still exactly once), which keeps
// side effects identical: stock consumption on complete, bill cancellation
// and consumption reversal on cancel, item re-pointing on merge.
//
// Bills issued offline already carry their final invoice number, taken from
// a block this device reserved from the store's invoice series
// (ReserveInvoiceBlock), and the amounts the device computed and printed.
// The cloud verifies the number belongs to that device's block and is unused,
// checks the arithmetic, and stores the bill as issued.
//
// Order/bill events are not tagged with the pushing device, so the cloud's
// resulting state (and stock consumption rows) flows back to it.

const (
	entityOrder = "order"
	entityBill  = "bill"
)

func isOrderEntity(e string) bool { return e == entityOrder || e == entityBill }

// InvoiceBlock is a range of invoice sequence numbers owned by one device.
type InvoiceBlock struct {
	ID       string `json:"id"`
	FY       string `json:"fy"`
	Prefix   string `json:"prefix"`
	StartSeq int    `json:"startSeq"`
	EndSeq   int    `json:"endSeq"`
}

// ReserveInvoiceBlock takes the next `size` numbers of the store's invoice
// series for `fy` and assigns them to the device. Web/mobile bills keep
// drawing from the same series, so numbers interleave between devices.
func (r *SyncRepository) ReserveInvoiceBlock(ctx context.Context, store *models.Store, deviceID, userID, fy string, size int) (*InvoiceBlock, error) {
	prefix := store.InvoicePrefix
	if prefix == "" {
		prefix = "INV"
	}
	tx, err := r.db.BeginTx(ctx, nil)
	if err != nil {
		return nil, err
	}
	defer tx.Rollback()
	var last int
	var stored sql.NullString
	if err := tx.QueryRowContext(ctx, `
		INSERT INTO doc_series (store_id, doc_type, fy, prefix, last_seq) VALUES ($1, 'invoice', $2, $3, $4)
		ON CONFLICT (store_id, doc_type, fy) DO UPDATE SET last_seq = doc_series.last_seq + $4
		RETURNING last_seq, prefix`, store.ID, fy, prefix, size).Scan(&last, &stored); err != nil {
		return nil, err
	}
	if stored.Valid && stored.String != "" {
		prefix = stored.String // the series prefix is fixed for the whole FY
	}
	b := &InvoiceBlock{ID: uuid.New().String(), FY: fy, Prefix: prefix, StartSeq: last - size + 1, EndSeq: last}
	if _, err := gst.FormatDocNo(prefix, fy, b.EndSeq); err != nil {
		return nil, &BadRequestError{Msg: err.Error()}
	}
	if _, err := tx.ExecContext(ctx, `
		INSERT INTO invoice_blocks (id, store_id, device_id, fy, prefix, start_seq, end_seq, created_by)
		VALUES ($1, $2, $3, $4, $5, $6, $7, $8)`,
		b.ID, store.ID, deviceID, fy, prefix, b.StartSeq, b.EndSeq, userID); err != nil {
		return nil, err
	}
	return b, tx.Commit()
}

type pushedOrderItem struct {
	ItemID     string  `json:"item_id"`
	Quantity   float64 `json:"quantity"`
	UnitPrice  float64 `json:"unit_price"`
	TaxPercent float64 `json:"tax_percent"`
	Notes      string  `json:"notes"`
}

// pushedOrder: pointer fields are "present" in an update; absent = unchanged.
type pushedOrder struct {
	TableID        *string            `json:"table_id"`
	TableNumber    *float64           `json:"table_number"`
	TableName      *string            `json:"table_name"`
	OrderType      string             `json:"order_type"`
	CustomerName   *string            `json:"customer_name"`
	CustomerMobile *string            `json:"customer_mobile"`
	TotalAmount    *float64           `json:"total_amount"`
	TaxAmount      *float64           `json:"tax_amount"`
	DiscountAmount *float64           `json:"discount_amount"`
	PaymentMethod  string             `json:"payment_method"`
	OrderSource    string             `json:"order_source"`
	Items          *[]pushedOrderItem `json:"items"`
	CreatedAt      string             `json:"created_at"`
	// complete / cancel / merge
	Reason       string `json:"reason"`
	MergeOrderID string `json:"merge_order_id"`
}

type pushedBillLine struct {
	ItemID       string  `json:"item_id"`
	Name         string  `json:"name"`
	HSNCode      string  `json:"hsn_code"`
	Unit         string  `json:"unit"`
	TaxCategory  string  `json:"tax_category"`
	Quantity     float64 `json:"quantity"`
	UnitPrice    float64 `json:"unit_price"`
	Gross        float64 `json:"gross"`
	Discount     float64 `json:"discount"`
	TaxableValue float64 `json:"taxable_value"`
	TaxRate      float64 `json:"tax_rate"`
	CGSTRate     float64 `json:"cgst_rate"`
	CGST         float64 `json:"cgst"`
	SGSTRate     float64 `json:"sgst_rate"`
	SGST         float64 `json:"sgst"`
	IGSTRate     float64 `json:"igst_rate"`
	IGST         float64 `json:"igst"`
	Cess         float64 `json:"cess"`
	Total        float64 `json:"total"`
}

type pushedBill struct {
	OrderID           string           `json:"order_id"`
	InvoiceNo         string           `json:"invoice_no"`
	FY                string           `json:"fy"`
	InvoiceSeq        int              `json:"invoice_seq"`
	GeneratedAt       string           `json:"generated_at"`
	PaymentMethod     string           `json:"payment_method"`
	CustomerName      string           `json:"customer_name"`
	CustomerMobile    string           `json:"customer_mobile"`
	TableNumber       int              `json:"table_number"`
	TableName         string           `json:"table_name"`
	Subtotal          float64          `json:"subtotal"`
	TaxTotal          float64          `json:"tax_total"`
	Discount          float64          `json:"discount"`
	Total             float64          `json:"total"`
	TaxableValue      float64          `json:"taxable_value"`
	CGST              float64          `json:"cgst"`
	SGST              float64          `json:"sgst"`
	IGST              float64          `json:"igst"`
	Cess              float64          `json:"cess"`
	RoundOff          float64          `json:"round_off"`
	IsUTGST           bool             `json:"is_utgst"`
	PricesIncludeTax  bool             `json:"prices_include_tax"`
	DocumentType      string           `json:"document_type"`
	SupplyType        string           `json:"supply_type"`
	PlaceOfSupply     string           `json:"place_of_supply"`
	SupplierGSTIN     string           `json:"supplier_gstin"`
	SupplierStateCode string           `json:"supplier_state_code"`
	BuyerGSTIN        string           `json:"buyer_gstin"`
	BuyerName         string           `json:"buyer_name"`
	BuyerAddress      string           `json:"buyer_address"`
	BuyerStateCode    string           `json:"buyer_state_code"`
	OrderSource       string           `json:"order_source"`
	EcoGSTIN          string           `json:"eco_gstin"`
	Lines             []pushedBillLine `json:"lines"`
}

func trimOrNil(p *string) interface{} {
	if p == nil {
		return nil
	}
	if s := strings.TrimSpace(*p); s != "" {
		return s
	}
	return nil
}

// deviceTime parses a device timestamp, refusing anything implausibly far in
// the future (clock skew) by falling back to now.
func deviceTime(s string) time.Time {
	if t, ok := parseSyncTime(s); ok && t.Before(time.Now().Add(10*time.Minute)) {
		return t
	}
	return time.Now()
}

func orderItems(in []pushedOrderItem) []models.OrderItem {
	out := make([]models.OrderItem, 0, len(in))
	for _, it := range in {
		out = append(out, models.OrderItem{ItemID: it.ItemID, Quantity: int(math.Round(it.Quantity)),
			UnitPrice: it.UnitPrice, TaxPercent: it.TaxPercent, Notes: it.Notes})
	}
	return out
}

func checkItemsInStore(ctx context.Context, tx *sql.Tx, items []pushedOrderItem, storeID string) error {
	ids := make([]string, 0, len(items))
	for _, it := range items {
		if it.ItemID == "" || it.Quantity <= 0 {
			return ErrSyncRejected{"Each order item needs an item and a quantity"}
		}
		ids = append(ids, it.ItemID)
	}
	if len(ids) == 0 {
		return nil
	}
	var foreign int
	if err := tx.QueryRowContext(ctx,
		`SELECT COUNT(*) FROM unnest($1::text[]) AS x(id) WHERE NOT EXISTS (SELECT 1 FROM items WHERE id = x.id AND store_id = $2)`,
		pq.Array(ids), storeID).Scan(&foreign); err != nil {
		return err
	}
	if foreign > 0 {
		return ErrSyncRejected{"One or more items belong to a different store"}
	}
	return nil
}

func tableInStore(ctx context.Context, tx *sql.Tx, tableID, storeID string) (name sql.NullString, err error) {
	err = tx.QueryRowContext(ctx, `SELECT name FROM tables WHERE id = $1 AND store_id = $2`, tableID, storeID).Scan(&name)
	if errors.Is(err, sql.ErrNoRows) {
		return name, ErrSyncRejected{"Table not found in this store"}
	}
	return name, err
}

func orderLabel(name sql.NullString, number int) string {
	if name.Valid && name.String != "" {
		return name.String
	}
	return fmt.Sprintf("%d", number)
}

func (r *SyncRepository) applyOrders(ctx context.Context, tx *sql.Tx, storeID, deviceID, userID string, ev SyncPushEvent) error {
	orders := &OrderRepository{db: r.db}
	if ev.Entity == entityBill {
		return r.applyBill(ctx, tx, storeID, deviceID, userID, ev)
	}

	var o pushedOrder
	if err := decode(ev.Payload, &o, "order"); err != nil {
		return err
	}
	owner, exists, err := storeOf(ctx, tx, "orders", ev.EntityID)
	if err != nil {
		return err
	}
	if exists && owner != storeID {
		return ErrSyncRejected{"record belongs to another store"}
	}
	if ev.Op != "create" && !exists {
		return ErrSyncRejected{"Order not found"}
	}

	switch ev.Op {
	case "create":
		if exists {
			return ErrSyncRejected{"Order already exists"}
		}
		source := o.OrderSource
		if source == "" {
			source = gst.SourcePOS
		}
		if !gst.ValidOrderSource(source) {
			return ErrSyncRejected{"Invalid orderSource"}
		}
		model := models.Order{ID: ev.EntityID, StoreID: storeID, OrderType: o.OrderType, PaymentMethod: o.PaymentMethod,
			OrderSource: source, CreatedBy: userID}
		if o.TableID != nil && *o.TableID != "" {
			if _, err := tableInStore(ctx, tx, *o.TableID, storeID); err != nil {
				return err
			}
			model.TableID = *o.TableID
		}
		if o.TableNumber != nil {
			model.TableNumber = int(*o.TableNumber)
		}
		if o.TableName != nil {
			model.TableName = strings.TrimSpace(*o.TableName)
		}
		if o.CustomerName != nil {
			model.CustomerName = strings.TrimSpace(*o.CustomerName)
		}
		if o.CustomerMobile != nil {
			model.CustomerMobile = strings.TrimSpace(*o.CustomerMobile)
		}
		for dst, src := range map[*float64]*float64{&model.TotalAmount: o.TotalAmount, &model.TaxAmount: o.TaxAmount, &model.DiscountAmount: o.DiscountAmount} {
			if src != nil {
				*dst = *src
			}
		}
		if o.Items != nil {
			if err := checkItemsInStore(ctx, tx, *o.Items, storeID); err != nil {
				return err
			}
			model.Items = orderItems(*o.Items)
		}
		if err := orders.CreateTx(ctx, tx, model); err != nil {
			return err
		}
		// Keep the time the order was actually taken (reports, retention).
		_, err := tx.ExecContext(ctx, `UPDATE orders SET created_at = $2, updated_at = $2 WHERE id = $1`, ev.EntityID, deviceTime(o.CreatedAt))
		return err

	case "update":
		// Mirrors the REST UpdateOrder field mapping.
		updates := map[string]interface{}{"modified_by": userID}
		if o.TotalAmount != nil {
			updates["total_amount"] = *o.TotalAmount
		}
		if o.TaxAmount != nil {
			updates["tax_amount"] = *o.TaxAmount
		}
		if o.DiscountAmount != nil {
			updates["discount_amount"] = *o.DiscountAmount
		}
		if o.TableID != nil {
			if *o.TableID == "" {
				updates["table_id"], updates["table_name"] = nil, nil
			} else {
				name, err := tableInStore(ctx, tx, *o.TableID, storeID)
				if err != nil {
					return err
				}
				updates["table_id"] = *o.TableID
				if name.Valid && name.String != "" {
					updates["table_name"] = name.String
				} else {
					updates["table_name"] = nil
				}
			}
		}
		if o.TableName != nil {
			updates["table_name"] = trimOrNil(o.TableName)
		}
		if o.TableNumber != nil {
			updates["table_number"] = int(*o.TableNumber)
		}
		if o.CustomerName != nil {
			updates["customer_name"] = trimOrNil(o.CustomerName)
		}
		if o.CustomerMobile != nil {
			updates["customer_mobile"] = trimOrNil(o.CustomerMobile)
		}
		var items []models.OrderItem
		if o.Items != nil {
			if err := checkItemsInStore(ctx, tx, *o.Items, storeID); err != nil {
				return err
			}
			items = orderItems(*o.Items)
		}
		return orders.UpdateTx(ctx, tx, ev.EntityID, updates, items, o.Items != nil, userID)

	case "complete":
		pm := o.PaymentMethod
		return orders.CompleteTx(ctx, tx, ev.EntityID, pm, userID)

	case "cancel":
		var status string
		if err := tx.QueryRowContext(ctx, `SELECT status FROM orders WHERE id = $1`, ev.EntityID).Scan(&status); err != nil {
			return err
		}
		if status == "cancelled" {
			return nil // already cancelled (e.g. from another device)
		}
		// GST guard (same as REST): an invoice from a previous return period
		// must be reversed with a credit note, not cancelled.
		var fy sql.NullString
		var generated time.Time
		err := tx.QueryRowContext(ctx, `SELECT fy, generated_at FROM bills WHERE order_id = $1 AND COALESCE(status, 'active') = 'active' LIMIT 1`, ev.EntityID).
			Scan(&fy, &generated)
		if err != nil && !errors.Is(err, sql.ErrNoRows) {
			return err
		}
		if err == nil && fy.String != "" {
			now, gen := time.Now().In(gst.IST), generated.In(gst.IST)
			if gen.Year() != now.Year() || gen.Month() != now.Month() {
				return ErrSyncRejected{"This invoice belongs to a previous return period. Issue a credit note instead."}
			}
		}
		return orders.CancelTx(ctx, tx, ev.EntityID, userID, o.Reason)

	case "merge":
		other := o.MergeOrderID
		if other == "" || other == ev.EntityID {
			return ErrSyncRejected{"A different order to combine is required"}
		}
		var pName, sName sql.NullString
		var pNum, sNum int
		var otherStore string
		if err := tx.QueryRowContext(ctx, `SELECT table_name, table_number FROM orders WHERE id = $1`, ev.EntityID).Scan(&pName, &pNum); err != nil {
			return err
		}
		err := tx.QueryRowContext(ctx, `SELECT store_id, table_name, table_number FROM orders WHERE id = $1`, other).Scan(&otherStore, &sName, &sNum)
		if errors.Is(err, sql.ErrNoRows) || (err == nil && otherStore != storeID) {
			return ErrSyncRejected{"Order not found"}
		}
		if err != nil {
			return err
		}
		combined := orderLabel(pName, pNum) + " + " + orderLabel(sName, sNum)
		if err := orders.MergeOrdersTx(ctx, tx, ev.EntityID, other, combined, userID); err != nil {
			if errors.Is(err, ErrOrderNotMergeable) {
				return ErrSyncRejected{"Only active orders can be combined"}
			}
			return err
		}
		return nil
	}
	return ErrSyncRejected{"unsupported op " + ev.Op + " for order"}
}

func (r *SyncRepository) applyBill(ctx context.Context, tx *sql.Tx, storeID, deviceID, userID string, ev SyncPushEvent) error {
	if ev.Op != "issue" {
		return ErrSyncRejected{"unsupported op " + ev.Op + " for bill"}
	}
	var b pushedBill
	if err := decode(ev.Payload, &b, "bill"); err != nil {
		return err
	}
	if _, exists, err := storeOf(ctx, tx, "bills", ev.EntityID); err != nil || exists {
		return err // already stored
	}
	// The order must exist here, belong to the store, and not be billed yet.
	var orderStore string
	err := tx.QueryRowContext(ctx, `SELECT store_id FROM orders WHERE id = $1 FOR UPDATE`, b.OrderID).Scan(&orderStore)
	if errors.Is(err, sql.ErrNoRows) || (err == nil && orderStore != storeID) {
		return ErrSyncRejected{"Order not found"}
	}
	if err != nil {
		return err
	}
	var existing string
	err = tx.QueryRowContext(ctx, `SELECT id FROM bills WHERE order_id = $1 AND COALESCE(status, 'active') = 'active' LIMIT 1`, b.OrderID).Scan(&existing)
	if err == nil {
		return ErrSyncRejected{"Order already has a bill (" + existing + ")"}
	}
	if !errors.Is(err, sql.ErrNoRows) {
		return err
	}

	// The invoice number must come from a block this device reserved.
	var prefix string
	err = tx.QueryRowContext(ctx, `
		SELECT prefix FROM invoice_blocks
		WHERE store_id = $1 AND device_id = $2 AND fy = $3 AND $4 BETWEEN start_seq AND end_seq LIMIT 1`,
		storeID, deviceID, b.FY, b.InvoiceSeq).Scan(&prefix)
	if errors.Is(err, sql.ErrNoRows) {
		return ErrSyncRejected{"Invoice number " + b.InvoiceNo + " was not reserved by this device"}
	}
	if err != nil {
		return err
	}
	if want, err := gst.FormatDocNo(prefix, b.FY, b.InvoiceSeq); err != nil || want != b.InvoiceNo {
		return ErrSyncRejected{"Invoice number " + b.InvoiceNo + " does not match its series"}
	}
	var used bool
	if err := tx.QueryRowContext(ctx, `SELECT EXISTS(SELECT 1 FROM bills WHERE store_id = $1 AND invoice_no = $2 AND fy IS NOT NULL)`,
		storeID, b.InvoiceNo).Scan(&used); err != nil {
		return err
	}
	if used {
		return ErrSyncRejected{"Invoice number " + b.InvoiceNo + " is already used"}
	}

	// Arithmetic consistency of the issued document.
	if len(b.Lines) == 0 {
		return ErrSyncRejected{"Bill has no lines"}
	}
	tax := b.CGST + b.SGST + b.IGST + b.Cess
	if math.Abs(b.TaxTotal-tax) > 0.011 || math.Abs(b.Total-(b.TaxableValue+tax+b.RoundOff)) > 0.011 {
		return ErrSyncRejected{"Bill totals are inconsistent"}
	}

	pm := b.PaymentMethod
	if pm == "" {
		pm = "upi"
	}
	_, err = tx.ExecContext(ctx, `
		INSERT INTO bills (
			id, store_id, order_id, table_number, table_name, invoice_no,
			subtotal, tax_total, discount, total, payment_method, customer_name, customer_mobile,
			generated_by, generated_at, fy, invoice_seq, document_type, supply_type, place_of_supply,
			supplier_gstin, supplier_state_code, buyer_gstin, buyer_name, buyer_address, buyer_state_code,
			order_source, prices_include_tax, taxable_value, cgst, sgst, igst, cess, round_off, is_utgst, eco_gstin
		) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,$19,$20,$21,$22,$23,$24,$25,$26,$27,$28,$29,$30,$31,$32,$33,$34,$35,$36)`,
		ev.EntityID, storeID, b.OrderID, b.TableNumber, nz(b.TableName, ""), b.InvoiceNo,
		b.Subtotal, b.TaxTotal, b.Discount, b.Total, pm, nz(b.CustomerName, ""), nz(b.CustomerMobile, ""),
		userID, deviceTime(b.GeneratedAt), b.FY, b.InvoiceSeq, b.DocumentType, b.SupplyType, nz(b.PlaceOfSupply, ""),
		nz(b.SupplierGSTIN, ""), nz(b.SupplierStateCode, ""), nz(b.BuyerGSTIN, ""), nz(b.BuyerName, ""), nz(b.BuyerAddress, ""), nz(b.BuyerStateCode, ""),
		nz(b.OrderSource, "pos"), b.PricesIncludeTax, b.TaxableValue, b.CGST, b.SGST, b.IGST, b.Cess, b.RoundOff, b.IsUTGST, nz(b.EcoGSTIN, ""))
	if err != nil {
		return err
	}
	for _, l := range b.Lines {
		if _, err := tx.ExecContext(ctx, `
			INSERT INTO bill_lines (bill_id, item_id, name, hsn_code, unit, tax_category, quantity, unit_price, gross, discount, taxable_value, tax_rate, cgst_rate, cgst, sgst_rate, sgst, igst_rate, igst, cess, total)
			VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,$19,$20)`,
			ev.EntityID, nz(l.ItemID, ""), l.Name, l.HSNCode, l.Unit, nz(l.TaxCategory, "taxable"), l.Quantity, l.UnitPrice,
			l.Gross, l.Discount, l.TaxableValue, l.TaxRate, l.CGSTRate, l.CGST, l.SGSTRate, l.SGST, l.IGSTRate, l.IGST, l.Cess, l.Total); err != nil {
			return err
		}
	}
	return nil
}
