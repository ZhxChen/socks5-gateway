package proxy

import (
	"context"
	"io"
	"net"
	"time"

	"socks5proxy/internal/session"
	"socks5proxy/internal/traffic"
	"socks5proxy/internal/user"
)

// TrafficConn 包装 net.Conn 以跟踪流量
type TrafficConn struct {
	net.Conn
	ctx         context.Context
	lease       *user.Lease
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

func (c *TrafficConn) Write(b []byte) (int, error) {
	dst := meteredWriter{conn: c, dst: c.Conn}
	if c.lease == nil {
		return dst.Write(b)
	}
	return c.lease.Write(c.ctx, dst, b, false)
}

// 下行只在数据可交付时预留额度，空闲读不会占用其他连接的余额。
func (c *TrafficConn) WriteTo(dst io.Writer) (int64, error) {
	return io.Copy(downloadWriter{c, dst}, struct{ io.Reader }{c.Conn})
}

type downloadWriter struct {
	c   *TrafficConn
	dst io.Writer
}

func (w downloadWriter) Write(p []byte) (int, error) {
	dst := meteredWriter{conn: w.c, dst: w.dst, download: true}
	if w.c.lease == nil {
		return dst.Write(p)
	}
	return w.c.lease.Write(w.c.ctx, dst, p, true)
}

// 每个限速分片单独刷新空闲截止时间并入账，长时间传输也能看到实时速率。
type meteredWriter struct {
	conn     *TrafficConn
	dst      io.Writer
	download bool
}

func (w meteredWriter) Write(p []byte) (int, error) {
	c := w.conn
	c.refreshDeadline()
	n, err := w.dst.Write(p)
	if n > 0 {
		c.refreshDeadline()
		if w.download {
			if c.trafficMgr != nil {
				c.trafficMgr.RecordInbound(c.userID, int64(n))
			}
			if c.session != nil {
				c.session.AddTraffic(int64(n), 0)
			}
		} else {
			if c.trafficMgr != nil {
				c.trafficMgr.RecordOutbound(c.userID, int64(n))
			}
			if c.session != nil {
				c.session.AddTraffic(0, int64(n))
			}
		}
	}
	return n, err
}

// WrapConn 包装现有连接为流量跟踪连接
func WrapConn(conn net.Conn, userID int64, sessionID string, trafficMgr *traffic.TrafficManager, sessionManager *session.SessionManager, idleTimeout time.Duration) net.Conn {
	if conn == nil {
		return nil
	}
	return NewTrafficConn(conn, userID, sessionID, trafficMgr, sessionManager, idleTimeout)
}
