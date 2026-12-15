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

const pipePrefix = `\\.\pipe\omgui-netd-`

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
