package store

import (
	"context"
	"database/sql"
	"fmt"
	"time"
)

// UserRepository 用户仓储接口
type UserRepository interface {
	// Create 创建用户
	Create(ctx context.Context, u *User) error
	// GetByID 根据ID获取用户
	GetByID(ctx context.Context, id int64) (*User, error)
	// GetByUsername 根据用户名获取用户
	GetByUsername(ctx context.Context, username string) (*User, error)
	// Update 更新用户
	Update(ctx context.Context, u *User) error
	// Delete 删除用户
	Delete(ctx context.Context, id int64) error
	// List 列出用户（支持分页）
	List(ctx context.Context, offset, limit int) ([]*User, error)
	// ListByStatus 按状态列出用户
	ListByStatus(ctx context.Context, status string, offset, limit int) ([]*User, error)
	// Count 统计用户数
	Count(ctx context.Context) (int64, error)
	// CountByStatus 按状态统计用户数
	CountByStatus(ctx context.Context, status string) (int64, error)
	// UpdateStatus 更新用户状态
	UpdateStatus(ctx context.Context, id int64, status string) error
	// UpdatePassword 更新用户密码
	UpdatePassword(ctx context.Context, id int64, passwordHash string) error
	// UpdateNote 更新用户备注
	UpdateNote(ctx context.Context, id int64, note string) error
	// ExistsByUsername 检查用户名是否存在
	ExistsByUsername(ctx context.Context, username string) (bool, error)
}

// UserRepo 用户仓储实现
type UserRepo struct {
	db *DB
}

// NewUserRepo 创建用户仓储
func NewUserRepo(db *DB) *UserRepo {
	return &UserRepo{db: db}
}

// Create 创建用户
func (r *UserRepo) Create(ctx context.Context, u *User) error {
	now := time.Now()
	u.CreatedAt = now
	u.UpdatedAt = now

	result, err := r.db.ExecContext(ctx, `
		INSERT INTO users (username, password_hash, status, note, created_at, updated_at)
		VALUES (?, ?, ?, ?, ?, ?)
	`, u.Username, u.PasswordHash, u.Status, u.Note, u.CreatedAt, u.UpdatedAt)
	if err != nil {
		return fmt.Errorf("create user: %w", err)
	}

	id, err := result.LastInsertId()
	if err != nil {
		return fmt.Errorf("get last insert id: %w", err)
	}

	u.ID = id
	return nil
}

// GetByID 根据ID获取用户
func (r *UserRepo) GetByID(ctx context.Context, id int64) (*User, error) {
	return r.getByQuery(ctx, "SELECT id, username, password_hash, status, note, created_at, updated_at FROM users WHERE id = ?", id)
}

// GetByUsername 根据用户名获取用户
func (r *UserRepo) GetByUsername(ctx context.Context, username string) (*User, error) {
	return r.getByQuery(ctx, "SELECT id, username, password_hash, status, note, created_at, updated_at FROM users WHERE username = ?", username)
}

// getByQuery 通过查询获取单个用户
func (r *UserRepo) getByQuery(ctx context.Context, query string, args ...interface{}) (*User, error) {
	var u User
	err := r.db.QueryRowContext(ctx, query, args...).Scan(
		&u.ID, &u.Username, &u.PasswordHash, &u.Status,
		&u.Note, &u.CreatedAt, &u.UpdatedAt,
	)
	if err == sql.ErrNoRows {
		return nil, nil
	}
	if err != nil {
		return nil, fmt.Errorf("query user: %w", err)
	}
	return &u, nil
}

// Update 更新用户
func (r *UserRepo) Update(ctx context.Context, u *User) error {
	u.UpdatedAt = time.Now()

	result, err := r.db.ExecContext(ctx, `
		UPDATE users SET username = ?, password_hash = ?, status = ?, note = ?, updated_at = ?
		WHERE id = ?
	`, u.Username, u.PasswordHash, u.Status, u.Note, u.UpdatedAt, u.ID)
	if err != nil {
		return fmt.Errorf("update user: %w", err)
	}

	rows, err := result.RowsAffected()
	if err != nil {
		return fmt.Errorf("get rows affected: %w", err)
	}

	if rows == 0 {
		return fmt.Errorf("user not found")
	}

	return nil
}

// Delete 删除用户
func (r *UserRepo) Delete(ctx context.Context, id int64) error {
	result, err := r.db.ExecContext(ctx, "DELETE FROM users WHERE id = ?", id)
	if err != nil {
		return fmt.Errorf("delete user: %w", err)
	}

	rows, err := result.RowsAffected()
	if err != nil {
		return fmt.Errorf("get rows affected: %w", err)
	}

	if rows == 0 {
		return fmt.Errorf("user not found")
	}

	return nil
}

// List 列出用户
func (r *UserRepo) List(ctx context.Context, offset, limit int) ([]*User, error) {
	return r.listByQuery(ctx, `
		SELECT id, username, password_hash, status, note, created_at, updated_at
		FROM users ORDER BY id LIMIT ? OFFSET ?
	`, limit, offset)
}

// ListByStatus 按状态列出用户
func (r *UserRepo) ListByStatus(ctx context.Context, status string, offset, limit int) ([]*User, error) {
	return r.listByQuery(ctx, `
		SELECT id, username, password_hash, status, note, created_at, updated_at
		FROM users WHERE status = ? ORDER BY id LIMIT ? OFFSET ?
	`, status, limit, offset)
}

// listByQuery 通过查询列出用户
func (r *UserRepo) listByQuery(ctx context.Context, query string, args ...interface{}) ([]*User, error) {
	rows, err := r.db.QueryContext(ctx, query, args...)
	if err != nil {
		return nil, fmt.Errorf("query users: %w", err)
	}
	defer rows.Close()

	var users []*User
	for rows.Next() {
		var u User
		if err := rows.Scan(&u.ID, &u.Username, &u.PasswordHash, &u.Status,
			&u.Note, &u.CreatedAt, &u.UpdatedAt); err != nil {
			return nil, fmt.Errorf("scan user: %w", err)
		}
		users = append(users, &u)
	}

	if err := rows.Err(); err != nil {
		return nil, fmt.Errorf("iterate users: %w", err)
	}

	return users, nil
}

// Count 统计用户数
func (r *UserRepo) Count(ctx context.Context) (int64, error) {
	var count int64
	err := r.db.QueryRowContext(ctx, "SELECT COUNT(*) FROM users").Scan(&count)
	if err != nil {
		return 0, fmt.Errorf("count users: %w", err)
	}
	return count, nil
}

// CountByStatus 按状态统计用户数
func (r *UserRepo) CountByStatus(ctx context.Context, status string) (int64, error) {
	var count int64
	err := r.db.QueryRowContext(ctx, "SELECT COUNT(*) FROM users WHERE status = ?", status).Scan(&count)
	if err != nil {
		return 0, fmt.Errorf("count users by status: %w", err)
	}
	return count, nil
}

// UpdateStatus 更新用户状态
func (r *UserRepo) UpdateStatus(ctx context.Context, id int64, status string) error {
	result, err := r.db.ExecContext(ctx, `
		UPDATE users SET status = ?, updated_at = ? WHERE id = ?
	`, status, time.Now(), id)
	if err != nil {
		return fmt.Errorf("update user status: %w", err)
	}

	rows, err := result.RowsAffected()
	if err != nil {
		return fmt.Errorf("get rows affected: %w", err)
	}

	if rows == 0 {
		return fmt.Errorf("user not found")
	}

	return nil
}

// UpdatePassword 更新用户密码
func (r *UserRepo) UpdatePassword(ctx context.Context, id int64, passwordHash string) error {
	result, err := r.db.ExecContext(ctx, `
		UPDATE users SET password_hash = ?, updated_at = ? WHERE id = ?
	`, passwordHash, time.Now(), id)
	if err != nil {
		return fmt.Errorf("update user password: %w", err)
	}

	rows, err := result.RowsAffected()
	if err != nil {
		return fmt.Errorf("get rows affected: %w", err)
	}

	if rows == 0 {
		return fmt.Errorf("user not found")
	}

	return nil
}

// UpdateNote 更新用户备注
func (r *UserRepo) UpdateNote(ctx context.Context, id int64, note string) error {
	result, err := r.db.ExecContext(ctx, `
		UPDATE users SET note = ?, updated_at = ? WHERE id = ?
	`, note, time.Now(), id)
	if err != nil {
		return fmt.Errorf("update user note: %w", err)
	}

	rows, err := result.RowsAffected()
	if err != nil {
		return fmt.Errorf("get rows affected: %w", err)
	}

	if rows == 0 {
		return fmt.Errorf("user not found")
	}

	return nil
}

// ExistsByUsername 检查用户名是否存在
func (r *UserRepo) ExistsByUsername(ctx context.Context, username string) (bool, error) {
	var exists bool
	err := r.db.QueryRowContext(ctx, "SELECT EXISTS(SELECT 1 FROM users WHERE username = ?)", username).Scan(&exists)
	if err != nil {
		return false, fmt.Errorf("check username exists: %w", err)
	}
	return exists, nil
}

// BatchUpdateStatus 批量更新用户状态
func (r *UserRepo) BatchUpdateStatus(ctx context.Context, ids []int64, status string) error {
	if len(ids) == 0 {
		return nil
	}

	tx, err := r.db.Begin()
	if err != nil {
		return fmt.Errorf("begin transaction: %w", err)
	}
	defer tx.Rollback()

	now := time.Now()
	for _, id := range ids {
		if _, err := tx.Exec(`
			UPDATE users SET status = ?, updated_at = ? WHERE id = ?
		`, status, now, id); err != nil {
			return fmt.Errorf("update user %d status: %w", id, err)
		}
	}

	if err := tx.Commit(); err != nil {
		return fmt.Errorf("commit transaction: %w", err)
	}

	return nil
}

// BatchDelete 批量删除用户
func (r *UserRepo) BatchDelete(ctx context.Context, ids []int64) error {
	if len(ids) == 0 {
		return nil
	}

	tx, err := r.db.Begin()
	if err != nil {
		return fmt.Errorf("begin transaction: %w", err)
	}
	defer tx.Rollback()

	for _, id := range ids {
		if _, err := tx.Exec("DELETE FROM users WHERE id = ?", id); err != nil {
			return fmt.Errorf("delete user %d: %w", id, err)
		}
	}

	if err := tx.Commit(); err != nil {
		return fmt.Errorf("commit transaction: %w", err)
	}

	return nil
}
