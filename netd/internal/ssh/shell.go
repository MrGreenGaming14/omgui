package ssh

import (
	"context"
	"encoding/binary"
	"errors"
	"io"
	"net"
	"sync"
	"time"

	"golang.org/x/crypto/ssh"
)

const (
	frameData    = 1
	frameResize  = 2
	frameExit    = 3
	frameClose   = 4
	maxShellData = 64 << 10
)

func (s *Service) openShell(_ context.Context, r request) (any, error) {
	pooled, err := s.lookup(r.Session)
	if err != nil {
		return nil, err
	}
	release, err := s.acquireOperation(pooled.host)
	if err != nil {
		return nil, err
	}
	active, err := pooled.client().NewSession()
	if err != nil {
		release()
		return nil, rpc("Io", "ssh to %s: %v", pooled.host, err)
	}
	if err := active.RequestPty("xterm-256color", int(r.Rows), int(r.Cols), ssh.TerminalModes{}); err != nil {
		_ = active.Close()
		release()
		return nil, rpc("Unsupported", "%s refused to open a terminal: %v", pooled.host, err)
	}
	stdin, err := active.StdinPipe()
	if err != nil {
		_ = active.Close()
		release()
		return nil, err
	}
	stream := &shellFrames{ctx: s.ctx, ready: make(chan struct{}), idle: s.shellIdleTimeout()}
	active.Stdout, active.Stderr = stream, stream
	if err := active.Shell(); err != nil {
		_ = active.Close()
		release()
		return nil, rpc("Unsupported", "%s refused to open a shell: %v", pooled.host, err)
	}
	token, conn, err := s.tokens.Register(s.ctx)
	if err != nil {
		_ = active.Close()
		close(stream.ready)
		release()
		return nil, err
	}
	go func() {
		stream.run(<-conn, active, stdin)
		release()
	}()
	return map[string]any{"stream_token": token}, nil
}

type shellFrames struct {
	ctx   context.Context
	ready chan struct{}
	wire  net.Conn
	idle  time.Duration
	touch func()
	mu    sync.Mutex
}

func (s *shellFrames) Write(data []byte) (int, error) {
	select {
	case <-s.ready:
	case <-s.ctx.Done():
		return 0, s.ctx.Err()
	}
	if s.wire == nil {
		return 0, io.ErrClosedPipe
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	var header [5]byte
	header[0] = frameData
	written := 0
	for len(data) != 0 {
		n := min(len(data), maxShellData)
		binary.BigEndian.PutUint32(header[1:], uint32(n))
		if _, err := s.wire.Write(header[:]); err != nil {
			return written, err
		}
		m, err := s.wire.Write(data[:n])
		written += m
		if err != nil {
			return written, err
		}
		data = data[n:]
	}
	if s.touch != nil {
		s.touch()
	}
	return written, nil
}

func (s *shellFrames) run(wire net.Conn, active *ssh.Session, stdin io.WriteCloser) {
	touch := make(chan struct{}, 1)
	notify := func() {
		select {
		case touch <- struct{}{}:
		default:
		}
	}
	s.wire = wire
	s.touch = notify
	close(s.ready)
	defer active.Close()
	if wire == nil {
		return
	}
	defer wire.Close()
	go func() {
		_ = readShellFrames(wire, active, stdin, notify)
		_ = stdin.Close()
		_ = active.Close()
	}()
	done := make(chan error, 1)
	go func() { done <- active.Wait() }()
	timeout := s.idle
	if timeout <= 0 {
		timeout = shellIdleTimeout
	}
	idle := time.NewTimer(timeout)
	defer idle.Stop()
	var err error
	for wait := true; wait; {
		select {
		case err = <-done:
			wait = false
		case <-touch:
			if !idle.Stop() {
				select {
				case <-idle.C:
				default:
				}
			}
			idle.Reset(timeout)
		case <-idle.C:
			_ = active.Close()
			_ = wire.Close()
			return
		case <-s.ctx.Done():
			_ = active.Close()
			_ = wire.Close()
			return
		}
	}
	var reply [6]byte
	reply[0] = frameExit
	var exit *ssh.ExitError
	switch {
	case err == nil:
		reply[1] = 1
	case errors.As(err, &exit) && exit.Signal() == "" && exit.ExitStatus() >= 0:
		reply[1] = 1
		binary.BigEndian.PutUint32(reply[2:], uint32(exit.ExitStatus()))
	}

	_, _ = wire.Write(reply[:])
}

func readShellFrames(wire io.Reader, active *ssh.Session, stdin io.Writer, touch func()) error {
	var byteBuf [4]byte
	for {
		if _, err := io.ReadFull(wire, byteBuf[:1]); err != nil {
			return err
		}
		if touch != nil {
			touch()
		}
		switch byteBuf[0] {
		case frameData:
			if _, err := io.ReadFull(wire, byteBuf[:]); err != nil {
				return err
			}
			n := binary.BigEndian.Uint32(byteBuf[:])
			if n > maxShellData {
				return errors.New("oversized SSH shell data frame")
			}
			if _, err := io.CopyN(stdin, wire, int64(n)); err != nil {
				return err
			}
		case frameResize:
			if _, err := io.ReadFull(wire, byteBuf[:]); err != nil {
				return err
			}
			cols, rows := binary.BigEndian.Uint16(byteBuf[:2]), binary.BigEndian.Uint16(byteBuf[2:])
			if err := active.WindowChange(int(rows), int(cols)); err != nil {
				return err
			}
		case frameClose:
			return nil
		default:
			return errors.New("invalid SSH shell frame")
		}
	}
}
