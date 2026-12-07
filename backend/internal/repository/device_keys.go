package repository

import (
	"context"
	"crypto/rand"
	"crypto/sha256"
	"database/sql"
	"encoding/base64"
	"encoding/hex"
	"errors"

	"github.com/google/uuid"
)

// ==========================================
// DEVICE KEY REPOSITORY (desktop app credentials)
// ==========================================

type DeviceKeyRepository struct {
	db *sql.DB
}

// DeviceKey is a stored key record (never the key itself).
type DeviceKey struct {
	ID            string
	UserID        string
	DeviceID      string
	Revoked       bool
	RevokedReason string
}

const deviceKeyPrefix = "mdk_"

// Revocation reasons.
const (
	DeviceKeyRevokedLogout      = "logout"
	DeviceKeyRevokedReplaced    = "replaced"
	DeviceKeyRevokedUserChanged = "credentials_changed"
	DeviceKeyRevokedDeactivated = "user_deactivated"
	DeviceKeyRevokedUserDeleted = "user_deleted"
)

func hashDeviceKey(key string) string {
	sum := sha256.Sum256([]byte(key))
	return hex.EncodeToString(sum[:])
}

// Issue creates a new key for (user, device) and revokes any other active key
// held by that device, so one desktop has at most one live key.
func (r *DeviceKeyRepository) Issue(ctx context.Context, userID, deviceID, deviceName string) (key, id string, err error) {
	buf := make([]byte, 32)
	if _, err = rand.Read(buf); err != nil {
		return "", "", err
	}
	key = deviceKeyPrefix + base64.RawURLEncoding.EncodeToString(buf)
	id = uuid.New().String()

	tx, err := r.db.BeginTx(ctx, nil)
	if err != nil {
		return "", "", err
	}
	defer tx.Rollback()
	if _, err = tx.ExecContext(ctx, `
		UPDATE device_keys SET revoked_at = CURRENT_TIMESTAMP, revoked_reason = $2
		WHERE device_id = $1 AND revoked_at IS NULL`, deviceID, DeviceKeyRevokedReplaced); err != nil {
		return "", "", err
	}
	if _, err = tx.ExecContext(ctx, `
		INSERT INTO device_keys (id, user_id, device_id, device_name, key_hash, last_used_at)
		VALUES ($1, $2, $3, $4, $5, CURRENT_TIMESTAMP)`,
		id, userID, deviceID, deviceName, hashDeviceKey(key)); err != nil {
		return "", "", err
	}
	return key, id, tx.Commit()
}

// Find returns the key record for a presented key, or nil if unknown.
func (r *DeviceKeyRepository) Find(ctx context.Context, key string) (*DeviceKey, error) {
	var k DeviceKey
	var revokedAt sql.NullTime
	var reason sql.NullString
	err := r.db.QueryRowContext(ctx, `
		SELECT id, user_id, device_id, revoked_at, revoked_reason
		FROM device_keys WHERE key_hash = $1`, hashDeviceKey(key)).
		Scan(&k.ID, &k.UserID, &k.DeviceID, &revokedAt, &reason)
	if errors.Is(err, sql.ErrNoRows) {
		return nil, nil
	}
	if err != nil {
		return nil, err
	}
	k.Revoked = revokedAt.Valid
	k.RevokedReason = reason.String
	return &k, nil
}

// Touch records that the key was just used.
func (r *DeviceKeyRepository) Touch(ctx context.Context, id string) {
	_, _ = r.db.ExecContext(ctx, `UPDATE device_keys SET last_used_at = CURRENT_TIMESTAMP WHERE id = $1`, id)
}

// Revoke revokes one key by id (no-op if already revoked).
func (r *DeviceKeyRepository) Revoke(ctx context.Context, id, reason string) error {
	_, err := r.db.ExecContext(ctx, `
		UPDATE device_keys SET revoked_at = CURRENT_TIMESTAMP, revoked_reason = $2
		WHERE id = $1 AND revoked_at IS NULL`, id, reason)
	return err
}

// RevokeUser revokes every active key of a user.
func (r *DeviceKeyRepository) RevokeUser(ctx context.Context, userID, reason string) error {
	_, err := r.db.ExecContext(ctx, `
		UPDATE device_keys SET revoked_at = CURRENT_TIMESTAMP, revoked_reason = $2
		WHERE user_id = $1 AND revoked_at IS NULL`, userID, reason)
	return err
}
