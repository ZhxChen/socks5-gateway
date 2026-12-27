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
	StartTime      time.Time
	LastTime       time.Time
	mu             sync.Mutex
	pending        map[string]*store.TrafficDaily
	persistEnabled bool
}

func (u *UserTrafficStats) AddInbound(n int64)  { u.record(time.Now(), n, 0) }
func (u *UserTrafficStats) AddOutbound(n int64) { u.record(time.Now(), 0, n) }

// 在收发时确定日期，跨日后仍可按原日期重试写入。
func (u *UserTrafficStats) record(now time.Time, down, up int64) string {
	u.mu.Lock()
	defer u.mu.Unlock()
	date := now.Format(time.DateOnly)
	d := u.pending[date]
	if d == nil {
		if u.pending == nil {
			u.pending = make(map[string]*store.TrafficDaily)
		} else if !u.persistEnabled {
			for previous := range u.pending {
				if previous < date {
					delete(u.pending, previous)
				}
			}
		}
		d = &store.TrafficDaily{UserID: u.UserID, Date: date}
		u.pending[date] = d
	}
	d.DownloadBytes += down
	d.UploadBytes += up
	d.TotalBytes += down + up
	d.UpdatedAt = now
	u.LastTime = now
	if down > 0 {
		u.TrafficCounter.AddInbound(down)
	}
	if up > 0 {
		u.TrafficCounter.AddOutbound(up)
	}
	return u.Username
}

type TrafficManager struct {
	userStats       map[int64]*UserTrafficStats
	aggregator      *TrafficAggregator
	mu              sync.RWMutex
	logger          *slog.Logger
	ctx             context.Context
	cancel          context.CancelFunc
	persistInterval time.Duration
	persistEnabled  bool
	repo            store.TrafficRepository
	persistMu       sync.RWMutex // 串行化落库和基线切换，查询期间不阻塞代理收发。
}

func NewTrafficManager(logger *slog.Logger, persistInterval time.Duration, persistEnabled bool) *TrafficManager {
	if persistInterval <= 0 {
		persistInterval = 5 * time.Minute
	}

	ctx, cancel := context.WithCancel(context.Background())
	tm := &TrafficManager{
		userStats:       make(map[int64]*UserTrafficStats),
		aggregator:      NewTrafficAggregator(logger),
		logger:          logger,
		ctx:             ctx,
		cancel:          cancel,
		persistInterval: persistInterval,
		persistEnabled:  persistEnabled,
	}
	if persistEnabled {
		go tm.persistLoop()
	}
	return tm
}

// SetRepository 设置流量仓储
func (tm *TrafficManager) SetRepository(repo store.TrafficRepository) {
	tm.persistMu.Lock()
	defer tm.persistMu.Unlock()
	tm.repo = repo
}

func (tm *TrafficManager) RecordInbound(userID int64, n int64) {
	stats := tm.GetOrCreateUserTraffic(userID, "", "")
	username := stats.record(time.Now(), n, 0)
	tm.aggregator.RecordTraffic(userID, username, n, 0)
}

func (tm *TrafficManager) RecordOutbound(userID int64, n int64) {
	stats := tm.GetOrCreateUserTraffic(userID, "", "")
	username := stats.record(time.Now(), 0, n)
	tm.aggregator.RecordTraffic(userID, username, 0, n)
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
		stats.mu.Lock()
		defer stats.mu.Unlock()
		if username != "" {
			stats.Username = username
		}
		if note != "" {
			stats.Note = note
		}
		return stats
	}

	stats := &UserTrafficStats{
		UserID:         userID,
		persistEnabled: tm.persistEnabled,
		Username:       username,
		Note:           note,
		StartTime:      time.Now(),
		LastTime:       time.Now(),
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

// Snapshot 同时读取用户信息、流量和速率，避免读到写入中的时间戳。
func (u *UserTrafficStats) Snapshot(now time.Time) UserTrafficInfo {
	u.mu.Lock()
	defer u.mu.Unlock()
	in, out := u.GetInbound(), u.GetOutbound()
	inRate, outRate := u.rateCalculator.rates(now.Unix())
	return UserTrafficInfo{
		UserID: u.UserID, Username: u.Username, Note: u.Note,
		InboundBytes: in, OutboundBytes: out, TotalBytes: in + out,
		InboundRate: inRate, OutboundRate: outRate, TotalRate: inRate + outRate,
		StartTime: u.StartTime, LastTime: u.LastTime,
	}
}

func (tm *TrafficManager) GetSnapshot() *TrafficSnapshot {
	snapshot := &TrafficSnapshot{Timestamp: time.Now(), Users: make(map[int64]UserTrafficInfo)}
	for _, u := range tm.users() {
		info := u.Snapshot(snapshot.Timestamp)
		snapshot.Users[info.UserID] = info
		snapshot.Total.InboundBytes += info.InboundBytes
		snapshot.Total.OutboundBytes += info.OutboundBytes
	}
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

// users 只在复制索引时持锁，SQLite 操作期间允许建立连接和记录流量。
func (tm *TrafficManager) users() []*UserTrafficStats {
	tm.mu.RLock()
	defer tm.mu.RUnlock()
	users := make([]*UserTrafficStats, 0, len(tm.userStats))
	for _, u := range tm.userStats {
		users = append(users, u)
	}
	return users
}

func (tm *TrafficManager) persistStats() {
	tm.persistMu.Lock()
	defer tm.persistMu.Unlock()
	if tm.repo == nil {
		snapshot := tm.GetSnapshot()
		tm.logger.Debug("traffic stats snapshot", "users", len(snapshot.Users), "total_bytes", snapshot.Total.GetTotal())
		return
	}
	for _, u := range tm.users() {
		tm.persistUser(u, false)
	}
}

// 只扣除已成功写入的快照，保留写入期间新收到的字节和失败日期。
func (tm *TrafficManager) persistUser(u *UserTrafficStats, reset bool) {
	u.mu.Lock()
	pending := make([]store.TrafficDaily, 0, len(u.pending))
	for _, d := range u.pending {
		pending = append(pending, *d)
	}
	in, out := u.GetInbound(), u.GetOutbound()
	u.mu.Unlock()

	for _, d := range pending {
		if err := tm.repo.UpsertDaily(context.Background(), &d); err != nil {
			tm.logger.Error("failed to persist traffic", "user_id", u.UserID, "date", d.Date, "error", err)
			reset = false
			continue
		}
		u.mu.Lock()
		cur := u.pending[d.Date]
		if cur == nil {
			u.mu.Unlock()
			continue
		}
		cur.DownloadBytes -= d.DownloadBytes
		cur.UploadBytes -= d.UploadBytes
		cur.TotalBytes -= d.TotalBytes
		if cur.TotalBytes == 0 {
			delete(u.pending, d.Date)
		}
		u.mu.Unlock()
	}
	if reset {
		u.mu.Lock()
		atomic.AddInt64(&u.InboundBytes, -in)
		atomic.AddInt64(&u.OutboundBytes, -out)
		if u.GetTotal() == 0 {
			u.rateCalculator.reset()
		}
		u.mu.Unlock()
	}
}

func (tm *TrafficManager) FlushUserTraffic(userID int64) {
	tm.persistMu.Lock()
	defer tm.persistMu.Unlock()
	if u := tm.GetUserTraffic(userID); u != nil && tm.repo != nil {
		tm.persistUser(u, true)
	}
}

// PendingToday 返回当日未落库增量的副本，userID 为 0 时查询全部。
func (tm *TrafficManager) PendingToday(userID int64) map[int64]store.TrafficDaily {
	tm.persistMu.RLock()
	defer tm.persistMu.RUnlock()
	return tm.pendingFor(time.Now().Format(time.DateOnly), userID)
}

func (tm *TrafficManager) pendingFor(date string, userID int64) map[int64]store.TrafficDaily {
	result := make(map[int64]store.TrafficDaily)
	add := func(u *UserTrafficStats) {
		u.mu.Lock()
		defer u.mu.Unlock()
		if d := u.pending[date]; d != nil {
			result[u.UserID] = *d
		}
	}
	if userID != 0 {
		if u := tm.GetUserTraffic(userID); u != nil {
			add(u)
		}
	} else {
		for _, u := range tm.users() {
			add(u)
		}
	}
	return result
}

// DailyTotals 在同一持久化基线下合并数据库和增量，避免落库时重计或漏计。
func (tm *TrafficManager) DailyTotals(ctx context.Context, repo store.TrafficRepository, date string) (map[int64]store.TrafficDaily, error) {
	tm.persistMu.RLock()
	defer tm.persistMu.RUnlock()
	totals := tm.pendingFor(date, 0)
	if repo == nil {
		return totals, nil
	}
	rows, err := repo.GetAllDaily(ctx, date)
	if err != nil {
		return nil, err
	}
	for _, row := range rows {
		d := totals[row.UserID]
		merged := *row
		merged.DownloadBytes += d.DownloadBytes
		merged.UploadBytes += d.UploadBytes
		merged.TotalBytes += d.TotalBytes
		if d.UpdatedAt.After(merged.UpdatedAt) {
			merged.UpdatedAt = d.UpdatedAt
		}
		totals[row.UserID] = merged
	}
	return totals, nil
}

func (tm *TrafficManager) Close() {
	tm.cancel()
	if tm.persistEnabled {
		tm.persistStats()
	}
	tm.aggregator.Close()
	tm.mu.Lock()
	tm.userStats = make(map[int64]*UserTrafficStats)
	tm.mu.Unlock()
	tm.logger.Info("traffic manager closed")
}

const rateWindow = 5
const idleSeconds = 3

type rateBucket struct {
	second  int64
	in, out int64
}

type RateCalculator struct {
	mu      sync.Mutex
	buckets [rateWindow]rateBucket
}

func NewRateCalculator() *RateCalculator { return &RateCalculator{} }

func (rc *RateCalculator) reset() {
	rc.mu.Lock()
	defer rc.mu.Unlock()
	rc.buckets = [rateWindow]rateBucket{}
}

func (rc *RateCalculator) AddInbound(n int64)  { rc.add(time.Now().Unix(), n, 0) }
func (rc *RateCalculator) AddOutbound(n int64) { rc.add(time.Now().Unix(), 0, n) }

func (rc *RateCalculator) add(second, in, out int64) {
	rc.mu.Lock()
	defer rc.mu.Unlock()
	b := &rc.buckets[second%rateWindow]
	if b.second > second {
		return
	}
	if b.second != second {
		*b = rateBucket{second: second}
	}
	b.in += in
	b.out += out
}

// 上下行独立判断空闲，固定五秒分母避免短时突发导致尖峰。
func (rc *RateCalculator) rates(now int64) (float64, float64) {
	rc.mu.Lock()
	defer rc.mu.Unlock()
	var in, out int64
	var activeIn, activeOut bool
	for _, b := range rc.buckets {
		age := now - b.second
		if age < 0 || age >= rateWindow {
			continue
		}
		in += b.in
		out += b.out
		if age < idleSeconds {
			activeIn = activeIn || b.in > 0
			activeOut = activeOut || b.out > 0
		}
	}
	if !activeIn {
		in = 0
	}
	if !activeOut {
		out = 0
	}
	return float64(in) / rateWindow, float64(out) / rateWindow
}

func (rc *RateCalculator) GetInboundRate() float64 {
	in, _ := rc.rates(time.Now().Unix())
	return in
}

func (rc *RateCalculator) GetOutboundRate() float64 {
	_, out := rc.rates(time.Now().Unix())
	return out
}

func (rc *RateCalculator) GetTotalRate() float64 {
	in, out := rc.rates(time.Now().Unix())
	return in + out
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

// UserTotals 与持久化共享同一把锁，重试中的跨日增量也必须计入历史。
func (tm *TrafficManager) UserTotals(ctx context.Context, id int64) (today, history int64, err error) {
	tm.persistMu.RLock()
	defer tm.persistMu.RUnlock()
	date := time.Now().Format(time.DateOnly)
	if tm.repo != nil {
		today, history, err = tm.repo.UserTotals(ctx, id, date)
		if err != nil {
			return 0, 0, err
		}
	}
	if u := tm.GetUserTraffic(id); u != nil {
		u.mu.Lock()
		defer u.mu.Unlock()
		if d := u.pending[date]; d != nil {
			today += d.TotalBytes
		}
		if !tm.persistEnabled && tm.repo == nil {
			history += u.GetTotal()
		} else {
			for _, d := range u.pending {
				history += d.TotalBytes
			}
		}
	}
	return
}
