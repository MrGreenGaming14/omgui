package tailscale

import (
	"context"
	"errors"
	"net"
	"net/netip"
	"os"
	"path/filepath"
	"testing"

	"tailscale.com/client/local"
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
		{DNSName: "peer.my-tailnet.example", IP: netip.MustParseAddr("100.76.1.2"), Endpoint: "10.1.2.3:21841"},
		{DNSName: "relay.my-tailnet.example", IP: netip.MustParseAddr("100.76.1.3"), Relay: "sea"},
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
		{"peer.my-tailnet.example", true, "100.76.1.2"},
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

type fakeBackend struct {
	peers []Peer
	err   error
}

func (f *fakeBackend) Watch(ctx context.Context, update func(Status, []Peer)) error {
	<-ctx.Done()
	return nil
}

func (f *fakeBackend) Dial(context.Context, string, string) (net.Conn, error) {
	return nil, errors.New("fake")
}

func (f *fakeBackend) Listen(string, string) (net.Listener, error) {
	return nil, errors.New("fake")
}

func (f *fakeBackend) LocalClient() (*local.Client, error) {
	return nil, errors.New("fake")
}

func (f *fakeBackend) Logout(context.Context) error { return nil }
func (f *fakeBackend) Close() error                 { return nil }
func (f *fakeBackend) wipeState() error             { return nil }

func (f *fakeBackend) Snapshot(context.Context) (Status, []Peer, error) {
	return Status{State: "Running"}, f.peers, f.err
}

func TestKindReadsLiveEndpoint(t *testing.T) {
	m := NewManager(func(string, any) error { return nil })
	m.status = Status{State: "Running"}
	m.peers = []Peer{{IP: netip.MustParseAddr("100.76.1.2")}}
	m.srv = &fakeBackend{peers: []Peer{{IP: netip.MustParseAddr("100.76.1.2"), Endpoint: "10.1.2.3:41641"}}}
	if kind := m.Kind(&net.TCPAddr{IP: net.ParseIP("100.76.1.2"), Port: 31415}); kind != "tailscale_direct" {
		t.Fatalf("Kind(...) = %q, want tailscale_direct", kind)
	}
	m.srv = &fakeBackend{err: errors.New("down")}
	m.peers = []Peer{{IP: netip.MustParseAddr("100.76.1.2")}}
	if kind := m.Kind(&net.TCPAddr{IP: net.ParseIP("100.76.1.2"), Port: 31415}); kind != "tailscale_relay" {
		t.Fatalf("Kind(...) = %q, want tailscale_relay", kind)
	}
}
