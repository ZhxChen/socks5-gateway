package store

import (
	"context"
	"log/slog"
	"time"
)

// CleanupService 定时清理过期数据（审计日志、历史会话）
type CleanupService struct {
	db                   *DB
	logger               *slog.Logger
	auditRetentionDays   int
	sessionRetentionDays int
}

// NewCleanupService 创建清理服务
func NewCleanupService(db *DB, logger *slog.Logger) *CleanupService {
	return &CleanupService{
		db:                   db,
		logger:               logger,
		auditRetentionDays:   30, // 默认保留 30 天审计日志
		sessionRetentionDays: 90, // 默认保留 90 天历史会话
	}
}

// Run 启动定时清理任务（阻塞执行，应在 goroutine 中调用）
func (s *CleanupService) Run(ctx context.Context) {
	// 启动时先执行一次清理，之后每天执行一次
	s.cleanup()

	ticker := time.NewTicker(24 * time.Hour)
	defer ticker.Stop()

	for {
		select {
		case <-ctx.Done():
			s.logger.Info("cleanup service stopping")
			return
		case <-ticker.C:
			s.cleanup()
		}
	}
}

func (s *CleanupService) cleanup() {
	s.logger.Info("starting periodic cleanup task")
	ctx := context.Background()

	// 1. 清理过期审计日志
	auditRes, err := s.db.ExecContext(ctx, `
		DELETE FROM audit_logs 
		WHERE created_at < datetime('now', ?)
	`, "-"+uintToString(s.auditRetentionDays)+" days")

	if err != nil {
		s.logger.Error("failed to cleanup audit logs", "error", err)
	} else if rows, _ := auditRes.RowsAffected(); rows > 0 {
		s.logger.Info("cleanup audit logs completed", "deleted_rows", rows, "retention_days", s.auditRetentionDays)
	}

	// 2. 清理过期历史会话
	sessionRes, err := s.db.ExecContext(ctx, `
		DELETE FROM sessions 
		WHERE started_at < datetime('now', ?)
	`, "-"+uintToString(s.sessionRetentionDays)+" days")

	if err != nil {
		s.logger.Error("failed to cleanup historical sessions", "error", err)
	} else if rows, _ := sessionRes.RowsAffected(); rows > 0 {
		s.logger.Info("cleanup historical sessions completed", "deleted_rows", rows, "retention_days", s.sessionRetentionDays)
	}

	// 3. (可选) 清理过期每日流量统计（这里暂保留 365 天）
	trafficRes, err := s.db.ExecContext(ctx, `
		DELETE FROM traffic_daily 
		WHERE date < date('now', '-365 days')
	`)
	if err != nil {
		s.logger.Error("failed to cleanup daily traffic", "error", err)
	} else if rows, _ := trafficRes.RowsAffected(); rows > 0 {
		s.logger.Info("cleanup daily traffic completed", "deleted_rows", rows, "retention_days", 365)
	}
}

func uintToString(i int) string {
	importStr := "0"
	if i > 0 {
		importStr = ""
		for i > 0 {
			importStr = string(rune('0'+(i%10))) + importStr
			i /= 10
		}
	}
	return importStr
}
