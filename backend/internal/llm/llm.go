// Package llm sends a prompt plus images/PDFs to one of several LLM providers
// and returns the model's text. Anthropic, Gemini and Ollama are called through
// their own APIs; every other provider goes through the OpenAI-compatible
// chat/completions client.
package llm

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"net/url"
	"regexp"
	"strings"
	"time"
)

// Timeout bounds a single Generate call. Large menus on reasoning models or
// local hardware can take minutes.
const Timeout = 5 * time.Minute

const (
	listTimeout     = 30 * time.Second
	maxResponseSize = 16 << 20
	maxOutputTokens = 32000
)

// Provider IDs, also used in the settings API and as storage key prefixes.
const (
	Gemini     = "gemini"
	OpenAI     = "openai"
	Anthropic  = "anthropic"
	OpenRouter = "openrouter"
	Nvidia     = "nvidia"
	Ollama     = "ollama"
	Custom     = "custom"
)

// Provider describes a supported provider.
type Provider struct {
	ID   string
	Name string
	// BaseURL is the default API root; empty when the admin must supply one.
	BaseURL string
	// CustomBaseURL reports whether the admin may change BaseURL.
	CustomBaseURL bool
	// KeyOptional is set for providers that can run without an API key.
	KeyOptional bool
	// SupportsPDF is false when the API is known to accept images only.
	SupportsPDF bool
	// DefaultModel is used when no model has been configured yet.
	DefaultModel string
}

// Providers lists the supported providers in display order.
var Providers = []Provider{
	{ID: Gemini, Name: "Google Gemini", BaseURL: "https://generativelanguage.googleapis.com/v1beta", SupportsPDF: true, DefaultModel: "gemini-2.0-flash"},
	{ID: OpenAI, Name: "OpenAI", BaseURL: "https://api.openai.com/v1", SupportsPDF: true},
	{ID: Anthropic, Name: "Anthropic", BaseURL: "https://api.anthropic.com", SupportsPDF: true},
	{ID: OpenRouter, Name: "OpenRouter", BaseURL: "https://openrouter.ai/api/v1", SupportsPDF: true},
	{ID: Nvidia, Name: "NVIDIA NIM", BaseURL: "https://integrate.api.nvidia.com/v1"},
	{ID: Ollama, Name: "Ollama", BaseURL: "http://localhost:11434", CustomBaseURL: true, KeyOptional: true},
	{ID: Custom, Name: "Custom (OpenAI-compatible)", CustomBaseURL: true, KeyOptional: true, SupportsPDF: true},
}

// Lookup returns the provider with the given ID.
func Lookup(id string) (Provider, bool) {
	for _, p := range Providers {
		if p.ID == id {
			return p, true
		}
	}
	return Provider{}, false
}

// Config selects a provider and the credentials/model to use with it.
type Config struct {
	Provider string
	APIKey   string
	Model    string
	BaseURL  string // empty uses the provider default
}

// File is a base64-encoded image or PDF.
type File struct {
	MimeType string
	Data     string
}

// IsPDF reports whether the file is a PDF rather than an image.
func (f File) IsPDF() bool { return f.MimeType == "application/pdf" }

// Model is one entry of a provider's model list.
type Model struct {
	ID   string `json:"id"`
	Name string `json:"name"`
}

var errTruncated = errors.New("the response was cut off at the model's output limit; upload fewer pages at a time or choose a model with a larger output limit")

// NormalizeBaseURL validates an admin-supplied API root and strips the
// endpoint suffixes people commonly paste along with it.
func NormalizeBaseURL(providerID, raw string) (string, error) {
	raw = strings.TrimRight(strings.TrimSpace(raw), "/")
	if raw == "" {
		return "", nil
	}
	u, err := url.Parse(raw)
	if err != nil || (u.Scheme != "http" && u.Scheme != "https") || u.Host == "" {
		return "", errors.New("base URL must be a full http:// or https:// URL")
	}
	suffixes := []string{"/chat/completions", "/models"}
	if providerID == Ollama {
		// Ollama is called on its native API, which lives beside /v1.
		suffixes = append(suffixes, "/v1", "/api/chat", "/api")
	}
	for _, s := range suffixes {
		raw = strings.TrimRight(strings.TrimSuffix(raw, s), "/")
	}
	return raw, nil
}

// resolve checks the config and fills in the provider's default base URL.
func (c Config) resolve() (Config, Provider, error) {
	p, ok := Lookup(c.Provider)
	if !ok {
		return c, p, fmt.Errorf("unknown AI provider %q", c.Provider)
	}
	if c.APIKey == "" && !p.KeyOptional {
		return c, p, fmt.Errorf("%s API key is not configured", p.Name)
	}
	if c.BaseURL == "" {
		c.BaseURL = p.BaseURL
	}
	if c.BaseURL == "" {
		return c, p, fmt.Errorf("%s base URL is not configured", p.Name)
	}
	return c, p, nil
}

// Validate reports whether the config is complete enough to call Generate.
func (c Config) Validate() error {
	_, p, err := c.resolve()
	if err == nil && c.Model == "" {
		err = fmt.Errorf("no %s model is configured", p.Name)
	}
	return err
}

// Generate sends the prompt and files in a single request and returns the
// model's text output.
func Generate(ctx context.Context, cfg Config, prompt string, files []File) (string, error) {
	if err := cfg.Validate(); err != nil {
		return "", err
	}
	cfg, p, err := cfg.resolve()
	if err != nil {
		return "", err
	}
	if !p.SupportsPDF {
		for _, f := range files {
			if f.IsPDF() {
				return "", fmt.Errorf("%s accepts images only; upload the menu as PNG/JPG or choose a provider that supports PDFs", p.Name)
			}
		}
	}

	ctx, cancel := context.WithTimeout(ctx, Timeout)
	defer cancel()

	var text string
	switch p.ID {
	case Gemini:
		text, err = geminiGenerate(ctx, cfg, prompt, files)
	case Anthropic:
		text, err = anthropicGenerate(ctx, cfg, prompt, files)
	case Ollama:
		text, err = ollamaGenerate(ctx, cfg, prompt, files)
	default:
		text, err = openAIGenerate(ctx, cfg, prompt, files)
	}
	if err != nil {
		return "", err
	}
	if strings.TrimSpace(text) == "" {
		return "", errors.New("the model returned an empty response")
	}
	return text, nil
}

// ListModels returns the models available to the configured credentials.
func ListModels(ctx context.Context, cfg Config) ([]Model, error) {
	cfg, p, err := cfg.resolve()
	if err != nil {
		return nil, err
	}
	ctx, cancel := context.WithTimeout(ctx, listTimeout)
	defer cancel()

	switch p.ID {
	case Gemini:
		return geminiModels(ctx, cfg)
	case Anthropic:
		return anthropicModels(ctx, cfg)
	case Ollama:
		return ollamaModels(ctx, cfg)
	default:
		return openAIModels(ctx, cfg)
	}
}

// statusError is a non-2xx provider response.
type statusError struct {
	Code    int
	Message string
}

func (e *statusError) Error() string {
	return fmt.Sprintf("HTTP %d: %s", e.Code, e.Message)
}

// doJSON sends a JSON request (GET when body is nil) and decodes the response
// into out.
func doJSON(ctx context.Context, endpoint string, headers map[string]string, body, out interface{}) error {
	method := http.MethodGet
	var reader io.Reader
	if body != nil {
		b, err := json.Marshal(body)
		if err != nil {
			return err
		}
		method, reader = http.MethodPost, bytes.NewReader(b)
	}
	req, err := http.NewRequestWithContext(ctx, method, endpoint, reader)
	if err != nil {
		return err
	}
	req.Header.Set("Accept", "application/json")
	if body != nil {
		req.Header.Set("Content-Type", "application/json")
	}
	for k, v := range headers {
		req.Header.Set(k, v)
	}

	resp, err := http.DefaultClient.Do(req)
	if err != nil {
		return err
	}
	defer resp.Body.Close()
	respBody, err := io.ReadAll(io.LimitReader(resp.Body, maxResponseSize))
	if err != nil {
		return err
	}
	if resp.StatusCode < 200 || resp.StatusCode > 299 {
		return &statusError{Code: resp.StatusCode, Message: errorMessage(respBody)}
	}
	if err := json.Unmarshal(respBody, out); err != nil {
		return fmt.Errorf("unexpected response (is the base URL correct?): %w", err)
	}
	return nil
}

// errorMessage extracts the human-readable part of a provider error body.
func errorMessage(body []byte) string {
	var wrapped struct {
		Error  json.RawMessage `json:"error"`
		Detail string          `json:"detail"`
	}
	msg := strings.TrimSpace(string(body))
	if json.Unmarshal(body, &wrapped) == nil {
		var obj struct {
			Message string `json:"message"`
		}
		var str string
		if json.Unmarshal(wrapped.Error, &obj) == nil && obj.Message != "" {
			msg = obj.Message
		} else if json.Unmarshal(wrapped.Error, &str) == nil && str != "" {
			msg = str
		} else if wrapped.Detail != "" {
			msg = wrapped.Detail
		}
	}
	const maxLen = 600
	if len(msg) > maxLen {
		msg = strings.ToValidUTF8(msg[:maxLen], "") + "…"
	}
	return msg
}

var thinkBlock = regexp.MustCompile(`(?s)^\s*(<think>)?.*?</think>`)

// stripThinking removes the inline reasoning that some open models emit
// before their answer.
func stripThinking(s string) string {
	return strings.TrimSpace(thinkBlock.ReplaceAllString(s, ""))
}
