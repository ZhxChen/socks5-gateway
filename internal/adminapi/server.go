package adminapi

import (
	"context"
	"encoding/json"
	"errors"
	"log/slog"
	"net/http"

	"socks5proxy/internal/audit"
	"socks5proxy/internal/session"
	"socks5proxy/internal/store"
	"socks5proxy/internal/traffic"
	"socks5proxy/internal/user"
	"socks5proxy/web"
)

// Server 管理 API 服务器
type Server struct {
	listenAddr string
	token      string
	logger     *slog.Logger
	server     *http.Server
	mux        *http.ServeMux
	webFS      http.FileSystem
}

// New 创建管理 API 服务器
func New(listenAddr, token string, logger *slog.Logger) *Server {
	return &Server{
		listenAddr: listenAddr,
		token:      token,
		logger:     logger,
		mux:        http.NewServeMux(),
	}
}

// SetupWithServices 注入服务并挂载路由
func (s *Server) SetupWithServices(
	userService *user.UserService,
	sessionManager *session.SessionManager,
	trafficManager *traffic.TrafficManager,
	auditSvc *audit.Service,
	auditRepo *store.AuditRepo,
	trafficRepo store.TrafficRepository,
	sessionRepo store.SessionRepository,
	userRepo store.UserRepository,
) {
	apiMux := http.NewServeMux()
	if userService != nil && userRepo != nil {
		clients := &clientAPI{users: userService, repo: userRepo, traffic: trafficManager, sessions: sessionManager, logger: s.logger, tokens: make(map[string]clientSession), attempts: make(map[string]attemptWindow)}
		if auditRepo != nil {
			clients.auditRepo = auditRepo
		}
		userService.RevokeClientTokens = clients.revoke
		s.mux.Handle("/api/client/v1/", http.StripPrefix("/api/client/v1", clients.routes()))
	}

	// 实例化 handlers
	userHandler := NewUserHandler(userService, s.logger)
	batchHandler := NewBatchHandler(userService, s.logger)
	sessionHandler := NewSessionHandler(sessionManager, trafficManager, trafficRepo, sessionRepo, userRepo, auditSvc, s.logger)
	if userService != nil && userService.Controller != nil {
		sessionHandler.liveControls = userService.Controller.LiveControls
	}
	auditHandler := NewAuditHandler(auditSvc, userRepo, s.logger)
	if auditRepo != nil {
		auditHandler.SetRepository(auditRepo)
	}

	// 注册用户路由
	userHandler.RegisterRoutes(apiMux) // 绑定精确的 /users
	apiMux.HandleFunc("/users/", func(w http.ResponseWriter, r *http.Request) {
		// 绑定 /users/ 子路径
		userHandler.handleUserDetail(w, r)
	})

	apiMux.HandleFunc("/time-window-templates", userHandler.templates)
	apiMux.HandleFunc("/time-window-templates/", userHandler.templates)

	// 批量操作路由
	apiMux.Handle("/batch/users/", http.StripPrefix("/batch", batchHandler))

	// 会话和流量路由
	apiMux.Handle("/sessions", sessionHandler)
	apiMux.Handle("/sessions/kick", sessionHandler)
	apiMux.Handle("/sessions/history", sessionHandler)
	apiMux.Handle("/sessions/history/", sessionHandler)
	apiMux.Handle("/online-users", sessionHandler)
	apiMux.Handle("/traffic", sessionHandler)
	apiMux.Handle("/traffic/realtime", sessionHandler)
	apiMux.Handle("/traffic/daily", sessionHandler)
	apiMux.Handle("/traffic/period", sessionHandler)
	apiMux.Handle("/stats", sessionHandler)

	// 审计路由
	apiMux.Handle("/audit-logs", auditHandler)

	// Healthz (不经过鉴权)
	s.mux.HandleFunc("/healthz", func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "application/json")
		json.NewEncoder(w).Encode(map[string]string{"status": "ok"})
	})

	// /api/v1 挂载，并应用 Token 中间件
	s.mux.Handle("/api/v1/", http.StripPrefix("/api/v1", CORSMiddleware(TokenAuthMiddleware(s.token)(apiMux))))

	// 挂载前端静态文件（SPA fallback）
	webFS := web.GetFileSystem()
	s.mux.Handle("/", web.SPAHandler(webFS))

	s.server = &http.Server{
		Addr:    s.listenAddr,
		Handler: s.mux,
	}
}

// Start 启动 HTTP 服务器
func (s *Server) Start() error {
	if s.server == nil {
		return errors.New("server not initialized")
	}
	if err := ValidateToken(s.token); err != nil {
		return err
	}
	s.logger.Info("starting admin api server", "addr", s.listenAddr)
	if err := s.server.ListenAndServe(); err != nil && err != http.ErrServerClosed {
		return err
	}
	return nil
}

// Shutdown 安全关闭服务器
func (s *Server) Shutdown(ctx context.Context) error {
	if s.server == nil {
		return nil
	}
	s.logger.Info("shutting down admin api server")
	return s.server.Shutdown(ctx)
}
