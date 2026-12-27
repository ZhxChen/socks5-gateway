package adminapi

import (
	"crypto/rand"
	"encoding/base64"
	"encoding/json"
	"errors"
	"log/slog"
	"net"
	"net/http"
	"strings"
	"sync"
	"time"

	"socks5proxy/internal/audit"
	"socks5proxy/internal/auth"
	"socks5proxy/internal/session"
	"socks5proxy/internal/store"
	"socks5proxy/internal/traffic"
	"socks5proxy/internal/user"
)

type clientSession struct {
	id      int64
	hash    string
	expires time.Time
}
type attemptWindow struct {
	count int
	until time.Time
}
type clientAPI struct {
	users     *user.UserService
	repo      store.UserRepository
	traffic   *traffic.TrafficManager
	sessions  *session.SessionManager
	auditRepo store.AuditRepository
	logger    *slog.Logger

	mu        sync.Mutex
	tokens    map[string]clientSession
	attempts  map[string]attemptWindow
	nextSweep time.Time
}

func (c *clientAPI) routes() http.Handler {
	m := http.NewServeMux()
	m.HandleFunc("POST /auth/login", c.login)
	m.HandleFunc("GET /me/status", c.authenticated(c.status))
	m.HandleFunc("POST /me/password", c.authenticated(c.password))
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Cache-Control", "no-store")
		r.Body = http.MaxBytesReader(w, r.Body, 4096)
		m.ServeHTTP(w, r)
	})
}

func (c *clientAPI) revoke(id int64) {
	c.mu.Lock()
	defer c.mu.Unlock()
	for k, v := range c.tokens {
		if v.id == id {
			delete(c.tokens, k)
		}
	}
}

// 不信任客户端提供的转发地址；按来源及账号分别限流，限制未过期窗口总量。
func (c *clientAPI) allow(w http.ResponseWriter, r *http.Request, name string) bool {
	ip, _, err := net.SplitHostPort(r.RemoteAddr)
	if err != nil {
		ip = r.RemoteAddr
	}
	c.mu.Lock()
	now := time.Now()
	if !now.Before(c.nextSweep) {
		for k, v := range c.attempts {
			if !now.Before(v.until) {
				delete(c.attempts, k)
			}
		}
		for k, v := range c.tokens {
			if !now.Before(v.expires) {
				delete(c.tokens, k)
			}
		}
		c.nextSweep = now.Add(time.Minute)
	}
	take := func(key string, max int) bool {
		v := c.attempts[key]
		if !now.Before(v.until) {
			if len(c.attempts) >= 16384 {
				return false
			}
			v = attemptWindow{until: now.Add(time.Minute)}
		}
		if v.count >= max {
			return false
		}
		v.count++
		c.attempts[key] = v
		return true
	}
	ok := take("ip:"+ip, 60) && take("user:"+name, 8)
	c.mu.Unlock()
	if !ok {
		w.Header().Set("Retry-After", "60")
		writeError(w, 429, "rate_limit", "尝试过于频繁，请稍后重试")
	}
	return ok
}

func clientUnauthorized(w http.ResponseWriter) {
	writeError(w, 401, "unauthorized", "登录失败或会话已失效")
}

func (c *clientAPI) login(w http.ResponseWriter, r *http.Request) {
	var p struct{ Username, Password string }
	if json.NewDecoder(r.Body).Decode(&p) != nil || p.Username == "" || len(p.Username) > 256 || len(p.Password) > 72 {
		writeError(w, 400, "bad_input", "登录参数无效")
		return
	}
	if !c.allow(w, r, p.Username) {
		return
	}
	u, err := c.repo.GetByUsername(r.Context(), p.Username)
	if err != nil || u == nil || !u.IsActive() || !auth.CheckPassword(p.Password, u.PasswordHash) {
		clientUnauthorized(w)
		return
	}
	c.issue(w, r, u)
}

func (c *clientAPI) issue(w http.ResponseWriter, r *http.Request, u *store.User) {
	var key [32]byte
	if _, err := rand.Read(key[:]); err != nil {
		writeError(w, 500, "internal", "无法生成会话")
		return
	}
	token := "client_" + base64.RawURLEncoding.EncodeToString(key[:])
	expires := time.Now().Add(24 * time.Hour)
	c.mu.Lock()
	// 与吊销串行；bcrypt 校验期间账号可能已被删除、禁用或改密。
	current, err := c.repo.GetByID(r.Context(), u.ID)
	if err != nil || current == nil || !current.IsActive() || current.PasswordHash != u.PasswordHash || current.Username != u.Username {
		c.mu.Unlock()
		clientUnauthorized(w)
		return
	}
	var oldest string
	count := 0
	for k, v := range c.tokens {
		if v.id == u.ID {
			count++
			if oldest == "" || v.expires.Before(c.tokens[oldest].expires) {
				oldest = k
			}
		}
	}
	if count >= 16 {
		delete(c.tokens, oldest)
	}
	c.tokens[token] = clientSession{u.ID, u.PasswordHash, expires}
	c.mu.Unlock()
	writeSuccess(w, map[string]any{"client_token": token, "expires_at": expires})
}

func (c *clientAPI) authenticated(next func(http.ResponseWriter, *http.Request, *store.User)) http.HandlerFunc {
	return func(w http.ResponseWriter, r *http.Request) {
		token, ok := strings.CutPrefix(r.Header.Get("Authorization"), "Bearer ")
		if !ok {
			clientUnauthorized(w)
			return
		}
		c.mu.Lock()
		session, ok := c.tokens[token]
		c.mu.Unlock()
		if !ok || !time.Now().Before(session.expires) {
			clientUnauthorized(w)
			return
		}
		u, err := c.users.GetUser(r.Context(), session.id)
		if err != nil || !u.IsActive() || u.PasswordHash != session.hash {
			clientUnauthorized(w)
			return
		}
		next(w, r, u)
	}
}

func (c *clientAPI) status(w http.ResponseWriter, r *http.Request, u *store.User) {
	var today, history, active int64
	var rates traffic.UserTrafficInfo
	if c.traffic != nil {
		var err error
		today, history, err = c.traffic.UserTotals(r.Context(), u.ID)
		if err != nil {
			writeError(w, 500, "traffic", "流量查询失败")
			return
		}
		if stats := c.traffic.GetUserTraffic(u.ID); stats != nil {
			rates = stats.Snapshot(time.Now())
		}
	}
	if c.sessions != nil {
		if online := c.sessions.GetOnlineUsers()[u.ID]; online != nil {
			active = online.ActiveConns
		}
	}
	if active == 0 {
		rates = traffic.UserTrafficInfo{}
	}
	writeSuccess(w, map[string]any{
		"username": u.Username, "active_conns": active, "inbound_rate": rates.InboundRate, "outbound_rate": rates.OutboundRate,
		"today_total_bytes": today, "history_total_bytes": history,
		"duration_limit_enabled": u.Remaining != nil, "remaining_duration_seconds": u.Remaining,
		"expire_enabled": u.Expires != nil, "expires_at": u.Expires,
		"traffic_quota_bytes": u.Quota, "traffic_quota_used_bytes": u.Used,
		"rate_limit_download_bps": u.Download, "rate_limit_upload_bps": u.Upload,
	})
}

func (c *clientAPI) password(w http.ResponseWriter, r *http.Request, u *store.User) {
	var p struct {
		Old string `json:"old_password"`
		New string `json:"new_password"`
	}
	if !c.allow(w, r, u.Username) {
		return
	}
	if json.NewDecoder(r.Body).Decode(&p) != nil {
		writeError(w, 400, "bad_input", "改密参数无效")
		return
	}
	updated, err := c.users.ChangeOwnPassword(r.Context(), u, p.Old, p.New)
	if errors.Is(err, user.ErrOwnPassword) {
		writeError(w, 400, "bad_password", "原密码错误，或新密码不符合要求")
		return
	}
	if err != nil {
		writeError(w, 500, "internal", "修改密码失败")
		return
	}
	log := audit.NewService(c.auditRepo, c.logger)
	log.SetActor("user:" + updated.Username)
	if err := log.LogUserAction(r.Context(), store.AuthActionUserUpdate, u.ID, "changed_fields=password"); err != nil {
		c.logger.Error("password audit failed", "id", u.ID, "error", err)
	}
	c.issue(w, r, updated)
}
