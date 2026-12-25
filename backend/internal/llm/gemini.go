package llm

import (
	"context"
	"errors"
	"fmt"
	"net/url"
	"strings"
)

func geminiHeaders(cfg Config) map[string]string {
	return map[string]string{"x-goog-api-key": cfg.APIKey}
}

func geminiGenerate(ctx context.Context, cfg Config, prompt string, files []File) (string, error) {
	parts := []map[string]interface{}{{"text": prompt}}
	for _, f := range files {
		parts = append(parts, map[string]interface{}{
			"inline_data": map[string]string{"mime_type": f.MimeType, "data": f.Data},
		})
	}
	body := map[string]interface{}{
		"contents": []map[string]interface{}{{"parts": parts}},
		"generationConfig": map[string]interface{}{
			"responseMimeType": "application/json",
			"temperature":      0,
		},
	}
	var resp struct {
		Candidates []struct {
			FinishReason string `json:"finishReason"`
			Content      struct {
				Parts []struct {
					Text string `json:"text"`
				} `json:"parts"`
			} `json:"content"`
		} `json:"candidates"`
		PromptFeedback struct {
			BlockReason string `json:"blockReason"`
		} `json:"promptFeedback"`
	}
	// The list endpoint returns names prefixed with "models/".
	model := url.PathEscape(strings.TrimPrefix(cfg.Model, "models/"))
	if err := doJSON(ctx, cfg.BaseURL+"/models/"+model+":generateContent", geminiHeaders(cfg), body, &resp); err != nil {
		return "", err
	}
	if len(resp.Candidates) == 0 {
		if resp.PromptFeedback.BlockReason != "" {
			return "", fmt.Errorf("request blocked: %s", resp.PromptFeedback.BlockReason)
		}
		return "", errors.New("the provider returned no candidates")
	}
	if resp.Candidates[0].FinishReason == "MAX_TOKENS" {
		return "", errTruncated
	}
	var b strings.Builder
	for _, p := range resp.Candidates[0].Content.Parts {
		b.WriteString(p.Text)
	}
	return b.String(), nil
}

func geminiModels(ctx context.Context, cfg Config) ([]Model, error) {
	var resp struct {
		Models []struct {
			Name                       string   `json:"name"`
			DisplayName                string   `json:"displayName"`
			SupportedGenerationMethods []string `json:"supportedGenerationMethods"`
		} `json:"models"`
	}
	if err := doJSON(ctx, cfg.BaseURL+"/models?pageSize=1000", geminiHeaders(cfg), nil, &resp); err != nil {
		return nil, err
	}
	models := []Model{}
	for _, m := range resp.Models {
		if !contains(m.SupportedGenerationMethods, "generateContent") {
			continue
		}
		id := strings.TrimPrefix(m.Name, "models/")
		name := m.DisplayName
		if name == "" {
			name = id
		}
		models = append(models, Model{ID: id, Name: name})
	}
	return models, nil
}
