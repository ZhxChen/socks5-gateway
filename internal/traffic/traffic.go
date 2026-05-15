package traffic

import (
	"context"
	"log/slog"
	"sync"
	"sync/atomic"
	"time"

	"socks5proxy/internal/store"
)

type TrafficCounter struct {
	InboundBytes   int64
	OutboundBytes  int64
	rateCalculator *RateCalculator
}

func (tc *TrafficCounter) AddInbound(n int64) {
	atomic.AddInt64(&tc.InboundBytes, n)
	if tc.rateCalculator != nil {
		tc.rateCalculator.AddInbound(n)
	}
}

func (tc *TrafficCounter) AddOutbound(n int64) {
	atomic.AddInt64(&tc.OutboundBytes, n)
	if tc.rateCalculator != nil {
		tc.rateCalculator.AddOutbound(n)
	}
}

func (tc *TrafficCounter) GetInbound() int64 {
	return atomic.LoadInt64(&tc.InboundBytes)
}

func (tc *TrafficCounter) GetOutbound() int64 {
	return atomic.LoadInt64(&tc.OutboundBytes)
}

func (tc *TrafficCounter) GetTotal() int64 {
	return atomic.LoadInt64(&tc.InboundBytes) + atomic.LoadInt64(&tc.OutboundBytes)
}

func (tc *TrafficCounter) GetInboundRate() float64 {
	if tc.rateCalculator != nil {
		return tc.rateCalculator.GetInboundRate()
	}
	return 0
}

func (tc *TrafficCounter) GetOutboundRate() float64 {
	if tc.rateCalculator != nil {
		return tc.rateCalculator.GetOutboundRate()
	}
	return 0
}

func (tc *TrafficCounter) GetTotalRate() float64 {
	if tc.rateCalculator != nil {
		return tc.rateCalculator.GetTotalRate()
	}
	return 0
}

func (tc *TrafficCounter) EnableRateCalculation() {
	if tc.rateCalculator == nil {
		tc.rateCalculator = NewRateCalculator()
	}
}

type UserTrafficStats struct {
	UserID   int64
	Username string
	Note     string
	TrafficCounter
	StartTime time.Time
	LastTime  time.Time
}

func (uts *UserTrafficStats) UpdateLastTime() {
	uts.LastTime = time.Now()
}

type TrafficManager struct {
	userStats           map[int64]*UserTrafficStats
	aggregator          *TrafficAggregator
	mu                  sync.RWMutex
	logger              *slog.Logger
	ctx                 context.Context
	cancel              context.CancelFunc
	persistInterval     time.Duration
	persistEnabled      bool
	repo                store.TrafficRepository
	lastPersist         map[int64]int64 // 上次已持久化的累计 total
	lastPersistInbound  map[int64]int64 // 上次已持久化的 inbound 累计值
	lastPersistOutbound map[int64]int64 // 上次已持久化的 outbound 累计值
}

func NewTrafficManager(logger *slog.Logger, persistInterval time.Duration, persistEnabled bool) *TrafficManager {
	if persistInterval <= 0 {
		persistInterval = 5 * time.Minute
	}

	ctx, cancel := context.WithCancel(context.Background())
	tm := &TrafficManager{
		userStats:           make(map[int64]*UserTrafficStats),
		aggregator:          NewTrafficAggregator(logger),
		logger:              logger,
		ctx:                 ctx,
		cancel:              cancel,
		persistInterval:     persistInterval,
		persistEnabled:      persistEnabled,
		repo:                nil, // 稍后通过 SetRepository 注入
		lastPersist:         make(map[int64]int64),
		lastPersistInbound:  make(map[int64]int64),
		lastPersistOutbound: make(map[int64]int64),
	}
	if persistEnabled {
		go tm.persistLoop()
	}
	return tm
}

// SetRepository 设置流量仓储
func (tm *TrafficManager) SetRepository(repo store.TrafficRepository) {
	tm.mu.Lock()
	defer tm.mu.Unlock()
	tm.repo = repo
}

func (tm *TrafficManager) RecordInbound(userID int64, n int64) {
	stats := tm.GetOrCreateUserTraffic(userID, "", "")
	if stats != nil {
		stats.AddInbound(n)
		stats.UpdateLastTime()

		// 同时记录到聚合器
		if tm.aggregator != nil {
			tm.aggregator.RecordTraffic(userID, stats.Username, n, 0)
		}
	}
}

func (tm *TrafficManager) RecordOutbound(userID int64, n int64) {
	stats := tm.GetOrCreateUserTraffic(userID, "", "")
	if stats != nil {
		stats.AddOutbound(n)
		stats.UpdateLastTime()

		// 同时记录到聚合器
		if tm.aggregator != nil {
			tm.aggregator.RecordTraffic(userID, stats.Username, 0, n)
		}
	}
}

func (tm *TrafficManager) GetOrCreateUserTraffic(userID int64, username, note string) *UserTrafficStats {
	tm.mu.RLock()
	if stats, exists := tm.userStats[userID]; exists && (username == "" || stats.Username == username || stats.Username != "") {
		tm.mu.RUnlock()
		return stats
	}
	tm.mu.RUnlock()

	tm.mu.Lock()
	defer tm.mu.Unlock()

	// 二次检查
	if stats, exists := tm.userStats[userID]; exists {
		if username != "" {
			stats.Username = username
		}
		if note != "" {
			stats.Note = note
		}
		return stats
	}

	stats := &UserTrafficStats{
		UserID:    userID,
		Username:  username,
		Note:      note,
		StartTime: time.Now(),
		LastTime:  time.Now(),
	}

	// 启用速率计算
	stats.EnableRateCalculation()

	tm.userStats[userID] = stats
	tm.logger.Info("user traffic stats created", "user_id", userID)
	return stats
}

func (tm *TrafficManager) GetUserTraffic(userID int64) *UserTrafficStats {
	tm.mu.RLock()
	defer tm.mu.RUnlock()
	return tm.userStats[userID]
}

func (tm *TrafficManager) GetSnapshot() *TrafficSnapshot {
	tm.mu.RLock()
	defer tm.mu.RUnlock()

	return tm.buildSnapshotLocked(time.Now())
}

func (tm *TrafficManager) buildSnapshotLocked(now time.Time) *TrafficSnapshot {

	snapshot := &TrafficSnapshot{
		Timestamp: now,
		Users:     make(map[int64]UserTrafficInfo),
		Total: TrafficCounter{
			InboundBytes:  0,
			OutboundBytes: 0,
		},
	}

	var totalInbound, totalOutbound int64

	for userID, stats := range tm.userStats {
		inbound := stats.GetInbound()
		outbound := stats.GetOutbound()
		inboundRate := stats.GetInboundRate()
		outboundRate := stats.GetOutboundRate()

		snapshot.Users[userID] = UserTrafficInfo{
			UserID:        userID,
			Username:      stats.Username,
			Note:          stats.Note,
			InboundBytes:  inbound,
			OutboundBytes: outbound,
			TotalBytes:    inbound + outbound,
			InboundRate:   inboundRate,
			OutboundRate:  outboundRate,
			TotalRate:     inboundRate + outboundRate,
			StartTime:     stats.StartTime,
			LastTime:      stats.LastTime,
		}

		totalInbound += inbound
		totalOutbound += outbound
	}

	snapshot.Total.InboundBytes = totalInbound
	snapshot.Total.OutboundBytes = totalOutbound

	return snapshot
}

func (tm *TrafficManager) persistLoop() {
	ticker := time.NewTicker(tm.persistInterval)
	defer ticker.Stop()

	for {
		select {
		case <-tm.ctx.Done():
			return
		case <-ticker.C:
			tm.persistStats()
		}
	}
}

func (tm *TrafficManager) persistStats() {
	tm.mu.RLock()
	defer tm.mu.RUnlock()

	// 如果没有仓库，只打印日志
	if tm.repo == nil {
		snapshot := tm.buildSnapshotLocked(time.Now())
		if len(snapshot.Users) > 0 {
			tm.logger.Info("traffic stats snapshot",
				"users", len(snapshot.Users),
				"total_bytes", snapshot.Total.GetTotal(),
				"inbound", snapshot.Total.GetInbound(),
				"outbound", snapshot.Total.GetOutbound(),
			)
		}
		return
	}

	// 持久化到数据库：只写增量，避免 SQL 累加逻辑重复计算
	date := time.Now().Format("2006-01-02")
	for userID, stats := range tm.userStats {
		inbound := stats.GetInbound()
		outbound := stats.GetOutbound()
		currentTotal := inbound + outbound

		lastTotal := tm.lastPersist[userID]
		// 没有新增流量，跳过
		if currentTotal <= lastTotal {
			continue
		}

		// 只计算增量
		deltaInbound := inbound - tm.lastPersistInbound[userID]
		deltaOutbound := outbound - tm.lastPersistOutbound[userID]
		if deltaInbound < 0 {
			deltaInbound = 0
		}
		if deltaOutbound < 0 {
			deltaOutbound = 0
		}
		deltaTotal := deltaInbound + deltaOutbound
		if deltaTotal == 0 {
			continue
		}

		daily := &store.TrafficDaily{
			UserID:          userID,
			Date:            date,
			UploadBytes:     deltaOutbound,
			DownloadBytes:   deltaInbound,
			TotalBytes:      deltaTotal,
			ConnectionCount: 0, // 不重复计数
			UpdatedAt:       time.Now(),
		}

		if err := tm.repo.UpsertDaily(context.Background(), daily); err != nil {
			tm.logger.Error("failed to persist traffic",
				"user_id", userID,
				"error", err)
			continue
		}

		tm.lastPersist[userID] = currentTotal
		tm.lastPersistInbound[userID] = inbound
		tm.lastPersistOutbound[userID] = outbound
		tm.logger.Debug("traffic persisted",
			"user_id", userID,
			"date", date,
			"delta_total", deltaTotal,
			"cumulative_total", currentTotal)
	}
}

// FlushUserTraffic 刷新用户流量到数据库并重置
func (tm *TrafficManager) FlushUserTraffic(userID int64) {
	tm.mu.Lock()
	defer tm.mu.Unlock()

	if tm.repo == nil {
		return
	}

	// 获取当前流量
	stats, exists := tm.userStats[userID]
	if !exists {
		return
	}

	date := time.Now().Format("2006-01-02")
	inbound := stats.GetInbound()
	outbound := stats.GetOutbound()

	// 只写未持久化的增量
	deltaInbound := inbound - tm.lastPersistInbound[userID]
	deltaOutbound := outbound - tm.lastPersistOutbound[userID]
	if deltaInbound < 0 {
		deltaInbound = 0
	}
	if deltaOutbound < 0 {
		deltaOutbound = 0
	}
	deltaTotal := deltaInbound + deltaOutbound

	if deltaTotal > 0 {
		daily := &store.TrafficDaily{
			UserID:          userID,
			Date:            date,
			UploadBytes:     deltaOutbound,
			DownloadBytes:   deltaInbound,
			TotalBytes:      deltaTotal,
			ConnectionCount: 0,
			UpdatedAt:       time.Now(),
		}

		if err := tm.repo.UpsertDaily(context.Background(), daily); err != nil {
			tm.logger.Error("failed to flush user traffic",
				"user_id", userID,
				"error", err)
			return
		}
	}

	// 重置流量统计
	stats.InboundBytes = 0
	stats.OutboundBytes = 0
	if stats.rateCalculator != nil {
		stats.rateCalculator = NewRateCalculator()
	}

	tm.lastPersist[userID] = 0
	tm.lastPersistInbound[userID] = 0
	tm.lastPersistOutbound[userID] = 0
	tm.logger.Info("user traffic flushed and reset",
		"user_id", userID,
		"date", date,
		"delta_total", deltaTotal)
}

func (tm *TrafficManager) Close() {
	tm.cancel()

	if tm.persistEnabled && tm.repo != nil {
		tm.mu.RLock()
		userIDs := make([]int64, 0, len(tm.userStats))
		for userID := range tm.userStats {
			userIDs = append(userIDs, userID)
		}
		tm.mu.RUnlock()

		for _, userID := range userIDs {
			tm.FlushUserTraffic(userID)
		}
	}

	tm.mu.Lock()
	defer tm.mu.Unlock()

	tm.userStats = make(map[int64]*UserTrafficStats)
	tm.lastPersist = make(map[int64]int64)
	tm.lastPersistInbound = make(map[int64]int64)
	tm.lastPersistOutbound = make(map[int64]int64)
	tm.logger.Info("traffic manager closed")
}

// RateCalculator 速率计算器使用滑动窗口算法
type RateCalculator struct {
	inboundWindow  []time.Time
	outboundWindow []time.Time
	inboundBytes   []int64
	outboundBytes  []int64
	windowDuration time.Duration
	mu             sync.Mutex
}

// NewRateCalculator 创建速率计算器，默认窗口为 10 秒
func NewRateCalculator() *RateCalculator {
	return &RateCalculator{
		inboundWindow:  make([]time.Time, 0, 1000),
		outboundWindow: make([]time.Time, 0, 1000),
		inboundBytes:   make([]int64, 0, 1000),
		outboundBytes:  make([]int64, 0, 1000),
		windowDuration: 10 * time.Second,
	}
}

// AddInbound 添加入站字节数
func (rc *RateCalculator) AddInbound(n int64) {
	rc.mu.Lock()
	defer rc.mu.Unlock()

	now := time.Now()
	rc.inboundWindow = append(rc.inboundWindow, now)
	rc.inboundBytes = append(rc.inboundBytes, n)
	rc.cleanupWindow(now)
}

// AddOutbound 添加出站字节数
func (rc *RateCalculator) AddOutbound(n int64) {
	rc.mu.Lock()
	defer rc.mu.Unlock()

	now := time.Now()
	rc.outboundWindow = append(rc.outboundWindow, now)
	rc.outboundBytes = append(rc.outboundBytes, n)
	rc.cleanupWindow(now)
}

// cleanupWindow 清理窗口外的数据
func (rc *RateCalculator) cleanupWindow(now time.Time) {
	cutoff := now.Add(-rc.windowDuration)

	// 清理入站数据
	for len(rc.inboundWindow) > 0 && rc.inboundWindow[0].Before(cutoff) {
		rc.inboundWindow = rc.inboundWindow[1:]
		rc.inboundBytes = rc.inboundBytes[1:]
	}

	// 清理出站数据
	for len(rc.outboundWindow) > 0 && rc.outboundWindow[0].Before(cutoff) {
		rc.outboundWindow = rc.outboundWindow[1:]
		rc.outboundBytes = rc.outboundBytes[1:]
	}
}

// GetInboundRate 获取入站速率（字节/秒）
func (rc *RateCalculator) GetInboundRate() float64 {
	rc.mu.Lock()
	defer rc.mu.Unlock()

	if len(rc.inboundWindow) == 0 {
		return 0
	}

	first := rc.inboundWindow[0]
	last := rc.inboundWindow[len(rc.inboundWindow)-1]
	duration := last.Sub(first).Seconds()

	if duration <= 0 {
		duration = 1
	}

	totalBytes := int64(0)
	for _, b := range rc.inboundBytes {
		totalBytes += b
	}

	return float64(totalBytes) / duration
}

// GetOutboundRate 获取出站速率（字节/秒）
func (rc *RateCalculator) GetOutboundRate() float64 {
	rc.mu.Lock()
	defer rc.mu.Unlock()

	if len(rc.outboundWindow) == 0 {
		return 0
	}

	first := rc.outboundWindow[0]
	last := rc.outboundWindow[len(rc.outboundWindow)-1]
	duration := last.Sub(first).Seconds()

	if duration <= 0 {
		duration = 1
	}

	totalBytes := int64(0)
	for _, b := range rc.outboundBytes {
		totalBytes += b
	}

	return float64(totalBytes) / duration
}

// GetTotalRate 获取总速率（字节/秒）
func (rc *RateCalculator) GetTotalRate() float64 {
	return rc.GetInboundRate() + rc.GetOutboundRate()
}

// EnableRateCalculation 启用速率计算
func (uts *UserTrafficStats) EnableRateCalculation() {
	uts.TrafficCounter.EnableRateCalculation()
}

type TrafficSnapshot struct {
	Timestamp time.Time
	Total     TrafficCounter
	Users     map[int64]UserTrafficInfo
}

type UserTrafficInfo struct {
	UserID        int64
	Username      string
	Note          string
	InboundBytes  int64
	OutboundBytes int64
	TotalBytes    int64
	InboundRate   float64
	OutboundRate  float64
	TotalRate     float64
	StartTime     time.Time
	LastTime      time.Time
}
