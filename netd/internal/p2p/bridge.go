package p2p

import (
	"context"
	"io"
	"net"
)

func bridge(ctx context.Context, stream Stream, conn net.Conn) {
	if ctx != nil {
		stop := context.AfterFunc(ctx, func() {
			_ = conn.Close()
			_ = stream.Close()
		})
		defer stop()
	}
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
