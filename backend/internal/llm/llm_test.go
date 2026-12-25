package llm

import (
	"context"
	"encoding/json"
	"fmt"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
)

type call struct {
	Path   string
	Header http.Header
	Body   map[string]interface{}
}

// serve starts a fake provider that records calls and answers with reply.
func serve(t *testing.T, reply func(n int, w http.ResponseWriter)) (string, *[]call) {
	t.Helper()
	calls := &[]call{}
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		c := call{Path: r.URL.Path, Header: r.Header}
		_ = json.NewDecoder(r.Body).Decode(&c.Body)
		*calls = append(*calls, c)
		w.Header().Set("Content-Type", "application/json")
		reply(len(*calls), w)
	}))
	t.Cleanup(srv.Close)
	return srv.URL, calls
}

func body(c call) string {
	b, _ := json.Marshal(c.Body)
	return string(b)
}

var testFiles = []File{{MimeType: "image/jpeg", Data: "SU1H"}, {MimeType: "application/pdf", Data: "UERG"}}

func TestOpenAICompatibleGenerate(t *testing.T) {
	url, calls := serve(t, func(_ int, w http.ResponseWriter) {
		fmt.Fprint(w, `{"choices":[{"finish_reason":"stop","message":{"content":"<think>hm {x}</think>\n{\"a\":1}"}}]}`)
	})
	for _, provider := range []string{OpenAI, OpenRouter, Custom} {
		got, err := Generate(context.Background(), Config{Provider: provider, APIKey: "k", Model: "m", BaseURL: url + "/v1"}, "p", testFiles)
		if err != nil || got != `{"a":1}` {
			t.Fatalf("%s: got %q, %v", provider, got, err)
		}
	}
	c := (*calls)[0]
	if c.Path != "/v1/chat/completions" || c.Header.Get("Authorization") != "Bearer k" {
		t.Errorf("path=%s auth=%s", c.Path, c.Header.Get("Authorization"))
	}
	for _, want := range []string{"data:image/jpeg;base64,SU1H", `"file_data":"data:application/pdf;base64,UERG"`, "json_object"} {
		if !strings.Contains(body(c), want) {
			t.Errorf("body missing %s: %s", want, body(c))
		}
	}
}

func TestOpenAIDropsRejectedParameters(t *testing.T) {
	url, calls := serve(t, func(n int, w http.ResponseWriter) {
		if n == 1 {
			w.WriteHeader(400)
			fmt.Fprint(w, `{"error":{"message":"response_format not supported"}}`)
			return
		}
		fmt.Fprint(w, `{"choices":[{"message":{"content":"ok"}}]}`)
	})
	got, err := Generate(context.Background(), Config{Provider: Nvidia, APIKey: "k", Model: "m", BaseURL: url}, "p", testFiles[:1])
	if err != nil || got != "ok" || len(*calls) != 2 {
		t.Fatalf("got %q, %v after %d calls", got, err, len(*calls))
	}
	if b := body((*calls)[1]); strings.Contains(b, "response_format") || !strings.Contains(b, "max_tokens") {
		t.Errorf("unexpected retry body %s", b)
	}
}

func TestOpenAIErrors(t *testing.T) {
	cases := map[string]struct {
		status      int
		reply, want string
	}{
		"auth is not retried": {401, `{"error":{"message":"bad key"}}`, "HTTP 401: bad key"},
		"error in 200":        {200, `{"error":{"message":"upstream down"}}`, "upstream down"},
		"truncated":           {200, `{"choices":[{"finish_reason":"length","message":{"content":"{"}}]}`, "cut off"},
		"empty":               {200, `{"choices":[{"message":{"content":null}}]}`, "empty response"},
		"not an API":          {200, `<html>`, "base URL"},
	}
	for name, tc := range cases {
		t.Run(name, func(t *testing.T) {
			url, calls := serve(t, func(_ int, w http.ResponseWriter) {
				w.WriteHeader(tc.status)
				fmt.Fprint(w, tc.reply)
			})
			_, err := Generate(context.Background(), Config{Provider: Custom, Model: "m", BaseURL: url}, "p", nil)
			if err == nil || !strings.Contains(err.Error(), tc.want) || len(*calls) != 1 {
				t.Fatalf("got %v after %d calls", err, len(*calls))
			}
		})
	}
}

func TestGemini(t *testing.T) {
	url, calls := serve(t, func(_ int, w http.ResponseWriter) {
		fmt.Fprint(w, `{"candidates":[{"finishReason":"STOP","content":{"parts":[{"text":"{\"a\":"},{"text":"1}"}]}}]}`)
	})
	got, err := Generate(context.Background(), Config{Provider: Gemini, APIKey: "k", Model: "models/g", BaseURL: url}, "p", testFiles)
	if err != nil || got != `{"a":1}` {
		t.Fatalf("got %q, %v", got, err)
	}
	c := (*calls)[0]
	if c.Path != "/models/g:generateContent" || c.Header.Get("x-goog-api-key") != "k" || !strings.Contains(body(c), "UERG") {
		t.Errorf("unexpected request %s %s", c.Path, body(c))
	}
}

func TestOllama(t *testing.T) {
	url, calls := serve(t, func(_ int, w http.ResponseWriter) {
		fmt.Fprint(w, `{"message":{"content":"{}"},"done_reason":"stop"}`)
	})
	cfg := Config{Provider: Ollama, Model: "llava", BaseURL: url}
	if got, err := Generate(context.Background(), cfg, "p", testFiles[:1]); err != nil || got != "{}" {
		t.Fatalf("got %q, %v", got, err)
	}
	c := (*calls)[0]
	if c.Path != "/api/chat" || c.Header.Get("Authorization") != "" ||
		!strings.Contains(body(c), `"images":["SU1H"]`) || !strings.Contains(body(c), "num_ctx") {
		t.Errorf("unexpected request %s %s", c.Path, body(c))
	}
	if _, err := Generate(context.Background(), cfg, "p", testFiles); err == nil || !strings.Contains(err.Error(), "images only") {
		t.Errorf("PDF should be rejected, got %v", err)
	}
}

func TestAnthropic(t *testing.T) {
	stop := "end_turn"
	url, calls := serve(t, func(_ int, w http.ResponseWriter) {
		w.Header().Set("Content-Type", "text/event-stream")
		for _, e := range []string{
			`{"type":"message_start","message":{"id":"x","type":"message","role":"assistant","model":"m","content":[],"usage":{"input_tokens":1,"output_tokens":1}}}`,
			`{"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}`,
			`{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"{\"a\":1}"}}`,
			`{"type":"content_block_stop","index":0}`,
			`{"type":"message_delta","delta":{"stop_reason":"` + stop + `"},"usage":{"output_tokens":5}}`,
			`{"type":"message_stop"}`,
		} {
			var typed struct{ Type string }
			_ = json.Unmarshal([]byte(e), &typed)
			fmt.Fprintf(w, "event: %s\ndata: %s\n\n", typed.Type, e)
		}
	})
	cfg := Config{Provider: Anthropic, APIKey: "k", Model: "m", BaseURL: url}
	got, err := Generate(context.Background(), cfg, "p", testFiles)
	if err != nil || got != `{"a":1}` {
		t.Fatalf("got %q, %v", got, err)
	}
	c := (*calls)[0]
	if c.Path != "/v1/messages" || c.Header.Get("Authorization") != "Bearer k" ||
		!strings.Contains(body(c), `"document"`) || !strings.Contains(body(c), `"image/jpeg"`) {
		t.Errorf("unexpected request %s %s", c.Path, body(c))
	}
	stop = "max_tokens"
	if _, err := Generate(context.Background(), cfg, "p", nil); err != errTruncated {
		t.Errorf("want truncation error, got %v", err)
	}
}

func TestAnthropicErrorMessage(t *testing.T) {
	url, _ := serve(t, func(_ int, w http.ResponseWriter) {
		w.WriteHeader(401)
		fmt.Fprint(w, `{"type":"error","error":{"type":"authentication_error","message":"invalid x-api-key"}}`)
	})
	cfg := Config{Provider: Anthropic, APIKey: "k", Model: "m", BaseURL: url}
	if _, err := Generate(context.Background(), cfg, "p", nil); err == nil || err.Error() != "HTTP 401: invalid x-api-key" {
		t.Errorf("generate: %v", err)
	}
	if _, err := ListModels(context.Background(), cfg); err == nil || err.Error() != "HTTP 401: invalid x-api-key" {
		t.Errorf("list: %v", err)
	}
}

func TestListModelsFilters(t *testing.T) {
	cases := map[string]string{
		OpenRouter: `{"data":[{"id":"b","name":"B","architecture":{"input_modalities":["text"]}},{"id":"a","name":"A","architecture":{"input_modalities":["text","image"]}}]}`,
		Gemini:     `{"models":[{"name":"models/a","displayName":"A","supportedGenerationMethods":["generateContent"]},{"name":"models/e","supportedGenerationMethods":["embedContent"]}]}`,
		Ollama:     `{"models":[{"name":"a"}]}`,
		Nvidia:     `{"data":[{"id":"a"}]}`,
		Anthropic:  `{"data":[{"type":"model","id":"a","display_name":"A"}],"has_more":false}`,
	}
	for provider, reply := range cases {
		url, _ := serve(t, func(_ int, w http.ResponseWriter) { fmt.Fprint(w, reply) })
		got, err := ListModels(context.Background(), Config{Provider: provider, APIKey: "k", BaseURL: url})
		if err != nil || len(got) != 1 || got[0].ID != "a" {
			t.Errorf("%s: got %v, %v", provider, got, err)
		}
	}
}

func TestNormalizeBaseURL(t *testing.T) {
	cases := []struct{ provider, in, want string }{
		{Custom, " https://x.com/v1/ ", "https://x.com/v1"},
		{Custom, "https://x.com/v1/chat/completions", "https://x.com/v1"},
		{Ollama, "http://localhost:11434/v1/", "http://localhost:11434"},
		{Ollama, "http://localhost:11434/api/chat", "http://localhost:11434"},
		{Custom, "", ""},
	}
	for _, c := range cases {
		if got, err := NormalizeBaseURL(c.provider, c.in); err != nil || got != c.want {
			t.Errorf("%q: got %q, %v", c.in, got, err)
		}
	}
	for _, bad := range []string{"x.com/v1", "file:///etc", "https://"} {
		if _, err := NormalizeBaseURL(Custom, bad); err == nil {
			t.Errorf("%q should be rejected", bad)
		}
	}
}
