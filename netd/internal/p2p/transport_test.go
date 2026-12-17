package p2p

import (
	"context"
	"crypto/ed25519"
	"crypto/rand"
	"crypto/tls"
	"crypto/x509"
	"crypto/x509/pkix"
	"errors"
	"io"
	"math/big"
	"net"
	"os"
	"runtime"
	"strconv"
	"syscall"
	"testing"
	"time"

	"github.com/hashicorp/yamux"
	"github.com/quic-go/quic-go"
)

func testIdentity(t *testing.T) (ed25519.PublicKey, ed25519.PrivateKey, []byte) {
	t.Helper()
	pub, priv, err := ed25519.GenerateKey(rand.Reader)
	if err != nil {
		t.Fatal(err)
	}
	tmpl := &x509.Certificate{
		SerialNumber:          big.NewInt(1),
		Subject:               pkix.Name{CommonName: "netd test node"},
		NotBefore:             time.Now().Add(-time.Hour),
		NotAfter:              time.Now().Add(24 * time.Hour),
		KeyUsage:              x509.KeyUsageDigitalSignature,
		ExtKeyUsage:           []x509.ExtKeyUsage{x509.ExtKeyUsageServerAuth, x509.ExtKeyUsageClientAuth},
		BasicConstraintsValid: true,
		SignatureAlgorithm:    x509.PureEd25519,
	}
	der, err := x509.CreateCertificate(rand.Reader, tmpl, tmpl, pub, priv)
	if err != nil {
		t.Fatal(err)
	}
	return pub, priv, der
}

type testNode struct {
	tr  *Transport
	pub ed25519.PublicKey
	key ed25519.PrivateKey
}

func bindNode(t *testing.T, alpns []string) *testNode {
	t.Helper()
	pub, priv, der := testIdentity(t)
	cfg, err := TLSConfig(pub, der, priv, alpns)
	if err != nil {
		t.Fatal(err)
	}
	tr, err := Bind(context.Background(), "127.0.0.1:0", cfg)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = tr.Close() })
	return &testNode{tr: tr, pub: pub, key: priv}
}

func dialHints(n *testNode) []string {
	udp, tcp := n.tr.Addresses()
	return []string{udp, tcp}
}

func mustConn(t *testing.T, dialer *testNode, peer *testNode, expected ed25519.PublicKey, alpn, kind string) *Conn {
	t.Helper()
	ctx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
	defer cancel()
	c, err := dialer.tr.Dial(ctx, expected, dialHints(peer), alpn)
	if err != nil {
		t.Fatalf("Dial: %v", err)
	}
	if c.Kind != kind {
		t.Fatalf("Kind = %q, want %q", c.Kind, kind)
	}
	if !equalKey(c.Peer, peer.pub) {
		t.Fatalf("Peer = %x, want %x", c.Peer, peer.pub)
	}
	if c.ALPN != alpn {
		t.Fatalf("ALPN = %q, want %q", c.ALPN, alpn)
	}
	return c
}

func TestBindAddresses(t *testing.T) {
	n := bindNode(t, []string{"app/v1"})
	udp, tcp := n.tr.Addresses()
	if udp != tcp {
		t.Fatalf("UDP and TCP addresses differ: %s vs %s", udp, tcp)
	}
	if _, _, err := net.SplitHostPort(udp); err != nil {
		t.Fatalf("bad UDP address %q: %v", udp, err)
	}
	if _, _, err := net.SplitHostPort(tcp); err != nil {
		t.Fatalf("bad TCP address %q: %v", tcp, err)
	}
}

func TestBindPairPicksAnotherPortAfterCollision(t *testing.T) {
	blocked, err := net.ListenPacket("udp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	defer blocked.Close()
	addr := blocked.LocalAddr().(*net.UDPAddr)
	pub, priv, der := testIdentity(t)
	cfg, err := TLSConfig(pub, der, priv, []string{"app/v1"})
	if err != nil {
		t.Fatal(err)
	}

	tr, err := Bind(context.Background(), addr.String(), cfg)
	if err == nil {
		tr.Close()
		t.Fatal("a fixed port must not fall back when UDP is occupied")
	}
	if !pairedPortTaken(err) {
		t.Fatalf("expected a bind collision, got %v", err)
	}

	ql, tl, err := bindPair(addr.IP.String(), strconv.Itoa(addr.Port), 8, cfg, &quic.Config{})
	if err != nil {
		t.Fatal(err)
	}
	defer ql.Close()
	defer tl.Close()
	if udp, tcp := ql.Addr(), tl.Addr(); udp.String() == addr.String() || udp.String() != tcp.String() {
		t.Fatalf("expected a new shared port, got UDP %v and TCP %v (blocked %v)", udp, tcp, addr)
	}
}

func TestPairedPortRetriesTakenPorts(t *testing.T) {
	listenErr := func(errno syscall.Errno) error {
		return &net.OpError{Op: "listen", Net: "tcp", Err: os.NewSyscallError("bind", errno)}
	}
	if !pairedPortTaken(listenErr(syscall.EADDRINUSE)) {
		t.Fatal("an in-use port must be retried")
	}
	for _, errno := range []syscall.Errno{10013, 10048} {
		if got, want := pairedPortTaken(listenErr(errno)), runtime.GOOS == "windows"; got != want {
			t.Fatalf("Winsock error %d: retry = %v, want %v", errno, got, want)
		}
	}
	if pairedPortTaken(errors.New("permission denied")) {
		t.Fatal("unrelated errors must not be retried")
	}
}

func TestQuicStreamAndDatagram(t *testing.T) {
	a := bindNode(t, []string{"app/v1"})
	b := bindNode(t, []string{"app/v1"})

	conn := mustConn(t, b, a, a.pub, "app/v1", KindQUIC)

	stream, err := conn.OpenStream(context.Background())
	if err != nil {
		t.Fatal(err)
	}
	if _, err := stream.Write([]byte("hello")); err != nil {
		t.Fatal(err)
	}
	if err := stream.CloseWrite(); err != nil {
		t.Fatal(err)
	}
	if _, err := stream.Write([]byte("after close")); err == nil {
		t.Fatal("write after CloseWrite succeeded")
	}

	accepted, err := a.tr.Accept(context.Background())
	if err != nil {
		t.Fatal(err)
	}
	if accepted.Kind != KindQUIC {
		t.Fatalf("accepted kind = %q", accepted.Kind)
	}
	peerStream, err := accepted.AcceptStream(context.Background())
	if err != nil {
		t.Fatal(err)
	}
	got, err := io.ReadAll(peerStream)
	if err != nil {
		t.Fatal(err)
	}
	if string(got) != "hello" {
		t.Fatalf("peer read %q, want %q", got, "hello")
	}
	if _, err := peerStream.Write([]byte("reply")); err != nil {
		t.Fatal(err)
	}
	if err := peerStream.CloseWrite(); err != nil {
		t.Fatal(err)
	}
	reply, err := io.ReadAll(stream)
	if err != nil {
		t.Fatal(err)
	}
	if string(reply) != "reply" {
		t.Fatalf("dialer read %q, want %q", reply, "reply")
	}

	if err := conn.SendDatagram([]byte("dgram")); err != nil {
		t.Fatal(err)
	}
	ctx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
	defer cancel()
	dg, err := accepted.ReceiveDatagram(ctx)
	if err != nil {
		t.Fatal(err)
	}
	if string(dg) != "dgram" {
		t.Fatalf("datagram = %q, want %q", dg, "dgram")
	}

	if err := conn.Close(0, "done"); err != nil {
		t.Fatal(err)
	}
}

func TestTCPFallback(t *testing.T) {
	a := bindNode(t, []string{"app/v1"})
	b := bindNode(t, []string{"app/v1"})

	probe, err := net.ListenPacket("udp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	deadUDP := probe.LocalAddr().String()
	_ = probe.Close()

	hints := []string{deadUDP, dialHints(a)[1]}
	ctx, cancel := context.WithTimeout(context.Background(), 10*time.Second)
	defer cancel()
	conn, err := b.tr.Dial(ctx, a.pub, hints, "app/v1")
	if err != nil {
		t.Fatalf("Dial fallback: %v", err)
	}
	if conn.Kind != KindTCP {
		t.Fatalf("Kind = %q, want %q (fallback)", conn.Kind, KindTCP)
	}
	stream, err := conn.OpenStream(context.Background())
	if err != nil {
		t.Fatal(err)
	}
	if _, err := stream.Write([]byte("tcp")); err != nil {
		t.Fatal(err)
	}
	if err := stream.CloseWrite(); err != nil {
		t.Fatal(err)
	}
	accepted, err := a.tr.Accept(context.Background())
	if err != nil {
		t.Fatal(err)
	}
	peerStream, err := accepted.AcceptStream(context.Background())
	if err != nil {
		t.Fatal(err)
	}
	got, err := io.ReadAll(peerStream)
	if err != nil {
		t.Fatal(err)
	}
	if string(got) != "tcp" {
		t.Fatalf("peer read %q, want %q", got, "tcp")
	}
}

func TestWrongPeerKey(t *testing.T) {
	a := bindNode(t, []string{"app/v1"})
	b := bindNode(t, []string{"app/v1"})
	wrong := make([]byte, ed25519.PublicKeySize)
	ctx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
	defer cancel()
	_, err := b.tr.Dial(ctx, wrong, dialHints(a), "app/v1")
	if err == nil {
		t.Fatal("Dial succeeded with a wrong expected key")
	}
	if !errors.Is(err, ErrWrongIdentity) {
		t.Fatalf("Dial error = %v, want ErrWrongIdentity", err)
	}
}

func TestWrongALPN(t *testing.T) {
	a := bindNode(t, []string{"app/v1"})
	b := bindNode(t, []string{"app/v1"})
	ctx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
	defer cancel()
	_, err := b.tr.Dial(ctx, a.pub, dialHints(a), "no/such")
	if err == nil {
		t.Fatal("Dial succeeded with an unoffered ALPN")
	}
	if !errors.Is(err, ErrNoALPN) {
		t.Fatalf("error %v does not wrap ErrNoALPN", err)
	}
}

func TestFramingViolation(t *testing.T) {
	a := bindNode(t, []string{"app/v1"})
	_, priv, der := testIdentity(t)
	clientCfg, err := TLSConfig(nil, der, priv, []string{"app/v1"})
	if err != nil {
		t.Fatal(err)
	}
	_, tcpAddr := a.tr.Addresses()

	raw, err := net.Dial("tcp", tcpAddr)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = raw.Close() })
	tlsConn := tls.Client(raw, clientCfg.Clone())
	if err := tlsConn.Handshake(); err != nil {
		t.Fatal(err)
	}
	sess, err := yamux.Client(tlsConn, yamux.DefaultConfig())
	if err != nil {
		t.Fatal(err)
	}
	s, err := sess.OpenStream()
	if err != nil {
		t.Fatal(err)
	}

	if _, err := s.Write([]byte{0x55, 'x'}); err != nil {
		t.Fatal(err)
	}

	accepted, err := a.tr.Accept(context.Background())
	if err != nil {
		t.Fatal(err)
	}
	_, err = accepted.AcceptStream(context.Background())
	if err == nil {
		t.Fatal("AcceptStream accepted a stream with a bad frame byte")
	}
	if !errors.Is(err, ErrProtocol) {
		t.Fatalf("error %v does not wrap ErrProtocol", err)
	}

	select {
	case <-accepted.Done():
	case <-time.After(5 * time.Second):
		t.Fatal("server connection did not close after framing violation")
	}
}
func TestDialAny(t *testing.T) {
	a := bindNode(t, []string{"app/v1"})
	b := bindNode(t, []string{"app/v1"})

	conn := mustConn(t, b, a, nil, "app/v1", KindQUIC)
	if err := conn.Close(0, "done"); err != nil {
		t.Fatal(err)
	}
}

func TestTLSConfigValidation(t *testing.T) {
	pub, priv, der := testIdentity(t)
	if _, err := TLSConfig(pub, der, priv, []string{"app"}); err != nil {
		t.Fatalf("valid config rejected: %v", err)
	}
	otherPub, _, _ := testIdentity(t)
	if _, err := TLSConfig(otherPub, der, priv, []string{"app"}); err == nil {
		t.Fatal("config accepted mismatched leaf public key")
	}
	if _, err := TLSConfig(pub, der, nil, []string{"app"}); err == nil {
		t.Fatal("config accepted nil signer")
	}
	if _, err := TLSConfig(pub, []byte("junk"), priv, []string{"app"}); err == nil {
		t.Fatal("config accepted unparsable certificate")
	}
}

func TestTransportClose(t *testing.T) {
	a := bindNode(t, []string{"app/v1"})
	b := bindNode(t, []string{"app/v1"})

	closed := make(chan error, 1)
	go func() {
		_, err := a.tr.Accept(context.Background())
		closed <- err
	}()
	_ = a.tr.Close()
	select {
	case err := <-closed:
		if err != ErrClosed {
			t.Fatalf("Accept after Close returned %v, want ErrClosed", err)
		}
	case <-time.After(5 * time.Second):
		t.Fatal("Accept did not unblock after Close")
	}

	ctx, cancel := context.WithTimeout(context.Background(), time.Second)
	defer cancel()
	if _, err := b.tr.Dial(ctx, a.pub, dialHints(a), "app/v1"); err == nil {
		t.Fatal("Dial to a closed transport succeeded")
	}
	if err := a.tr.Close(); err != nil {
		t.Fatalf("second Close returned %v", err)
	}
}

func TestPublishOnClosedTransportClosesWithNoError(t *testing.T) {
	closedNode := bindNode(t, []string{"app/v1"})
	if err := closedNode.tr.Close(); err != nil {
		t.Fatalf("Close: %v", err)
	}

	srvPub, srvPriv, srvDer := testIdentity(t)
	srvCfg, err := TLSConfig(srvPub, srvDer, srvPriv, []string{"app/v1"})
	if err != nil {
		t.Fatal(err)
	}
	ql, err := quic.ListenAddr("127.0.0.1:0", srvCfg, &quic.Config{})
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = ql.Close() })

	clientPub, clientPriv, clientDer := testIdentity(t)
	clientCfg, err := TLSConfig(clientPub, clientDer, clientPriv, []string{"app/v1"})
	if err != nil {
		t.Fatal(err)
	}
	clientCfg.ServerName = "127.0.0.1"

	ctx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
	defer cancel()

	type acceptRes struct {
		conn *quic.Conn
		err  error
	}
	accepted := make(chan acceptRes, 1)
	go func() {
		c, err := ql.Accept(ctx)
		accepted <- acceptRes{conn: c, err: err}
	}()

	clientQC, err := quic.DialAddr(ctx, ql.Addr().String(), clientCfg, &quic.Config{})
	if err != nil {
		t.Fatalf("quic DialAddr: %v", err)
	}
	t.Cleanup(func() { _ = clientQC.CloseWithError(0, "cleanup") })

	res := <-accepted
	if res.err != nil {
		t.Fatalf("quic Accept: %v", res.err)
	}
	t.Cleanup(func() { _ = res.conn.CloseWithError(0, "cleanup") })

	closedNode.tr.publish(&Conn{
		Peer:   clientPub,
		ALPN:   "app/v1",
		Kind:   KindQUIC,
		Remote: res.conn.RemoteAddr().String(),
		impl:   &quicConn{c: res.conn},
	})

	select {
	case <-clientQC.Context().Done():
	case <-ctx.Done():
		t.Fatal("client connection remained open after publish on closed transport")
	}

	_, err = clientQC.AcceptStream(ctx)
	if err == nil {
		t.Fatal("AcceptStream succeeded on rejected connection")
	}
	var appErr *quic.ApplicationError
	if !errors.As(err, &appErr) {
		t.Fatalf("AcceptStream error = %v, want *quic.ApplicationError", err)
	}
	if appErr.ErrorCode != 0 {
		t.Fatalf("close error code = %d, want 0", appErr.ErrorCode)
	}
	if !appErr.Remote {
		t.Fatal("expected remote close error on rejected connection")
	}

	if _, err := closedNode.tr.Accept(ctx); !errors.Is(err, ErrClosed) {
		t.Fatalf("Accept on closed transport = %v, want ErrClosed", err)
	}
}
