package adminapi

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"io"
	"log/slog"
	"mime/multipart"
	"net/http"
	"net/http/httptest"
	"os"
	"strings"
	"testing"
	"time"

	"golang.org/x/text/encoding/simplifiedchinese"
	"golang.org/x/text/encoding/unicode"

	"socks5proxy/internal/audit"
	"socks5proxy/internal/auth"
	"socks5proxy/internal/session"
	"socks5proxy/internal/store"
	"socks5proxy/internal/traffic"
	"socks5proxy/internal/user"
)

func testControlsAPI(t *testing.T) (http.Handler, *store.UserRepo, *auth.AuthService, *store.DB) {
	t.Helper()
	h, repo, a, db, _, _ := testClientServices(t)
	return h, repo, a, db
}

func testClientServices(t *testing.T) (http.Handler, *store.UserRepo, *auth.AuthService, *store.DB, *traffic.TrafficManager, *session.SessionManager) {
	t.Helper()
	db, err := store.Open(":memory:")
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { db.Close() })
	for _, file := range []string{"001_init.sql", "002_user_controls.sql"} {
		data, err := os.ReadFile("../../migrations/" + file)
		if err != nil {
			t.Fatal(err)
		}
		if _, err = db.Exec(string(data)); err != nil {
			t.Fatal(err)
		}
	}
	logger := slog.New(slog.NewTextHandler(io.Discard, nil))
	repo := store.NewUserRepo(db)
	a := auth.NewAuthService(repo, logger)
	svc := user.NewUserService(repo, a, logger)
	sm := session.NewSessionManager(logger, nil)
	t.Cleanup(sm.Close)
	t.Cleanup(svc.Controller.Shutdown)
	svc.Controller.Kicker = sm
	a.Policy = svc.Controller
	logs := store.NewAuditRepo(db)
	auditSvc := audit.NewService(logs, logger)
	svc.SetAuditService(auditSvc)
	server := New("", "test", logger)
	tm := traffic.NewTrafficManager(logger, time.Hour, true)
	tr := store.NewTrafficRepo(db)
	tm.SetRepository(tr)
	t.Cleanup(tm.Close)
	server.SetupWithServices(svc, sm, tm, auditSvc, logs, tr, nil, repo)
	return server.mux, repo, a, db, tm, sm
}

func call(t *testing.T, h http.Handler, method, path, body string, code int) string {
	t.Helper()
	req := httptest.NewRequest(method, "/api/v1/"+path, strings.NewReader(body))
	req.Header.Set("Authorization", "Bearer test")
	req.Header.Set("Content-Type", "application/json")
	w := httptest.NewRecorder()
	h.ServeHTTP(w, req)
	if w.Code != code {
		t.Fatalf("%s: %d %s", path, w.Code, w.Body.String())
	}
	return w.Body.String()
}

func TestControlsRoutesAndAuth(t *testing.T) {
	h, repo, a, db := testControlsAPI(t)
	ctx := context.Background()
	rules := strings.Repeat("0", 24)
	window := map[string]any{"name": "工作日白天", "rules": []string{rules, rules, rules, rules, rules, rules, rules}}
	payload, _ := json.Marshal(window)
	call(t, h, "POST", "time-window-templates", string(payload), 201)
	call(t, h, "POST", "users", `{"username":"alice","password":"secret123","controls":{"duration":{"mode":"set","value":60},"quota":{"mode":"set","value":333},"window":{"mode":"set","value":1}}}`, 201)
	if _, err := a.AuthenticateProxyUser(ctx, "alice", "secret123", "127.0.0.1"); !errors.Is(err, user.ErrDenied) {
		t.Fatal(err)
	}
	if !strings.Contains(call(t, h, "GET", "time-window-templates/1", "", 200), `"bound_users":1`) {
		t.Fatal("binding")
	}
	call(t, h, "DELETE", "time-window-templates/1", "", 204)
	if _, err := a.AuthenticateProxyUser(ctx, "alice", "secret123", "127.0.0.1"); err != nil {
		t.Fatal(err)
	}
	call(t, h, "PATCH", "users/1", `{"note":"开发","controls":{"duration":{"mode":"set","append":true,"value":30}}}`, 200)
	resp := call(t, h, "GET", "users/1", "", 200)
	if !strings.Contains(resp, `"remaining_duration_seconds":90`) || strings.Contains(resp, "password") {
		t.Fatal(resp)
	}
	call(t, h, "POST", "batch/users/controls", `{"user_ids":[1],"controls":{"duration":{"mode":"keep"},"quota":{"mode":"clear"},"expiry":{"mode":"set","at":"2020-01-01T00:00:00Z"}}}`, 200)
	u, err := repo.GetByID(ctx, 1)
	if err != nil || u.Quota != nil || *u.Remaining != 90 || u.Note != "开发" || u.Expires.After(time.Now()) {
		t.Fatal(u, err)
	}
	if _, err = a.AuthenticateProxyUser(ctx, "alice", "secret123", "127.0.0.1"); !errors.Is(err, user.ErrDenied) {
		t.Fatal(err)
	}
	var count int
	if err = db.QueryRow("SELECT COUNT(*) FROM audit_logs WHERE action='user_batch_controls'").Scan(&count); err != nil || count != 1 {
		t.Fatal(count, err)
	}
	call(t, h, "POST", "batch/users/controls", `{"user_ids":[1,2],"controls":{"duration":{"mode":"clear"}}}`, 400)
	u, _ = repo.GetByID(ctx, 1)
	if u.Remaining == nil {
		t.Fatal("batch partially applied")
	}
}

func TestCSVEncodingAndHeader(t *testing.T) {
	sample := "note,password,username,time_window_template\r\n\"中文,备注\",\"pass,123\",alice,研发组\r\n"
	le, _ := unicode.UTF16(unicode.LittleEndian, unicode.UseBOM).NewEncoder().String(sample)
	be, _ := unicode.UTF16(unicode.BigEndian, unicode.UseBOM).NewEncoder().String(sample)
	gbk, _ := simplifiedchinese.GBK.NewEncoder().String(sample)
	for name, raw := range map[string]string{"UTF-8 BOM": "\ufeff" + sample, "UTF-8": sample, "UTF-16LE": le, "UTF-16BE": be, "GB18030/GBK": gbk} {
		t.Run(name, func(t *testing.T) {
			text, label, err := decodeCSV([]byte(raw))
			if err != nil || text != sample || label != name {
				t.Fatal(label, err)
			}
			rows, err := parseRows(text, true, map[string]int64{"研发组": 12})
			if err != nil || len(rows) != 1 || rows[0].Note != "中文,备注" || rows[0].password != "pass,123" || *rows[0].patch.Window.Value != 12 {
				t.Fatal(rows, err)
			}
		})
	}
	if _, _, err := decodeCSV([]byte{0xff}); err == nil {
		t.Fatal("invalid input accepted")
	}
	rows, err := parseRows("user1,password1,旧版备注\n", true, nil)
	if err != nil || len(rows) != 1 || rows[0].Username != "user1" {
		t.Fatal(rows, err)
	}
}

func TestCSVUploadAndTemplate(t *testing.T) {
	h, repo, _, _ := testControlsAPI(t)
	w := httptest.NewRecorder()
	req := httptest.NewRequest("GET", "/api/v1/batch/users/import-template", nil)
	h.ServeHTTP(w, req)
	if w.Code != 401 {
		t.Fatal(w.Code)
	}
	data := call(t, h, "GET", "batch/users/import-template", "", 200)
	if !strings.HasPrefix(data, "\ufeff"+strings.Join(fields, ",")+"\r\nexample_alice,") || strings.Count(data, "\r\n") != 2 {
		t.Fatal("invalid BOM or line endings")
	}
	data += "alice,secret123,\"中文,开发\",5,2030-12-31 23:59,100GB,2MB/s,512KB/s,\r\n"
	data += "invalid,secret123,错误,5,,ABC,,,\r\n"
	upload := func(raw string, preview bool, code int) string {
		t.Helper()
		var buf bytes.Buffer
		form := multipart.NewWriter(&buf)
		f, _ := form.CreateFormFile("file", "users.csv")
		io.WriteString(f, raw)
		if preview {
			form.WriteField("preview", "true")
		}
		form.Close()
		req := httptest.NewRequest("POST", "/api/v1/batch/users/import", &buf)
		req.Header.Set("Authorization", "Bearer test")
		req.Header.Set("Content-Type", form.FormDataContentType())
		rec := httptest.NewRecorder()
		h.ServeHTTP(rec, req)
		if rec.Code != code || strings.Contains(rec.Body.String(), "secret123") {
			t.Fatal(rec.Code, rec.Body.String())
		}
		return rec.Body.String()
	}
	if !strings.Contains(upload(data, true, 200), `"ready":1`) {
		t.Fatal("preview failed")
	}
	if n, _ := repo.Count(context.Background()); n != 0 {
		t.Fatal("preview created user")
	}
	result := upload(data, false, 200)
	for _, s := range []string{`"success":1`, `"failed":1`, `"skipped":1`, `"encoding":"UTF-8 BOM"`} {
		if !strings.Contains(result, s) {
			t.Fatal(result)
		}
	}
	u, err := repo.GetByUsername(context.Background(), "alice")
	if err != nil || u == nil || u.Note != "中文,开发" || *u.Remaining != 18000 || *u.Quota != 100<<30 || *u.Download != 2<<20 || *u.Upload != 512<<10 || u.Expires.UTC().Hour() != 15 {
		t.Fatal(u, err)
	}
	if n, _ := repo.Count(context.Background()); n != 1 {
		t.Fatal(n)
	}
	upload(strings.Repeat("x", maxCSV+1), true, 400)
}
