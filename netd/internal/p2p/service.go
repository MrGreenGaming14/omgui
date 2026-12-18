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

	"github.com/Security-Society-at-LSU/omgui/netd/internal/discovery"
	"github.com/Security-Society-at-LSU/omgui/netd/internal/ipc"
	"github.com/Security-Society-at-LSU/omgui/netd/internal/signer"
	"github.com/Security-Society-at-LSU/omgui/netd/internal/tailscale"
)

const (
	rpcBusy            = "Busy"
	rpcClosed          = "Closed"
	rpcAuth            = "Auth"
	rpcUnsupported     = "Unsupported"
	rpcInvalidArgument = "InvalidArgument"
	rpcIo              = "Io"
	rpcNotFound        = "NotFound"
)

type Service struct {
	peer    *ipc.Peer
	tokens  *ipc.Tokens
	tailnet *tailscale.Manager
	refresh chan struct{}
	onStop  func()
	limits  Limits

	mu     sync.Mutex
	epoch  *epoch
	nextID uint64
	closed bool
}

type epoch struct {
	ctx    context.Context
	cancel context.CancelFunc
	pub    ed25519.PublicKey
	tr     *Transport
	dead   bool
	conns  map[uint64]*svcConn

	inboundConns           *peerQuota
	outboundConns          *peerQuota
	inboundStreams         *peerQuota
	outboundStreams        *peerQuota
	pendingInboundStreams  *peerQuota
	pendingOutboundStreams *peerQuota

	listener           net.Listener
	listenerGeneration uint64
	acceptDone         chan struct{}
	wg                 sync.WaitGroup
}

type svcConn struct {
	id      uint64
	conn    *Conn
	peerHex string
	alpn    string
	kind    string
	lease   *quotaLease

	mu     sync.Mutex
	reason string
}

func NewService(peer *ipc.Peer, tokens *ipc.Tokens) *Service {
	return newServiceWithLimits(peer, tokens, DefaultLimits())
}

func newServiceWithLimits(peer *ipc.Peer, tokens *ipc.Tokens, limits Limits) *Service {
	s := &Service{
		peer:    peer,
		tokens:  tokens,
		refresh: make(chan struct{}, 1),
		limits:  limits,
	}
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
	BindAddr   string   `json:"bind_addr"`
	PubkeyHex  string   `json:"pubkey_hex"`
	CertDerB64 string   `json:"cert_der_b64"`
	Alpns      []string `json:"alpns"`
	Mdns       bool     `json:"mdns"`
	Name       string   `json:"name"`
}

type mdnsStatus struct {
	State  string `json:"state"`
	Reason string `json:"reason,omitempty"`
}

type bindResponse struct {
	UDP        []string   `json:"udp"`
	TCP        string     `json:"tcp"`
	MdnsStatus mdnsStatus `json:"mdns_status"`
}

func (s *Service) handleBind(_ context.Context, raw json.RawMessage) (any, error) {
	var req bindRequest
	if err := json.Unmarshal(raw, &req); err != nil {
		return nil, rpcErr(rpcInvalidArgument, "invalid bind params: "+err.Error())
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.closed {
		return nil, rpcErr(rpcClosed, "service closed")
	}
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

	ep := &epoch{
		ctx:                    epochCtx,
		cancel:                 cancel,
		pub:                    pub,
		tr:                     tr,
		dead:                   false,
		conns:                  make(map[uint64]*svcConn),
		inboundConns:           newPeerQuota(s.limits.MaxInboundConnsPerPeer, s.limits.MaxInboundConnsGlobal, "inbound connection"),
		outboundConns:          newPeerQuota(s.limits.MaxOutboundConnsPerPeer, s.limits.MaxOutboundConnsGlobal, "outbound connection"),
		inboundStreams:         newPeerQuota(s.limits.MaxInboundStreamsPerPeer, s.limits.MaxInboundStreamsGlobal, "inbound stream"),
		outboundStreams:        newPeerQuota(s.limits.MaxOutboundStreamsPerPeer, s.limits.MaxOutboundStreamsGlobal, "outbound stream"),
		pendingInboundStreams:  newPeerQuota(s.limits.MaxPendingInboundStreamsPerPeer, s.limits.MaxPendingInboundStreamsGlobal, "pending inbound stream"),
		pendingOutboundStreams: newPeerQuota(s.limits.MaxPendingOutboundStreamsPerPeer, s.limits.MaxPendingOutboundStreamsGlobal, "pending outbound stream"),
		acceptDone:             make(chan struct{}),
	}
	s.epoch = ep
	s.requestTailnetRefresh()

	udpAddr, tcpAddr := tr.Addresses()
	resp := bindResponse{UDP: []string{udpAddr}, TCP: tcpAddr, MdnsStatus: mdnsStatus{State: "off"}}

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

func (s *Service) teardownEpoch(ep *epoch) {
	ep.cancel()
	s.mu.Lock()
	if ep.listener != nil {
		_ = ep.listener.Close()
		ep.listener = nil
	}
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
	return s.dialAndRegister(ctx, pub, req.Hints, req.ALPN)
}

func (s *Service) handleDialAny(ctx context.Context, raw json.RawMessage) (any, error) {
	var req dialAnyRequest
	if err := json.Unmarshal(raw, &req); err != nil {
		return nil, rpcErr(rpcInvalidArgument, "invalid dial_any params: "+err.Error())
	}
	return s.dialAndRegister(ctx, nil, []string{req.Addr}, req.ALPN)
}

func (s *Service) dialAndRegister(ctx context.Context, expected ed25519.PublicKey, hints []string, alpn string) (any, error) {
	s.mu.Lock()
	ep := s.epoch
	if ep == nil || ep.dead || s.closed {
		s.mu.Unlock()
		return nil, rpcErr(rpcClosed, "not bound")
	}
	var lease *quotaLease
	var err error
	if expected != nil {
		lease, err = ep.outboundConns.tryReserve(hex.EncodeToString(expected))
	} else {
		lease, err = ep.outboundConns.tryReserveGlobal()
	}
	if err != nil {
		s.mu.Unlock()
		return nil, rpcErr(rpcBusy, err.Error())
	}
	s.mu.Unlock()

	committed := false
	defer func() {
		if !committed {
			lease.release()
		}
	}()

	dialCtx, cancel := context.WithCancel(ctx)
	stop := context.AfterFunc(ep.ctx, cancel)
	c, err := s.dial(dialCtx, ep.tr, expected, hints, alpn)
	stop()
	cancel()
	if err != nil {
		if ep.ctx.Err() != nil {
			return nil, rpcErr(rpcClosed, "not bound")
		}
		return nil, dialErr(err)
	}
	if expected != nil && !equalKey(c.Peer, expected) {
		_ = c.Close(CloseWrongIdentity, "wrong node identity")
		return nil, rpcErr(rpcAuth, "peer identity does not match peer_hex")
	}

	s.mu.Lock()
	defer s.mu.Unlock()
	if s.epoch != ep || ep.dead || s.closed {
		_ = c.Close(0, "stopped")
		return nil, rpcErr(rpcClosed, "not bound")
	}
	if expected == nil {
		if err := lease.assignPeer(hex.EncodeToString(c.Peer)); err != nil {
			_ = c.Close(CloseBusy, "busy")
			return nil, rpcErr(rpcBusy, err.Error())
		}
	}
	committed = true
	sc := s.registerConnLocked(ep, c, lease)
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
	ep := s.epoch
	var sc *svcConn
	if ep != nil && !ep.dead && !s.closed {
		sc = ep.conns[req.ConnID]
	}
	if sc == nil {
		s.mu.Unlock()
		return nil, rpcErr(rpcNotFound, "unknown connection")
	}
	streamLease, err := ep.outboundStreams.tryReserve(sc.peerHex)
	if err != nil {
		s.mu.Unlock()
		return nil, rpcErr(rpcBusy, err.Error())
	}
	pendingLease, err := ep.pendingOutboundStreams.tryReserve(sc.peerHex)
	if err != nil {
		streamLease.release()
		s.mu.Unlock()
		return nil, rpcErr(rpcBusy, err.Error())
	}
	conn, epCtx := sc.conn, ep.ctx
	s.mu.Unlock()

	committed := false
	defer func() {
		if !committed {
			pendingLease.release()
			streamLease.release()
		}
	}()

	st, err := conn.OpenStream(epCtx)
	if err != nil {
		return nil, rpcErr(rpcIo, err.Error())
	}

	s.mu.Lock()
	if s.epoch != ep || ep.dead || s.closed {
		s.mu.Unlock()
		_ = st.Close()
		return nil, rpcErr(rpcClosed, "not bound")
	}
	token, ch, err := s.tokens.Register(ep.ctx)
	if err != nil {
		s.mu.Unlock()
		_ = st.Close()
		if errors.Is(err, ipc.ErrTokensFull) {
			return nil, rpcErr(rpcBusy, err.Error())
		}
		return nil, rpcErr(rpcIo, err.Error())
	}
	committed = true
	ep.wg.Add(1)
	go s.waitForDataConn(ep, st, ch, pendingLease, streamLease)
	s.mu.Unlock()
	return map[string]any{"stream_token": hex.EncodeToString(token[:])}, nil
}

func (s *Service) handleCloseConn(_ context.Context, raw json.RawMessage) (any, error) {
	var req closeConnRequest
	if err := json.Unmarshal(raw, &req); err != nil {
		return nil, rpcErr(rpcInvalidArgument, "invalid close_conn params: "+err.Error())
	}
	s.mu.Lock()
	ep := s.epoch
	var sc *svcConn
	if ep != nil {
		sc = ep.conns[req.ConnID]
	}
	s.mu.Unlock()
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
			return "", nil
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

func (s *Service) registerConnLocked(ep *epoch, c *Conn, lease *quotaLease) *svcConn {
	s.nextID++
	sc := &svcConn{
		id:      s.nextID,
		conn:    c,
		peerHex: hex.EncodeToString(c.Peer),
		alpn:    c.ALPN,
		kind:    c.Kind,
		lease:   lease,
	}
	ep.conns[sc.id] = sc
	ep.wg.Add(1)
	go s.watchConn(ep, sc)
	return sc
}

func (s *Service) addAccepted(ep *epoch, c *Conn) bool {
	peerHex := hex.EncodeToString(c.Peer)
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.epoch != ep || ep.dead || s.closed {
		_ = c.Close(0, "stopped")
		return false
	}
	lease, err := ep.inboundConns.tryReserve(peerHex)
	if err != nil {
		_ = c.Close(CloseBusy, "busy")
		return true
	}
	sc := s.registerConnLocked(ep, c, lease)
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

func (s *Service) watchConn(ep *epoch, sc *svcConn) {
	defer ep.wg.Done()
	<-sc.conn.Done()

	s.mu.Lock()
	delete(ep.conns, sc.id)
	s.mu.Unlock()

	sc.lease.release()

	sc.mu.Lock()
	reason := sc.reason
	sc.mu.Unlock()
	_ = s.peer.Notify("p2p.conn_closed", map[string]any{
		"conn_id": sc.id,
		"reason":  reason,
	})
}

func (s *Service) acceptStreams(ep *epoch, sc *svcConn) {
	defer ep.wg.Done()
	for {
		st, err := sc.conn.AcceptStream(ep.ctx)
		if err != nil {
			return
		}
		if !s.admitInboundStream(ep, sc, st) {
			return
		}
	}
}

func (s *Service) admitInboundStream(ep *epoch, sc *svcConn, st Stream) bool {
	s.mu.Lock()
	if s.epoch != ep || ep.dead || s.closed {
		s.mu.Unlock()
		_ = st.Close()
		return false
	}
	select {
	case <-sc.conn.Done():
		s.mu.Unlock()
		_ = st.Close()
		return false
	default:
	}
	streamLease, err := ep.inboundStreams.tryReserve(sc.peerHex)
	if err != nil {
		s.mu.Unlock()
		_ = st.Close()
		return true
	}
	pendingLease, err := ep.pendingInboundStreams.tryReserve(sc.peerHex)
	if err != nil {
		streamLease.release()
		s.mu.Unlock()
		_ = st.Close()
		return true
	}
	token, ch, err := s.tokens.Register(ep.ctx)
	if err != nil {
		pendingLease.release()
		streamLease.release()
		s.mu.Unlock()
		_ = st.Close()
		return ep.ctx.Err() == nil && !errors.Is(err, ipc.ErrTokensClosed)
	}
	if err := s.peer.Notify("p2p.inbound_stream", map[string]any{
		"conn_id":      sc.id,
		"stream_token": hex.EncodeToString(token[:]),
	}); err != nil {
		s.tokens.Cancel(token)
		pendingLease.release()
		streamLease.release()
		s.mu.Unlock()
		_ = st.Close()
		return false
	}
	ep.wg.Add(1)
	go s.waitForDataConn(ep, st, ch, pendingLease, streamLease)
	s.mu.Unlock()
	return true
}

func (s *Service) waitForDataConn(ep *epoch, st Stream, ch <-chan net.Conn, pendingLease, streamLease *quotaLease) {
	defer ep.wg.Done()
	conn, ok := <-ch
	pendingLease.release()
	if !ok {
		_ = st.Close()
		streamLease.release()
		return
	}
	defer streamLease.release()
	bridge(ep.ctx, st, conn)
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
