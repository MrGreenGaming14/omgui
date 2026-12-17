package ipc

import (
	"bytes"
	"context"
	"crypto/rand"
	"errors"
	"fmt"
	"io"
	"net"
	"testing"
	"time"
)

func rawDataConn(t *testing.T, addr string, token [16]byte) net.Conn {
	t.Helper()
	conn, err := net.Dial("tcp", addr)
	if err != nil {
		t.Fatal(err)
	}
	if _, err := conn.Write(append([]byte{authData}, token[:]...)); err != nil {
		t.Fatal(err)
	}
	if err := conn.SetReadDeadline(time.Now().Add(2 * time.Second)); err != nil {
		t.Fatal(err)
	}
	var ack [1]byte
	if _, err := io.ReadFull(conn, ack[:]); err != nil {
		conn.Close()
		t.Fatalf("data auth failed: %v", err)
	}
	conn.SetReadDeadline(time.Time{})
	return conn
}

func expectRejected(t *testing.T, addr string, token [16]byte, why string) {
	t.Helper()
	conn, err := net.Dial("tcp", addr)
	if err != nil {
		t.Fatal(err)
	}
	defer conn.Close()
	if _, err := conn.Write(append([]byte{authData}, token[:]...)); err != nil {
		t.Fatal(err)
	}
	if err := conn.SetReadDeadline(time.Now().Add(2 * time.Second)); err != nil {
		t.Fatal(err)
	}
	var ack [1]byte
	if _, err := io.ReadFull(conn, ack[:]); err == nil {
		t.Fatalf("%s: connection was accepted", why)
	}
}

func TestTokenSingleUse(t *testing.T) {
	ts := startTestServer(t, nil)
	token, ch, err := ts.tokens.Register(context.Background())
	if err != nil {
		t.Fatal(err)
	}

	c1 := rawDataConn(t, ts.addr, token)
	defer c1.Close()

	expectRejected(t, ts.addr, token, "reused token")

	select {
	case sc := <-ch:
		sc.Close()
	case <-time.After(2 * time.Second):
		t.Fatal("token connection was not delivered")
	}

	select {
	case sc := <-ch:
		sc.Close()
		t.Fatal("received a second delivery for a single-use token")
	case <-time.After(150 * time.Millisecond):
	}
}

func TestTokenExpiryDeterministic(t *testing.T) {
	tokens := newTokens(40 * time.Millisecond)
	ts := startTestServerTokens(t, nil, tokens)

	token, ch, err := tokens.Register(context.Background())
	if err != nil {
		t.Fatal(err)
	}

	select {
	case _, ok := <-ch:
		if ok {
			t.Fatal("token delivered after expiry window")
		}
	case <-time.After(2 * time.Second):
		t.Fatal("registration channel was not closed on expiry")
	}

	expectRejected(t, ts.addr, token, "expired token")

	tokens.mu.Lock()
	defer tokens.mu.Unlock()
	if len(tokens.regs) != 0 {
		t.Fatalf("leftover registrations after expiry: %d", len(tokens.regs))
	}
}

func TestTokenCancel(t *testing.T) {
	ts := startTestServer(t, nil)
	ctx, cancel := context.WithCancel(context.Background())
	token, ch, err := ts.tokens.Register(ctx)
	if err != nil {
		t.Fatal(err)
	}

	cancel()

	select {
	case _, ok := <-ch:
		if ok {
			t.Fatal("token delivered after cancellation")
		}
	case <-time.After(2 * time.Second):
		t.Fatal("registration channel was not closed on cancellation")
	}

	expectRejected(t, ts.addr, token, "canceled token")

	ts.tokens.mu.Lock()
	defer ts.tokens.mu.Unlock()
	if len(ts.tokens.regs) != 0 {
		t.Fatalf("leftover registrations after cancel: %d", len(ts.tokens.regs))
	}
}

func TestTokensClose(t *testing.T) {
	tokens := NewTokens()
	ts := startTestServerTokens(t, nil, tokens)

	const n = 8
	chans := make([]<-chan net.Conn, 0, n)
	var first [16]byte
	for i := range n {
		token, ch, err := tokens.Register(context.Background())
		if err != nil {
			t.Fatal(err)
		}
		if i == 0 {
			first = token
		}
		chans = append(chans, ch)
	}

	tokens.Close()

	for i, ch := range chans {
		select {
		case _, ok := <-ch:
			if ok {
				t.Fatalf("channel %d delivered after registry close", i)
			}
		case <-time.After(2 * time.Second):
			t.Fatalf("channel %d not closed on registry shutdown", i)
		}
	}

	expectRejected(t, ts.addr, first, "closed registry token")

	if _, _, err := tokens.Register(context.Background()); err == nil {
		t.Fatal("Register succeeded after Close")
	}

	tokens.mu.Lock()
	defer tokens.mu.Unlock()
	if len(tokens.regs) != 0 {
		t.Fatalf("leftover registrations after close: %d", len(tokens.regs))
	}
}

func TestTokenUniqueness(t *testing.T) {
	tokens := NewTokens()
	seen := make(map[[16]byte]bool)
	for range 32 {
		token, ch, err := tokens.Register(context.Background())
		if err != nil {
			t.Fatal(err)
		}
		if seen[token] {
			t.Fatalf("duplicate token %x", token)
		}
		seen[token] = true
		var zero [16]byte
		if token == zero {
			t.Fatal("zero token issued")
		}
		_ = ch
	}
	tokens.Close()
}

func TestStreamByteData(t *testing.T) {
	ts := startTestServer(t, nil)
	token, ch, err := ts.tokens.Register(context.Background())
	if err != nil {
		t.Fatal(err)
	}

	conn := rawDataConn(t, ts.addr, token)
	defer conn.Close()

	var serverConn net.Conn
	select {
	case serverConn = <-ch:
	case <-time.After(2 * time.Second):
		t.Fatal("token connection was not delivered")
	}
	defer serverConn.Close()

	payload := make([]byte, 256*1024)
	if _, err := rand.Read(payload); err != nil {
		t.Fatal(err)
	}
	for i := 0; i < 4096; i++ {
		payload[i] = 0
	}
	for i := 4096; i < 8192; i++ {
		payload[i] = 0xff
	}

	if _, err := conn.Write(payload); err != nil {
		t.Fatal(err)
	}
	got := make([]byte, len(payload))
	if _, err := io.ReadFull(serverConn, got); err != nil {
		t.Fatalf("read payload: %v", err)
	}
	if !bytes.Equal(got, payload) {
		t.Fatal("payload mismatch client -> server")
	}

	reply := append([]byte("pong"), 0, 0xff, 0)
	if _, err := serverConn.Write(reply); err != nil {
		t.Fatal(err)
	}
	gotReply := make([]byte, len(reply))
	if _, err := io.ReadFull(conn, gotReply); err != nil {
		t.Fatalf("read reply: %v", err)
	}
	if !bytes.Equal(gotReply, reply) {
		t.Fatalf("reply mismatch server -> client: %v", fmt.Sprint(gotReply))
	}
}

func TestTokensBoundAndRelease(t *testing.T) {
	tokens := newTokensWithLimit(time.Second, 2)
	defer tokens.Close()
	ts := startTestServerTokens(t, nil, tokens)

	tok1, ch1, err := tokens.Register(context.Background())
	if err != nil {
		t.Fatal(err)
	}
	tok2, ch2, err := tokens.Register(context.Background())
	if err != nil {
		t.Fatal(err)
	}
	if _, _, err := tokens.Register(context.Background()); !errors.Is(err, ErrTokensFull) {
		t.Fatalf("3rd Register err = %v, want ErrTokensFull", err)
	}

	if !tokens.Cancel(tok1) {
		t.Fatal("Cancel(tok1) = false, want true")
	}
	if _, ok := <-ch1; ok {
		t.Fatal("cancelled token channel remained open")
	}

	tok3, ch3, err := tokens.Register(context.Background())
	if err != nil {
		t.Fatalf("Register after Cancel: %v", err)
	}
	if _, _, err := tokens.Register(context.Background()); !errors.Is(err, ErrTokensFull) {
		t.Fatalf("Register at cap after Cancel err = %v, want ErrTokensFull", err)
	}

	c := rawDataConn(t, ts.addr, tok2)
	c.Close()
	select {
	case sc := <-ch2:
		sc.Close()
	case <-time.After(2 * time.Second):
		t.Fatal("consumed token connection not delivered")
	}

	tok4, ch4, err := tokens.Register(context.Background())
	if err != nil {
		t.Fatalf("Register after consume: %v", err)
	}
	_ = tok3
	_ = tok4
	_ = ch3
	_ = ch4
}

func TestTokenAckFailureClosesWaiter(t *testing.T) {
	tokens := NewTokens()
	defer tokens.Close()

	tok, ch, err := tokens.Register(context.Background())
	if err != nil {
		t.Fatal(err)
	}

	client, server := net.Pipe()
	_ = client.Close()
	tokens.acceptData(server, tok[:])

	select {
	case conn, ok := <-ch:
		if ok {
			conn.Close()
			t.Fatal("expected channel close on ack failure")
		}
	case <-time.After(2 * time.Second):
		t.Fatal("waiter channel did not close on ack failure")
	}

	tokens.mu.Lock()
	left := len(tokens.regs)
	tokens.mu.Unlock()
	if left != 0 {
		t.Fatalf("leftover registrations after ack failure: %d", left)
	}
}
