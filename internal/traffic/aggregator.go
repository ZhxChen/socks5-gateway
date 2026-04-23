package traffic

import (
	"context"
	"log/slog"
	"sync"
	"time"
)

// AggregationPeriod 聚合时间段
type AggregationPeriod string

const (
	PeriodHour  AggregationPeriod = "hour"
	PeriodDay   AggregationPeriod = "day"
	PeriodWeek  AggregationPeriod = "week"
	PeriodMonth AggregationPeriod = "month"
)

// AggregatedTraffic 聚合的流量数据
type AggregatedTraffic struct {
	UserID        int64
	Username      string
	Period        AggregationPeriod
	StartTime     time.Time
	EndTime       time.Time
	InboundBytes  int64
	OutboundBytes int64
	TotalBytes    int64
	RequestCount  int64
}

// TrafficAggregator 流量聚合器
type TrafficAggregator struct {
	aggregated map[AggregationPeriod]map[int64]*AggregatedTraffic
	mu         sync.RWMutex
	logger     *slog.Logger
	ctx        context.Context
	cancel     context.CancelFunc
}

// NewTrafficAggregator 创建流量聚合器
func NewTrafficAggregator(logger *slog.Logger) *TrafficAggregator {
	ctx, cancel := context.WithCancel(context.Background())
	ta := &TrafficAggregator{
		aggregated: map[AggregationPeriod]map[int64]*AggregatedTraffic{
			PeriodHour:  make(map[int64]*AggregatedTraffic),
			PeriodDay:   make(map[int64]*AggregatedTraffic),
			PeriodWeek:  make(map[int64]*AggregatedTraffic),
			PeriodMonth: make(map[int64]*AggregatedTraffic),
		},
		logger: logger,
		ctx:    ctx,
		cancel: cancel,
	}
	go ta.persistenceLoop()
	return ta
}

// RecordTraffic 记录流量数据
func (ta *TrafficAggregator) RecordTraffic(userID int64, username string, inbound, outbound int64) {
	now := time.Now()

	ta.mu.Lock()
	defer ta.mu.Unlock()

	// 记录到各个时间段的聚合中
	ta.recordToPeriod(PeriodHour, userID, username, inbound, outbound, now)
	ta.recordToPeriod(PeriodDay, userID, username, inbound, outbound, now)
	ta.recordToPeriod(PeriodWeek, userID, username, inbound, outbound, now)
	ta.recordToPeriod(PeriodMonth, userID, username, inbound, outbound, now)
}

// recordToPeriod 记录到指定时间段
func (ta *TrafficAggregator) recordToPeriod(
	period AggregationPeriod,
	userID int64,
	username string,
	inbound, outbound int64,
	now time.Time,
) {
	periodMap := ta.aggregated[period]

	// 获取或创建聚合记录
	agg, exists := periodMap[userID]
	if !exists {
		agg = &AggregatedTraffic{
			UserID:       userID,
			Username:     username,
			Period:       period,
			StartTime:    ta.getPeriodStart(period, now),
			EndTime:      ta.getPeriodEnd(period, now),
			RequestCount: 0,
		}
		periodMap[userID] = agg
	}

	// 检查时间段是否过期
	expectedStart := ta.getPeriodStart(period, now)
	expectedEnd := ta.getPeriodEnd(period, now)

	if agg.StartTime.Before(expectedStart) || agg.EndTime.After(expectedEnd) {
		// 时间段已过期，创建新的聚合记录
		agg = &AggregatedTraffic{
			UserID:       userID,
			Username:     username,
			Period:       period,
			StartTime:    expectedStart,
			EndTime:      expectedEnd,
			RequestCount: 0,
		}
		periodMap[userID] = agg
	}

	// 更新流量数据
	agg.InboundBytes += inbound
	agg.OutboundBytes += outbound
	agg.TotalBytes = agg.InboundBytes + agg.OutboundBytes
	agg.RequestCount++
}

// getPeriodStart 获取时间段的开始时间
func (ta *TrafficAggregator) getPeriodStart(period AggregationPeriod, now time.Time) time.Time {
	switch period {
	case PeriodHour:
		return now.Truncate(time.Hour)
	case PeriodDay:
		return now.Truncate(24 * time.Hour)
	case PeriodWeek:
		// 获取本周一的 00:00
		weekday := now.Weekday()
		if weekday == time.Sunday {
			weekday = 7 // 将周日视为 7
		}
		daysToMonday := int(weekday - time.Monday)
		return now.AddDate(0, 0, -daysToMonday).Truncate(24 * time.Hour)
	case PeriodMonth:
		return time.Date(now.Year(), now.Month(), 1, 0, 0, 0, 0, now.Location())
	default:
		return now
	}
}

// getPeriodEnd 获取时间段的结束时间
func (ta *TrafficAggregator) getPeriodEnd(period AggregationPeriod, now time.Time) time.Time {
	start := ta.getPeriodStart(period, now)
	switch period {
	case PeriodHour:
		return start.Add(time.Hour)
	case PeriodDay:
		return start.Add(24 * time.Hour)
	case PeriodWeek:
		return start.Add(7 * 24 * time.Hour)
	case PeriodMonth:
		return start.AddDate(0, 1, 0)
	default:
		return now.Add(time.Hour)
	}
}

// persistenceLoop 持久化循环
func (ta *TrafficAggregator) persistenceLoop() {
	ticker := time.NewTicker(5 * time.Minute)
	defer ticker.Stop()

	for {
		select {
		case <-ta.ctx.Done():
			return
		case <-ticker.C:
			ta.persistAggregatedData()
		}
	}
}

// persistAggregatedData 持久化聚合数据
func (ta *TrafficAggregator) persistAggregatedData() {
	ta.mu.RLock()
	defer ta.mu.RUnlock()

	for period, periodMap := range ta.aggregated {
		if len(periodMap) > 0 {
			var totalBytes int64
			for _, agg := range periodMap {
				totalBytes += agg.TotalBytes
			}
			ta.logger.Info("persisting aggregated traffic data",
				"period", period,
				"users", len(periodMap),
				"total_bytes", totalBytes)
		}
	}
}

// Close 关闭聚合器
func (ta *TrafficAggregator) Close() {
	ta.cancel()
	ta.logger.Info("traffic aggregator closed")
}
