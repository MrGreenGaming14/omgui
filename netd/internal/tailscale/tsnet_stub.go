//go:build no_tsnet

package tailscale

const builtinSupported = false

func newBackend(Config) (Backend, error) { return nil, ErrUnsupported }
