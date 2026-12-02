package signer

import (
	"bytes"
	"context"
	"crypto"
	"crypto/ed25519"
	"crypto/rand"
	"crypto/rsa"
	"crypto/tls"
	"crypto/x509"
	"crypto/x509/pkix"
	"encoding/base64"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"math/big"
	"net"
	"strings"
	"sync"
	"testing"
	"time"
)

// mockCaller simulates the Rust side of auth.sign_tls_verify.
type mockCaller struct {
	mu     sync.Mutex
	calls  int
	method string
	params json.RawMessage
	sign   func(transcript []byte) ([]byte, error)
	err    error
	// sigB64Override, when non-empty, replaces the normally encoded signature
	// in the response, letting tests inject malformed results.
	sigB64Override string
}

func (m *mockCaller) Call(ctx context.Context, method string, params, result any) error {
	m.mu.Lock()
	defer m.mu.Unlock()
	if err := ctx.Err(); err != nil {
		return err
	}
	b, err := json.Marshal(params)
	if err != nil {
		return err
	}
	m.calls++
	m.method = method
	m.params = b
	if m.err != nil {
		return m.err
	}
	var p signTlsVerifyParams
	if err := json.Unmarshal(b, &p); err != nil {
		return err
	}
	res := result.(*signTlsVerifyResult)
	if m.sigB64Override != "" {
		res.SigB64 = m.sigB64Override
		return nil
	}
	transcript, err := base64.StdEncoding.DecodeString(p.TranscriptB64)
	if err != nil {
		return err
	}
	sig, err := m.sign(transcript)
	if err != nil {
		return err
	}
	res.SigB64 = base64.StdEncoding.EncodeToString(sig)
	return nil
}

func TestIpcSignerPublic(t *testing.T) {
	pub, _, err := ed25519.GenerateKey(rand.Reader)
	if err != nil {
		t.Fatal(err)
	}
	s := New(context.Background(), pub, &mockCaller{})
	got, ok := s.Public().(ed25519.PublicKey)
	if !ok {
		t.Fatalf("Public() returned %T, want ed25519.PublicKey", s.Public())
	}
	if !bytes.Equal(got, pub) {
		t.Fatalf("Public() = %x, want %x", got, pub)
	}
}

func TestIpcSignerSign(t *testing.T) {
	pub, priv, err := ed25519.GenerateKey(rand.Reader)
	if err != nil {
		t.Fatal(err)
	}
	transcript := make([]byte, 130)
	if _, err := rand.Read(transcript); err != nil {
		t.Fatal(err)
	}
	sig := ed25519.Sign(priv, transcript)
	caller := &mockCaller{sign: func(tr []byte) ([]byte, error) {
		if !bytes.Equal(tr, transcript) {
			t.Errorf("signer got transcript %x, want %x", tr, transcript)
		}
		return sig, nil
	}}
	s := New(context.Background(), pub, caller)

	got, err := s.Sign(rand.Reader, transcript, crypto.Hash(0))
	if err != nil {
		t.Fatalf("Sign: %v", err)
	}
	if !bytes.Equal(got, sig) {
		t.Fatalf("Sign returned %x, want %x", got, sig)
	}
	if caller.method != signTlsVerifyMethod {
		t.Fatalf("method = %q, want %q", caller.method, signTlsVerifyMethod)
	}
	var p signTlsVerifyParams
	if err := json.Unmarshal(caller.params, &p); err != nil {
		t.Fatalf("params: %v", err)
	}
	if p.TranscriptB64 != base64.StdEncoding.EncodeToString(transcript) {
		t.Fatalf("transcript_b64 = %q, want %q", p.TranscriptB64, base64.StdEncoding.EncodeToString(transcript))
	}
	if caller.calls != 1 {
		t.Fatalf("calls = %d, want 1", caller.calls)
	}
}

func TestIpcSignerRejectsNonPureEd25519(t *testing.T) {
	caller := &mockCaller{}
	s := New(context.Background(), ed25519.PublicKey{}, caller)
	for _, opts := range []crypto.SignerOpts{
		crypto.SHA256,
		crypto.SHA512,
		&rsa.PSSOptions{SaltLength: rsa.PSSSaltLengthEqualsHash, Hash: crypto.SHA256},
	} {
		if _, err := s.Sign(rand.Reader, make([]byte, 130), opts); err == nil {
			t.Fatalf("opts %v: expected error", opts)
		}
	}
	if caller.calls != 0 {
		t.Fatalf("caller invoked %d times for rejected opts", caller.calls)
	}
}

func TestIpcSignerCallbackFailure(t *testing.T) {
	boom := errors.New("rpc: control channel closed")
	caller := &mockCaller{err: boom}
	s := New(context.Background(), ed25519.PublicKey{}, caller)

	_, err := s.Sign(rand.Reader, make([]byte, 130), crypto.Hash(0))
	if err == nil {
		t.Fatal("expected error")
	}
	if !errors.Is(err, boom) {
		t.Fatalf("error %v does not wrap %v", err, boom)
	}
	if !strings.Contains(err.Error(), signTlsVerifyMethod) {
		t.Fatalf("error %q does not mention %q", err, signTlsVerifyMethod)
	}
}

func TestIpcSignerContextCanceled(t *testing.T) {
	ctx, cancel := context.WithCancel(context.Background())
	cancel()
	caller := &mockCaller{}
	s := New(ctx, ed25519.PublicKey{}, caller)

	if _, err := s.Sign(rand.Reader, make([]byte, 130), crypto.Hash(0)); err == nil {
		t.Fatal("expected error from canceled context")
	}
	if caller.calls != 0 {
		t.Fatalf("caller invoked %d times despite canceled context", caller.calls)
	}
}

func TestIpcSignerRejectsBadSignatureLength(t *testing.T) {
	caller := &mockCaller{sign: func([]byte) ([]byte, error) {
		return make([]byte, ed25519.SignatureSize-1), nil
	}}
	s := New(context.Background(), ed25519.PublicKey{}, caller)

	if _, err := s.Sign(rand.Reader, make([]byte, 130), crypto.Hash(0)); err == nil {
		t.Fatal("expected signature length error")
	}
}

func TestIpcSignerRejectsMalformedResult(t *testing.T) {
	caller := &mockCaller{sigB64Override: "!!!not-base64!!!"}
	s := New(context.Background(), ed25519.PublicKey{}, caller)

	if _, err := s.Sign(rand.Reader, make([]byte, 130), crypto.Hash(0)); err == nil {
		t.Fatal("expected base64 decode error")
	}
}

func TestIpcSignerTLS13MutualHandshake(t *testing.T) {
	serverPub, serverPriv, err := ed25519.GenerateKey(rand.Reader)
	if err != nil {
		t.Fatal(err)
	}
	clientPub, clientPriv, err := ed25519.GenerateKey(rand.Reader)
	if err != nil {
		t.Fatal(err)
	}

	serverDER := selfSignedCert(t, "localhost", serverPub, serverPriv, x509.ExtKeyUsageServerAuth)
	clientDER := selfSignedCert(t, "localhost", clientPub, clientPriv, x509.ExtKeyUsageClientAuth)
	serverCert, err := x509.ParseCertificate(serverDER)
	if err != nil {
		t.Fatalf("parse server cert: %v", err)
	}
	clientCert, err := x509.ParseCertificate(clientDER)
	if err != nil {
		t.Fatalf("parse client cert: %v", err)
	}
	serverRoots := x509.NewCertPool()
	serverRoots.AddCert(serverCert)
	clientRoots := x509.NewCertPool()
	clientRoots.AddCert(clientCert)

	serverCaller := &mockCaller{sign: strictRustSigner(t, serverPriv)}
	clientCaller := &mockCaller{sign: strictRustSigner(t, clientPriv)}

	serverConf := &tls.Config{
		MinVersion:   tls.VersionTLS13,
		MaxVersion:   tls.VersionTLS13,
		Certificates: []tls.Certificate{{Certificate: [][]byte{serverDER}, PrivateKey: New(context.Background(), serverPub, serverCaller)}},
		ClientAuth:   tls.RequireAndVerifyClientCert,
		ClientCAs:    clientRoots,
	}
	clientConf := &tls.Config{
		MinVersion:   tls.VersionTLS13,
		MaxVersion:   tls.VersionTLS13,
		RootCAs:      serverRoots,
		ServerName:   "localhost",
		Certificates: []tls.Certificate{{Certificate: [][]byte{clientDER}, PrivateKey: New(context.Background(), clientPub, clientCaller)}},
	}

	ln, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	defer ln.Close()

	serverDone := make(chan error, 1)
	go func() {
		conn, err := tls.NewListener(ln, serverConf).Accept()
		if err != nil {
			serverDone <- err
			return
		}
		defer conn.Close()
		echo := make([]byte, 32)
		n, err := conn.Read(echo)
		if err != nil {
			serverDone <- err
			return
		}
		if _, err := conn.Write(echo[:n]); err != nil {
			serverDone <- err
			return
		}
		serverDone <- nil
	}()

	conn, err := tls.Dial("tcp", ln.Addr().String(), clientConf)
	if err != nil {
		t.Fatalf("TLS 1.3 mutual handshake: %v", err)
	}
	payload := []byte("hello mutual TLS 1.3")
	if _, err := conn.Write(payload); err != nil {
		t.Fatalf("write: %v", err)
	}
	echo := make([]byte, len(payload))
	if _, err := io.ReadFull(conn, echo); err != nil {
		t.Fatalf("read: %v", err)
	}
	if !bytes.Equal(echo, payload) {
		t.Fatalf("echo mismatch: got %q, want %q", echo, payload)
	}
	if err := <-serverDone; err != nil {
		t.Fatalf("server: %v", err)
	}

	serverCaller.mu.Lock()
	serverCalls := serverCaller.calls
	serverCaller.mu.Unlock()
	clientCaller.mu.Lock()
	clientCalls := clientCaller.calls
	clientCaller.mu.Unlock()
	if serverCalls < 1 {
		t.Fatalf("server signer invoked %d times, want >= 1", serverCalls)
	}
	if clientCalls < 1 {
		t.Fatalf("client signer invoked %d times, want >= 1", clientCalls)
	}
}

// strictRustSigner mirrors the domain-separation validation of
// NodeIdentity::sign_tls13_verify (#501): only RFC 8446 §4.4.3 CertificateVerify
// signed messages (64 space bytes + context + 32/48-byte hash) are accepted.
// This pins the exact transcript Go's crypto/tls hands to the signer.
func strictRustSigner(t *testing.T, priv ed25519.PrivateKey) func([]byte) ([]byte, error) {
	t.Helper()
	return func(transcript []byte) ([]byte, error) {
		hashLen := 32
		switch len(transcript) {
		case 130:
		case 146:
			hashLen = 48
		default:
			return nil, fmt.Errorf("bad transcript length %d", len(transcript))
		}
		for i := range 64 {
			if transcript[i] != 0x20 {
				return nil, fmt.Errorf("missing 0x20 padding at offset %d", i)
			}
		}
		switch string(transcript[64 : len(transcript)-hashLen]) {
		case "TLS 1.3, server CertificateVerify\x00", "TLS 1.3, client CertificateVerify\x00":
		default:
			return nil, errors.New("unrecognized signing context")
		}
		return ed25519.Sign(priv, transcript), nil
	}
}

func selfSignedCert(t *testing.T, cn string, pub ed25519.PublicKey, priv ed25519.PrivateKey, eku x509.ExtKeyUsage) []byte {
	t.Helper()
	tmpl := &x509.Certificate{
		SerialNumber:          big.NewInt(1),
		Subject:               pkix.Name{CommonName: cn},
		DNSNames:              []string{cn},
		NotBefore:             time.Now().Add(-time.Hour),
		NotAfter:              time.Now().Add(24 * time.Hour),
		KeyUsage:              x509.KeyUsageDigitalSignature,
		ExtKeyUsage:           []x509.ExtKeyUsage{eku},
		BasicConstraintsValid: true,
		IsCA:                  true,
	}
	der, err := x509.CreateCertificate(rand.Reader, tmpl, tmpl, pub, priv)
	if err != nil {
		t.Fatalf("create certificate: %v", err)
	}
	return der
}
