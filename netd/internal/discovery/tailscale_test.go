package discovery

import (
	"context"
	"net"
	"slices"
	"strings"
	"sync"
	"testing"
	"time"
)

const mixedStatus = `{"Peer":{"a":{"DNSName":"Host.Example.ts.net.","Online":true},"b":{"DNSName":"bad name.ts.net"},"c":{"HostName":"x"},"d":{"DNSName":"off.ts.net","Online":false}}}`

var validStatuses = []string{
	`{"Peer":{}}`,
	`{"Peer":{"a":{}}}`,
	`{"Peer":{"a":{"DNSName":"x.ts.net"}}}`,
}

var invalidStatuses = []string{
	``,
	`nope`,
	`{}`,
	`{"Peer":null}`,
	`{"Peer":[]}`,
	`{"Peer":42}`,
}

func FuzzParseStatus(f *testing.F) {
	f.Add([]byte(mixedStatus))
	for _, status := range slices.Concat(validStatuses, invalidStatuses) {
		f.Add([]byte(status))
	}
	f.Fuzz(func(t *testing.T, data []byte) {
		names, err := parseStatus(data)
		if err != nil {
			return
		}
		for i, name := range names {
			if normalized, ok := dnsName(name); !ok || normalized != name || i > 0 && names[i-1] >= name {
				t.Fatalf("expected sorted, unique, normalized names: %q", names)
			}
		}
	})
}

func TestParseStatusDefensive(t *testing.T) {
	names, err := parseStatus([]byte(mixedStatus))
	if err != nil {
		t.Fatalf("parseStatus: %v", err)
	}
	if !slices.Equal(names, []string{"host.example.ts.net"}) {
		t.Fatalf("names = %v", names)
	}

	for _, c := range validStatuses {
		if _, err := parseStatus([]byte(c)); err != nil {
			t.Fatalf("parseStatus(%s): %v", c, err)
		}
	}

	for _, c := range invalidStatuses {
		if _, err := parseStatus([]byte(c)); err == nil {
			t.Fatalf("parseStatus(%q): expected error", c)
		}
	}
}

func TestDNSNameValidation(t *testing.T) {
	cases := []struct {
		in   string
		want string
		ok   bool
	}{
		{"host.example.ts.net.", "host.example.ts.net", true},
		{"Host.Example.ts.net.", "host.example.ts.net", true},
		{"x.ts.net", "x.ts.net", true},
		{"bad name.ts.net", "", false},
		{"x", "", false},
		{"", "", false},
		{".", "", false},
		{"-bad.ts.net", "", false},
		{"bad-.ts.net", "", false},
		{"bad.-ts.net", "", false},
		{"under_score.ts.net", "", false},
		{strings.Repeat("a", 64) + ".ts.net", "", false},
	}
	for _, tc := range cases {
		got, ok := dnsName(tc.in)
		if ok != tc.ok || got != tc.want {
			t.Errorf("dnsName(%q) = %q, %v; want %q, %v", tc.in, got, ok, tc.want, tc.ok)
		}
	}
}

func ipName(i int) string {
	return net.IPv4(192, 0, 2, byte(i+1)).String()
}

func TestScanParallelProbesBounded(t *testing.T) {
	const n = 32
	names := make([]string, n)
	for i := range names {
		names[i] = ipName(i)
	}

	var mu sync.Mutex
	active, maxActive := 0, 0
	started := make(chan struct{}, n)
	release := make(chan struct{})
	probe := func(ctx context.Context, addr string) (string, error) {
		mu.Lock()
		active++
		if active > maxActive {
			maxActive = active
		}
		mu.Unlock()
		started <- struct{}{}
		select {
		case <-release:
		case <-ctx.Done():
		}
		mu.Lock()
		active--
		mu.Unlock()
		return addr, nil
	}

	done := make(chan []Peer, 1)
	go func() { done <- scanTailscaleNames(context.Background(), names, 31415, probe) }()
	timer := time.NewTimer(2 * time.Second)
	defer timer.Stop()
	for range 16 {
		select {
		case <-started:
		case <-timer.C:
			close(release)
			<-done
			t.Fatal("16 probes did not run concurrently")
		}
	}
	close(release)
	peers := <-done

	if len(peers) != n {
		t.Fatalf("got %d peers, want %d", len(peers), n)
	}
	if maxActive != 16 {
		t.Fatalf("max concurrent probes = %d, want 16", maxActive)
	}
}

func TestScanPerPeerTimeout(t *testing.T) {
	names := []string{ipName(1), ipName(2)}
	probe := func(ctx context.Context, _ string) (string, error) {
		deadline, ok := ctx.Deadline()
		if remaining := time.Until(deadline); !ok || remaining <= 2*time.Second || remaining > 3*time.Second {
			t.Errorf("unexpected probe deadline: %v remaining, set=%v", remaining, ok)
		}
		return "", context.DeadlineExceeded
	}

	peers := scanTailscaleNames(context.Background(), names, 1, probe)

	if len(peers) != 0 {
		t.Fatalf("expected no peers, got %d", len(peers))
	}
}

func TestScanPreservesInputOrderAndSkipsMisses(t *testing.T) {
	names := []string{ipName(1), ipName(2), ipName(3), ipName(4)}
	miss := net.JoinHostPort(ipName(2), "31415")
	probe := func(_ context.Context, addr string) (string, error) {
		if addr == miss {
			return "", nil
		}
		return addr, nil
	}

	peers := scanTailscaleNames(context.Background(), names, 31415, probe)
	if len(peers) != 3 {
		t.Fatalf("got %d peers, want 3", len(peers))
	}
	wantHosts := []string{
		net.JoinHostPort(ipName(1), "31415"),
		net.JoinHostPort(ipName(3), "31415"),
		net.JoinHostPort(ipName(4), "31415"),
	}
	for i, p := range peers {
		if p.PeerHex != wantHosts[i] || p.Name != "192" || p.Source != SourceTailscale || !slices.Equal(p.Addresses, []string{wantHosts[i]}) {
			t.Fatalf("peer %d = %+v", i, p)
		}
	}
}
