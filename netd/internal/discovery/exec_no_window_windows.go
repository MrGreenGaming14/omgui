//go:build windows

package discovery

import (
	"context"
	"os/exec"
	"syscall"
)

const createNoWindow = 0x08000000

func execNoWindow(ctx context.Context, name string, args ...string) *exec.Cmd {
	cmd := exec.CommandContext(ctx, name, args...)
	cmd.SysProcAttr = &syscall.SysProcAttr{
		HideWindow:    true,
		CreationFlags: createNoWindow,
	}
	return cmd
}
