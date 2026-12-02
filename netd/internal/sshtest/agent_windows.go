package sshtest

import (
	"crypto/sha256"
	"fmt"
	"net"

	"github.com/Microsoft/go-winio"
)

func listenAgent(root string) (net.Listener, string, error) {
	hash := sha256.Sum256([]byte(root))
	path := fmt.Sprintf(`\\.\pipe\omgui-ssh-test-%x`, hash[:16])
	ln, err := winio.ListenPipe(path, nil)
	return ln, path, err
}
