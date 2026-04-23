package config

type Config struct {
	App      AppConfig      `yaml:"app"`
	Proxy    ProxyConfig    `yaml:"proxy"`
	Admin    AdminConfig    `yaml:"admin"`
	Database DatabaseConfig `yaml:"database"`
	Traffic  TrafficConfig  `yaml:"traffic"`
	Audit    AuditConfig    `yaml:"audit"`
	Log      LogConfig      `yaml:"log"`
}

type AppConfig struct {
	Name string `yaml:"name"`
	Env  string `yaml:"env"`
}

type ProxyConfig struct {
	Listen string `yaml:"listen"`
}

type AdminConfig struct {
	Listen string `yaml:"listen"`
	Token  string `yaml:"token"`
}

type DatabaseConfig struct {
	Driver string `yaml:"driver"`
	DSN    string `yaml:"dsn"`
}

type TrafficConfig struct {
	PersistEnabled       bool `yaml:"persist_enabled"`
	FlushIntervalSeconds int  `yaml:"flush_interval_seconds"`
}

type AuditConfig struct {
	PersistEnabled bool `yaml:"persist_enabled"`
}

type LogConfig struct {
	Level string `yaml:"level"`
}
