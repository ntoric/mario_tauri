package llm

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"net/http"
	"sort"
	"strings"
)

func bearer(apiKey string) map[string]string {
	if apiKey == "" {
		return nil
	}
	return map[string]string{"Authorization": "Bearer " + apiKey}
}

// openAIGenerate calls an OpenAI-compatible chat/completions endpoint.
func openAIGenerate(ctx context.Context, cfg Config, prompt string, files []File) (string, error) {
	content := []map[string]interface{}{{"type": "text", "text": prompt}}
	for i, f := range files {
		dataURL := "data:" + f.MimeType + ";base64," + f.Data
		if f.IsPDF() {
			content = append(content, map[string]interface{}{
				"type": "file",
				"file": map[string]string{"filename": fmt.Sprintf("menu-%d.pdf", i+1), "file_data": dataURL},
			})
		} else {
			content = append(content, map[string]interface{}{
				"type":      "image_url",
				"image_url": map[string]string{"url": dataURL},
			})
		}
	}

	// Optional parameters vary in support between providers and models. Start
	// with the preferred set and drop them if the request is rejected.
	attempts := []map[string]interface{}{
		{"response_format": map[string]string{"type": "json_object"}},
		{},
	}
	if cfg.Provider == Nvidia {
		// Set an explicit limit rather than depend on each hosted model's own.
		attempts = []map[string]interface{}{
			{"response_format": map[string]string{"type": "json_object"}, "max_tokens": 16384},
			{"max_tokens": 16384},
			{},
		}
	}

	var resp struct {
		Choices []struct {
			FinishReason string `json:"finish_reason"`
			Message      struct {
				Content json.RawMessage `json:"content"`
				Refusal string          `json:"refusal"`
			} `json:"message"`
		} `json:"choices"`
		// OpenRouter reports upstream failures in a 200 response.
		Error *struct {
			Message string `json:"message"`
		} `json:"error"`
	}
	var err error
	for _, body := range attempts {
		body["model"] = cfg.Model
		body["messages"] = []map[string]interface{}{{"role": "user", "content": content}}
		err = doJSON(ctx, cfg.BaseURL+"/chat/completions", bearer(cfg.APIKey), body, &resp)
		var se *statusError
		if !errors.As(err, &se) || (se.Code != http.StatusBadRequest && se.Code != http.StatusUnprocessableEntity) {
			break
		}
	}
	if err != nil {
		return "", err
	}
	if resp.Error != nil {
		return "", errors.New(resp.Error.Message)
	}
	if len(resp.Choices) == 0 {
		return "", errors.New("the provider returned no choices")
	}
	choice := resp.Choices[0]
	if choice.Message.Refusal != "" {
		return "", fmt.Errorf("the model refused the request: %s", choice.Message.Refusal)
	}
	switch choice.FinishReason {
	case "length":
		return "", errTruncated
	case "content_filter":
		return "", errors.New("the provider's content filter blocked the response")
	}
	return stripThinking(messageText(choice.Message.Content)), nil
}

// messageText reads message content given as a string or a list of text parts.
func messageText(raw json.RawMessage) string {
	var s string
	if json.Unmarshal(raw, &s) == nil {
		return s
	}
	var parts []struct {
		Text string `json:"text"`
	}
	_ = json.Unmarshal(raw, &parts)
	var b strings.Builder
	for _, p := range parts {
		b.WriteString(p.Text)
	}
	return b.String()
}

func openAIModels(ctx context.Context, cfg Config) ([]Model, error) {
	var resp struct {
		Data []struct {
			ID           string `json:"id"`
			Name         string `json:"name"`
			Architecture *struct {
				InputModalities []string `json:"input_modalities"`
			} `json:"architecture"` // OpenRouter only
		} `json:"data"`
	}
	if err := doJSON(ctx, cfg.BaseURL+"/models", bearer(cfg.APIKey), nil, &resp); err != nil {
		return nil, err
	}
	models := []Model{}
	for _, m := range resp.Data {
		// Where the provider says what a model accepts, hide text-only ones.
		if m.Architecture != nil && !contains(m.Architecture.InputModalities, "image") {
			continue
		}
		if m.Name == "" {
			m.Name = m.ID
		}
		models = append(models, Model{ID: m.ID, Name: m.Name})
	}
	sort.Slice(models, func(i, j int) bool { return models[i].ID < models[j].ID })
	return models, nil
}

func contains(list []string, want string) bool {
	for _, s := range list {
		if s == want {
			return true
		}
	}
	return false
}
