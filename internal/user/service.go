package user

import (
	"context"
	"errors"
	"fmt"
	"log/slog"
	"strings"

	"socks5proxy/internal/audit"
	"socks5proxy/internal/auth"
	"socks5proxy/internal/store"
)

var (
	ErrUsernameRequired = errors.New("username is required")
	ErrPasswordRequired = errors.New("password is required")
	ErrUsernameInvalid  = errors.New("username contains invalid characters")
	ErrUsernameTooLong  = errors.New("username is too long")
	ErrPasswordTooLong  = errors.New("password is too long")
	ErrUserExists       = errors.New("user already exists")
	ErrUserNotFound     = errors.New("user not found")
)

// UserRepository 用户仓储接口
type UserRepository interface {
	Windows(context.Context) ([]*store.Window, error)
	Window(context.Context, int64) (*store.Window, error)
	SaveWindow(context.Context, *store.Window, bool) error
	SaveUsage(context.Context, int64, store.Controls) error
	ChangeControls(context.Context, []int64, func(*store.User) error) ([]*store.User, error)
	Create(ctx context.Context, u *store.User) error
	GetByID(ctx context.Context, id int64) (*store.User, error)
	GetByUsername(ctx context.Context, username string) (*store.User, error)
	Update(ctx context.Context, u *store.User) error
	Delete(ctx context.Context, id int64) error
	List(ctx context.Context, offset, limit int) ([]*store.User, error)
	ListByStatus(ctx context.Context, status string, offset, limit int) ([]*store.User, error)
	Count(ctx context.Context) (int64, error)
	CountByStatus(ctx context.Context, status string) (int64, error)
	UpdateStatus(ctx context.Context, id int64, status string) error
	UpdatePassword(ctx context.Context, id int64, passwordHash string) error
	UpdateNote(ctx context.Context, id int64, note string) error
	ExistsByUsername(ctx context.Context, username string) (bool, error)
	BatchUpdateStatus(ctx context.Context, ids []int64, status string) error
	BatchDelete(ctx context.Context, ids []int64) error
}

// UserService 用户服务
type UserService struct {
	// 在服务启动时绑定，凭据变化后立即吊销客户端会话。
	RevokeClientTokens func(int64)
	Controller         *Controller
	userRepo           UserRepository
	authSvc            *auth.AuthService
	logger             *slog.Logger
	auditSvc           *audit.Service
}

// NewUserService 创建用户服务
func NewUserService(userRepo UserRepository, authSvc *auth.AuthService, logger *slog.Logger) *UserService {
	return &UserService{
		Controller: newController(userRepo, logger),
		userRepo:   userRepo,
		authSvc:    authSvc,
		logger:     logger,
	}
}

// SetAuditService 设置审计服务
func (s *UserService) SetAuditService(auditSvc *audit.Service) {
	s.auditSvc = auditSvc
}

// validateUsername 验证用户名
func validateUsername(username string) error {
	if username == "" {
		return ErrUsernameRequired
	}
	if len(username) > 100 {
		return ErrUsernameTooLong
	}
	// 只允许字母、数字、下划线和连字符
	for _, r := range username {
		if !((r >= 'a' && r <= 'z') || (r >= 'A' && r <= 'Z') ||
			(r >= '0' && r <= '9') || r == '_' || r == '-') {
			return ErrUsernameInvalid
		}
	}
	return nil
}

// validatePassword 验证密码
func validatePassword(password string) error {
	if password == "" {
		return ErrPasswordRequired
	}
	if len(password) > 72 {
		return ErrPasswordTooLong
	}
	return nil
}

// CreateUser 创建用户
func (s *UserService) CreateUser(ctx context.Context, username, password, note string) (*store.User, error) {
	return s.CreateControlled(ctx, username, password, note, Patch{})
}

func (s *UserService) ValidateCreate(ctx context.Context, username, password string, p Patch) error {
	if err := validateUsername(username); err != nil {
		return err
	}
	if err := validatePassword(password); err != nil {
		return err
	}
	if err := p.Apply(&store.Controls{}); err != nil {
		return err
	}
	if p.Window.Mode == "set" {
		if _, err := s.Window(ctx, *p.Window.Value); err != nil {
			return fmt.Errorf("%w: 模板不存在", ErrControls)
		}
	}
	exists, err := s.userRepo.ExistsByUsername(ctx, username)
	if err != nil {
		return err
	}
	if exists {
		return ErrUserExists
	}
	return nil
}

func (s *UserService) CreateControlled(ctx context.Context, username, password, note string, p Patch) (*store.User, error) {
	if err := s.ValidateCreate(ctx, username, password, p); err != nil {
		return nil, err
	}
	// 哈希密码
	passwordHash, err := s.authSvc.HashPassword(password)
	if err != nil {
		return nil, fmt.Errorf("hash password: %w", err)
	}

	u := &store.User{
		Username:     username,
		PasswordHash: passwordHash,
		Status:       store.UserStatusActive,
		Note:         note,
	}

	if err := p.Apply(&u.Controls); err != nil {
		return nil, err
	}
	if err := s.userRepo.Create(ctx, u); err != nil {
		return nil, fmt.Errorf("create user: %w", err)
	}

	s.logger.Info("user created", "username", username, "id", u.ID)

	// 记录审计日志
	if s.auditSvc != nil {
		detail := fmt.Sprintf("username=%s", username)
		_ = s.auditSvc.LogUserAction(ctx, store.AuthActionUserCreate, u.ID, detail)
	}

	return u, nil
}

// GetUser 获取用户
func (s *UserService) GetUser(ctx context.Context, id int64) (*store.User, error) {
	u, err := s.userRepo.GetByID(ctx, id)
	if err != nil {
		return nil, fmt.Errorf("get user: %w", err)
	}
	if u == nil {
		return nil, ErrUserNotFound
	}
	s.Controller.overlay(u)
	return u, nil
}

// ListUsers 列出用户
func (s *UserService) ListUsers(ctx context.Context, page int, pageSize int, status, keyword string) ([]*store.User, int64, error) {
	// 计算偏移量
	offset := 0
	if page > 1 {
		offset = (page - 1) * pageSize
	}

	var users []*store.User
	var total int64
	var err error

	if status != "" {
		users, err = s.userRepo.ListByStatus(ctx, status, offset, pageSize)
		if err != nil {
			return nil, 0, fmt.Errorf("list users by status: %w", err)
		}
		total, err = s.userRepo.CountByStatus(ctx, status)
	} else {
		users, err = s.userRepo.List(ctx, offset, pageSize)
		if err != nil {
			return nil, 0, fmt.Errorf("list users: %w", err)
		}
		total, err = s.userRepo.Count(ctx)
	}

	if err != nil {
		return nil, 0, fmt.Errorf("count users: %w", err)
	}

	// 过滤关键字
	if keyword != "" {
		lowerKeyword := strings.ToLower(keyword)
		var filtered []*store.User
		for _, u := range users {
			if strings.Contains(strings.ToLower(u.Username), lowerKeyword) ||
				strings.Contains(strings.ToLower(u.Note), lowerKeyword) {
				filtered = append(filtered, u)
			}
		}
		users = filtered
	}

	for _, u := range users {
		s.Controller.overlay(u)
	}
	return users, total, nil
}

// UpdateUser 更新用户
func (s *UserService) UpdateUser(ctx context.Context, id int64, username, password *string, note *string, p Patch) (*store.User, error) {
	u, err := s.GetUser(ctx, id)
	if err != nil {
		return nil, err
	}

	// 更新用户名
	if username != nil {
		if err := validateUsername(*username); err != nil {
			return nil, err
		}
		if u.Username != *username {
			// 检查新用户名是否已存在
			exists, err := s.userRepo.ExistsByUsername(ctx, *username)
			if err != nil {
				return nil, fmt.Errorf("check username exists: %w", err)
			}
			if exists {
				return nil, ErrUserExists
			}
			u.Username = *username
		}
	}

	// 更新密码
	if password != nil {
		if err := validatePassword(*password); err != nil {
			return nil, err
		}
		passwordHash, err := s.authSvc.HashPassword(*password)
		if err != nil {
			return nil, fmt.Errorf("hash password: %w", err)
		}
		u.PasswordHash = passwordHash
	}

	// 更新备注
	if note != nil {
		u.Note = *note
	}

	changed, err := s.change(ctx, []int64{id}, p, func(current *store.User) error {
		if username != nil {
			current.Username = u.Username
		}
		if password != nil {
			current.PasswordHash = u.PasswordHash
		}
		if note != nil {
			current.Note = u.Note
		}
		return nil
	})
	if err != nil {
		return nil, err
	}
	u = changed[0]
	if password != nil || username != nil {
		s.revokeClients(id)
	}

	s.logger.Info("user updated", "id", id)

	// 记录审计日志
	if s.auditSvc != nil {
		var changedFields []string
		if p != (Patch{}) {
			changedFields = append(changedFields, "controls")
		}
		if username != nil {
			changedFields = append(changedFields, "username")
		}
		if password != nil {
			changedFields = append(changedFields, "password")
		}
		if note != nil {
			changedFields = append(changedFields, "note")
		}
		detail := fmt.Sprintf("username=%s, changed_fields=%s", u.Username, strings.Join(changedFields, "|"))
		_ = s.auditSvc.LogUserAction(ctx, store.AuthActionUserUpdate, id, detail)
	}

	return u, nil
}

// EnableUser 启用用户
func (s *UserService) EnableUser(ctx context.Context, id int64) error {
	u, err := s.GetUser(ctx, id)
	if err != nil {
		return err
	}

	if err := s.userRepo.UpdateStatus(ctx, id, store.UserStatusActive); err != nil {
		return fmt.Errorf("enable user: %w", err)
	}
	s.logger.Info("user enabled", "id", id)

	// 记录审计日志
	if s.auditSvc != nil {
		_ = s.auditSvc.LogUserAction(ctx, store.AuthActionUserEnable, id, fmt.Sprintf("username=%s", u.Username))
	}

	return nil
}

// DisableUser 禁用用户
func (s *UserService) DisableUser(ctx context.Context, id int64) error {
	u, err := s.GetUser(ctx, id)
	if err != nil {
		return err
	}

	if err := s.Controller.revoke([]int64{id}, false, func() error { return s.userRepo.UpdateStatus(ctx, id, store.UserStatusDisabled) }); err != nil {
		return fmt.Errorf("disable user: %w", err)
	}
	s.revokeClients(id)
	s.logger.Info("user disabled", "id", id)

	// 记录审计日志
	if s.auditSvc != nil {
		_ = s.auditSvc.LogUserAction(ctx, store.AuthActionUserDisable, id, fmt.Sprintf("username=%s", u.Username))
	}

	return nil
}

// DeleteUser 删除用户
func (s *UserService) DeleteUser(ctx context.Context, id int64) error {
	u, err := s.GetUser(ctx, id)
	if err != nil {
		return err
	}

	if err := s.Controller.revoke([]int64{id}, true, func() error { return s.userRepo.Delete(ctx, id) }); err != nil {
		return fmt.Errorf("delete user: %w", err)
	}
	s.revokeClients(id)
	s.logger.Info("user deleted", "id", id)

	// 记录审计日志
	if s.auditSvc != nil {
		_ = s.auditSvc.LogUserAction(ctx, store.AuthActionUserDelete, id, fmt.Sprintf("username=%s", u.Username))
	}

	return nil
}

// BatchEnableUsers 批量启用用户
func (s *UserService) BatchEnableUsers(ctx context.Context, ids []int64) error {
	if err := s.userRepo.BatchUpdateStatus(ctx, ids, store.UserStatusActive); err != nil {
		return fmt.Errorf("batch enable users: %w", err)
	}
	s.logger.Info("users batch enabled", "count", len(ids))

	// 记录审计日志
	if s.auditSvc != nil {
		detail := fmt.Sprintf("count=%d", len(ids))
		_ = s.auditSvc.LogBatchAction(ctx, store.AuthActionUserBatchEnable, detail)
	}

	return nil
}

// BatchDisableUsers 批量禁用用户
func (s *UserService) BatchDisableUsers(ctx context.Context, ids []int64) error {
	if err := s.Controller.revoke(ids, false, func() error { return s.userRepo.BatchUpdateStatus(ctx, ids, store.UserStatusDisabled) }); err != nil {
		return fmt.Errorf("batch disable users: %w", err)
	}
	s.revokeClients(ids...)
	s.logger.Info("users batch disabled", "count", len(ids))

	// 记录审计日志
	if s.auditSvc != nil {
		detail := fmt.Sprintf("count=%d", len(ids))
		_ = s.auditSvc.LogBatchAction(ctx, store.AuthActionUserBatchDisable, detail)
	}

	return nil
}

// BatchDeleteUsers 批量删除用户
func (s *UserService) BatchDeleteUsers(ctx context.Context, ids []int64) error {
	if err := s.Controller.revoke(ids, true, func() error { return s.userRepo.BatchDelete(ctx, ids) }); err != nil {
		return fmt.Errorf("batch delete users: %w", err)
	}
	s.revokeClients(ids...)
	s.logger.Info("users batch deleted", "count", len(ids))

	// 记录审计日志
	if s.auditSvc != nil {
		detail := fmt.Sprintf("count=%d", len(ids))
		_ = s.auditSvc.LogBatchAction(ctx, store.AuthActionUserBatchDelete, detail)
	}

	return nil
}

// BatchCreateUsers 批量创建用户
type BatchUser struct {
	Username string
	Password string
	Note     string
}

type BatchCreateResult struct {
	Success  []*store.User
	Failed   []string
	Warnings []string
}

func (s *UserService) BatchCreateUsers(ctx context.Context, users []BatchUser) *BatchCreateResult {
	result := &BatchCreateResult{
		Success:  make([]*store.User, 0),
		Failed:   make([]string, 0),
		Warnings: make([]string, 0),
	}

	for _, u := range users {
		if err := validateUsername(u.Username); err != nil {
			result.Failed = append(result.Failed, fmt.Sprintf("%s: %v", u.Username, err))
			continue
		}
		if err := validatePassword(u.Password); err != nil {
			result.Failed = append(result.Failed, fmt.Sprintf("%s: %v", u.Username, err))
			continue
		}

		// 检查用户名是否已存在
		exists, err := s.userRepo.ExistsByUsername(ctx, u.Username)
		if err != nil {
			result.Failed = append(result.Failed, fmt.Sprintf("%s: check failed: %v", u.Username, err))
			continue
		}
		if exists {
			result.Failed = append(result.Failed, fmt.Sprintf("%s: user already exists", u.Username))
			continue
		}

		// 哈希密码
		passwordHash, err := s.authSvc.HashPassword(u.Password)
		if err != nil {
			result.Failed = append(result.Failed, fmt.Sprintf("%s: hash password failed: %v", u.Username, err))
			continue
		}

		newUser := &store.User{
			Username:     u.Username,
			PasswordHash: passwordHash,
			Status:       store.UserStatusActive,
			Note:         u.Note,
		}

		if err := s.userRepo.Create(ctx, newUser); err != nil {
			result.Failed = append(result.Failed, fmt.Sprintf("%s: create failed: %v", u.Username, err))
			continue
		}

		result.Success = append(result.Success, newUser)
	}

	s.logger.Info("users batch created", "success", len(result.Success), "failed", len(result.Failed))

	// 记录审计日志
	if s.auditSvc != nil {
		detail := fmt.Sprintf("success=%d, failed=%d", len(result.Success), len(result.Failed))
		_ = s.auditSvc.LogBatchAction(ctx, store.AuthActionUserBatchCreate, detail)
	}

	return result
}

func (s *UserService) revokeClients(ids ...int64) {
	if s.RevokeClientTokens != nil {
		for _, id := range ids {
			s.RevokeClientTokens(id)
		}
	}
}

var ErrOwnPassword = errors.New("invalid password change")

// ChangeOwnPassword 在事务外执行 bcrypt，事务内再次比对旧哈希，防止覆盖并发改密。
func (s *UserService) ChangeOwnPassword(ctx context.Context, u *store.User, old, next string) (*store.User, error) {
	if len(next) < 6 || len(next) > 72 || next == old || len(old) > 72 || !auth.CheckPassword(old, u.PasswordHash) {
		return nil, ErrOwnPassword
	}
	hash, err := s.authSvc.HashPassword(next)
	if err != nil {
		return nil, err
	}
	users, err := s.change(ctx, []int64{u.ID}, Patch{}, func(current *store.User) error {
		if !current.IsActive() || current.PasswordHash != u.PasswordHash || current.Username != u.Username {
			return ErrOwnPassword
		}
		current.PasswordHash = hash
		return nil
	})
	if err != nil {
		return nil, err
	}
	s.revokeClients(u.ID)
	return users[0], nil
}
