//go:build no_tsnet

package tailscale

func newBackend(Config) (Backend, error) { return nil, ErrUnsupported }
