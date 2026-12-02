//go:build !windows

package ssh

import (
	"context"
	"net"
)

func dialAgent(ctx context.Context, path string) (net.Conn, error) {
	return (&net.Dialer{}).DialContext(ctx, "unix", path)
}
