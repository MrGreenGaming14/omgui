//go:build !windows

package discovery

import (
	"context"
	"os/exec"
)

func execNoWindow(ctx context.Context, name string, args ...string) *exec.Cmd {
	return exec.CommandContext(ctx, name, args...)
}
