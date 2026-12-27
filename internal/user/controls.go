package user

import (
	"context"
	"errors"
	"fmt"
	"time"

	"socks5proxy/internal/store"
)

var ErrControls = errors.New("invalid controls")

// 空模式与 keep 一样，编辑某一项不会覆盖其他项。
type Change struct {
	Mode     string     `json:"mode"`
	Value    *int64     `json:"value"`
	Append   bool       `json:"append"`
	Reset    bool       `json:"reset"`
	At       *time.Time `json:"at"`
	Download *int64     `json:"download"`
	Upload   *int64     `json:"upload"`
}

type Patch struct {
	Duration Change `json:"duration"`
	Expiry   Change `json:"expiry"`
	Quota    Change `json:"quota"`
	Rate     Change `json:"rate"`
	Window   Change `json:"window"`
}

const MaxValue int64 = 1<<53 - 1

func positive(n *int64) bool { return n != nil && *n > 0 && *n <= MaxValue }

func (p Patch) Apply(c *store.Controls) error {
	for _, v := range []Change{p.Duration, p.Expiry, p.Quota, p.Rate, p.Window} {
		if v.Mode != "" && v.Mode != "keep" && v.Mode != "clear" && v.Mode != "set" {
			return fmt.Errorf("%w: 未知设置方式", ErrControls)
		}
	}
	switch v := p.Duration; v.Mode {
	case "clear":
		c.Remaining = nil
	case "set":
		if v.Value == nil || *v.Value < 0 || *v.Value > MaxValue {
			return fmt.Errorf("%w: 时长无效", ErrControls)
		}
		n := *v.Value
		if v.Append && c.Remaining != nil {
			n += *c.Remaining
		}
		if n > MaxValue {
			return fmt.Errorf("%w: 时长超限", ErrControls)
		}
		c.Remaining = &n
	}
	switch v := p.Expiry; v.Mode {
	case "clear":
		c.Expires = nil
	case "set":
		if v.At == nil || v.At.IsZero() {
			return fmt.Errorf("%w: 到期时间无效", ErrControls)
		}
		at := v.At.UTC()
		c.Expires = &at
	}
	switch v := p.Quota; v.Mode {
	case "clear":
		c.Quota = nil
	case "set":
		if !positive(v.Value) {
			return fmt.Errorf("%w: 配额必须大于零", ErrControls)
		}
		c.Quota = v.Value
		if v.Reset {
			c.Used = 0
		}
	}
	switch v := p.Rate; v.Mode {
	case "clear":
		c.Download, c.Upload = nil, nil
	case "set":
		if (v.Download == nil && v.Upload == nil) || (v.Download != nil && !positive(v.Download)) || (v.Upload != nil && !positive(v.Upload)) {
			return fmt.Errorf("%w: 限速无效", ErrControls)
		}
		c.Download, c.Upload = v.Download, v.Upload
	}
	switch v := p.Window; v.Mode {
	case "clear":
		c.TemplateID = nil
	case "set":
		if !positive(v.Value) {
			return fmt.Errorf("%w: 请选择时段模板", ErrControls)
		}
		c.TemplateID = v.Value
	}
	return nil
}

func (s *UserService) BatchControls(ctx context.Context, ids []int64, p Patch) error {
	if _, err := s.change(ctx, ids, p, nil); err != nil {
		return err
	}
	if s.auditSvc != nil {
		detail := fmt.Sprintf("users=%v duration=%s append=%t expiry=%s quota=%s reset=%t rate=%s window=%s", ids, p.Duration.Mode, p.Duration.Append, p.Expiry.Mode, p.Quota.Mode, p.Quota.Reset, p.Rate.Mode, p.Window.Mode)
		_ = s.auditSvc.LogBatchAction(context.WithoutCancel(ctx), "user_batch_controls", detail)
	}
	return nil
}

func (s *UserService) Windows(ctx context.Context) ([]*store.Window, error) {
	return s.userRepo.Windows(ctx)
}
func (s *UserService) Window(ctx context.Context, id int64) (*store.Window, error) {
	return s.userRepo.Window(ctx, id)
}

func (s *UserService) SaveWindow(ctx context.Context, w *store.Window, remove bool) error {
	e := s.Controller
	e.mu.Lock()
	defer e.mu.Unlock()
	if err := s.userRepo.SaveWindow(ctx, w, remove); err != nil {
		return err
	}
	for id, a := range e.accounts {
		a.mu.Lock()
		if a.TemplateID != nil && *a.TemplateID == w.ID {
			a.tick(time.Now())
			if remove {
				a.TemplateID = nil
				a.window = nil
			} else {
				snapshot := *w
				snapshot.Rules = append([]string(nil), w.Rules...)
				a.window = &snapshot
			}
			e.enforceLocked(id, a, time.Now())
		}
		a.mu.Unlock()
	}
	if s.auditSvc != nil {
		_ = s.auditSvc.LogAction(ctx, "time_window_update", "template", fmt.Sprint(w.ID), fmt.Sprintf("delete=%t", remove))
	}
	return nil
}

func (s *UserService) change(ctx context.Context, ids []int64, p Patch, edit func(*store.User) error) ([]*store.User, error) {
	e := s.Controller
	e.mu.Lock()
	defer e.mu.Unlock()
	if err := p.Apply(&store.Controls{}); err != nil {
		return nil, err
	}
	var window *store.Window
	if p.Window.Mode == "set" {
		var err error
		window, err = s.Window(ctx, *p.Window.Value)
		if err != nil {
			return nil, fmt.Errorf("%w: 模板不存在", ErrControls)
		}
	}
	now := time.Now()
	locked := map[int64]*account{}
	for _, id := range ids {
		if a := e.accounts[id]; a != nil && locked[id] == nil {
			a.mu.Lock()
			defer a.mu.Unlock()
			locked[id] = a
			a.tick(now)
		}
	}
	changed, err := s.userRepo.ChangeControls(ctx, ids, func(u *store.User) error {
		if a := locked[u.ID]; a != nil {
			u.Controls = a.Controls
		}
		if edit != nil {
			if err := edit(u); err != nil {
				return err
			}
		}
		return p.Apply(&u.Controls)
	})
	if err != nil {
		return nil, err
	}
	for _, u := range changed {
		if p.Duration.Mode == "set" && !p.Duration.Append || p.Duration.Mode == "clear" {
			if c, ok := e.carry[u.ID]; ok {
				c.fraction = 0
				e.carry[u.ID] = c
			}
		}
		if a := locked[u.ID]; a != nil {
			a.Controls = u.Controls
			if p.Window.Mode == "set" || p.Window.Mode == "clear" {
				a.window = window
			}
			if p.Duration.Mode == "set" && !p.Duration.Append || p.Duration.Mode == "clear" {
				a.fraction = 0
			}
			if p.Rate.Mode == "clear" {
				a.buckets = [2]bucket{}
			}
			if p.Quota.Mode == "set" && p.Quota.Reset {
				a.generation++
				a.reserved = 0
			}
			a.signal()
			e.enforceLocked(u.ID, a, now)
		}
	}
	return changed, nil
}
