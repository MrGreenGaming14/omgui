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

	"github.com/MrGreenGaming14/omp-gui/netd/internal/ipc"
)

const authSignTlsVerify = "auth.sign_tls_verify"

// tls13SignHandler is the fake Rust side of auth.sign_tls_verify: it strictly
// validates the RFC 8446 CertificateVerify signed message (64 space bytes,
// the domain-separation context string and a NUL byte, then the SHA-256
// handshake transcript hash) and signs it with a Go ed25519 key.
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
	if len(rest) != 32 { // TLS 1.3 default cipher suites hash with SHA-256
		return errBadTranscript
	}
	return nil
}

// tapConn mirrors everything the control client reads into a frameBuf so the
// test can observe daemon notifications. The first byte is the auth ack from
// DialControl and is skipped by the frame walker.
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

// frameBuf parses the length-prefixed JSON frames in the tapped byte stream.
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
		f.parsed = 1 // auth ack byte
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

// svcTestNode is one daemon node: an ipc.Serve control server on a loopback TCP
// listener plus a fake Rust control client tapping the wire for events.
type svcTestNode struct {
	addr   string
	secret [32]byte
	tokens *ipc.Tokens
	client *ipc.Peer
	fb     *frameBuf
	pub    ed25519.PublicKey
	priv   ed25519.PrivateKey
	der    []byte
}

func startNode(t *testing.T) *svcTestNode {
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
	go func() {
		serveErr <- ipc.Serve(ctx, ln, n.secret, func(peer *ipc.Peer) {
			svc := NewService(peer, n.tokens)
			svc.Register()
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
	return n
}

func (n *svcTestNode) call(t *testing.T, method string, params, result any) error {
	t.Helper()
	return n.client.Call(context.Background(), method, params, result)
}

type bindOptions struct {
	datagramUDP string
}

type bindResp struct {
	UDP           []string
	TCP           string
	MdnsStatus    mdnsStatus
	DatagramUDP   string
	DatagramToken string
}

func (n *svcTestNode) bind(t *testing.T, opts bindOptions) bindResp {
	t.Helper()
	req := map[string]any{
		"bind_addr":    "127.0.0.1:0",
		"pubkey_hex":   hex.EncodeToString(n.pub),
		"cert_der_b64": base64.StdEncoding.EncodeToString(n.der),
		"alpns":        []string{"app/v1"},
		"mdns":         false,
		"name":         "test-node",
	}
	if opts.datagramUDP != "" {
		req["datagram_udp_addr"] = opts.datagramUDP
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
	return bindResp{UDP: wire.UDP, TCP: wire.TCP, MdnsStatus: wire.MdnsStatus, DatagramUDP: wire.DatagramUDP, DatagramToken: wire.DatagramToken}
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

	// Dial before binding -> Closed.
	err := a.call(t, "p2p.dial", map[string]any{
		"peer_hex": hex.EncodeToString(b.pub),
		"hints":    []string{"127.0.0.1:1"},
		"alpn":     "app/v1",
	}, nil)
	if re, ok := err.(*ipc.RPCError); !ok || re.Code != "Closed" {
		t.Fatalf("dial before bind err = %v, want Closed", err)
	}

	// A certificate that is not an Ed25519 X.509 cert for the key -> InvalidArgument.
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

	a.bind(t, bindOptions{})
	bb := b.bind(t, bindOptions{})

	// Already bound -> Busy.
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

	// Unserved ALPN -> Unsupported with 0x404 in the message.
	err = a.call(t, "p2p.dial", map[string]any{
		"peer_hex": hex.EncodeToString(b.pub),
		"hints":    []string{bb.UDP[0], bb.TCP},
		"alpn":     "no/such",
	}, nil)
	if re, ok := err.(*ipc.RPCError); !ok || re.Code != "Unsupported" || !strings.Contains(re.Msg, "0x404") {
		t.Fatalf("bad ALPN dial err = %v, want Unsupported with 0x404", err)
	}

	// Wrong expected key -> Auth.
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
	a.bind(t, bindOptions{})
	bb := b.bind(t, bindOptions{})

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

	// QUIC streams are lazy: B only learns about the stream once A sends
	// bytes on it, so attach A's data pipe right after open_stream and
	// write before waiting for the inbound_stream event.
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

	// A -> B with half-close: B must read the data then EOF.
	got, err := io.ReadAll(bPipe)
	if err != nil {
		t.Fatalf("read from b: %v", err)
	}
	if string(got) != "ping" {
		t.Fatalf("b read %q, want %q", got, "ping")
	}

	// B -> A with half-close.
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

	// close_conn on A emits conn_closed for the dialed conn on A and the
	// accepted conn on B.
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
	a.bind(t, bindOptions{})
	bb := b.bind(t, bindOptions{})

	dr1 := a.dial(t, hex.EncodeToString(b.pub), []string{bb.UDP[0], bb.TCP})
	bConn1 := eventConnID(t, waitEventWhere(t, b.fb, "p2p.inbound_conn", func(json.RawMessage) bool { return true }))

	// Stop A: conn_closed events for the old epoch must be sent before the
	// stop reply returns.
	if err := a.call(t, "p2p.stop", map[string]any{}, nil); err != nil {
		t.Fatalf("p2p.stop: %v", err)
	}
	waitEventWhere(t, a.fb, "p2p.conn_closed", func(d json.RawMessage) bool {
		return eventConnID(t, d) == dr1.ConnID
	})
	waitEventWhere(t, b.fb, "p2p.conn_closed", func(d json.RawMessage) bool {
		return eventConnID(t, d) == bConn1
	})

	// Rebinding yields fresh conn ids; the old ones are gone.
	a.bind(t, bindOptions{})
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

func TestServiceDatagramBridge(t *testing.T) {
	a := startNode(t)
	b := startNode(t)
	ar := a.bind(t, bindOptions{datagramUDP: "127.0.0.1:0"})
	br := b.bind(t, bindOptions{datagramUDP: "127.0.0.1:0"})
	if ar.DatagramUDP == "" || ar.DatagramToken == "" {
		t.Fatalf("A datagram response missing: %+v", ar)
	}
	if br.DatagramUDP == "" || br.DatagramToken == "" {
		t.Fatalf("B datagram response missing: %+v", br)
	}

	dr := a.dial(t, hex.EncodeToString(b.pub), []string{br.UDP[0], br.TCP})
	bConnID := eventConnID(t, waitEventWhere(t, b.fb, "p2p.inbound_conn", func(json.RawMessage) bool { return true }))

	aUDP := dialUDP(t, ar.DatagramUDP)
	bUDP := dialUDP(t, br.DatagramUDP)
	defer aUDP.Close()
	defer bUDP.Close()

	// A bad-token packet must be dropped: A forwards it, B never sees it.
	if _, err := aUDP.Write(packet(t, "00000000000000000000000000000000", dr.ConnID, "bad")); err != nil {
		t.Fatal(err)
	}
	bUDP.SetReadDeadline(time.Now().Add(300 * time.Millisecond))
	if _, err := bUDP.Read(make([]byte, 2048)); err == nil {
		t.Fatal("datagram with a bad token was forwarded")
	}

	// Each bridge forwards Go -> Rust only to the most recent source of a
	// valid token packet. Priming hellos may or may not be echoed back,
	// depending on whether the destination recorded a source before the
	// QUIC datagram arrived, so the reads below skip stray "hello" echoes.
	if _, err := bUDP.Write(packet(t, br.DatagramToken, bConnID, "hello")); err != nil {
		t.Fatal(err)
	}
	if _, err := aUDP.Write(packet(t, ar.DatagramToken, dr.ConnID, "hello")); err != nil {
		t.Fatal(err)
	}

	// A -> B: B receives the priming hello, then vid.
	got := readPacket(t, bUDP)
	if got.connID != bConnID || got.payload != "hello" {
		t.Fatalf("B got conn_id=%d payload=%q, want conn_id=%d payload=hello", got.connID, got.payload, bConnID)
	}
	if _, err := aUDP.Write(packet(t, ar.DatagramToken, dr.ConnID, "vid")); err != nil {
		t.Fatal(err)
	}
	got = readExpectedPacket(t, bUDP, bConnID, "vid")

	// B -> A: A receives conn_id(a) | payload.
	if _, err := bUDP.Write(packet(t, br.DatagramToken, bConnID, "reply")); err != nil {
		t.Fatal(err)
	}
	got = readExpectedPacket(t, aUDP, dr.ConnID, "reply")
}

type udpPacket struct {
	connID  uint64
	payload string
}

func packet(t *testing.T, tokenHex string, connID uint64, payload string) []byte {
	t.Helper()
	tok, err := hex.DecodeString(tokenHex)
	if err != nil || len(tok) != 16 {
		t.Fatalf("bad datagram_token %q", tokenHex)
	}
	p := make([]byte, 0, 24+len(payload))
	p = append(p, tok...)
	p = binary.BigEndian.AppendUint64(p, connID)
	p = append(p, payload...)
	return p
}

func dialUDP(t *testing.T, addr string) *net.UDPConn {
	t.Helper()
	ua, err := net.ResolveUDPAddr("udp", addr)
	if err != nil {
		t.Fatal(err)
	}
	c, err := net.DialUDP("udp", nil, ua)
	if err != nil {
		t.Fatal(err)
	}
	return c
}

func readPacket(t *testing.T, c *net.UDPConn) udpPacket {
	t.Helper()
	c.SetReadDeadline(time.Now().Add(5 * time.Second))
	buf := make([]byte, 2048)
	n, err := c.Read(buf)
	if err != nil {
		t.Fatalf("read datagram: %v", err)
	}
	if n < 9 {
		t.Fatalf("short datagram: %d bytes", n)
	}
	return udpPacket{connID: binary.BigEndian.Uint64(buf[:8]), payload: string(buf[8:n])}
}

// readExpectedPacket reads datagrams until it sees the expected payload,
// skipping priming hellos ("hello" with the same conn id) that may or may not
// be echoed back. Any other packet fails the test.
func readExpectedPacket(t *testing.T, c *net.UDPConn, connID uint64, want string) udpPacket {
	t.Helper()
	for {
		got := readPacket(t, c)
		if got.payload == "hello" && got.connID == connID {
			continue
		}
		if got.connID != connID || got.payload != want {
			t.Fatalf("got conn_id=%d payload=%q, want conn_id=%d payload=%s", got.connID, got.payload, connID, want)
		}
		return got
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
