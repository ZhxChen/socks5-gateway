package adminapi

import (
	"context"
	"encoding/json"
	"log/slog"
	"net/http"
	"strings"

	"socks5proxy/internal/user"
)

// BatchHandler 批量操作处理器
type BatchHandler struct {
	userService *user.UserService
	logger      *slog.Logger
}

// NewBatchHandler 创建批量操作处理器
func NewBatchHandler(userService *user.UserService, logger *slog.Logger) *BatchHandler {
	return &BatchHandler{
		userService: userService,
		logger:      logger,
	}
}

// handleBatchEnable 批量启用用户
func (h *BatchHandler) handleBatchEnable(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodPost {
		writeError(w, http.StatusMethodNotAllowed, "method_not_allowed", "method not allowed")
		return
	}

	var req BatchUserIDsRequest
	if err := json.NewDecoder(r.Body).Decode(&req); err != nil {
		writeError(w, http.StatusBadRequest, "invalid_request", "invalid request body")
		return
	}

	if len(req.UserIDs) == 0 {
		writeError(w, http.StatusBadRequest, "invalid_request", "user_ids is required")
		return
	}

	if err := h.userService.BatchEnableUsers(context.Background(), req.UserIDs); err != nil {
		writeError(w, http.StatusInternalServerError, "internal_error", err.Error())
		return
	}

	writeSuccess(w, map[string]interface{}{
		"message": "users enabled",
		"count":   len(req.UserIDs),
	})
}

// handleBatchDisable 批量禁用用户
func (h *BatchHandler) handleBatchDisable(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodPost {
		writeError(w, http.StatusMethodNotAllowed, "method_not_allowed", "method not allowed")
		return
	}

	var req BatchUserIDsRequest
	if err := json.NewDecoder(r.Body).Decode(&req); err != nil {
		writeError(w, http.StatusBadRequest, "invalid_request", "invalid request body")
		return
	}

	if len(req.UserIDs) == 0 {
		writeError(w, http.StatusBadRequest, "invalid_request", "user_ids is required")
		return
	}

	if err := h.userService.BatchDisableUsers(context.Background(), req.UserIDs); err != nil {
		writeError(w, http.StatusInternalServerError, "internal_error", err.Error())
		return
	}

	writeSuccess(w, map[string]interface{}{
		"message": "users disabled",
		"count":   len(req.UserIDs),
	})
}

// handleBatchDelete 批量删除用户
func (h *BatchHandler) handleBatchDelete(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodPost {
		writeError(w, http.StatusMethodNotAllowed, "method_not_allowed", "method not allowed")
		return
	}

	var req BatchUserIDsRequest
	if err := json.NewDecoder(r.Body).Decode(&req); err != nil {
		writeError(w, http.StatusBadRequest, "invalid_request", "invalid request body")
		return
	}

	if len(req.UserIDs) == 0 {
		writeError(w, http.StatusBadRequest, "invalid_request", "user_ids is required")
		return
	}

	if err := h.userService.BatchDeleteUsers(context.Background(), req.UserIDs); err != nil {
		writeError(w, http.StatusInternalServerError, "internal_error", err.Error())
		return
	}

	writeSuccess(w, map[string]interface{}{
		"message": "users deleted",
		"count":   len(req.UserIDs),
	})
}

// handleBatchImport 批量导入用户
func (h *BatchHandler) handleBatchImport(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodPost {
		writeError(w, http.StatusMethodNotAllowed, "method_not_allowed", "method not allowed")
		return
	}

	var req ImportUsersRequest
	if err := json.NewDecoder(r.Body).Decode(&req); err != nil {
		writeError(w, http.StatusBadRequest, "invalid_request", "invalid request body")
		return
	}

	if req.CSV == "" {
		writeError(w, http.StatusBadRequest, "invalid_request", "csv is required")
		return
	}

	// 解析 CSV
	users, err := parseCSV(req.CSV)
	if err != nil {
		writeError(w, http.StatusBadRequest, "invalid_csv", err.Error())
		return
	}

	if len(users) == 0 {
		writeError(w, http.StatusBadRequest, "invalid_csv", "no valid users found in CSV")
		return
	}

	// 批量创建用户
	result := h.userService.BatchCreateUsers(context.Background(), users)

	writeSuccess(w, map[string]interface{}{
		"message":        "import completed",
		"success":        len(result.Success),
		"failed":         len(result.Failed),
		"warnings":       len(result.Warnings),
		"failed_details": result.Failed,
	})
}

// parseCSV 解析 CSV 格式的用户数据
// 支持两种格式：
// 1. username,password,note (标准格式)
// 2. username,password (note 为空)
func parseCSV(csvContent string) ([]user.BatchUser, error) {
	users := make([]user.BatchUser, 0)
	lines := strings.Split(csvContent, "\n")

	for i, line := range lines {
		line = strings.TrimSpace(line)
		if line == "" {
			continue
		}

		// 跳过可能的标题行
		if i == 0 && (strings.HasPrefix(strings.ToLower(line), "username") ||
			strings.HasPrefix(strings.ToLower(line), "user")) {
			continue
		}

		fields := strings.Split(line, ",")
		if len(fields) < 2 {
			continue
		}

		username := strings.TrimSpace(fields[0])
		password := strings.TrimSpace(fields[1])
		note := ""
		if len(fields) > 2 {
			note = strings.TrimSpace(strings.Join(fields[2:], ","))
		}

		if username != "" && password != "" {
			users = append(users, user.BatchUser{
				Username: username,
				Password: password,
				Note:     note,
			})
		}
	}

	return users, nil
}

// ServeHTTP 实现 http.Handler 接口
func (h *BatchHandler) ServeHTTP(w http.ResponseWriter, r *http.Request) {
	path := r.URL.Path

	// 支持两种路径格式：
	// /batch/users/xxx 或 /users/xxx
	switch path {
	case "/users/enable", "/batch/users/enable":
		h.handleBatchEnable(w, r)
	case "/users/disable", "/batch/users/disable":
		h.handleBatchDisable(w, r)
	case "/users/delete", "/batch/users/delete":
		h.handleBatchDelete(w, r)
	case "/users/import", "/batch/users/import":
		h.handleBatchImport(w, r)
	default:
		writeError(w, http.StatusNotFound, "not_found", "endpoint not found")
	}
}
