package ipc

import (
	"context"
	"crypto/rand"
	"errors"
	"net"
	"sync"
	"time"
)

const dataTokenTTL = 10 * time.Second

type Tokens struct {
	mu     sync.Mutex
	regs   map[[16]byte]*tokenReg
	ttl    time.Duration
	closed bool
}

type tokenReg struct {
	ch       chan net.Conn
	timer    *time.Timer
	done     chan struct{}
	consumed bool
}

func NewTokens() *Tokens {
	return newTokens(dataTokenTTL)
}

func newTokens(ttl time.Duration) *Tokens {
	return &Tokens{regs: make(map[[16]byte]*tokenReg), ttl: ttl}
}

func (t *Tokens) Register(ctx context.Context) (token [16]byte, conn <-chan net.Conn, err error) {
	if _, err = rand.Read(token[:]); err != nil {
		return token, nil, err
	}
	ch := make(chan net.Conn, 1)
	r := &tokenReg{ch: ch, done: make(chan struct{})}

	t.mu.Lock()
	if t.closed {
		t.mu.Unlock()
		return token, nil, errors.New("ipc: token registry closed")
	}
	r.timer = time.AfterFunc(t.ttl, func() { t.expire(token) })
	t.regs[token] = r
	t.mu.Unlock()

	if ctx != nil {
		go func() {
			select {
			case <-ctx.Done():
				t.expire(token)
			case <-r.done:
			}
		}()
	}
	return token, ch, nil
}

func (t *Tokens) expire(token [16]byte) {
	t.mu.Lock()
	defer t.mu.Unlock()
	r, ok := t.regs[token]
	if !ok || r.consumed {
		return
	}
	r.consumed = true
	delete(t.regs, token)
	close(r.ch)
	close(r.done)
}

func (t *Tokens) acceptData(conn net.Conn, tok []byte) {
	var key [16]byte
	copy(key[:], tok)

	t.mu.Lock()
	r, ok := t.regs[key]
	if ok && !r.consumed {
		r.consumed = true
		delete(t.regs, key)
		r.timer.Stop()
		close(r.done)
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
			r.timer.Stop()
			close(r.ch)
			close(r.done)
		}
	}
}
