//go:build !windows

package discovery

import (
	"context"
	"os/exec"
)

// execNoWindow runs a command; non-Windows platforms have no console window
// concern, so this is a plain context-bound exec.
func execNoWindow(ctx context.Context, name string, args ...string) *exec.Cmd {
	return exec.CommandContext(ctx, name, args...)
}
