package adminapi

import (
	"errors"
	"net/http"
	"strings"
)

var ErrAdminTokenRequired = errors.New("admin token is required")

func ValidateToken(token string) error {
	if strings.TrimSpace(token) == "" {
		return ErrAdminTokenRequired
	}
	return nil
}

func authMiddleware(token string, next http.Handler) http.Handler {
	token = strings.TrimSpace(token)
	if err := ValidateToken(token); err != nil {
		return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			writeError(w, http.StatusUnauthorized, "unauthorized", "unauthorized")
		})
	}

	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		value := strings.TrimSpace(r.Header.Get("Authorization"))
		if value != "Bearer "+token {
			writeError(w, http.StatusUnauthorized, "unauthorized", "unauthorized")
			return
		}
		next.ServeHTTP(w, r)
	})
}

// TokenAuthMiddleware 返回一个 Token 鉴权中间件（柯里化）
func TokenAuthMiddleware(token string) func(http.Handler) http.Handler {
	return func(next http.Handler) http.Handler {
		return authMiddleware(token, next)
	}
}

// CORSMiddleware 添加 CORS 响应头
func CORSMiddleware(next http.Handler) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Access-Control-Allow-Origin", "*")
		w.Header().Set("Access-Control-Allow-Methods", "GET, POST, PATCH, DELETE, OPTIONS")
		w.Header().Set("Access-Control-Allow-Headers", "Authorization, Content-Type")
		if r.Method == http.MethodOptions {
			w.WriteHeader(http.StatusNoContent)
			return
		}
		next.ServeHTTP(w, r)
	})
}
