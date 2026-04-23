package audit

import (
	"context"
	"fmt"
	"log/slog"
	"strconv"

	"socks5proxy/internal/store"
)

// Service 审计服务
type Service struct {
	repo   store.AuditRepository
	logger *slog.Logger
	actor  string
}

// NewService 创建审计服务
func NewService(repo store.AuditRepository, logger *slog.Logger) *Service {
	return &Service{
		repo:   repo,
		logger: logger,
		actor:  "system",
	}
}

// SetActor 设置执行者（用于切换上下文）
func (s *Service) SetActor(actor string) {
	s.actor = actor
}

// LogAction 记录操作
func (s *Service) LogAction(ctx context.Context, action, targetType, targetID, detail string) error {
	s.logger.Info("audit event",
		"actor", s.actor,
		"action", action,
		"target_type", targetType,
		"target_id", targetID,
		"detail", detail)

	if s.repo == nil {
		return nil
	}

	log := &store.AuditLog{
		Actor:      s.actor,
		Action:     action,
		TargetType: targetType,
		TargetID:   targetID,
		Detail:     detail,
	}

	if err := s.repo.Create(ctx, log); err != nil {
		s.logger.Error("failed to create audit log",
			"actor", s.actor,
			"action", action,
			"target_type", targetType,
			"error", err)
		return err
	}

	return nil
}

// LogUserAction 记录用户操作（便捷方法）
func (s *Service) LogUserAction(ctx context.Context, action string, userID int64, detail string) error {
	return s.LogAction(ctx, action, store.TargetTypeUser, strconv.FormatInt(userID, 10), detail)
}

// LogAuthSuccess 记录认证成功
func (s *Service) LogAuthSuccess(ctx context.Context, username, remoteAddr string) error {
	detail := fmt.Sprintf("username=%s, remote_addr=%s", username, remoteAddr)
	return s.LogAction(ctx, store.AuthActionProxyAuthSuccess, store.TargetTypeUser, username, detail)
}

// LogAuthFailed 记录认证失败
func (s *Service) LogAuthFailed(ctx context.Context, username, remoteAddr, reason string) error {
	detail := fmt.Sprintf("username=%s, remote_addr=%s, reason=%s", username, remoteAddr, reason)
	s.logger.Warn("audit event",
		"actor", s.actor,
		"action", store.AuthActionProxyAuthFailed,
		"target_type", store.TargetTypeUser,
		"target_id", username,
		"detail", detail)

	return nil
}

// LogSessionCreate 记录会话创建
func (s *Service) LogSessionCreate(ctx context.Context, sessionID string, userID int64, username, remoteAddr string) error {
	detail := fmt.Sprintf("user_id=%d, username=%s, remote_addr=%s", userID, username, remoteAddr)
	return s.LogAction(ctx, store.AuthActionSessionCreate, store.TargetTypeSession, sessionID, detail)
}

// LogSessionEnd 记录会话结束
func (s *Service) LogSessionEnd(ctx context.Context, sessionID string, userID int64, username string, duration string) error {
	detail := fmt.Sprintf("user_id=%d, username=%s, duration=%s", userID, username, duration)
	return s.LogAction(ctx, store.AuthActionSessionEnd, store.TargetTypeSession, sessionID, detail)
}

// LogSystemAction 记录系统操作
func (s *Service) LogSystemAction(ctx context.Context, action, detail string) error {
	return s.LogAction(ctx, action, store.TargetTypeSystem, "system", detail)
}

// LogBatchAction 记录批量操作（target 为 "batch"）
func (s *Service) LogBatchAction(ctx context.Context, action, detail string) error {
	return s.LogAction(ctx, action, store.TargetTypeUser, "batch", detail)
}
