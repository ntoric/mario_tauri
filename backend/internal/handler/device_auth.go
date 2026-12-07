package handler

import (
	"context"
	"log"
	"net/http"
	"strings"

	"cafe-backend/internal/models"
	"cafe-backend/internal/repository"
	"cafe-backend/internal/security"
	"cafe-backend/internal/session"
)

// ==========================================
// DESKTOP DEVICE AUTHENTICATION
// ==========================================
//
// Login always happens against the cloud. The desktop app logs in with
// username + password and additionally receives a long-lived *device key*
// (stored encrypted on the device). The key is exchanged for ordinary
// short-lived sessions, so every existing API keeps working unchanged.
//
//   POST /api/auth/device/login    username+password -> session + device key
//   POST /api/auth/device/session  device key -> fresh session (startup, 401s)
//   POST /api/auth/device/verify   periodic validity check (no session created)
//   POST /api/auth/device/revoke   logout: revoke the key (+ session)
//
// A rejected key gets 401 with code "device_key_rejected"; the desktop then
// deletes its key and signs the user out. Any other failure (network, 5xx)
// must NOT log the user out.

const deviceKeyRejectedCode = "device_key_rejected"

type deviceLoginRequest struct {
	Username   string `json:"username"`
	Password   string `json:"password"`
	DeviceID   string `json:"deviceId"`
	DeviceName string `json:"deviceName"`
}

type deviceKeyRequest struct {
	DeviceID  string `json:"deviceId"`
	DeviceKey string `json:"deviceKey"`
}

type deviceLoginResponse struct {
	Token     string             `json:"token"`
	User      models.UserSummary `json:"user"`
	DeviceKey string             `json:"deviceKey"`
}

func validDeviceID(id string) bool { return id != "" && len(id) <= 255 }

func (h *Handler) rejectDeviceKey(w http.ResponseWriter, reason, msg string) {
	h.writeJSON(w, http.StatusUnauthorized, map[string]string{
		"error":  msg,
		"code":   deviceKeyRejectedCode,
		"reason": reason,
	})
}

// userSummary builds the same user payload as Login/Me.
func (h *Handler) userSummary(ctx context.Context, user *models.User) (models.UserSummary, error) {
	var stores []models.Store
	var err error
	switch {
	case user.Role == "superadmin":
		stores, err = h.Repo.Store.GetAll(ctx, "superadmin", "", "")
	case user.Role == "business_owner":
		stores, err = h.Repo.User.GetUserStores(ctx, user.ID)
	case user.StoreID != "":
		if s, errStore := h.Repo.Store.GetByID(ctx, user.StoreID); errStore == nil && s != nil {
			stores = []models.Store{*s}
		}
	}
	return models.UserSummary{
		ID:        user.ID,
		Username:  user.Username,
		Name:      user.Name,
		Email:     user.Email,
		Role:      user.Role,
		StoreID:   user.StoreID,
		StoreName: user.StoreName,
		Stores:    stores,
		IsActive:  user.IsActive,
	}, err
}

func (h *Handler) createSession(ctx context.Context, user *models.User) (string, error) {
	return h.Sessions.Create(ctx, session.Data{
		UserID:   user.ID,
		Username: user.Username,
		Role:     user.Role,
		StoreID:  user.StoreID,
	})
}

// resolveDeviceKey validates a presented key. On rejection it writes the 401
// and returns ok=false; on server errors it writes 500 and returns ok=false.
func (h *Handler) resolveDeviceKey(w http.ResponseWriter, r *http.Request, req deviceKeyRequest) (*repository.DeviceKey, *models.User, bool) {
	ctx := r.Context()
	if !validDeviceID(req.DeviceID) || req.DeviceKey == "" {
		h.rejectDeviceKey(w, "missing", "Device key required")
		return nil, nil, false
	}
	key, err := h.Repo.DeviceKey.Find(ctx, req.DeviceKey)
	if err != nil {
		h.writeError(w, http.StatusInternalServerError, "Failed to verify device key")
		return nil, nil, false
	}
	if key == nil {
		h.rejectDeviceKey(w, "unknown", "Device key not recognised. Please sign in again.")
		return nil, nil, false
	}
	if key.Revoked {
		h.rejectDeviceKey(w, key.RevokedReason, "Your sign-in on this device has ended. Please sign in again.")
		return nil, nil, false
	}
	if key.DeviceID != req.DeviceID {
		// A key presented from another device is treated as leaked.
		_ = h.Repo.DeviceKey.Revoke(ctx, key.ID, "device_mismatch")
		log.Printf("[device-auth] key %s presented by unexpected device; revoked", key.ID)
		h.rejectDeviceKey(w, "device_mismatch", "This sign-in belongs to another device. Please sign in again.")
		return nil, nil, false
	}
	user, err := h.Repo.User.GetByID(ctx, key.UserID)
	if err != nil {
		h.writeError(w, http.StatusInternalServerError, "Failed to load user")
		return nil, nil, false
	}
	if user == nil || !user.IsActive {
		_ = h.Repo.DeviceKey.Revoke(ctx, key.ID, repository.DeviceKeyRevokedDeactivated)
		h.rejectDeviceKey(w, repository.DeviceKeyRevokedDeactivated, "Your account is no longer active.")
		return nil, nil, false
	}
	h.Repo.DeviceKey.Touch(ctx, key.ID)
	return key, user, true
}

// DeviceLogin handles POST /api/auth/device/login
func (h *Handler) DeviceLogin(w http.ResponseWriter, r *http.Request) {
	var req deviceLoginRequest
	if err := h.readJSON(r, &req); err != nil {
		h.writeError(w, http.StatusBadRequest, "Invalid JSON payload")
		return
	}
	if !validDeviceID(req.DeviceID) {
		h.writeError(w, http.StatusBadRequest, "deviceId is required")
		return
	}
	if h.Sessions == nil {
		h.writeError(w, http.StatusServiceUnavailable, "Session store unavailable")
		return
	}

	user, err := h.Repo.User.GetByUsername(r.Context(), req.Username)
	if err != nil {
		h.writeError(w, http.StatusInternalServerError, err.Error())
		return
	}
	if user == nil {
		h.writeError(w, http.StatusUnauthorized, "Invalid credentials")
		return
	}
	if ok, err := security.VerifyPassword(user.Password, req.Password); err != nil || !ok {
		h.writeError(w, http.StatusUnauthorized, "Invalid credentials")
		return
	}

	summary, err := h.userSummary(r.Context(), user)
	if err != nil {
		h.writeError(w, http.StatusInternalServerError, "Failed to load user stores: "+err.Error())
		return
	}
	token, err := h.createSession(r.Context(), user)
	if err != nil {
		h.writeError(w, http.StatusInternalServerError, "Failed to create session: "+err.Error())
		return
	}
	name := strings.TrimSpace(req.DeviceName)
	if len(name) > 255 {
		name = name[:255]
	}
	key, _, err := h.Repo.DeviceKey.Issue(r.Context(), user.ID, req.DeviceID, name)
	if err != nil {
		h.Sessions.Delete(r.Context(), token)
		h.writeError(w, http.StatusInternalServerError, "Failed to issue device key")
		return
	}
	h.writeJSON(w, http.StatusOK, deviceLoginResponse{Token: token, User: summary, DeviceKey: key})
}

// DeviceSession handles POST /api/auth/device/session
func (h *Handler) DeviceSession(w http.ResponseWriter, r *http.Request) {
	var req deviceKeyRequest
	if err := h.readJSON(r, &req); err != nil {
		h.writeError(w, http.StatusBadRequest, "Invalid JSON payload")
		return
	}
	if h.Sessions == nil {
		h.writeError(w, http.StatusServiceUnavailable, "Session store unavailable")
		return
	}
	_, user, ok := h.resolveDeviceKey(w, r, req)
	if !ok {
		return
	}
	summary, err := h.userSummary(r.Context(), user)
	if err != nil {
		h.writeError(w, http.StatusInternalServerError, "Failed to load user stores: "+err.Error())
		return
	}
	token, err := h.createSession(r.Context(), user)
	if err != nil {
		h.writeError(w, http.StatusInternalServerError, "Failed to create session: "+err.Error())
		return
	}
	h.writeJSON(w, http.StatusOK, models.LoginResponse{Token: token, User: summary})
}

// DeviceVerify handles POST /api/auth/device/verify
func (h *Handler) DeviceVerify(w http.ResponseWriter, r *http.Request) {
	var req deviceKeyRequest
	if err := h.readJSON(r, &req); err != nil {
		h.writeError(w, http.StatusBadRequest, "Invalid JSON payload")
		return
	}
	_, user, ok := h.resolveDeviceKey(w, r, req)
	if !ok {
		return
	}
	summary, err := h.userSummary(r.Context(), user)
	if err != nil {
		h.writeError(w, http.StatusInternalServerError, "Failed to load user stores: "+err.Error())
		return
	}
	h.writeJSON(w, http.StatusOK, map[string]interface{}{"valid": true, "user": summary})
}

// DeviceRevoke handles POST /api/auth/device/revoke. Idempotent: unknown or
// already-revoked keys still return 200. Also ends the presented session.
func (h *Handler) DeviceRevoke(w http.ResponseWriter, r *http.Request) {
	var req deviceKeyRequest
	if err := h.readJSON(r, &req); err != nil {
		h.writeError(w, http.StatusBadRequest, "Invalid JSON payload")
		return
	}
	if req.DeviceKey != "" {
		key, err := h.Repo.DeviceKey.Find(r.Context(), req.DeviceKey)
		if err != nil {
			h.writeError(w, http.StatusInternalServerError, "Failed to revoke device key")
			return
		}
		if key != nil && key.DeviceID == req.DeviceID {
			if err := h.Repo.DeviceKey.Revoke(r.Context(), key.ID, repository.DeviceKeyRevokedLogout); err != nil {
				h.writeError(w, http.StatusInternalServerError, "Failed to revoke device key")
				return
			}
		}
	}
	if h.Sessions != nil {
		if parts := strings.Fields(r.Header.Get("Authorization")); len(parts) == 2 && strings.EqualFold(parts[0], "bearer") {
			h.Sessions.Delete(r.Context(), parts[1])
		}
	}
	h.writeJSON(w, http.StatusOK, map[string]string{"message": "Signed out"})
}

// revokeUserAccess ends every session and device key of a user. Used wherever
// sessions were already revoked (password change/reset, deactivate, delete).
func (h *Handler) revokeUserAccess(ctx context.Context, userID, reason string) {
	if h.Sessions != nil {
		h.Sessions.DeleteUserSessions(ctx, userID)
	}
	if err := h.Repo.DeviceKey.RevokeUser(ctx, userID, reason); err != nil {
		log.Printf("[device-auth] failed to revoke device keys for user %s: %v", userID, err)
	}
}
