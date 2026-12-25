package handler

import "testing"

func TestParseMenuTextToleratesLooseTypes(t *testing.T) {
	menu, err := parseMenuText("```json\n" + `{"categories":[{"name":"Tea","description":null,"items":[
		{"name":"A","price":"₹1,200.50","hsnCode":2106,"taxPercent":"5%"},
		{"name":"B","price":99.5,"hsnCode":"21","taxPercent":null},
		{"name":"C","price":"Rs. 40"},
		{"name":"D","price":"MRP"}]},{"name":"Empty"}]}` + "\n```")
	if err != nil {
		t.Fatal(err)
	}
	items := menu.Categories[0].Items
	if items[0].Price != 1200.5 || items[0].HSNCode != "2106" || items[0].TaxPercent != 5 {
		t.Errorf("item A = %+v", items[0])
	}
	if items[1].Price != 99.5 || items[1].HSNCode != "21" || items[2].Price != 40 || items[3].Price != 0 {
		t.Errorf("items = %+v", items)
	}
	if menu.Categories[1].Items == nil {
		t.Error("items must not be null")
	}
}
