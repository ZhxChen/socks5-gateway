package store

import (
	"context"
	"database/sql"
	"fmt"
	"time"
)

// TrafficRepository 流量仓储接口
type TrafficRepository interface {
	UserTotals(ctx context.Context, userID int64, date string) (today, history int64, err error)
	// UpsertDaily 插入或更新日流量统计
	UpsertDaily(ctx context.Context, stat *TrafficDaily) error
	// GetDaily 获取指定用户的日流量
	GetDaily(ctx context.Context, userID int64, date string) (*TrafficDaily, error)
	// GetAllDaily 获取所有用户某日的流量
	GetAllDaily(ctx context.Context, date string) ([]*TrafficDaily, error)
	// GetTrafficByPeriod 按周期获取流量统计
	GetTrafficByPeriod(ctx context.Context, userID int64, period string, limit int) ([]*TrafficDaily, error)
}

// TrafficRepo 流量仓储实现
type TrafficRepo struct {
	db *DB
}

// NewTrafficRepo 创建流量仓储
func NewTrafficRepo(db *DB) *TrafficRepo {
	return &TrafficRepo{db: db}
}

// UpsertDaily 插入或更新日流量统计
func (r *TrafficRepo) UpsertDaily(ctx context.Context, stat *TrafficDaily) error {
	stat.UpdatedAt = time.Now()

	_, err := r.db.ExecContext(ctx, `
		INSERT INTO traffic_daily (user_id, date, upload_bytes, download_bytes, total_bytes, connection_count, updated_at)
		VALUES (?, ?, ?, ?, ?, ?, ?)
		ON CONFLICT(user_id, date) DO UPDATE SET
			upload_bytes = upload_bytes + excluded.upload_bytes,
			download_bytes = download_bytes + excluded.download_bytes,
			total_bytes = total_bytes + excluded.total_bytes,
			connection_count = connection_count + excluded.connection_count,
			updated_at = excluded.updated_at
	`, stat.UserID, statDate(stat.Date), stat.UploadBytes, stat.DownloadBytes,
		stat.TotalBytes, stat.ConnectionCount, stat.UpdatedAt)

	if err != nil {
		return fmt.Errorf("upsert traffic daily: %w", err)
	}

	return nil
}

// GetDaily 获取指定用户的日流量
func (r *TrafficRepo) GetDaily(ctx context.Context, userID int64, date string) (*TrafficDaily, error) {
	var stat TrafficDaily
	err := r.db.QueryRowContext(ctx, `
		SELECT user_id, date, upload_bytes, download_bytes, total_bytes,
		       connection_count, updated_at
		FROM traffic_daily
		WHERE user_id = ? AND date = ?
	`, userID, statDate(date)).Scan(
		&stat.UserID, &stat.Date, &stat.UploadBytes, &stat.DownloadBytes,
		&stat.TotalBytes, &stat.ConnectionCount, &stat.UpdatedAt,
	)

	if err == sql.ErrNoRows {
		return nil, nil
	}
	if err != nil {
		return nil, fmt.Errorf("get traffic daily: %w", err)
	}

	return &stat, nil
}

// GetAllDaily 获取所有用户某日的流量
func (r *TrafficRepo) GetAllDaily(ctx context.Context, date string) ([]*TrafficDaily, error) {
	rows, err := r.db.QueryContext(ctx, `
		SELECT user_id, date, upload_bytes, download_bytes, total_bytes,
		       connection_count, updated_at
		FROM traffic_daily
		WHERE date = ?
		ORDER BY user_id ASC
	`, statDate(date))

	if err != nil {
		return nil, fmt.Errorf("get all daily: %w", err)
	}
	defer rows.Close()

	var stats []*TrafficDaily
	for rows.Next() {
		var stat TrafficDaily
		if err := rows.Scan(&stat.UserID, &stat.Date, &stat.UploadBytes,
			&stat.DownloadBytes, &stat.TotalBytes, &stat.ConnectionCount,
			&stat.UpdatedAt); err != nil {
			return nil, fmt.Errorf("scan traffic daily: %w", err)
		}
		stats = append(stats, &stat)
	}

	if err := rows.Err(); err != nil {
		return nil, fmt.Errorf("iterate traffic daily: %w", err)
	}

	return stats, nil
}

// statDate 确保日期格式正确（YYYY-MM-DD）
func statDate(date string) string {
	// 简单验证，实际应该使用 time.Parse
	if len(date) == 10 {
		return date
	}
	// 如果格式不对，使用今天
	return time.Now().Format("2006-01-02")
}

// GetTrafficByPeriod 按周期获取流量统计
func (r *TrafficRepo) GetTrafficByPeriod(ctx context.Context, userID int64, period string, limit int) ([]*TrafficDaily, error) {
	var dateCondition string
	var limitSQL string

	switch period {
	case "hour":
		// 最近 24 小时（使用同一天的记录）
		dateCondition = "AND date = DATE('now', 'localtime')"
	case "day":
		// 最近 7 天
		dateCondition = "AND date >= DATE('now', '-7 days', 'localtime')"
	case "week":
		// 最近 4 周
		dateCondition = "AND date >= DATE('now', '-28 days', 'localtime')"
	case "month":
		// 最近 12 个月（简化为最近 360 天）
		dateCondition = "AND date >= DATE('now', '-360 days', 'localtime')"
	default:
		dateCondition = ""
	}

	if limit > 0 {
		limitSQL = fmt.Sprintf("LIMIT %d", limit)
	} else {
		limitSQL = ""
	}

	query := fmt.Sprintf(`
		SELECT user_id, date, upload_bytes, download_bytes, total_bytes,
		       connection_count, updated_at
		FROM traffic_daily
		WHERE user_id = ? %s
		ORDER BY date DESC
		%s
	`, dateCondition, limitSQL)

	rows, err := r.db.QueryContext(ctx, query, userID)
	if err != nil {
		return nil, fmt.Errorf("get traffic by period: %w", err)
	}
	defer rows.Close()

	var stats []*TrafficDaily
	for rows.Next() {
		var stat TrafficDaily
		if err := rows.Scan(&stat.UserID, &stat.Date, &stat.UploadBytes,
			&stat.DownloadBytes, &stat.TotalBytes, &stat.ConnectionCount,
			&stat.UpdatedAt); err != nil {
			return nil, fmt.Errorf("scan traffic daily: %w", err)
		}
		stats = append(stats, &stat)
	}

	if err := rows.Err(); err != nil {
		return nil, fmt.Errorf("iterate traffic daily: %w", err)
	}

	return stats, nil
}

// UserTotals 在同一条查询中读取当日与全部历史，避免两次读取之间发生变化。
func (r *TrafficRepo) UserTotals(ctx context.Context, userID int64, date string) (today, history int64, err error) {
	err = r.db.QueryRowContext(ctx, `SELECT
        COALESCE(SUM(CASE WHEN date = ? THEN total_bytes ELSE 0 END),0),
        COALESCE(SUM(total_bytes),0) FROM traffic_daily WHERE user_id = ?`,
		statDate(date), userID).Scan(&today, &history)
	return
}
