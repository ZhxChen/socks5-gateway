package proxy

import (
	"context"
	"fmt"
	"io"
	"log/slog"
	"net"
	"time"

	"github.com/things-go/go-socks5"
	"github.com/things-go/go-socks5/statute"

	"socks5proxy/internal/auth"
	"socks5proxy/internal/session"
	"socks5proxy/internal/traffic"
	"socks5proxy/internal/user"
)

// 类型化 context key，避免字符串碰撞
type userIDKey struct{}
type sessionIDKey struct{}
type usernameKey struct{}
type userNoteKey struct{}
type remoteAddrKey struct{}

const proxiedConnIdleTimeout = 30 * time.Second

// Server 封装 SOCKS5 代理服务器
type Server struct {
	listenAddr     string
	logger         *slog.Logger
	authService    *auth.AuthService
	sessionManager *session.SessionManager
	trafficManager *traffic.TrafficManager
	server         *socks5.Server
	listener       net.Listener
}

// NewWithAuth 创建使用数据库认证的代理服务器
func NewWithAuth(listenAddr string, logger *slog.Logger, authService *auth.AuthService, sessionManager *session.SessionManager, trafficManager *traffic.TrafficManager, controller *user.Controller) (*Server, error) {
	s := &Server{
		listenAddr:     listenAddr,
		logger:         logger,
		authService:    authService,
		sessionManager: sessionManager,
		trafficManager: trafficManager,
	}

	cred := &credentialStore{
		authService: authService,
	}

	connHandler := &connectHandler{
		controller:     controller,
		sessionManager: sessionManager,
		trafficManager: trafficManager,
		logger:         logger,
		authService:    authService,
	}

	s.server = socks5.NewServer(
		socks5.WithCredential(cred),
		socks5.WithLogger(&socks5Logger{logger: logger}),
		socks5.WithRule(&allowConnectRule{}),
		socks5.WithDial(connHandler.dialContext),
		socks5.WithConnectHandle(connHandler.Handle),
	)

	return s, nil
}

// Start 启动代理服务器
func (s *Server) Start(ctx context.Context) error {
	ln, err := net.Listen("tcp", s.listenAddr)
	if err != nil {
		return err
	}
	s.listener = ln

	s.logger.Info("proxy server listening", "addr", s.listenAddr)

	errCh := make(chan error, 1)
	go func() {
		errCh <- s.server.Serve(s.listener)
	}()

	select {
	case <-ctx.Done():
		return nil
	case err := <-errCh:
		return err
	}
}

// Shutdown 关闭代理服务器
func (s *Server) Shutdown() error {
	if s.listener != nil {
		return s.listener.Close()
	}
	return nil
}

// credentialStore 实现了 go-socks5 的 CredentialStore 接口
type credentialStore struct {
	authService *auth.AuthService
}

func (c *credentialStore) Valid(user, password, userAddr string) bool {
	if c.authService != nil {
		u, err := c.authService.AuthenticateProxyUser(context.Background(), user, password, userAddr)
		if err != nil {
			return false
		}
		_ = u
		return true
	}
	return false
}

func (c *credentialStore) GetUser(ctx context.Context, user, password string, conn net.Addr) (context.Context, error) {
	if c.authService == nil {
		return ctx, statute.ErrUserAuthFailed
	}

	remoteAddr := ""
	if conn != nil {
		remoteAddr = conn.String()
	}

	u, err := c.authService.AuthenticateProxyUser(ctx, user, password, remoteAddr)
	if err != nil {
		return ctx, statute.ErrUserAuthFailed
	}
	if u == nil {
		return ctx, statute.ErrUserAuthFailed
	}

	// 将用户身份写入 context，供 connectHandler 使用
	ctx = context.WithValue(ctx, userIDKey{}, u.ID)
	ctx = context.WithValue(ctx, usernameKey{}, u.Username)
	ctx = context.WithValue(ctx, userNoteKey{}, u.Note)
	ctx = context.WithValue(ctx, remoteAddrKey{}, remoteAddr)
	return ctx, nil
}

// socks5Logger 适配器
type socks5Logger struct {
	logger *slog.Logger
}

func (l *socks5Logger) Printf(format string, args ...interface{}) {
	l.logger.Debug("socks5", "message", format, "args", args)
}

func (l *socks5Logger) Errorf(format string, args ...interface{}) {
	l.logger.Error("socks5", "message", format, "args", args)
}

// allowConnectRule 只允许 CONNECT 命令
type allowConnectRule struct{}

func (r *allowConnectRule) Allow(ctx context.Context, req *socks5.Request) (context.Context, bool) {
	return ctx, req.Command == statute.CommandConnect
}

// connectHandler CONNECT 处理器
type connectHandler struct {
	controller     *user.Controller
	sessionManager *session.SessionManager
	trafficManager *traffic.TrafficManager
	logger         *slog.Logger
	authService    *auth.AuthService
}

func (m *connectHandler) Handle(ctx context.Context, writer io.Writer, req *socks5.Request) error {
	var userID int64
	var username string
	var userNote string
	var remoteAddr string

	// 优先从 AuthContext 读取（go-socks5 的实际行为）
	if req.AuthContext != nil && req.AuthContext.Payload != nil {
		username = req.AuthContext.Payload["username"]
		if username != "" && m.authService != nil {
			authCtx := context.Background()
			if u, err := m.authService.GetUserByUsername(authCtx, username); err == nil && u != nil {
				userID = u.ID
				userNote = u.Note
				remoteAddr = req.RemoteAddr.String()
			}
		}
	}

	// 降级：从 context 读取（GetUser 注入的值）
	if userID == 0 {
		userID, _ = ctx.Value(userIDKey{}).(int64)
		username, _ = ctx.Value(usernameKey{}).(string)
		userNote, _ = ctx.Value(userNoteKey{}).(string)
		remoteAddr, _ = ctx.Value(remoteAddrKey{}).(string)
	}

	if m.controller != nil && userID == 0 {
		return statute.ErrUserAuthFailed
	}
	clientConn, ok := writer.(net.Conn)
	if !ok {
		return fmt.Errorf("writer is not a net.Conn")
	}
	targetAddr := req.DestAddr.String()

	if userID != 0 && m.trafficManager != nil {
		m.trafficManager.GetOrCreateUserTraffic(userID, username, userNote)
	}

	// 获取或创建聚合会话（同用户+同源IP 复用同一会话）
	var sessionID string
	var registration *session.Connection
	var lease *user.Lease
	var cancel context.CancelFunc
	if userID != 0 && m.sessionManager != nil {
		sess := m.sessionManager.GetOrCreateSession(userID, username, userNote, remoteAddr)
		sessionID = sess.ID
		ctx, cancel = context.WithCancel(ctx)
		defer cancel()
		registration = m.sessionManager.RegisterConn(sess, clientConn, cancel)
		if registration == nil {
			return net.ErrClosed
		}
		defer m.sessionManager.UnregisterConn(registration)
		if m.controller != nil {
			var err error
			lease, err = m.controller.Connect(ctx, userID)
			if err != nil {
				_ = socks5.SendReply(writer, statute.RepHostUnreachable, nil)
				return err
			}
			defer lease.Close()
		}
	}

	m.logger.Debug("socks5 connect started",
		"session_id", sessionID,
		"user_id", userID,
		"username", username,
		"remote_addr", remoteAddr,
		"target", targetAddr,
	)

	// 将 sessionID/userID 写入 context，供 dialContext 使用
	ctx = context.WithValue(ctx, sessionIDKey{}, sessionID)
	ctx = context.WithValue(ctx, userIDKey{}, userID)

	// 拨号目标地址
	targetConn, err := m.dialContext(ctx, "tcp", targetAddr)
	if err != nil {
		if err := socks5.SendReply(writer, statute.RepHostUnreachable, nil); err != nil {
			return fmt.Errorf("failed to send reply: %w", err)
		}
		return fmt.Errorf("connect to target %s: %w", targetAddr, err)
	}
	defer targetConn.Close()
	if registration != nil && !m.sessionManager.AttachTarget(registration, targetConn) {
		return net.ErrClosed
	}

	if lease != nil {
		tc, ok := targetConn.(*TrafficConn)
		if !ok {
			return fmt.Errorf("missing traffic control wrapper")
		}
		tc.ctx, tc.lease = ctx, lease
	}
	// 发送成功响应
	if err := socks5.SendReply(writer, statute.RepSuccess, targetConn.LocalAddr()); err != nil {
		return fmt.Errorf("failed to send reply: %w", err)
	}

	// 双向 relay
	errCh := make(chan error, 2)
	go func() {
		_, err := io.Copy(targetConn, clientConn)
		errCh <- err
	}()
	go func() {
		_, err := io.Copy(clientConn, targetConn)
		errCh <- err
	}()

	<-errCh
	if cancel != nil {
		cancel()
	}
	_ = clientConn.Close()
	_ = targetConn.Close()
	<-errCh
	return nil
}

// dialContext 带用户信息的拨号函数，启用流量统计包装
func (m *connectHandler) dialContext(ctx context.Context, network, addr string) (net.Conn, error) {
	userID, _ := ctx.Value(userIDKey{}).(int64)
	sessionID, _ := ctx.Value(sessionIDKey{}).(string)

	var dialer net.Dialer
	conn, err := dialer.DialContext(ctx, network, addr)
	if err != nil {
		return nil, err
	}

	if userID == 0 || m.trafficManager == nil {
		return conn, nil
	}
	return WrapConn(conn, userID, sessionID, m.trafficManager, m.sessionManager, proxiedConnIdleTimeout), nil
}
