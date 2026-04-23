package store

import "time"

// Session 会话模型（聚合模型：一个用户+源IP = 一条会话）
type Session struct {
	ID              string
	UserID          int64
	Username        string
	Note            string
	ClientIP        string // 源 IP（不含端口）
	StartedAt       time.Time
	EndedAt         *time.Time
	UploadBytes     int64
	DownloadBytes   int64
	ConnectionCount int64 // 该会话期间累计的 TCP 连接数
	Status          SessionStatus
}

// SessionStatus 会话状态
type SessionStatus string

const (
	SessionStatusActive SessionStatus = "active"
	SessionStatusEnded  SessionStatus = "ended"
)
