package p2p

import (
	"io"
	"net"
)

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
