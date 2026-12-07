package repository

import (
	"context"
	"database/sql"
	"errors"
	"strings"

	"cafe-backend/internal/models"

	"github.com/jackc/pgx/v5/pgconn"
)

// ==========================================
// DESKTOP SYNC — TABLES & SECTIONS
// ==========================================
//
// Desktops push table/section operations that run through the same
// TableRepository code as the REST API (section rename/delete cascade to
// tables, default flag is exclusive). New tables and sections keep the id the
// desktop gave them, so its local rows and the cloud rows stay one record.
// Not origin-tagged: the resulting rows (incl. cascades) sync back to the
// pushing device as well.

const (
	entityTable   = "table"
	entitySection = "table_section"
)

func isTableEntity(e string) bool { return e == entityTable || e == entitySection }

type pushedTable struct {
	Number    float64 `json:"number"`
	Name      *string `json:"name"`
	Seats     float64 `json:"seats"`
	PositionX float64 `json:"position_x"`
	PositionY float64 `json:"position_y"`
	Section   *string `json:"section"`
}

type pushedSection struct {
	Name    string `json:"name"`
	OldName string `json:"old_name"`
	NewName string `json:"new_name"`
}

// uniqueConflict maps a Postgres unique violation to the REST API's 409
// message for the same situation.
func uniqueConflict(err error, op string) error {
	var pgErr *pgconn.PgError
	if !errors.As(err, &pgErr) || pgErr.Code != "23505" {
		return err
	}
	switch {
	case pgErr.ConstraintName == "table_sections_store_id_name_key":
		return ErrSyncRejected{"A section with this name already exists"}
	case op == "rename":
		return ErrSyncRejected{"Renaming would create tables with duplicate numbers or names in the target section"}
	case op == "delete_section":
		return ErrSyncRejected{"Deleting this section would create duplicate table numbers or names in the default section"}
	case pgErr.ConstraintName == "idx_tables_store_section_name":
		return ErrSyncRejected{"A table with this name already exists in this section"}
	default:
		return ErrSyncRejected{"A table with this number already exists in this section"}
	}
}

func (r *SyncRepository) applyTables(ctx context.Context, tx *sql.Tx, storeID, userID string, ev SyncPushEvent) error {
	tables := &TableRepository{db: r.db}

	if ev.Entity == entitySection {
		var sp pushedSection
		if err := decode(ev.Payload, &sp, "section"); err != nil {
			return err
		}
		switch ev.Op {
		case "create":
			name := strings.TrimSpace(sp.Name)
			if name == "" {
				return ErrSyncRejected{"Section name is required"}
			}
			return uniqueConflict(tables.CreateSectionTx(ctx, tx, ev.EntityID, storeID, name), "create")
		case "rename":
			if sp.NewName == "" {
				return ErrSyncRejected{"New section name is required"}
			}
			return uniqueConflict(tables.RenameSectionTx(ctx, tx, storeID, sp.OldName, sp.NewName, userID), "rename")
		case "set_default":
			if sp.Name == "" {
				return ErrSyncRejected{"Section name is required"}
			}
			return tables.SetDefaultSectionTx(ctx, tx, ev.EntityID, storeID, sp.Name, userID)
		case "delete":
			if sp.Name == "" {
				return ErrSyncRejected{"Section name required"}
			}
			return uniqueConflict(tables.DeleteSectionTx(ctx, tx, storeID, sp.Name, userID), "delete_section")
		}
		return ErrSyncRejected{"unsupported op " + ev.Op + " for table_section"}
	}

	owner, exists, err := storeOf(ctx, tx, "tables", ev.EntityID)
	if err != nil {
		return err
	}
	if exists && owner != storeID {
		return ErrSyncRejected{"record belongs to another store"}
	}
	if ev.Op == "delete" {
		if !exists {
			return nil // already gone
		}
		return tables.DeleteTx(ctx, tx, ev.EntityID)
	}
	var tp pushedTable
	if err := decode(ev.Payload, &tp, "table"); err != nil {
		return err
	}
	t := models.Table{ID: ev.EntityID, StoreID: storeID, Number: int(tp.Number), Seats: int(tp.Seats),
		Position: models.Position{X: int(tp.PositionX), Y: int(tp.PositionY)}, ModifiedBy: userID, IsActive: true}
	if tp.Name != nil {
		trimmed := strings.TrimSpace(*tp.Name)
		t.Name = &trimmed
	}
	if tp.Section != nil && *tp.Section != "" {
		t.Section = tp.Section
	}
	switch ev.Op {
	case "create":
		if exists {
			return ErrSyncRejected{"Table already exists"}
		}
		if t.Name != nil && *t.Name == "" {
			t.Name = nil
		}
		if t.Number <= 0 {
			if t.Number, err = tables.NextNumberTx(ctx, tx, storeID, t.Section); err != nil {
				return err
			}
		}
		return uniqueConflict(tables.CreateTx(ctx, tx, t), "create")
	case "update":
		if !exists {
			return ErrSyncRejected{"Table not found"}
		}
		return uniqueConflict(tables.UpdateTx(ctx, tx, t), "update")
	}
	return ErrSyncRejected{"unsupported op " + ev.Op + " for table"}
}
