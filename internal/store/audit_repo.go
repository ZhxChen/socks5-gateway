package store

import (
	"context"
	"database/sql"
	"fmt"
	"time"
)

// AuditRepository 审计日志仓储接口
type AuditRepository interface {
	// Create 创建审计日志
	Create(ctx context.Context, log *AuditLog) error
	// List 列出审计日志（支持过滤和分页）
	List(ctx context.Context, filter *AuditFilter) ([]*AuditLog, int64, error)
}

// AuditRepo 审计日志仓储实现
type AuditRepo struct {
	db *DB
}

// NewAuditRepo 创建审计日志仓储
func NewAuditRepo(db *DB) *AuditRepo {
	return &AuditRepo{db: db}
}

// Create 创建审计日志
func (r *AuditRepo) Create(ctx context.Context, log *AuditLog) error {
	log.CreatedAt = time.Now()

	result, err := r.db.ExecContext(ctx, `
		INSERT INTO audit_logs (actor, action, target_type, target_id, detail, created_at)
		VALUES (?, ?, ?, ?, ?, ?)
	`, log.Actor, log.Action, log.TargetType, log.TargetID, log.Detail, log.CreatedAt)

	if err != nil {
		return fmt.Errorf("create audit log: %w", err)
	}

	id, err := result.LastInsertId()
	if err != nil {
		return fmt.Errorf("get last insert id: %w", err)
	}

	log.ID = id
	return nil
}

// List 列出审计日志（支持过滤和分页）
func (r *AuditRepo) List(ctx context.Context, filter *AuditFilter) ([]*AuditLog, int64, error) {
	if filter == nil {
		filter = &AuditFilter{}
	}

	// 设置默认值
	if filter.Page <= 0 {
		filter.Page = 1
	}
	if filter.Limit <= 0 {
		filter.Limit = 50
	}
	if filter.Limit > 1000 {
		filter.Limit = 1000 // 限制最大值
	}

	offset := (filter.Page - 1) * filter.Limit

	// 构建 WHERE 子句
	var whereClauses []string
	var args []interface{}

	if filter.Actor != "" {
		whereClauses = append(whereClauses, "actor = ?")
		args = append(args, filter.Actor)
	}

	if filter.Action != "" {
		whereClauses = append(whereClauses, "action = ?")
		args = append(args, filter.Action)
	}

	if filter.TargetType != "" {
		whereClauses = append(whereClauses, "target_type = ?")
		args = append(args, filter.TargetType)
	}

	if filter.StartDate != "" {
		whereClauses = append(whereClauses, "date(created_at) >= ?")
		args = append(args, filter.StartDate)
	}

	if filter.EndDate != "" {
		whereClauses = append(whereClauses, "date(created_at) <= ?")
		args = append(args, filter.EndDate)
	}

	whereSQL := ""
	if len(whereClauses) > 0 {
		whereSQL = "WHERE " + fmt.Sprintf("%s", whereClauses[0])
		for i := 1; i < len(whereClauses); i++ {
			whereSQL += " AND " + whereClauses[i]
		}
	}

	// 查询总数
	var total int64
	countQuery := "SELECT COUNT(*) FROM audit_logs " + whereSQL
	countErr := r.db.QueryRowContext(ctx, countQuery, args...).Scan(&total)
	if countErr != nil && countErr != sql.ErrNoRows {
		return nil, 0, fmt.Errorf("count audit logs: %w", countErr)
	}

	// 查询数据
	query := `
		SELECT id, actor, action, target_type, target_id, detail, created_at
		FROM audit_logs
		` + whereSQL + `
		ORDER BY created_at DESC
		LIMIT ? OFFSET ?
	`

	queryArgs := append(args, filter.Limit, offset)

	rows, err := r.db.QueryContext(ctx, query, queryArgs...)
	if err != nil {
		return nil, 0, fmt.Errorf("list audit logs: %w", err)
	}
	defer rows.Close()

	var logs []*AuditLog
	for rows.Next() {
		var log AuditLog
		if err := rows.Scan(&log.ID, &log.Actor, &log.Action,
			&log.TargetType, &log.TargetID, &log.Detail, &log.CreatedAt); err != nil {
			return nil, 0, fmt.Errorf("scan audit log: %w", err)
		}
		logs = append(logs, &log)
	}

	if err := rows.Err(); err != nil {
		return nil, 0, fmt.Errorf("iterate audit logs: %w", err)
	}

	return logs, total, nil
}
