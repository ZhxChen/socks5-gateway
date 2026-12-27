package adminapi

import (
	"encoding/json"
	"net/http"

	"socks5proxy/internal/store"
	"socks5proxy/internal/user"
)

const maxJSONBodyBytes int64 = 1 << 20

// ErrorResponse 错误响应
type ErrorResponse struct {
	Error ErrorDetail `json:"error"`
}

// ErrorDetail 错误详情
type ErrorDetail struct {
	Code    string `json:"code"`
	Message string `json:"message"`
}

// Response 通用响应
type Response struct {
	Data interface{} `json:"data,omitempty"`
}

// PaginationRequest 分页请求参数
type PaginationRequest struct {
	Page     int    `json:"page"`
	PageSize int    `json:"page_size"`
	Keyword  string `json:"keyword"`
	Status   string `json:"status"`
}

// PaginationResponse 分页响应
type PaginationResponse struct {
	Total   int64       `json:"total"`
	Page    int         `json:"page"`
	PerPage int         `json:"per_page"`
	Data    interface{} `json:"data"`
}

// 用户相关请求和响应
type CreateUserRequest struct {
	Controls user.Patch `json:"controls"`
	Username string     `json:"username" binding:"required"`
	Password string     `json:"password" binding:"required"`
	Note     string     `json:"note"`
}

type UpdateUserRequest struct {
	Controls user.Patch `json:"controls"`
	Username *string    `json:"username"`
	Password *string    `json:"password"`
	Note     *string    `json:"note"`
}

type UserResponse struct {
	store.Controls
	ID        int64  `json:"id"`
	Username  string `json:"username"`
	Status    string `json:"status"`
	Note      string `json:"note"`
	CreatedAt string `json:"created_at"`
	UpdatedAt string `json:"updated_at"`
}

// 批量操作请求
type BatchUserIDsRequest struct {
	UserIDs []int64 `json:"user_ids" binding:"required"`
}

// CSV 导入请求
type ImportUsersRequest struct {
	CSV string `json:"csv" binding:"required"`
}

// 工具函数
func writeJSON(w http.ResponseWriter, code int, data interface{}) {
	w.Header().Set("Content-Type", "application/json")
	w.WriteHeader(code)
	json.NewEncoder(w).Encode(data)
}

func decodeJSONBody(w http.ResponseWriter, r *http.Request, dst interface{}) error {
	r.Body = http.MaxBytesReader(w, r.Body, maxJSONBodyBytes)
	return json.NewDecoder(r.Body).Decode(dst)
}

func writeError(w http.ResponseWriter, code int, errCode, errMsg string) {
	writeJSON(w, code, ErrorResponse{
		Error: ErrorDetail{
			Code:    errCode,
			Message: errMsg,
		},
	})
}

func writeSuccess(w http.ResponseWriter, data interface{}) {
	writeJSON(w, http.StatusOK, Response{Data: data})
}

func writeCreated(w http.ResponseWriter, data interface{}) {
	writeJSON(w, http.StatusCreated, Response{Data: data})
}

func writeNoContent(w http.ResponseWriter) {
	w.WriteHeader(http.StatusNoContent)
}
