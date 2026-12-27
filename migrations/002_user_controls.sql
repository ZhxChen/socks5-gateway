CREATE TABLE time_window_templates (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    name TEXT NOT NULL UNIQUE,
    description TEXT NOT NULL DEFAULT '',
    timezone TEXT NOT NULL DEFAULT 'Asia/Shanghai',
    rules_json TEXT NOT NULL,
    created_at DATETIME NOT NULL,
    updated_at DATETIME NOT NULL
);

ALTER TABLE users ADD COLUMN remaining_duration_seconds INTEGER CHECK(remaining_duration_seconds >= 0);
ALTER TABLE users ADD COLUMN total_online_seconds INTEGER NOT NULL DEFAULT 0;
ALTER TABLE users ADD COLUMN expires_at DATETIME;
ALTER TABLE users ADD COLUMN traffic_quota_bytes INTEGER CHECK(traffic_quota_bytes > 0);
ALTER TABLE users ADD COLUMN traffic_quota_used_bytes INTEGER NOT NULL DEFAULT 0;
ALTER TABLE users ADD COLUMN rate_limit_download_bps INTEGER CHECK(rate_limit_download_bps > 0);
ALTER TABLE users ADD COLUMN rate_limit_upload_bps INTEGER CHECK(rate_limit_upload_bps > 0);
ALTER TABLE users ADD COLUMN time_window_template_id INTEGER REFERENCES time_window_templates(id) ON DELETE SET NULL;
CREATE INDEX idx_users_time_window ON users(time_window_template_id);
