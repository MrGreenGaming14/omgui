package tailscale

import (
	"net"
	"net/netip"
	"os"
	"path/filepath"
	"testing"
)

func TestManagerIsLazy(t *testing.T) {
	dir := filepath.Join(t.TempDir(), "tsnet")
	m := NewManager(nil)
	if m.srv != nil || m.Status().State != "Stopped" || m.Matches("node.ts.net", false) {
		t.Fatal("a new manager has an active backend")
	}
	m.Stop()
	if _, err := os.Stat(dir); !os.IsNotExist(err) {
		t.Fatalf("inactive manager touched state: %v", err)
	}
}

func TestTailnetDestinationMatcher(t *testing.T) {
	m := NewManager(nil)
	m.peers = []Peer{
		{DNSName: "peer.my-headscale.example", IP: netip.MustParseAddr("100.76.1.2"), Endpoint: "10.1.2.3:21841"},
		{DNSName: "relay.my-headscale.example", IP: netip.MustParseAddr("100.76.1.3"), Relay: "sea"},
	}
	for _, tc := range []struct {
		name     string
		route    bool
		resolved string
	}{
		{"private.example.ts.net.", true, "private.example.ts.net"},
		{"100.64.0.1", true, "100.64.0.1"},
		{"fd7a:115c:a1e0::1", true, "fd7a:115c:a1e0::1"},
		{"Peer", true, "100.76.1.2"},
		{"peer.my-headscale.example", true, "100.76.1.2"},
		{"100.128.0.1", false, "100.128.0.1"},
		{"some.lan", false, "some.lan"},
		{"ts.net.evil.example", false, "ts.net.evil.example"},
	} {
		route, resolved, _ := m.resolve(tc.name)
		if route != tc.route || resolved != tc.resolved {
			t.Errorf("resolve(%q) = %v, %q", tc.name, route, resolved)
		}
	}
	for _, tc := range []struct {
		ip   string
		want string
	}{
		{"100.76.1.2", "tailscale_direct"},
		{"100.76.1.3", "tailscale_relay"},
	} {
		addr := &net.TCPAddr{IP: net.ParseIP(tc.ip), Port: 31415}
		if kind := m.Kind(addr); kind != tc.want {
			t.Errorf("Kind(%s) = %s, want %s", addr, kind, tc.want)
		}
	}
}
