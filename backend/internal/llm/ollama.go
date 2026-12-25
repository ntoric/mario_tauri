package llm

import (
	"context"
)

// ollamaContext is the context window requested from Ollama. Its default can
// be as low as 4096 tokens, which silently truncates a long menu.
const ollamaContext = 32768

// ollamaGenerate uses Ollama's native chat API because its OpenAI-compatible
// endpoint has no way to set the context window.
func ollamaGenerate(ctx context.Context, cfg Config, prompt string, files []File) (string, error) {
	images := make([]string, len(files))
	for i, f := range files {
		images[i] = f.Data
	}
	body := map[string]interface{}{
		"model":    cfg.Model,
		"messages": []map[string]interface{}{{"role": "user", "content": prompt, "images": images}},
		"stream":   false,
		"format":   "json",
		"options":  map[string]interface{}{"temperature": 0, "num_ctx": ollamaContext},
	}
	var resp struct {
		Message struct {
			Content string `json:"content"`
		} `json:"message"`
		DoneReason string `json:"done_reason"`
	}
	if err := doJSON(ctx, cfg.BaseURL+"/api/chat", bearer(cfg.APIKey), body, &resp); err != nil {
		return "", err
	}
	if resp.DoneReason == "length" {
		return "", errTruncated
	}
	return stripThinking(resp.Message.Content), nil
}

func ollamaModels(ctx context.Context, cfg Config) ([]Model, error) {
	var resp struct {
		Models []struct {
			Name string `json:"name"`
		} `json:"models"`
	}
	if err := doJSON(ctx, cfg.BaseURL+"/api/tags", bearer(cfg.APIKey), nil, &resp); err != nil {
		return nil, err
	}
	models := []Model{}
	for _, m := range resp.Models {
		models = append(models, Model{ID: m.Name, Name: m.Name})
	}
	return models, nil
}
