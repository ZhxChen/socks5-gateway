package store

import "time"

// TrafficDaily 日流量统计
type TrafficDaily struct {
	UserID          int64
	Date            string
	UploadBytes     int64
	DownloadBytes   int64
	TotalBytes      int64
	ConnectionCount int64
	UpdatedAt       time.Time
}

// DailySummary 日汇总摘要
type DailySummary struct {
	Date             string
	TotalUsers       int
	TotalBytes       int64
	UploadBytes      int64
	DownloadBytes    int64
	TotalConnections int
	AvgBytesPerUser  float64
}
