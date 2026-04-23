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
	userID         int64
	sessionID      string
	trafficMgr     *traffic.TrafficManager
	sessionManager *session.SessionManager
	idleTimeout    time.Duration
	bufferedReader *bufferedConnReader
	bufferedWriter *bufferedConnWriter
}

// NewTrafficConn 创建流量跟踪连接
func NewTrafficConn(conn net.Conn, userID int64, sessionID string, trafficMgr *traffic.TrafficManager, sessionManager *session.SessionManager, idleTimeout time.Duration) *TrafficConn {
	tc := &TrafficConn{
		Conn:           conn,
		userID:         userID,
		sessionID:      sessionID,
		trafficMgr:     trafficMgr,
		sessionManager: sessionManager,
		idleTimeout:    idleTimeout,
	}
	tc.refreshDeadline()
	return tc
}

// Read 实现 net.Conn.Read，记录入站流量
func (c *TrafficConn) Read(b []byte) (n int, err error) {
	if c.bufferedReader == nil {
		c.bufferedReader = &bufferedConnReader{
			conn:           c.Conn,
			userID:         c.userID,
			sessionID:      c.sessionID,
			trafficMgr:     c.trafficMgr,
			sessionManager: c.sessionManager,
			idleTimeout:    c.idleTimeout,
		}
	}
	return c.bufferedReader.Read(b)
}

// Write 实现 net.Conn.Write，记录出站流量
func (c *TrafficConn) Write(b []byte) (n int, err error) {
	if c.bufferedWriter == nil {
		c.bufferedWriter = &bufferedConnWriter{
			conn:           c.Conn,
			userID:         c.userID,
			sessionID:      c.sessionID,
			trafficMgr:     c.trafficMgr,
			sessionManager: c.sessionManager,
			idleTimeout:    c.idleTimeout,
		}
	}
	return c.bufferedWriter.Write(b)
}

func (c *TrafficConn) refreshDeadline() {
	if c.idleTimeout <= 0 {
		return
	}
	_ = c.Conn.SetDeadline(time.Now().Add(c.idleTimeout))
}

// bufferedConnReader 缓冲读取器，用于跟踪入站流量
type bufferedConnReader struct {
	conn           net.Conn
	userID         int64
	sessionID      string
	trafficMgr     *traffic.TrafficManager
	sessionManager *session.SessionManager
	idleTimeout    time.Duration
}

func (r *bufferedConnReader) Read(b []byte) (n int, err error) {
	n, err = r.conn.Read(b)
	if n > 0 {
		if r.idleTimeout > 0 {
			_ = r.conn.SetDeadline(time.Now().Add(r.idleTimeout))
		}
		// 记录到流量管理器
		if r.trafficMgr != nil {
			r.trafficMgr.RecordInbound(r.userID, int64(n))
		}
		// 同时记录到会话
		if r.sessionManager != nil && r.sessionID != "" {
			if sess := r.sessionManager.GetSession(r.sessionID); sess != nil {
				sess.AddTraffic(int64(n), 0) // inbound, outbound
			}
		}
	}
	return
}

// bufferedConnWriter 缓冲写入器，用于跟踪出站流量

type bufferedConnWriter struct {
	conn           net.Conn
	userID         int64
	sessionID      string
	trafficMgr     *traffic.TrafficManager
	sessionManager *session.SessionManager
	idleTimeout    time.Duration
}

func (w *bufferedConnWriter) Write(b []byte) (n int, err error) {
	n, err = w.conn.Write(b)
	if n > 0 {
		if w.idleTimeout > 0 {
			_ = w.conn.SetDeadline(time.Now().Add(w.idleTimeout))
		}
		// 记录到流量管理器
		if w.trafficMgr != nil {
			w.trafficMgr.RecordOutbound(w.userID, int64(n))
		}
		// 同时记录到会话
		if w.sessionManager != nil && w.sessionID != "" {
			if sess := w.sessionManager.GetSession(w.sessionID); sess != nil {
				sess.AddTraffic(0, int64(n)) // inbound, outbound
			}
		}
	}
	return
}

// Close 实现 net.Conn.Close
func (c *TrafficConn) Close() error {
	return c.Conn.Close()
}

// LocalAddr 实现 net.Conn.LocalAddr
func (c *TrafficConn) LocalAddr() net.Addr {
	return c.Conn.LocalAddr()
}

// RemoteAddr 实现 net.Conn.RemoteAddr
func (c *TrafficConn) RemoteAddr() net.Addr {
	return c.Conn.RemoteAddr()
}

// SetDeadline 实现 net.Conn.SetDeadline
func (c *TrafficConn) SetDeadline(t time.Time) error {
	return c.Conn.SetDeadline(t)
}

// SetReadDeadline 实现 net.Conn.SetReadDeadline
func (c *TrafficConn) SetReadDeadline(t time.Time) error {
	return c.Conn.SetReadDeadline(t)
}

// SetWriteDeadline 实现 net.Conn.SetWriteDeadline
func (c *TrafficConn) SetWriteDeadline(t time.Time) error {
	return c.Conn.SetWriteDeadline(t)
}

// WrapConn 包装现有连接为流量跟踪连接
func WrapConn(conn net.Conn, userID int64, sessionID string, trafficMgr *traffic.TrafficManager, sessionManager *session.SessionManager, idleTimeout time.Duration) net.Conn {
	if conn == nil {
		return nil
	}
	return NewTrafficConn(conn, userID, sessionID, trafficMgr, sessionManager, idleTimeout)
}
