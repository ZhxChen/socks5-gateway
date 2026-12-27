package adminapi

import (
	"fmt"
	"log/slog"
	"net/http"
	"sort"
	"strconv"
	"time"

	"socks5proxy/internal/audit"
	"socks5proxy/internal/buildinfo"
	"socks5proxy/internal/session"
	"socks5proxy/internal/store"
	"socks5proxy/internal/traffic"
)

// SessionHandler 会话和流量处理器
type SessionHandler struct {
	liveControls   func(int64) store.Controls
	sessionManager *session.SessionManager
	trafficManager *traffic.TrafficManager
	repo           store.TrafficRepository
	sessionRepo    store.SessionRepository
	userRepo       store.UserRepository
	auditSvc       *audit.Service
	logger         *slog.Logger
}

// NewSessionHandler 创建会话处理器
func NewSessionHandler(sessionManager *session.SessionManager, trafficManager *traffic.TrafficManager, repo store.TrafficRepository, sessionRepo store.SessionRepository, userRepo store.UserRepository, auditSvc *audit.Service, logger *slog.Logger) *SessionHandler {
	return &SessionHandler{
		sessionManager: sessionManager,
		trafficManager: trafficManager,
		repo:           repo,
		sessionRepo:    sessionRepo,
		userRepo:       userRepo,
		auditSvc:       auditSvc,
		logger:         logger,
	}
}

// handleGetSessions 获取在线会话列表
func (h *SessionHandler) handleGetSessions(w http.ResponseWriter, r *http.Request) {
	sessions := h.sessionManager.GetAllSessions()

	var sessionResponses []SessionResponse
	for _, s := range sessions {
		sessionResponses = append(sessionResponses, SessionResponse{
			ID:              s.ID,
			UserID:          s.UserID,
			Username:        s.Username,
			Note:            s.Note,
			RemoteAddr:      s.RemoteAddr,
			StartedAt:       s.StartedAt.Format("2006-01-02T15:04:05Z"),
			LastSeen:        s.LastSeen.Format("2006-01-02T15:04:05Z"),
			Duration:        time.Since(s.StartedAt).Seconds(),
			ActiveConns:     s.ActiveConns,
			ConnectionCount: s.ConnectionCount,
		})
	}

	writeSuccess(w, map[string]interface{}{
		"count":    len(sessionResponses),
		"sessions": sessionResponses,
	})
}

// handleKickUser 强制踢下线指定用户
func (h *SessionHandler) handleKickUser(w http.ResponseWriter, r *http.Request) {
	var req struct {
		UserID int64 `json:"user_id"`
	}
	if err := decodeJSONBody(w, r, &req); err != nil || req.UserID == 0 {
		writeError(w, http.StatusBadRequest, "invalid_request", "user_id is required")
		return
	}

	count := h.sessionManager.ForceKickUser(req.UserID)

	// 记录审计日志
	if h.auditSvc != nil {
		_ = h.auditSvc.LogAction(r.Context(),
			store.AuthActionSessionForceKick,
			store.TargetTypeUser,
			strconv.FormatInt(req.UserID, 10),
			fmt.Sprintf("kicked_sessions=%d", count))
	}

	h.logger.Info("admin force kicked user", "user_id", req.UserID, "session_count", count)

	writeSuccess(w, map[string]interface{}{
		"user_id":         req.UserID,
		"kicked_sessions": count,
	})
}

// handleGetOnlineUsers 获取在线用户列表
func (h *SessionHandler) handleGetOnlineUsers(w http.ResponseWriter, r *http.Request) {
	users := h.sessionManager.GetOnlineUsers()

	var userResponses []OnlineUserResponse
	for userID, info := range users {
		userResponses = append(userResponses, OnlineUserResponse{
			UserID:       userID,
			Username:     info.Username,
			SessionCount: info.SessionCount,
			FirstSeen:    info.FirstSeen.Format("2006-01-02T15:04:05Z"),
			LastSeen:     info.LastSeen.Format("2006-01-02T15:04:05Z"),
			Duration:     time.Since(info.FirstSeen).Seconds(),
		})
	}

	writeSuccess(w, map[string]interface{}{
		"count": len(userResponses),
		"users": userResponses,
	})
}

// handleGetTraffic 获取流量统计
func (h *SessionHandler) handleGetTraffic(w http.ResponseWriter, r *http.Request) {
	// 获取查询参数
	userIDStr := r.URL.Query().Get("user_id")
	detail := r.URL.Query().Get("detail") == "true"

	if userIDStr != "" {
		// 获取指定用户的流量
		userID, err := strconv.ParseInt(userIDStr, 10, 64)
		if err != nil {
			writeError(w, http.StatusBadRequest, "invalid_request", "invalid user_id")
			return
		}

		userStats := h.trafficManager.GetUserTraffic(userID)
		if userStats == nil {
			writeError(w, http.StatusNotFound, "not_found", "user traffic not found")
			return
		}

		stats := userStats.Snapshot(time.Now())
		writeSuccess(w, TrafficResponse{
			UserID:        userID,
			Username:      stats.Username,
			Note:          stats.Note,
			InboundBytes:  stats.InboundBytes,
			OutboundBytes: stats.OutboundBytes,
			TotalBytes:    stats.TotalBytes,
			InboundRate:   stats.InboundRate,
			OutboundRate:  stats.OutboundRate,
			TotalRate:     stats.TotalRate,
			StartTime:     stats.StartTime.Format("2006-01-02T15:04:05Z"),
			LastTime:      stats.LastTime.Format("2006-01-02T15:04:05Z"),
		})
		return
	}

	// 获取所有用户流量
	snapshot := h.trafficManager.GetSnapshot()

	var trafficResponses []TrafficResponse
	for userID, info := range snapshot.Users {
		trafficResponses = append(trafficResponses, TrafficResponse{
			UserID:        userID,
			Username:      info.Username,
			Note:          info.Note,
			InboundBytes:  info.InboundBytes,
			OutboundBytes: info.OutboundBytes,
			TotalBytes:    info.TotalBytes,
			InboundRate:   info.InboundRate,
			OutboundRate:  info.OutboundRate,
			TotalRate:     info.TotalRate,
			StartTime:     info.StartTime.Format("2006-01-02T15:04:05Z"),
			LastTime:      info.LastTime.Format("2006-01-02T15:04:05Z"),
		})
	}

	response := map[string]interface{}{
		"total": map[string]interface{}{
			"inbound":  snapshot.Total.GetInbound(),
			"outbound": snapshot.Total.GetOutbound(),
			"total":    snapshot.Total.GetTotal(),
		},
		"count": len(trafficResponses),
	}

	if detail {
		response["users"] = trafficResponses
	}

	writeSuccess(w, response)
}

// handleGetSessionStats 获取会话统计
func (h *SessionHandler) handleGetSessionStats(w http.ResponseWriter, r *http.Request) {
	online := h.sessionManager.GetOnlineUsers()
	count := 0
	for _, user := range online {
		count += user.SessionCount
	}
	writeSuccess(w, map[string]interface{}{
		"total_sessions": count,
		"online_users":   len(online),
		"version":        buildinfo.Version,
		"commit":         buildinfo.Commit,
	})
}

type RealtimeTrafficResponse struct {
	Limits             []string `json:"limits"`
	UserID             int64    `json:"user_id"`
	Username           string   `json:"username"`
	Note               string   `json:"note"`
	ActiveConns        int64    `json:"active_conns"`
	InboundRate        float64  `json:"inbound_rate"`
	OutboundRate       float64  `json:"outbound_rate"`
	TotalRate          float64  `json:"total_rate"`
	TodayDownloadBytes int64    `json:"today_download_bytes"`
	TodayUploadBytes   int64    `json:"today_upload_bytes"`
	TodayTotalBytes    int64    `json:"today_total_bytes"`
}

func (h *SessionHandler) handleGetRealtimeTraffic(w http.ResponseWriter, r *http.Request) {
	date := time.Now().Format(time.DateOnly)
	daily, err := h.trafficManager.DailyTotals(r.Context(), h.repo, date)
	if err != nil {
		writeError(w, http.StatusInternalServerError, "internal_error", err.Error())
		return
	}
	// 顶部今日汇总包含已离线用户，实时列表仅按仍有连接的用户生成。
	var today, down, up int64
	for _, d := range daily {
		today += d.TotalBytes
	}
	now := time.Now()
	online := h.sessionManager.GetOnlineUsers()
	users := make([]RealtimeTrafficResponse, 0, len(online))
	for id, u := range online {
		d := daily[id]
		var stats traffic.UserTrafficInfo
		if userStats := h.trafficManager.GetUserTraffic(id); userStats != nil {
			stats = userStats.Snapshot(now)
		}
		down += d.DownloadBytes
		up += d.UploadBytes
		var limits []string
		if h.liveControls != nil {
			account := h.liveControls(id)
			if account.Remaining != nil {
				limits = append(limits, "时长")
			}
			if account.Expires != nil {
				limits = append(limits, "到期")
			}
			if account.Quota != nil {
				limits = append(limits, "流量")
			}
			if account.Download != nil || account.Upload != nil {
				limits = append(limits, "限速")
			}
			if account.TemplateID != nil {
				limits = append(limits, "时段")
			}
		}
		users = append(users, RealtimeTrafficResponse{
			Limits: limits,
			UserID: id, Username: u.Username, Note: u.Note, ActiveConns: u.ActiveConns,
			InboundRate: stats.InboundRate, OutboundRate: stats.OutboundRate, TotalRate: stats.TotalRate,
			TodayDownloadBytes: d.DownloadBytes, TodayUploadBytes: d.UploadBytes, TodayTotalBytes: d.TotalBytes,
		})
	}
	sort.Slice(users, func(i, j int) bool { return users[i].UserID < users[j].UserID })
	writeSuccess(w, map[string]interface{}{
		"timestamp": now.UTC().Format(time.RFC3339),
		"date":      date, "today_total_bytes": today,
		"total": map[string]int64{"inbound": down, "outbound": up, "total": down + up},
		"count": len(users), "users": users,
	})
}

func (h *SessionHandler) handleGetDailyTraffic(w http.ResponseWriter, r *http.Request) {
	date := r.URL.Query().Get("date")
	if date == "" {
		date = time.Now().Format(time.DateOnly)
	} else if _, err := time.Parse(time.DateOnly, date); err != nil {
		writeError(w, http.StatusBadRequest, "invalid_request", "invalid date")
		return
	}
	dailyList, err := h.trafficManager.DailyTotals(r.Context(), h.repo, date)
	if err != nil {
		writeError(w, http.StatusInternalServerError, "internal_error", err.Error())
		return
	}

	// 批量查询用户信息（username + note）
	userInfoCache := make(map[int64]*store.User)
	if h.userRepo != nil {
		for _, daily := range dailyList {
			if _, cached := userInfoCache[daily.UserID]; !cached {
				if u, err := h.userRepo.GetByID(r.Context(), daily.UserID); err == nil && u != nil {
					userInfoCache[daily.UserID] = u
				}
			}
		}
	}

	responses := make([]DailyTrafficResponse, 0, len(dailyList))
	for _, daily := range dailyList {
		resp := DailyTrafficResponse{
			UserID:          daily.UserID,
			Date:            date,
			UploadBytes:     daily.UploadBytes,
			DownloadBytes:   daily.DownloadBytes,
			TotalBytes:      daily.TotalBytes,
			ConnectionCount: daily.ConnectionCount,
			UpdatedAt:       daily.UpdatedAt.Format("2006-01-02T15:04:05Z"),
		}
		if u, ok := userInfoCache[daily.UserID]; ok {
			resp.Username = u.Username
			resp.Note = u.Note
		}
		responses = append(responses, resp)
	}

	sort.Slice(responses, func(i, j int) bool { return responses[i].UserID < responses[j].UserID })
	writeSuccess(w, map[string]interface{}{
		"date":            date,
		"count":           len(responses),
		"traffic":         responses,
		"persist_enabled": h.repo != nil,
	})
}

// handleGetTrafficByPeriod 按周期查询流量统计
func (h *SessionHandler) handleGetTrafficByPeriod(w http.ResponseWriter, r *http.Request) {
	userIDStr := r.URL.Query().Get("user_id")
	period := r.URL.Query().Get("period")
	limitStr := r.URL.Query().Get("limit")

	if userIDStr == "" || period == "" {
		writeError(w, http.StatusBadRequest, "invalid_request", "user_id and period are required")
		return
	}

	userID, err := strconv.ParseInt(userIDStr, 10, 64)
	if err != nil {
		writeError(w, http.StatusBadRequest, "invalid_request", "invalid user_id")
		return
	}

	limit := 0
	if limitStr != "" {
		limit, err = strconv.Atoi(limitStr)
		if err != nil {
			writeError(w, http.StatusBadRequest, "invalid_request", "invalid limit")
			return
		}
	}

	if h.repo == nil {
		writeSuccess(w, map[string]interface{}{
			"user_id":         userID,
			"period":          period,
			"count":           0,
			"traffic":         []DailyTrafficResponse{},
			"persist_enabled": false,
		})
		return
	}

	trafficList, err := h.repo.GetTrafficByPeriod(r.Context(), userID, period, limit)
	if err != nil {
		writeError(w, http.StatusInternalServerError, "internal_error", err.Error())
		return
	}

	var responses []DailyTrafficResponse
	for _, daily := range trafficList {
		responses = append(responses, DailyTrafficResponse{
			UserID:          daily.UserID,
			Date:            daily.Date,
			UploadBytes:     daily.UploadBytes,
			DownloadBytes:   daily.DownloadBytes,
			TotalBytes:      daily.TotalBytes,
			ConnectionCount: daily.ConnectionCount,
			UpdatedAt:       daily.UpdatedAt.Format("2006-01-02T15:04:05Z"),
		})
	}

	writeSuccess(w, map[string]interface{}{
		"user_id":         userID,
		"period":          period,
		"count":           len(responses),
		"traffic":         responses,
		"persist_enabled": true,
	})
}

// handleGetHistorySessions 获取历史会话列表
func (h *SessionHandler) handleGetHistorySessions(w http.ResponseWriter, r *http.Request) {
	// 获取查询参数
	userIDStr := r.URL.Query().Get("user_id")
	startDate := r.URL.Query().Get("start_date")
	endDate := r.URL.Query().Get("end_date")
	offsetStr := r.URL.Query().Get("offset")
	limitStr := r.URL.Query().Get("limit")

	var (
		userIDFilter int64
		filterByUser bool
		startTime    time.Time
		endTime      time.Time
		err          error
	)

	if userIDStr != "" {
		userIDFilter, err = strconv.ParseInt(userIDStr, 10, 64)
		if err != nil {
			writeError(w, http.StatusBadRequest, "invalid_request", "invalid user_id")
			return
		}
		filterByUser = true
	}

	if startDate != "" {
		startTime, err = time.Parse("2006-01-02", startDate)
		if err != nil {
			writeError(w, http.StatusBadRequest, "invalid_request", "invalid start_date")
			return
		}
	}

	if endDate != "" {
		endTime, err = time.Parse("2006-01-02", endDate)
		if err != nil {
			writeError(w, http.StatusBadRequest, "invalid_request", "invalid end_date")
			return
		}
		endTime = endTime.Add(24*time.Hour - time.Nanosecond)
	}

	offset := 0
	if offsetStr != "" {
		o, err := strconv.Atoi(offsetStr)
		if err != nil {
			writeError(w, http.StatusBadRequest, "invalid_request", "invalid offset")
			return
		}
		offset = o
	}

	limit := 0
	if limitStr != "" {
		l, err := strconv.Atoi(limitStr)
		if err != nil {
			writeError(w, http.StatusBadRequest, "invalid_request", "invalid limit")
			return
		}
		limit = l
	}

	history := h.sessionManager.GetHistorySessions()
	sessionList := make([]*store.Session, 0, len(history))
	for _, sess := range history {
		if filterByUser && sess.UserID != userIDFilter {
			continue
		}
		if !startTime.IsZero() && sess.StartedAt.Before(startTime) {
			continue
		}
		if !endTime.IsZero() && sess.StartedAt.After(endTime) {
			continue
		}
		sessionList = append(sessionList, sess)
	}

	if offset > 0 && offset < len(sessionList) {
		sessionList = sessionList[offset:]
	} else if offset >= len(sessionList) {
		sessionList = []*store.Session{}
	}

	if limit > 0 && limit < len(sessionList) {
		sessionList = sessionList[:limit]
	}

	var responses []HistorySessionResponse
	for _, sess := range sessionList {
		var endedAt *string
		if sess.EndedAt != nil {
			t := sess.EndedAt.Format("2006-01-02T15:04:05Z")
			endedAt = &t
		}
		responses = append(responses, HistorySessionResponse{
			ID:              sess.ID,
			UserID:          sess.UserID,
			Username:        sess.Username,
			Note:            sess.Note,
			ClientIP:        sess.ClientIP,
			StartedAt:       sess.StartedAt.Format("2006-01-02T15:04:05Z"),
			EndedAt:         endedAt,
			UploadBytes:     sess.UploadBytes,
			DownloadBytes:   sess.DownloadBytes,
			TotalBytes:      sess.UploadBytes + sess.DownloadBytes,
			ConnectionCount: sess.ConnectionCount,
			Status:          string(sess.Status),
		})
	}

	writeSuccess(w, map[string]interface{}{
		"count":    len(responses),
		"sessions": responses,
	})
}

// handleGetHistorySession 获取单个历史会话
func (h *SessionHandler) handleGetHistorySession(w http.ResponseWriter, r *http.Request) {
	// 从 URL 路径中提取 session_id
	sessionID := r.URL.Path[len("/sessions/history/"):]
	if sessionID == "" {
		writeError(w, http.StatusBadRequest, "invalid_request", "session_id is required")
		return
	}

	sess := h.findHistorySession(sessionID)
	if sess == nil {
		writeError(w, http.StatusNotFound, "not_found", "session not found")
		return
	}

	var endedAt *string
	if sess.EndedAt != nil {
		t := sess.EndedAt.Format("2006-01-02T15:04:05Z")
		endedAt = &t
	}

	response := HistorySessionResponse{
		ID:              sess.ID,
		UserID:          sess.UserID,
		Username:        sess.Username,
		Note:            sess.Note,
		ClientIP:        sess.ClientIP,
		StartedAt:       sess.StartedAt.Format("2006-01-02T15:04:05Z"),
		EndedAt:         endedAt,
		UploadBytes:     sess.UploadBytes,
		DownloadBytes:   sess.DownloadBytes,
		TotalBytes:      sess.UploadBytes + sess.DownloadBytes,
		ConnectionCount: sess.ConnectionCount,
		Status:          string(sess.Status),
	}

	writeSuccess(w, response)
}

func (h *SessionHandler) findHistorySession(sessionID string) *store.Session {
	for _, sess := range h.sessionManager.GetHistorySessions() {
		if sess.ID == sessionID {
			return sess
		}
	}
	return nil
}

// ServeHTTP 实现 http.Handler 接口
func (h *SessionHandler) ServeHTTP(w http.ResponseWriter, r *http.Request) {
	path := r.URL.Path

	switch path {
	case "/sessions":
		if r.Method == http.MethodGet {
			h.handleGetSessions(w, r)
		} else {
			writeError(w, http.StatusMethodNotAllowed, "method_not_allowed", "method not allowed")
		}
	case "/sessions/kick":
		if r.Method == http.MethodPost {
			h.handleKickUser(w, r)
		} else {
			writeError(w, http.StatusMethodNotAllowed, "method_not_allowed", "method not allowed")
		}
	case "/sessions/history":
		if r.Method == http.MethodGet {
			h.handleGetHistorySessions(w, r)
		} else {
			writeError(w, http.StatusMethodNotAllowed, "method_not_allowed", "method not allowed")
		}
	case "/online-users":
		if r.Method == http.MethodGet {
			h.handleGetOnlineUsers(w, r)
		} else {
			writeError(w, http.StatusMethodNotAllowed, "method_not_allowed", "method not allowed")
		}
	case "/traffic":
		if r.Method == http.MethodGet {
			h.handleGetTraffic(w, r)
		} else {
			writeError(w, http.StatusMethodNotAllowed, "method_not_allowed", "method not allowed")
		}
	case "/traffic/realtime":
		if r.Method == http.MethodGet {
			h.handleGetRealtimeTraffic(w, r)
		} else {
			writeError(w, http.StatusMethodNotAllowed, "method_not_allowed", "method not allowed")
		}
	case "/traffic/daily":
		if r.Method == http.MethodGet {
			h.handleGetDailyTraffic(w, r)
		} else {
			writeError(w, http.StatusMethodNotAllowed, "method_not_allowed", "method not allowed")
		}
	case "/traffic/period":
		if r.Method == http.MethodGet {
			h.handleGetTrafficByPeriod(w, r)
		} else {
			writeError(w, http.StatusMethodNotAllowed, "method_not_allowed", "method not allowed")
		}
	case "/stats":
		if r.Method == http.MethodGet {
			h.handleGetSessionStats(w, r)
		} else {
			writeError(w, http.StatusMethodNotAllowed, "method_not_allowed", "method not allowed")
		}
	default:
		if len(path) > len("/sessions/history/") && path[:len("/sessions/history/")] == "/sessions/history/" {
			if r.Method == http.MethodGet {
				h.handleGetHistorySession(w, r)
			} else {
				writeError(w, http.StatusMethodNotAllowed, "method_not_allowed", "method not allowed")
			}
		} else {
			writeError(w, http.StatusNotFound, "not_found", "endpoint not found")
		}
	}
}

// SessionResponse 活跃会话响应
type SessionResponse struct {
	ID              string  `json:"id"`
	UserID          int64   `json:"user_id"`
	Username        string  `json:"username"`
	Note            string  `json:"note"`
	RemoteAddr      string  `json:"remote_addr"`
	StartedAt       string  `json:"started_at"`
	LastSeen        string  `json:"last_seen"`
	Duration        float64 `json:"duration"`
	ActiveConns     int64   `json:"active_conns"`
	ConnectionCount int64   `json:"connection_count"`
}

// HistorySessionResponse 历史会话响应
type HistorySessionResponse struct {
	ID              string  `json:"id"`
	UserID          int64   `json:"user_id"`
	Username        string  `json:"username"`
	Note            string  `json:"note"`
	ClientIP        string  `json:"client_ip"`
	StartedAt       string  `json:"started_at"`
	EndedAt         *string `json:"ended_at,omitempty"`
	UploadBytes     int64   `json:"upload_bytes"`
	DownloadBytes   int64   `json:"download_bytes"`
	TotalBytes      int64   `json:"total_bytes"`
	ConnectionCount int64   `json:"connection_count"`
	Status          string  `json:"status"`
}

// OnlineUserResponse 在线用户响应
type OnlineUserResponse struct {
	UserID       int64   `json:"user_id"`
	Username     string  `json:"username"`
	SessionCount int     `json:"session_count"`
	FirstSeen    string  `json:"first_seen"`
	LastSeen     string  `json:"last_seen"`
	Duration     float64 `json:"duration"`
}

// TrafficResponse 流量响应
type TrafficResponse struct {
	UserID        int64   `json:"user_id,omitempty"`
	Username      string  `json:"username,omitempty"`
	Note          string  `json:"note,omitempty"`
	InboundBytes  int64   `json:"inbound_bytes"`
	OutboundBytes int64   `json:"outbound_bytes"`
	TotalBytes    int64   `json:"total_bytes"`
	InboundRate   float64 `json:"inbound_rate"`
	OutboundRate  float64 `json:"outbound_rate"`
	TotalRate     float64 `json:"total_rate"`
	StartTime     string  `json:"start_time,omitempty"`
	LastTime      string  `json:"last_time,omitempty"`
}

// DailyTrafficResponse 日流量响应
type DailyTrafficResponse struct {
	UserID          int64  `json:"user_id"`
	Username        string `json:"username,omitempty"`
	Note            string `json:"note,omitempty"`
	Date            string `json:"date,omitempty"`
	UploadBytes     int64  `json:"upload_bytes"`
	DownloadBytes   int64  `json:"download_bytes"`
	TotalBytes      int64  `json:"total_bytes"`
	ConnectionCount int64  `json:"connection_count"`
	UpdatedAt       string `json:"updated_at"`
}
