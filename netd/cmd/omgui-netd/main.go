// Command omgui-netd is the daemon child spawned by the OmGui desktop
// application. It reads a single JSON bootstrap line from stdin, binds its
// platform IPC endpoint, and serves IPC requests until a signal or stdin EOF
// tells it to stop.
//
// Bootstrap contract (one line, JSON, written by the parent before any IPC):
//
//	pipe:   full platform endpoint path
//	secret: 64 hex chars = the 32-byte secret guarding the IPC session
//
// Windows pipe: \\.\pipe\omgui-netd-<32 hex> (the parent pre-validates and
// the daemon re-validates the prefix and the random hex suffix).
// Unix pipe:   <parent-chosen root>/omgui-netd-<32 hex>/ipc.sock; the
// daemon creates the parent directory fresh (0700) and the socket (0600),
// never touching preexisting paths.
//
// The daemon keeps reading stdin after bootstrap: once the parent's stdin
// pipe reaches EOF, the parent is gone and the daemon shuts down.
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

	"github.com/MrGreenGaming14/omp-gui/netd/internal/ipc"
	"github.com/MrGreenGaming14/omp-gui/netd/internal/p2p"
	netssh "github.com/MrGreenGaming14/omp-gui/netd/internal/ssh"
	"github.com/MrGreenGaming14/omp-gui/netd/internal/web"
)

const (
	// secretHexLen is the length of the hex-encoded IPC secret.
	secretHexLen = 64
	// shutdownBudget bounds listener close during shutdown.
	shutdownBudget = time.Second
)

type bootstrap struct {
	Pipe   string `json:"pipe"`
	Secret string `json:"secret"`
}

// extraControl holds test-only control routes (see testroutes.go under the
// omgui_netd_test build tag). Production builds leave it empty.
var extraControl []func(*ipc.Peer, *ipc.Tokens)
var extraCommand func([]string) (bool, error)

func main() {
	// The parent owns our stderr pipe; once it dies, writes there must fail with
	// EPIPE instead of killing the daemon before it removes its socket directory.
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

// run performs the full daemon lifecycle. It returns the first fatal error;
// a clean shutdown returns nil regardless of how it was requested.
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

	// EOF watchdog: if the parent's stdin pipe closes, the parent is gone;
	// shut down instead of lingering. The buffered reader is deliberately
	// kept (not closed) so EOF stays observable.
	go watchStdinEOF(ctx, cancel, stdin)

	tokens := ipc.NewTokens()

	// onControl wires the P2P control plane onto the authenticated control
	// peer and runs any test-only routes, then closes the service when the
	// peer is done (the daemon is exiting).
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

// readBootstrap reads the single JSON bootstrap line from r. The caller
// keeps r open afterwards so the EOF watchdog can observe the parent going
// away.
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

// parseSecret decodes the 64-hex bootstrap secret into 32 bytes.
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

// watchStdinEOF drains stdin until EOF or a read error, then cancels the
// context so the daemon shuts down. Data on stdin after bootstrap is
// unexpected but harmless: it is drained so EOF stays observable.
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

// closeWithin closes c, giving it at most d to finish. It is used to keep
// the daemon's shutdown within its budget even if a close wedges.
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
