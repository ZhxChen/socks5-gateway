package user

import "time"

// User 用户实体
type User struct {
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
	StatusActive   = "active"
	StatusDisabled = "disabled"
)

// IsValidStatus 检查状态是否有效
func IsValidStatus(status string) bool {
	return status == StatusActive || status == StatusDisabled
}

// IsActive 检查用户是否处于活跃状态
func (u *User) IsActive() bool {
	return u.Status == StatusActive
}
