package adminapi

import (
	"context"
	"log/slog"
	"net/http"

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
	if err := decodeJSONBody(w, r, &req); err != nil {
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
	if err := decodeJSONBody(w, r, &req); err != nil {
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
	if err := decodeJSONBody(w, r, &req); err != nil {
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

// ServeHTTP 实现 http.Handler 接口
func (h *BatchHandler) ServeHTTP(w http.ResponseWriter, r *http.Request) {
	path := r.URL.Path

	// 支持两种路径格式：
	// /batch/users/xxx 或 /users/xxx
	switch path {
	case "/users/controls", "/batch/users/controls":
		h.controls(w, r)
	case "/users/import-template", "/batch/users/import-template":
		importTemplate(w, r)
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
