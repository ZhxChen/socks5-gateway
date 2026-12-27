package user

import (
	"context"
	"errors"
	"io"
	"log/slog"
	"net"
	"os"
	"strings"
	"sync"
	"testing"
	"time"

	"socks5proxy/internal/auth"
	"socks5proxy/internal/session"
	"socks5proxy/internal/store"
)

func setup(t *testing.T) (*UserService, *session.SessionManager) {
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
	repo := store.NewUserRepo(db)
	for _, name := range []string{"alice", "bob"} {
		if err = repo.Create(context.Background(), &store.User{Username: name, PasswordHash: "test", Status: store.UserStatusActive}); err != nil {
			t.Fatal(err)
		}
	}
	logger := slog.New(slog.NewTextHandler(io.Discard, nil))
	sm := session.NewSessionManager(logger, nil)
	t.Cleanup(sm.Close)
	s := NewUserService(repo, auth.NewAuthService(repo, logger), logger)
	s.Controller.Kicker = sm
	t.Cleanup(s.Controller.Shutdown)
	return s, sm
}

func connect(t *testing.T, s *UserService, sm *session.SessionManager) (*Lease, net.Conn) {
	t.Helper()
	sess := sm.GetOrCreateSession(1, "alice", "", "127.0.0.1")
	a, b := net.Pipe()
	reg := sm.RegisterConn(sess, a, nil)
	t.Cleanup(func() { sm.UnregisterConn(reg); a.Close(); b.Close() })
	l, err := s.Controller.Connect(context.Background(), 1)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(l.Close)
	return l, b
}

func closed(t *testing.T, conn net.Conn) {
	t.Helper()
	conn.SetReadDeadline(time.Now().Add(2 * time.Second))
	if _, err := conn.Read(make([]byte, 1)); !errors.Is(err, io.EOF) {
		t.Fatalf("not kicked: %v", err)
	}
}

func set(n int64) Change { return Change{Mode: "set", Value: &n} }

func TestDurationSharedAndDisconnect(t *testing.T) {
	s, sm := setup(t)
	ctx := context.Background()
	if err := s.BatchControls(ctx, []int64{1}, Patch{Duration: set(5)}); err != nil {
		t.Fatal(err)
	}
	a, b := connect(t, s, sm)
	_, d := connect(t, s, sm)
	start := a.account.last
	s.Controller.sweep(start.Add(3*time.Second), true)
	u, err := s.userRepo.GetByID(ctx, 1)
	if err != nil || u.Online != 3 || *u.Remaining != 2 {
		t.Fatal(u, err)
	}
	s.Controller.sweep(start.Add(5*time.Second), true)
	closed(t, b)
	closed(t, d)
	if _, err = s.Controller.Connect(ctx, 1); !errors.Is(err, ErrDenied) {
		t.Fatal(err)
	}
}

func TestOfflineGraceNotCharged(t *testing.T) {
	s, sm := setup(t)
	ctx := context.Background()
	if err := s.BatchControls(ctx, []int64{1}, Patch{Duration: set(30)}); err != nil {
		t.Fatal(err)
	}
	sess := sm.GetOrCreateSession(1, "alice", "", "127.0.0.1")
	sm.IncrementConns(sess.ID)
	l, err := s.Controller.Connect(ctx, 1)
	if err != nil {
		t.Fatal(err)
	}
	start := l.account.last
	s.Controller.sweep(start.Add(2*time.Second), false)
	l.Close()
	sm.DecrementConns(sess.ID)
	s.Controller.sweep(start.Add(25*time.Second), true)
	u, err := s.GetUser(ctx, 1)
	if err != nil || *u.Remaining != 28 || u.Online != 2 {
		t.Fatal(u, err)
	}
}

func TestExpiryDisableAndDeleteKick(t *testing.T) {
	for _, action := range []string{"expiry", "disable", "delete"} {
		t.Run(action, func(t *testing.T) {
			s, sm := setup(t)
			_, peer := connect(t, s, sm)
			ctx := context.Background()
			var err error
			switch action {
			case "expiry":
				at := time.Now().Add(100 * time.Millisecond)
				err = s.BatchControls(ctx, []int64{1}, Patch{Expiry: Change{Mode: "set", At: &at}})
			case "disable":
				err = s.DisableUser(ctx, 1)
			case "delete":
				err = s.DeleteUser(ctx, 1)
			}
			if err != nil {
				t.Fatal(err)
			}
			closed(t, peer)
		})
	}
}

func TestConcurrentQuotaAndReset(t *testing.T) {
	s, sm := setup(t)
	ctx := context.Background()
	if err := s.BatchControls(ctx, []int64{1}, Patch{Quota: set(100)}); err != nil {
		t.Fatal(err)
	}
	a, b := connect(t, s, sm)
	c, d := connect(t, s, sm)
	counts := make(chan int, 2)
	for i, l := range []*Lease{a, c} {
		go func(l *Lease, down bool) {
			n, _ := l.Write(ctx, io.Discard, make([]byte, 80), down)
			counts <- n
		}(l, i == 0)
	}
	if n := <-counts + <-counts; n != 100 {
		t.Fatal(n)
	}
	closed(t, b)
	closed(t, d)
	u, err := s.GetUser(ctx, 1)
	if err != nil || u.Used != 100 {
		t.Fatal(u, err)
	}
	reset := set(200)
	reset.Reset = true
	if err = s.BatchControls(ctx, []int64{1}, Patch{Quota: reset}); err != nil {
		t.Fatal(err)
	}
	u, err = s.GetUser(ctx, 1)
	if err != nil || u.Used != 0 || *u.Quota != 200 {
		t.Fatal(u, err)
	}
}

func TestSharedRateAndHotChange(t *testing.T) {
	s, sm := setup(t)
	ctx, cancel := context.WithTimeout(context.Background(), 4*time.Second)
	defer cancel()
	rate := int64(1000)
	if err := s.BatchControls(ctx, []int64{1}, Patch{Rate: Change{Mode: "set", Download: &rate}}); err != nil {
		t.Fatal(err)
	}
	a, _ := connect(t, s, sm)
	b, _ := connect(t, s, sm)
	start := time.Now()
	var wg sync.WaitGroup
	for _, l := range []*Lease{a, b} {
		wg.Add(1)
		go func(l *Lease) {
			defer wg.Done()
			if n, err := l.Write(ctx, io.Discard, make([]byte, 200), true); n != 200 || err != nil {
				t.Error(n, err)
			}
		}(l)
	}
	wg.Wait()
	if time.Since(start) < 280*time.Millisecond {
		t.Fatal("separate buckets")
	}
	if _, err := a.Write(ctx, io.Discard, make([]byte, 8000), false); err != nil {
		t.Fatal(err)
	}
	done := make(chan error, 1)
	go func() { _, err := b.Write(ctx, io.Discard, make([]byte, 8000), true); done <- err }()
	if err := s.BatchControls(ctx, []int64{1}, Patch{Rate: Change{Mode: "clear"}}); err != nil {
		t.Fatal(err)
	}
	select {
	case err := <-done:
		if err != nil {
			t.Fatal(err)
		}
	case <-time.After(time.Second):
		t.Fatal("rate change not applied")
	}
}

func TestBatchRollbackKeepAppendClear(t *testing.T) {
	s, _ := setup(t)
	ctx := context.Background()
	ids := []int64{1, 2}
	if err := s.BatchControls(ctx, ids, Patch{Duration: set(60), Quota: set(400)}); err != nil {
		t.Fatal(err)
	}
	for _, bad := range [][]int64{{1, 999}, {1, 1}} {
		if err := s.BatchControls(ctx, bad, Patch{Duration: set(999)}); err == nil {
			t.Fatal("expected rollback")
		}
	}
	appendTime := set(10)
	appendTime.Append = true
	if err := s.BatchControls(ctx, ids, Patch{Duration: appendTime, Quota: Change{Mode: "keep"}}); err != nil {
		t.Fatal(err)
	}
	if err := s.BatchControls(ctx, []int64{2}, Patch{Quota: Change{Mode: "clear"}}); err != nil {
		t.Fatal(err)
	}
	a, _ := s.GetUser(ctx, 1)
	b, _ := s.GetUser(ctx, 2)
	if *a.Remaining != 70 || *b.Remaining != 70 || *a.Quota != 400 || b.Quota != nil {
		t.Fatal(a, b)
	}
}

func TestWindowHotUpdate(t *testing.T) {
	s, sm := setup(t)
	ctx := context.Background()
	w := &store.Window{Name: "模板", Rules: make([]string, 7)}
	for i := range w.Rules {
		w.Rules[i] = strings.Repeat("1", 24)
	}
	if err := s.SaveWindow(ctx, w, false); err != nil {
		t.Fatal(err)
	}
	if err := s.BatchControls(ctx, []int64{1}, Patch{Window: set(w.ID)}); err != nil {
		t.Fatal(err)
	}
	_, peer := connect(t, s, sm)
	updated := &store.Window{ID: w.ID, Name: w.Name, Rules: make([]string, 7)}
	for i := range updated.Rules {
		updated.Rules[i] = strings.Repeat("0", 24)
	}
	if err := s.SaveWindow(ctx, updated, false); err != nil {
		t.Fatal(err)
	}
	closed(t, peer)
	if err := s.SaveWindow(ctx, updated, true); err != nil {
		t.Fatal(err)
	}
	u, _ := s.GetUser(ctx, 1)
	if u.TemplateID != nil {
		t.Fatal("binding survived deletion")
	}
}

func TestShutdownSettlesAndCloses(t *testing.T) {
	s, sm := setup(t)
	ctx := context.Background()
	if err := s.BatchControls(ctx, []int64{1}, Patch{Quota: set(500)}); err != nil {
		t.Fatal(err)
	}
	sess := sm.GetOrCreateSession(1, "alice", "", "127.0.0.1")
	a, b := net.Pipe()
	defer b.Close()
	sm.RegisterConn(sess, a, nil)
	l, err := s.Controller.Connect(ctx, 1)
	if err != nil {
		t.Fatal(err)
	}
	if _, err = l.Write(ctx, io.Discard, make([]byte, 123), true); err != nil {
		l.Close()
		t.Fatal(err)
	}
	done := make(chan struct{})
	go func() { s.Controller.Shutdown(); close(done) }()
	b.SetReadDeadline(time.Now().Add(2 * time.Second))
	_, err = b.Read(make([]byte, 1))
	l.Close()
	if err != io.EOF {
		t.Fatal(err)
	}
	select {
	case <-done:
	case <-time.After(time.Second):
		t.Fatal("shutdown stalled")
	}
	u, err := s.userRepo.GetByID(ctx, 1)
	if err != nil || u.Used != 123 {
		t.Fatal(u, err)
	}
}
