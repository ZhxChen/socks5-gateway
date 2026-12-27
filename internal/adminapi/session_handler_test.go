package adminapi

import (
	"context"
	"encoding/json"
	"io"
	"log/slog"
	"net/http/httptest"
	"os"
	"testing"
	"time"

	"socks5proxy/internal/buildinfo"
	"socks5proxy/internal/session"
	"socks5proxy/internal/store"
	"socks5proxy/internal/traffic"
)

func TestStatsIncludesBuildInfo(t *testing.T) {
	sm := session.NewSessionManager(slog.Default(), nil)
	defer sm.Close()
	h := &SessionHandler{sessionManager: sm}
	w := httptest.NewRecorder()
	h.ServeHTTP(w, httptest.NewRequest("GET", "/stats", nil))
	var response struct {
		Data struct{ Version, Commit string }
	}
	if w.Code != 200 || json.Unmarshal(w.Body.Bytes(), &response) != nil ||
		response.Data.Version != buildinfo.Version || response.Data.Commit != buildinfo.Commit {
		t.Fatal(w.Code, w.Body.String())
	}
}

func TestRealtimeAndDailyTraffic(t *testing.T) {
	db, err := store.Open(":memory:")
	if err != nil {
		t.Fatal(err)
	}
	defer db.Close()
	db.SetMaxOpenConns(1)
	schema, err := os.ReadFile("../../migrations/001_init.sql")
	if err != nil {
		t.Fatal(err)
	}
	if _, err = db.Exec(string(schema)); err != nil {
		t.Fatal(err)
	}
	if _, err = db.Exec("INSERT INTO users(id,username,password_hash,created_at,updated_at) VALUES (1,'alice','test',CURRENT_TIMESTAMP,CURRENT_TIMESTAMP),(2,'bob','test',CURRENT_TIMESTAMP,CURRENT_TIMESTAMP)"); err != nil {
		t.Fatal(err)
	}
	repo := store.NewTrafficRepo(db)
	logger := slog.New(slog.NewTextHandler(io.Discard, nil))
	sm := session.NewSessionManager(logger, nil)
	defer sm.Close()
	tm := traffic.NewTrafficManager(logger, time.Hour, true)
	defer tm.Close()
	tm.SetRepository(repo)
	h := NewSessionHandler(sm, tm, repo, nil, nil, nil, logger)
	now := time.Now()
	today := now.Format(time.DateOnly)
	yesterday := now.AddDate(0, 0, -1).Format(time.DateOnly)
	for _, date := range []string{today, yesterday} {
		if err := repo.UpsertDaily(context.Background(), &store.TrafficDaily{UserID: 1, Date: date, DownloadBytes: 40, UploadBytes: 10, TotalBytes: 50}); err != nil {
			t.Fatal(err)
		}
	}
	alice := sm.GetOrCreateSession(1, "alice", "中文", "127.0.0.1")
	sm.IncrementConns(alice.ID)
	sm.IncrementConns(alice.ID)
	bob := sm.GetOrCreateSession(2, "bob", "", "127.0.0.1")
	sm.IncrementConns(bob.ID)
	tm.RecordInbound(1, 60)
	tm.RecordOutbound(1, 30)
	tm.RecordOutbound(2, 12)
	sm.DecrementConns(bob.ID)

	type result struct {
		Users   []RealtimeTrafficResponse `json:"users"`
		Traffic []DailyTrafficResponse    `json:"traffic"`
		Total   int64                     `json:"today_total_bytes"`
		Count   int                       `json:"count"`
	}
	get := func(path string) result {
		t.Helper()
		w := httptest.NewRecorder()
		h.ServeHTTP(w, httptest.NewRequest("GET", path, nil))
		var response struct {
			Data result `json:"data"`
		}
		if w.Code != 200 || json.Unmarshal(w.Body.Bytes(), &response) != nil {
			t.Fatal(w.Code, w.Body.String())
		}
		return response.Data
	}
	for i := 0; i < 2; i++ {
		live := get("/traffic/realtime")
		if live.Count != 1 || len(live.Users) != 1 || live.Total != 152 {
			t.Fatalf("live %+v", live)
		}
		u := live.Users[0]
		if u.UserID != 1 || u.ActiveConns != 2 || u.Note != "中文" || u.TodayDownloadBytes != 100 || u.TodayUploadBytes != 40 || u.TodayTotalBytes != 140 || u.TotalRate != u.InboundRate+u.OutboundRate {
			t.Fatalf("user %+v", u)
		}
		daily := get("/traffic/daily?date=" + today)
		if len(daily.Traffic) != 2 || daily.Traffic[0].TotalBytes != 140 || daily.Traffic[1].UploadBytes != 12 {
			t.Fatalf("daily %+v", daily)
		}
		previous := get("/traffic/daily?date=" + yesterday)
		if len(previous.Traffic) != 1 || previous.Traffic[0].TotalBytes != 50 {
			t.Fatal(previous)
		}
		tm.FlushUserTraffic(1)
		tm.FlushUserTraffic(2)
	}
	sm.ForceKickUser(1)
	if r := get("/traffic/realtime"); r.Users == nil || len(r.Users) != 0 || r.Total != 152 {
		t.Fatalf("offline %+v", r)
	}
	idle := sm.GetOrCreateSession(3, "idle", "", "127.0.0.1")
	sm.IncrementConns(idle.ID)
	if r := get("/traffic/realtime"); len(r.Users) != 1 || r.Users[0].TodayTotalBytes != 0 || r.Users[0].ActiveConns != 1 {
		t.Fatalf("idle %+v", r)
	}
}
