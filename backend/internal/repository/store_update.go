package repository

import (
	"math"
	"strings"

	"cafe-backend/internal/gst"
	"cafe-backend/internal/models"
)

// storeKeyMapping maps the store JSON keys clients may update to columns.
var storeKeyMapping = map[string]string{
	"name":                  "name",
	"branch":                "branch",
	"location":              "location",
	"gstin":                 "gstin",
	"fssaiNo":               "fssai_no",
	"phone":                 "phone",
	"secondaryPhone":        "secondary_phone",
	"printerName":           "printer_name",
	"printerVendorId":       "printer_vendor_id",
	"printerProductId":      "printer_product_id",
	"invoiceSize":           "invoice_size",
	"kotPrintEnabled":       "kot_print_enabled",
	"remoteBillingEnabled":  "remote_billing_enabled",
	"remotePrinterDeviceId": "remote_printer_device_id",
	"isActive":              "is_active",
	"themeColor":            "theme_color",
	"taxEnabled":            "tax_enabled",
	"defaultTaxPercent":     "default_tax_percent",
	"gstRegistrationType":   "gst_registration_type",
	"stateCode":             "state_code",
	"pricesIncludeTax":      "prices_include_tax",
	"invoicePrefix":         "invoice_prefix",
	"creditNotePrefix":      "credit_note_prefix",
	"defaultSacCode":        "default_sac_code",
	"swiggyGstin":           "swiggy_gstin",
	"zomatoGstin":           "zomato_gstin",
	"otherEcoGstin":         "other_eco_gstin",
	"dataRetentionDays":     "data_retention_days",
	"myPlanEnabled":         "my_plan_enabled",
}

var storeGSTKeys = []string{"gstin", "gstRegistrationType", "stateCode", "invoicePrefix", "creditNotePrefix",
	"defaultSacCode", "swiggyGstin", "zomatoGstin", "otherEcoGstin"}

// StoreUpdateTouchesGST reports whether a store patch needs the current
// store for GST validation.
func StoreUpdateTouchesGST(raw map[string]interface{}) bool {
	for _, k := range storeGSTKeys {
		if has(raw, k) {
			return true
		}
	}
	return false
}

// BuildStoreUpdates turns a camelCase store patch (PUT /stores/:id body or a
// desktop "store" sync event) into column updates, applying the same rules
// for both: superadmin-only keys are dropped for other roles, data retention
// must be a whole number, and GST fields are validated and normalised against
// existing (required when StoreUpdateTouchesGST). Unknown keys are ignored.
// Returns the updates or a message for a 400.
func BuildStoreUpdates(raw map[string]interface{}, role string, existing *models.Store) (map[string]interface{}, string) {
	// Dropping these for other roles both prevents privilege escalation and
	// keeps older clients that echo the full store object working unchanged.
	if role != "superadmin" {
		delete(raw, "dataRetentionDays")
		delete(raw, "myPlanEnabled")
	} else if v, exists := raw["dataRetentionDays"]; exists {
		n, ok := v.(float64)
		if !ok || n < 0 || n != math.Trunc(n) {
			return nil, "dataRetentionDays must be a non-negative integer"
		}
	}
	if StoreUpdateTouchesGST(raw) {
		norm, errMsg := ValidateGSTStoreFields(raw, existing)
		if errMsg != "" {
			return nil, errMsg
		}
		colToJSON := map[string]string{
			"gstin": "gstin", "state_code": "stateCode", "gst_registration_type": "gstRegistrationType",
			"invoice_prefix": "invoicePrefix", "credit_note_prefix": "creditNotePrefix", "default_sac_code": "defaultSacCode",
			"swiggy_gstin": "swiggyGstin", "zomato_gstin": "zomatoGstin", "other_eco_gstin": "otherEcoGstin",
		}
		for col, jsonKey := range colToJSON {
			if v, ok := norm[col]; ok {
				raw[jsonKey] = v
			}
		}
	}
	updates := make(map[string]interface{})
	for jsonKey, col := range storeKeyMapping {
		if v, exists := raw[jsonKey]; exists {
			updates[col] = v
		}
	}
	return updates, ""
}

// ValidateGSTStoreFields validates GST-related store fields present in a
// create/update payload. raw is the JSON field map (empty string/absent
// handled), existing the current store (nil on create). Returns the
// normalized column values to persist, or an error message for 400.
func ValidateGSTStoreFields(raw map[string]interface{}, existing *models.Store) (map[string]interface{}, string) {
	norm := map[string]interface{}{}

	resolvedGSTIN := ""
	resolvedState := ""
	resolvedReg := "regular"
	if existing != nil {
		resolvedGSTIN = existing.GSTIN
		resolvedState = existing.StateCode
		resolvedReg = existing.GSTRegistrationType
		if resolvedReg == "" {
			resolvedReg = "regular"
		}
	}

	gstinTouched := false
	if v, ok := raw["gstin"]; ok {
		gstinTouched = true
		s, _ := v.(string)
		s = gst.NormalizeGSTIN(s)
		if s != "" {
			if err := gst.ValidateGSTIN(s); err != nil {
				return nil, "Invalid GSTIN: " + err.Error()
			}
		}
		resolvedGSTIN = s
		norm["gstin"] = s
	}
	if v, ok := raw["stateCode"]; ok {
		s, _ := v.(string)
		s = strings.ToUpper(strings.TrimSpace(s))
		if s != "" && !gst.ValidStateCode(s) {
			return nil, "Invalid stateCode " + s
		}
		resolvedState = s
		norm["state_code"] = s
	}
	if v, ok := raw["gstRegistrationType"]; ok {
		s, _ := v.(string)
		if s == "" {
			s = "regular"
		}
		if !gst.ValidRegistrationType(s) {
			return nil, "Invalid gstRegistrationType " + s
		}
		resolvedReg = s
		norm["gst_registration_type"] = s
	}
	for _, pair := range [][2]string{{"invoicePrefix", "invoice_prefix"}, {"creditNotePrefix", "credit_note_prefix"}} {
		if v, ok := raw[pair[0]]; ok {
			s, _ := v.(string)
			s = strings.ToUpper(strings.TrimSpace(s))
			if s != "" && !gst.ValidPrefix(s) {
				return nil, "Invalid " + pair[0] + " (1-5 chars of A-Z 0-9 -)"
			}
			norm[pair[1]] = s
		}
	}
	for _, pair := range [][2]string{{"swiggyGstin", "swiggy_gstin"}, {"zomatoGstin", "zomato_gstin"}, {"otherEcoGstin", "other_eco_gstin"}} {
		if v, ok := raw[pair[0]]; ok {
			s, _ := v.(string)
			s = gst.NormalizeGSTIN(s)
			if s != "" {
				if err := gst.ValidateECOGSTIN(s); err != nil {
					return nil, "Invalid " + pair[0] + ": " + err.Error()
				}
			}
			norm[pair[1]] = s
		}
	}
	if v, ok := raw["defaultSacCode"]; ok {
		s, _ := v.(string)
		s = strings.TrimSpace(s)
		if s != "" && !gst.ValidHSNLen(s) {
			return nil, "Invalid defaultSacCode (4, 6 or 8 digits)"
		}
		norm["default_sac_code"] = s
	}

	// GSTIN ↔ state code consistency: when a GSTIN is set and no explicit
	// state code came with the request, derive it from the GSTIN; when both
	// were supplied, they must agree.
	if resolvedGSTIN != "" {
		if _, ok := raw["stateCode"]; !ok {
			norm["state_code"] = resolvedGSTIN[:2]
			resolvedState = resolvedGSTIN[:2]
		} else if resolvedState != resolvedGSTIN[:2] {
			return nil, "stateCode does not match the GSTIN state prefix"
		}
	}

	// Changing registration to a tax-paying type requires a valid GSTIN on
	// the resulting store. Legacy stores already in that state and not being
	// touched are left alone, and so are stores with tax switched off.
	taxEnabled := existing != nil && existing.TaxEnabled
	if v, ok := raw["taxEnabled"].(bool); ok {
		taxEnabled = v
	}
	if taxEnabled && (gstinTouched || has(raw, "gstRegistrationType")) &&
		(resolvedReg == gst.RegistrationRegular || resolvedReg == gst.RegistrationComposition) &&
		gst.ValidateGSTIN(resolvedGSTIN) != nil {
		return nil, "A valid GSTIN is required for registration type " + resolvedReg
	}

	return norm, ""
}

func has(m map[string]interface{}, k string) bool {
	_, ok := m[k]
	return ok
}
