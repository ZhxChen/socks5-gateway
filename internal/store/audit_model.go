package store

import "time"

// AuditLog 审计日志
type AuditLog struct {
	ID         int64
	Actor      string // 执行者（用户名或 system）
	Action     string // 操作类型
	TargetType string // 目标类型（user, session, system）
	TargetID   string // 目标 ID
	Detail     string // 操作详情
	CreatedAt  time.Time
}

// AuditFilter 审计日志过滤器
type AuditFilter struct {
	Actor      string // 执行者过滤
	Action     string // 操作类型过滤
	TargetType string // 目标类型过滤
	StartDate  string // 开始日期（YYYY-MM-DD）
	EndDate    string // 结束日期（YYYY-MM-DD）
	Page       int    // 页码
	Limit      int    // 每页数量
}

// 审计操作类型常量
const (
	// 用户操作
	AuthActionUserCreate       = "user_create"
	AuthActionUserUpdate       = "user_update"
	AuthActionUserDelete       = "user_delete"
	AuthActionUserEnable       = "user_enable"
	AuthActionUserDisable      = "user_disable"
	AuthActionUserBatchCreate  = "user_batch_create"
	AuthActionUserBatchDelete  = "user_batch_delete"
	AuthActionUserBatchEnable  = "user_batch_enable"
	AuthActionUserBatchDisable = "user_batch_disable"

	// 认证操作
	AuthActionProxyAuthSuccess = "proxy_auth_success"
	AuthActionProxyAuthFailed  = "proxy_auth_failed"

	// 会话操作
	AuthActionSessionCreate    = "session_create"
	AuthActionSessionEnd       = "session_end"
	AuthActionSessionForceKick = "session_force_kick"

	// 系统操作
	AuthActionSystemStart = "system_start"
	AuthActionSystemStop  = "system_stop"
)

// 审计目标类型常量
const (
	TargetTypeUser    = "user"
	TargetTypeSession = "session"
	TargetTypeSystem  = "system"
)
