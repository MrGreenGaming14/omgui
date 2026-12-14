package discovery

import (
	"context"
	"net"
	"slices"
	"strings"
	"testing"

	"github.com/grandcat/zeroconf"
)

func TestMDNSAnnounceAndParseWithoutMulticast(t *testing.T) {
	nodeHex := strings.Repeat("ab", 32)
	instance, ok := mdnsInstance(nodeHex)
	if !ok || instance != "omgui-"+nodeHex[:16] {
		t.Fatalf("mdnsInstance(%q) = %q, %v", nodeHex, instance, ok)
	}
	if _, ok := mdnsInstance("abcd"); ok {
		t.Fatal("mdnsInstance should reject short node hex")
	}

	txt := mdnsTXT(nodeHex, "seven", 31416)
	if !slices.Equal(txt, []string{"node=" + nodeHex, "tcp=31416", "name=seven"}) {
		t.Fatalf("mdnsTXT = %v", txt)
	}
	if got := mdnsTXT(nodeHex, "", 1); !slices.Equal(got, []string{"node=" + nodeHex, "tcp=1"}) {
		t.Fatalf("mdnsTXT without name = %v", got)
	}

	entry := zeroconf.NewServiceEntry(instance, mDNSService, mDNSDomain)
	entry.Port = 31415
	entry.Text = txt
	entry.AddrIPv4 = []net.IP{net.ParseIP("192.0.2.1"), net.ParseIP("192.0.2.2")}
	entry.AddrIPv6 = []net.IP{net.ParseIP("2001:db8::1")}

	peer, ok := parseEntry(entry, "")
	if !ok {
		t.Fatal("expected entry to parse")
	}
	if peer.PeerHex != nodeHex || peer.Name != "seven" || peer.Source != SourceMdns {
		t.Fatalf("peer = %+v", peer)
	}
	want := []string{
		"192.0.2.1:31415", "192.0.2.1:31416", "192.0.2.2:31415", "192.0.2.2:31416",
		"[2001:db8::1]:31415", "[2001:db8::1]:31416",
	}
	if !slices.Equal(peer.Addresses, want) {
		t.Fatalf("addresses = %v, want %v", peer.Addresses, want)
	}

	// Self messages must be filtered.
	if _, ok := parseEntry(entry, nodeHex); ok {
		t.Fatal("expected self entry to be filtered")
	}

	// Zero port entries are rejected.
	entry.Port = 0
	if _, ok := parseEntry(entry, ""); ok {
		t.Fatal("expected zero-port entry to be rejected")
	}

	// Missing node TXT is rejected.
	entry.Port = 31415
	entry.Text = []string{"name=someone"}
	if _, ok := parseEntry(entry, ""); ok {
		t.Fatal("expected entry without node key to be rejected")
	}

	// Change only the service type on the previously valid announcement.
	other := zeroconf.NewServiceEntry(instance, "_nope._udp", mDNSDomain)
	other.Port, other.Text, other.AddrIPv4 = entry.Port, txt, entry.AddrIPv4
	if _, ok := parseEntry(other, ""); ok {
		t.Fatal("expected foreign service entry to be rejected")
	}
}

func TestMDNSValidationFailsBeforeNetwork(t *testing.T) {
	cases := []struct {
		name             string
		nodeHex          string
		udpPort, tcpPort uint16
	}{
		{"zero udp port", strings.Repeat("aa", 32), 0, 31416},
		{"zero tcp port", strings.Repeat("aa", 32), 31415, 0},
		{"short node hex", "abcd", 31415, 31416},
		{"nil emit", strings.Repeat("aa", 32), 31415, 31416},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			emit := func(Peer) {}
			if tc.name == "nil emit" {
				emit = nil
			}
			if err := StartMDNS(context.Background(), tc.nodeHex, "", tc.udpPort, tc.tcpPort, emit); err == nil {
				t.Fatal("expected error")
			}
		})
	}
}
