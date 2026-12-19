package ssh

import (
	"context"
	"errors"
	"io"
	"strings"
	"sync"
	"time"

	"golang.org/x/crypto/ssh"
)

const maxOutput = 256 << 10

type cappedOutput struct {
	mu      sync.Mutex
	data    []byte
	dropped uint64
}

func (c *cappedOutput) Write(data []byte) (int, error) {
	c.mu.Lock()
	defer c.mu.Unlock()
	n := min(maxOutput-len(c.data), len(data))
	c.data = append(c.data, data[:n]...)
	c.dropped += uint64(len(data) - n)
	return len(data), nil
}

func (c *cappedOutput) snapshot() (string, uint64) {
	c.mu.Lock()
	defer c.mu.Unlock()
	return strings.ToValidUTF8(string(c.data), "\uFFFD"), c.dropped
}

type execOutput struct {
	Stdout        string  `json:"stdout"`
	Stderr        string  `json:"stderr"`
	ExitStatus    *uint32 `json:"exit_status"`
	ExitSignal    *string `json:"exit_signal"`
	StdoutDropped uint64  `json:"stdout_dropped"`
	StderrDropped uint64  `json:"stderr_dropped"`
	End           string  `json:"end"`
}

func (s *Service) cancelOperation(kind string) func(context.Context, request) (any, error) {
	return func(_ context.Context, r request) (any, error) {
		s.mu.Lock()
		defer s.mu.Unlock()
		op := s.operations[kind+":"+r.Operation]
		if op != nil {
			op.cancel()
		}
		return op != nil, nil
	}
}

func (s *Service) trackOperation(ctx context.Context, kind, id, host string) (context.Context, func(), error) {
	ctx, cancel := context.WithCancel(ctx)
	key := kind + ":" + id
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.operations == nil {
		s.operations = make(map[string]*operation)
	}
	if s.operations[key] != nil {
		cancel()
		return nil, nil, rpc("AlreadyExists", "SSH operation is already running")
	}
	op := &operation{cancel: cancel, host: host}
	s.operations[key] = op
	return ctx, func() {
		cancel()
		s.mu.Lock()
		if s.operations[key] == op {
			delete(s.operations, key)
		}
		s.mu.Unlock()
	}, nil
}

func (s *Service) exec(ctx context.Context, r request) (any, error) {
	pooled, err := s.lookup(r.Session)
	if err != nil {
		return nil, err
	}
	if r.Operation == "" || r.TimeoutSecs == 0 || r.TimeoutSecs > 3600 {
		return nil, rpc("InvalidArgument", "invalid SSH command operation or timeout")
	}
	ctx, finish, err := s.trackOperation(ctx, "exec", r.Operation, pooled.host)
	if err != nil {
		return nil, err
	}
	defer finish()
	release, err := s.acquireOperation(pooled.host)
	if err != nil {
		return nil, err
	}
	defer release()

	ctx, stop := context.WithTimeout(ctx, time.Duration(r.TimeoutSecs)*time.Second)
	defer stop()
	return runCommand(ctx, pooled, r.Command)
}

func runCommand(ctx context.Context, pooled *session, command string) (execOutput, error) {
	var stdout, stderr cappedOutput
	out := execOutput{End: "exited"}
	done := make(chan error, 1)
	opened := make(chan *ssh.Session, 1)
	go func() {
		active, err := pooled.client().NewSession()
		if err != nil {
			done <- rpc("Io", "ssh to %s: %v", pooled.host, err)
			return
		}
		defer active.Close()
		opened <- active
		if ctx.Err() != nil {
			return
		}
		active.Stdout, active.Stderr = &stdout, &stderr
		if err := active.Start(command); err != nil {
			done <- rpc("Unsupported", "%s refused to run the command: %v", pooled.host, err)
			return
		}
		done <- active.Wait()
	}()
	var active *ssh.Session
	for {
		select {
		case active = <-opened:
			opened = nil
			continue
		case err := <-done:
			if err == nil {
				code := uint32(0)
				out.ExitStatus = &code
			} else {
				var exit *ssh.ExitError
				var missing *ssh.ExitMissingError
				switch {
				case errors.As(err, &exit):
					if signal := exit.Signal(); signal != "" {
						out.ExitSignal = &signal
					} else if status := exit.ExitStatus(); status >= 0 {
						code := uint32(status)
						out.ExitStatus = &code
					}
				case errors.As(err, &missing), errors.Is(err, io.EOF):
				default:
					return execOutput{}, err
				}
			}
		case <-ctx.Done():
			out.End = "cancelled"
			if errors.Is(ctx.Err(), context.DeadlineExceeded) {
				out.End = "timed_out"
			}
			if active == nil {
				select {
				case active = <-opened:
				default:
				}
			}
			if active != nil {
				_ = active.Signal(ssh.SIGKILL)
				_ = active.Close()
			}
		}
		out.Stdout, out.StdoutDropped = stdout.snapshot()
		out.Stderr, out.StderrDropped = stderr.snapshot()
		return out, nil
	}
}
