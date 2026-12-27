package adminapi

import (
	"context"
	"errors"
	"log/slog"
	"net/http"
	"strconv"
	"strings"

	"socks5proxy/internal/user"
)

// UserHandler 用户处理器
type UserHandler struct {
	userService *user.UserService
	logger      *slog.Logger
}

// NewUserHandler 创建用户处理器
func NewUserHandler(userService *user.UserService, logger *slog.Logger) *UserHandler {
	return &UserHandler{
		userService: userService,
		logger:      logger,
	}
}

// handleCreateUser 创建用户
func (h *UserHandler) handleCreateUser(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodPost {
		writeError(w, http.StatusMethodNotAllowed, "method_not_allowed", "method not allowed")
		return
	}

	var req CreateUserRequest
	if err := decodeJSONBody(w, r, &req); err != nil {
		writeError(w, http.StatusBadRequest, "invalid_request", "invalid request body")
		return
	}

	u, err := h.userService.CreateControlled(r.Context(), req.Username, req.Password, req.Note, req.Controls)
	if err != nil {
		h.handleError(w, err)
		return
	}

	writeCreated(w, UserResponse{
		Controls:  u.Controls,
		ID:        u.ID,
		Username:  u.Username,
		Status:    u.Status,
		Note:      u.Note,
		CreatedAt: u.CreatedAt.Format("2006-01-02T15:04:05Z"),
		UpdatedAt: u.UpdatedAt.Format("2006-01-02T15:04:05Z"),
	})
}

// handleGetUser 获取单个用户
func (h *UserHandler) handleGetUser(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodGet {
		writeError(w, http.StatusMethodNotAllowed, "method_not_allowed", "method not allowed")
		return
	}

	idStr := strings.TrimPrefix(r.URL.Path, "/users/")
	id, err := strconv.ParseInt(idStr, 10, 64)
	if err != nil {
		writeError(w, http.StatusBadRequest, "invalid_request", "invalid user id")
		return
	}

	u, err := h.userService.GetUser(context.Background(), id)
	if err != nil {
		h.handleError(w, err)
		return
	}

	writeSuccess(w, UserResponse{
		Controls:  u.Controls,
		ID:        u.ID,
		Username:  u.Username,
		Status:    u.Status,
		Note:      u.Note,
		CreatedAt: u.CreatedAt.Format("2006-01-02T15:04:05Z"),
		UpdatedAt: u.UpdatedAt.Format("2006-01-02T15:04:05Z"),
	})
}

// handleListUsers 列出用户
func (h *UserHandler) handleListUsers(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodGet {
		writeError(w, http.StatusMethodNotAllowed, "method_not_allowed", "method not allowed")
		return
	}

	// 解析查询参数
	page := 1
	pageSize := 20
	status := ""
	keyword := ""

	if pageStr := r.URL.Query().Get("page"); pageStr != "" {
		if p, err := strconv.Atoi(pageStr); err == nil && p > 0 {
			page = p
		}
	}
	if pageSizeStr := r.URL.Query().Get("page_size"); pageSizeStr != "" {
		if ps, err := strconv.Atoi(pageSizeStr); err == nil && ps > 0 && ps <= 100 {
			pageSize = ps
		}
	}
	status = r.URL.Query().Get("status")
	keyword = r.URL.Query().Get("keyword")

	users, total, err := h.userService.ListUsers(context.Background(), page, pageSize, status, keyword)
	if err != nil {
		writeError(w, http.StatusInternalServerError, "internal_error", err.Error())
		return
	}

	var userResponses []UserResponse
	for _, u := range users {
		userResponses = append(userResponses, UserResponse{
			Controls:  u.Controls,
			ID:        u.ID,
			Username:  u.Username,
			Status:    u.Status,
			Note:      u.Note,
			CreatedAt: u.CreatedAt.Format("2006-01-02T15:04:05Z"),
			UpdatedAt: u.UpdatedAt.Format("2006-01-02T15:04:05Z"),
		})
	}

	writeSuccess(w, PaginationResponse{
		Total:   total,
		Page:    page,
		PerPage: pageSize,
		Data:    userResponses,
	})
}

// handleUpdateUser 更新用户
func (h *UserHandler) handleUpdateUser(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodPatch && r.Method != http.MethodPut {
		writeError(w, http.StatusMethodNotAllowed, "method_not_allowed", "method not allowed")
		return
	}

	idStr := strings.TrimPrefix(r.URL.Path, "/users/")
	id, err := strconv.ParseInt(idStr, 10, 64)
	if err != nil {
		writeError(w, http.StatusBadRequest, "invalid_request", "invalid user id")
		return
	}

	var req UpdateUserRequest
	if err := decodeJSONBody(w, r, &req); err != nil {
		writeError(w, http.StatusBadRequest, "invalid_request", "invalid request body")
		return
	}

	var username, password *string
	if req.Username != nil {
		username = req.Username
	}
	if req.Password != nil {
		password = req.Password
	}

	u, err := h.userService.UpdateUser(context.Background(), id, username, password, req.Note, req.Controls)
	if err != nil {
		h.handleError(w, err)
		return
	}

	writeSuccess(w, UserResponse{
		Controls:  u.Controls,
		ID:        u.ID,
		Username:  u.Username,
		Status:    u.Status,
		Note:      u.Note,
		CreatedAt: u.CreatedAt.Format("2006-01-02T15:04:05Z"),
		UpdatedAt: u.UpdatedAt.Format("2006-01-02T15:04:05Z"),
	})
}

// handleDeleteUser 删除用户
func (h *UserHandler) handleDeleteUser(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodDelete {
		writeError(w, http.StatusMethodNotAllowed, "method_not_allowed", "method not allowed")
		return
	}

	idStr := strings.TrimPrefix(r.URL.Path, "/users/")
	id, err := strconv.ParseInt(idStr, 10, 64)
	if err != nil {
		writeError(w, http.StatusBadRequest, "invalid_request", "invalid user id")
		return
	}

	if err := h.userService.DeleteUser(context.Background(), id); err != nil {
		h.handleError(w, err)
		return
	}

	writeNoContent(w)
}

// handleEnableUser 启用用户
func (h *UserHandler) handleEnableUser(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodPost {
		writeError(w, http.StatusMethodNotAllowed, "method_not_allowed", "method not allowed")
		return
	}

	idStr := strings.TrimPrefix(strings.TrimSuffix(r.URL.Path, "/enable"), "/users/")
	id, err := strconv.ParseInt(idStr, 10, 64)
	if err != nil {
		writeError(w, http.StatusBadRequest, "invalid_request", "invalid user id")
		return
	}

	if err := h.userService.EnableUser(context.Background(), id); err != nil {
		h.handleError(w, err)
		return
	}

	writeNoContent(w)
}

// handleDisableUser 禁用用户
func (h *UserHandler) handleDisableUser(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodPost {
		writeError(w, http.StatusMethodNotAllowed, "method_not_allowed", "method not allowed")
		return
	}

	idStr := strings.TrimPrefix(strings.TrimSuffix(r.URL.Path, "/disable"), "/users/")
	id, err := strconv.ParseInt(idStr, 10, 64)
	if err != nil {
		writeError(w, http.StatusBadRequest, "invalid_request", "invalid user id")
		return
	}

	if err := h.userService.DisableUser(context.Background(), id); err != nil {
		h.handleError(w, err)
		return
	}

	writeNoContent(w)
}

// handleError 处理错误
func (h *UserHandler) handleError(w http.ResponseWriter, err error) {
	if errors.Is(err, user.ErrControls) {
		writeError(w, 400, "invalid_controls", err.Error())
		return
	}
	switch err {
	case user.ErrUsernameRequired:
		writeError(w, http.StatusBadRequest, "invalid_request", "username is required")
	case user.ErrPasswordRequired:
		writeError(w, http.StatusBadRequest, "invalid_request", "password is required")
	case user.ErrUsernameInvalid:
		writeError(w, http.StatusBadRequest, "invalid_request", "username contains invalid characters")
	case user.ErrUsernameTooLong:
		writeError(w, http.StatusBadRequest, "invalid_request", "username is too long")
	case user.ErrPasswordTooLong:
		writeError(w, http.StatusBadRequest, "invalid_request", "password is too long")
	case user.ErrUserExists:
		writeError(w, http.StatusConflict, "username_conflict", "user already exists")
	case user.ErrUserNotFound:
		writeError(w, http.StatusNotFound, "user_not_found", "user not found")
	default:
		h.logger.Error("unexpected error", "error", err)
		writeError(w, http.StatusInternalServerError, "internal_error", "internal server error")
	}
}

// RegisterRoutes 注册用户路由
func (h *UserHandler) RegisterRoutes(mux *http.ServeMux) {
	mux.HandleFunc("/users", func(w http.ResponseWriter, r *http.Request) {
		// 精确匹配 /users
		if r.URL.Path == "/users" {
			if r.Method == http.MethodPost {
				h.handleCreateUser(w, r)
			} else if r.Method == http.MethodGet {
				h.handleListUsers(w, r)
			} else {
				writeError(w, http.StatusMethodNotAllowed, "method_not_allowed", "method not allowed")
			}
		} else {
			// /users/ 开头但不是精确 /users，处理用户详情
			h.handleUserDetail(w, r)
		}
	})
}

// handleUserDetail 处理用户详情相关操作
func (h *UserHandler) handleUserDetail(w http.ResponseWriter, r *http.Request) {
	path := r.URL.Path

	if strings.HasSuffix(path, "/enable") {
		h.handleEnableUser(w, r)
	} else if strings.HasSuffix(path, "/disable") {
		h.handleDisableUser(w, r)
	} else if r.Method == http.MethodGet {
		h.handleGetUser(w, r)
	} else if r.Method == http.MethodPatch || r.Method == http.MethodPut {
		h.handleUpdateUser(w, r)
	} else if r.Method == http.MethodDelete {
		h.handleDeleteUser(w, r)
	} else {
		writeError(w, http.StatusMethodNotAllowed, "method_not_allowed", "method not allowed")
	}
}
