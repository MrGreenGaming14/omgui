// Package tailscale owns the opt-in embedded tailnet node. Constructing a
// Manager has no side effects. Only an explicit Start creates the backend.
package tailscale

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"net"
	"net/netip"
	"path/filepath"
	"strings"
	"sync"
	"time"

	"github.com/MrGreenGaming14/omp-gui/netd/internal/ipc"
	"tailscale.com/client/local"
)

var ErrUnsupported = errors.New("built-in Tailscale is disabled in this build")

var (
	ipv4Range = netip.MustParsePrefix("100.64.0.0/10")
	ipv6Range = netip.MustParsePrefix("fd7a:115c:a1e0::/48")
)

const kindRefreshTimeout = 500 * time.Millisecond

type Config struct {
	StateDir   string `json:"state_dir"`
	Hostname   string `json:"hostname"`
	AuthKey    string `json:"auth_key"`
	Port       uint16 `json:"p2p_port"`
	SSHRouting bool   `json:"ssh_routing"`
}

type Status struct {
	State   string `json:"state"`
	IP4     string `json:"ip4,omitempty"`
	IP6     string `json:"ip6,omitempty"`
	DNSName string `json:"dns_name,omitempty"`
	Tailnet string `json:"tailnet,omitempty"`
	AuthURL string `json:"auth_url,omitempty"`
	Error   string `json:"error,omitempty"`
}

type Peer struct {
	DNSName  string     `json:"dns_name"`
	IP       netip.Addr `json:"ip"`
	Endpoint string     `json:"-"`
	Relay    string     `json:"-"`
}

type Backend interface {
	Watch(context.Context, func(Status, []Peer)) error
	Snapshot(context.Context) (Status, []Peer, error)
	Dial(context.Context, string, string) (net.Conn, error)
	Listen(string, string) (net.Listener, error)
	LocalClient() (*local.Client, error)
	Logout(context.Context) error
	Close() error
	wipeState() error
}

type Manager struct {
	// life serializes start/stop and keeps backend.Close from racing startup.
	life       sync.Mutex
	mu         sync.RWMutex
	srv        Backend
	generation uint64
	notify     func(string, any) error
	config     Config
	status     Status
	peers      []Peer
	cancel     context.CancelFunc
	done       chan struct{}
}

func NewManager(notify func(string, any) error) *Manager {
	return &Manager{notify: notify, status: Status{State: "Stopped"}}
}

func (m *Manager) Start(config Config) error {
	m.life.Lock()
	defer m.life.Unlock()
	if !filepath.IsAbs(config.StateDir) || filepath.Base(config.StateDir) != "tsnet" {
		return errors.New("Tailscale state must be in an absolute tsnet directory")
	}
	m.mu.RLock()
	same := m.srv != nil && m.status.State != "Error" &&
		m.config.StateDir == config.StateDir && m.config.Hostname == config.Hostname &&
		config.AuthKey == ""
	m.mu.RUnlock()
	if same {
		m.mu.Lock()
		m.config.SSHRouting = config.SSHRouting
		m.config.Port = config.Port
		m.mu.Unlock()
		return nil
	}
	m.stop()
	srv, err := newBackend(config)
	config.AuthKey = ""
	if err != nil {
		return err
	}
	ctx, cancel := context.WithCancel(context.Background())
	done := make(chan struct{})
	m.mu.Lock()
	m.srv, m.config, m.cancel, m.done = srv, config, cancel, done
	m.generation++
	m.mu.Unlock()
	m.update(Status{State: "Starting"}, nil)
	go func() {
		defer close(done)
		if err := srv.Watch(ctx, m.update); err != nil && ctx.Err() == nil {
			m.update(Status{State: "Error", Error: err.Error()}, nil)
		}
	}()
	return nil
}

func (m *Manager) update(status Status, peers []Peer) {
	m.mu.Lock()
	previous := m.status
	m.status, m.peers = status, peers
	m.mu.Unlock()
	if m.notify == nil {
		return
	}
	if previous != status {
		_ = m.notify("tsnet.state_changed", status)
	}
	if status.AuthURL != "" && status.AuthURL != previous.AuthURL {
		_ = m.notify("tsnet.auth_url", map[string]string{"url": status.AuthURL})
	}
	_ = m.notify("tsnet.peers_changed", map[string][]Peer{"online_peers": peers})
}

func (m *Manager) Running() (uint64, bool) {
	m.mu.RLock()
	defer m.mu.RUnlock()
	return m.generation, m.srv != nil && m.status.State == "Running"
}

func (m *Manager) Status() Status {
	m.mu.RLock()
	defer m.mu.RUnlock()
	return m.status
}

func (m *Manager) Stop() {
	m.life.Lock()
	defer m.life.Unlock()
	m.stop()
}

func (m *Manager) stop() {
	if m.srv == nil {
		return
	}
	m.cancel()
	<-m.done
	m.mu.Lock()
	srv := m.srv
	m.srv, m.config = nil, Config{}
	m.mu.Unlock()
	_ = srv.Close()
	m.update(Status{State: "Stopped"}, nil)
}

func (m *Manager) Logout(ctx context.Context) error {
	m.life.Lock()
	defer m.life.Unlock()
	if m.srv == nil {
		return nil
	}
	// The watch loop completes Start before touching the local API. Wait for
	// that loop before issuing Logout, then release the embedded node.
	m.cancel()
	<-m.done
	srv := m.srv
	err := srv.Logout(ctx)
	m.stop()
	return errors.Join(err, srv.wipeState())
}

func (m *Manager) Peers() []Peer {
	m.mu.RLock()
	defer m.mu.RUnlock()
	return append([]Peer(nil), m.peers...)
}

func (m *Manager) resolve(host string) (bool, string, *Peer) {
	host = strings.ToLower(strings.TrimSuffix(host, "."))
	for i := range m.peers {
		p := &m.peers[i]
		dns := strings.ToLower(strings.TrimSuffix(p.DNSName, "."))
		short, _, _ := strings.Cut(dns, ".")
		if host == dns || host == short || host == p.IP.String() {
			return true, p.IP.String(), p
		}
	}
	ip, err := netip.ParseAddr(host)
	return strings.HasSuffix(host, ".ts.net") || (err == nil && (ipv4Range.Contains(ip) || ipv6Range.Contains(ip))), host, nil
}

func (m *Manager) Matches(host string, sshRouting bool) bool {
	m.mu.RLock()
	defer m.mu.RUnlock()
	if m.srv == nil || m.status.State != "Running" || sshRouting && !m.config.SSHRouting {
		return false
	}
	ok, _, _ := m.resolve(host)
	return ok
}

func (m *Manager) Dial(ctx context.Context, network, addr string) (net.Conn, error) {
	host, port, err := net.SplitHostPort(addr)
	if err != nil {
		return nil, err
	}
	m.mu.RLock()
	srv, running := m.srv, m.status.State == "Running"
	_, resolved, _ := m.resolve(host)
	m.mu.RUnlock()
	if srv == nil || !running {
		return nil, errors.New("built-in Tailscale is not connected")
	}
	return srv.Dial(ctx, network, net.JoinHostPort(resolved, port))
}

func (m *Manager) Listen(port uint16) (net.Listener, error) {
	m.mu.RLock()
	srv, running := m.srv, m.status.State == "Running"
	m.mu.RUnlock()
	if srv == nil || !running {
		return nil, errors.New("built-in Tailscale is not connected")
	}
	return srv.Listen("tcp", fmt.Sprintf(":%d", port))
}

func (m *Manager) Web(port uint16) (*local.Client, net.Listener, error) {
	m.mu.RLock()
	srv, running := m.srv, m.status.State == "Running"
	m.mu.RUnlock()
	if !builtinSupported {
		return nil, nil, ErrUnsupported
	}
	if srv == nil || !running {
		return nil, nil, errors.New("built-in Tailscale is not connected; connect it before starting web access")
	}
	lc, err := srv.LocalClient()
	if err != nil {
		return nil, nil, err
	}
	ln, err := srv.Listen("tcp", fmt.Sprintf(":%d", port))
	if err != nil {
		return nil, nil, fmt.Errorf("built-in Tailscale cannot listen on port %d: %w", port, err)
	}
	return lc, ln, nil
}

// refreshPeers replaces the cached peers with a live snapshot so Kind sees paths
// that turned direct after the last IPN bus event.
func (m *Manager) refreshPeers() {
	m.mu.RLock()
	srv := m.srv
	m.mu.RUnlock()
	if srv == nil {
		return
	}
	ctx, cancel := context.WithTimeout(context.Background(), kindRefreshTimeout)
	defer cancel()
	_, peers, err := srv.Snapshot(ctx)
	if err != nil {
		return
	}
	m.mu.Lock()
	if m.srv == srv {
		m.peers = peers
	}
	m.mu.Unlock()
}

func (m *Manager) Kind(addr net.Addr) string {
	host, _, _ := net.SplitHostPort(addr.String())
	m.refreshPeers()
	m.mu.RLock()
	defer m.mu.RUnlock()
	_, _, p := m.resolve(host)
	if p != nil && p.Endpoint != "" {
		return "tailscale_direct"
	}
	return "tailscale_relay"
}

func (m *Manager) Register(peer *ipc.Peer, refresh func()) {
	m.register(peer, "tsnet.start", func(_ context.Context, config Config) error {
		if err := m.Start(config); err != nil {
			return err
		}
		refresh()
		return nil
	})
	m.register(peer, "tsnet.stop", func(_ context.Context, _ Config) error {
		m.Stop()
		refresh()
		return nil
	})
	m.register(peer, "tsnet.logout", func(ctx context.Context, _ Config) error {
		err := m.Logout(ctx)
		refresh()
		return err
	})
	m.register(peer, "tsnet.status", func(_ context.Context, _ Config) error { return nil })
}

func (m *Manager) register(peer *ipc.Peer, method string, handle func(context.Context, Config) error) {
	peer.Handle(method, func(ctx context.Context, raw json.RawMessage) (any, error) {
		var config Config
		if len(raw) != 0 {
			if err := json.Unmarshal(raw, &config); err != nil {
				return nil, &ipc.RPCError{Code: "InvalidArgument", Msg: err.Error()}
			}
		}
		if err := handle(ctx, config); err != nil {
			code := "Io"
			if errors.Is(err, ErrUnsupported) {
				code = "Unsupported"
			}
			return nil, &ipc.RPCError{Code: code, Msg: err.Error()}
		}
		return m.Status(), nil
	})
}
