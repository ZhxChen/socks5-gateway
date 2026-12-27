package app

import (
	"context"
	"fmt"
	"log/slog"
	"os"
	"sync"
	"time"

	"socks5proxy/internal/adminapi"
	"socks5proxy/internal/audit"
	"socks5proxy/internal/auth"
	"socks5proxy/internal/config"
	"socks5proxy/internal/proxy"
	"socks5proxy/internal/session"
	"socks5proxy/internal/store"
	"socks5proxy/internal/traffic"
	"socks5proxy/internal/user"
)

type App struct {
	cfg            config.Config
	logger         *slog.Logger
	db             *store.DB
	admin          *adminapi.Server
	proxy          *proxy.Server
	authService    *auth.AuthService
	userService    *user.UserService
	sessionManager *session.SessionManager
	trafficManager *traffic.TrafficManager
	cleanup        *store.CleanupService
}

func NewFromFile(path string) (*App, error) {
	cfg, err := config.Load(path)
	if err != nil {
		return nil, err
	}
	return New(cfg)
}

func New(cfg config.Config) (*App, error) {
	logger := slog.New(slog.NewTextHandler(os.Stdout, nil))

	if err := adminapi.ValidateToken(cfg.Admin.Token); err != nil {
		return nil, err
	}

	// 初始化数据库
	db, err := store.Open(cfg.Database.DSN)
	if err != nil {
		return nil, fmt.Errorf("open database: %w", err)
	}

	// 运行数据库迁移
	migrator := store.NewMigrator(db)
	if err := migrator.Migrate(); err != nil {
		db.Close()
		return nil, fmt.Errorf("migrate database: %w", err)
	}

	// 初始化用户仓储
	userRepo := store.NewUserRepo(db)

	// 初始化审计服务，默认仅输出到 stdout
	var auditRepo *store.AuditRepo
	var auditSvc *audit.Service
	if cfg.Audit.PersistEnabled {
		auditRepo = store.NewAuditRepo(db)
		auditSvc = audit.NewService(auditRepo, logger)
	} else {
		auditSvc = audit.NewService(nil, logger)
	}

	// 初始化认证服务
	authService := auth.NewAuthService(userRepo, logger)
	authService.SetAuditService(auditSvc)

	// 初始化用户服务
	userService := user.NewUserService(userRepo, authService, logger)
	userService.SetAuditService(auditSvc)

	// 初始化会话仓储
	sessionRepo := store.NewSessionRepo(db)

	// 初始化会话管理器
	sessionManager := session.NewSessionManager(logger, sessionRepo)

	// 注入会话管理器为 IP 绑定检查器（防止同账号多终端共用）
	authService.SetSessionChecker(sessionManager)
	userService.Controller.Kicker = sessionManager
	authService.Policy = userService.Controller

	// 初始化流量仓储
	var trafficRepo store.TrafficRepository
	if cfg.Traffic.PersistEnabled {
		trafficRepo = store.NewTrafficRepo(db)
	}

	// 初始化流量管理器
	trafficManager := traffic.NewTrafficManager(
		logger,
		time.Duration(cfg.Traffic.FlushIntervalSeconds)*time.Second,
		cfg.Traffic.PersistEnabled,
	)
	if trafficRepo != nil {
		trafficManager.SetRepository(trafficRepo)
	}

	// 创建代理服务器（使用数据库认证）
	p, err := proxy.NewWithAuth(cfg.Proxy.Listen, logger, authService, sessionManager, trafficManager, userService.Controller)
	if err != nil {
		db.Close()
		return nil, fmt.Errorf("init proxy server: %w", err)
	}

	// 创建管理 API 服务器
	a := adminapi.New(cfg.Admin.Listen, cfg.Admin.Token, logger)
	a.SetupWithServices(userService, sessionManager, trafficManager, auditSvc, auditRepo, trafficRepo, sessionRepo, userRepo)

	return &App{
		cfg:            cfg,
		logger:         logger,
		db:             db,
		admin:          a,
		proxy:          p,
		authService:    authService,
		userService:    userService,
		sessionManager: sessionManager,
		trafficManager: trafficManager,
		cleanup:        store.NewCleanupService(db, logger),
	}, nil
}

func (a *App) Run(ctx context.Context) error {
	runCtx, cancel := context.WithCancel(ctx)
	defer cancel()

	errCh := make(chan error, 2)
	var wg sync.WaitGroup
	wg.Add(1)
	go func() { defer wg.Done(); a.userService.Controller.Run(runCtx) }()

	wg.Add(1)
	go func() {
		defer wg.Done()
		if err := a.admin.Start(); err != nil {
			errCh <- fmt.Errorf("admin server: %w", err)
		}
	}()

	wg.Add(1)
	go func() {
		defer wg.Done()
		if err := a.proxy.Start(runCtx); err != nil {
			errCh <- fmt.Errorf("proxy server: %w", err)
		}
	}()

	wg.Add(1)
	go func() {
		defer wg.Done()
		a.cleanup.Run(runCtx)
	}()

	select {
	case <-ctx.Done():
		a.logger.Info("shutdown signal received")
	case err := <-errCh:
		cancel()
		a.logger.Error("service error", "error", err)
	}

	if err := a.admin.Shutdown(context.Background()); err != nil {
		a.logger.Error("admin shutdown failed", "error", err)
	}
	if err := a.proxy.Shutdown(); err != nil {
		a.logger.Error("proxy shutdown failed", "error", err)
	}

	wg.Wait()
	return a.Close()
}

func (a *App) Close() error {
	if a.userService != nil {
		a.userService.Controller.Shutdown()
	}
	if a.sessionManager != nil {
		a.sessionManager.Close()
	}
	if a.trafficManager != nil {
		a.trafficManager.Close()
	}
	if a.db != nil {
		return a.db.Close()
	}
	return nil
}
