package session

import (
	"context"
	"fmt"
	"log/slog"
	"net"
	"sync"
	"time"

	"socks5proxy/internal/store"
)

// Session 代表一个用户从特定源 IP 的使用会话（聚合多个 TCP 连接）
type Session struct {
	ID              string
	UserID          int64
	Username        string
	Note            string
	RemoteAddr      string // 源 IP（不含端口）
	StartedAt       time.Time
	LastSeen        time.Time
	UploadBytes     int64
	DownloadBytes   int64
	ConnectionCount int64                    // 累计连接数
	ActiveConns     int64                    // 当前活跃连接数
	connections     map[*Connection]struct{} // 由 SessionManager.mu 保护
	mu              sync.RWMutex
}

func (s *Session) UpdateLastSeen() {
	s.mu.Lock()
	defer s.mu.Unlock()
	s.LastSeen = time.Now()
}

func (s *Session) AddTraffic(inbound, outbound int64) {
	s.mu.Lock()
	defer s.mu.Unlock()
	s.DownloadBytes += inbound
	s.UploadBytes += outbound
	s.LastSeen = time.Now()
}

// SessionManager 管理内存中的活跃会话
type SessionManager struct {
	sessions     map[string]*Session           // sessionID → Session
	userIDs      map[int64]map[string]struct{} // userID → sessionID 集合
	pendingClose map[string]*time.Timer        // sessionID → 延迟关闭计时器
	mu           sync.RWMutex
	logger       *slog.Logger
	ctx          context.Context
	cancel       context.CancelFunc
	repo         store.SessionRepository

	// 纯内存历史记录
	history    []*store.Session
	historyMu  sync.RWMutex
	maxHistory int
}

func NewSessionManager(logger *slog.Logger, repo store.SessionRepository) *SessionManager {
	ctx, cancel := context.WithCancel(context.Background())
	sm := &SessionManager{
		sessions:     make(map[string]*Session),
		userIDs:      make(map[int64]map[string]struct{}),
		pendingClose: make(map[string]*time.Timer),
		logger:       logger,
		ctx:          ctx,
		cancel:       cancel,
		repo:         repo,
		maxHistory:   500, // 仅在内存保留最近 500 条历史
	}
	go sm.cleanupLoop()
	return sm
}

// GenerateSessionID 基于用户 ID 和源 IP 生成确定性会话 ID
// 同一用户 + 同一源 IP 始终得到相同 ID，保证会话聚合
func GenerateSessionID(userID int64, remoteIP string) string {
	return fmt.Sprintf("s-%d-%s", userID, remoteIP)
}

// ExtractIP 从 addr（可能含端口）中提取纯 IP 字符串
func ExtractIP(addr string) string {
	host, _, err := net.SplitHostPort(addr)
	if err != nil {
		// 可能本身就是纯 IP
		return addr
	}
	return host
}

// GetOrCreateSession 获取或创建会话（核心方法）
// 若同用户+同源IP的会话已存在则复用，否则新建
func (sm *SessionManager) GetOrCreateSession(userID int64, username, note, remoteAddr string) *Session {
	remoteIP := ExtractIP(remoteAddr)
	sessionID := GenerateSessionID(userID, remoteIP)

	sm.mu.Lock()
	defer sm.mu.Unlock()

	// 取消可能存在的延迟关闭计时器（会话复活）
	if timer, ok := sm.pendingClose[sessionID]; ok {
		timer.Stop()
		delete(sm.pendingClose, sessionID)
		sm.logger.Debug("session close timer cancelled (session revived)",
			"session_id", sessionID, "user_id", userID)
	}

	// 复用已有会话
	if sess, ok := sm.sessions[sessionID]; ok {
		return sess
	}

	// 新建会话
	now := time.Now()
	sess := &Session{
		ID:         sessionID,
		UserID:     userID,
		Username:   username,
		Note:       note,
		RemoteAddr: remoteIP,
		StartedAt:  now,
		LastSeen:   now,
	}
	sm.sessions[sessionID] = sess
	if _, ok := sm.userIDs[userID]; !ok {
		sm.userIDs[userID] = make(map[string]struct{})
	}
	sm.userIDs[userID][sessionID] = struct{}{}
	sm.logger.Info("session created",
		"session_id", sessionID, "user_id", userID, "username", username, "remote_ip", remoteIP)
	return sess
}

// Connection 把一次 CONNECT 的两端和正在进行的拨号绑定到具体会话实例。
type Connection struct {
	session *Session
	client  net.Conn
	target  net.Conn
	cancel  context.CancelFunc
}

func (c *Connection) close() {
	if c.cancel != nil {
		c.cancel()
	}
	_ = c.client.Close()
	if c.target != nil {
		_ = c.target.Close()
	}
}

func (sm *SessionManager) RegisterConn(sess *Session, client net.Conn, cancel context.CancelFunc) *Connection {
	sm.mu.Lock()
	defer sm.mu.Unlock()
	if sm.sessions[sess.ID] != sess {
		return nil
	}
	c := &Connection{session: sess, client: client, cancel: cancel}
	if sess.connections == nil {
		sess.connections = make(map[*Connection]struct{})
	}
	sess.connections[c] = struct{}{}
	sm.incrementLocked(sess)
	return c
}

func (sm *SessionManager) AttachTarget(c *Connection, target net.Conn) bool {
	sm.mu.Lock()
	defer sm.mu.Unlock()
	if sm.sessions[c.session.ID] != c.session {
		return false
	}
	if _, ok := c.session.connections[c]; !ok {
		return false
	}
	c.target = target
	return true
}

func (sm *SessionManager) UnregisterConn(c *Connection) {
	sm.mu.Lock()
	defer sm.mu.Unlock()
	sess := c.session
	if sm.sessions[sess.ID] != sess {
		return
	}
	if _, ok := sess.connections[c]; !ok {
		return
	}
	delete(sess.connections, c)
	sm.decrementLocked(sess)
}

func (sm *SessionManager) IncrementConns(sessionID string) {
	sm.mu.Lock()
	defer sm.mu.Unlock()
	if sess := sm.sessions[sessionID]; sess != nil {
		sm.incrementLocked(sess)
	}
}

func (sm *SessionManager) incrementLocked(sess *Session) {
	if timer := sm.pendingClose[sess.ID]; timer != nil {
		timer.Stop()
		delete(sm.pendingClose, sess.ID)
	}
	sess.mu.Lock()
	sess.ActiveConns++
	sess.ConnectionCount++
	sess.LastSeen = time.Now()
	sess.mu.Unlock()
}

func (sm *SessionManager) DecrementConns(sessionID string) {
	sm.mu.Lock()
	defer sm.mu.Unlock()
	if sess := sm.sessions[sessionID]; sess != nil {
		sm.decrementLocked(sess)
	}
}

func (sm *SessionManager) decrementLocked(sess *Session) {
	sess.mu.Lock()
	if sess.ActiveConns == 0 {
		sess.mu.Unlock()
		return
	}
	sess.ActiveConns--
	sess.LastSeen = time.Now()
	active := sess.ActiveConns
	sess.mu.Unlock()
	if active > 0 {
		return
	}

	// 复用或同 ID 重建后，已经开始执行的旧计时器不能移除新连接。
	var timer *time.Timer
	timer = time.AfterFunc(30*time.Second, func() {
		sm.mu.Lock()
		if sm.pendingClose[sess.ID] != timer || sm.sessions[sess.ID] != sess {
			sm.mu.Unlock()
			return
		}
		history := sm.removeSessionLocked(sess.ID, time.Now())
		sm.mu.Unlock()
		sm.appendHistory(history)
	})
	sm.pendingClose[sess.ID] = timer
}

// IsUserBoundToOtherIP 检查用户是否已绑定到其他 IP
// 返回 (是否绑定到其他IP, 已绑定的IP)
func (sm *SessionManager) IsUserBoundToOtherIP(userID int64, remoteIP string) (bool, string) {
	sm.mu.RLock()
	defer sm.mu.RUnlock()

	sessionIDs, ok := sm.userIDs[userID]
	if !ok {
		return false, ""
	}
	for sid := range sessionIDs {
		if sess, exists := sm.sessions[sid]; exists {
			if sess.RemoteAddr != remoteIP {
				return true, sess.RemoteAddr
			}
		}
	}
	return false, ""
}

// ForceKickUser 在锁内摘除会话，锁外关闭两端，避免 Close 阻塞会话管理。
func (sm *SessionManager) ForceKickUser(userID int64) int {
	sm.mu.Lock()
	var conns []*Connection
	var history []*store.Session
	now := time.Now()
	for sid := range sm.userIDs[userID] {
		for c := range sm.sessions[sid].connections {
			conns = append(conns, c)
		}
		history = append(history, sm.removeSessionLocked(sid, now))
	}
	sm.mu.Unlock()
	for _, c := range conns {
		c.close()
	}
	for _, row := range history {
		sm.appendHistory(row)
	}
	return len(history)
}

// removeAndPersist 从内存中移除会话并写入近期历史
func (sm *SessionManager) removeAndPersist(sessionID string) {
	now := time.Now()
	sm.mu.Lock()
	sessionCopy := sm.removeSessionLocked(sessionID, now)
	sm.mu.Unlock()

	if sessionCopy == nil {
		return
	}

	sm.appendHistory(sessionCopy)
}

func (sm *SessionManager) removeSessionLocked(sessionID string, endedAt time.Time) *store.Session {
	sess, ok := sm.sessions[sessionID]
	if !ok {
		return nil
	}

	sess.mu.RLock()
	sessionCopy := &store.Session{
		ID:              sess.ID,
		UserID:          sess.UserID,
		Username:        sess.Username,
		Note:            sess.Note,
		ClientIP:        sess.RemoteAddr,
		StartedAt:       sess.StartedAt,
		EndedAt:         &endedAt,
		UploadBytes:     sess.UploadBytes,
		DownloadBytes:   sess.DownloadBytes,
		ConnectionCount: sess.ConnectionCount,
		Status:          store.SessionStatusEnded,
	}
	sess.mu.RUnlock()

	delete(sm.sessions, sessionID)
	if timer, ok := sm.pendingClose[sessionID]; ok {
		timer.Stop()
		delete(sm.pendingClose, sessionID)
	}
	if sessionIDs, ok := sm.userIDs[sess.UserID]; ok {
		delete(sessionIDs, sessionID)
		if len(sessionIDs) == 0 {
			delete(sm.userIDs, sess.UserID)
		}
	}

	return sessionCopy
}

func (sm *SessionManager) appendHistory(sessionCopy *store.Session) {
	sm.logger.Info("session ended (in-memory)",
		"session_id", sessionCopy.ID,
		"user_id", sessionCopy.UserID,
		"upload_bytes", sessionCopy.UploadBytes,
		"download_bytes", sessionCopy.DownloadBytes,
		"connection_count", sessionCopy.ConnectionCount)

	// 不再持久化到 SQLite，而是纯内存管理
	sm.historyMu.Lock()
	sm.history = append([]*store.Session{sessionCopy}, sm.history...)
	if len(sm.history) > sm.maxHistory {
		sm.history = sm.history[:sm.maxHistory]
	}
	sm.historyMu.Unlock()
}

// GetSession 按 ID 获取活跃会话
func (sm *SessionManager) GetSession(sessionID string) *Session {
	sm.mu.RLock()
	defer sm.mu.RUnlock()
	return sm.sessions[sessionID]
}

// GetAllSessions 获取所有活跃会话（用于管理 API）
func (sm *SessionManager) GetAllSessions() []*Session {
	sm.mu.RLock()
	defer sm.mu.RUnlock()
	sessions := make([]*Session, 0, len(sm.sessions))
	for _, s := range sm.sessions {
		s.mu.RLock()
		if s.ActiveConns > 0 {
			sessions = append(sessions, &Session{
				ID: s.ID, UserID: s.UserID, Username: s.Username, Note: s.Note,
				RemoteAddr: s.RemoteAddr, StartedAt: s.StartedAt, LastSeen: s.LastSeen,
				UploadBytes: s.UploadBytes, DownloadBytes: s.DownloadBytes,
				ConnectionCount: s.ConnectionCount, ActiveConns: s.ActiveConns,
			})
		}
		s.mu.RUnlock()
	}
	return sessions
}

// GetHistorySessions 获取内存中的历史会话
func (sm *SessionManager) GetHistorySessions() []*store.Session {
	sm.historyMu.RLock()
	defer sm.historyMu.RUnlock()
	// 返回副本
	result := make([]*store.Session, len(sm.history))
	copy(result, sm.history)
	return result
}

// GetSessionCount 与 GetUserCount 排除只为 IP 绑定保留的会话。
func (sm *SessionManager) GetSessionCount() int {
	n := 0
	for _, u := range sm.GetOnlineUsers() {
		n += u.SessionCount
	}
	return n
}

func (sm *SessionManager) GetUserCount() int { return len(sm.GetOnlineUsers()) }

func (sm *SessionManager) GetOnlineUsers() map[int64]*UserSessionInfo {
	sm.mu.RLock()
	defer sm.mu.RUnlock()
	users := make(map[int64]*UserSessionInfo)
	for _, sess := range sm.sessions {
		sess.mu.RLock()
		if sess.ActiveConns > 0 {
			u := users[sess.UserID]
			if u == nil {
				u = &UserSessionInfo{UserID: sess.UserID, Username: sess.Username, Note: sess.Note, FirstSeen: sess.StartedAt}
				users[sess.UserID] = u
			}
			u.SessionCount++
			u.ActiveConns += sess.ActiveConns
			if sess.StartedAt.Before(u.FirstSeen) {
				u.FirstSeen = sess.StartedAt
			}
			if sess.LastSeen.After(u.LastSeen) {
				u.LastSeen = sess.LastSeen
			}
		}
		sess.mu.RUnlock()
	}
	return users
}

func (sm *SessionManager) cleanupLoop() {
	ticker := time.NewTicker(5 * time.Minute)
	defer ticker.Stop()
	for {
		select {
		case <-sm.ctx.Done():
			return
		case <-ticker.C:
			sm.cleanupStaleSessions()
		}
	}
}

// cleanupStaleSessions 兜底清理：移除无活跃连接且长时间未活动的会话
func (sm *SessionManager) cleanupStaleSessions() {
	sm.mu.Lock()

	now := time.Now()
	staleThreshold := 2 * time.Minute
	removedSessions := make([]*store.Session, 0)

	for sessionID, sess := range sm.sessions {
		sess.mu.RLock()
		isStale := sess.ActiveConns == 0 && now.Sub(sess.LastSeen) > staleThreshold
		sess.mu.RUnlock()
		if isStale {
			if sessionCopy := sm.removeSessionLocked(sessionID, now); sessionCopy != nil {
				removedSessions = append(removedSessions, sessionCopy)
			}
		}
	}

	activeSessions := len(sm.sessions)
	sm.mu.Unlock()

	for _, sessionCopy := range removedSessions {
		sm.appendHistory(sessionCopy)
	}

	if len(removedSessions) > 0 {
		sm.logger.Info("stale session cleanup",
			"removed_count", len(removedSessions),
			"active_sessions", activeSessions)
	}
}

func (sm *SessionManager) Close() {
	sm.cancel()
	sm.mu.Lock()
	var conns []*Connection
	for _, sess := range sm.sessions {
		for c := range sess.connections {
			conns = append(conns, c)
		}
	}
	// 取消所有待关闭计时器
	for _, timer := range sm.pendingClose {
		timer.Stop()
	}
	sm.pendingClose = make(map[string]*time.Timer)
	sm.sessions = make(map[string]*Session)
	sm.userIDs = make(map[int64]map[string]struct{})
	sm.mu.Unlock()
	for _, c := range conns {
		c.close()
	}
	sm.logger.Info("session manager closed")
}

// RemoveAndPersistSession 兼容旧调用（已废弃，保留接口避免编译错误）
func (sm *SessionManager) RemoveAndPersistSession(sessionID string) error {
	sm.removeAndPersist(sessionID)
	return nil
}

// SetSessionTargetAddr 兼容旧调用（聚合模式下不再有单一目标地址，保留避免编译错误）
func (sm *SessionManager) SetSessionTargetAddr(sessionID, targetAddr string) {}

type UserSessionInfo struct {
	UserID       int64
	Username     string
	Note         string
	ActiveConns  int64
	SessionCount int
	FirstSeen    time.Time
	LastSeen     time.Time
}
