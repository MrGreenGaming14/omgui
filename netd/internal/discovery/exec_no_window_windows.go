//go:build windows

package discovery

import (
	"context"
	"os/exec"
	"syscall"
)

// createNoWindow mirrors the legacy Rust no-window flag for spawned consoles.
const createNoWindow = 0x08000000

// execNoWindow runs a command without showing a console window.
func execNoWindow(ctx context.Context, name string, args ...string) *exec.Cmd {
	cmd := exec.CommandContext(ctx, name, args...)
	cmd.SysProcAttr = &syscall.SysProcAttr{
		HideWindow:    true,
		CreationFlags: createNoWindow,
	}
	return cmd
}
