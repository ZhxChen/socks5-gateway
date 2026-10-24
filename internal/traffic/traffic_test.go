package traffic

import (
	"io"
	"log/slog"
	"testing"
	"time"
)

func testLogger() *slog.Logger {
	return slog.New(slog.NewTextHandler(io.Discard, nil))
}

func TestPersistStatsWithoutRepositoryDoesNotDeadlock(t *testing.T) {
	tm := NewTrafficManager(testLogger(), time.Minute, true)
	defer tm.Close()

	stats := tm.GetOrCreateUserTraffic(1, "demo", "")
	stats.AddInbound(128)
	stats.AddOutbound(256)

	done := make(chan struct{})
	go func() {
		tm.persistStats()
		close(done)
	}()

	select {
	case <-done:
	case <-time.After(2 * time.Second):
		t.Fatal("persistStats() timed out")
	}
}
