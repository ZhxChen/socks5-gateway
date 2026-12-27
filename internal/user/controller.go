package user

import (
	"context"
	"errors"
	"io"
	"log/slog"
	"math"
	"sync"
	"time"

	"socks5proxy/internal/store"
)

var ErrDenied = errors.New("access denied by user policy")

type Kicker interface{ ForceKickUser(int64) int }

// 保留断开时不足一秒的用量和令牌余额，短连接重连不能重复领取突发量。
type carry struct {
	fraction time.Duration
	buckets  [2]bucket
}

type Controller struct {
	mu       sync.Mutex
	repo     UserRepository
	logger   *slog.Logger
	Kicker   Kicker
	accounts map[int64]*account
	carry    map[int64]carry
	closed   bool
	active   sync.WaitGroup
}

func newController(repo UserRepository, logger *slog.Logger) *Controller {
	return &Controller{repo: repo, logger: logger, accounts: make(map[int64]*account), carry: make(map[int64]carry)}
}

// 一个账号共享一份计时、配额预留和两个方向的令牌桶。网络写入和等待期间不持锁。
type account struct {
	mu sync.Mutex
	store.Controls
	window           *store.Window
	refs             int
	last             time.Time
	fraction         time.Duration
	timer            *time.Timer
	stopped, deleted bool
	reserved         int64
	generation       uint64
	buckets          [2]bucket
	changed          chan struct{}
}

func (a *account) signal() { close(a.changed); a.changed = make(chan struct{}) }

func (a *account) tick(now time.Time) {
	if a.refs == 0 || a.stopped || !now.After(a.last) {
		return
	}
	until := now
	if a.Expires != nil && a.Expires.Before(until) {
		until = *a.Expires
	}
	if !until.After(a.last) {
		return
	}
	elapsed := until.Sub(a.last) + a.fraction
	seconds := int64(elapsed / time.Second)
	a.last = now
	a.fraction = elapsed % time.Second
	if a.Remaining != nil {
		if seconds > *a.Remaining {
			seconds = *a.Remaining
		}
		left := *a.Remaining - seconds
		a.Remaining = &left
	}
	a.Online += seconds
}

func (a *account) denied(now time.Time) bool {
	return a.stopped || a.Remaining != nil && *a.Remaining <= 0 ||
		a.Expires != nil && !now.Before(*a.Expires) ||
		a.Quota != nil && a.Used >= *a.Quota || !a.window.Allows(now)
}

func (e *Controller) load(ctx context.Context, u *store.User) (*account, error) {
	if u == nil || !u.IsActive() {
		return nil, ErrDenied
	}
	a := &account{Controls: u.Controls, changed: make(chan struct{})}
	if u.TemplateID != nil {
		w, err := e.repo.Window(ctx, *u.TemplateID)
		if err != nil {
			return nil, err
		}
		a.window = w
	}
	return a, nil
}

// Check 用于认证。建立 CONNECT 时再次检查，防止认证之后策略发生变化。
func (e *Controller) Check(ctx context.Context, u *store.User) error {
	e.mu.Lock()
	defer e.mu.Unlock()
	if e.closed {
		return ErrDenied
	}
	a := e.accounts[u.ID]
	if a == nil {
		var err error
		a, err = e.load(ctx, u)
		if err != nil {
			return err
		}
	}
	a.mu.Lock()
	defer a.mu.Unlock()
	now := time.Now()
	a.tick(now)
	if a.denied(now) {
		return ErrDenied
	}
	return nil
}

type Lease struct {
	controller *Controller
	id         int64
	account    *account
}

func (e *Controller) Connect(ctx context.Context, id int64) (*Lease, error) {
	e.mu.Lock()
	defer e.mu.Unlock()
	if e.closed {
		return nil, ErrDenied
	}
	a := e.accounts[id]
	if a == nil {
		u, err := e.repo.GetByID(ctx, id)
		if err != nil {
			return nil, err
		}
		a, err = e.load(ctx, u)
		if err != nil {
			return nil, err
		}
		a.fraction = e.carry[id].fraction
		a.buckets = e.carry[id].buckets
	}
	a.mu.Lock()
	defer a.mu.Unlock()
	now := time.Now()
	a.tick(now)
	if a.denied(now) {
		return nil, ErrDenied
	}
	if a.refs == 0 {
		a.last = now
	}
	a.refs++
	e.active.Add(1)
	e.accounts[id] = a
	if a.refs == 1 {
		e.enforceLocked(id, a, now)
	}
	return &Lease{e, id, a}, nil
}

func (e *Controller) saveLocked(id int64, a *account) bool {
	if a.deleted {
		return true
	}
	if err := e.repo.SaveUsage(context.Background(), id, a.Controls); err != nil {
		e.logger.Error("save user usage", "user_id", id, "error", err)
		return false
	}
	return true
}

func (l *Lease) Close() {
	e, a := l.controller, l.account
	defer e.active.Done()
	e.mu.Lock()
	defer e.mu.Unlock()
	a.mu.Lock()
	defer a.mu.Unlock()
	a.tick(time.Now())
	a.refs--
	if a.refs == 0 {
		if a.timer != nil {
			a.timer.Stop()
		}
		if a.deleted || a.fraction == 0 && a.Download == nil && a.Upload == nil {
			delete(e.carry, l.id)
		} else {
			e.carry[l.id] = carry{a.fraction, a.buckets}
		}
		if e.saveLocked(l.id, a) {
			delete(e.accounts, l.id)
		}
	}
}

func (e *Controller) kickLocked(id int64, a *account) {
	if a != nil {
		a.tick(time.Now())
		a.stopped = true
		if a.timer != nil {
			a.timer.Stop()
		}
		a.signal()
	}
	if e.Kicker != nil {
		e.Kicker.ForceKickUser(id)
	}
}

func (e *Controller) enforceLocked(id int64, a *account, now time.Time) {
	if a.refs == 0 || a.stopped {
		return
	}
	if a.denied(now) {
		e.kickLocked(id, a)
		return
	}
	// 10 秒兜底巡检之外，为更早的截止时间单独唤醒。
	if a.timer != nil {
		a.timer.Stop()
	}
	delay := 10 * time.Second
	if a.Expires != nil {
		delay = min(delay, a.Expires.Sub(now))
	}
	if a.Remaining != nil && *a.Remaining <= 10 {
		delay = min(delay, time.Duration(*a.Remaining)*time.Second-a.fraction)
	}
	if a.window != nil {
		delay = min(delay, now.Truncate(time.Minute).Add(time.Minute).Sub(now))
	}
	a.timer = time.AfterFunc(delay, func() {
		e.mu.Lock()
		defer e.mu.Unlock()
		if e.accounts[id] != a {
			return
		}
		a.mu.Lock()
		defer a.mu.Unlock()
		t := time.Now()
		a.tick(t)
		e.enforceLocked(id, a, t)
	})
}

func (e *Controller) sweep(now time.Time, flush bool) {
	e.mu.Lock()
	defer e.mu.Unlock()
	for id, a := range e.accounts {
		a.mu.Lock()
		a.tick(now)
		e.enforceLocked(id, a, now)
		if flush && e.saveLocked(id, a) && a.refs == 0 {
			delete(e.accounts, id)
		}
		a.mu.Unlock()
	}
}

func (e *Controller) Run(ctx context.Context) {
	ticker := time.NewTicker(10 * time.Second)
	defer ticker.Stop()
	for i := 1; ; i++ {
		select {
		case <-ctx.Done():
			return
		case <-ticker.C:
			e.sweep(time.Now(), i%6 == 0)
		}
	}
}

func (e *Controller) Shutdown() {
	e.mu.Lock()
	e.closed = true
	for id, a := range e.accounts {
		a.mu.Lock()
		e.kickLocked(id, a)
		a.mu.Unlock()
	}
	e.mu.Unlock()
	e.active.Wait()
	e.sweep(time.Now(), true)
}

func (e *Controller) LiveControls(id int64) store.Controls {
	e.mu.Lock()
	defer e.mu.Unlock()
	if a := e.accounts[id]; a != nil {
		a.mu.Lock()
		defer a.mu.Unlock()
		return a.Controls
	}
	return store.Controls{}
}

func (e *Controller) overlay(u *store.User) {
	e.mu.Lock()
	defer e.mu.Unlock()
	if a := e.accounts[u.ID]; a != nil {
		a.mu.Lock()
		a.tick(time.Now())
		u.Controls = a.Controls
		a.mu.Unlock()
	}
}

func (e *Controller) revoke(ids []int64, deleted bool, commit func() error) error {
	e.mu.Lock()
	defer e.mu.Unlock()
	if err := commit(); err != nil {
		return err
	}
	for _, id := range ids {
		a := e.accounts[id]
		if a != nil {
			a.mu.Lock()
			a.deleted = deleted
		}
		e.kickLocked(id, a)
		if a != nil {
			a.mu.Unlock()
		}
		if deleted {
			delete(e.carry, id)
		}
	}
	return nil
}

type bucket struct {
	rate   int64
	tokens float64
	last   time.Time
}

// 限制突发量至约 100ms，令牌不足时仅等待下一小段可写数据。
func (b *bucket) take(now time.Time, rate *int64, want int) (int, time.Duration) {
	if rate == nil {
		b.rate = 0
		return want, 0
	}
	cap := float64(max(1, *rate/10))
	if b.rate != *rate {
		b.rate = *rate
		b.tokens = cap
	} else {
		b.tokens = min(cap, b.tokens+now.Sub(b.last).Seconds()*float64(b.rate))
	}
	b.last = now
	n := min(want, int(cap))
	if b.tokens < float64(n) {
		return 0, time.Duration(math.Ceil((float64(n) - b.tokens) * float64(time.Second) / float64(b.rate)))
	}
	b.tokens -= float64(n)
	return n, 0
}

// Write 按两个方向实际成功交付的字节结算。先预留再释放短写差额，避免并发越额。
func (l *Lease) Write(ctx context.Context, dst io.Writer, p []byte, download bool) (int, error) {
	a := l.account
	total := 0
	for len(p) > 0 {
		if err := ctx.Err(); err != nil {
			return total, err
		}
		a.mu.Lock()
		now := time.Now()
		if a.denied(now) {
			a.mu.Unlock()
			return total, ErrDenied
		}
		limit := len(p)
		if a.Quota != nil {
			limit = min(limit, int(*a.Quota-a.Used-a.reserved))
		}
		rate, b := a.Upload, &a.buckets[0]
		if download {
			rate, b = a.Download, &a.buckets[1]
		}
		n, wait := 0, 50*time.Millisecond
		if limit > 0 {
			n, wait = b.take(now, rate, limit)
		}
		if n == 0 {
			changed := a.changed
			a.mu.Unlock()
			timer := time.NewTimer(wait)
			select {
			case <-ctx.Done():
				timer.Stop()
				return total, ctx.Err()
			case <-changed:
				timer.Stop()
			case <-timer.C:
			}
			continue
		}
		gen := a.generation
		a.reserved += int64(n)
		a.mu.Unlock()
		written, err := dst.Write(p[:n])
		a.mu.Lock()
		if gen == a.generation {
			a.reserved -= int64(n)
			if a.Quota != nil {
				a.Used += int64(written)
			}
		}
		exhausted := a.Quota != nil && a.Used >= *a.Quota
		a.mu.Unlock()
		total += written
		if exhausted {
			e := l.controller
			e.mu.Lock()
			a.mu.Lock()
			e.enforceLocked(l.id, a, time.Now())
			a.mu.Unlock()
			e.mu.Unlock()
			if written < len(p) {
				return total, ErrDenied
			}
		}
		if err != nil {
			return total, err
		}
		if written < n {
			return total, io.ErrShortWrite
		}
		p = p[n:]
	}
	return total, nil
}
