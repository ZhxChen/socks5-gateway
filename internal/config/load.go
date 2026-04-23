package config

import (
	"fmt"
	"os"
	"strconv"
	"strings"

	"gopkg.in/yaml.v3"
)

const envPrefix = "SOCKS5PROXY_"

func Load(path string) (Config, error) {
	data, err := os.ReadFile(path)
	if err != nil {
		return Config{}, fmt.Errorf("read config: %w", err)
	}

	var cfg Config
	if err := yaml.Unmarshal(data, &cfg); err != nil {
		return Config{}, fmt.Errorf("unmarshal config: %w", err)
	}

	applyDefaults(&cfg)
	if err := applyEnvOverrides(&cfg); err != nil {
		return Config{}, err
	}
	return cfg, nil
}

func applyDefaults(cfg *Config) {
	if cfg.App.Name == "" {
		cfg.App.Name = "socks5-gateway"
	}
	if cfg.Proxy.Listen == "" {
		cfg.Proxy.Listen = "0.0.0.0:1080"
	}
	if cfg.Admin.Listen == "" {
		cfg.Admin.Listen = "0.0.0.0:8080"
	}
	if cfg.Database.DSN == "" {
		cfg.Database.DSN = "./data/socks5proxy.db"
	}
	if cfg.Traffic.FlushIntervalSeconds <= 0 {
		cfg.Traffic.FlushIntervalSeconds = 300
	}
	if cfg.Log.Level == "" {
		cfg.Log.Level = "info"
	}
}

func applyEnvOverrides(cfg *Config) error {
	applyStringOverride("APP_ENV", &cfg.App.Env)
	applyStringOverride("PROXY_LISTEN", &cfg.Proxy.Listen)
	applyStringOverride("ADMIN_LISTEN", &cfg.Admin.Listen)
	applyStringOverride("ADMIN_TOKEN", &cfg.Admin.Token)
	applyStringOverride("LOG_LEVEL", &cfg.Log.Level)

	if err := applyBoolOverride("TRAFFIC_PERSIST_ENABLED", &cfg.Traffic.PersistEnabled); err != nil {
		return err
	}
	if err := applyIntOverride("TRAFFIC_FLUSH_INTERVAL_SECONDS", &cfg.Traffic.FlushIntervalSeconds); err != nil {
		return err
	}
	if err := applyBoolOverride("AUDIT_PERSIST_ENABLED", &cfg.Audit.PersistEnabled); err != nil {
		return err
	}

	return nil
}

func applyStringOverride(suffix string, target *string) {
	if value, ok := lookupEnv(suffix); ok {
		*target = value
	}
}

func applyBoolOverride(suffix string, target *bool) error {
	value, ok := lookupEnv(suffix)
	if !ok {
		return nil
	}

	parsed, err := strconv.ParseBool(value)
	if err != nil {
		return fmt.Errorf("parse %s%s: %w", envPrefix, suffix, err)
	}
	*target = parsed
	return nil
}

func applyIntOverride(suffix string, target *int) error {
	value, ok := lookupEnv(suffix)
	if !ok {
		return nil
	}

	parsed, err := strconv.Atoi(value)
	if err != nil {
		return fmt.Errorf("parse %s%s: %w", envPrefix, suffix, err)
	}
	*target = parsed
	return nil
}

func lookupEnv(suffix string) (string, bool) {
	value, ok := os.LookupEnv(envPrefix + suffix)
	if !ok {
		return "", false
	}
	return strings.TrimSpace(value), true
}
