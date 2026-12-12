package p2p

import (
	"context"
	"crypto/ed25519"
	"crypto/x509"
	"encoding/base64"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"net"
	"strconv"
	"sync"

	"github.com/MrGreenGaming14/omp-gui/netd/internal/discovery"
	"github.com/MrGreenGaming14/omp-gui/netd/internal/ipc"
	"github.com/MrGreenGaming14/omp-gui/netd/internal/signer"
	"github.com/MrGreenGaming14/omp-gui/netd/internal/tailscale"
)

// RPC error codes returned by the control plane. The Rust peer maps these
// names onto its Errc enum, so the strings are part of the wire contract.
const (
	rpcBusy            = "Busy"
	rpcClosed          = "Closed"
	rpcAuth            = "Auth"
	rpcUnsupported     = "Unsupported"
	rpcInvalidArgument = "InvalidArgument"
	rpcIo              = "Io"
	rpcNotFound        = "NotFound"
)

// Service is the P2P control plane of the daemon. It owns the current bind
// epoch (transport, mDNS, connections, bridges) and answers the p2p.* RPCs
// over the control peer. Bind/stop/dial calls are serialized through a single
// mutex so epoch teardown cannot race a dial or an inbound accept.
type Service struct {
	peer    *ipc.Peer
	tokens  *ipc.Tokens
	tailnet *tailscale.Manager
	refresh chan struct{}
	onStop  func()

	mu     sync.Mutex
	epoch  *epoch
	nextID uint64
	closed bool
}

// epoch is everything a single p2p.bind created. It lives until p2p.stop or
// Service.Close tears it down.
type epoch struct {
	ctx    context.Context
	cancel context.CancelFunc
	pub    ed25519.PublicKey
	tr     *Transport
	dead   bool
	dgram  *datagramBridge
	conns  map[uint64]*svcConn
	// acceptDone is closed when the accept loop ends. Conn watchers,
	// datagram relays, and stream acceptors are tracked by wg; they never
	// take the service mutex, so teardown can wait on them safely.
	listener           net.Listener
	listenerGeneration uint64
	acceptDone         chan struct{}
	wg                 sync.WaitGroup
}

// svcConn is one tracked connection, dialed or accepted.
type svcConn struct {
	id      uint64
	conn    *Conn
	peerHex string
	alpn    string
	kind    string

	mu     sync.Mutex
	reason string // close_conn reason, reported by the conn_closed event
}

// NewService builds the P2P control plane for a control peer. tokens is the
// daemon's shared data-token registry (also wired into ipc.Serve).
func NewService(peer *ipc.Peer, tokens *ipc.Tokens) *Service {
	s := &Service{peer: peer, tokens: tokens, refresh: make(chan struct{}, 1)}
	s.tailnet = tailscale.NewManager(func(event string, status any) error {
		if event == "tsnet.state_changed" {
			s.requestTailnetRefresh()
		}
		return peer.Notify(event, status)
	})
	return s
}

func (s *Service) Tailnet() *tailscale.Manager { return s.tailnet }

func (s *Service) OnStop(stop func()) { s.onStop = stop }

// Register installs every p2p.* RPC handler.
func (s *Service) Register() {
	s.peer.Handle("p2p.bind", s.handleBind)
	s.peer.Handle("p2p.stop", s.handleStop)
	s.peer.Handle("p2p.dial", s.handleDial)
	s.peer.Handle("p2p.dial_any", s.handleDialAny)
	s.peer.Handle("p2p.open_stream", s.handleOpenStream)
	s.peer.Handle("p2p.close_conn", s.handleCloseConn)
	s.peer.Handle("p2p.scan_tailscale", s.handleScanTailscale)
	s.tailnet.Register(s.peer, s.requestTailnetRefresh)
	go func() {
		for {
			select {
			case <-s.peer.Done():
				return
			case <-s.refresh:
				s.refreshTailnetListener()
			}
		}
	}()
}

// Close tears down the current epoch, if any. The peer is already done by
// the time the daemon calls this, so event notifications may fail.
func (s *Service) Close() {
	s.mu.Lock()
	if s.closed {
		s.mu.Unlock()
		return
	}
	s.closed = true
	ep := s.epoch
	s.epoch = nil
	if ep != nil {
		ep.dead = true
	}
	s.mu.Unlock()
	if ep != nil {
		s.teardownEpoch(ep)
	}
	s.tailnet.Stop()
}

type bindRequest struct {
	BindAddr        string   `json:"bind_addr"`
	PubkeyHex       string   `json:"pubkey_hex"`
	CertDerB64      string   `json:"cert_der_b64"`
	Alpns           []string `json:"alpns"`
	Mdns            bool     `json:"mdns"`
	Name            string   `json:"name"`
	DatagramUDPAddr string   `json:"datagram_udp_addr,omitempty"`
}

type mdnsStatus struct {
	State  string `json:"state"`
	Reason string `json:"reason,omitempty"`
}

type bindResponse struct {
	UDP           []string   `json:"udp"`
	TCP           string     `json:"tcp"`
	MdnsStatus    mdnsStatus `json:"mdns_status"`
	DatagramUDP   string     `json:"datagram_udp,omitempty"`
	DatagramToken string     `json:"datagram_token,omitempty"`
}

func (s *Service) handleBind(_ context.Context, raw json.RawMessage) (any, error) {
	var req bindRequest
	if err := json.Unmarshal(raw, &req); err != nil {
		return nil, rpcErr(rpcInvalidArgument, "invalid bind params: "+err.Error())
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.epoch != nil {
		return nil, rpcErr(rpcBusy, "already bound")
	}
	pub, err := hex.DecodeString(req.PubkeyHex)
	if err != nil || len(pub) != ed25519.PublicKeySize {
		return nil, rpcErr(rpcInvalidArgument, "pubkey_hex must be 32 bytes")
	}
	certDER, err := base64.StdEncoding.DecodeString(req.CertDerB64)
	if err != nil {
		return nil, rpcErr(rpcInvalidArgument, "cert_der_b64 is not base64")
	}
	leaf, err := x509.ParseCertificate(certDER)
	if err != nil {
		return nil, rpcErr(rpcInvalidArgument, "cert_der_b64 is not an X.509 certificate")
	}
	leafPub, ok := leaf.PublicKey.(ed25519.PublicKey)
	if !ok || !equalKey(pub, leafPub) {
		return nil, rpcErr(rpcInvalidArgument, "certificate public key does not match pubkey_hex")
	}

	epochCtx, cancel := context.WithCancel(context.Background())
	sig := signer.New(epochCtx, pub, s.peer)
	cfg, err := TLSConfig(pub, certDER, sig, req.Alpns)
	if err != nil {
		cancel()
		return nil, rpcErr(rpcInvalidArgument, err.Error())
	}
	tr, err := Bind(epochCtx, req.BindAddr, cfg)
	if err != nil {
		cancel()
		return nil, rpcErr(rpcInvalidArgument, err.Error())
	}

	ep := &epoch{ctx: epochCtx, cancel: cancel, pub: pub, tr: tr, dead: false, conns: make(map[uint64]*svcConn), acceptDone: make(chan struct{})}
	s.epoch = ep
	s.requestTailnetRefresh()

	udpAddr, tcpAddr := tr.Addresses()
	resp := bindResponse{UDP: []string{udpAddr}, TCP: tcpAddr, MdnsStatus: mdnsStatus{State: "off"}}

	if req.DatagramUDPAddr != "" {
		db, err := newDatagramBridge(req.DatagramUDPAddr, s)
		if err != nil {
			tr.Close()
			cancel()
			s.epoch = nil
			return nil, rpcErr(rpcInvalidArgument, err.Error())
		}
		ep.dgram = db
		resp.DatagramUDP = db.addr()
		resp.DatagramToken = hex.EncodeToString(db.token[:])
	}

	if req.Mdns {
		status := mdnsStatus{State: "active"}
		if err := discovery.StartMDNS(epochCtx, hex.EncodeToString(pub), req.Name, addrPort(udpAddr), addrPort(tcpAddr), func(p discovery.Peer) {
			_ = s.peer.Notify("p2p.nearby_peer", p)
		}); err != nil {
			status = mdnsStatus{State: "failed", Reason: err.Error()}
		}
		resp.MdnsStatus = status
		_ = s.peer.Notify("p2p.mdns_status", status)
	}

	go func() {
		defer close(ep.acceptDone)
		for {
			c, err := tr.Accept(epochCtx)
			if err != nil {
				return
			}
			if !s.addAccepted(ep, c) {
				return
			}
		}
	}()
	return resp, nil
}

func addrPort(addr string) uint16 {
	_, p, err := net.SplitHostPort(addr)
	if err != nil {
		return 0
	}
	v, err := strconv.ParseUint(p, 10, 16)
	if err != nil {
		return 0
	}
	return uint16(v)
}

func (s *Service) handleStop(_ context.Context, _ json.RawMessage) (any, error) {
	if s.onStop != nil {
		s.onStop()
	}
	s.mu.Lock()
	ep := s.epoch
	if ep == nil {
		s.mu.Unlock()
		return nil, nil
	}
	s.epoch = nil
	ep.dead = true
	s.mu.Unlock()
	s.teardownEpoch(ep)
	return nil, nil
}

// teardownEpoch stops a detached epoch: it cancels the epoch context, closes
// the datagram bridge and every tracked connection — dialed ones included,
// since Transport.Close only knows about accepted connections — and waits for
// every epoch goroutine to finish. The caller must have detached the epoch
// from the service (and marked it dead) and must not hold s.mu.
func (s *Service) teardownEpoch(ep *epoch) {
	ep.cancel()
	s.mu.Lock()
	if ep.listener != nil {
		_ = ep.listener.Close()
		ep.listener = nil
	}
	s.mu.Unlock()
	if ep.dgram != nil {
		ep.dgram.close()
	}
	s.mu.Lock()
	conns := make([]*svcConn, 0, len(ep.conns))
	for _, sc := range ep.conns {
		conns = append(conns, sc)
	}
	s.mu.Unlock()
	for _, sc := range conns {
		sc.mu.Lock()
		sc.reason = "stopped"
		sc.mu.Unlock()
		_ = sc.conn.Close(0, "stopped")
	}
	_ = ep.tr.Close()
	// Wait for every conn_closed event of the epoch to be sent before
	// returning. The accept loop is drained separately: it may need the
	// service mutex to drop a late connection, so teardown must not hold it
	// while waiting.
	<-ep.acceptDone
	ep.wg.Wait()
}

type dialRequest struct {
	PeerHex string   `json:"peer_hex"`
	Hints   []string `json:"hints"`
	ALPN    string   `json:"alpn"`
}

type dialAnyRequest struct {
	Addr string `json:"addr"`
	ALPN string `json:"alpn"`
}

type dialResponse struct {
	ConnID        uint64 `json:"conn_id"`
	PeerHex       string `json:"peer_hex"`
	ALPN          string `json:"alpn"`
	TransportKind string `json:"transport_kind"`
}

func (s *Service) handleDial(ctx context.Context, raw json.RawMessage) (any, error) {
	var req dialRequest
	if err := json.Unmarshal(raw, &req); err != nil {
		return nil, rpcErr(rpcInvalidArgument, "invalid dial params: "+err.Error())
	}
	pub, err := hex.DecodeString(req.PeerHex)
	if err != nil || len(pub) != ed25519.PublicKeySize {
		return nil, rpcErr(rpcIo, "peer_hex must be 32 bytes")
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	ep := s.epoch
	if ep == nil {
		return nil, rpcErr(rpcClosed, "not bound")
	}
	c, err := s.dial(ctx, ep.tr, pub, req.Hints, req.ALPN)
	if err != nil {
		return nil, dialErr(err)
	}
	if !equalKey(c.Peer, pub) {
		_ = c.Close(CloseWrongIdentity, "wrong node identity")
		return nil, rpcErr(rpcAuth, "peer identity does not match peer_hex")
	}
	sc := s.registerConnLocked(ep, c)
	return dialResponse{ConnID: sc.id, PeerHex: sc.peerHex, ALPN: sc.alpn, TransportKind: sc.kind}, nil
}

func (s *Service) handleDialAny(ctx context.Context, raw json.RawMessage) (any, error) {
	var req dialAnyRequest
	if err := json.Unmarshal(raw, &req); err != nil {
		return nil, rpcErr(rpcInvalidArgument, "invalid dial_any params: "+err.Error())
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	ep := s.epoch
	if ep == nil {
		return nil, rpcErr(rpcClosed, "not bound")
	}
	c, err := s.dial(ctx, ep.tr, nil, []string{req.Addr}, req.ALPN)
	if err != nil {
		return nil, dialErr(err)
	}
	sc := s.registerConnLocked(ep, c)
	return dialResponse{ConnID: sc.id, PeerHex: sc.peerHex, ALPN: sc.alpn, TransportKind: sc.kind}, nil
}

type openStreamRequest struct {
	ConnID uint64 `json:"conn_id"`
}

type closeConnRequest struct {
	ConnID uint64 `json:"conn_id"`
	Code   uint32 `json:"code"`
	Reason string `json:"reason"`
}

func (s *Service) handleOpenStream(_ context.Context, raw json.RawMessage) (any, error) {
	var req openStreamRequest
	if err := json.Unmarshal(raw, &req); err != nil {
		return nil, rpcErr(rpcInvalidArgument, "invalid open_stream params: "+err.Error())
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	ep := s.epoch
	var sc *svcConn
	if ep != nil {
		sc = ep.conns[req.ConnID]
	}
	if sc == nil {
		return nil, rpcErr(rpcNotFound, "unknown connection")
	}
	st, err := sc.conn.OpenStream(ep.ctx)
	if err != nil {
		return nil, rpcErr(rpcIo, err.Error())
	}
	token, ch, err := s.tokens.Register(ep.ctx)
	if err != nil {
		_ = st.Close()
		return nil, rpcErr(rpcIo, err.Error())
	}
	go waitForDataConn(st, ch)
	return map[string]any{"stream_token": hex.EncodeToString(token[:])}, nil
}

func (s *Service) handleCloseConn(_ context.Context, raw json.RawMessage) (any, error) {
	var req closeConnRequest
	if err := json.Unmarshal(raw, &req); err != nil {
		return nil, rpcErr(rpcInvalidArgument, "invalid close_conn params: "+err.Error())
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	ep := s.epoch
	var sc *svcConn
	if ep != nil {
		sc = ep.conns[req.ConnID]
	}
	if sc != nil {
		sc.mu.Lock()
		sc.reason = req.Reason
		sc.mu.Unlock()
		_ = sc.conn.Close(req.Code, req.Reason)
	}
	return nil, nil
}

type scanTailscaleRequest struct {
	CliPath string `json:"cli_path"`
	Port    uint16 `json:"port"`
	ALPN    string `json:"alpn"`
}

func (s *Service) handleScanTailscale(ctx context.Context, raw json.RawMessage) (any, error) {
	var req scanTailscaleRequest
	if err := json.Unmarshal(raw, &req); err != nil {
		return nil, rpcErr(rpcInvalidArgument, "invalid scan_tailscale params: "+err.Error())
	}
	s.mu.Lock()
	ep := s.epoch
	s.mu.Unlock()
	if ep == nil {
		return nil, rpcErr(rpcClosed, "not bound")
	}
	probe := func(pctx context.Context, addr string) (string, error) {
		c, err := s.dial(pctx, ep.tr, nil, []string{addr}, req.ALPN)
		if err != nil {
			return "", err
		}
		defer c.Close(0, "scan probe")
		if equalKey(c.Peer, ep.pub) {
			return "", nil // exclude the own key
		}
		return hex.EncodeToString(c.Peer), nil
	}
	var peers []discovery.Peer
	var err error
	if req.CliPath == "" {
		targets := make(map[string]string)
		for _, node := range s.tailnet.Peers() {
			targets[node.IP.String()] = node.DNSName
		}
		peers = discovery.ScanTailnetIPs(ctx, targets, req.Port, probe)
		err = ctx.Err()
	} else {
		peers, err = discovery.ScanTailscale(ctx, req.CliPath, req.Port, probe)
	}
	if peers == nil {
		peers = []discovery.Peer{}
	}
	if err != nil {
		return nil, rpcErr(rpcIo, err.Error())
	}
	return peers, nil
}

// registerConnLocked registers c in the epoch, assigns it a daemon-lifetime
// unique id, and starts its conn_closed watcher. Callers hold s.mu.
func (s *Service) registerConnLocked(ep *epoch, c *Conn) *svcConn {
	s.nextID++
	sc := &svcConn{id: s.nextID, conn: c, peerHex: hex.EncodeToString(c.Peer), alpn: c.ALPN, kind: c.Kind}
	ep.conns[sc.id] = sc
	ep.wg.Add(1)
	go s.watchConn(ep, sc)
	if ep.dgram != nil && c.Kind == KindQUIC {
		ep.wg.Add(1)
		go s.watchDatagrams(ep, sc)
	}
	return sc
}

// addAccepted registers an inbound connection, announces it, and starts its
// stream-accept loop. It returns false when the epoch is already torn down.
func (s *Service) addAccepted(ep *epoch, c *Conn) bool {
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.epoch != ep || ep.dead {
		_ = c.Close(0, "stopped")
		return false
	}
	sc := s.registerConnLocked(ep, c)
	_ = s.peer.Notify("p2p.inbound_conn", map[string]any{
		"conn_id":        sc.id,
		"peer_hex":       sc.peerHex,
		"alpn":           sc.alpn,
		"transport_kind": sc.kind,
		"remote_addr":    c.Remote,
	})
	ep.wg.Add(1)
	go s.acceptStreams(ep, sc)
	return true
}

// watchConn emits p2p.conn_closed exactly once per connection, when the
// transport connection ends for any reason.
func (s *Service) watchConn(ep *epoch, sc *svcConn) {
	defer ep.wg.Done()
	<-sc.conn.Done()
	sc.mu.Lock()
	reason := sc.reason
	sc.mu.Unlock()
	_ = s.peer.Notify("p2p.conn_closed", map[string]any{
		"conn_id": sc.id,
		"reason":  reason,
	})
}

// acceptStreams runs on accepted connections only: every stream the remote
// opens gets a data token and an inbound_stream event, then bridges once the
// Rust side connects its data pipe. Dialed connections never accept streams.
func (s *Service) acceptStreams(ep *epoch, sc *svcConn) {
	defer ep.wg.Done()
	for {
		st, err := sc.conn.AcceptStream(ep.ctx)
		if err != nil {
			return
		}
		token, ch, err := s.tokens.Register(ep.ctx)
		if err != nil {
			_ = st.Close()
			return
		}
		_ = s.peer.Notify("p2p.inbound_stream", map[string]any{
			"conn_id":      sc.id,
			"stream_token": hex.EncodeToString(token[:]),
		})
		go waitForDataConn(st, ch)
	}
}

// waitForDataConn waits for the data connection carrying the stream token.
// If the token expires (or the epoch ends) before Rust connects, the P2P
// stream is closed.
func waitForDataConn(st Stream, ch <-chan net.Conn) {
	conn, ok := <-ch
	if !ok {
		_ = st.Close()
		return
	}
	bridge(st, conn)
}

// watchDatagrams relays datagrams received on a QUIC connection to the
// datagram bridge (Go -> Rust direction).
func (s *Service) watchDatagrams(ep *epoch, sc *svcConn) {
	defer ep.wg.Done()
	for {
		dg, err := sc.conn.ReceiveDatagram(ep.ctx)
		if err != nil {
			return
		}
		ep.dgram.forward(sc, dg)
	}
}

// forwardDatagram sends a datagram received from the UDP bridge onto a QUIC
// connection (Rust -> Go direction).
func (s *Service) forwardDatagram(connID uint64, payload []byte) {
	s.mu.Lock()
	ep := s.epoch
	var sc *svcConn
	if ep != nil {
		sc = ep.conns[connID]
	}
	s.mu.Unlock()
	if sc != nil {
		_ = sc.conn.SendDatagram(payload)
	}
}

func dialErr(err error) error {
	if errors.Is(err, ErrWrongIdentity) {
		return rpcErr(rpcAuth, err.Error())
	}
	if errors.Is(err, ErrNoALPN) {
		return rpcErr(rpcUnsupported, fmt.Sprintf("peer does not serve the ALPN (0x404): %v", err))
	}
	return rpcErr(rpcIo, err.Error())
}

func rpcErr(code, msg string) error {
	return &ipc.RPCError{Code: code, Msg: msg}
}
