package main

import (
	"bufio"
	"bytes"
	"context"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"os"
	"os/signal"
	"syscall"
	"time"

	"github.com/Security-Society-at-LSU/omgui/netd/internal/ipc"
	"github.com/Security-Society-at-LSU/omgui/netd/internal/p2p"
	netssh "github.com/Security-Society-at-LSU/omgui/netd/internal/ssh"
	"github.com/Security-Society-at-LSU/omgui/netd/internal/web"
)

const (
	secretHexLen = 64

	shutdownBudget = time.Second
)

type bootstrap struct {
	Pipe   string `json:"pipe"`
	Secret string `json:"secret"`
}

var extraControl []func(*ipc.Peer, *ipc.Tokens)
var extraCommand func([]string) (bool, error)

func main() {

	signal.Ignore(syscall.SIGPIPE)
	if err := dispatch(); err != nil {
		fmt.Fprintln(os.Stderr, "omgui-netd:", err)
		os.Exit(1)
	}
}

func dispatch() error {
	if extraCommand != nil {
		if handled, err := extraCommand(os.Args[1:]); handled {
			return err
		}
	}
	return run()
}

func run() error {
	stdin := bufio.NewReader(os.Stdin)

	boot, err := readBootstrap(stdin)
	if err != nil {
		return err
	}
	if err := ipc.ValidateEndpointPath(boot.Pipe); err != nil {
		return err
	}
	secret, err := parseSecret(boot.Secret)
	if err != nil {
		return err
	}

	ln, err := ipc.Listen(boot.Pipe)
	if err != nil {
		return err
	}
	defer func() {
		if err := closeWithin(ln, shutdownBudget); err != nil {
			fmt.Fprintln(os.Stderr, "omgui-netd: closing listener:", err)
		}
	}()

	ctx, cancel := signal.NotifyContext(context.Background(), os.Interrupt, syscall.SIGTERM)
	defer cancel()

	go watchStdinEOF(ctx, cancel, stdin)

	tokens := ipc.NewTokens()

	onControl := func(peer *ipc.Peer) {
		svc := p2p.NewService(peer, tokens)
		svc.Register()
		sshService := netssh.NewService(peer, tokens, svc.Tailnet())
		sshService.Register()
		webService := web.NewService(peer, svc.Tailnet())
		webService.Register()
		svc.OnStop(webService.Stop)
		for _, hook := range extraControl {
			hook(peer, tokens)
		}
		go func() {
			<-peer.Done()
			webService.Close()
			sshService.Close()
			svc.Close()
		}()
	}

	if err := ipc.Serve(ctx, ln, secret, onControl, tokens); err != nil && ctx.Err() == nil {
		return err
	}
	return nil
}

func readBootstrap(r *bufio.Reader) (bootstrap, error) {
	var b bootstrap

	line, err := r.ReadBytes('\n')
	if err != nil && !errors.Is(err, io.EOF) {
		return b, fmt.Errorf("bootstrap: reading stdin: %w", err)
	}
	line = bytes.TrimSpace(line)
	if len(line) == 0 {
		if errors.Is(err, io.EOF) {
			return b, errors.New("bootstrap: stdin closed before the bootstrap line")
		}
		return b, errors.New("bootstrap: empty bootstrap line")
	}

	dec := json.NewDecoder(bytes.NewReader(line))
	dec.DisallowUnknownFields()
	if err := dec.Decode(&b); err != nil {
		return b, fmt.Errorf("bootstrap: invalid JSON: %w", err)
	}
	if dec.More() {
		return b, errors.New("bootstrap: more than one JSON value on the bootstrap line")
	}
	return b, nil
}

func parseSecret(s string) ([32]byte, error) {
	var out [32]byte
	if len(s) != secretHexLen {
		return out, fmt.Errorf("bootstrap: secret must be %d hex characters, got %d", secretHexLen, len(s))
	}
	n, err := hex.Decode(out[:], []byte(s))
	if err != nil {
		return out, fmt.Errorf("bootstrap: secret is not hex: %w", err)
	}
	if n != len(out) {
		return out, fmt.Errorf("bootstrap: secret decoded to %d bytes, want %d", n, len(out))
	}
	return out, nil
}

func watchStdinEOF(ctx context.Context, cancel context.CancelFunc, r *bufio.Reader) {
	buf := make([]byte, 8192)
	for {
		select {
		case <-ctx.Done():
			return
		default:
		}
		_, err := r.Read(buf)
		if err != nil {
			if errors.Is(err, io.EOF) {
				fmt.Fprintln(os.Stderr, "omgui-netd: parent stdin closed; shutting down")
			} else {
				fmt.Fprintf(os.Stderr, "omgui-netd: stdin read: %v\n", err)
			}
			cancel()
			return
		}
	}
}

func closeWithin(c io.Closer, d time.Duration) error {
	done := make(chan error, 1)
	go func() { done <- c.Close() }()
	select {
	case err := <-done:
		return err
	case <-time.After(d):
		return fmt.Errorf("close did not finish within %v", d)
	}
}
