package ipc

import (
	"context"
	"crypto/rand"
	"errors"
	"net"
	"sync"
	"time"
)

// dataTokenTTL is how long a registered data token may remain unused before
// it is invalidated.
const dataTokenTTL = 10 * time.Second

// Tokens issues single-use, short-lived tokens that authenticate raw data
// sockets against the server (mode 2, 16-byte token). A registered token
// yields exactly one delivered connection and is invalidated on delivery,
// expiry, cancellation, or registry shutdown.
type Tokens struct {
	mu     sync.Mutex
	regs   map[[16]byte]*tokenReg
	ttl    time.Duration
	closed bool
}

type tokenReg struct {
	ch       chan net.Conn
	timer    *time.Timer
	done     chan struct{} // closed when consumed/expired/canceled; stops the ctx watcher
	consumed bool
}

// NewTokens returns a token registry with the default 10-second TTL.
func NewTokens() *Tokens {
	return newTokens(dataTokenTTL)
}

// newTokens is the internal constructor with a configurable TTL, used by
// tests for deterministic expiry.
func newTokens(ttl time.Duration) *Tokens {
	return &Tokens{regs: make(map[[16]byte]*tokenReg), ttl: ttl}
}

// Register issues a fresh single-use token and returns a channel that receives
// exactly one net.Conn when a data connection authenticates with the token.
// The channel is closed if the registration expires, is canceled via ctx, or
// the registry shuts down, so a receiver can select on it and ctx alike.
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

// expire invalidates a registration if it is still live, waking its waiter by
// closing the delivery channel.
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

// acceptData authenticates a data connection against the registry and hands
// the raw connection to the matching registration. It is called by Serve for
// mode-2 connections; failures close conn without an ack.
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

// Close shuts the registry down: it invalidates every outstanding
// registration promptly (closing their channels and stopping their timers)
// and rejects all subsequent Register calls. Already-delivered connections are
// the caller's to close.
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
