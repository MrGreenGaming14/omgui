//go:build !no_tsnet

package tailscale

import (
	"context"
	"errors"
	"io"
	"os"
	"path/filepath"
	"strings"

	"tailscale.com/client/local"
	"tailscale.com/ipn"
	"tailscale.com/tsnet"
)

type tsnetBackend struct {
	*tsnet.Server
	client *local.Client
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
		Dir: cfg.StateDir, Hostname: host, ControlURL: cfg.ControlURL, AuthKey: cfg.AuthKey,
		UserLogf: func(string, ...any) {},
	}}, nil
}

func (b *tsnetBackend) Watch(ctx context.Context, update func(Status, []Peer)) error {
	lc, err := b.LocalClient()
	b.AuthKey = ""
	if err != nil {
		return err
	}
	b.client = lc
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
			if event.BrowseToURL != nil {
				status.AuthURL = *event.BrowseToURL
			}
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
		update(status, peers)
	}
}

func (b *tsnetBackend) Logout(ctx context.Context) error {
	if b.client == nil {
		return nil
	}
	return b.client.Logout(ctx)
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
