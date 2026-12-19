//go:build !windows

package sshtest

import (
	"net"
	"os"
	"path/filepath"
)

func listenAgent(root string) (net.Listener, string, func(), error) {
	dir, err := os.MkdirTemp("/tmp", "omgui-ssh-")
	if err != nil {
		return nil, "", nil, err
	}
	cleanup := func() { _ = os.RemoveAll(dir) }
	path := filepath.Join(dir, "agent.sock")
	ln, err := net.Listen("unix", path)
	if err != nil {
		cleanup()
		return nil, "", nil, err
	}
	return ln, path, cleanup, nil
}
