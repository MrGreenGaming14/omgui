package ipc

import (
	"context"
	"encoding/binary"
	"encoding/json"
	"errors"
	"io"
	"net"
	"strings"
	"testing"
	"time"
)

type testServer struct {
	addr     string
	secret   [32]byte
	tokens   *Tokens
	cancel   context.CancelFunc
	serveErr chan error
}

func startTestServer(t *testing.T, onControl func(*Peer)) *testServer {
	t.Helper()
	return startTestServerTokens(t, onControl, NewTokens())
}

func startTestServerTokens(t *testing.T, onControl func(*Peer), tokens *Tokens) *testServer {
	t.Helper()
	ts := &testServer{
		tokens:   tokens,
		serveErr: make(chan error, 1),
	}
	for i := range ts.secret {
		ts.secret[i] = byte(i + 1)
	}
	ln, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	ts.addr = ln.Addr().String()
	ctx, cancel := context.WithCancel(context.Background())
	ts.cancel = cancel
	go func() {
		defer close(ts.serveErr) // Cleanup may run after the test consumed the result.
		ts.serveErr <- Serve(ctx, ln, ts.secret, onControl, tokens)
	}()
	t.Cleanup(func() {
		cancel()
		ln.Close()
		select {
		case err := <-ts.serveErr:
			if err != nil && !errors.Is(err, context.Canceled) && !errors.Is(err, net.ErrClosed) {
				t.Errorf("serve exited with error: %v", err)
			}
		case <-time.After(3 * time.Second):
			t.Error("serve did not return during cleanup")
		}
	})
	return ts
}

func dialControl(t *testing.T, ts *testServer) *Peer {
	t.Helper()
	conn, err := net.Dial("tcp", ts.addr)
	if err != nil {
		t.Fatal(err)
	}
	p, err := DialControl(conn, ts.secret)
	if err != nil {
		t.Fatalf("DialControl: %v", err)
	}
	return p
}

func runEchoHandlers(p *Peer) {
	p.Handle("echo", func(ctx context.Context, params json.RawMessage) (any, error) {
		var s string
		if err := json.Unmarshal(params, &s); err != nil {
			return nil, &RPCError{Code: ErrcInvalidParams, Msg: err.Error()}
		}
		return s, nil
	})
	p.Handle("deny", func(ctx context.Context, params json.RawMessage) (any, error) {
		return nil, &RPCError{Code: ErrcPermissionDenied, Msg: "not allowed"}
	})
	p.Handle("boom", func(ctx context.Context, params json.RawMessage) (any, error) {
		return nil, errors.New("kaboom")
	})
}

func TestLoopbackRPC(t *testing.T) {
	ts := startTestServer(t, runEchoHandlers)
	p := dialControl(t, ts)
	go p.Run(context.Background())
	defer p.Close()
	ctx := context.Background()

	var s string
	if err := p.Call(ctx, "echo", "hello", &s); err != nil {
		t.Fatalf("echo: %v", err)
	}
	if s != "hello" {
		t.Fatalf("echo = %q, want %q", s, "hello")
	}

	for method, want := range map[string]string{"deny": ErrcPermissionDenied, "boom": ErrcInternal, "missing": ErrcMethodNotFound} {
		err := p.Call(ctx, method, nil, nil)
		if re, ok := err.(*RPCError); !ok || re.Code != want {
			t.Fatalf("%s: got %#v, want %s", method, err, want)
		}
	}
}

func TestBidirectionalIDs(t *testing.T) {
	// Both peers start at ID 1. Hold its callback until ID 2 has returned in both directions.
	started, release := make(chan struct{}), make(chan struct{})
	ts := startTestServer(t, func(p *Peer) {
		p.Handle("roundtrip", func(ctx context.Context, params json.RawMessage) (any, error) {
			var reply string
			if err := p.Call(ctx, "client.echo", params, &reply); err != nil {
				return nil, err
			}
			return "server:" + reply, nil
		})
	})
	p := dialControl(t, ts)
	ctx, cancel := context.WithTimeout(t.Context(), 3*time.Second)
	defer cancel()
	defer p.Close()
	p.Handle("client.echo", func(_ context.Context, params json.RawMessage) (any, error) {
		if string(params) == `"first"` {
			close(started)
			select {
			case <-release:
			case <-ctx.Done():
				return nil, ctx.Err()
			}
		}
		return params, nil
	})
	go p.Run(ctx)
	var first, second string
	done := make(chan error, 1)
	go func() { done <- p.Call(ctx, "roundtrip", "first", &first) }()
	select {
	case <-started:
	case <-ctx.Done():
		t.Fatal("first callback never arrived")
	}
	if err := p.Notify("tick", 1); err != nil {
		t.Fatal(err)
	}
	if err := p.Call(ctx, "roundtrip", "second", &second); err != nil || second != "server:second" {
		t.Fatalf("second reply = %q, %v", second, err)
	}
	close(release)
	if err := <-done; err != nil || first != "server:first" {
		t.Fatalf("first reply = %q, %v", first, err)
	}
}

func TestLargeFrame(t *testing.T) {
	ts := startTestServer(t, runEchoHandlers)
	p := dialControl(t, ts)
	go p.Run(context.Background())
	defer p.Close()

	big := strings.Repeat("x", 128<<10) // Exceed a 64 KiB buffer without approaching the 16 MiB frame limit.
	var got string
	if err := p.Call(context.Background(), "echo", big, &got); err != nil {
		t.Fatalf("echo big: %v", err)
	}
	if got != big {
		t.Fatalf("echo big: got %d bytes, want %d", len(got), len(big))
	}
}

func TestOversizeFrameRejected(t *testing.T) {
	ts := startTestServer(t, runEchoHandlers)

	// Authenticate on the raw connection so a malformed frame can be crafted.
	conn, err := net.Dial("tcp", ts.addr)
	if err != nil {
		t.Fatal(err)
	}
	defer conn.Close()
	if _, err := conn.Write(append([]byte{authControl}, ts.secret[:]...)); err != nil {
		t.Fatal(err)
	}
	if err := conn.SetReadDeadline(time.Now().Add(2 * time.Second)); err != nil {
		t.Fatal(err)
	}
	var ack [1]byte
	if _, err := io.ReadFull(conn, ack[:]); err != nil {
		t.Fatalf("control auth failed: %v", err)
	}
	conn.SetReadDeadline(time.Time{})

	var hdr [4]byte
	binary.BigEndian.PutUint32(hdr[:], uint32(MaxFrameSize+1))
	if _, err := conn.Write(hdr[:]); err != nil {
		t.Fatal(err)
	}
	if err := conn.SetReadDeadline(time.Now().Add(2 * time.Second)); err != nil {
		t.Fatal(err)
	}
	var b [1]byte
	if _, err := io.ReadFull(conn, b[:]); !errors.Is(err, io.EOF) {
		t.Fatalf("expected peer to close after oversized header, got %v", err)
	}
}

func TestCallCancellation(t *testing.T) {
	ctx, cancel := context.WithTimeout(t.Context(), 3*time.Second)
	defer cancel()
	ts := startTestServer(t, func(p *Peer) {
		p.Handle("gate", func(server context.Context, params json.RawMessage) (any, error) {
			cancel() // Cancel an in-flight call, not one still waiting to be sent.
			<-server.Done()
			return nil, server.Err()
		})
		runEchoHandlers(p)
	})
	p := dialControl(t, ts)
	go p.Run(t.Context())
	defer p.Close()

	if err := p.Call(ctx, "gate", nil, nil); !errors.Is(err, context.Canceled) {
		t.Fatalf("expected cancellation, got %v", err)
	}

	// The peer remains fully usable after a canceled call.
	var s string
	if err := p.Call(context.Background(), "echo", "still-alive", &s); err != nil {
		t.Fatalf("echo after cancel: %v", err)
	}
	if s != "still-alive" {
		t.Fatalf("got %q", s)
	}
}

func TestShutdownCancelsHandlersAndCalls(t *testing.T) {
	started := make(chan struct{})
	handlerDone := make(chan struct{})
	ts := startTestServer(t, func(p *Peer) {
		p.Handle("gate", func(ctx context.Context, params json.RawMessage) (any, error) {
			close(started)
			<-ctx.Done()
			close(handlerDone)
			return nil, ctx.Err()
		})
	})
	p := dialControl(t, ts)
	go p.Run(context.Background())

	callErr := make(chan error, 1)
	go func() { callErr <- p.Call(context.Background(), "gate", nil, nil) }()
	select {
	case <-started:
	case <-time.After(2 * time.Second):
		t.Fatal("handler never started")
	}

	ts.cancel() // server shutdown

	select {
	case <-handlerDone:
	case <-time.After(2 * time.Second):
		t.Fatal("handler context was not canceled")
	}
	select {
	case err := <-callErr:
		if err == nil {
			t.Fatal("call succeeded during shutdown")
		}
	case <-time.After(2 * time.Second):
		t.Fatal("pending call did not return")
	}
	select {
	case <-p.Done():
	case <-time.After(2 * time.Second):
		t.Fatal("peer did not finish")
	}
}

func TestAuthRejection(t *testing.T) {
	ts := startTestServer(t, runEchoHandlers)

	rawDial := func(payload []byte) error {
		conn, err := net.Dial("tcp", ts.addr)
		if err != nil {
			t.Fatal(err)
		}
		defer conn.Close()
		if _, err := conn.Write(payload); err != nil {
			t.Fatal(err)
		}
		if err := conn.SetReadDeadline(time.Now().Add(2 * time.Second)); err != nil {
			t.Fatal(err)
		}
		var ack [1]byte
		_, err = io.ReadFull(conn, ack[:])
		return err
	}

	// Wrong secret must be closed without an ack.
	wrong := ts.secret
	wrong[0] ^= 0xff
	if err := rawDial(append([]byte{authControl}, wrong[:]...)); err == nil {
		t.Fatal("connection with wrong secret was accepted")
	}

	// Unknown mode byte must be closed.
	if err := rawDial([]byte{0x7f}); err == nil {
		t.Fatal("unknown auth mode was accepted")
	}

	// A valid control session must still be possible afterwards.
	p := dialControl(t, ts)
	go p.Run(context.Background())
	defer p.Close()

	// A second control session must be rejected even with the correct secret.
	if err := rawDial(append([]byte{authControl}, ts.secret[:]...)); err == nil {
		t.Fatal("second control session was accepted")
	}

	var s string
	if err := p.Call(context.Background(), "echo", "ok", &s); err != nil {
		t.Fatalf("first session broken by rejected second: %v", err)
	}
}

func TestServeReturnsAfterControlSession(t *testing.T) {
	ts := startTestServer(t, nil)
	p := dialControl(t, ts)
	go p.Run(context.Background())
	p.Close()
	select {
	case err := <-ts.serveErr:
		if err != nil {
			t.Fatalf("serve error: %v", err)
		}
	case <-time.After(3 * time.Second):
		t.Fatal("serve did not return after the control session ended")
	}
}

func TestServeCancelInterruptsIdleAccept(t *testing.T) {
	ln, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { ln.Close() })
	var secret [32]byte
	for i := range secret {
		secret[i] = byte(i + 1)
	}
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	serveErr := make(chan error, 1)
	go func() { serveErr <- Serve(ctx, ln, secret, nil, nil) }()

	// Cancel before any control connection authenticates: Serve is blocked in
	// Accept and must still return promptly, closing the listener.
	cancel()
	select {
	case err := <-serveErr:
		if !errors.Is(err, context.Canceled) {
			t.Fatalf("serve error = %v, want context.Canceled", err)
		}
	case <-time.After(3 * time.Second):
		t.Fatal("serve did not return after context cancellation")
	}

	// The listener must be closed so a fresh daemon can rebind.
	if _, err := net.Dial("tcp", ln.Addr().String()); err == nil {
		t.Fatal("listener still accepting connections after cancel")
	}
}
