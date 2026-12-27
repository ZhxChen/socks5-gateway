package traffic

import (
	"context"
	"errors"
	"io"
	"log/slog"
	"sync"
	"testing"
	"time"

	"socks5proxy/internal/store"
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

func TestRatesExpireOnReadAndWrap(t *testing.T) {
	rc := NewRateCalculator()
	rc.add(100, 500, 100)
	rc.add(100, 500, 0)
	rc.add(102, 100, 0)
	if down, up := rc.rates(102); down != 220 || up != 20 {
		t.Fatalf("rates %v %v", down, up)
	}
	if down, up := rc.rates(103); down != 220 || up != 0 {
		t.Fatalf("independent idle %v %v", down, up)
	}
	if down, up := rc.rates(105); down != 0 || up != 0 {
		t.Fatalf("idle %v %v", down, up)
	}
	rc.add(107, 0, 50)
	if down, up := rc.rates(107); down != 0 || up != 10 {
		t.Fatalf("wrap %v %v", down, up)
	}
	rc.reset()
	rc.add(time.Now().Unix()-3, 123, 456)
	if rc.GetInboundRate() != 0 || rc.GetOutboundRate() != 0 || rc.GetTotalRate() != 0 {
		t.Fatal("stale rate without writes")
	}
}

type dailyStore struct {
	store.TrafficRepository
	rows map[string]store.TrafficDaily
	fail string
}

func (r *dailyStore) UpsertDaily(_ context.Context, d *store.TrafficDaily) error {
	if d.Date == r.fail {
		return errors.New("test failure")
	}
	row := r.rows[d.Date]
	row.UserID, row.Date = d.UserID, d.Date
	row.DownloadBytes += d.DownloadBytes
	row.UploadBytes += d.UploadBytes
	row.TotalBytes += d.TotalBytes
	r.rows[d.Date] = row
	return nil
}

func (r *dailyStore) GetAllDaily(_ context.Context, date string) ([]*store.TrafficDaily, error) {
	if row, ok := r.rows[date]; ok {
		return []*store.TrafficDaily{&row}, nil
	}
	return nil, nil
}

func TestMidnightRetryAndBaseline(t *testing.T) {
	tm := NewTrafficManager(testLogger(), time.Hour, true)
	defer tm.Close()
	now := time.Now()
	today, yesterday := now.Format(time.DateOnly), now.AddDate(0, 0, -1).Format(time.DateOnly)
	repo := &dailyStore{rows: make(map[string]store.TrafficDaily), fail: yesterday}
	tm.SetRepository(repo)
	u := tm.GetOrCreateUserTraffic(1, "a", "")
	u.record(now.AddDate(0, 0, -1), 100, 10)
	u.record(now, 200, 20)
	if got := tm.PendingToday(1)[1]; got.TotalBytes != 220 || len(tm.PendingToday(2)) != 0 {
		t.Fatal(got)
	}
	tm.persistStats()
	if len(tm.PendingToday(0)) != 0 || repo.rows[today].TotalBytes != 220 {
		t.Fatal(repo.rows)
	}
	repo.fail = ""
	u.AddOutbound(5)
	tm.persistStats()
	tm.persistStats()
	if repo.rows[yesterday].TotalBytes != 110 || repo.rows[today].UploadBytes != 25 || repo.rows[today].TotalBytes != 225 {
		t.Fatal(repo.rows)
	}
}

func TestConcurrentDailyTotals(t *testing.T) {
	tm := NewTrafficManager(testLogger(), time.Hour, true)
	defer tm.Close()
	repo := &dailyStore{rows: make(map[string]store.TrafficDaily)}
	tm.SetRepository(repo)
	today := time.Now().Format(time.DateOnly)
	var wg sync.WaitGroup
	for i := 0; i < 4; i++ {
		wg.Add(1)
		go func() {
			defer wg.Done()
			for j := 0; j < 250; j++ {
				tm.RecordInbound(1, 2)
				tm.RecordOutbound(1, 1)
				if j%20 == 0 {
					tm.persistStats()
				}
				if j%50 == 0 {
					tm.FlushUserTraffic(1)
				}
			}
		}()
	}
	var previous int64
	for i := 0; i < 300; i++ {
		tm.GetSnapshot()
		rows, err := tm.DailyTotals(context.Background(), repo, today)
		got := rows[1].TotalBytes
		if err != nil || got < previous || got > 3000 {
			t.Errorf("total %d after %d, err=%v", got, previous, err)
		}
		previous = got
	}
	wg.Wait()
	rows, err := tm.DailyTotals(context.Background(), repo, today)
	if err != nil || rows[1].DownloadBytes != 2000 || rows[1].UploadBytes != 1000 {
		t.Fatal(rows, err)
	}
}

func TestDailyWithoutPersistence(t *testing.T) {
	tm := NewTrafficManager(testLogger(), time.Hour, false)
	defer tm.Close()
	now := time.Now()
	u := tm.GetOrCreateUserTraffic(1, "alice", "")
	u.record(now.AddDate(0, 0, -1), 200, 300)
	u.record(now, 10, 20)
	rows, err := tm.DailyTotals(context.Background(), nil, now.Format(time.DateOnly))
	if err != nil || rows[1].TotalBytes != 30 || rows[1].DownloadBytes != 10 || rows[1].UploadBytes != 20 {
		t.Fatal(rows, err)
	}
}

func (r *dailyStore) UserTotals(_ context.Context, _ int64, date string) (int64, int64, error) {
	var total int64
	for _, d := range r.rows {
		total += d.TotalBytes
	}
	return r.rows[date].TotalBytes, total, nil
}

func TestUserTotalsDuringFlush(t *testing.T) {
	tm := NewTrafficManager(testLogger(), time.Hour, true)
	defer tm.Close()
	now := time.Now()
	repo := &dailyStore{rows: make(map[string]store.TrafficDaily), fail: now.AddDate(0, 0, -1).Format(time.DateOnly)}
	tm.SetRepository(repo)
	u := tm.GetOrCreateUserTraffic(1, "alice", "")
	u.record(now.AddDate(0, 0, -1), 20, 30)
	u.record(now, 90, 10)
	var wg sync.WaitGroup
	wg.Add(1)
	go func() {
		defer wg.Done()
		for i := 0; i < 100; i++ {
			tm.persistStats()
		}
	}()
	check := func() {
		today, history, err := tm.UserTotals(context.Background(), 1)
		if today != 100 || history != 150 || err != nil {
			t.Errorf("totals %d %d %v", today, history, err)
		}
	}
	for i := 0; i < 100; i++ {
		check()
	}
	wg.Wait()
	repo.fail = ""
	tm.FlushUserTraffic(1)
	check()
}
