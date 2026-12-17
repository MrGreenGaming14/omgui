package web

import (
	"context"
	"crypto/tls"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"log"
	"net"
	"net/http"
	"net/http/httputil"
	"net/netip"
	"strconv"
	"strings"
	"sync"
	"time"

	"github.com/Security-Society-at-LSU/omgui/netd/internal/ipc"
	"github.com/Security-Society-at-LSU/omgui/netd/internal/tailscale"
	"tailscale.com/client/local"
	"tailscale.com/client/tailscale/apitype"
	"tailscale.com/ipn/ipnstate"
)

const Port = 8443

const (
	statusTimeout     = 10 * time.Second
	whoIsTimeout      = 5 * time.Second
	dialTimeout       = 5 * time.Second
	readHeaderTimeout = 10 * time.Second
	idleTimeout       = 2 * time.Minute
	backendIdle       = 30 * time.Second
	tokenLen          = 64
)

type node interface {
	Status(context.Context) (*ipnstate.Status, error)
	GetCertificate(*tls.ClientHelloInfo) (*tls.Certificate, error)
	WhoIs(context.Context, string) (*apitype.WhoIsResponse, error)
}

type tailnet interface {
	Web(uint16) (*local.Client, net.Listener, error)
}

type request struct {
	Mode  string `json:"mode"`
	Port  uint16 `json:"port"`
	Token string `json:"token"`
}

type Service struct {
	peer    *ipc.Peer
	tailnet tailnet

	life   sync.Mutex
	mu     sync.Mutex
	gen    uint64
	server *http.Server
	closed bool
}

func NewService(peer *ipc.Peer, tailnet tailnet) *Service {
	return &Service{peer: peer, tailnet: tailnet}
}

func (s *Service) Register() {
	s.peer.Handle("web.start", s.start)
	s.peer.Handle("web.stop", func(context.Context, json.RawMessage) (any, error) {
		s.Stop()
		return struct{}{}, nil
	})
}

func (s *Service) Stop() {
	s.mu.Lock()
	s.gen++
	server := s.server
	s.server = nil
	s.mu.Unlock()
	if server != nil {
		_ = server.Close()
	}
}

func (s *Service) Close() {
	s.mu.Lock()
	s.closed = true
	s.mu.Unlock()
	s.Stop()
}

func rpcErr(code, msg string) error {
	return &ipc.RPCError{Code: code, Msg: msg}
}

func validToken(token string) bool {
	if len(token) != tokenLen {
		return false
	}
	for _, c := range token {
		if (c < '0' || c > '9') && (c < 'a' || c > 'f') {
			return false
		}
	}
	return true
}

func (s *Service) start(ctx context.Context, raw json.RawMessage) (any, error) {
	var req request
	if err := json.Unmarshal(raw, &req); err != nil {
		return nil, rpcErr("InvalidArgument", "invalid web.start params: "+err.Error())
	}
	if req.Mode != "builtin" && req.Mode != "system" {
		return nil, rpcErr("InvalidArgument", "mode must be builtin or system")
	}
	if req.Port == 0 {
		return nil, rpcErr("InvalidArgument", "port must be between 1 and 65535")
	}
	if !validToken(req.Token) {
		return nil, rpcErr("InvalidArgument", "token must be 64 lowercase hex characters")
	}

	s.life.Lock()
	defer s.life.Unlock()
	s.Stop()
	s.mu.Lock()
	gen := s.gen
	s.mu.Unlock()

	n, listeners, host, err := s.open(ctx, req.Mode)
	if errors.Is(err, tailscale.ErrUnsupported) {
		return nil, rpcErr("Unsupported", err.Error())
	}
	if err != nil {
		return nil, rpcErr("Io", err.Error())
	}
	server := newServer(n, host, req.Port, req.Token)
	s.mu.Lock()
	if s.closed || s.gen != gen {
		s.mu.Unlock()
		closeAll(listeners)
		return nil, rpcErr("Closed", "web access was stopped while starting")
	}
	s.server = server
	s.mu.Unlock()
	for _, ln := range listeners {
		go func() {
			_ = server.ServeTLS(ln, "", "")
			s.drop(server)
		}()
	}
	return map[string]string{"url": "https://" + net.JoinHostPort(host, strconv.Itoa(Port))}, nil
}

func (s *Service) drop(server *http.Server) {
	s.mu.Lock()
	if s.server == server {
		s.server = nil
	}
	s.mu.Unlock()
	_ = server.Close()
}

func (s *Service) open(ctx context.Context, mode string) (node, []net.Listener, string, error) {
	var n node
	var listeners []net.Listener
	if mode == "builtin" {
		lc, ln, err := s.tailnet.Web(Port)
		if err != nil {
			return nil, nil, "", err
		}
		n, listeners = lc, []net.Listener{ln}
	} else {
		n = &local.Client{}
	}
	statusCtx, cancel := context.WithTimeout(ctx, statusTimeout)
	st, err := n.Status(statusCtx)
	cancel()
	if err != nil {
		closeAll(listeners)
		if mode == "system" {
			return nil, nil, "", fmt.Errorf("the system Tailscale is not reachable: %v; start Tailscale or use built-in Tailscale", err)
		}
		return nil, nil, "", fmt.Errorf("built-in Tailscale status is unavailable: %v", err)
	}
	host, err := hostname(st)
	if err == nil {
		_, err = n.GetCertificate(&tls.ClientHelloInfo{ServerName: host})
		if err != nil {
			hint := ""
			if mode == "system" {
				hint = "; on Linux, allow this user with `sudo tailscale set --operator=$USER`"
			}
			err = fmt.Errorf("cannot get an HTTPS certificate for %s from Tailscale: %v%s", host, err, hint)
		}
	}
	if err == nil && mode == "system" {
		listeners, err = listen(st.TailscaleIPs)
	}
	if err != nil {
		closeAll(listeners)
		return nil, nil, "", err
	}
	return n, listeners, host, nil
}

func hostname(st *ipnstate.Status) (string, error) {
	if st.BackendState != "Running" {
		return "", fmt.Errorf("the Tailscale state is %s; connect Tailscale before starting web access", st.BackendState)
	}
	if st.Self == nil || strings.TrimSuffix(st.Self.DNSName, ".") == "" {
		return "", errors.New("this device has no Tailscale MagicDNS name; enable MagicDNS in the Tailscale admin console")
	}
	host := strings.TrimSuffix(st.Self.DNSName, ".")
	for _, domain := range st.CertDomains {
		if strings.EqualFold(domain, host) {
			return host, nil
		}
	}
	return "", fmt.Errorf("HTTPS certificates are not available for %s; enable HTTPS Certificates in the Tailscale admin console DNS settings", host)
}

func listen(ips []netip.Addr) ([]net.Listener, error) {
	var listeners []net.Listener
	for _, ip := range ips {
		ln, err := net.Listen("tcp", netip.AddrPortFrom(ip, Port).String())
		if err != nil {
			if ip.Is4() {
				closeAll(listeners)
				return nil, fmt.Errorf("cannot listen on Tailscale address %s port %d: %v", ip, Port, err)
			}
			continue
		}
		listeners = append(listeners, ln)
	}
	if len(listeners) == 0 {
		return nil, fmt.Errorf("cannot listen on any Tailscale address port %d", Port)
	}
	return listeners, nil
}

func closeAll(listeners []net.Listener) {
	for _, ln := range listeners {
		_ = ln.Close()
	}
}

func newServer(n node, host string, port uint16, token string) *http.Server {
	authority := net.JoinHostPort(host, strconv.Itoa(Port))
	return &http.Server{
		Handler: proxy(authority, port, token),
		TLSConfig: &tls.Config{
			MinVersion:     tls.VersionTLS12,
			GetCertificate: n.GetCertificate,
			GetConfigForClient: func(hello *tls.ClientHelloInfo) (*tls.Config, error) {
				if !strings.EqualFold(hello.ServerName, host) {
					return nil, errors.New("unexpected server name")
				}
				ctx, cancel := context.WithTimeout(hello.Context(), whoIsTimeout)
				defer cancel()
				if _, err := n.WhoIs(ctx, hello.Conn.RemoteAddr().String()); err != nil {
					return nil, errors.New("client is not a tailnet peer")
				}
				return nil, nil
			},
		},
		ReadHeaderTimeout: readHeaderTimeout,
		IdleTimeout:       idleTimeout,
		ErrorLog:          log.New(io.Discard, "", 0),
	}
}

func proxy(authority string, port uint16, token string) http.Handler {
	target := net.JoinHostPort("127.0.0.1", strconv.Itoa(int(port)))
	rp := &httputil.ReverseProxy{
		Rewrite: func(pr *httputil.ProxyRequest) {
			pr.Out.URL.Scheme, pr.Out.URL.Host = "http", target
			for name := range pr.Out.Header {
				lower := strings.ToLower(name)
				if lower == "forwarded" || lower == "x-real-ip" || strings.HasPrefix(lower, "x-forwarded-") ||
					strings.HasPrefix(lower, "x-omgui-") || strings.HasPrefix(lower, "tailscale-") {
					delete(pr.Out.Header, name)
				}
			}
			pr.Out.Header.Set("X-Omgui-Proxy", token)
		},
		Transport: &http.Transport{
			DialContext:     (&net.Dialer{Timeout: dialTimeout}).DialContext,
			IdleConnTimeout: backendIdle,
		},
		ErrorLog: log.New(io.Discard, "", 0),
	}
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if !strings.EqualFold(r.Host, authority) {
			http.Error(w, "misdirected request", http.StatusMisdirectedRequest)
			return
		}
		rp.ServeHTTP(w, r)
	})
}
