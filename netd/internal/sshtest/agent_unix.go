//go:build !windows

package sshtest

import (
	"net"
	"path/filepath"
)

func listenAgent(root string) (net.Listener, string, error) {
	path := filepath.Join(root, "agent.sock")
	ln, err := net.Listen("unix", path)
	return ln, path, err
}
