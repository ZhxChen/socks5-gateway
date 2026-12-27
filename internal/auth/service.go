package auth

import (
	"context"
	"errors"
	"fmt"
	"log/slog"
	"net"
	"strings"

	"socks5proxy/internal/audit"
	"socks5proxy/internal/store"
)

var (
	ErrUserNotFound         = errors.New("user not found")
	ErrInvalidPassword      = errors.New("invalid password")
	ErrUserDisabled         = errors.New("user disabled")
	ErrInvalidUsername      = errors.New("invalid username")
	ErrInvalidPasswordInput = errors.New("invalid password")
	ErrUserIPBound          = errors.New("user is bound to another IP address")
)

// UserRepository 用户仓储接口
type UserRepository interface {
	GetByUsername(ctx context.Context, username string) (*store.User, error)
}

// SessionChecker 会话检查接口（避免 auth ↔ session 循环依赖）
type SessionChecker interface {
	IsUserBoundToOtherIP(userID int64, remoteIP string) (bool, string)
}

// AuthService 认证服务
type AuthService struct {
	Policy interface {
		Check(context.Context, *store.User) error
	}
	userRepo       UserRepository
	logger         *slog.Logger
	auditSvc       *audit.Service
	sessionChecker SessionChecker
}

// NewAuthService 创建认证服务
func NewAuthService(userRepo UserRepository, logger *slog.Logger) *AuthService {
	return &AuthService{
		userRepo: userRepo,
		logger:   logger,
	}
}

// SetAuditService 设置审计服务
func (s *AuthService) SetAuditService(auditSvc *audit.Service) {
	s.auditSvc = auditSvc
}

// SetSessionChecker 注入会话检查器（用于单 IP 绑定）
func (s *AuthService) SetSessionChecker(checker SessionChecker) {
	s.sessionChecker = checker
}

// AuthenticateProxyUser 代理用户认证（含单 IP 绑定检查）
func (s *AuthService) AuthenticateProxyUser(ctx context.Context, username, password, remoteAddr string) (*store.User, error) {
	// 验证用户名格式
	if username == "" {
		s.logger.Warn("proxy authentication failed: empty username", "remote_addr", remoteAddr)
		if s.auditSvc != nil {
			_ = s.auditSvc.LogAuthFailed(ctx, username, remoteAddr, "empty username")
		}
		return nil, ErrInvalidUsername
	}

	// 验证密码输入
	if password == "" {
		s.logger.Warn("proxy authentication failed: empty password", "username", username, "remote_addr", remoteAddr)
		if s.auditSvc != nil {
			_ = s.auditSvc.LogAuthFailed(ctx, username, remoteAddr, "empty password")
		}
		return nil, ErrInvalidPasswordInput
	}

	// 查找用户
	u, err := s.userRepo.GetByUsername(ctx, username)
	if err != nil {
		s.logger.Error("proxy authentication error: database query failed", "username", username, "remote_addr", remoteAddr, "error", err)
		return nil, fmt.Errorf("database error: %w", err)
	}

	if u == nil {
		s.logger.Warn("proxy authentication failed: user not found", "username", username, "remote_addr", remoteAddr)
		if s.auditSvc != nil {
			_ = s.auditSvc.LogAuthFailed(ctx, username, remoteAddr, "user not found")
		}
		return nil, ErrUserNotFound
	}

	// 检查用户状态
	if !u.IsActive() {
		s.logger.Warn("proxy authentication failed: user disabled", "username", username, "remote_addr", remoteAddr)
		if s.auditSvc != nil {
			_ = s.auditSvc.LogAuthFailed(ctx, username, remoteAddr, "user disabled")
		}
		return nil, ErrUserDisabled
	}

	// 验证密码
	if !CheckPassword(password, u.PasswordHash) {
		s.logger.Warn("proxy authentication failed: invalid password", "username", username, "remote_addr", remoteAddr)
		if s.auditSvc != nil {
			_ = s.auditSvc.LogAuthFailed(ctx, username, remoteAddr, "invalid password")
		}
		return nil, ErrInvalidPassword
	}

	if s.Policy != nil {
		if err := s.Policy.Check(ctx, u); err != nil {
			if s.auditSvc != nil {
				_ = s.auditSvc.LogAuthFailed(ctx, username, remoteAddr, "access policy")
			}
			return nil, err
		}
	}
	// 单 IP 绑定检查：同一用户同时只允许一个源 IP 使用代理
	if s.sessionChecker != nil {
		remoteIP := extractIP(remoteAddr)
		if bound, boundIP := s.sessionChecker.IsUserBoundToOtherIP(u.ID, remoteIP); bound {
			reason := fmt.Sprintf("user bound to another IP: %s", boundIP)
			s.logger.Warn("proxy authentication failed: IP binding",
				"username", username, "remote_addr", remoteAddr, "bound_ip", boundIP)
			if s.auditSvc != nil {
				_ = s.auditSvc.LogAuthFailed(ctx, username, remoteAddr, reason)
			}
			return nil, ErrUserIPBound
		}
	}

	// 认证成功仅打印调试日志，不写审计表；认证失败也只保留运行日志，避免高频落库。
	s.logger.Debug("proxy authentication success", "username", username, "remote_addr", remoteAddr)

	return u, nil
}

// HashPasswordWrapper 密码哈希包装器（供业务层使用）
func (s *AuthService) HashPassword(password string) (string, error) {
	if password == "" {
		return "", ErrInvalidPasswordInput
	}
	return HashPassword(password)
}

// GetUserByUsername 根据用户名获取用户信息
func (s *AuthService) GetUserByUsername(ctx context.Context, username string) (*store.User, error) {
	return s.userRepo.GetByUsername(ctx, username)
}

// extractIP 从 addr（host:port 或纯 IP）中提取 IP 部分
func extractIP(addr string) string {
	if addr == "" {
		return ""
	}

	host, _, err := net.SplitHostPort(addr)
	if err == nil {
		return host
	}

	if ip := net.ParseIP(strings.Trim(addr, "[]")); ip != nil {
		return ip.String()
	}

	return addr
}
