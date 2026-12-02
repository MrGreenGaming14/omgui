//go:build unix

package ipc

import (
	"encoding/hex"
	"fmt"
	"net"
	"os"
	"path/filepath"
	"strings"
	"sync"
)

// socketName is the file name of the Unix domain socket inside the private
// directory created by Listen.
const socketName = "ipc.sock"

// seedPrefix is the required leading component of the private directory's
// basename (e.g. "omgui-netd-<32 hex>").
const seedPrefix = "omgui-netd-"

// ValidateEndpointPath checks that p is a full Unix endpoint path of the
// form <root>/omgui-netd-<32 hex>/ipc.sock.
func ValidateEndpointPath(p string) error {
	if filepath.Base(p) != socketName {
		return fmt.Errorf("ipc: endpoint path must end in %q", socketName)
	}
	base := filepath.Base(filepath.Dir(p))
	if !strings.HasPrefix(base, seedPrefix) {
		return fmt.Errorf("ipc: endpoint parent directory must start with %q", seedPrefix)
	}
	suffix := strings.TrimPrefix(base, seedPrefix)
	if len(suffix) != 32 {
		return fmt.Errorf("ipc: endpoint parent suffix must be 32 hex characters, got %d", len(suffix))
	}
	if _, err := hex.DecodeString(suffix); err != nil {
		return fmt.Errorf("ipc: endpoint parent suffix is not hex: %w", err)
	}
	return nil
}

// Listen binds a Unix domain socket at path, creating its parent directory
// fresh (0700) and setting the socket to 0600. The parent directory must not
// already exist: Listen never unlinks, removes, or chmods any path it did
// not create itself. Closing the returned listener removes the socket and
// the parent directory.
func Listen(path string) (net.Listener, error) {
	if err := ValidateEndpointPath(path); err != nil {
		return nil, err
	}

	dir := filepath.Dir(path)
	if err := os.Mkdir(dir, 0o700); err != nil {
		if os.IsExist(err) {
			return nil, fmt.Errorf("ipc: private directory %s already exists; refusing to touch it", dir)
		}
		return nil, fmt.Errorf("ipc: create private directory %s: %w", dir, err)
	}

	ln, err := net.Listen("unix", path)
	if err != nil {
		_ = os.Remove(path)
		_ = os.Remove(dir)
		return nil, fmt.Errorf("ipc: listen on %s: %w", path, err)
	}
	if err := os.Chmod(path, 0o600); err != nil {
		_ = ln.Close()
		_ = os.Remove(path)
		_ = os.Remove(dir)
		return nil, fmt.Errorf("ipc: chmod %s: %w", path, err)
	}
	return &unixListener{Listener: ln, sock: path, dir: dir}, nil
}

// unixListener removes the socket and the private directory when the
// listener is closed. Close is idempotent: later calls return the first result.
type unixListener struct {
	net.Listener
	sock, dir string
	once      sync.Once
	err       error
}

func (l *unixListener) Close() error {
	l.once.Do(func() {
		l.err = l.Listener.Close()
		_ = os.Remove(l.sock)
		_ = os.Remove(l.dir)
	})
	return l.err
}
