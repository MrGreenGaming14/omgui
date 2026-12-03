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

	"github.com/MrGreenGaming14/omp-gui/netd/internal/ipc"
	"github.com/pkg/sftp"
	"golang.org/x/crypto/ssh"
	"golang.org/x/crypto/ssh/agent"
)

const connectTimeout = 20 * time.Second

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

type session struct {
	id     uint64
	host   string
	chain  []*ssh.Client
	sftpMu sync.Mutex
	sftp   *sftp.Client
}

func (s *session) client() *ssh.Client { return s.chain[len(s.chain)-1] }

func (s *session) close() {
	for i := len(s.chain) - 1; i >= 0; i-- {
		_ = s.chain[i].Close()
	}
}

type Service struct {
	peer    *ipc.Peer
	tokens  *ipc.Tokens
	tailnet tailnet
	ctx     context.Context
	cancel  context.CancelFunc

	mu         sync.Mutex
	slots      map[poolKey]*slot
	sessions   map[uint64]*session
	operations map[string]context.CancelFunc
	next       uint64
	knownMu    sync.Mutex
}

func NewService(peer *ipc.Peer, tokens *ipc.Tokens, tailnet tailnet) *Service {
	ctx, cancel := context.WithCancel(context.Background())
	return &Service{peer: peer, tokens: tokens, tailnet: tailnet, ctx: ctx, cancel: cancel, slots: make(map[poolKey]*slot), sessions: make(map[uint64]*session), operations: make(map[string]context.CancelFunc)}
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
	defer s.mu.Unlock()
	for _, session := range s.sessions {
		session.close()
	}
}

func (s *Service) connect(ctx context.Context, req request) (any, error) {
	if req.Host == "" || req.Operation == "" || len(req.Hops) == 0 || len(req.Hops) > 17 {
		return nil, rpc("InvalidArgument", "invalid SSH host or ProxyJump chain")
	}
	ctx, finish, err := s.trackOperation(ctx, "connect", req.Operation)
	if err != nil {
		return nil, err
	}
	defer finish()
	// Include the full chain and host trust configuration in the pool key.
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
	s.mu.Unlock()
	go s.keepalive(entry, session)
	return session.id, nil
}

func (s *Service) keepalive(entry *slot, session *session) {
	defer func() {
		session.close()
		entry.mu.Lock()
		s.mu.Lock()
		delete(s.sessions, session.id)
		entry.current = nil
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
	defer s.mu.Unlock()
	for _, session := range s.sessions {
		if session.host == r.Host {
			session.close()
		}
	}
	// Drop in-flight pool slots too, so a handshake cannot publish a new
	// session for a host after it was disconnected.
	for key := range s.slots {
		if key.host == r.Host {
			delete(s.slots, key)
		}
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
			// x/crypto reports client auth exhaustion as a text error.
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
