package ssh

import (
	"context"
	"net"

	"github.com/Microsoft/go-winio"
)

func dialAgent(ctx context.Context, path string) (net.Conn, error) {
	return winio.DialPipeContext(ctx, path)
}
