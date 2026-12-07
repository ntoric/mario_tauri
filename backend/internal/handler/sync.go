package handler

import (
	"errors"
	"log"
	"net/http"
	"strconv"
	"time"

	"cafe-backend/internal/gst"
	"cafe-backend/internal/middleware"
	"cafe-backend/internal/models"
	"cafe-backend/internal/repository"
)

// ==========================================
// DESKTOP OFFLINE SYNC (categories, items, expense categories, expenses)
// ==========================================
//
//   POST /api/sync/snapshot  — full catalog for first sync of a store on a device
//   GET  /api/sync/pull      — cloud change events not yet acked by the device
//   POST /api/sync/ack       — device confirms it applied pulled events
//   POST /api/sync/push      — device sends its local changes (idempotent per event id)

const maxSyncBatch = 500

type syncStoreDevice struct {
	StoreID  string `json:"storeId"`
	DeviceID string `json:"deviceId"`
}

func (h *Handler) syncContext(w http.ResponseWriter, r *http.Request, storeID, deviceID string) (*middleware.UserClaims, string, bool) {
	claims, ok := middleware.GetUserFromContext(r.Context())
	if !ok {
		h.writeError(w, http.StatusUnauthorized, "Unauthorized")
		return nil, "", false
	}
	if deviceID == "" || len(deviceID) > 255 {
		h.writeError(w, http.StatusBadRequest, "deviceId is required")
		return nil, "", false
	}
	target, ok := h.requireStoreAccess(w, r, claims, storeID)
	if !ok {
		return nil, "", false
	}
	return claims, target, true
}

// SyncSnapshot handles POST /api/sync/snapshot
func (h *Handler) SyncSnapshot(w http.ResponseWriter, r *http.Request) {
	var req syncStoreDevice
	if err := h.readJSON(r, &req); err != nil {
		h.writeError(w, http.StatusBadRequest, "Invalid JSON payload")
		return
	}
	_, storeID, ok := h.syncContext(w, r, req.StoreID, req.DeviceID)
	if !ok {
		return
	}
	snapshot, err := h.Repo.Sync.Snapshot(r.Context(), storeID, req.DeviceID)
	if err != nil {
		h.writeError(w, http.StatusInternalServerError, err.Error())
		return
	}
	h.writeJSON(w, http.StatusOK, snapshot)
}

// SyncPull handles GET /api/sync/pull?storeId=&deviceId=&limit=
func (h *Handler) SyncPull(w http.ResponseWriter, r *http.Request) {
	q := r.URL.Query()
	_, storeID, ok := h.syncContext(w, r, q.Get("storeId"), q.Get("deviceId"))
	if !ok {
		return
	}
	limit, _ := strconv.Atoi(q.Get("limit"))
	if limit <= 0 || limit > maxSyncBatch {
		limit = 200
	}
	// Fetch one extra to report whether more are waiting.
	events, err := h.Repo.Sync.Pull(r.Context(), storeID, q.Get("deviceId"), limit+1)
	if err != nil {
		h.writeError(w, http.StatusInternalServerError, err.Error())
		return
	}
	hasMore := len(events) > limit
	if hasMore {
		events = events[:limit]
	}
	h.writeJSON(w, http.StatusOK, map[string]interface{}{"events": events, "hasMore": hasMore})
}

// SyncAck handles POST /api/sync/ack
func (h *Handler) SyncAck(w http.ResponseWriter, r *http.Request) {
	var req struct {
		syncStoreDevice
		EventIDs []int64 `json:"eventIds"`
	}
	if err := h.readJSON(r, &req); err != nil {
		h.writeError(w, http.StatusBadRequest, "Invalid JSON payload")
		return
	}
	_, storeID, ok := h.syncContext(w, r, req.StoreID, req.DeviceID)
	if !ok {
		return
	}
	if len(req.EventIDs) > maxSyncBatch {
		h.writeError(w, http.StatusBadRequest, "Too many event ids")
		return
	}
	n, err := h.Repo.Sync.Ack(r.Context(), storeID, req.DeviceID, req.EventIDs)
	if err != nil {
		h.writeError(w, http.StatusInternalServerError, err.Error())
		return
	}
	h.writeJSON(w, http.StatusOK, map[string]interface{}{"acked": n})
}

type syncPushResult struct {
	ID     string `json:"id"`
	Status string `json:"status"` // applied | duplicate | rejected | error
	Error  string `json:"error,omitempty"`
	// Set when the record ended up under another id (purchase merged into
	// an existing batch); the device drops its local copy of the pushed id.
	CanonicalID string `json:"canonicalId,omitempty"`
}

// SyncPush handles POST /api/sync/push. Events are applied in order; each is
// its own transaction and is recorded in sync_inbox, so a retried push never
// applies the same event twice. Processing stops at the first transient
// error so later events can't overtake an earlier one.
func (h *Handler) SyncPush(w http.ResponseWriter, r *http.Request) {
	var req struct {
		syncStoreDevice
		Events []repository.SyncPushEvent `json:"events"`
	}
	if err := h.readJSON(r, &req); err != nil {
		h.writeError(w, http.StatusBadRequest, "Invalid JSON payload")
		return
	}
	claims, storeID, ok := h.syncContext(w, r, req.StoreID, req.DeviceID)
	if !ok {
		return
	}
	if len(req.Events) > maxSyncBatch {
		h.writeError(w, http.StatusBadRequest, "Too many events")
		return
	}

	validateItem := func(it *repository.PushedItem) string {
		m := models.Item{TaxPercent: it.TaxPercent, TaxCategory: it.TaxCategory, HSNCode: strPtrVal(it.HSNCode)}
		msg := validateItemGSTFields(&m)
		it.TaxCategory = m.TaxCategory
		return msg
	}

	results := make([]syncPushResult, 0, len(req.Events))
	ordersChanged := false
	defer func() {
		// Refresh table status for web/mobile clients after desktop order changes.
		if ordersChanged {
			h.broadcastTableStatusUpdate(storeID, "order_updated")
		}
	}()
	for _, ev := range req.Events {
		if ev.ID == "" {
			results = append(results, syncPushResult{Status: repository.SyncRejected, Error: "event id is required"})
			continue
		}
		status, canonical, err := h.Repo.Sync.ApplyPush(r.Context(), storeID, req.DeviceID, claims.ID, ev, validateItem)
		res := syncPushResult{ID: ev.ID, Status: status, CanonicalID: canonical}
		var rejected repository.ErrSyncRejected
		switch {
		case err == nil:
		case errors.As(err, &rejected):
			res.Error = rejected.Msg
		default:
			log.Printf("[sync] push event %s failed: %v", ev.ID, err)
			res.Status, res.Error = repository.SyncError, "temporary server error"
		}
		results = append(results, res)
		if res.Status == repository.SyncApplied && (ev.Entity == "order" || ev.Entity == "bill" || ev.Entity == "table" || ev.Entity == "table_section") {
			ordersChanged = true
		}
		if res.Status == repository.SyncError {
			break
		}
	}
	h.writeJSON(w, http.StatusOK, map[string]interface{}{"results": results})
}

func strPtrVal(s *string) string {
	if s == nil {
		return ""
	}
	return *s
}

// SyncInvoiceBlock handles POST /api/sync/invoice-block: reserves a block of
// invoice numbers from the store's series for offline billing on a desktop.
func (h *Handler) SyncInvoiceBlock(w http.ResponseWriter, r *http.Request) {
	var req struct {
		syncStoreDevice
		FY   string `json:"fy"`
		Size int    `json:"size"`
	}
	if err := h.readJSON(r, &req); err != nil {
		h.writeError(w, http.StatusBadRequest, "Invalid JSON payload")
		return
	}
	claims, storeID, ok := h.syncContext(w, r, req.StoreID, req.DeviceID)
	if !ok {
		return
	}
	now := time.Now()
	current, next := gst.FYCode(now), gst.FYCode(now.AddDate(1, 0, 0))
	fy := req.FY
	if fy == "" {
		fy = current
	}
	if fy != current && fy != next {
		h.writeError(w, http.StatusBadRequest, "fy must be the current or next financial year")
		return
	}
	if req.Size <= 0 || req.Size > 500 {
		req.Size = 100
	}
	store, err := h.Repo.Store.GetByID(r.Context(), storeID)
	if err != nil || store == nil {
		h.writeError(w, http.StatusNotFound, "Store not found")
		return
	}
	block, err := h.Repo.Sync.ReserveInvoiceBlock(r.Context(), store, req.DeviceID, claims.ID, fy, req.Size)
	if err != nil {
		h.writeIssueError(w, err)
		return
	}
	h.writeJSON(w, http.StatusOK, map[string]interface{}{"block": block})
}
