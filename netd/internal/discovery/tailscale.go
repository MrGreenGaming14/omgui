package discovery

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"net"
	"slices"
	"strconv"
	"strings"
	"sync"
	"time"
)

const (
	// maxProbeWorkers bounds how many peers are probed concurrently.
	maxProbeWorkers = 16
	// perPeerTimeout bounds DNS resolution plus all dial probes for one peer.
	perPeerTimeout = 3 * time.Second
)

// ScanTailscale runs `tailscale status --json` and returns the peers that
// answer probe. cliPath is the tailscale executable. port is the TCP port used
// to reach peers. probe must honor the context deadline and returns the node
// ID on success, or an empty string or non-nil error if there is no match.
//
// Parsing mirrors the legacy Rust implementation: only valid DNS names of
// online peers are considered. Up to 16 peers are probed concurrently and each
// peer gets at most 3 seconds total, including DNS resolution and dials.
func ScanTailscale(ctx context.Context, cliPath string, port uint16, probe func(context.Context, string) (string, error)) ([]Peer, error) {
	if probe == nil {
		return nil, errors.New("tailscale: probe must not be nil")
	}
	out, err := runStatusJSON(ctx, cliPath)
	if err != nil {
		return nil, err
	}
	names, err := parseStatus(out)
	if err != nil {
		return nil, err
	}
	peers := scanTailscaleNames(ctx, names, port, probe)
	if err := ctx.Err(); err != nil {
		return nil, err
	}
	return peers, nil
}

// runStatusJSON executes `tailscale status --json` without a shell or window.
func runStatusJSON(ctx context.Context, cliPath string) ([]byte, error) {
	out, err := execNoWindow(ctx, cliPath, "status", "--json").Output()
	if err != nil {
		if ctx.Err() != nil {
			err = ctx.Err()
		}
		return nil, fmt.Errorf("tailscale status: %w", err)
	}
	return out, nil
}

// parseStatus extracts sorted, deduplicated, lowercased DNS names of online
// peers from `tailscale status --json` output. It is deliberately defensive:
// malformed peers are skipped, and structural errors are reported.
func parseStatus(blob []byte) ([]string, error) {
	var root map[string]json.RawMessage
	if err := json.Unmarshal(blob, &root); err != nil {
		return nil, fmt.Errorf("invalid tailscale status: %w", err)
	}
	rawPeers, ok := root["Peer"]
	if !ok {
		return nil, errors.New("tailscale status has no Peer object")
	}
	var peers map[string]json.RawMessage
	if err := json.Unmarshal(rawPeers, &peers); err != nil || peers == nil {
		return nil, errors.New("tailscale status has no Peer object")
	}

	names := make([]string, 0, len(peers))
	for _, raw := range peers {
		var p map[string]json.RawMessage
		if err := json.Unmarshal(raw, &p); err != nil {
			continue
		}
		var online *bool
		if json.Unmarshal(p["Online"], &online) == nil && online != nil && !*online {
			continue
		}
		var host string
		if err := json.Unmarshal(p["DNSName"], &host); err != nil {
			continue
		}
		if name, ok := dnsName(host); ok {
			names = append(names, name)
		}
	}
	slices.Sort(names)
	return slices.Compact(names), nil
}

// dnsName validates a DNS name the way the legacy Rust implementation did:
// at most 253 chars, at least one dot, every label 1-63 chars of ASCII
// letters/digits/hyphens (never starting or ending with a hyphen). The result
// is lowercased.
func dnsName(raw string) (string, bool) {
	name := strings.TrimSuffix(raw, ".")
	if name == "" || len(name) > 253 || !strings.Contains(name, ".") {
		return "", false
	}
	for _, label := range strings.Split(name, ".") {
		if label == "" || len(label) > 63 || label[0] == '-' || label[len(label)-1] == '-' {
			return "", false
		}
		for i := range label {
			c := label[i]
			if !(c >= 'a' && c <= 'z') && !(c >= 'A' && c <= 'Z') &&
				!(c >= '0' && c <= '9') && c != '-' {
				return "", false
			}
		}
	}
	return strings.ToLower(name), true
}

// scanTailscaleNames probes candidates concurrently with bounded workers and a
// per-peer deadline covering DNS resolution and all dial attempts. Results are
// returned in candidate order.
func scanTailscaleNames(ctx context.Context, names []string, port uint16, probe func(context.Context, string) (string, error)) []Peer {
	if len(names) == 0 {
		return nil
	}
	out := make([]Peer, len(names))
	var wg sync.WaitGroup
	workers := min(len(names), maxProbeWorkers)
	for worker := range workers {
		wg.Add(1)
		go func() {
			defer wg.Done()
			for idx := worker; idx < len(names) && ctx.Err() == nil; idx += workers {
				out[idx] = probeCandidate(ctx, names[idx], port, probe)
			}
		}()
	}
	wg.Wait()
	return slices.DeleteFunc(out, func(peer Peer) bool { return peer.PeerHex == "" })
}

// probeCandidate resolves one candidate's addresses and probes each until one
// answers, bounded by perPeerTimeout for the whole peer.
func probeCandidate(ctx context.Context, name string, port uint16, probe func(context.Context, string) (string, error)) Peer {
	perCtx, cancel := context.WithTimeout(ctx, perPeerTimeout)
	defer cancel()

	ips, err := net.DefaultResolver.LookupNetIP(perCtx, "ip", name)
	if err != nil {
		return Peer{}
	}
	for _, ip := range ips {
		if perCtx.Err() != nil {
			break
		}
		addr := net.JoinHostPort(ip.Unmap().String(), strconv.Itoa(int(port)))
		hex, probeErr := probe(perCtx, addr)
		if perCtx.Err() != nil || hex == "" || probeErr != nil {
			continue
		}
		short := name
		if i := strings.IndexByte(short, '.'); i >= 0 {
			short = short[:i]
		}
		return Peer{PeerHex: hex, Name: short, Addresses: []string{addr}, Source: SourceTailscale}
	}
	return Peer{}
}

// ScanTailnetIPs probes embedded-tailnet candidates without OS DNS or CLI.
func ScanTailnetIPs(ctx context.Context, targets map[string]string, port uint16, probe func(context.Context, string) (string, error)) []Peer {
	ips := make([]string, 0, len(targets))
	for ip := range targets {
		ips = append(ips, ip)
	}
	slices.Sort(ips)
	out := make([]Peer, len(ips))
	var wg sync.WaitGroup
	workers := min(len(ips), maxProbeWorkers)
	for worker := range workers {
		wg.Add(1)
		go func() {
			defer wg.Done()
			for idx := worker; idx < len(ips) && ctx.Err() == nil; idx += workers {
				ip := ips[idx]
				addr := net.JoinHostPort(ip, strconv.Itoa(int(port)))
				perCtx, cancel := context.WithTimeout(ctx, perPeerTimeout)
				key, err := probe(perCtx, addr)
				cancel()
				if err == nil && key != "" {
					name, _, _ := strings.Cut(targets[ip], ".")
					out[idx] = Peer{PeerHex: key, Name: name, Addresses: []string{addr}, Source: SourceTailscale}
				}
			}
		}()
	}
	wg.Wait()
	return slices.DeleteFunc(out, func(peer Peer) bool { return peer.PeerHex == "" })
}
