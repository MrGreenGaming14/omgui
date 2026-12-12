//go:build !no_tsnet

package tailscale

import (
	"context"
	"errors"
	"io"
	"os"
	"path/filepath"
	"strings"
	"sync/atomic"

	"tailscale.com/client/local"
	"tailscale.com/ipn"
	"tailscale.com/ipn/ipnstate"
	"tailscale.com/tsnet"
)

const builtinSupported = true

type tsnetBackend struct {
	*tsnet.Server
	client atomic.Pointer[local.Client]
}

func newBackend(cfg Config) (Backend, error) {
	if err := os.MkdirAll(cfg.StateDir, 0700); err != nil {
		return nil, err
	}
	// A caller may reuse existing state, but it must never be redirected.
	info, err := os.Lstat(cfg.StateDir)
	if err != nil {
		return nil, err
	}
	if !info.IsDir() {
		return nil, errors.New("tsnet state path must be a directory")
	}
	host := cfg.Hostname
	if host == "" {
		machine, _ := os.Hostname()
		machine, _, _ = strings.Cut(strings.ToLower(machine), ".")
		machine = strings.Map(func(r rune) rune {
			if r >= 'a' && r <= 'z' || r >= '0' && r <= '9' || r == '-' {
				return r
			}
			return '-'
		}, machine)
		host = strings.TrimRight("omgui-"+machine, "-")
		if len(host) > 63 {
			host = strings.TrimRight(host[:63], "-")
		}
	}
	// UserLogf may contain the login URL. Keep it on authenticated IPC.
	return &tsnetBackend{Server: &tsnet.Server{
		Dir: cfg.StateDir, Hostname: host, AuthKey: cfg.AuthKey,
		UserLogf: func(string, ...any) {},
	}}, nil
}

func (b *tsnetBackend) Watch(ctx context.Context, update func(Status, []Peer)) error {
	lc, err := b.LocalClient()
	b.AuthKey = ""
	if err != nil {
		return err
	}
	b.client.Store(lc)
	watch, err := lc.WatchIPNBus(ctx, ipn.NotifyInitialState|ipn.NotifyInitialNetMap|ipn.NotifyNoPrivateKeys)
	if err != nil {
		return err
	}
	defer watch.Close()
	for {
		event, err := watch.Next()
		if err != nil {
			if ctx.Err() != nil || errors.Is(err, io.EOF) {
				return ctx.Err()
			}
			return err
		}
		if event.ErrMessage != nil {
			return errors.New(*event.ErrMessage)
		}
		if event.State == nil && event.NetMap == nil && event.BrowseToURL == nil {
			continue
		}
		current, err := lc.Status(ctx)
		if err != nil {
			return err
		}
		status, peers := snapshot(current)
		if event.BrowseToURL != nil && status.State == "NeedsLogin" {
			status.AuthURL = *event.BrowseToURL
		}
		update(status, peers)
	}
}

func snapshot(current *ipnstate.Status) (Status, []Peer) {
	var status Status
	switch current.BackendState {
	case "Running":
		status.State = "Running"
		for _, ip := range current.TailscaleIPs {
			if ip.Is4() {
				status.IP4 = ip.String()
			} else {
				status.IP6 = ip.String()
			}
		}
		if current.Self != nil {
			status.DNSName = strings.TrimSuffix(current.Self.DNSName, ".")
		}
		if current.CurrentTailnet != nil {
			status.Tailnet = current.CurrentTailnet.Name
		}
	case "NeedsLogin", "NeedsMachineAuth":
		status.State, status.AuthURL = "NeedsLogin", current.AuthURL
	case "Stopped":
		status.State = "Stopped"
	default:
		status.State = "Starting"
	}
	peers := make([]Peer, 0, len(current.Peer))
	for _, peer := range current.Peer {
		if peer.Online && len(peer.TailscaleIPs) != 0 {
			peers = append(peers, Peer{
				DNSName: strings.TrimSuffix(peer.DNSName, "."), IP: peer.TailscaleIPs[0],
				Endpoint: peer.CurAddr, Relay: peer.Relay,
			})
		}
	}
	return status, peers
}

func (b *tsnetBackend) Snapshot(ctx context.Context) (Status, []Peer, error) {
	lc := b.client.Load()
	if lc == nil {
		return Status{}, nil, errors.New("tailscale: status is not available yet")
	}
	current, err := lc.Status(ctx)
	if err != nil {
		return Status{}, nil, err
	}
	status, peers := snapshot(current)
	return status, peers, nil
}

func (b *tsnetBackend) Logout(ctx context.Context) error {
	lc := b.client.Load()
	if lc == nil {
		return nil
	}
	return lc.Logout(ctx)
}

func (b *tsnetBackend) wipeState() error {
	// Remove the embedded node's persistence file. Keep the directory and
	// diagnostics so unrelated files in a user-selected data dir survive.
	err := os.Remove(filepath.Join(b.Dir, "tailscaled.state"))
	if errors.Is(err, os.ErrNotExist) {
		return nil
	}
	return err
}
