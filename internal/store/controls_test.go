package store

import (
	"context"
	"os"
	"strings"
	"testing"
	"time"
)

func TestMigrateLegacyUsers(t *testing.T) {
	db, err := Open(":memory:")
	if err != nil {
		t.Fatal(err)
	}
	defer db.Close()
	initial, err := os.ReadFile("../../migrations/001_init.sql")
	if err != nil {
		t.Fatal(err)
	}
	if _, err = db.Exec(string(initial)); err != nil {
		t.Fatal(err)
	}
	m := NewMigrator(db)
	m.migrationsDir = "../../migrations"
	if err = m.ensureMigrationsTable(); err != nil {
		t.Fatal(err)
	}
	if _, err = db.Exec(`INSERT INTO schema_migrations(version) VALUES(1);
 INSERT INTO users(username,password_hash,note,created_at,updated_at) VALUES('legacy','saved','中文',CURRENT_TIMESTAMP,CURRENT_TIMESTAMP)`); err != nil {
		t.Fatal(err)
	}
	for i := 0; i < 2; i++ {
		if err = m.Migrate(); err != nil {
			t.Fatal(err)
		}
	}
	repo := NewUserRepo(db)
	ctx := context.Background()
	u, err := repo.GetByUsername(ctx, "legacy")
	if err != nil || u == nil || u.Controls != (Controls{}) || u.PasswordHash != "saved" || u.Note != "中文" || !u.IsActive() {
		t.Fatal(u, err)
	}
	w := &Window{Name: "工作日", Rules: make([]string, 7)}
	for i := range w.Rules {
		w.Rules[i] = strings.Repeat("0", 24)
	}
	w.Rules[0] = "000000000100000000000000"
	if err = repo.SaveWindow(ctx, w, false); err != nil {
		t.Fatal(err)
	}
	monday := time.Date(2026, 12, 28, 1, 0, 0, 0, time.UTC)
	if w.Timezone != "Asia/Shanghai" || !w.Allows(monday) || w.Allows(monday.Add(time.Hour)) {
		t.Fatal(w)
	}
	if _, err = repo.ChangeControls(ctx, []int64{u.ID}, func(u *User) error { u.TemplateID = &w.ID; return nil }); err != nil {
		t.Fatal(err)
	}
	stored, err := repo.Window(ctx, w.ID)
	if err != nil || stored.Bound != 1 || !stored.Allows(monday) {
		t.Fatal(stored, err)
	}
	if err = repo.SaveWindow(ctx, w, true); err != nil {
		t.Fatal(err)
	}
	users, err := repo.ListByStatus(ctx, UserStatusActive, 0, 10)
	if err != nil || len(users) != 1 || users[0].TemplateID != nil {
		t.Fatal(users, err)
	}
}
