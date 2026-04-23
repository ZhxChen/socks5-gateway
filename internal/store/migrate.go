package store

import (
	"fmt"
	"os"
	"path/filepath"
	"sort"
	"strconv"
	"strings"
)

// Migrator 处理数据库迁移
type Migrator struct {
	db            *DB
	migrationsDir string
}

// NewMigrator 创建迁移器
func NewMigrator(db *DB) *Migrator {
	// 使用相对于项目根目录的 migrations 文件夹
	// 从当前工作目录查找 migrations 文件夹
	migrationsDir := "migrations"
	return &Migrator{
		db:            db,
		migrationsDir: migrationsDir,
	}
}

// migrationRecord 记录已执行的迁移
type migrationRecord struct {
	Version int
	Applied bool
}

// ensureMigrationsTable 确保迁移表存在
func (m *Migrator) ensureMigrationsTable() error {
	_, err := m.db.Exec(`
		CREATE TABLE IF NOT EXISTS schema_migrations (
			version INTEGER PRIMARY KEY,
			applied_at DATETIME DEFAULT CURRENT_TIMESTAMP
		)
	`)
	return err
}

// getAppliedMigrations 获取已应用的迁移版本
func (m *Migrator) getAppliedMigrations() (map[int]bool, error) {
	rows, err := m.db.Query("SELECT version FROM schema_migrations")
	if err != nil {
		return nil, err
	}
	defer rows.Close()

	applied := make(map[int]bool)
	for rows.Next() {
		var version int
		if err := rows.Scan(&version); err != nil {
			return nil, err
		}
		applied[version] = true
	}
	return applied, rows.Err()
}

// parseMigrationVersion 从文件名解析版本号
func parseMigrationVersion(filename string) (int, error) {
	// 格式: XXX_description.sql
	base := filepath.Base(filename)
	parts := strings.Split(base, "_")
	if len(parts) < 2 {
		return 0, fmt.Errorf("invalid migration filename: %s", filename)
	}
	return strconv.Atoi(parts[0])
}

// Migrate 执行所有待应用的迁移
func (m *Migrator) Migrate() error {
	if err := m.ensureMigrationsTable(); err != nil {
		return fmt.Errorf("ensure migrations table: %w", err)
	}

	applied, err := m.getAppliedMigrations()
	if err != nil {
		return fmt.Errorf("get applied migrations: %w", err)
	}

	// 读取所有迁移文件
	entries, err := os.ReadDir(m.migrationsDir)
	if err != nil {
		if os.IsNotExist(err) {
			// 如果 migrations 目录不存在，返回 nil（可能还没创建）
			return nil
		}
		return fmt.Errorf("read migrations directory: %w", err)
	}

	// 按版本号排序
	type migrationFile struct {
		version int
		path    string
	}
	var files []migrationFile
	for _, entry := range entries {
		if entry.IsDir() {
			continue
		}
		if !strings.HasSuffix(entry.Name(), ".sql") {
			continue
		}
		version, err := parseMigrationVersion(entry.Name())
		if err != nil {
			return fmt.Errorf("parse migration version for %s: %w", entry.Name(), err)
		}
		files = append(files, migrationFile{version, filepath.Join(m.migrationsDir, entry.Name())})
	}

	sort.Slice(files, func(i, j int) bool {
		return files[i].version < files[j].version
	})

	// 执行待应用的迁移
	for _, f := range files {
		if applied[f.version] {
			continue
		}

		sql, err := os.ReadFile(f.path)
		if err != nil {
			return fmt.Errorf("read migration file %s: %w", f.path, err)
		}

		tx, err := m.db.Begin()
		if err != nil {
			return fmt.Errorf("begin transaction for migration %d: %w", f.version, err)
		}

		if _, err := tx.Exec(string(sql)); err != nil {
			tx.Rollback()
			return fmt.Errorf("execute migration %d: %w", f.version, err)
		}

		if _, err := tx.Exec("INSERT INTO schema_migrations (version) VALUES (?)", f.version); err != nil {
			tx.Rollback()
			return fmt.Errorf("record migration %d: %w", f.version, err)
		}

		if err := tx.Commit(); err != nil {
			return fmt.Errorf("commit migration %d: %w", f.version, err)
		}
	}

	return nil
}
