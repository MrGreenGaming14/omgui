package web

import (
	"bufio"
	"context"
	"crypto/ecdsa"
	"crypto/elliptic"
	"crypto/rand"
	"crypto/tls"
	"crypto/x509"
	"encoding/json"
	"errors"
	"io"
	"math/big"
	"net"
	"net/http"
	"net/http/httptest"
	"strconv"
	"strings"
	"testing"
	"time"

	"github.com/Security-Society-at-LSU/omgui/netd/internal/ipc"
	"tailscale.com/client/tailscale/apitype"
	"tailscale.com/ipn/ipnstate"
)

const (
	testHost  = "node.example.ts.net"
	testToken = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
)

type fakeNode struct {
	cert  *tls.Certificate
	whois error
}

func (f fakeNode) Status(context.Context) (*ipnstate.Status, error) {
	return nil, errors.New("unused")
}

func (f fakeNode) GetCertificate(*tls.ClientHelloInfo) (*tls.Certificate, error) {
	return f.cert, nil
}

func (f fakeNode) WhoIs(context.Context, string) (*apitype.WhoIsResponse, error) {
	return &apitype.WhoIsResponse{}, f.whois
}

func testCert(t *testing.T) (*tls.Certificate, *x509.CertPool) {
	t.Helper()
	key, err := ecdsa.GenerateKey(elliptic.P256(), rand.Reader)
	if err != nil {
		t.Fatal(err)
	}
	template := &x509.Certificate{
		SerialNumber:          big.NewInt(1),
		DNSNames:              []string{testHost},
		NotBefore:             time.Now().Add(-time.Hour),
		NotAfter:              time.Now().Add(time.Hour),
		IsCA:                  true,
		BasicConstraintsValid: true,
		KeyUsage:              x509.KeyUsageCertSign | x509.KeyUsageDigitalSignature,
		ExtKeyUsage:           []x509.ExtKeyUsage{x509.ExtKeyUsageServerAuth},
	}
	der, err := x509.CreateCertificate(rand.Reader, template, template, &key.PublicKey, key)
	if err != nil {
		t.Fatal(err)
	}
	leaf, err := x509.ParseCertificate(der)
	if err != nil {
		t.Fatal(err)
	}
	pool := x509.NewCertPool()
	pool.AddCert(leaf)
	return &tls.Certificate{Certificate: [][]byte{der}, PrivateKey: key, Leaf: leaf}, pool
}

func backendPort(t *testing.T, backend *httptest.Server) uint16 {
	t.Helper()
	_, port, _ := net.SplitHostPort(backend.Listener.Addr().String())
	n, err := strconv.ParseUint(port, 10, 16)
	if err != nil {
		t.Fatal(err)
	}
	return uint16(n)
}

func serveTailnet(t *testing.T, s *Service, n fakeNode, port uint16, pool *x509.CertPool, serverName string) (*http.Client, net.Listener) {
	t.Helper()
	ln, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	server := newServer(n, testHost, port, testToken)
	s.mu.Lock()
	s.server = server
	s.mu.Unlock()
	go func() {
		_ = server.ServeTLS(ln, "", "")
		s.drop(server)
	}()
	t.Cleanup(s.Close)
	addr := ln.Addr().String()
	client := &http.Client{
		Timeout: 5 * time.Second,
		Transport: &http.Transport{
			DialContext: func(ctx context.Context, network, _ string) (net.Conn, error) {
				return (&net.Dialer{}).DialContext(ctx, network, addr)
			},
			TLSClientConfig:   &tls.Config{RootCAs: pool, ServerName: serverName},
			ForceAttemptHTTP2: true,
		},
	}
	t.Cleanup(client.CloseIdleConnections)
	return client, ln
}

func TestProxyReplacesSpoofedHeadersAndPreservesHost(t *testing.T) {
	type seen struct {
		Host, Proxy, Other, Forwarded, ForwardedFor, RealIP, User, Body string
	}
	backend := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		body, _ := io.ReadAll(r.Body)
		_ = json.NewEncoder(w).Encode(seen{
			r.Host, r.Header.Get("X-Omgui-Proxy"), r.Header.Get("X-Omgui-Other"), r.Header.Get("Forwarded"),
			r.Header.Get("X-Forwarded-For"), r.Header.Get("X-Real-Ip"), r.Header.Get("Tailscale-User-Login"), string(body),
		})
	}))
	defer backend.Close()
	cert, pool := testCert(t)
	client, _ := serveTailnet(t, &Service{}, fakeNode{cert: cert}, backendPort(t, backend), pool, testHost)

	req, _ := http.NewRequest(http.MethodPost, "https://"+testHost+":8443/rpc", strings.NewReader(`{"id":1}`))
	for name, value := range map[string]string{
		"X-Omgui-Proxy": "forged", "X-Omgui-Other": "forged", "Forwarded": "for=1.2.3.4",
		"X-Forwarded-For": "1.2.3.4", "X-Real-Ip": "1.2.3.4", "Tailscale-User-Login": "admin@example.com",
	} {
		req.Header.Set(name, value)
	}
	resp, err := client.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	defer resp.Body.Close()
	var got seen
	if err := json.NewDecoder(resp.Body).Decode(&got); err != nil {
		t.Fatal(err)
	}
	want := seen{Host: testHost + ":8443", Proxy: testToken, Body: `{"id":1}`}
	if got != want {
		t.Fatalf("backend saw %+v, want %+v", got, want)
	}

	req, _ = http.NewRequest(http.MethodGet, "https://"+testHost+":8443/", nil)
	req.Host = "evil.example:8443"
	resp, err = client.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	resp.Body.Close()
	if resp.StatusCode != http.StatusMisdirectedRequest {
		t.Fatalf("foreign Host status = %d", resp.StatusCode)
	}
}

func TestEventStreamFlushesAndEndsWhenTailnetListenerCloses(t *testing.T) {
	backend := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "text/event-stream")
		_, _ = io.WriteString(w, "data: hello\n\n")
		w.(http.Flusher).Flush()
		<-r.Context().Done()
	}))
	defer backend.Close()
	cert, pool := testCert(t)
	s := &Service{}
	client, ln := serveTailnet(t, s, fakeNode{cert: cert}, backendPort(t, backend), pool, testHost)

	resp, err := client.Get("https://" + testHost + ":8443/events")
	if err != nil {
		t.Fatal(err)
	}
	defer resp.Body.Close()
	reader := bufio.NewReader(resp.Body)
	line, err := reader.ReadString('\n')
	if err != nil || line != "data: hello\n" {
		t.Fatalf("first event = %q, %v", line, err)
	}
	_ = ln.Close()
	if _, err := io.ReadAll(reader); err == nil {
		t.Fatal("event stream survived the tailnet listener closing")
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.server != nil {
		t.Fatal("service kept a server after its listener closed")
	}
}

func TestRejectsNonTailnetClientsAndForeignNames(t *testing.T) {
	cert, pool := testCert(t)
	for name, tc := range map[string]struct {
		node       fakeNode
		serverName string
	}{
		"unknown peer": {fakeNode{cert: cert, whois: errors.New("peer not found")}, testHost},
		"foreign SNI":  {fakeNode{cert: cert}, "other.example.ts.net"},
	} {
		t.Run(name, func(t *testing.T) {
			client, _ := serveTailnet(t, &Service{}, tc.node, 1, pool, tc.serverName)
			resp, err := client.Get("https://" + testHost + ":8443/")
			if err == nil {
				resp.Body.Close()
				t.Fatal("handshake succeeded")
			}
		})
	}
}

func TestStartRejectsInvalidParams(t *testing.T) {
	s := &Service{}
	for _, raw := range []string{
		`{"mode":"public","port":3000,"token":"` + testToken + `"}`,
		`{"mode":"system","port":0,"token":"` + testToken + `"}`,
		`{"mode":"system","port":70000,"token":"` + testToken + `"}`,
		`{"mode":"system","port":3000,"token":"` + strings.ToUpper(testToken) + `"}`,
		`{"mode":"system","port":3000,"token":"` + testToken[1:] + `"}`,
	} {
		_, err := s.start(context.Background(), json.RawMessage(raw))
		var rpc *ipc.RPCError
		if !errors.As(err, &rpc) || rpc.Code != "InvalidArgument" {
			t.Errorf("start(%s) = %v", raw, err)
		}
	}
}

func TestHostnameRequiresRunningHTTPSNode(t *testing.T) {
	self := &ipnstate.PeerStatus{DNSName: testHost + "."}
	for _, tc := range []struct {
		name   string
		status ipnstate.Status
		want   string
	}{
		{"needs login", ipnstate.Status{BackendState: "NeedsLogin", Self: self, CertDomains: []string{testHost}}, ""},
		{"no MagicDNS", ipnstate.Status{BackendState: "Running", Self: &ipnstate.PeerStatus{}, CertDomains: []string{testHost}}, ""},
		{"HTTPS disabled", ipnstate.Status{BackendState: "Running", Self: self}, ""},
		{"other cert domain", ipnstate.Status{BackendState: "Running", Self: self, CertDomains: []string{"other.example.ts.net"}}, ""},
		{"ready", ipnstate.Status{BackendState: "Running", Self: self, CertDomains: []string{testHost}}, testHost},
	} {
		host, err := hostname(&tc.status)
		if host != tc.want || (err == nil) != (tc.want != "") {
			t.Errorf("%s: hostname = %q, %v", tc.name, host, err)
		}
	}
}
