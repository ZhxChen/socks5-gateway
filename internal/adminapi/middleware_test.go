package adminapi

import (
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
)

func TestValidateToken(t *testing.T) {
	t.Run("rejects empty token", func(t *testing.T) {
		if err := ValidateToken("   "); err != ErrAdminTokenRequired {
			t.Fatalf("ValidateToken() error = %v, want %v", err, ErrAdminTokenRequired)
		}
	})

	t.Run("accepts non-empty token", func(t *testing.T) {
		if err := ValidateToken("demo-token"); err != nil {
			t.Fatalf("ValidateToken() error = %v, want nil", err)
		}
	})
}

func TestAuthMiddlewareRejectsEmptyToken(t *testing.T) {
	called := false
	handler := authMiddleware("", http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		called = true
		w.WriteHeader(http.StatusNoContent)
	}))

	req := httptest.NewRequest(http.MethodGet, "/api/v1/users", nil)
	rec := httptest.NewRecorder()
	handler.ServeHTTP(rec, req)

	if called {
		t.Fatal("next handler should not be called when token is empty")
	}
	if rec.Code != http.StatusUnauthorized {
		t.Fatalf("status = %d, want %d", rec.Code, http.StatusUnauthorized)
	}
}

func TestDecodeJSONBodyRejectsOversizedPayload(t *testing.T) {
	oversized := `{"csv":"` + strings.Repeat("a", int(maxJSONBodyBytes)) + `"}`
	req := httptest.NewRequest(http.MethodPost, "/api/v1/batch/users/import", strings.NewReader(oversized))
	rec := httptest.NewRecorder()

	var payload map[string]string
	err := decodeJSONBody(rec, req, &payload)
	if err == nil {
		t.Fatal("decodeJSONBody() error = nil, want body too large error")
	}
	if !strings.Contains(err.Error(), "request body too large") {
		t.Fatalf("decodeJSONBody() error = %q, want body too large", err)
	}
}
