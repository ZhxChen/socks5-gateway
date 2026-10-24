package session

import (
	"io"
	"log/slog"
	"testing"
	"time"
)

func discardLogger() *slog.Logger {
	return slog.New(slog.NewTextHandler(io.Discard, nil))
}

func TestCleanupStaleSessionsRemovesOnlyStaleSessions(t *testing.T) {
	sm := NewSessionManager(discardLogger(), nil)
	defer sm.Close()

	stale := sm.GetOrCreateSession(1, "stale", "", "127.0.0.1:1000")
	active := sm.GetOrCreateSession(2, "active", "", "127.0.0.2:1000")

	stale.mu.Lock()
	stale.ActiveConns = 0
	stale.LastSeen = time.Now().Add(-3 * time.Minute)
	stale.mu.Unlock()

	active.mu.Lock()
	active.ActiveConns = 1
	active.LastSeen = time.Now().Add(-3 * time.Minute)
	active.mu.Unlock()

	sm.cleanupStaleSessions()

	if got := sm.GetSession(stale.ID); got != nil {
		t.Fatalf("stale session %q still exists", stale.ID)
	}
	if got := sm.GetSession(active.ID); got == nil {
		t.Fatalf("active session %q was removed unexpectedly", active.ID)
	}
	if len(sm.GetHistorySessions()) != 1 {
		t.Fatalf("history count = %d, want 1", len(sm.GetHistorySessions()))
	}
}
