package store

import (
	"context"
	"database/sql"
	"fmt"
)

// SessionRepository 会话仓储接口
type SessionRepository interface {
	// Create 创建会话记录（会话结束时调用）
	Create(ctx context.Context, session *Session) error
	// Update 更新会话记录
	Update(ctx context.Context, session *Session) error
	// Get 获取单个会话
	Get(ctx context.Context, sessionID string) (*Session, error)
	// GetByUser 获取用户的所有会话
	GetByUser(ctx context.Context, userID int64) ([]*Session, error)
	// GetByUserWithPagination 获取用户的会话（分页）
	GetByUserWithPagination(ctx context.Context, userID int64, offset, limit int) ([]*Session, error)
	// GetByDateRange 获取指定日期范围的会话
	GetByDateRange(ctx context.Context, startDate, endDate string) ([]*Session, error)
	// GetActive 获取所有活跃会话
	GetActive(ctx context.Context) ([]*Session, error)
	// GetByDateRangeWithPagination 获取指定日期范围的会话（分页）
	GetByDateRangeWithPagination(ctx context.Context, startDate, endDate string, offset, limit int) ([]*Session, error)
}

// SessionRepo 会话仓储实现
type SessionRepo struct {
	db *DB
}

// NewSessionRepo 创建会话仓储
func NewSessionRepo(db *DB) *SessionRepo {
	return &SessionRepo{db: db}
}

// Create 创建会话记录
func (r *SessionRepo) Create(ctx context.Context, session *Session) error {
	var endedAt sql.NullTime
	if session.EndedAt != nil {
		endedAt = sql.NullTime{Time: *session.EndedAt, Valid: true}
	}

	_, err := r.db.ExecContext(ctx, `
		INSERT INTO sessions (id, user_id, username_snapshot, client_ip, target_addr,
		                    started_at, ended_at, upload_bytes, download_bytes, connection_count, status)
		VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
	`, session.ID, session.UserID, session.Username, session.ClientIP,
		"", // target_addr 聚合模式下为空
		session.StartedAt, endedAt,
		session.UploadBytes, session.DownloadBytes, session.ConnectionCount, session.Status)

	if err != nil {
		return fmt.Errorf("create session: %w", err)
	}

	return nil
}

// Update 更新会话记录
func (r *SessionRepo) Update(ctx context.Context, session *Session) error {
	var endedAt sql.NullTime
	if session.EndedAt != nil {
		endedAt = sql.NullTime{Time: *session.EndedAt, Valid: true}
	}

	_, err := r.db.ExecContext(ctx, `
		UPDATE sessions
		SET ended_at = ?, upload_bytes = ?, download_bytes = ?, connection_count = ?, status = ?
		WHERE id = ?
	`, endedAt, session.UploadBytes, session.DownloadBytes, session.ConnectionCount, session.Status, session.ID)

	if err != nil {
		return fmt.Errorf("update session: %w", err)
	}

	return nil
}

// Get 获取单个会话
func (r *SessionRepo) Get(ctx context.Context, sessionID string) (*Session, error) {
	var session Session
	var endedAt sql.NullTime
	var connCount sql.NullInt64

	err := r.db.QueryRowContext(ctx, `
		SELECT id, user_id, username_snapshot, client_ip,
		       started_at, ended_at, upload_bytes, download_bytes, connection_count, status
		FROM sessions
		WHERE id = ?
	`, sessionID).Scan(
		&session.ID, &session.UserID, &session.Username, &session.ClientIP,
		&session.StartedAt, &endedAt,
		&session.UploadBytes, &session.DownloadBytes, &connCount, &session.Status,
	)

	if err == sql.ErrNoRows {
		return nil, nil
	}
	if err != nil {
		return nil, fmt.Errorf("get session: %w", err)
	}

	if endedAt.Valid {
		session.EndedAt = &endedAt.Time
	}
	if connCount.Valid {
		session.ConnectionCount = connCount.Int64
	}

	return &session, nil
}

// GetByUser 获取用户的所有会话
func (r *SessionRepo) GetByUser(ctx context.Context, userID int64) ([]*Session, error) {
	return r.GetByUserWithPagination(ctx, userID, 0, 0)
}

// GetByUserWithPagination 获取用户的会话（分页）
func (r *SessionRepo) GetByUserWithPagination(ctx context.Context, userID int64, offset, limit int) ([]*Session, error) {
	query := `
		SELECT id, user_id, username_snapshot, client_ip,
		       started_at, ended_at, upload_bytes, download_bytes, connection_count, status
		FROM sessions
		WHERE user_id = ?
		ORDER BY started_at DESC
	`

	if limit > 0 {
		query += fmt.Sprintf(" LIMIT %d", limit)
	}
	if offset > 0 {
		query += fmt.Sprintf(" OFFSET %d", offset)
	}

	rows, err := r.db.QueryContext(ctx, query, userID)
	if err != nil {
		return nil, fmt.Errorf("get sessions by user: %w", err)
	}
	defer rows.Close()

	return r.scanSessions(rows)
}

// GetByDateRange 获取指定日期范围的会话
func (r *SessionRepo) GetByDateRange(ctx context.Context, startDate, endDate string) ([]*Session, error) {
	return r.GetByDateRangeWithPagination(ctx, startDate, endDate, 0, 0)
}

// GetByDateRangeWithPagination 获取指定日期范围的会话（分页）
func (r *SessionRepo) GetByDateRangeWithPagination(ctx context.Context, startDate, endDate string, offset, limit int) ([]*Session, error) {
	query := `
		SELECT id, user_id, username_snapshot, client_ip,
		       started_at, ended_at, upload_bytes, download_bytes, connection_count, status
		FROM sessions
		WHERE date(started_at) >= ? AND date(started_at) <= ?
		ORDER BY started_at DESC
	`

	if limit > 0 {
		query += fmt.Sprintf(" LIMIT %d", limit)
	}
	if offset > 0 {
		query += fmt.Sprintf(" OFFSET %d", offset)
	}

	rows, err := r.db.QueryContext(ctx, query, startDate, endDate)
	if err != nil {
		return nil, fmt.Errorf("get sessions by date range: %w", err)
	}
	defer rows.Close()

	return r.scanSessions(rows)
}

// GetActive 获取所有活跃会话
func (r *SessionRepo) GetActive(ctx context.Context) ([]*Session, error) {
	rows, err := r.db.QueryContext(ctx, `
		SELECT id, user_id, username_snapshot, client_ip,
		       started_at, ended_at, upload_bytes, download_bytes, connection_count, status
		FROM sessions
		WHERE status = ?
		ORDER BY started_at DESC
	`, SessionStatusActive)

	if err != nil {
		return nil, fmt.Errorf("get active sessions: %w", err)
	}
	defer rows.Close()

	return r.scanSessions(rows)
}

// scanSessions 扫描会话行
func (r *SessionRepo) scanSessions(rows *sql.Rows) ([]*Session, error) {
	var sessions []*Session

	for rows.Next() {
		var session Session
		var endedAt sql.NullTime
		var connCount sql.NullInt64

		if err := rows.Scan(&session.ID, &session.UserID, &session.Username,
			&session.ClientIP, &session.StartedAt,
			&endedAt, &session.UploadBytes, &session.DownloadBytes, &connCount, &session.Status); err != nil {
			return nil, fmt.Errorf("scan session: %w", err)
		}

		if endedAt.Valid {
			session.EndedAt = &endedAt.Time
		}
		if connCount.Valid {
			session.ConnectionCount = connCount.Int64
		}

		sessions = append(sessions, &session)
	}

	if err := rows.Err(); err != nil {
		return nil, fmt.Errorf("iterate sessions: %w", err)
	}

	return sessions, nil
}
