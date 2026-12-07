package gst

import (
	"encoding/json"
	"os"
	"path/filepath"
	"reflect"
	"testing"
)

// Golden fixtures shared with the desktop app's Rust port of Compute
// (frontend/src-tauri/src/local_db/gst.rs). Bills issued offline on the
// desktop must match what the cloud would compute, to the paisa, so both
// implementations are checked against the same file.
//
// Regenerate after an intentional change to Compute:
//
//	UPDATE_GST_FIXTURES=1 go test ./internal/gst -run TestComputeFixtures
const fixturePath = "testdata/compute_fixtures.json"

type fixture struct {
	Name   string  `json:"name"`
	Input  Input   `json:"input"`
	Result *Result `json:"result,omitempty"`
	Error  string  `json:"error,omitempty"`
}

func fixtureInputs() []fixture {
	regular := StoreProfile{RegistrationType: RegistrationRegular, TaxEnabled: true, StateCode: "29", GSTIN: "29ABCDE1234F1Z5"}
	inclusive := regular
	inclusive.PricesIncludeTax = true
	ut := regular
	ut.StateCode = "04" // Chandigarh (UTGST)
	noState := regular
	noState.StateCode = ""
	composition := regular
	composition.RegistrationType = RegistrationComposition
	untaxed := regular
	untaxed.TaxEnabled = false

	lines := []LineInput{
		{ItemID: "a", Name: "Masala Dosa", HSN: "996331", Quantity: 3, UnitPrice: 89.5, TaxRate: 5, TaxCategory: "taxable"},
		{ItemID: "b", Name: "Filter Coffee", HSN: "996331", Quantity: 2, UnitPrice: 33.33, TaxRate: 5, TaxCategory: "taxable"},
		{ItemID: "c", Name: "Bottled Water", HSN: "2201", Quantity: 1, UnitPrice: 20, TaxRate: 18, TaxCategory: "taxable"},
		{ItemID: "d", Name: "Fresh Milk", HSN: "0401", Quantity: 2, UnitPrice: 27.75, TaxRate: 0, TaxCategory: "exempt"},
	}
	return []fixture{
		{Name: "regular exclusive mixed rates", Input: Input{Store: regular, Lines: lines}},
		{Name: "regular exclusive with odd discount", Input: Input{Store: regular, Lines: lines, Discount: 17.37}},
		{Name: "prices include tax with discount", Input: Input{Store: inclusive, Lines: lines, Discount: 10}},
		{Name: "union territory", Input: Input{Store: ut, Lines: lines[:3], Discount: 5.55}},
		{Name: "b2b intra-state buyer", Input: Input{Store: regular, Lines: lines[:2], Buyer: Buyer{GSTIN: "29AAACT2727Q1ZS", Name: "Acme"}}},
		{Name: "no store state, buyer from another state", Input: Input{Store: noState, Lines: lines[:2], Buyer: Buyer{GSTIN: "27AAACT2727Q1ZW"}}},
		{Name: "swiggy order (no tax charged, ECO)", Input: Input{Store: regular, Lines: lines[:2], OrderSource: SourceSwiggy}},
		{Name: "composition scheme", Input: Input{Store: composition, Lines: lines[:2]}},
		{Name: "tax disabled", Input: Input{Store: untaxed, Lines: lines}},
		{Name: "rounding heavy", Input: Input{Store: regular, Lines: []LineInput{
			{ItemID: "x", Name: "Item", HSN: "996331", Quantity: 7, UnitPrice: 14.29, TaxRate: 18, TaxCategory: "taxable"},
			{ItemID: "y", Name: "Item 2", HSN: "996331", Quantity: 1, UnitPrice: 0.01, TaxRate: 28, TaxCategory: "taxable"},
			{ItemID: "z", Name: "Item 3", HSN: "996331", Quantity: 3, UnitPrice: 33.333, TaxRate: 12, TaxCategory: "taxable"},
		}, Discount: 3.33}},
		{Name: "error: discount exceeds gross", Input: Input{Store: regular, Lines: lines[:1], Discount: 1000}},
		{Name: "error: no lines", Input: Input{Store: regular}},
		{Name: "error: bad buyer gstin", Input: Input{Store: regular, Lines: lines[:1], Buyer: Buyer{GSTIN: "29AAACT2727Q1ZX"}}},
	}
}

func computeAll() []fixture {
	out := fixtureInputs()
	for i := range out {
		res, err := Compute(out[i].Input)
		if err != nil {
			out[i].Error = err.Error()
		} else {
			r := res
			out[i].Result = &r
		}
	}
	return out
}

func TestComputeFixtures(t *testing.T) {
	got := computeAll()
	if os.Getenv("UPDATE_GST_FIXTURES") == "1" {
		b, _ := json.MarshalIndent(got, "", "  ")
		if err := os.MkdirAll(filepath.Dir(fixturePath), 0o755); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(fixturePath, append(b, '\n'), 0o644); err != nil {
			t.Fatal(err)
		}
		return
	}
	raw, err := os.ReadFile(fixturePath)
	if err != nil {
		t.Fatalf("read fixtures (run with UPDATE_GST_FIXTURES=1 to create): %v", err)
	}
	var want []fixture
	if err := json.Unmarshal(raw, &want); err != nil {
		t.Fatal(err)
	}
	// Compare through JSON so the check is exactly what the Rust side sees.
	gb, _ := json.Marshal(got)
	var gotNorm []fixture
	_ = json.Unmarshal(gb, &gotNorm)
	if !reflect.DeepEqual(gotNorm, want) {
		t.Fatalf("Compute output differs from %s — if intentional, regenerate and re-run the Rust tests", fixturePath)
	}
}
