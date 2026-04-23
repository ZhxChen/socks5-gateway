package adminapi

import (
	"context"
	"log/slog"
	"net/http"
	"strconv"
	"strings"

	"socks5proxy/internal/audit"
	"socks5proxy/internal/store"
)

// AuditHandler 审计日志处理器
type AuditHandler struct {
	auditSvc *audit.Service
	repo     store.AuditRepository
	userRepo store.UserRepository
	logger   *slog.Logger
}

// NewAuditHandler 创建审计日志处理器
func NewAuditHandler(auditSvc *audit.Service, userRepo store.UserRepository, logger *slog.Logger) *AuditHandler {
	return &AuditHandler{
		auditSvc: auditSvc,
		userRepo: userRepo,
		logger:   logger,
	}
}

// SetRepository 设置审计仓储
func (h *AuditHandler) SetRepository(repo *store.AuditRepo) {
	h.repo = repo
}

// handleListAuditLogs 列出审计日志
func (h *AuditHandler) handleListAuditLogs(w http.ResponseWriter, r *http.Request) {
	if h.repo == nil {
		writeSuccess(w, map[string]interface{}{
			"total":           0,
			"count":           0,
			"logs":            []AuditLogResponse{},
			"persist_enabled": false,
		})
		return
	}

	// 解析查询参数
	query := r.URL.Query()

	filter := &store.AuditFilter{
		Actor:      query.Get("actor"),
		Action:     query.Get("action"),
		TargetType: query.Get("target_type"),
		StartDate:  query.Get("start_date"),
		EndDate:    query.Get("end_date"),
	}

	// 分页参数
	if pageStr := query.Get("page"); pageStr != "" {
		if page, err := strconv.Atoi(pageStr); err == nil && page > 0 {
			filter.Page = page
		}
	}

	if limitStr := query.Get("limit"); limitStr != "" {
		if limit, err := strconv.Atoi(limitStr); err == nil && limit > 0 {
			filter.Limit = limit
		}
	}

	// 查询审计日志
	logs, logTotal, err := h.repo.List(r.Context(), filter)
	if err != nil {
		h.logger.Error("failed to list audit logs", "error", err)
		writeError(w, http.StatusInternalServerError, "internal_error", "failed to list audit logs")
		return
	}

	// 转换为响应格式
	userIDCache := make(map[int64]*store.User)
	usernameCache := make(map[string]*store.User)
	var responseLogs []AuditLogResponse
	for _, log := range logs {
		username, note := h.resolveUserInfo(r.Context(), log, userIDCache, usernameCache)
		responseLogs = append(responseLogs, AuditLogResponse{
			ID:         log.ID,
			Actor:      log.Actor,
			Action:     log.Action,
			TargetType: log.TargetType,
			TargetID:   log.TargetID,
			Username:   username,
			Note:       note,
			Detail:     log.Detail,
			CreatedAt:  log.CreatedAt.Format("2006-01-02T15:04:05Z"),
		})
	}

	writeSuccess(w, map[string]interface{}{
		"total":           logTotal,
		"count":           len(responseLogs),
		"logs":            responseLogs,
		"persist_enabled": true,
	})
}

// AuditLogResponse 审计日志响应
type AuditLogResponse struct {
	ID         int64  `json:"id"`
	Actor      string `json:"actor"`
	Action     string `json:"action"`
	TargetType string `json:"target_type"`
	TargetID   string `json:"target_id"`
	Username   string `json:"username"`
	Note       string `json:"note"`
	Detail     string `json:"detail"`
	CreatedAt  string `json:"created_at"`
}

func (h *AuditHandler) resolveUserInfo(ctx context.Context, log *store.AuditLog, userIDCache map[int64]*store.User, usernameCache map[string]*store.User) (string, string) {
	detailFields := parseAuditDetail(log.Detail)

	if username := detailFields["username"]; username != "" {
		if u := h.getUserByUsername(ctx, username, usernameCache); u != nil {
			return u.Username, u.Note
		}
		return username, ""
	}

	if userIDStr := detailFields["user_id"]; userIDStr != "" {
		if userID, err := strconv.ParseInt(userIDStr, 10, 64); err == nil {
			if u := h.getUserByID(ctx, userID, userIDCache); u != nil {
				return u.Username, u.Note
			}
		}
	}

	if log.TargetType != store.TargetTypeUser {
		return "", ""
	}

	if userID, err := strconv.ParseInt(log.TargetID, 10, 64); err == nil {
		if u := h.getUserByID(ctx, userID, userIDCache); u != nil {
			return u.Username, u.Note
		}
		return "", ""
	}

	if log.TargetID == "" || log.TargetID == "batch" || log.TargetID == "system" {
		return "", ""
	}

	if u := h.getUserByUsername(ctx, log.TargetID, usernameCache); u != nil {
		return u.Username, u.Note
	}

	return log.TargetID, ""
}

func (h *AuditHandler) getUserByID(ctx context.Context, userID int64, cache map[int64]*store.User) *store.User {
	if h.userRepo == nil {
		return nil
	}
	if u, ok := cache[userID]; ok {
		return u
	}
	u, err := h.userRepo.GetByID(ctx, userID)
	if err != nil {
		cache[userID] = nil
		return nil
	}
	cache[userID] = u
	return u
}

func (h *AuditHandler) getUserByUsername(ctx context.Context, username string, cache map[string]*store.User) *store.User {
	if h.userRepo == nil || username == "" {
		return nil
	}
	if u, ok := cache[username]; ok {
		return u
	}
	u, err := h.userRepo.GetByUsername(ctx, username)
	if err != nil {
		cache[username] = nil
		return nil
	}
	cache[username] = u
	return u
}

func parseAuditDetail(detail string) map[string]string {
	fields := make(map[string]string)
	if detail == "" {
		return fields
	}

	for _, part := range strings.Split(detail, ",") {
		key, value, ok := strings.Cut(strings.TrimSpace(part), "=")
		if !ok {
			continue
		}
		key = strings.TrimSpace(key)
		value = strings.TrimSpace(value)
		if key != "" {
			fields[key] = value
		}
	}

	return fields
}

// ServeHTTP 实现 http.Handler 接口
func (h *AuditHandler) ServeHTTP(w http.ResponseWriter, r *http.Request) {
	path := r.URL.Path

	switch path {
	case "/audit-logs":
		if r.Method == http.MethodGet {
			h.handleListAuditLogs(w, r)
		} else {
			writeError(w, http.StatusMethodNotAllowed, "method_not_allowed", "method not allowed")
		}
	default:
		writeError(w, http.StatusNotFound, "not_found", "endpoint not found")
	}
}
