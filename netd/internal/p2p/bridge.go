package p2p

import (
	"bytes"
	"crypto/rand"
	"encoding/binary"
	"fmt"
	"io"
	"net"
	"sync"
)

// bridge copies data between a P2P stream and a local data connection in both
// directions. EOF on one side half-closes the other side via CloseWrite so
// the peer observes a clean end-of-stream in that direction; the copy ends
// when both directions finish, after which both endpoints are closed.
func bridge(stream Stream, conn net.Conn) {
	done := make(chan struct{}, 2)
	go func() {
		defer func() { done <- struct{}{} }()
		_, _ = io.Copy(stream, conn)
		_ = stream.CloseWrite()
	}()
	go func() {
		defer func() { done <- struct{}{} }()
		_, _ = io.Copy(conn, stream)
		if cw, ok := conn.(interface{ CloseWrite() error }); ok {
			_ = cw.CloseWrite()
		}
	}()
	<-done
	<-done
	_ = conn.Close()
	_ = stream.Close()
}

// datagramBridge relays authenticated datagrams between a loopback UDP socket
// and QUIC connections. Rust->Go packets carry the bridge token (16 bytes),
// the target connection id (8 bytes big-endian), and the payload; the source
// address of the most recent valid packet becomes the destination for
// datagrams received on QUIC connections. Packets without the right token are
// dropped.
type datagramBridge struct {
	conn  *net.UDPConn
	token [16]byte
	s     *Service

	mu  sync.Mutex
	src *net.UDPAddr
}

func newDatagramBridge(addr string, s *Service) (*datagramBridge, error) {
	ua, err := net.ResolveUDPAddr("udp", addr)
	if err != nil {
		return nil, fmt.Errorf("datagram: resolve %q: %w", addr, err)
	}
	if ua.IP == nil || !ua.IP.IsLoopback() {
		return nil, fmt.Errorf("datagram: address %q is not a loopback address", addr)
	}
	c, err := net.ListenUDP("udp", ua)
	if err != nil {
		return nil, fmt.Errorf("datagram: listen on %s: %w", addr, err)
	}
	b := &datagramBridge{conn: c, s: s}
	if _, err := rand.Read(b.token[:]); err != nil {
		c.Close()
		return nil, err
	}
	go b.readLoop()
	return b, nil
}

func (b *datagramBridge) addr() string {
	return b.conn.LocalAddr().String()
}

func (b *datagramBridge) readLoop() {
	buf := make([]byte, 65536)
	for {
		n, src, err := b.conn.ReadFromUDP(buf)
		if err != nil {
			return
		}
		if n < 24 || !bytes.Equal(buf[:16], b.token[:]) {
			continue // missing header or bad token: drop
		}
		connID := binary.BigEndian.Uint64(buf[16:24])
		b.mu.Lock()
		b.src = src
		b.mu.Unlock()
		b.s.forwardDatagram(connID, append([]byte(nil), buf[24:n]...))
	}
}

// forward sends a datagram received on a QUIC connection to the most recent
// valid token source (Go -> Rust direction).
func (b *datagramBridge) forward(sc *svcConn, dg []byte) {
	b.mu.Lock()
	src := b.src
	b.mu.Unlock()
	if src == nil {
		return
	}
	pkt := make([]byte, 8+len(dg))
	binary.BigEndian.PutUint64(pkt, sc.id)
	copy(pkt[8:], dg)
	_, _ = b.conn.WriteToUDP(pkt, src)
}

func (b *datagramBridge) close() {
	_ = b.conn.Close()
}
