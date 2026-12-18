package ipc

import (
	"context"
	"crypto/rand"
	"errors"
	"net"
	"sync"
	"time"
)

const (
	dataTokenTTL     = 10 * time.Second
	defaultMaxTokens = 512
)

var (
	ErrTokensClosed = errors.New("ipc: token registry closed")
	ErrTokensFull = errors.New("ipc: token registry full")
)

type Tokens struct {
	mu      sync.Mutex
	regs    map[[16]byte]*tokenReg
	ttl     time.Duration
	maxRegs int
	closed  bool
}

type tokenReg struct {
	ch       chan net.Conn
	timer    *time.Timer
	stop     func() bool
	consumed bool
}

func NewTokens() *Tokens {
	return newTokensWithLimit(dataTokenTTL, defaultMaxTokens)
}

func newTokens(ttl time.Duration) *Tokens {
	return newTokensWithLimit(ttl, defaultMaxTokens)
}

func newTokensWithLimit(ttl time.Duration, maxRegs int) *Tokens {
	return &Tokens{regs: make(map[[16]byte]*tokenReg), ttl: ttl, maxRegs: maxRegs}
}

func (t *Tokens) Register(ctx context.Context) (token [16]byte, conn <-chan net.Conn, err error) {
	if ctx != nil && ctx.Err() != nil {
		return token, nil, ctx.Err()
	}
	if _, err = rand.Read(token[:]); err != nil {
		return token, nil, err
	}
	ch := make(chan net.Conn, 1)
	r := &tokenReg{ch: ch}

	t.mu.Lock()
	if t.closed {
		t.mu.Unlock()
		return token, nil, ErrTokensClosed
	}
	if t.maxRegs > 0 && len(t.regs) >= t.maxRegs {
		t.mu.Unlock()
		return token, nil, ErrTokensFull
	}
	r.timer = time.AfterFunc(t.ttl, func() { t.expire(token) })
	if ctx != nil {
		r.stop = context.AfterFunc(ctx, func() { t.expire(token) })
	}
	t.regs[token] = r
	t.mu.Unlock()

	return token, ch, nil
}

func (t *Tokens) Cancel(token [16]byte) bool {
	return t.expire(token)
}

func (t *Tokens) expire(token [16]byte) bool {
	t.mu.Lock()
	defer t.mu.Unlock()
	r, ok := t.regs[token]
	if !ok || r.consumed {
		return false
	}
	r.consumed = true
	delete(t.regs, token)
	if r.timer != nil {
		r.timer.Stop()
	}
	if r.stop != nil {
		r.stop()
	}
	close(r.ch)
	return true
}

func (t *Tokens) acceptData(conn net.Conn, tok []byte) {
	var key [16]byte
	copy(key[:], tok)

	t.mu.Lock()
	r, ok := t.regs[key]
	if ok && !r.consumed {
		r.consumed = true
		delete(t.regs, key)
		if r.timer != nil {
			r.timer.Stop()
		}
		if r.stop != nil {
			r.stop()
		}
	} else {
		ok = false
	}
	t.mu.Unlock()

	if !ok {
		conn.Close()
		return
	}
	if err := ack(conn); err != nil {
		conn.Close()
		close(r.ch)
		return
	}
	r.ch <- conn
}

func (t *Tokens) Close() {
	t.mu.Lock()
	defer t.mu.Unlock()
	t.closed = true
	for tok, r := range t.regs {
		if !r.consumed {
			r.consumed = true
			delete(t.regs, tok)
			if r.timer != nil {
				r.timer.Stop()
			}
			if r.stop != nil {
				r.stop()
			}
			close(r.ch)
		}
	}
}
