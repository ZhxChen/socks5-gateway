package session

import (
	"io"
	"log/slog"
	"net"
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

func TestTrafficDirectionAndGracePeriod(t *testing.T) {
	sm := NewSessionManager(discardLogger(), nil)
	defer sm.Close()
	s := sm.GetOrCreateSession(1, "alice", "note", "127.0.0.1")
	sm.IncrementConns(s.ID)
	s.AddTraffic(91, 17)
	if s.DownloadBytes != 91 || s.UploadBytes != 17 {
		t.Fatal("wrong traffic direction")
	}
	sm.DecrementConns(s.ID)
	if sm.GetUserCount() != 0 || sm.GetSessionCount() != 0 || len(sm.GetAllSessions()) != 0 || sm.GetSession(s.ID) == nil {
		t.Fatal("grace period is not active")
	}
	if bound, _ := sm.IsUserBoundToOtherIP(1, "127.0.0.2"); !bound {
		t.Fatal("lost IP binding")
	}
}

func TestKickMultipleConnectionsAndReconnect(t *testing.T) {
	sm := NewSessionManager(discardLogger(), nil)
	defer sm.Close()
	s := sm.GetOrCreateSession(1, "alice", "", "127.0.0.1")
	var old []*Connection
	var peers []net.Conn
	for i := 0; i < 2; i++ {
		a, b := net.Pipe()
		defer b.Close()
		old = append(old, sm.RegisterConn(s, a, nil))
		peers = append(peers, b)
	}
	other := sm.GetOrCreateSession(2, "bob", "", "127.0.0.1")
	sm.IncrementConns(other.ID)
	if sm.GetOnlineUsers()[1].ActiveConns != 2 || sm.ForceKickUser(1) != 1 || sm.ForceKickUser(1) != 0 {
		t.Fatal("kick count")
	}
	for _, p := range peers {
		p.SetReadDeadline(time.Now().Add(time.Second))
		if _, err := p.Read(make([]byte, 1)); err != io.EOF {
			t.Fatal(err)
		}
	}
	fresh := sm.GetOrCreateSession(1, "alice", "", "127.0.0.1")
	sm.IncrementConns(fresh.ID)
	for _, c := range old {
		sm.UnregisterConn(c)
	}
	if sm.GetUserCount() != 2 || sm.GetOnlineUsers()[1].ActiveConns != 1 {
		t.Fatal("old cleanup affected another connection")
	}
}

func TestConcurrentSessionSnapshots(t *testing.T) {
	sm := NewSessionManager(discardLogger(), nil)
	defer sm.Close()
	s := sm.GetOrCreateSession(1, "alice", "", "127.0.0.1")
	sm.IncrementConns(s.ID)
	done := make(chan struct{})
	go func() {
		defer close(done)
		for i := 0; i < 500; i++ {
			s.AddTraffic(3, 1)
		}
	}()
	for i := 0; i < 500; i++ {
		snapshot := sm.GetAllSessions()[0]
		if snapshot.DownloadBytes != 3*snapshot.UploadBytes || sm.GetOnlineUsers()[1].ActiveConns != 1 {
			t.Fatal("inconsistent session snapshot")
		}
	}
	<-done
}
