package config

import (
	"os"
	"path/filepath"
	"testing"
)

func TestLoadAppliesDefaults(t *testing.T) {
	configPath := writeTestConfig(t, `
app:
  env: prod
`)

	cfg, err := Load(configPath)
	if err != nil {
		t.Fatalf("Load() error = %v", err)
	}

	if cfg.Proxy.Listen != "0.0.0.0:1080" {
		t.Fatalf("Proxy.Listen = %q, want %q", cfg.Proxy.Listen, "0.0.0.0:1080")
	}
	if cfg.Admin.Listen != "0.0.0.0:8080" {
		t.Fatalf("Admin.Listen = %q, want %q", cfg.Admin.Listen, "0.0.0.0:8080")
	}
	if cfg.Database.DSN != "./data/socks5proxy.db" {
		t.Fatalf("Database.DSN = %q, want %q", cfg.Database.DSN, "./data/socks5proxy.db")
	}
	if cfg.Log.Level != "info" {
		t.Fatalf("Log.Level = %q, want %q", cfg.Log.Level, "info")
	}
}

func TestLoadAppliesEnvironmentOverrides(t *testing.T) {
	configPath := writeTestConfig(t, `
proxy:
  listen: "127.0.0.1:1080"
admin:
  listen: "127.0.0.1:8080"
  token: "from-file"
database:
  dsn: "/tmp/from-file.db"
traffic:
  persist_enabled: false
  flush_interval_seconds: 300
audit:
  persist_enabled: false
log:
  level: "warn"
`)

	t.Setenv("SOCKS5PROXY_APP_ENV", "prod")
	t.Setenv("SOCKS5PROXY_PROXY_LISTEN", "0.0.0.0:2080")
	t.Setenv("SOCKS5PROXY_ADMIN_LISTEN", "0.0.0.0:9080")
	t.Setenv("SOCKS5PROXY_ADMIN_TOKEN", "from-env")
	t.Setenv("SOCKS5PROXY_TRAFFIC_PERSIST_ENABLED", "true")
	t.Setenv("SOCKS5PROXY_TRAFFIC_FLUSH_INTERVAL_SECONDS", "60")
	t.Setenv("SOCKS5PROXY_AUDIT_PERSIST_ENABLED", "true")
	t.Setenv("SOCKS5PROXY_LOG_LEVEL", "debug")

	cfg, err := Load(configPath)
	if err != nil {
		t.Fatalf("Load() error = %v", err)
	}

	if cfg.App.Env != "prod" {
		t.Fatalf("App.Env = %q, want %q", cfg.App.Env, "prod")
	}
	if cfg.Proxy.Listen != "0.0.0.0:2080" {
		t.Fatalf("Proxy.Listen = %q, want %q", cfg.Proxy.Listen, "0.0.0.0:2080")
	}
	if cfg.Admin.Listen != "0.0.0.0:9080" {
		t.Fatalf("Admin.Listen = %q, want %q", cfg.Admin.Listen, "0.0.0.0:9080")
	}
	if cfg.Admin.Token != "from-env" {
		t.Fatalf("Admin.Token = %q, want %q", cfg.Admin.Token, "from-env")
	}
	if cfg.Database.DSN != "/tmp/from-file.db" {
		t.Fatalf("Database.DSN = %q, want %q", cfg.Database.DSN, "/tmp/from-file.db")
	}
	if !cfg.Traffic.PersistEnabled {
		t.Fatalf("Traffic.PersistEnabled = false, want true")
	}
	if cfg.Traffic.FlushIntervalSeconds != 60 {
		t.Fatalf("Traffic.FlushIntervalSeconds = %d, want %d", cfg.Traffic.FlushIntervalSeconds, 60)
	}
	if !cfg.Audit.PersistEnabled {
		t.Fatalf("Audit.PersistEnabled = false, want true")
	}
	if cfg.Log.Level != "debug" {
		t.Fatalf("Log.Level = %q, want %q", cfg.Log.Level, "debug")
	}
}

func TestLoadRejectsInvalidEnvironmentOverride(t *testing.T) {
	configPath := writeTestConfig(t, `
database:
  dsn: "/tmp/socks5proxy.db"
`)

	t.Setenv("SOCKS5PROXY_TRAFFIC_FLUSH_INTERVAL_SECONDS", "invalid")

	if _, err := Load(configPath); err == nil {
		t.Fatal("Load() error = nil, want parse error")
	}
}

func writeTestConfig(t *testing.T, content string) string {
	t.Helper()

	dir := t.TempDir()
	path := filepath.Join(dir, "config.yaml")
	if err := os.WriteFile(path, []byte(content), 0o644); err != nil {
		t.Fatalf("WriteFile() error = %v", err)
	}
	return path
}
