package p2p

import (
	"io"
	"net"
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
