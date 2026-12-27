package proxy

import (
	"net"
	"time"

	"socks5proxy/internal/session"
	"socks5proxy/internal/traffic"
)

// TrafficConn 包装 net.Conn 以跟踪流量
type TrafficConn struct {
	net.Conn
	userID      int64
	session     *session.Session
	trafficMgr  *traffic.TrafficManager
	idleTimeout time.Duration
}

func NewTrafficConn(conn net.Conn, userID int64, sessionID string, trafficMgr *traffic.TrafficManager, sessionManager *session.SessionManager, idleTimeout time.Duration) *TrafficConn {
	tc := &TrafficConn{Conn: conn, userID: userID, trafficMgr: trafficMgr, idleTimeout: idleTimeout}
	// 固定到当前会话，踢线后旧连接的尾包不能记入同 ID 的新会话。
	if sessionManager != nil && sessionID != "" {
		tc.session = sessionManager.GetSession(sessionID)
	}
	tc.refreshDeadline()
	return tc
}

func (c *TrafficConn) refreshDeadline() {
	if c.idleTimeout > 0 {
		_ = c.Conn.SetDeadline(time.Now().Add(c.idleTimeout))
	}
}

func (c *TrafficConn) Read(b []byte) (n int, err error) {
	n, err = c.Conn.Read(b)
	if n > 0 {
		c.refreshDeadline()
		if c.trafficMgr != nil {
			c.trafficMgr.RecordInbound(c.userID, int64(n))
		}
		if c.session != nil {
			c.session.AddTraffic(int64(n), 0)
		}
	}
	return
}

func (c *TrafficConn) Write(b []byte) (n int, err error) {
	n, err = c.Conn.Write(b)
	if n > 0 {
		c.refreshDeadline()
		if c.trafficMgr != nil {
			c.trafficMgr.RecordOutbound(c.userID, int64(n))
		}
		if c.session != nil {
			c.session.AddTraffic(0, int64(n))
		}
	}
	return
}

// WrapConn 包装现有连接为流量跟踪连接
func WrapConn(conn net.Conn, userID int64, sessionID string, trafficMgr *traffic.TrafficManager, sessionManager *session.SessionManager, idleTimeout time.Duration) net.Conn {
	if conn == nil {
		return nil
	}
	return NewTrafficConn(conn, userID, sessionID, trafficMgr, sessionManager, idleTimeout)
}
