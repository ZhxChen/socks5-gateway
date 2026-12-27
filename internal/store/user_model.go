package store

import "time"

// User 用户实体
type User struct {
	Controls
	ID           int64
	Username     string
	PasswordHash string
	Status       string
	Note         string
	CreatedAt    time.Time
	UpdatedAt    time.Time
}

// 用户状态常量
const (
	UserStatusActive   = "active"
	UserStatusDisabled = "disabled"
)

// IsActive 检查用户是否处于活跃状态
func (u *User) IsActive() bool {
	return u.Status == UserStatusActive
}
