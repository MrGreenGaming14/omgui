package ssh

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"net"
	"strconv"
	"strings"
	"sync"
	"time"

	"github.com/Security-Society-at-LSU/omgui/netd/internal/ipc"
	"github.com/pkg/sftp"
	"golang.org/x/crypto/ssh"
	"golang.org/x/crypto/ssh/agent"
)

const (
	connectTimeout       = 20 * time.Second
	maxSessions          = 16
	maxSessionsPerHost   = 4
	maxOperations        = 32
	maxOperationsPerHost = 8
	shellIdleTimeout     = 10 * time.Minute
)

type tailnet interface {
	Matches(string, bool) bool
	Dial(context.Context, string, string) (net.Conn, error)
}

type endpoint struct {
	Alias    string `json:"alias"`
	Hostname string `json:"hostname"`
	Port     uint16 `json:"port"`
	User     string `json:"user"`
	Agent    string `json:"agent"`
}

type request struct {
	Host        string     `json:"host"`
	Hops        []endpoint `json:"hops"`
	KnownHosts  []string   `json:"known_hosts"`
	KnownWrite  string     `json:"known_hosts_write"`
	Session     uint64     `json:"session"`
	Path        string     `json:"path"`
	Follow      bool       `json:"follow"`
	Data        []byte     `json:"data"`
	Operation   string     `json:"operation"`
	Command     string     `json:"command"`
	TimeoutSecs uint64     `json:"timeout_secs"`
	Cols        uint16     `json:"cols"`
	Rows        uint16     `json:"rows"`
}

type poolKey struct {
	host   string
	config string
}

type slot struct {
	mu      sync.Mutex
	current *session
}

type operation struct {
	cancel context.CancelFunc
	host   string
}

type session struct {
	id        uint64
	host      string
	chain     []*ssh.Client
	sftpMu    sync.Mutex
	sftp      *sftp.Client
	closeOnce sync.Once
}

func (s *session) client() *ssh.Client { return s.chain[len(s.chain)-1] }

func (s *session) close() {
	s.closeOnce.Do(func() {
		for i := len(s.chain) - 1; i >= 0; i-- {
			_ = s.chain[i].Close()
		}
		s.sftpMu.Lock()
		if s.sftp != nil {
			_ = s.sftp.Close()
			s.sftp = nil
		}
		s.sftpMu.Unlock()
	})
}

type Service struct {
	peer    *ipc.Peer
	tokens  *ipc.Tokens
	tailnet tailnet
	ctx     context.Context
	cancel  context.CancelFunc

	mu             sync.Mutex
	slots          map[poolKey]*slot
	sessions       map[uint64]*session
	operations     map[string]*operation
	next           uint64
	sessionTotal   int
	hostSessions   map[string]int
	operationTotal int
	hostOperations map[string]int
	shellIdle      time.Duration
	knownMu        sync.Mutex
}

func NewService(peer *ipc.Peer, tokens *ipc.Tokens, tailnet tailnet) *Service {
	ctx, cancel := context.WithCancel(context.Background())
	return &Service{
		peer: peer, tokens: tokens, tailnet: tailnet, ctx: ctx, cancel: cancel,
		slots: make(map[poolKey]*slot), sessions: make(map[uint64]*session), operations: make(map[string]*operation),
		hostSessions: make(map[string]int), hostOperations: make(map[string]int), shellIdle: shellIdleTimeout,
	}
}

func (s *Service) Register() {
	s.route("ssh.connect", s.connect)
	s.route("ssh.cancel_connect", s.cancelOperation("connect"))
	s.route("ssh.disconnect", s.disconnect)
	s.route("ssh.exec", s.exec)
	s.route("ssh.cancel_exec", s.cancelOperation("exec"))
	s.route("ssh.open_shell", s.openShell)
	s.route("ssh.sftp_realpath", s.sftpRealpath)
	s.route("ssh.sftp_stat", s.sftpStat)
	s.route("ssh.sftp_read", s.sftpRead)
	s.route("ssh.sftp_list", s.sftpList)
	s.route("ssh.sftp_write", s.sftpWrite)
}

func rpc(code, format string, args ...any) error {
	return &ipc.RPCError{Code: code, Msg: fmt.Sprintf(format, args...)}
}

func (s *Service) route(name string, handle func(context.Context, request) (any, error)) {
	s.peer.Handle(name, func(ctx context.Context, raw json.RawMessage) (any, error) {
		var r request
		if err := json.Unmarshal(raw, &r); err != nil {
			return nil, rpc("InvalidArgument", "%v", err)
		}
		return handle(ctx, r)
	})
}

func (s *Service) Close() {
	s.cancel()
	s.mu.Lock()
	closing := make([]*session, 0, len(s.sessions))
	for id, session := range s.sessions {
		delete(s.sessions, id)
		s.releaseSessionLocked(session.host)
		closing = append(closing, session)
	}
	for key := range s.slots {
		delete(s.slots, key)
	}
	cancels := make([]context.CancelFunc, 0, len(s.operations))
	for _, op := range s.operations {
		cancels = append(cancels, op.cancel)
	}
	s.mu.Unlock()
	for _, cancel := range cancels {
		cancel()
	}
	for _, session := range closing {
		session.close()
	}
}

func (s *Service) acquireOperation(host string) (func(), error) {
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.operationTotal >= maxOperations {
		return nil, rpc("Busy", "SSH operation limit (%d) reached", maxOperations)
	}
	if s.hostOperations[host] >= maxOperationsPerHost {
		return nil, rpc("Busy", "SSH operation limit for %s (%d) reached", host, maxOperationsPerHost)
	}
	if s.hostOperations == nil {
		s.hostOperations = make(map[string]int)
	}
	s.operationTotal++
	s.hostOperations[host]++
	var once sync.Once
	return func() {
		once.Do(func() {
			s.mu.Lock()
			defer s.mu.Unlock()
			if s.operationTotal > 0 {
				s.operationTotal--
			}
			if n := s.hostOperations[host] - 1; n > 0 {
				s.hostOperations[host] = n
			} else {
				delete(s.hostOperations, host)
			}
		})
	}, nil
}

func (s *Service) reserveSession(host string) error {
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.sessionTotal >= maxSessions {
		return rpc("Busy", "SSH session limit (%d) reached", maxSessions)
	}
	if s.hostSessions[host] >= maxSessionsPerHost {
		return rpc("Busy", "SSH session limit for %s (%d) reached", host, maxSessionsPerHost)
	}
	if s.hostSessions == nil {
		s.hostSessions = make(map[string]int)
	}
	s.sessionTotal++
	s.hostSessions[host]++
	return nil
}

func (s *Service) releaseSession(host string) {
	s.mu.Lock()
	defer s.mu.Unlock()
	s.releaseSessionLocked(host)
}

func (s *Service) releaseSessionLocked(host string) {
	if s.sessionTotal > 0 {
		s.sessionTotal--
	}
	if n := s.hostSessions[host] - 1; n > 0 {
		s.hostSessions[host] = n
	} else {
		delete(s.hostSessions, host)
	}
}

func (s *Service) removeSessionLocked(id uint64) {
	if session := s.sessions[id]; session != nil {
		delete(s.sessions, id)
		s.releaseSessionLocked(session.host)
	}
}

func (s *Service) shellIdleTimeout() time.Duration {
	if s.shellIdle > 0 {
		return s.shellIdle
	}
	return shellIdleTimeout
}

func (s *Service) connect(ctx context.Context, req request) (any, error) {
	if req.Host == "" || req.Operation == "" || len(req.Hops) == 0 || len(req.Hops) > 17 {
		return nil, rpc("InvalidArgument", "invalid SSH host or ProxyJump chain")
	}
	ctx, finish, err := s.trackOperation(ctx, "connect", req.Operation, req.Host)
	if err != nil {
		return nil, err
	}
	defer finish()

	raw, err := json.Marshal(struct {
		Hops       []endpoint
		KnownHosts []string
		KnownWrite string
	}{req.Hops, req.KnownHosts, req.KnownWrite})
	if err != nil {
		return nil, err
	}
	key := poolKey{req.Host, string(raw)}
	s.mu.Lock()
	entry := s.slots[key]
	if entry == nil {
		entry = &slot{}
		s.slots[key] = entry
	}
	s.mu.Unlock()
	entry.mu.Lock()
	defer entry.mu.Unlock()
	if ctx.Err() != nil {
		return nil, rpc("Cancelled", "SSH connection to %s was cancelled", req.Host)
	}
	if entry.current != nil {
		return entry.current.id, nil
	}
	if err := s.reserveSession(req.Host); err != nil {
		return nil, err
	}
	reserved := true
	defer func() {
		if reserved {
			s.releaseSession(req.Host)
		}
	}()
	session := &session{host: req.Host}
	for _, hop := range req.Hops {
		var via *ssh.Client
		if len(session.chain) != 0 {
			via = session.client()
		}
		client, err := s.hop(ctx, req, hop, via)
		if err != nil {
			session.close()
			return nil, err
		}
		session.chain = append(session.chain, client)
	}
	s.mu.Lock()
	if ctx.Err() != nil || s.ctx.Err() != nil || s.slots[key] != entry {
		s.mu.Unlock()
		session.close()
		return nil, rpc("Closed", "SSH connection to %s was closed", req.Host)
	}
	s.next++
	session.id = s.next
	s.sessions[session.id] = session
	entry.current = session
	reserved = false
	s.mu.Unlock()
	go s.keepalive(entry, session)
	return session.id, nil
}

func (s *Service) keepalive(entry *slot, session *session) {
	defer func() {
		session.close()
		entry.mu.Lock()
		s.mu.Lock()
		if entry.current == session {
			entry.current = nil
		}
		s.removeSessionLocked(session.id)
		s.mu.Unlock()
		entry.mu.Unlock()
	}()
	client := session.client()
	closed := make(chan struct{})
	go func() { _ = client.Wait(); close(closed) }()
	ticker := time.NewTicker(30 * time.Second)
	defer ticker.Stop()
	var reply <-chan error
	missed := 0
	for {
		select {
		case <-s.ctx.Done():
			return
		case <-closed:
			return
		case err := <-reply:
			if err != nil {
				return
			}
			reply, missed = nil, 0
		case <-ticker.C:
			if reply != nil {
				missed++
				if missed == 3 {
					return
				}
				continue
			}
			done := make(chan error, 1)
			go func() {
				_, _, err := client.SendRequest("keepalive@openssh.com", true, nil)
				done <- err
			}()
			reply = done
		}
	}
}

func (s *Service) disconnect(_ context.Context, r request) (any, error) {
	s.mu.Lock()
	closing := make([]*session, 0)
	for id, session := range s.sessions {
		if session.host == r.Host {
			delete(s.sessions, id)
			s.releaseSessionLocked(session.host)
			closing = append(closing, session)
		}
	}
	for key := range s.slots {
		if key.host == r.Host {
			delete(s.slots, key)
		}
	}
	cancels := make([]context.CancelFunc, 0)
	for _, op := range s.operations {
		if op.host == r.Host {
			cancels = append(cancels, op.cancel)
		}
	}
	s.mu.Unlock()
	for _, cancel := range cancels {
		cancel()
	}
	for _, session := range closing {
		session.close()
	}
	return nil, nil
}

func (s *Service) lookup(id uint64) (*session, error) {
	s.mu.Lock()
	defer s.mu.Unlock()
	if session := s.sessions[id]; session != nil {
		return session, nil
	}
	return nil, rpc("Closed", "SSH session closed")
}

func (s *Service) dialHost(ctx context.Context, host, addr string) (net.Conn, error) {
	if s.tailnet != nil && s.tailnet.Matches(host, true) {
		return s.tailnet.Dial(ctx, "tcp", addr)
	}
	return (&net.Dialer{Timeout: connectTimeout}).DialContext(ctx, "tcp", addr)
}

func (s *Service) hop(ctx context.Context, r request, hop endpoint, via *ssh.Client) (*ssh.Client, error) {
	if hop.Hostname == "" || hop.User == "" || hop.Port == 0 {
		return nil, rpc("InvalidArgument", "incomplete SSH endpoint")
	}
	addr := net.JoinHostPort(hop.Hostname, strconv.Itoa(int(hop.Port)))
	if hop.Agent == "" {
		return nil, rpc("Auth", "no ssh-agent socket for %s: set IdentityAgent or SSH_AUTH_SOCK", addr)
	}
	dialCtx, cancel := context.WithTimeout(ctx, connectTimeout)
	defer cancel()
	var wire net.Conn
	var err error
	if via == nil {
		wire, err = s.dialHost(dialCtx, hop.Hostname, addr)
	} else {
		wire, err = via.DialContext(dialCtx, "tcp", addr)
	}
	if err != nil {
		if errors.Is(err, context.DeadlineExceeded) {
			return nil, rpc("Timeout", "connecting to %s timed out", addr)
		}
		return nil, rpc("Io", "connecting to %s: %v", addr, err)
	}
	stop := context.AfterFunc(ctx, func() { _ = wire.Close() })
	defer stop()
	deadline := time.AfterFunc(connectTimeout, func() { _ = wire.Close() })
	defer deadline.Stop()
	var agentConn net.Conn
	defer func() {
		if agentConn != nil {
			_ = agentConn.Close()
		}
	}()
	var refused, agentError error
	config := &ssh.ClientConfig{
		User: hop.User,
		HostKeyCallback: func(_ string, _ net.Addr, key ssh.PublicKey) error {
			if !deadline.Stop() {
				return context.DeadlineExceeded
			}
			refused = s.verify(ctx, r, hop, addr, key)
			deadline.Reset(connectTimeout)
			return refused
		},
		Auth: []ssh.AuthMethod{ssh.PublicKeysCallback(func() ([]ssh.Signer, error) {
			agentCtx, cancel := context.WithTimeout(ctx, connectTimeout)
			defer cancel()
			agentConn, agentError = dialAgent(agentCtx, hop.Agent)
			if agentError != nil {
				return nil, agentError
			}
			_ = agentConn.SetDeadline(time.Now().Add(connectTimeout))
			var signers []ssh.Signer
			signers, agentError = agent.NewClient(agentConn).Signers()
			return signers, agentError
		})},
	}
	conn, channels, requests, err := ssh.NewClientConn(wire, addr, config)
	if err != nil {
		_ = wire.Close()
		switch {
		case ctx.Err() != nil:
			return nil, rpc("Cancelled", "SSH connection to %s was cancelled", addr)
		case !deadline.Stop() || errors.Is(err, context.DeadlineExceeded):
			return nil, rpc("Timeout", "SSH handshake with %s timed out", addr)
		case refused != nil:
			return nil, rpc("Auth", "host key for %s refused: %v", addr, refused)
		case agentError != nil:
			return nil, rpc("Auth", "ssh-agent at %s: %v", hop.Agent, agentError)
		default:

			if strings.Contains(err.Error(), "unable to authenticate") {
				return nil, rpc("Auth", "authentication as %s@%s failed: %v", hop.User, addr, err)
			}
			return nil, rpc("Io", "ssh to %s: %v", addr, err)
		}
	}
	if agentConn == nil {
		_ = conn.Close()
		return nil, rpc("Auth", "SSH server %s admitted %s without ssh-agent authentication", addr, hop.User)
	}
	return ssh.NewClient(conn, channels, requests), nil
}
