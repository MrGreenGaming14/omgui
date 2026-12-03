package p2p

import (
	"context"
	"crypto/ed25519"
	"errors"
	"net"
	"time"
)

func (s *Service) requestTailnetRefresh() {
	select {
	case s.refresh <- struct{}{}:
	default:
	}
}

func (s *Service) refreshTailnetListener() {
	s.mu.Lock()
	defer s.mu.Unlock()
	ep := s.epoch
	if ep == nil {
		return
	}
	generation, running := s.tailnet.Running()
	if ep.listener != nil && (!running || ep.listenerGeneration != generation) {
		_ = ep.listener.Close()
		ep.listener = nil
	}
	if !running || ep.listener != nil {
		return
	}
	tr := ep.tr
	_, tcp := tr.Addresses()
	listener, err := s.tailnet.Listen(addrPort(tcp))
	if err != nil {
		return
	}
	ep.listener, ep.listenerGeneration = listener, generation
	tr.wg.Add(1)
	go tr.acceptTCP(tcpListener{Listener: listener, classify: s.tailnet.Kind})
}

// Use the same TLS and yamux handshake for LAN and tailnet TCP. A tailnet
// address is never sent to the OS resolver while the embedded route is active.
func (s *Service) dial(ctx context.Context, tr *Transport, expected ed25519.PublicKey, hints []string, alpn string) (*Conn, error) {
	var lan, tail []string
	for _, hint := range hints {
		host, _, err := net.SplitHostPort(hint)
		if err == nil && s.tailnet.Matches(host, false) {
			tail = append(tail, hint)
		} else {
			lan = append(lan, hint)
		}
	}
	if len(tail) == 0 {
		return tr.Dial(ctx, expected, lan, alpn)
	}
	tailDial := func(ctx context.Context) (*Conn, error) {
		var errs []error
		for _, hint := range tail {
			perDial, cancel := context.WithTimeout(ctx, 5*time.Second)
			raw, err := s.tailnet.Dial(perDial, "tcp", hint)
			if err == nil {
				var conn *Conn
				conn, err = tr.handshakeTCP(perDial, raw, expected, hint, alpn, s.tailnet.Kind(raw.RemoteAddr()))
				if err == nil {
					cancel()
					return conn, nil
				}
			}
			cancel()
			errs = append(errs, err)
		}
		return nil, errors.Join(errs...)
	}
	if len(lan) == 0 {
		return tailDial(ctx)
	}

	ctx, cancel := context.WithCancel(ctx)
	defer cancel()
	type outcome struct {
		conn *Conn
		err  error
	}
	results := make(chan outcome)
	start := func(dial func(context.Context) (*Conn, error)) {
		go func() {
			conn, err := dial(ctx)
			select {
			case results <- outcome{conn, err}:
			case <-ctx.Done():
				if conn != nil {
					_ = conn.Close(0, "another route connected")
				}
			}
		}()
	}
	start(tailDial)
	start(func(ctx context.Context) (*Conn, error) { return tr.Dial(ctx, expected, lan, alpn) })
	var errs []error
	for range 2 {
		select {
		case result := <-results:
			if result.err == nil {
				return result.conn, nil
			}
			errs = append(errs, result.err)
		case <-ctx.Done():
			return nil, ctx.Err()
		}
	}
	return nil, errors.Join(errs...)
}
