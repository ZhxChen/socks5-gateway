package store

import (
	"context"
	"database/sql"
	"encoding/json"
	"errors"
	"fmt"
	"strings"
	"time"
	_ "time/tzdata"
)

type Controls struct {
	Remaining  *int64     `json:"remaining_duration_seconds"`
	Online     int64      `json:"total_online_seconds"`
	Expires    *time.Time `json:"expires_at"`
	Quota      *int64     `json:"traffic_quota_bytes"`
	Used       int64      `json:"traffic_quota_used_bytes"`
	Download   *int64     `json:"rate_limit_download_bps"`
	Upload     *int64     `json:"rate_limit_upload_bps"`
	TemplateID *int64     `json:"time_window_template_id"`
}

type Window struct {
	ID          int64    `json:"id"`
	Name        string   `json:"name"`
	Description string   `json:"description"`
	Timezone    string   `json:"timezone"`
	Rules       []string `json:"rules"` // 周一至周日，每日从零点开始的 24 个小时。
	Bound       int      `json:"bound_users"`
	location    *time.Location
}

func (w *Window) Validate() error {
	w.Name = strings.TrimSpace(w.Name)
	if w.Name == "" || len(w.Name) > 200 {
		return errors.New("模板名不能为空或过长")
	}
	if w.Timezone == "" {
		w.Timezone = "Asia/Shanghai"
	}
	loc, err := time.LoadLocation(w.Timezone)
	if err != nil || w.Timezone == "Local" {
		return errors.New("无效时区")
	}
	w.location = loc
	if len(w.Rules) != 7 {
		return errors.New("需要七天的时段")
	}
	for _, day := range w.Rules {
		if len(day) != 24 || strings.Trim(day, "01") != "" {
			return errors.New("每天需要 24 个 0 或 1")
		}
	}
	return nil
}

func (w *Window) Allows(now time.Time) bool {
	if w == nil {
		return true
	}
	if w.location == nil {
		return false
	}
	t := now.In(w.location)
	return w.Rules[(int(t.Weekday())+6)%7][t.Hour()] == '1'
}

const windowSQL = `SELECT t.id,t.name,t.description,t.timezone,t.rules_json,
 (SELECT COUNT(*) FROM users WHERE time_window_template_id=t.id) FROM time_window_templates t`

type scanner interface{ Scan(...any) error }

func scanWindow(row scanner) (*Window, error) {
	var w Window
	var raw string
	if err := row.Scan(&w.ID, &w.Name, &w.Description, &w.Timezone, &raw, &w.Bound); err != nil {
		return nil, err
	}
	if err := json.Unmarshal([]byte(raw), &w.Rules); err != nil {
		return nil, err
	}
	return &w, w.Validate()
}

func (r *UserRepo) Windows(ctx context.Context) ([]*Window, error) {
	rows, err := r.db.QueryContext(ctx, windowSQL+" ORDER BY t.id")
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	list := []*Window{}
	for rows.Next() {
		w, err := scanWindow(rows)
		if err != nil {
			return nil, err
		}
		list = append(list, w)
	}
	return list, rows.Err()
}

func (r *UserRepo) Window(ctx context.Context, id int64) (*Window, error) {
	return scanWindow(r.db.QueryRowContext(ctx, windowSQL+" WHERE t.id=?", id))
}

func (r *UserRepo) SaveWindow(ctx context.Context, w *Window, remove bool) error {
	now := time.Now().UTC()
	var res sql.Result
	var err error
	if remove {
		res, err = r.db.ExecContext(ctx, "DELETE FROM time_window_templates WHERE id=?", w.ID)
	} else {
		if err = w.Validate(); err != nil {
			return err
		}
		rules, _ := json.Marshal(w.Rules)
		if w.ID == 0 {
			res, err = r.db.ExecContext(ctx, `INSERT INTO time_window_templates(name,description,timezone,rules_json,created_at,updated_at) VALUES(?,?,?,?,?,?)`, w.Name, w.Description, w.Timezone, string(rules), now, now)
			if err == nil {
				w.ID, err = res.LastInsertId()
			}
		} else {
			res, err = r.db.ExecContext(ctx, `UPDATE time_window_templates SET name=?,description=?,timezone=?,rules_json=?,updated_at=? WHERE id=?`, w.Name, w.Description, w.Timezone, string(rules), now, w.ID)
		}
	}
	if err != nil {
		return err
	}
	if n, err := res.RowsAffected(); err != nil || n != 1 {
		return errors.New("模板不存在")
	}
	return nil
}

const userFields = `id,username,password_hash,status,note,created_at,updated_at,
 remaining_duration_seconds,total_online_seconds,expires_at,traffic_quota_bytes,traffic_quota_used_bytes,
 rate_limit_download_bps,rate_limit_upload_bps,time_window_template_id`

func scanUser(row scanner, u *User) error {
	return row.Scan(&u.ID, &u.Username, &u.PasswordHash, &u.Status, &u.Note, &u.CreatedAt, &u.UpdatedAt,
		&u.Remaining, &u.Online, &u.Expires, &u.Quota, &u.Used, &u.Download, &u.Upload, &u.TemplateID)
}

// 每次更新都从同一事务内读取最新值。校验、外键或任一用户失败均整体回滚。
func (r *UserRepo) ChangeControls(ctx context.Context, ids []int64, apply func(*User) error) ([]*User, error) {
	if len(ids) == 0 {
		return nil, errors.New("未选择用户")
	}
	tx, err := r.db.BeginTx(ctx, nil)
	if err != nil {
		return nil, err
	}
	defer tx.Rollback()
	seen := map[int64]bool{}
	var changed []*User
	for _, id := range ids {
		if id <= 0 || seen[id] {
			return nil, errors.New("无效或重复的用户")
		}
		seen[id] = true
		u := new(User)
		if err := scanUser(tx.QueryRowContext(ctx, "SELECT "+userFields+" FROM users WHERE id=?", id), u); err != nil {
			return nil, fmt.Errorf("用户 %d 不存在或不可读: %w", id, err)
		}
		if err := apply(u); err != nil {
			return nil, err
		}
		u.UpdatedAt = time.Now().UTC()
		_, err = tx.ExecContext(ctx, `UPDATE users SET username=?,password_hash=?,note=?,updated_at=?,
   remaining_duration_seconds=?,total_online_seconds=?,expires_at=?,traffic_quota_bytes=?,traffic_quota_used_bytes=?,
   rate_limit_download_bps=?,rate_limit_upload_bps=?,time_window_template_id=? WHERE id=?`,
			u.Username, u.PasswordHash, u.Note, u.UpdatedAt, u.Remaining, u.Online, u.Expires, u.Quota, u.Used, u.Download, u.Upload, u.TemplateID, id)
		if err != nil {
			return nil, err
		}
		changed = append(changed, u)
	}
	return changed, tx.Commit()
}

func (r *UserRepo) SaveUsage(ctx context.Context, id int64, c Controls) error {
	_, err := r.db.ExecContext(ctx, `UPDATE users SET remaining_duration_seconds=?,total_online_seconds=?,traffic_quota_used_bytes=? WHERE id=?`, c.Remaining, c.Online, c.Used, id)
	return err
}
