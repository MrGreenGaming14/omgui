//go:build windows

package ipc

import (
	"encoding/hex"
	"fmt"
	"net"
	"strings"

	"github.com/Microsoft/go-winio"
	"golang.org/x/sys/windows"
)

// pipePrefix is the required leading component of the named-pipe path.
const pipePrefix = `\\.\pipe\omgui-netd-`

// ValidateEndpointPath checks that p is a full Windows named-pipe path of
// the form \\.\pipe\omgui-netd-<32 hex>.
func ValidateEndpointPath(p string) error {
	if !strings.HasPrefix(p, pipePrefix) {
		return fmt.Errorf("ipc: pipe path must start with %q", pipePrefix)
	}
	suffix := strings.TrimPrefix(p, pipePrefix)
	if len(suffix) != 32 {
		return fmt.Errorf("ipc: pipe suffix must be 32 hex characters, got %d", len(suffix))
	}
	if _, err := hex.DecodeString(suffix); err != nil {
		return fmt.Errorf("ipc: pipe suffix is not hex: %w", err)
	}
	return nil
}

// Listen binds a named pipe at path whose access is restricted to the
// current process user account only. Named pipes need no filesystem cleanup:
// the pipe object is destroyed when its last handle closes. Message mode is
// enabled so CloseWrite (half-close) works natively via zero-byte messages.
func Listen(path string) (net.Listener, error) {
	if err := ValidateEndpointPath(path); err != nil {
		return nil, err
	}

	sddl, err := userOnlySDDL()
	if err != nil {
		return nil, err
	}
	ln, err := winio.ListenPipe(path, &winio.PipeConfig{
		SecurityDescriptor: sddl,
		MessageMode:        true,
	})
	if err != nil {
		return nil, fmt.Errorf("ipc: listen pipe %s: %w", path, err)
	}
	return ln, nil
}

// userOnlySDDL returns an SDDL security descriptor granting full control to
// exactly the current process user account. The SID is taken from the
// process token, so the pipe is protected for the user that launched the
// daemon and nobody else.
func userOnlySDDL() (string, error) {
	var tok windows.Token
	if err := windows.OpenProcessToken(windows.CurrentProcess(), windows.TOKEN_QUERY, &tok); err != nil {
		return "", fmt.Errorf("ipc: open process token: %w", err)
	}
	defer tok.Close()

	u, err := tok.GetTokenUser()
	if err != nil {
		return "", fmt.Errorf("ipc: query token user: %w", err)
	}
	if u == nil || u.User.Sid == nil {
		return "", fmt.Errorf("ipc: token has no user SID")
	}
	return "D:P(A;;GA;;;" + u.User.Sid.String() + ")", nil
}
