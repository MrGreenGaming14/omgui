package p2p

import (
	"context"
	"io"
	"net"
	"testing"
	"time"
)

type pipeStream struct {
	r *io.PipeReader
	w *io.PipeWriter
}

func (s *pipeStream) Read(p []byte) (int, error)  { return s.r.Read(p) }
func (s *pipeStream) Write(p []byte) (int, error) { return s.w.Write(p) }

func (s *pipeStream) CloseWrite() error { return s.w.Close() }

func (s *pipeStream) Close() error {
	rErr := s.r.Close()
	wErr := s.w.Close()
	if rErr != nil {
		return rErr
	}
	return wErr
}

func TestBridgeCancelClosesBlockedEndpoints(t *testing.T) {
	inR, inW := io.Pipe()
	outR, outW := io.Pipe()
	defer inW.Close()
	defer outR.Close()

	stream := &pipeStream{r: inR, w: outW}
	conn, connPeer := net.Pipe()
	defer connPeer.Close()

	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()

	done := make(chan struct{})
	go func() {
		defer close(done)
		bridge(ctx, stream, conn)
	}()

	errCh := make(chan error, 2)
	go func() {
		_, err := connPeer.Write([]byte("a"))
		errCh <- err
	}()
	go func() {
		_, err := inW.Write([]byte("b"))
		errCh <- err
	}()

	var buf [1]byte
	if _, err := io.ReadFull(outR, buf[:]); err != nil {
		t.Fatalf("read forwarded stream byte: %v", err)
	}
	if buf[0] != 'a' {
		t.Fatalf("stream got %q, want 'a'", buf[0])
	}
	if _, err := io.ReadFull(connPeer, buf[:]); err != nil {
		t.Fatalf("read forwarded conn byte: %v", err)
	}
	if buf[0] != 'b' {
		t.Fatalf("conn got %q, want 'b'", buf[0])
	}
	for range 2 {
		if err := <-errCh; err != nil {
			t.Fatalf("initial pipe write: %v", err)
		}
	}

	cancel()

	select {
	case <-done:
	case <-time.After(2 * time.Second):
		t.Fatal("blocked bridge did not exit after context cancellation")
	}

	if _, err := connPeer.Read(buf[:]); err == nil {
		t.Fatal("peer conn read succeeded after bridge cancellation")
	}
	if _, err := outR.Read(buf[:]); err != io.EOF {
		t.Fatalf("peer stream read = %v, want io.EOF", err)
	}
	if _, err := connPeer.Write([]byte("x")); err == nil {
		t.Fatal("peer conn write succeeded after bridge cancellation")
	}
	if _, err := inW.Write([]byte("y")); err == nil {
		t.Fatal("peer stream write succeeded after bridge cancellation")
	}
}
