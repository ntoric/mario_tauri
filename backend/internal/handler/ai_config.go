package handler

import (
	"context"
	"net/http"
	"strings"

	"cafe-backend/internal/llm"
	"cafe-backend/internal/models"
)

// aiConfig loads a provider's saved settings with defaults applied.
func (h *Handler) aiConfig(ctx context.Context, p llm.Provider) (llm.Config, error) {
	apiKey, model, baseURL, err := h.Repo.AIConfig.Get(ctx, p.ID)
	if err != nil {
		return llm.Config{}, err
	}
	if model == "" {
		model = p.DefaultModel
	}
	if baseURL == "" || !p.CustomBaseURL {
		baseURL = p.BaseURL
	}
	return llm.Config{Provider: p.ID, APIKey: h.decryptSetting(apiKey), Model: model, BaseURL: baseURL}, nil
}

// activeAIProvider returns the provider selected for menu parsing. Gemini is
// the default because it was the only provider before one could be selected.
func (h *Handler) activeAIProvider(ctx context.Context) (llm.Provider, error) {
	id, err := h.Repo.AIConfig.GetActiveProvider(ctx)
	if err != nil {
		return llm.Provider{}, err
	}
	p, ok := llm.Lookup(id)
	if !ok {
		p, _ = llm.Lookup(llm.Gemini)
	}
	return p, nil
}

func (h *Handler) activeAIConfig(ctx context.Context) (llm.Config, error) {
	p, err := h.activeAIProvider(ctx)
	if err != nil {
		return llm.Config{}, err
	}
	return h.aiConfig(ctx, p)
}

// readAIConfig decodes and validates the provider settings in a request body,
// writing the error response and returning ok=false when they are invalid.
func (h *Handler) readAIConfig(w http.ResponseWriter, r *http.Request) (cfg llm.Config, ok bool) {
	var req models.AIConfigRequest
	if err := h.readJSON(r, &req); err != nil {
		h.writeError(w, http.StatusBadRequest, "Invalid JSON payload")
		return cfg, false
	}
	p, found := llm.Lookup(req.Provider)
	if !found {
		h.writeError(w, http.StatusBadRequest, "Unknown AI provider")
		return cfg, false
	}
	cfg = llm.Config{
		Provider: p.ID,
		APIKey:   strings.TrimSpace(req.APIKey),
		Model:    strings.TrimSpace(req.Model),
	}
	if p.CustomBaseURL {
		baseURL, err := llm.NormalizeBaseURL(p.ID, req.BaseURL)
		if err != nil {
			h.writeError(w, http.StatusBadRequest, err.Error())
			return cfg, false
		}
		cfg.BaseURL = baseURL
	}
	return cfg, true
}

// GetAIConfig handles GET /api/system/ai-config (superadmin only)
func (h *Handler) GetAIConfig(w http.ResponseWriter, r *http.Request) {
	if _, ok := h.requireSuperadmin(w, r); !ok {
		return
	}
	active, err := h.activeAIProvider(r.Context())
	if err != nil {
		h.writeError(w, http.StatusInternalServerError, err.Error())
		return
	}
	resp := models.AIConfigResponse{Provider: active.ID}
	for _, p := range llm.Providers {
		cfg, err := h.aiConfig(r.Context(), p)
		if err != nil {
			h.writeError(w, http.StatusInternalServerError, err.Error())
			return
		}
		resp.Providers = append(resp.Providers, models.AIProviderConfig{
			ID:             p.ID,
			Name:           p.Name,
			APIKey:         cfg.APIKey,
			Model:          cfg.Model,
			BaseURL:        cfg.BaseURL,
			CustomBaseURL:  p.CustomBaseURL,
			APIKeyOptional: p.KeyOptional,
			SupportsPDF:    p.SupportsPDF,
		})
	}
	h.writeJSON(w, http.StatusOK, resp)
}

// UpdateAIConfig handles POST /api/system/ai-config (superadmin only). It saves
// the provider's settings and makes it the one used for menu parsing.
func (h *Handler) UpdateAIConfig(w http.ResponseWriter, r *http.Request) {
	claims, ok := h.requireSuperadmin(w, r)
	if !ok {
		return
	}
	cfg, ok := h.readAIConfig(w, r)
	if !ok {
		return
	}
	if err := cfg.Validate(); err != nil {
		h.writeError(w, http.StatusBadRequest, err.Error())
		return
	}
	if err := h.saveAIConfig(r.Context(), cfg, true, claims.ID); err != nil {
		h.writeError(w, http.StatusInternalServerError, err.Error())
		return
	}
	p, _ := llm.Lookup(cfg.Provider)
	h.writeJSON(w, http.StatusOK, map[string]interface{}{
		"message": "AI configuration saved. Menu parsing now uses " + p.Name + ".",
		"config":  models.AIConfigRequest(cfg),
	})
}

func (h *Handler) saveAIConfig(ctx context.Context, cfg llm.Config, activate bool, modifiedBy string) error {
	encKey, err := h.encryptSetting(cfg.APIKey)
	if err != nil {
		return err
	}
	return h.Repo.AIConfig.Save(ctx, cfg.Provider, encKey, cfg.Model, cfg.BaseURL, activate, modifiedBy)
}

// ListAIModels handles POST /api/system/ai-models (superadmin only). It uses
// the credentials in the request so models can be listed before saving.
func (h *Handler) ListAIModels(w http.ResponseWriter, r *http.Request) {
	if _, ok := h.requireSuperadmin(w, r); !ok {
		return
	}
	cfg, ok := h.readAIConfig(w, r)
	if !ok {
		return
	}
	list, err := llm.ListModels(r.Context(), cfg)
	if err != nil {
		h.writeError(w, http.StatusBadGateway, "Failed to load models: "+err.Error())
		return
	}
	h.writeJSON(w, http.StatusOK, map[string]interface{}{"models": list})
}

// ==========================================
// LEGACY GEMINI-ONLY ENDPOINTS
// Used by desktop versions released before multi-provider support.
// ==========================================

// GetGeminiConfig handles GET /api/system/gemini-config (superadmin only)
func (h *Handler) GetGeminiConfig(w http.ResponseWriter, r *http.Request) {
	if _, ok := h.requireSuperadmin(w, r); !ok {
		return
	}
	gemini, _ := llm.Lookup(llm.Gemini)
	cfg, err := h.aiConfig(r.Context(), gemini)
	if err != nil {
		h.writeError(w, http.StatusInternalServerError, err.Error())
		return
	}
	h.writeJSON(w, http.StatusOK, models.GeminiConfig{APIKey: cfg.APIKey, Model: cfg.Model})
}

// UpdateGeminiConfig handles POST /api/system/gemini-config (superadmin only).
// It leaves the active provider unchanged.
func (h *Handler) UpdateGeminiConfig(w http.ResponseWriter, r *http.Request) {
	claims, ok := h.requireSuperadmin(w, r)
	if !ok {
		return
	}
	var req models.GeminiConfigRequest
	if err := h.readJSON(r, &req); err != nil {
		h.writeError(w, http.StatusBadRequest, "Invalid JSON payload")
		return
	}
	gemini, _ := llm.Lookup(llm.Gemini)
	cfg := llm.Config{
		Provider: gemini.ID,
		APIKey:   strings.TrimSpace(req.APIKey),
		Model:    strings.TrimPrefix(strings.TrimSpace(req.Model), "models/"),
	}
	if cfg.Model == "" {
		cfg.Model = gemini.DefaultModel
	}
	if err := h.saveAIConfig(r.Context(), cfg, false, claims.ID); err != nil {
		h.writeError(w, http.StatusInternalServerError, err.Error())
		return
	}
	h.writeJSON(w, http.StatusOK, map[string]interface{}{
		"message": "Gemini configuration saved successfully",
		"config":  models.GeminiConfig{APIKey: cfg.APIKey, Model: cfg.Model},
	})
}

// ListGeminiModels handles GET /api/system/gemini-models (superadmin only)
func (h *Handler) ListGeminiModels(w http.ResponseWriter, r *http.Request) {
	if _, ok := h.requireSuperadmin(w, r); !ok {
		return
	}
	gemini, _ := llm.Lookup(llm.Gemini)
	cfg, err := h.aiConfig(r.Context(), gemini)
	if err != nil {
		h.writeError(w, http.StatusInternalServerError, err.Error())
		return
	}
	list, err := llm.ListModels(r.Context(), cfg)
	if err != nil {
		h.writeError(w, http.StatusBadGateway, "Failed to load models: "+err.Error())
		return
	}
	out := make([]models.GeminiModel, len(list))
	for i, m := range list {
		out[i] = models.GeminiModel{Name: m.ID, DisplayName: m.Name, SupportedGenerationMethods: []string{"generateContent"}}
	}
	h.writeJSON(w, http.StatusOK, map[string]interface{}{"models": out})
}
