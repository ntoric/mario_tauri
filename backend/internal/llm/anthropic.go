package llm

import (
	"context"
	"errors"
	"fmt"
	"strings"

	"github.com/anthropics/anthropic-sdk-go/v2"
	"github.com/anthropics/anthropic-sdk-go/v2/option"
)

func anthropicClient(cfg Config) anthropic.Client {
	// Only the key saved in settings may be used, never the server's own env.
	return anthropic.NewClient(
		option.WithoutEnvironmentDefaults(),
		option.WithBaseURL(cfg.BaseURL),
		option.WithAPIKey(cfg.APIKey),
	)
}

// anthropicError reduces an SDK error to its status and message.
func anthropicError(err error) error {
	var apiErr *anthropic.Error
	if errors.As(err, &apiErr) {
		return &statusError{Code: apiErr.StatusCode, Message: errorMessage([]byte(apiErr.RawJSON()))}
	}
	return err
}

func anthropicGenerate(ctx context.Context, cfg Config, prompt string, files []File) (string, error) {
	var blocks []anthropic.ContentBlockParamUnion
	for _, f := range files {
		if f.IsPDF() {
			blocks = append(blocks, anthropic.NewDocumentBlock(anthropic.Base64PDFSourceParam{Data: f.Data}))
		} else {
			blocks = append(blocks, anthropic.NewImageBlockBase64(f.MimeType, f.Data))
		}
	}
	blocks = append(blocks, anthropic.NewTextBlock(prompt))

	client := anthropicClient(cfg)
	// Sampling, thinking and effort are left at their defaults: which values
	// are accepted depends on the model the admin picked.
	stream := client.Messages.NewStreaming(ctx, anthropic.MessageNewParams{
		Model:     cfg.Model,
		MaxTokens: maxOutputTokens,
		Messages:  []anthropic.MessageParam{anthropic.NewUserMessage(blocks...)},
	})
	defer stream.Close()

	var message anthropic.Message
	for stream.Next() {
		if err := message.Accumulate(stream.Current()); err != nil {
			return "", err
		}
	}
	if err := stream.Err(); err != nil {
		return "", anthropicError(err)
	}
	switch message.StopReason {
	case anthropic.StopReasonMaxTokens, anthropic.StopReasonModelContextWindowExceeded:
		return "", errTruncated
	case anthropic.StopReasonRefusal:
		return "", fmt.Errorf("the model refused the request: %s", message.StopDetails.Explanation)
	}

	var b strings.Builder
	for _, block := range message.Content {
		if t, ok := block.AsAny().(anthropic.TextBlock); ok {
			b.WriteString(t.Text)
		}
	}
	return b.String(), nil
}

func anthropicModels(ctx context.Context, cfg Config) ([]Model, error) {
	client := anthropicClient(cfg)
	pager := client.Models.ListAutoPaging(ctx, anthropic.ModelListParams{})
	models := []Model{}
	for pager.Next() {
		m := pager.Current()
		models = append(models, Model{ID: m.ID, Name: m.DisplayName})
	}
	if err := pager.Err(); err != nil {
		return nil, anthropicError(err)
	}
	return models, nil
}
