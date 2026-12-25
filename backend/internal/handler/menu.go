package handler

import (
	"encoding/json"
	"fmt"
	"log"
	"net/http"
	"regexp"
	"strconv"
	"strings"
	"time"

	"cafe-backend/internal/llm"
	"cafe-backend/internal/middleware"
	"cafe-backend/internal/models"
)

// menuParsePrompt is sent to the AI model alongside the menu image/PDF. It asks for
// a strict, standardized JSON structure that the backend can parse directly.
const menuParsePrompt = `You are a menu parser. Analyze the provided menu image or PDF and extract every category, item and price exactly as printed.

Return ONLY a JSON object with this exact structure and nothing else (no markdown, no code fences, no commentary):
{
  "categories": [
    {
      "name": "<category name as printed, or 'Uncategorized' if none>",
      "description": "<short category description if present, otherwise empty string>",
      "items": [
        {
          "name": "<item name as printed>",
          "description": "<item description/subtitle if present, otherwise empty string>",
          "price": <numeric price as a number, 0 if not priced>,
          "hsnCode": "<HSN/SAC code if present, otherwise empty string>",
          "taxPercent": <tax percent as a number if present, otherwise 0>
        }
      ]
    }
  ]
}

Rules:
- Always include the "categories" array even if there is only one category.
- If the menu has no explicit categories, put all items under a single category named "Uncategorized".
- Prices must be numbers (e.g. 120, 99.5), never strings. Strip currency symbols.
- Group items under the category they belong to. Do not duplicate items.
- If item name has serial numbers or indices (e.g. "1. Item", "A. Item"), remove them and keep only the item name.
- Preserve original spelling and casing of names.
- Do not invent data that is not in the menu.`

// ==========================================
// MENU PARSE HANDLER
// ==========================================

// ParseMenuImage handles POST /api/menu/parse (superadmin only)
// It forwards the uploaded menu image(s)/PDF(s) (as base64) to the configured
// AI provider with a strict JSON prompt, parses the standardized response and returns both the
// structured menu and the raw model output for debugging. Multiple images may
// be supplied in a single request (e.g. a multi-page menu photographed as
// several pictures); they are sent in one request so the model can parse them
// together as one menu.
func (h *Handler) ParseMenuImage(w http.ResponseWriter, r *http.Request) {
	claims, ok := middleware.GetUserFromContext(r.Context())
	if !ok {
		h.writeError(w, http.StatusUnauthorized, "Unauthorized")
		return
	}
	if claims.Role != "superadmin" {
		h.writeError(w, http.StatusForbidden, "Access denied. Superadmin role required.")
		return
	}

	var req models.MenuParseRequest
	if err := h.readJSON(r, &req); err != nil {
		h.writeError(w, http.StatusBadRequest, "Invalid JSON payload")
		return
	}

	if strings.TrimSpace(req.StoreID) == "" {
		h.writeError(w, http.StatusBadRequest, "storeId is required")
		return
	}

	// Collect images. The Images array takes precedence; fall back to the
	// legacy single ImageBase64/MimeType fields for backward compatibility.
	var images []llm.File
	for _, img := range req.Images {
		mt, data := normalizeImageData(img.ImageBase64, img.MimeType)
		if data != "" {
			images = append(images, llm.File{MimeType: mt, Data: data})
		}
	}
	if len(images) == 0 && req.ImageBase64 != "" {
		mt, data := normalizeImageData(req.ImageBase64, req.MimeType)
		if data != "" {
			images = append(images, llm.File{MimeType: mt, Data: data})
		}
	}
	if len(images) == 0 {
		h.writeError(w, http.StatusBadRequest, "at least one imageBase64/images entry is required")
		return
	}

	cfg, err := h.activeAIConfig(r.Context())
	if err != nil {
		h.writeError(w, http.StatusInternalServerError, err.Error())
		return
	}
	if err := cfg.Validate(); err != nil {
		h.writeError(w, http.StatusBadRequest, err.Error()+". Set it in Developer Settings first.")
		return
	}
	provider, _ := llm.Lookup(cfg.Provider)

	// The model may take longer than the server's default read/write timeouts,
	// which would otherwise drop the connection mid-request.
	deadline := time.Now().Add(llm.Timeout + 30*time.Second)
	rc := http.NewResponseController(w)
	_ = rc.SetReadDeadline(deadline)
	_ = rc.SetWriteDeadline(deadline)

	log.Printf("[AI menu] provider=%s model=%s files=%d", cfg.Provider, cfg.Model, len(images))
	raw, err := llm.Generate(r.Context(), cfg, menuParsePrompt, images)
	if err != nil {
		log.Printf("[AI menu] provider=%s model=%s failed: %v", cfg.Provider, cfg.Model, err)
		h.writeError(w, http.StatusBadGateway, provider.Name+" request failed: "+err.Error())
		return
	}

	menu, parseErr := parseMenuText(raw)
	if parseErr != nil {
		// Return the raw response so the admin can inspect what was produced.
		menu = &models.ParsedMenu{Categories: []models.ParsedMenuCategory{}}
	}

	h.writeJSON(w, http.StatusOK, models.MenuParseResponse{
		Menu:        *menu,
		RawResponse: raw,
		Model:       cfg.Model,
		Provider:    provider.Name,
	})
}

// normalizeImageData strips an optional data:<mime>;base64, prefix and defaults
// the mime type to image/jpeg when missing.
func normalizeImageData(raw, mimeType string) (string, string) {
	mt := strings.TrimSpace(mimeType)
	data := raw
	if strings.HasPrefix(data, "data:") {
		if idx := strings.Index(data, ";base64,"); idx != -1 {
			if mt == "" {
				mt = data[len("data:"):idx]
			}
			data = data[idx+len(";base64,"):]
		}
	}
	if mt == "" {
		mt = "image/jpeg"
	}
	return mt, data
}

// looseNumber accepts a JSON number, or a string such as "120" or "₹1,200.50"
// that some models return despite the prompt. Anything else becomes 0.
type looseNumber float64

func (n *looseNumber) UnmarshalJSON(b []byte) error {
	*n = 0
	var f float64
	if json.Unmarshal(b, &f) == nil {
		*n = looseNumber(f)
		return nil
	}
	var s string
	if json.Unmarshal(b, &s) == nil {
		match := numberPattern.FindString(strings.ReplaceAll(s, ",", ""))
		if f, err := strconv.ParseFloat(match, 64); err == nil {
			*n = looseNumber(f)
		}
	}
	return nil
}

var numberPattern = regexp.MustCompile(`\d+(\.\d+)?`)

// looseString accepts a JSON string or number (e.g. an unquoted HSN code).
type looseString string

func (s *looseString) UnmarshalJSON(b []byte) error {
	var str string
	if json.Unmarshal(b, &str) == nil {
		*s = looseString(str)
		return nil
	}
	var num json.Number
	if json.Unmarshal(b, &num) == nil {
		*s = looseString(num.String())
	}
	return nil
}

// parseMenuText parses the standardized JSON menu returned by the model. It
// tolerates surrounding markdown fences and extracts the first JSON object.
func parseMenuText(raw string) (*models.ParsedMenu, error) {
	cleaned := extractJSONObject(raw)
	if cleaned == "" {
		return nil, fmt.Errorf("no JSON object found in response")
	}

	var parsed struct {
		Categories []struct {
			Name        string `json:"name"`
			Description string `json:"description"`
			Items       []struct {
				Name        string      `json:"name"`
				Description string      `json:"description"`
				Price       looseNumber `json:"price"`
				HSNCode     looseString `json:"hsnCode"`
				TaxPercent  looseNumber `json:"taxPercent"`
			} `json:"items"`
		} `json:"categories"`
	}
	if err := json.Unmarshal([]byte(cleaned), &parsed); err != nil {
		return nil, err
	}

	menu := &models.ParsedMenu{Categories: []models.ParsedMenuCategory{}}
	for _, c := range parsed.Categories {
		cat := models.ParsedMenuCategory{Name: c.Name, Description: c.Description, Items: []models.ParsedMenuItem{}}
		for _, it := range c.Items {
			cat.Items = append(cat.Items, models.ParsedMenuItem{
				Name:        it.Name,
				Description: it.Description,
				Price:       float64(it.Price),
				HSNCode:     string(it.HSNCode),
				TaxPercent:  float64(it.TaxPercent),
			})
		}
		menu.Categories = append(menu.Categories, cat)
	}
	return menu, nil
}

// extractJSONObject finds the first '{' ... '}' balanced JSON object in the
// string, stripping any markdown code fences the model might still add.
func extractJSONObject(s string) string {
	s = strings.TrimSpace(s)
	// Strip ```json or ``` fences if present.
	if strings.HasPrefix(s, "```") {
		// Remove opening fence line.
		if idx := strings.Index(s, "\n"); idx != -1 {
			s = strings.TrimSpace(s[idx+1:])
		}
		s = strings.TrimSuffix(s, "```")
		s = strings.TrimSpace(s)
	}

	start := strings.Index(s, "{")
	if start == -1 {
		return ""
	}
	depth := 0
	inStr := false
	escape := false
	for i := start; i < len(s); i++ {
		c := s[i]
		if inStr {
			if escape {
				escape = false
				continue
			}
			if c == '\\' {
				escape = true
				continue
			}
			if c == '"' {
				inStr = false
			}
			continue
		}
		switch c {
		case '"':
			inStr = true
		case '{':
			depth++
		case '}':
			depth--
			if depth == 0 {
				return s[start : i+1]
			}
		}
	}
	return ""
}

// ==========================================
// BULK MENU CREATE HANDLER
// ==========================================

// BulkCreateMenu handles POST /api/menu/bulk (superadmin only)
// It applies the provided categories and items for a store in a single
// transaction. The Mode field controls the behaviour:
//   - "add" (default):     insert all parsed categories/items.
//   - "replace":           soft-delete the entire current menu, then insert.
//   - "merge":             update matched items in place, add new items, and
//     leave untouched items as-is.
//
// The legacy ReplaceExisting bool is honoured when Mode is empty: true maps to
// "replace" and false maps to "add".
func (h *Handler) BulkCreateMenu(w http.ResponseWriter, r *http.Request) {
	claims, ok := middleware.GetUserFromContext(r.Context())
	if !ok {
		h.writeError(w, http.StatusUnauthorized, "Unauthorized")
		return
	}
	if claims.Role != "superadmin" {
		h.writeError(w, http.StatusForbidden, "Access denied. Superadmin role required.")
		return
	}

	var req models.BulkMenuRequest
	if err := h.readJSON(r, &req); err != nil {
		h.writeError(w, http.StatusBadRequest, "Invalid JSON payload")
		return
	}

	storeID := strings.TrimSpace(req.StoreID)
	if storeID == "" {
		h.writeError(w, http.StatusBadRequest, "storeId is required")
		return
	}
	if req.Categories == nil {
		req.Categories = []models.ParsedMenuCategory{}
	}

	// Resolve the import mode, honouring the legacy ReplaceExisting field.
	mode := req.Mode
	if mode == "" {
		if req.ReplaceExisting {
			mode = models.BulkMenuModeReplace
		} else {
			mode = models.BulkMenuModeAdd
		}
	}

	switch mode {
	case models.BulkMenuModeMerge:
		catsAdded, catsReused, itemsAdded, itemsUpdated, err := h.Repo.Menu.BulkMerge(r.Context(), storeID, req.Categories)
		if err != nil {
			h.writeError(w, http.StatusInternalServerError, err.Error())
			return
		}
		h.writeJSON(w, http.StatusOK, models.BulkMenuResponse{
			Message:          "Menu merged successfully",
			CategoriesAdded:  catsAdded,
			CategoriesReused: catsReused,
			ItemsAdded:       itemsAdded,
			ItemsUpdated:     itemsUpdated,
		})
	case models.BulkMenuModeReplace:
		catsAdded, itemsAdded, err := h.Repo.Menu.BulkCreate(r.Context(), storeID, true, req.Categories)
		if err != nil {
			h.writeError(w, http.StatusInternalServerError, err.Error())
			return
		}
		h.writeJSON(w, http.StatusOK, models.BulkMenuResponse{
			Message:         "Menu replaced successfully",
			CategoriesAdded: catsAdded,
			ItemsAdded:      itemsAdded,
		})
	default: // "add"
		catsAdded, itemsAdded, err := h.Repo.Menu.BulkCreate(r.Context(), storeID, false, req.Categories)
		if err != nil {
			h.writeError(w, http.StatusInternalServerError, err.Error())
			return
		}
		h.writeJSON(w, http.StatusOK, models.BulkMenuResponse{
			Message:         "Menu imported successfully",
			CategoriesAdded: catsAdded,
			ItemsAdded:      itemsAdded,
		})
	}
}
