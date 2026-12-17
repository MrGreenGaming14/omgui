package ipc

import (
	"bytes"
	"context"
	"encoding/binary"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net"
	"reflect"
	"strings"
	"sync"
	"testing"
	"time"
)

func FuzzReadFrame(f *testing.F) {
	f.Add([]byte{})
	f.Add([]byte{0, 0, 0, 0})
	f.Add(binary.BigEndian.AppendUint32(nil, MaxFrameSize+1))
	for _, payload := range []string{
		`{"id":1,"method":"echo","params":"hello"}`,
		`{"id":1,"result":"hello"}`,
		`{"id":2,"error":{"code":"PermissionDenied","msg":"deny"}}`,
		`{"event":"evt","data":{"a":1}}`,
		`{`,
	} {
		f.Add(append(binary.BigEndian.AppendUint32(nil, uint32(len(payload))), payload...))
	}
	f.Fuzz(func(t *testing.T, data []byte) {
		first, err := readFrame(bytes.NewReader(data))
		if err != nil {
			return
		}
		var wire bytes.Buffer
		if err := writeFrame(&wire, first); err != nil {
			t.Fatal(err)
		}
		second, err := readFrame(&wire)
		if err != nil {
			t.Fatal(err)
		}
		if wire.Len() != 0 {
			t.Fatalf("frame left %d unread bytes", wire.Len())
		}
		for _, raw := range []*json.RawMessage{&first.Params, &first.Result, &first.Data} {
			if *raw != nil {
				*raw, err = json.Marshal(*raw)
				if err != nil {
					t.Fatal(err)
				}
			}
		}
		if !reflect.DeepEqual(first, second) {
			t.Fatalf("frame round trip: got %+v, want %+v", second, first)
		}
	})
}

type testServer struct {
	addr     string
	secret   [32]byte
	tokens   *Tokens
	ln       net.Listener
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
	ts.ln = ln
	ts.addr = ln.Addr().String()
	ctx, cancel := context.WithCancel(context.Background())
	ts.cancel = cancel
	go func() { ts.serveErr <- Serve(ctx, ln, ts.secret, onControl, tokens) }()
	t.Cleanup(func() {
		cancel()
		ln.Close()
		select {
		case err := <-ts.serveErr:
			if err != nil && !errors.Is(err, context.Canceled) && !errors.Is(err, net.ErrClosed) {
				t.Errorf("serve exited with error: %v", err)
			}
		case <-time.After(3 * time.Second):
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
	p.Handle("sum", func(ctx context.Context, params json.RawMessage) (any, error) {
		var v []int
		if err := json.Unmarshal(params, &v); err != nil {
			return nil, &RPCError{Code: ErrcInvalidParams, Msg: err.Error()}
		}
		return v[0] + v[1], nil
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

	var n int
	if err := p.Call(ctx, "sum", []int{20, 22}, &n); err != nil {
		t.Fatalf("sum: %v", err)
	}
	if n != 42 {
		t.Fatalf("sum = %d, want 42", n)
	}

	err := p.Call(ctx, "deny", nil, nil)
	re, ok := err.(*RPCError)
	if !ok || re.Code != ErrcPermissionDenied {
		t.Fatalf("deny err = %#v, want PermissionDenied", err)
	}

	err = p.Call(ctx, "boom", nil, nil)
	re, ok = err.(*RPCError)
	if !ok || re.Code != ErrcInternal {
		t.Fatalf("boom err = %#v, want Internal", err)
	}

	err = p.Call(ctx, "missing", nil, nil)
	re, ok = err.(*RPCError)
	if !ok || re.Code != ErrcMethodNotFound {
		t.Fatalf("missing err = %#v, want MethodNotFound", err)
	}

	if err := p.Notify("evt", map[string]any{"a": 1}); err != nil {
		t.Fatalf("notify: %v", err)
	}
}

func TestConcurrentCalls(t *testing.T) {
	ts := startTestServer(t, runEchoHandlers)
	p := dialControl(t, ts)
	go p.Run(context.Background())
	defer p.Close()

	const n = 64
	var wg sync.WaitGroup
	errs := make(chan error, n)
	for i := range n {
		wg.Add(1)
		go func(i int) {
			defer wg.Done()
			if i%7 == 0 {
				if err := p.Notify("tick", i); err != nil {
					errs <- err
				}
			}
			var got string
			want := fmt.Sprintf("msg-%03d", i)
			if err := p.Call(context.Background(), "echo", want, &got); err != nil {
				errs <- err
				return
			}
			if got != want {
				errs <- fmt.Errorf("call %d: got %q, want %q", i, got, want)
			}
		}(i)
	}
	wg.Wait()
	close(errs)
	for err := range errs {
		t.Error(err)
	}
}

func TestBidirectionalIDs(t *testing.T) {
	ts := startTestServer(t, func(p *Peer) {
		p.Handle("roundtrip", func(ctx context.Context, params json.RawMessage) (any, error) {
			var s string
			if err := json.Unmarshal(params, &s); err != nil {
				return nil, err
			}
			var reply string
			if err := p.Call(ctx, "client.echo", s, &reply); err != nil {
				return nil, err
			}
			return "server:" + reply, nil
		})
	})
	p := dialControl(t, ts)
	p.Handle("client.echo", func(ctx context.Context, params json.RawMessage) (any, error) {
		return params, nil
	})
	go p.Run(context.Background())
	defer p.Close()

	const n = 12
	var wg sync.WaitGroup
	errs := make(chan error, n)
	for i := range n {
		wg.Add(1)
		go func(i int) {
			defer wg.Done()
			var got string
			want := fmt.Sprintf("server:ping-%d", i)
			if err := p.Call(context.Background(), "roundtrip", fmt.Sprintf("ping-%d", i), &got); err != nil {
				errs <- err
				return
			}
			if got != want {
				errs <- fmt.Errorf("call %d: got %q, want %q", i, got, want)
			}
		}(i)
	}
	wg.Wait()
	close(errs)
	for err := range errs {
		t.Error(err)
	}
}

func TestLargeFrame(t *testing.T) {
	ts := startTestServer(t, runEchoHandlers)
	p := dialControl(t, ts)
	go p.Run(context.Background())
	defer p.Close()

	big := strings.Repeat("x", 4<<20)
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
	if _, err := io.ReadFull(conn, b[:]); err == nil {
		t.Fatal("oversized frame was accepted")
	}
}

func TestCallCancellation(t *testing.T) {
	started := make(chan struct{})
	release := make(chan struct{})
	defer close(release)
	ts := startTestServer(t, func(p *Peer) {
		p.Handle("gate", func(ctx context.Context, params json.RawMessage) (any, error) {
			close(started)
			select {
			case <-release:
				return "ok", nil
			case <-ctx.Done():
				return nil, ctx.Err()
			}
		})
		runEchoHandlers(p)
	})
	p := dialControl(t, ts)
	go p.Run(context.Background())
	defer p.Close()

	ctx, cancel := context.WithTimeout(context.Background(), 200*time.Millisecond)
	defer cancel()
	if err := p.Call(ctx, "gate", nil, nil); err == nil {
		t.Fatal("expected canceled call to fail")
	}
	select {
	case <-started:
	case <-time.After(2 * time.Second):
		t.Fatal("handler never started")
	}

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

	ts.cancel()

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

	wrong := ts.secret
	wrong[0] ^= 0xff
	if err := rawDial(append([]byte{authControl}, wrong[:]...)); err == nil {
		t.Fatal("connection with wrong secret was accepted")
	}

	if err := rawDial([]byte{0x7f}); err == nil {
		t.Fatal("unknown auth mode was accepted")
	}

	p := dialControl(t, ts)
	go p.Run(context.Background())
	defer p.Close()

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

	cancel()
	select {
	case err := <-serveErr:
		if !errors.Is(err, context.Canceled) {
			t.Fatalf("serve error = %v, want context.Canceled", err)
		}
	case <-time.After(3 * time.Second):
		t.Fatal("serve did not return after context cancellation")
	}

	if _, err := net.Dial("tcp", ln.Addr().String()); err == nil {
		t.Fatal("listener still accepting connections after cancel")
	}
}
