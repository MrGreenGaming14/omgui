package p2p

import (
	"bytes"
	"context"
	"crypto/ed25519"
	"crypto/rand"
	"encoding/base64"
	"encoding/binary"
	"encoding/hex"
	"encoding/json"
	"errors"
	"io"
	"net"
	"net/netip"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/Security-Society-at-LSU/omgui/netd/internal/ipc"
)

const authSignTlsVerify = "auth.sign_tls_verify"

func tls13SignHandler(key ed25519.PrivateKey) ipc.HandlerFunc {
	return func(_ context.Context, params json.RawMessage) (any, error) {
		var req struct {
			TranscriptB64 string `json:"transcript_b64"`
		}
		if err := json.Unmarshal(params, &req); err != nil {
			return nil, &ipc.RPCError{Code: ipc.ErrcInvalidParams, Msg: err.Error()}
		}
		digest, err := base64.StdEncoding.DecodeString(req.TranscriptB64)
		if err != nil {
			return nil, &ipc.RPCError{Code: ipc.ErrcInvalidParams, Msg: err.Error()}
		}
		if err := validateTLS13Transcript(digest); err != nil {
			return nil, &ipc.RPCError{Code: ipc.ErrcPermissionDenied, Msg: err.Error()}
		}
		sig := ed25519.Sign(key, digest)
		return map[string]string{"sig_b64": base64.StdEncoding.EncodeToString(sig)}, nil
	}
}

var errBadTranscript = errors.New("transcript is not a TLS 1.3 CertificateVerify message")

func validateTLS13Transcript(digest []byte) error {
	if len(digest) < 64 {
		return errBadTranscript
	}
	for _, c := range digest[:64] {
		if c != 0x20 {
			return errBadTranscript
		}
	}
	const server = "TLS 1.3, server CertificateVerify\x00"
	const client = "TLS 1.3, client CertificateVerify\x00"
	rest := digest[64:]
	switch {
	case bytes.HasPrefix(rest, []byte(server)):
		rest = rest[len(server):]
	case bytes.HasPrefix(rest, []byte(client)):
		rest = rest[len(client):]
	default:
		return errBadTranscript
	}
	if len(rest) != 32 {
		return errBadTranscript
	}
	return nil
}

type tapConn struct {
	net.Conn
	fb *frameBuf
}

func (t *tapConn) Read(p []byte) (int, error) {
	n, err := t.Conn.Read(p)
	if n > 0 {
		t.fb.record(p[:n])
	}
	return n, err
}

type wireEvent struct {
	Event string          `json:"event"`
	Data  json.RawMessage `json:"data"`
}

type frameBuf struct {
	mu     sync.Mutex
	buf    bytes.Buffer
	parsed int
	seen   bool
	events []wireEvent
}

func (f *frameBuf) record(p []byte) {
	f.mu.Lock()
	defer f.mu.Unlock()
	f.buf.Write(p)
	f.parseLocked()
}

func (f *frameBuf) parseLocked() {
	b := f.buf.Bytes()
	if !f.seen {
		if len(b) == 0 {
			return
		}
		f.parsed = 1
		f.seen = true
	}
	for {
		if len(b)-f.parsed < 4 {
			return
		}
		ln := int(binary.BigEndian.Uint32(b[f.parsed:]))
		if len(b)-f.parsed < 4+ln {
			return
		}
		var ev wireEvent
		if err := json.Unmarshal(b[f.parsed+4:f.parsed+4+ln], &ev); err == nil && ev.Event != "" {
			f.events = append(f.events, ev)
		}
		f.parsed += 4 + ln
	}
}

func (f *frameBuf) eventsSnapshot() []wireEvent {
	f.mu.Lock()
	defer f.mu.Unlock()
	f.parseLocked()
	return append([]wireEvent(nil), f.events...)
}

func (f *frameBuf) waitEvent(t *testing.T, name string) (json.RawMessage, int) {
	t.Helper()
	deadline := time.Now().Add(10 * time.Second)
	for {
		for i, ev := range f.eventsSnapshot() {
			if ev.Event == name {
				return ev.Data, i
			}
		}
		if time.Now().After(deadline) {
			names := make([]string, 0, len(f.events))
			for _, ev := range f.eventsSnapshot() {
				names = append(names, ev.Event)
			}
			t.Fatalf("timed out waiting for event %q; saw %v", name, names)
		}
		time.Sleep(5 * time.Millisecond)
	}
}

func waitEventWhere(t *testing.T, f *frameBuf, name string, match func(json.RawMessage) bool) json.RawMessage {
	t.Helper()
	deadline := time.Now().Add(10 * time.Second)
	for {
		for _, ev := range f.eventsSnapshot() {
			if ev.Event == name && match(ev.Data) {
				return ev.Data
			}
		}
		if time.Now().After(deadline) {
			t.Fatalf("timed out waiting for event %q with matching data", name)
		}
		time.Sleep(5 * time.Millisecond)
	}
}

func eventConnID(t *testing.T, data json.RawMessage) uint64 {
	t.Helper()
	var v struct {
		ConnID uint64 `json:"conn_id"`
	}
	if err := json.Unmarshal(data, &v); err != nil {
		t.Fatalf("decode event: %v", err)
	}
	return v.ConnID
}

func eventStreamToken(t *testing.T, data json.RawMessage) string {
	t.Helper()
	var v struct {
		StreamToken string `json:"stream_token"`
	}
	if err := json.Unmarshal(data, &v); err != nil {
		t.Fatalf("decode event: %v", err)
	}
	return v.StreamToken
}

type svcTestNode struct {
	addr   string
	secret [32]byte
	tokens *ipc.Tokens
	client *ipc.Peer
	svc    *Service
	fb     *frameBuf
	pub    ed25519.PublicKey
	priv   ed25519.PrivateKey
	der    []byte
}

func startNode(t *testing.T) *svcTestNode {
	return startNodeWithLimits(t, DefaultLimits())
}

func startNodeWithLimits(t *testing.T, limits Limits) *svcTestNode {
	t.Helper()
	n := &svcTestNode{tokens: ipc.NewTokens(), fb: &frameBuf{}}
	n.pub, n.priv, n.der = testIdentity(t)
	if _, err := rand.Read(n.secret[:]); err != nil {
		t.Fatal(err)
	}
	ln, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	n.addr = ln.Addr().String()
	ctx, cancel := context.WithCancel(context.Background())
	serveErr := make(chan error, 1)
	svcCh := make(chan *Service, 1)
	go func() {
		serveErr <- ipc.Serve(ctx, ln, n.secret, func(peer *ipc.Peer) {
			svc := newServiceWithLimits(peer, n.tokens, limits)
			svc.Register()
			svcCh <- svc
			go func() {
				<-peer.Done()
				svc.Close()
			}()
		}, n.tokens)
	}()
	t.Cleanup(func() {
		cancel()
		ln.Close()
		select {
		case err := <-serveErr:
			if err != nil && !errors.Is(err, context.Canceled) && !errors.Is(err, net.ErrClosed) {
				t.Errorf("serve exited with error: %v", err)
			}
		case <-time.After(3 * time.Second):
		}
	})

	raw, err := net.Dial("tcp", n.addr)
	if err != nil {
		t.Fatal(err)
	}
	p, err := ipc.DialControl(&tapConn{Conn: raw, fb: n.fb}, n.secret)
	if err != nil {
		t.Fatalf("DialControl: %v", err)
	}
	p.Handle(authSignTlsVerify, tls13SignHandler(n.priv))
	n.client = p
	go p.Run(context.Background())
	t.Cleanup(func() { p.Close() })
	n.svc = <-svcCh
	return n
}

func (n *svcTestNode) call(t *testing.T, method string, params, result any) error {
	t.Helper()
	return n.client.Call(context.Background(), method, params, result)
}

type bindResp struct {
	UDP        []string
	TCP        string
	MdnsStatus mdnsStatus
}

func (n *svcTestNode) bind(t *testing.T) bindResp {
	t.Helper()
	req := map[string]any{
		"bind_addr":    "127.0.0.1:0",
		"pubkey_hex":   hex.EncodeToString(n.pub),
		"cert_der_b64": base64.StdEncoding.EncodeToString(n.der),
		"alpns":        []string{"app/v1"},
		"mdns":         false,
		"name":         "test-node",
	}
	var wire bindResponse
	if err := n.call(t, "p2p.bind", req, &wire); err != nil {
		t.Fatalf("p2p.bind: %v", err)
	}
	if len(wire.UDP) == 0 || wire.TCP == "" {
		t.Fatalf("bind response missing addresses: %+v", wire)
	}
	if wire.MdnsStatus.State != "off" {
		t.Fatalf("mdns_status.state = %q, want off", wire.MdnsStatus.State)
	}
	return bindResp{UDP: wire.UDP, TCP: wire.TCP, MdnsStatus: wire.MdnsStatus}
}

func (n *svcTestNode) dial(t *testing.T, peerHex string, hints []string) dialResponse {
	t.Helper()
	var resp dialResponse
	if err := n.call(t, "p2p.dial", map[string]any{
		"peer_hex": peerHex,
		"hints":    hints,
		"alpn":     "app/v1",
	}, &resp); err != nil {
		t.Fatalf("p2p.dial: %v", err)
	}
	return resp
}

func (n *svcTestNode) openStream(t *testing.T, connID uint64) string {
	t.Helper()
	var resp struct {
		StreamToken string `json:"stream_token"`
	}
	if err := n.call(t, "p2p.open_stream", map[string]any{"conn_id": connID}, &resp); err != nil {
		t.Fatalf("p2p.open_stream: %v", err)
	}
	if resp.StreamToken == "" {
		t.Fatal("open_stream returned an empty stream_token")
	}
	return resp.StreamToken
}

func (n *svcTestNode) closeConn(t *testing.T, connID uint64, code uint32, reason string) {
	t.Helper()
	if err := n.call(t, "p2p.close_conn", map[string]any{"conn_id": connID, "code": code, "reason": reason}, nil); err != nil {
		t.Fatalf("p2p.close_conn: %v", err)
	}
}

func dialDataPipe(t *testing.T, addr, tokenHex string) net.Conn {
	t.Helper()
	tok, err := hex.DecodeString(tokenHex)
	if err != nil || len(tok) != 16 {
		t.Fatalf("bad stream_token %q", tokenHex)
	}
	var key [16]byte
	copy(key[:], tok)
	raw, err := net.Dial("tcp", addr)
	if err != nil {
		t.Fatal(err)
	}
	if err := ipc.DialData(raw, key); err != nil {
		t.Fatalf("DialData: %v", err)
	}
	return raw
}

func TestServiceBindAndDialErrors(t *testing.T) {
	a := startNode(t)
	b := startNode(t)

	err := a.call(t, "p2p.dial", map[string]any{
		"peer_hex": hex.EncodeToString(b.pub),
		"hints":    []string{"127.0.0.1:1"},
		"alpn":     "app/v1",
	}, nil)
	if re, ok := err.(*ipc.RPCError); !ok || re.Code != "Closed" {
		t.Fatalf("dial before bind err = %v, want Closed", err)
	}

	err = a.call(t, "p2p.bind", map[string]any{
		"bind_addr":    "127.0.0.1:0",
		"pubkey_hex":   hex.EncodeToString(a.pub),
		"cert_der_b64": base64.StdEncoding.EncodeToString([]byte("not a cert")),
		"alpns":        []string{"app/v1"},
		"mdns":         false,
		"name":         "a",
	}, nil)
	if re, ok := err.(*ipc.RPCError); !ok || re.Code != "InvalidArgument" {
		t.Fatalf("bind with bad cert err = %v, want InvalidArgument", err)
	}

	a.bind(t)
	bb := b.bind(t)

	err = a.call(t, "p2p.bind", map[string]any{
		"bind_addr":    "127.0.0.1:0",
		"pubkey_hex":   hex.EncodeToString(a.pub),
		"cert_der_b64": base64.StdEncoding.EncodeToString(a.der),
		"alpns":        []string{"app/v1"},
		"mdns":         false,
		"name":         "a",
	}, nil)
	if re, ok := err.(*ipc.RPCError); !ok || re.Code != "Busy" {
		t.Fatalf("double bind err = %v, want Busy", err)
	}

	err = a.call(t, "p2p.dial", map[string]any{
		"peer_hex": hex.EncodeToString(b.pub),
		"hints":    []string{bb.UDP[0], bb.TCP},
		"alpn":     "no/such",
	}, nil)
	if re, ok := err.(*ipc.RPCError); !ok || re.Code != "Unsupported" || !strings.Contains(re.Msg, "0x404") {
		t.Fatalf("bad ALPN dial err = %v, want Unsupported with 0x404", err)
	}

	third, _, _ := testIdentity(t)
	err = a.call(t, "p2p.dial", map[string]any{
		"peer_hex": hex.EncodeToString(third),
		"hints":    []string{bb.UDP[0], bb.TCP},
		"alpn":     "app/v1",
	}, nil)
	if re, ok := err.(*ipc.RPCError); !ok || re.Code != "Auth" {
		t.Fatalf("wrong-key dial err = %v, want Auth", err)
	}
}

func TestServiceStreamBridgeAndClose(t *testing.T) {
	a := startNode(t)
	b := startNode(t)
	a.bind(t)
	bb := b.bind(t)

	dr := a.dial(t, hex.EncodeToString(b.pub), []string{bb.UDP[0], bb.TCP})
	if dr.TransportKind != "quic" {
		t.Fatalf("transport_kind = %q, want quic", dr.TransportKind)
	}
	if dr.PeerHex != hex.EncodeToString(b.pub) {
		t.Fatalf("peer_hex = %q, want %s", dr.PeerHex, hex.EncodeToString(b.pub))
	}

	connData, connIdx := b.fb.waitEvent(t, "p2p.inbound_conn")
	var inbound struct {
		RemoteAddr string `json:"remote_addr"`
	}
	if err := json.Unmarshal(connData, &inbound); err != nil {
		t.Fatalf("unmarshal inbound_conn: %v", err)
	}
	host, _, err := net.SplitHostPort(inbound.RemoteAddr)
	if err != nil {
		t.Fatalf("remote_addr %q: %v", inbound.RemoteAddr, err)
	}
	if !netip.MustParseAddr(host).IsLoopback() {
		t.Fatalf("remote_addr host %q is not loopback", host)
	}
	bConnID := eventConnID(t, connData)
	if bConnID == 0 {
		t.Fatalf("inbound conn_id = %d, want nonzero", bConnID)
	}

	tokenA := a.openStream(t, dr.ConnID)

	aPipe := dialDataPipe(t, a.addr, tokenA)
	defer aPipe.Close()
	if _, err := aPipe.Write([]byte("ping")); err != nil {
		t.Fatal(err)
	}
	if err := aPipe.(*net.TCPConn).CloseWrite(); err != nil {
		t.Fatal(err)
	}

	streamData, streamIdx := b.fb.waitEvent(t, "p2p.inbound_stream")
	if streamIdx < connIdx {
		t.Fatalf("inbound_stream (%d) preceded inbound_conn (%d)", streamIdx, connIdx)
	}
	tokenB := eventStreamToken(t, streamData)

	bPipe := dialDataPipe(t, b.addr, tokenB)
	defer bPipe.Close()

	got, err := io.ReadAll(bPipe)
	if err != nil {
		t.Fatalf("read from b: %v", err)
	}
	if string(got) != "ping" {
		t.Fatalf("b read %q, want %q", got, "ping")
	}

	if _, err := bPipe.Write([]byte("pong")); err != nil {
		t.Fatal(err)
	}
	if err := bPipe.(*net.TCPConn).CloseWrite(); err != nil {
		t.Fatal(err)
	}
	got, err = io.ReadAll(aPipe)
	if err != nil {
		t.Fatalf("read from a: %v", err)
	}
	if string(got) != "pong" {
		t.Fatalf("a read %q, want %q", got, "pong")
	}

	a.closeConn(t, dr.ConnID, 0, "bye")
	waitEventWhere(t, a.fb, "p2p.conn_closed", func(d json.RawMessage) bool {
		return eventConnID(t, d) == dr.ConnID
	})
	waitEventWhere(t, b.fb, "p2p.conn_closed", func(d json.RawMessage) bool {
		return eventConnID(t, d) == bConnID
	})
}

func TestServiceStopRebind(t *testing.T) {
	a := startNode(t)
	b := startNode(t)
	a.bind(t)
	bb := b.bind(t)

	dr1 := a.dial(t, hex.EncodeToString(b.pub), []string{bb.UDP[0], bb.TCP})
	bConn1 := eventConnID(t, waitEventWhere(t, b.fb, "p2p.inbound_conn", func(json.RawMessage) bool { return true }))

	if err := a.call(t, "p2p.stop", map[string]any{}, nil); err != nil {
		t.Fatalf("p2p.stop: %v", err)
	}
	waitEventWhere(t, a.fb, "p2p.conn_closed", func(d json.RawMessage) bool {
		return eventConnID(t, d) == dr1.ConnID
	})
	waitEventWhere(t, b.fb, "p2p.conn_closed", func(d json.RawMessage) bool {
		return eventConnID(t, d) == bConn1
	})

	a.bind(t)
	dr2 := a.dial(t, hex.EncodeToString(b.pub), []string{bb.UDP[0], bb.TCP})
	if dr2.ConnID == dr1.ConnID {
		t.Fatalf("rebind reused conn id %d", dr2.ConnID)
	}

	var resp struct {
		StreamToken string `json:"stream_token"`
	}
	err := a.call(t, "p2p.open_stream", map[string]any{"conn_id": dr1.ConnID}, &resp)
	if re, ok := err.(*ipc.RPCError); !ok || re.Code != "NotFound" {
		t.Fatalf("open_stream on stale conn err = %v, want NotFound", err)
	}
	if err := a.call(t, "p2p.close_conn", map[string]any{"conn_id": dr1.ConnID, "code": 0, "reason": ""}, nil); err != nil {
		t.Fatalf("close_conn on stale conn: %v", err)
	}
}

func TestServiceStopRunsHookWhenUnbound(t *testing.T) {
	s := NewService(nil, nil)
	stopped := false
	s.OnStop(func() { stopped = true })
	if _, err := s.handleStop(context.Background(), nil); err != nil || !stopped {
		t.Fatalf("p2p.stop without a bind: err %v, hook ran %v", err, stopped)
	}
}

func (s *Service) epochSnapshot() (connCount int, inboundTotal, outboundTotal int) {
	s.mu.Lock()
	ep := s.epoch
	if ep == nil {
		s.mu.Unlock()
		return 0, 0, 0
	}
	connCount = len(ep.conns)
	s.mu.Unlock()
	inboundTotal, _ = ep.inboundConns.snapshot()
	outboundTotal, _ = ep.outboundConns.snapshot()
	return connCount, inboundTotal, outboundTotal
}

func countEvents(fb *frameBuf, name string) int {
	n := 0
	for _, ev := range fb.eventsSnapshot() {
		if ev.Event == name {
			n++
		}
	}
	return n
}

func waitUntil(t *testing.T, desc string, fn func() bool) {
	t.Helper()
	deadline := time.Now().Add(5 * time.Second)
	for {
		if fn() {
			return
		}
		if time.Now().After(deadline) {
			t.Fatalf("timed out waiting for %s", desc)
		}
		time.Sleep(5 * time.Millisecond)
	}
}

func TestServiceInboundConnAdmissionAndRecordCleanup(t *testing.T) {
	lim := DefaultLimits()
	lim.MaxInboundConnsPerPeer = 1
	lim.MaxInboundConnsGlobal = 2

	srv := startNodeWithLimits(t, lim)
	sb := srv.bind(t)
	hints := []string{sb.UDP[0], sb.TCP}
	srvHex := hex.EncodeToString(srv.pub)

	peerA := startNode(t)
	peerB := startNode(t)
	peerC := startNode(t)
	peerA.bind(t)
	peerB.bind(t)
	peerC.bind(t)

	drA1 := peerA.dial(t, srvHex, hints)
	srvConnA1 := eventConnID(t, waitEventWhere(t, srv.fb, "p2p.inbound_conn", func(json.RawMessage) bool { return true }))

	drA2 := peerA.dial(t, srvHex, hints)
	waitEventWhere(t, peerA.fb, "p2p.conn_closed", func(d json.RawMessage) bool {
		return eventConnID(t, d) == drA2.ConnID
	})
	if got := countEvents(srv.fb, "p2p.inbound_conn"); got != 1 {
		t.Fatalf("inbound_conn count after per-peer reject = %d, want 1", got)
	}

	drB := peerB.dial(t, srvHex, hints)
	_ = drB
	waitEventWhere(t, srv.fb, "p2p.inbound_conn", func(d json.RawMessage) bool {
		return eventConnID(t, d) != srvConnA1
	})

	drC1 := peerC.dial(t, srvHex, hints)
	waitEventWhere(t, peerC.fb, "p2p.conn_closed", func(d json.RawMessage) bool {
		return eventConnID(t, d) == drC1.ConnID
	})
	if got := countEvents(srv.fb, "p2p.inbound_conn"); got != 2 {
		t.Fatalf("inbound_conn count after global reject = %d, want 2", got)
	}

	peerA.closeConn(t, drA1.ConnID, 0, "done")
	waitEventWhere(t, srv.fb, "p2p.conn_closed", func(d json.RawMessage) bool {
		return eventConnID(t, d) == srvConnA1
	})
	waitUntil(t, "server epoch record cleanup", func() bool {
		conns, inUsed, _ := srv.svc.epochSnapshot()
		return conns == 1 && inUsed == 1
	})

	peerC.dial(t, srvHex, hints)
	waitUntil(t, "peer C inbound admission after release", func() bool {
		return countEvents(srv.fb, "p2p.inbound_conn") == 3
	})
}

func TestServiceOutboundConnAdmissionAndReleaseOnAbort(t *testing.T) {
	lim := DefaultLimits()
	lim.MaxOutboundConnsPerPeer = 1
	lim.MaxOutboundConnsGlobal = 2

	dialer := startNodeWithLimits(t, lim)
	dialer.bind(t)

	targetA := startNode(t)
	targetB := startNode(t)
	targetC := startNode(t)
	ta := targetA.bind(t)
	tb := targetB.bind(t)
	tc := targetC.bind(t)

	err := dialer.call(t, "p2p.dial", map[string]any{
		"peer_hex": hex.EncodeToString(targetA.pub),
		"hints":    []string{ta.UDP[0], ta.TCP},
		"alpn":     "no/such",
	}, nil)
	if err == nil {
		t.Fatal("expected failed dial on unsupported ALPN")
	}
	if conns, _, outUsed := dialer.svc.epochSnapshot(); conns != 0 || outUsed != 0 {
		t.Fatalf("after failed dial conns=%d outUsed=%d, want 0, 0", conns, outUsed)
	}

	drA := dialer.dial(t, hex.EncodeToString(targetA.pub), []string{ta.UDP[0], ta.TCP})
	err = dialer.call(t, "p2p.dial", map[string]any{
		"peer_hex": hex.EncodeToString(targetA.pub),
		"hints":    []string{ta.UDP[0], ta.TCP},
		"alpn":     "app/v1",
	}, nil)
	if re, ok := err.(*ipc.RPCError); !ok || re.Code != rpcBusy {
		t.Fatalf("2nd outbound dial to same peer err = %v, want Busy", err)
	}

	dialer.dial(t, hex.EncodeToString(targetB.pub), []string{tb.UDP[0], tb.TCP})

	err = dialer.call(t, "p2p.dial_any", map[string]any{
		"addr": tc.UDP[0],
		"alpn": "app/v1",
	}, nil)
	if re, ok := err.(*ipc.RPCError); !ok || re.Code != rpcBusy {
		t.Fatalf("global outbound overflow err = %v, want Busy", err)
	}

	dialer.closeConn(t, drA.ConnID, 0, "done")
	waitEventWhere(t, dialer.fb, "p2p.conn_closed", func(d json.RawMessage) bool {
		return eventConnID(t, d) == drA.ConnID
	})
	err = dialer.call(t, "p2p.open_stream", map[string]any{"conn_id": drA.ConnID}, nil)
	if re, ok := err.(*ipc.RPCError); !ok || re.Code != rpcNotFound {
		t.Fatalf("open_stream on closed conn err = %v, want NotFound", err)
	}

	dialer.dial(t, hex.EncodeToString(targetA.pub), []string{ta.UDP[0], ta.TCP})
}

func TestServiceOutboundStreamAdmissionAndRelease(t *testing.T) {
	lim := DefaultLimits()
	lim.MaxPendingOutboundStreamsPerPeer = 1
	lim.MaxPendingOutboundStreamsGlobal = 2
	lim.MaxOutboundStreamsPerPeer = 2
	lim.MaxOutboundStreamsGlobal = 3

	client := startNodeWithLimits(t, lim)
	client.bind(t)

	peerA := startNode(t)
	peerB := startNode(t)
	ba := peerA.bind(t)
	bb := peerB.bind(t)

	drA := client.dial(t, hex.EncodeToString(peerA.pub), []string{ba.UDP[0], ba.TCP})
	drB := client.dial(t, hex.EncodeToString(peerB.pub), []string{bb.UDP[0], bb.TCP})

	tokA1 := client.openStream(t, drA.ConnID)

	err := client.call(t, "p2p.open_stream", map[string]any{"conn_id": drA.ConnID}, nil)
	if re, ok := err.(*ipc.RPCError); !ok || re.Code != rpcBusy {
		t.Fatalf("2nd pending outbound stream to peerA err = %v, want Busy", err)
	}

	tokB1 := client.openStream(t, drB.ConnID)
	bPipeClient := dialDataPipe(t, client.addr, tokB1)
	defer bPipeClient.Close()

	aPipe1 := dialDataPipe(t, client.addr, tokA1)
	if _, err := aPipe1.Write([]byte("1")); err != nil {
		t.Fatal(err)
	}
	srvTok1 := eventStreamToken(t, waitEventWhere(t, peerA.fb, "p2p.inbound_stream", func(json.RawMessage) bool { return true }))
	sPipe1 := dialDataPipe(t, peerA.addr, srvTok1)
	var one [1]byte
	if _, err := io.ReadFull(sPipe1, one[:]); err != nil {
		t.Fatal(err)
	}

	tokA2 := client.openStream(t, drA.ConnID)
	aPipe2 := dialDataPipe(t, client.addr, tokA2)
	defer aPipe2.Close()
	if _, err := aPipe2.Write([]byte("2")); err != nil {
		t.Fatal(err)
	}
	srvTok2 := eventStreamToken(t, waitEventWhere(t, peerA.fb, "p2p.inbound_stream", func(d json.RawMessage) bool {
		return eventStreamToken(t, d) != srvTok1
	}))
	sPipe2 := dialDataPipe(t, peerA.addr, srvTok2)
	defer sPipe2.Close()
	if _, err := io.ReadFull(sPipe2, one[:]); err != nil {
		t.Fatal(err)
	}

	err = client.call(t, "p2p.open_stream", map[string]any{"conn_id": drA.ConnID}, nil)
	if re, ok := err.(*ipc.RPCError); !ok || re.Code != rpcBusy {
		t.Fatalf("3rd active outbound stream to peerA err = %v, want Busy", err)
	}

	_ = aPipe1.Close()
	_ = sPipe1.Close()
	waitUntil(t, "outbound stream quota release", func() bool {
		client.svc.mu.Lock()
		ep := client.svc.epoch
		client.svc.mu.Unlock()
		return ep.outboundStreams.peerUsed(hex.EncodeToString(peerA.pub)) == 1
	})
	tokA3 := client.openStream(t, drA.ConnID)
	aPipe3 := dialDataPipe(t, client.addr, tokA3)
	_ = aPipe3.Close()
}

func TestServiceInboundStreamAdmissionAndRelease(t *testing.T) {
	lim := DefaultLimits()
	lim.MaxPendingInboundStreamsPerPeer = 1
	lim.MaxPendingInboundStreamsGlobal = 2
	lim.MaxInboundStreamsPerPeer = 2
	lim.MaxInboundStreamsGlobal = 3

	srv := startNodeWithLimits(t, lim)
	sb := srv.bind(t)
	hints := []string{sb.UDP[0], sb.TCP}
	srvHex := hex.EncodeToString(srv.pub)

	peerA := startNode(t)
	peerB := startNode(t)
	peerA.bind(t)
	peerB.bind(t)

	drA := peerA.dial(t, srvHex, hints)
	srvConnA := eventConnID(t, waitEventWhere(t, srv.fb, "p2p.inbound_conn", func(json.RawMessage) bool { return true }))
	drB := peerB.dial(t, srvHex, hints)
	srvConnB := eventConnID(t, waitEventWhere(t, srv.fb, "p2p.inbound_conn", func(d json.RawMessage) bool {
		return eventConnID(t, d) != srvConnA
	}))

	tokA1 := peerA.openStream(t, drA.ConnID)
	aPipe1 := dialDataPipe(t, peerA.addr, tokA1)
	if _, err := aPipe1.Write([]byte("1")); err != nil {
		t.Fatal(err)
	}
	srvTok1 := eventStreamToken(t, waitEventWhere(t, srv.fb, "p2p.inbound_stream", func(d json.RawMessage) bool {
		return eventConnID(t, d) == srvConnA
	}))

	tokA2 := peerA.openStream(t, drA.ConnID)
	aPipe2 := dialDataPipe(t, peerA.addr, tokA2)
	if _, err := aPipe2.Write([]byte("2")); err != nil {
		t.Fatal(err)
	}
	if err := aPipe2.(*net.TCPConn).CloseWrite(); err != nil {
		t.Fatal(err)
	}
	if got, err := io.ReadAll(aPipe2); err != nil || len(got) != 0 {
		t.Fatalf("rejected stream read = (%q, %v), want empty EOF", got, err)
	}
	_ = aPipe2.Close()

	tokB1 := peerB.openStream(t, drB.ConnID)
	bPipe1 := dialDataPipe(t, peerB.addr, tokB1)
	defer bPipe1.Close()
	if _, err := bPipe1.Write([]byte("b")); err != nil {
		t.Fatal(err)
	}
	srvTokB := eventStreamToken(t, waitEventWhere(t, srv.fb, "p2p.inbound_stream", func(d json.RawMessage) bool {
		return eventConnID(t, d) == srvConnB
	}))
	sPipeB := dialDataPipe(t, srv.addr, srvTokB)
	defer sPipeB.Close()

	sPipe1 := dialDataPipe(t, srv.addr, srvTok1)
	var one [1]byte
	if _, err := io.ReadFull(sPipe1, one[:]); err != nil {
		t.Fatal(err)
	}

	tokA3 := peerA.openStream(t, drA.ConnID)
	aPipe3 := dialDataPipe(t, peerA.addr, tokA3)
	defer aPipe3.Close()
	if _, err := aPipe3.Write([]byte("3")); err != nil {
		t.Fatal(err)
	}
	srvTok3 := eventStreamToken(t, waitEventWhere(t, srv.fb, "p2p.inbound_stream", func(d json.RawMessage) bool {
		return eventConnID(t, d) == srvConnA && eventStreamToken(t, d) != srvTok1
	}))
	sPipe3 := dialDataPipe(t, srv.addr, srvTok3)
	defer sPipe3.Close()
	if _, err := io.ReadFull(sPipe3, one[:]); err != nil {
		t.Fatal(err)
	}

	_ = aPipe1.Close()
	_ = sPipe1.Close()
	waitUntil(t, "inbound stream quota release", func() bool {
		srv.svc.mu.Lock()
		ep := srv.svc.epoch
		srv.svc.mu.Unlock()
		return ep.inboundStreams.peerUsed(hex.EncodeToString(peerA.pub)) == 1
	})

	tokA4 := peerA.openStream(t, drA.ConnID)
	aPipe4 := dialDataPipe(t, peerA.addr, tokA4)
	defer aPipe4.Close()
	if _, err := aPipe4.Write([]byte("4")); err != nil {
		t.Fatal(err)
	}
	srvTok4 := eventStreamToken(t, waitEventWhere(t, srv.fb, "p2p.inbound_stream", func(d json.RawMessage) bool {
		tok := eventStreamToken(t, d)
		return eventConnID(t, d) == srvConnA && tok != srvTok1 && tok != srvTok3
	}))
	sPipe4 := dialDataPipe(t, srv.addr, srvTok4)
	defer sPipe4.Close()
	if _, err := io.ReadFull(sPipe4, one[:]); err != nil {
		t.Fatal(err)
	}
}
