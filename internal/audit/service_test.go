package audit

import (
	"context"
	"io"
	"log/slog"
	"testing"

	"socks5proxy/internal/store"
)

type stubAuditRepo struct {
	createCalls int
	lastLog     *store.AuditLog
}

func (r *stubAuditRepo) Create(_ context.Context, log *store.AuditLog) error {
	r.createCalls++
	copyLog := *log
	r.lastLog = &copyLog
	return nil
}

func (r *stubAuditRepo) List(_ context.Context, _ *store.AuditFilter) ([]*store.AuditLog, int64, error) {
	return nil, 0, nil
}

func newTestLogger() *slog.Logger {
	return slog.New(slog.NewTextHandler(io.Discard, nil))
}

func TestLogActionPersistsToRepo(t *testing.T) {
	repo := &stubAuditRepo{}
	svc := NewService(repo, newTestLogger())

	if err := svc.LogAction(context.Background(), store.AuthActionUserCreate, store.TargetTypeUser, "42", "username=demo"); err != nil {
		t.Fatalf("LogAction() error = %v", err)
	}

	if repo.createCalls != 1 {
		t.Fatalf("repo.createCalls = %d, want 1", repo.createCalls)
	}
	if repo.lastLog == nil {
		t.Fatal("repo.lastLog is nil")
	}
	if repo.lastLog.Action != store.AuthActionUserCreate {
		t.Fatalf("repo.lastLog.Action = %q, want %q", repo.lastLog.Action, store.AuthActionUserCreate)
	}
}

func TestLogAuthFailedDoesNotPersistToRepo(t *testing.T) {
	repo := &stubAuditRepo{}
	svc := NewService(repo, newTestLogger())

	if err := svc.LogAuthFailed(context.Background(), "demo", "127.0.0.1:12345", "invalid password"); err != nil {
		t.Fatalf("LogAuthFailed() error = %v", err)
	}

	if repo.createCalls != 0 {
		t.Fatalf("repo.createCalls = %d, want 0", repo.createCalls)
	}
}
