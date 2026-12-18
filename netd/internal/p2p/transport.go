package p2p

import (
	"context"
	"crypto/ed25519"
	"crypto/tls"
	"errors"
	"fmt"
	"math/rand/v2"
	"net"
	"runtime"
	"strconv"
	"strings"
	"sync"
	"syscall"
	"time"

	"github.com/hashicorp/yamux"
	"github.com/quic-go/quic-go"
)

const (
	KindQUIC = "quic"
	KindTCP  = "tcp"
)

const (
	CloseWrongIdentity uint32 = 0x403

	CloseNoHandler uint32 = 0x404

	CloseBusy uint32 = 0x503
)

const FallbackTimeout = 400 * time.Millisecond

var (
	ErrClosed = errors.New("p2p: transport closed")

	ErrNoALPN        = errors.New("p2p: no shared ALPN")
	ErrWrongIdentity = errors.New("p2p: peer identity does not match")

	ErrProtocol = errors.New("p2p: protocol violation")

	ErrNotSupported = errors.New("p2p: not supported on this connection")
)

const maxConns = 512

type Stream interface {
	CloseWrite() error

	Close() error
	Read(p []byte) (int, error)
	Write(p []byte) (int, error)
}

type Transport struct {
	cfg  *tls.Config
	qcfg *quic.Config

	quicLn *quic.Listener
	tcpLn  net.Listener

	acceptCh chan *Conn

	mu    sync.Mutex
	conns map[*Conn]struct{}
	sem   chan struct{}

	done      chan struct{}
	closeOnce sync.Once
	wg        sync.WaitGroup
}

func Bind(ctx context.Context, addr string, config *tls.Config) (*Transport, error) {
	if ctx != nil && ctx.Err() != nil {
		return nil, ctx.Err()
	}
	if config == nil {
		return nil, errors.New("p2p: nil TLS config")
	}
	if len(config.Certificates) == 0 {
		return nil, errors.New("p2p: TLS config carries no certificate")
	}
	if len(config.NextProtos) == 0 {
		return nil, errors.New("p2p: TLS config carries no ALPN protocols")
	}

	qcfg := &quic.Config{
		HandshakeIdleTimeout: 5 * time.Second,
		MaxIdleTimeout:       30 * time.Second,
		KeepAlivePeriod:      15 * time.Second,
		MaxIncomingStreams:   1024,
		EnableDatagrams:      true,
	}

	host, port, err := net.SplitHostPort(addr)
	if err != nil {
		return nil, fmt.Errorf("p2p: bad address %q: %w", addr, err)
	}

	attempts := 1
	if port == "" || port == "0" {
		attempts = 8
	}
	ql, tl, err := bindPair(host, port, attempts, config, qcfg)
	if err != nil {
		return nil, err
	}

	t := &Transport{
		cfg:      config,
		qcfg:     qcfg,
		quicLn:   ql,
		tcpLn:    tl,
		acceptCh: make(chan *Conn, 64),
		conns:    make(map[*Conn]struct{}),
		sem:      make(chan struct{}, maxConns),
		done:     make(chan struct{}),
	}
	t.wg.Add(2)
	go t.acceptQUIC()
	go t.acceptTCP(tcpListener{Listener: tl})
	return t, nil
}

func bindPair(host, port string, attempts int, config *tls.Config, qcfg *quic.Config) (*quic.Listener, net.Listener, error) {
	for {
		addr := net.JoinHostPort(host, port)
		tl, err := net.Listen("tcp", addr)
		network := "TCP"
		if err == nil {
			udpAddr := addr
			if port == "" || port == "0" {
				udpAddr = net.JoinHostPort(host, strconv.Itoa(tl.Addr().(*net.TCPAddr).Port))
			}
			var ql *quic.Listener
			ql, err = quic.ListenAddr(udpAddr, config, qcfg)
			if err == nil {
				return ql, tl, nil
			}
			_ = tl.Close()
			network = "QUIC"
		}
		attempts--
		if attempts == 0 || !pairedPortTaken(err) {
			return nil, nil, fmt.Errorf("p2p: bind %s: %w", network, err)
		}

		port = strconv.Itoa(49152 + rand.IntN(16384))
	}
}

func pairedPortTaken(err error) bool {
	const (
		wsaAccess    = syscall.Errno(10013)
		wsaAddrInUse = syscall.Errno(10048)
	)
	if errors.Is(err, syscall.EADDRINUSE) {
		return true
	}
	return runtime.GOOS == "windows" && (errors.Is(err, wsaAddrInUse) || errors.Is(err, wsaAccess))
}

func (t *Transport) Addresses() (udp, tcp string) {
	return t.quicLn.Addr().String(), t.tcpLn.Addr().String()
}

func (t *Transport) Accept(ctx context.Context) (*Conn, error) {
	select {
	case c := <-t.acceptCh:
		return c, nil
	case <-ctx.Done():
		return nil, ctx.Err()
	case <-t.done:
		return nil, ErrClosed
	}
}

func (t *Transport) Dial(ctx context.Context, expected ed25519.PublicKey, hints []string, alpn string) (*Conn, error) {
	select {
	case <-t.done:
		return nil, ErrClosed
	default:
	}
	if ctx == nil {
		ctx = context.Background()
	}
	if alpn == "" {
		return nil, errors.New("p2p: empty ALPN")
	}
	if len(hints) == 0 {
		return nil, errors.New("p2p: no address hints")
	}

	qctx, cancel := context.WithTimeout(ctx, FallbackTimeout)
	qc, qerr := t.dialQUIC(qctx, expected, hints, alpn)
	cancel()
	if qerr == nil {
		return qc, nil
	}
	if ctx.Err() != nil {
		return nil, ctx.Err()
	}
	return t.dialTCP(ctx, expected, hints, alpn)
}

func (t *Transport) dialQUIC(ctx context.Context, expected ed25519.PublicKey, hints []string, alpn string) (*Conn, error) {
	var last error
	for _, hint := range hints {
		if ctx.Err() != nil {
			break
		}
		c, err := quic.DialAddr(ctx, hint, t.clientTLS(alpn, hint), t.qcfg)
		if err != nil {
			last = wrapTLS("quic dial", err)
			continue
		}
		st := c.ConnectionState().TLS
		peer, err := peerKey(&st)
		if err != nil {
			_ = c.CloseWithError(quic.ApplicationErrorCode(CloseWrongIdentity), "bad certificate")
			last = err
			continue
		}
		if expected != nil && !equalKey(peer, expected) {
			_ = c.CloseWithError(quic.ApplicationErrorCode(CloseWrongIdentity), "wrong node identity")
			last = fmt.Errorf("%w: expected %x, got %x", ErrWrongIdentity, expected, peer)
			continue
		}
		if st.NegotiatedProtocol != alpn {
			_ = c.CloseWithError(0, "unexpected ALPN")
			last = fmt.Errorf("%w: got %q", ErrNoALPN, st.NegotiatedProtocol)
			continue
		}
		return &Conn{Peer: peer, ALPN: alpn, Kind: KindQUIC, Remote: c.RemoteAddr().String(), impl: &quicConn{c: c}}, nil
	}
	if last == nil {
		last = ctx.Err()
	}
	return nil, last
}

func (t *Transport) dialTCP(ctx context.Context, expected ed25519.PublicKey, hints []string, alpn string) (*Conn, error) {
	var last error
	for _, hint := range hints {
		if ctx.Err() != nil {
			break
		}
		c, err := t.dialTCPOne(ctx, expected, hint, alpn)
		if err == nil {
			return c, nil
		}
		last = err
	}
	if last == nil {
		last = ctx.Err()
	}
	return nil, last
}

func (t *Transport) dialTCPOne(ctx context.Context, expected ed25519.PublicKey, hint, alpn string) (*Conn, error) {
	var d net.Dialer
	raw, err := d.DialContext(ctx, "tcp", hint)
	if err != nil {
		return nil, fmt.Errorf("p2p: dial tcp %s: %w", hint, err)
	}
	return t.handshakeTCP(ctx, raw, expected, hint, alpn, KindTCP)
}

func (t *Transport) handshakeTCP(ctx context.Context, raw net.Conn, expected ed25519.PublicKey, hint, alpn, kind string) (*Conn, error) {
	tlsConn := tls.Client(raw, t.clientTLS(alpn, hint))
	if err := tlsConn.HandshakeContext(ctx); err != nil {
		_ = raw.Close()
		return nil, wrapTLS("tcp handshake", err)
	}
	st := tlsConn.ConnectionState()
	peer, err := peerKey(&st)
	if err != nil {
		_ = raw.Close()
		return nil, err
	}
	if expected != nil && !equalKey(peer, expected) {
		_ = raw.Close()
		return nil, fmt.Errorf("%w: expected %x, got %x", ErrWrongIdentity, expected, peer)
	}
	if st.NegotiatedProtocol != alpn {
		_ = raw.Close()
		return nil, fmt.Errorf("%w: got %q", ErrNoALPN, st.NegotiatedProtocol)
	}
	sess, err := yamux.Client(tlsConn, yamuxConfig())
	if err != nil {
		_ = raw.Close()
		return nil, fmt.Errorf("p2p: yamux client: %w", err)
	}
	return &Conn{Peer: peer, ALPN: alpn, Kind: kind, Remote: raw.RemoteAddr().String(), impl: &tcpConn{session: sess}}, nil
}

func (t *Transport) clientTLS(alpn, addr string) *tls.Config {
	cfg := t.cfg.Clone()
	cfg.NextProtos = []string{alpn}
	if host, _, err := net.SplitHostPort(addr); err == nil && host != "" {
		cfg.ServerName = host
	} else {
		cfg.ServerName = "localhost"
	}
	return cfg
}

func (t *Transport) acceptQUIC() {
	defer t.wg.Done()
	for {
		c, err := t.quicLn.Accept(context.Background())
		if err != nil {
			return
		}
		st := c.ConnectionState().TLS
		peer, err := peerKey(&st)
		if err != nil {
			_ = c.CloseWithError(quic.ApplicationErrorCode(CloseWrongIdentity), "bad certificate")
			continue
		}
		if st.NegotiatedProtocol == "" {
			_ = c.CloseWithError(0, "no ALPN negotiated")
			continue
		}
		t.publish(&Conn{Peer: peer, ALPN: st.NegotiatedProtocol, Kind: KindQUIC, Remote: c.RemoteAddr().String(), impl: &quicConn{c: c}})
	}
}

type tcpListener struct {
	net.Listener
	classify func(net.Addr) string
}

func (t *Transport) acceptTCP(listener tcpListener) {
	defer t.wg.Done()
	for {
		raw, err := listener.Accept()
		if err != nil {
			return
		}
		if !t.tryAcquire() {
			_ = raw.Close()
			continue
		}
		go func() {
			defer t.release()

			_ = raw.SetDeadline(time.Now().Add(10 * time.Second))
			tlsConn := tls.Server(raw, t.cfg)
			if err := tlsConn.Handshake(); err != nil {
				_ = raw.Close()
				return
			}
			st := tlsConn.ConnectionState()
			peer, err := peerKey(&st)
			if err != nil {
				_ = raw.Close()
				return
			}
			if st.NegotiatedProtocol == "" {
				_ = raw.Close()
				return
			}
			sess, err := yamux.Server(tlsConn, yamuxConfig())
			if err != nil {
				_ = raw.Close()
				return
			}

			_ = raw.SetDeadline(time.Time{})
			kind := KindTCP
			if listener.classify != nil {
				kind = listener.classify(raw.RemoteAddr())
			}
			t.publish(&Conn{Peer: peer, ALPN: st.NegotiatedProtocol, Kind: kind, Remote: raw.RemoteAddr().String(), impl: &tcpConn{session: sess}})
		}()
	}
}

func (t *Transport) publish(c *Conn) {
	t.mu.Lock()
	select {
	case <-t.done:
		t.mu.Unlock()
		_ = c.impl.Close(0, "transport closed")
		return
	default:
	}
	t.conns[c] = struct{}{}
	t.mu.Unlock()
	go func() {
		<-c.impl.Done()
		t.mu.Lock()
		delete(t.conns, c)
		t.mu.Unlock()
	}()

	select {
	case t.acceptCh <- c:
	case <-t.done:
		_ = c.impl.Close(0, "transport closed")
	}
}

func (t *Transport) tryAcquire() bool {
	select {
	case t.sem <- struct{}{}:
		return true
	default:
		return false
	}
}

func (t *Transport) release() {
	<-t.sem
}

func (t *Transport) Close() error {
	var err error
	t.closeOnce.Do(func() {
		close(t.done)
		err = t.quicLn.Close()
		if e := t.tcpLn.Close(); err == nil {
			err = e
		}
		t.mu.Lock()
		for c := range t.conns {
			_ = c.impl.Close(0, "transport closed")
		}
		t.mu.Unlock()
		t.wg.Wait()
	})
	return err
}

func peerKey(st *tls.ConnectionState) (ed25519.PublicKey, error) {
	if len(st.PeerCertificates) == 0 {
		return nil, errors.New("p2p: peer presented no certificate")
	}
	pub, ok := st.PeerCertificates[0].PublicKey.(ed25519.PublicKey)
	if !ok {
		return nil, errors.New("p2p: peer certificate is not an Ed25519 key")
	}
	return pub, nil
}

func equalKey(a, b ed25519.PublicKey) bool {
	if len(a) != ed25519.PublicKeySize || len(b) != ed25519.PublicKeySize {
		return false
	}
	return string(a) == string(b)
}

func wrapTLS(what string, err error) error {
	if isNoALPN(err) {
		return fmt.Errorf("p2p: %s: %w: %v", what, ErrNoALPN, err)
	}
	return fmt.Errorf("p2p: %s: %w", what, err)
}

func isNoALPN(err error) bool {
	if err == nil {
		return false
	}
	s := err.Error()
	return strings.Contains(s, "no_application_protocol") || strings.Contains(s, "no application protocol")
}

func yamuxConfig() *yamux.Config {
	cfg := yamux.DefaultConfig()
	cfg.StreamCloseTimeout = 30 * time.Second
	return cfg
}
