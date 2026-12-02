// Package discovery implements local peer discovery for netd:
// mDNS announcement/browsing and Tailscale status scanning.
package discovery

import (
	"context"
	"errors"
	"fmt"
	"net"
	"slices"
	"strconv"
	"strings"

	"github.com/grandcat/zeroconf"
)

const (
	// mDNSServiceType is the fully-qualified DNS-SD service type.
	mDNSServiceType = "_omgui._udp.local."
	// mDNSService is the service type without the domain.
	mDNSService = "_omgui._udp"
	// mDNSDomain is the mDNS discovery domain.
	mDNSDomain = "local."
	// mDNSInstancePrefix prefixes service instance names, followed by 16 hex chars.
	mDNSInstancePrefix = "omgui-"
	// mDNSLabelChars is the number of node-hex characters used in the instance label.
	mDNSLabelChars = 16

	// SourceMdns marks peers discovered via mDNS.
	SourceMdns = "mdns"
	// SourceTailscale marks peers discovered via Tailscale.
	SourceTailscale = "tailscale"
)

// Peer is a discovered peer. The JSON shape is the stable wire format.
type Peer struct {
	PeerHex   string   `json:"peer_hex"`
	Name      string   `json:"name"`
	Addresses []string `json:"addresses"`
	Source    string   `json:"source"`
}

// StartMDNS announces this node over mDNS and browses for other omgui nodes.
//
// It returns an error when the mDNS multicast sockets cannot be created, the
// announcement cannot be registered, or browsing cannot start. On success it
// runs in the background until ctx is canceled, calling emit for every peer
// discovered (never the local node). Calls to emit are serial; emit should return promptly.
func StartMDNS(ctx context.Context, nodeHex, name string, udpPort, tcpPort uint16, emit func(Peer)) error {
	if err := ctx.Err(); err != nil {
		return err
	}
	if udpPort == 0 || tcpPort == 0 {
		return errors.New("mDNS: udp and tcp ports must not be zero")
	}
	if emit == nil {
		return errors.New("mDNS: emit callback must not be nil")
	}

	instance, ok := mdnsInstance(nodeHex)
	if !ok {
		return errors.New("mDNS: invalid node hex")
	}
	server, err := zeroconf.Register(instance, mDNSService, mDNSDomain, int(udpPort), mdnsTXT(nodeHex, name, tcpPort), nil)
	if err != nil {
		return fmt.Errorf("mDNS: cannot announce %s: %w", instance, err)
	}

	resolver, err := zeroconf.NewResolver()
	if err != nil {
		server.Shutdown()
		return fmt.Errorf("mDNS: cannot start multicast browse: %w", err)
	}

	entries := make(chan *zeroconf.ServiceEntry)
	consumed := make(chan struct{})
	go func() {
		defer close(consumed)
		for entry := range entries {
			if peer, ok := parseEntry(entry, nodeHex); ok {
				emit(peer)
			}
		}
	}()

	// Browse sends the initial query synchronously; zeroconf closes entries when
	// ctx expires, which lets the consumer above finish and the goroutine below
	// unregister the announcement.
	if err := resolver.Browse(ctx, mDNSService, mDNSDomain, entries); err != nil {
		<-consumed
		server.Shutdown()
		return fmt.Errorf("mDNS: cannot start multicast browse: %w", err)
	}
	go func() {
		<-consumed
		server.Shutdown()
	}()
	return nil
}

// mdnsInstance builds the mDNS instance label "omgui-<16hex>".
func mdnsInstance(nodeHex string) (string, bool) {
	if !validNodeHex(nodeHex) {
		return "", false
	}
	return mDNSInstancePrefix + strings.ToLower(nodeHex[:mDNSLabelChars]), true
}

func validNodeHex(node string) bool {
	if len(node) != 64 {
		return false
	}
	for i := range node {
		c := node[i]
		if !(c >= '0' && c <= '9' || c >= 'a' && c <= 'f' || c >= 'A' && c <= 'F') {
			return false
		}
	}
	return true
}

// mdnsTXT builds the TXT record values announced with the service.
func mdnsTXT(nodeHex, name string, tcpPort uint16) []string {
	txt := []string{
		"node=" + nodeHex,
		"tcp=" + strconv.Itoa(int(tcpPort)),
	}
	if name != "" {
		txt = append(txt, "name="+name)
	}
	return txt
}

// txtValue looks up a TXT key case-insensitively (RFC 6763 keys are
// case-insensitive) and returns its value.
func txtValue(text []string, key string) (string, bool) {
	for _, kv := range text {
		k, v, found := strings.Cut(kv, "=")
		if found && strings.EqualFold(k, key) {
			return v, true
		}
	}
	return "", false
}

// parseEntry converts a resolved mDNS service entry into a Peer. It returns
// false for foreign services, malformed entries, and the local node itself.
func parseEntry(entry *zeroconf.ServiceEntry, ownHex string) (Peer, bool) {
	if entry == nil || entry.Port <= 0 || entry.Port > 65535 {
		return Peer{}, false
	}
	if !strings.EqualFold(entry.ServiceName(), mDNSServiceType) {
		return Peer{}, false
	}
	node, ok := txtValue(entry.Text, "node")
	if !ok || !validNodeHex(node) || strings.EqualFold(node, ownHex) {
		return Peer{}, false
	}

	udp := uint16(entry.Port)
	tcp := udp
	if raw, ok := txtValue(entry.Text, "tcp"); ok {
		v, err := strconv.ParseUint(raw, 10, 16)
		if err != nil || v == 0 {
			return Peer{}, false
		}
		tcp = uint16(v)
	}

	numIPs := len(entry.AddrIPv4) + len(entry.AddrIPv6)
	capacity := numIPs
	ports := []uint16{udp}
	if tcp != udp {
		ports = append(ports, tcp)
		capacity *= 2
	}
	addresses := make([]string, 0, capacity)
	for _, port := range ports {
		portStr := strconv.Itoa(int(port))
		for _, ips := range [2][]net.IP{entry.AddrIPv4, entry.AddrIPv6} {
			for _, ip := range ips {
				if len(ip) == net.IPv4len || len(ip) == net.IPv6len {
					addresses = append(addresses, net.JoinHostPort(ip.String(), portStr))
				}
			}
		}
	}
	if len(addresses) == 0 {
		return Peer{}, false
	}
	slices.Sort(addresses)
	addresses = slices.Compact(addresses)

	peer := Peer{PeerHex: strings.ToLower(node), Addresses: addresses, Source: SourceMdns}
	if n, ok := txtValue(entry.Text, "name"); ok && n != "" {
		peer.Name = n
	}
	return peer, true
}
