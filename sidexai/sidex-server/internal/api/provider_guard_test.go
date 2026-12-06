package api

import (
	"net/http"
	"net/http/httptest"
	"strings"
	"sync/atomic"
	"testing"
	"time"

	"github.com/sidex-ai/sidex-server/internal/ai"
)

func TestDisabledProviderDoesNotUseFallbackClient(t *testing.T) {
	var requests atomic.Int32
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
		requests.Add(1)
		w.WriteHeader(http.StatusBadRequest)
	}))
	defer server.Close()
	t.Setenv("OPENROUTER_API_KEY", "synthetic-key")
	t.Setenv("OPENROUTER_BASE_URL", server.URL)
	t.Setenv("SIDEX_PROVIDER_OPENROUTER_KEY", "synthetic-key")
	t.Setenv("SIDEX_PROVIDER_OPENROUTER_BASE_URL", server.URL)
	t.Setenv("SIDEX_PROVIDER_OPENROUTER_DISABLED", "1")
	t.Setenv("SIDEX_PROVIDER_DEEPSEEK_DISABLED", "1")
	t.Setenv("COMPLETION_SERVER_URL", server.URL)
	h := &Handler{aiClient: ai.NewClient()}
	for _, model := range []string{"deepseek/chat", "unlisted/model", "unqualified"} {
		client := h.clientFor(model, "")
		if err := client.StreamChat(nil, nil, "", func(ai.StreamChunk) {}); err == nil || !strings.Contains(err.Error(), "unavailable") {
			t.Errorf("%s: expected unavailable error, got %v", model, err)
		}
		if _, err := client.CompleteWithTimeout(ai.CompletionRequest{}, time.Second); err == nil || !strings.Contains(err.Error(), "unavailable") {
			t.Errorf("%s: expected completion unavailable error, got %v", model, err)
		}
	}
	if got := requests.Load(); got != 0 {
		t.Fatalf("disabled provider sent %d requests to fallback", got)
	}
}
