package ipc

import (
	"bytes"
	"context"
	"crypto/rand"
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

	// A second connection with the same token must be rejected.
	expectRejected(t, ts.addr, token, "reused token")

	// Exactly one connection is delivered.
	select {
	case sc := <-ch:
		sc.Close()
	case <-time.After(2 * time.Second):
		t.Fatal("token connection was not delivered")
	}

	// No second delivery ever arrives.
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

	// The registration expires after the (short) TTL and closes the channel.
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

	// Raw byte payloads in both directions, including zero and 0xFF runs.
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
