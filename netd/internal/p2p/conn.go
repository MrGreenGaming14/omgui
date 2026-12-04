package p2p

import (
	"context"
	"crypto/ed25519"
	"fmt"
	"io"
	"time"

	"github.com/hashicorp/yamux"
	"github.com/quic-go/quic-go"
)

// Conn is an authenticated connection to a peer, multiplexed over QUIC or
// TCP (kind KindQUIC or KindTCP).
type Conn struct {
	// Peer is the node public key the peer proved during the handshake.
	Peer ed25519.PublicKey
	// ALPN is the application protocol negotiated for this connection.
	ALPN string
	// Kind is KindQUIC or KindTCP.
	Kind string
	// Remote is the peer's socket address as seen by this node ("ip:port"), or "".
	Remote string

	impl connImpl
}

type connImpl interface {
	OpenStream(context.Context) (Stream, error)
	AcceptStream(context.Context) (Stream, error)
	Done() <-chan struct{}
	Close(code uint32, reason string) error
	SendDatagram([]byte) error
	ReceiveDatagram(context.Context) ([]byte, error)
}

// OpenStream opens a new stream to the peer.
func (c *Conn) OpenStream(ctx context.Context) (Stream, error) {
	return c.impl.OpenStream(ctx)
}

// AcceptStream waits for the next stream opened by the peer.
func (c *Conn) AcceptStream(ctx context.Context) (Stream, error) {
	return c.impl.AcceptStream(ctx)
}

// Done is closed when the connection ends, for any reason.
func (c *Conn) Done() <-chan struct{} {
	return c.impl.Done()
}

// Close closes the connection with an application close code and reason.
// The code is delivered verbatim over QUIC; over TCP it is recorded and the
// yamux session is closed (the code is not part of the yamux wire protocol).
func (c *Conn) Close(code uint32, reason string) error {
	return c.impl.Close(code, reason)
}

// SendDatagram sends an unreliable datagram. Only supported on QUIC
// connections; TCP connections return ErrNotSupported.
func (c *Conn) SendDatagram(b []byte) error {
	return c.impl.SendDatagram(b)
}

// ReceiveDatagram waits for the next datagram. Only supported on QUIC
// connections; TCP connections return ErrNotSupported.
func (c *Conn) ReceiveDatagram(ctx context.Context) ([]byte, error) {
	return c.impl.ReceiveDatagram(ctx)
}

// quicConn adapts a quic-go connection.
type quicConn struct {
	c *quic.Conn
}

func (q *quicConn) OpenStream(ctx context.Context) (Stream, error) {
	s, err := q.c.OpenStreamSync(ctx)
	if err != nil {
		return nil, fmt.Errorf("p2p: open stream: %w", err)
	}
	return &quicStream{s: s}, nil
}

func (q *quicConn) AcceptStream(ctx context.Context) (Stream, error) {
	s, err := q.c.AcceptStream(ctx)
	if err != nil {
		return nil, fmt.Errorf("p2p: accept stream: %w", err)
	}
	return &quicStream{s: s}, nil
}

func (q *quicConn) Done() <-chan struct{} {
	return q.c.Context().Done()
}

func (q *quicConn) Close(code uint32, reason string) error {
	return q.c.CloseWithError(quic.ApplicationErrorCode(code), reason)
}

func (q *quicConn) SendDatagram(b []byte) error {
	return q.c.SendDatagram(b)
}

func (q *quicConn) ReceiveDatagram(ctx context.Context) ([]byte, error) {
	return q.c.ReceiveDatagram(ctx)
}

// tcpConn adapts a yamux session over TLS over TCP. Streams carry the netd
// framing byte 0x00 before payload so protocol violations are detected
// before an application sees a stream.
type tcpConn struct {
	session *yamux.Session
}

// streamFrame is the mandatory first byte of every TCP stream.
const streamFrame = 0x00

func (c *tcpConn) OpenStream(ctx context.Context) (Stream, error) {
	if ctx != nil && ctx.Err() != nil {
		return nil, ctx.Err()
	}
	s, err := c.session.OpenStream()
	if err != nil {
		return nil, fmt.Errorf("p2p: open stream: %w", err)
	}
	if _, err := s.Write([]byte{streamFrame}); err != nil {
		_ = s.Close()
		return nil, fmt.Errorf("p2p: write stream frame: %w", err)
	}
	return &yamuxStream{s: s}, nil
}

func (c *tcpConn) AcceptStream(ctx context.Context) (Stream, error) {
	s, err := c.session.AcceptStreamWithContext(ctx)
	if err != nil {
		return nil, fmt.Errorf("p2p: accept stream: %w", err)
	}
	var frame [1]byte
	if _, err := io.ReadFull(s, frame[:]); err != nil {
		_ = s.Close()
		return nil, fmt.Errorf("p2p: read stream frame: %w", err)
	}
	if frame[0] != streamFrame {
		_ = s.Close()
		_ = c.session.Close()
		return nil, fmt.Errorf("%w: stream frame 0x%02x", ErrProtocol, frame[0])
	}
	return &yamuxStream{s: s}, nil
}

func (c *tcpConn) Done() <-chan struct{} {
	return c.session.CloseChan()
}

func (c *tcpConn) Close(code uint32, reason string) error {
	return c.session.Close()
}

func (c *tcpConn) SendDatagram([]byte) error {
	return ErrNotSupported
}

func (c *tcpConn) ReceiveDatagram(context.Context) ([]byte, error) {
	return nil, ErrNotSupported
}

// quicStream adapts a quic-go stream to the P2P Stream interface.
type quicStream struct {
	s *quic.Stream
}

func (q *quicStream) Read(p []byte) (int, error)  { return q.s.Read(p) }
func (q *quicStream) Write(p []byte) (int, error) { return q.s.Write(p) }

// CloseWrite half-closes the send side: the peer reads EOF once buffered
// data is drained, while this side keeps reading.
func (q *quicStream) CloseWrite() error { return q.s.Close() }

// Close sends FIN and aborts the receive side so reads stop promptly.
func (q *quicStream) Close() error {
	err := q.s.Close()
	q.s.CancelRead(0)
	return err
}

// yamuxStream adapts a yamux stream to the P2P Stream interface.
type yamuxStream struct {
	s *yamux.Stream
}

func (y *yamuxStream) Read(p []byte) (int, error)  { return y.s.Read(p) }
func (y *yamuxStream) Write(p []byte) (int, error) { return y.s.Write(p) }

// CloseWrite half-closes the send side with a FIN; reads stay open until
// the peer closes its side.
func (y *yamuxStream) CloseWrite() error { return y.s.Close() }

// Close half-closes the send side and expires the read deadline so pending
// reads return immediately; writes after close fail with ErrStreamClosed.
func (y *yamuxStream) Close() error {
	err := y.s.Close()
	_ = y.s.SetReadDeadline(time.Now())
	return err
}

var (
	_ connImpl = (*quicConn)(nil)
	_ connImpl = (*tcpConn)(nil)
	_ Stream   = (*quicStream)(nil)
)
