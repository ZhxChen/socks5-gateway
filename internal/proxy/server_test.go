package proxy

import (
	"context"
	"io"
	"log/slog"
	"net"
	"os"
	"testing"
	"time"

	"github.com/things-go/go-socks5"
	"github.com/things-go/go-socks5/statute"

	"socks5proxy/internal/session"
	"socks5proxy/internal/store"
	"socks5proxy/internal/traffic"
	"socks5proxy/internal/user"
)

func TestForceKickClosesBothTCPPeers(t *testing.T) { testTCPRelay(t, false) }
func TestQuotaClosesBothTCPPeers(t *testing.T)     { testTCPRelay(t, true) }

func testTCPRelay(t *testing.T, quota bool) {
	logger := slog.New(slog.NewTextHandler(io.Discard, nil))
	sm := session.NewSessionManager(logger, nil)
	defer sm.Close()
	tm := traffic.NewTrafficManager(logger, time.Hour, false)
	defer tm.Close()
	handler := connectHandler{sessionManager: sm, trafficManager: tm, logger: logger}
	var repo *store.UserRepo
	if quota {
		db, err := store.Open(":memory:")
		if err != nil {
			t.Fatal(err)
		}
		defer db.Close()
		for _, name := range []string{"001_init.sql", "002_user_controls.sql"} {
			sql, err := os.ReadFile("../../migrations/" + name)
			if err != nil {
				t.Fatal(err)
			}
			if _, err = db.Exec(string(sql)); err != nil {
				t.Fatal(err)
			}
		}
		if _, err = db.Exec(`INSERT INTO users(id,username,password_hash,created_at,updated_at,traffic_quota_bytes) VALUES (42,'alice','unused',CURRENT_TIMESTAMP,CURRENT_TIMESTAMP,10)`); err != nil {
			t.Fatal(err)
		}
		repo = store.NewUserRepo(db)
		handler.controller = user.NewUserService(repo, nil, logger).Controller
		handler.controller.Kicker = sm
	}
	listen := func() *net.TCPListener {
		l, err := net.ListenTCP("tcp4", &net.TCPAddr{IP: net.IPv4(127, 0, 0, 1)})
		if err != nil {
			t.Fatal(err)
		}
		t.Cleanup(func() { l.Close() })
		l.SetDeadline(time.Now().Add(5 * time.Second))
		return l
	}
	front, back := listen(), listen()
	client, err := net.DialTimeout("tcp4", front.Addr().String(), 2*time.Second)
	if err != nil {
		t.Fatal(err)
	}
	defer client.Close()
	proxy, err := front.Accept()
	if err != nil {
		t.Fatal(err)
	}
	defer proxy.Close()
	ctx := context.WithValue(context.Background(), userIDKey{}, int64(42))
	ctx = context.WithValue(ctx, usernameKey{}, "alice")
	ctx = context.WithValue(ctx, remoteAddrKey{}, proxy.RemoteAddr().String())
	addr := back.Addr().(*net.TCPAddr)
	req := &socks5.Request{DestAddr: &statute.AddrSpec{IP: addr.IP, Port: addr.Port}}
	done := make(chan error, 1)
	go func() { done <- handler.Handle(ctx, proxy, req) }()
	target, err := back.Accept()
	if err != nil {
		t.Fatal(err)
	}
	defer target.Close()
	client.SetDeadline(time.Now().Add(3 * time.Second))
	target.SetDeadline(time.Now().Add(3 * time.Second))
	reply := make([]byte, 10)
	if _, err := io.ReadFull(client, reply); err != nil || reply[1] != statute.RepSuccess {
		t.Fatal(reply, err)
	}
	forward := func(from, to net.Conn, payload string) {
		if _, err := io.WriteString(from, payload); err != nil {
			t.Fatal(err)
		}
		b := make([]byte, len(payload))
		if _, err := io.ReadFull(to, b); err != nil || string(b) != payload {
			t.Fatal(string(b), err)
		}
	}
	forward(client, target, "up")
	if quota {
		if _, err = io.WriteString(target, "download-extra"); err != nil {
			t.Fatal(err)
		}
		received, err := io.ReadAll(client)
		if err != nil || string(received) != "download" {
			t.Fatal(string(received), err)
		}
	} else {
		forward(target, client, "download")
	}
	if !quota && sm.ForceKickUser(42) != 1 {
		t.Fatal("missing session")
	}
	for _, peer := range []net.Conn{client, target} {
		if _, err := peer.Read(make([]byte, 1)); err != io.EOF {
			t.Fatalf("peer still open: %v", err)
		}
	}
	select {
	case err := <-done:
		if err != nil {
			t.Fatal(err)
		}
	case <-time.After(2 * time.Second):
		t.Fatal("relay did not exit")
	}
	if quota {
		u, err := repo.GetByID(ctx, 42)
		if err != nil || u.Used != 10 {
			t.Fatal(u, err)
		}
		stats := tm.GetSnapshot().Users[42]
		if stats.InboundBytes != 8 || stats.OutboundBytes != 2 {
			t.Fatal(stats)
		}
	}
	if len(sm.GetOnlineUsers()) != 0 {
		t.Fatal("still online")
	}
}
