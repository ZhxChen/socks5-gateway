package adminapi

import (
	"context"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
	"time"

	"socks5proxy/internal/store"
)

func clientCall(t *testing.T, h http.Handler, path, token, payload string, want int) map[string]any {
	t.Helper()
	method := "GET"
	if payload != "" {
		method = "POST"
	}
	req := httptest.NewRequest(method, path, strings.NewReader(payload))
	req.Header.Set("Authorization", "Bearer "+token)
	w := httptest.NewRecorder()
	h.ServeHTTP(w, req)
	if w.Code != want {
		t.Fatalf("%s: got %d want %d", path, w.Code, want)
	}
	var result struct{ Data map[string]any }
	if want == 200 {
		if err := json.Unmarshal(w.Body.Bytes(), &result); err != nil {
			t.Fatal(err)
		}
	}
	return result.Data
}

const (
	loginPath    = "/api/client/v1/auth/login"
	statusPath   = "/api/client/v1/me/status"
	passwordPath = "/api/client/v1/me/password"
	credentials  = `{"username":"alice","password":"secret123"}`
)

func TestClientSessionAndUsage(t *testing.T) {
	h, _, _, db, tm, sm := testClientServices(t)
	call(t, h, "POST", "users", credentials, 201)
	token := clientCall(t, h, loginPath, "", credentials, 200)["client_token"].(string)
	clientCall(t, h, "/api/v1/users", token, "", 401)
	clientCall(t, h, statusPath, "test", "", 401)
	status := clientCall(t, h, statusPath, token, "", 200)
	if status["duration_limit_enabled"] != false || status["expire_enabled"] != false {
		t.Fatal(status)
	}
	call(t, h, "PATCH", "users/1", `{"controls":{"duration":{"mode":"set","value":180},"expiry":{"mode":"set","at":"2032-03-01T12:30:00Z"}}}`, 200)
	tr := store.NewTrafficRepo(db)
	for i, n := range []int64{22, 66} {
		if err := tr.UpsertDaily(context.Background(), &store.TrafficDaily{UserID: 1, Date: time.Now().AddDate(0, 0, -i).Format(time.DateOnly), TotalBytes: n, DownloadBytes: n}); err != nil {
			t.Fatal(err)
		}
	}
	sess := sm.GetOrCreateSession(1, "alice", "", "127.0.0.1:10001")
	sm.IncrementConns(sess.ID)
	tm.GetOrCreateUserTraffic(1, "alice", "").AddInbound(11)
	status = clientCall(t, h, statusPath, token, "", 200)
	if status["duration_limit_enabled"] != true || status["expire_enabled"] != true || status["remaining_duration_seconds"] != float64(180) || status["today_total_bytes"] != float64(33) || status["history_total_bytes"] != float64(99) || status["inbound_rate"].(float64) <= 0 {
		t.Fatal(status)
	}
	for _, bad := range []string{"secret123", "12345", strings.Repeat("密", 25)} {
		clientCall(t, h, passwordPath, token, `{"old_password":"secret123","new_password":"`+bad+`"}`, 400)
	}
	clientCall(t, h, passwordPath, token, `{"old_password":"incorrect","new_password":"abcdef"}`, 400)
	next := clientCall(t, h, passwordPath, token, `{"old_password":"secret123","new_password":"密码"}`, 200)["client_token"].(string)
	clientCall(t, h, statusPath, token, "", 401)
	clientCall(t, h, statusPath, next, "", 200)
	clientCall(t, h, loginPath, "", credentials, 401)
	var count int
	if err := db.QueryRow("SELECT COUNT(*) FROM audit_logs WHERE actor='user:alice' AND action='user_update'").Scan(&count); err != nil || count != 1 {
		t.Fatal(err, count)
	}
	call(t, h, "PATCH", "users/1", `{"password":"newpass"}`, 200)
	clientCall(t, h, statusPath, next, "", 401)
}

func TestClientDisabledAndLoginLimit(t *testing.T) {
	h, _, _, _ := testControlsAPI(t)
	call(t, h, "POST", "users", credentials, 201)
	token := clientCall(t, h, loginPath, "", credentials, 200)["client_token"].(string)
	call(t, h, "POST", "users/1/disable", "", 204)
	clientCall(t, h, loginPath, "", credentials, 401)
	call(t, h, "POST", "users/1/enable", "", 204)
	clientCall(t, h, statusPath, token, "", 401)
	token = clientCall(t, h, loginPath, "", credentials, 200)["client_token"].(string)
	call(t, h, "DELETE", "users/1", "", 204)
	clientCall(t, h, statusPath, token, "", 401)
	for i := 0; i < 8; i++ {
		clientCall(t, h, loginPath, "", `{"username":"unknown","password":"wrong"}`, 401)
	}
	clientCall(t, h, loginPath, "", `{"username":"unknown","password":"wrong"}`, 429)
}

func TestExpiredClientToken(t *testing.T) {
	api := &clientAPI{tokens: map[string]clientSession{"expired": {id: 1, expires: time.Now().Add(-time.Second)}}}
	clientCall(t, api.routes(), "/me/status", "expired", "", 401)
}
