package ssh

import (
	"context"
	"crypto/rand"
	"errors"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/MrGreenGaming14/omp-gui/netd/internal/ipc"
	"github.com/MrGreenGaming14/omp-gui/netd/internal/sshtest"
	"golang.org/x/crypto/ssh"
	"golang.org/x/crypto/ssh/knownhosts"
)

// TestConnectWithSignedHostCertificate exercises Service.connect against a real
// loopback SSH and SFTP server whose host key is a certificate signed by a CA.
// A trusted CA line in known_hosts lets the connection and SFTP operations
// succeed; once the same CA is also marked @revoked, a fresh connection must
// fail with an Auth error naming the revoked CA before any SFTP session exists.
func TestConnectWithSignedHostCertificate(t *testing.T) {
	ca := makeSigner(t)
	hostKey := makeSigner(t)
	cert := &ssh.Certificate{
		Key:             hostKey.PublicKey(),
		CertType:        ssh.HostCert,
		ValidPrincipals: []string{"127.0.0.1"},
		ValidBefore:     ssh.CertTimeInfinity,
	}
	if err := cert.SignCert(rand.Reader, ca); err != nil {
		t.Fatal(err)
	}
	hostSigner, err := ssh.NewCertSigner(cert, hostKey)
	if err != nil {
		t.Fatal(err)
	}

	fx, err := sshtest.Start(t.TempDir(), "", false, hostSigner)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(fx.Close)
	svc := NewService(nil, nil, nil)
	t.Cleanup(svc.Close)
	ctx, cancel := context.WithTimeout(context.Background(), 30*time.Second)
	defer cancel()
	hop := endpoint{Hostname: "127.0.0.1", Port: uint16(fx.Addr.Port), User: "tester", Agent: fx.Agent}

	trusted := filepath.Join(t.TempDir(), "known_hosts")
	caLine := knownhosts.Line([]string{fx.Addr.String()}, ca.PublicKey()) + "\n"
	if err := os.WriteFile(trusted, []byte("@cert-authority "+caLine), 0600); err != nil {
		t.Fatal(err)
	}
	idAny, err := svc.connect(ctx, request{
		Host: "127.0.0.1", Operation: "cert-test",
		Hops: []endpoint{hop}, KnownHosts: []string{trusted},
	})
	if err != nil {
		t.Fatalf("connect with trusted CA: %v", err)
	}
	id := idAny.(uint64)
	if _, err := svc.sftpWrite(ctx, request{Session: id, Path: "/payload.txt", Data: []byte("hello")}); err != nil {
		t.Fatalf("sftp write: %v", err)
	}
	data, err := svc.sftpRead(ctx, request{Session: id, Path: "/payload.txt"})
	if err != nil {
		t.Fatalf("sftp read: %v", err)
	}
	if got := string(data.([]byte)); got != "hello" {
		t.Fatalf("read back %q, want %q", got, "hello")
	}

	revoked := filepath.Join(t.TempDir(), "known_hosts")
	if err := os.WriteFile(revoked, []byte("@cert-authority "+caLine+"@revoked "+caLine), 0600); err != nil {
		t.Fatal(err)
	}
	_, err = svc.connect(ctx, request{
		Host: "127.0.0.1", Operation: "cert-test",
		Hops: []endpoint{hop}, KnownHosts: []string{revoked},
	})
	var rpcErr *ipc.RPCError
	if !errors.As(err, &rpcErr) || rpcErr.Code != "Auth" ||
		!strings.Contains(rpcErr.Msg, ssh.FingerprintSHA256(ca.PublicKey())) ||
		!strings.Contains(rpcErr.Msg, " is marked @revoked") {
		t.Fatalf("expected Auth failure for revoked CA, got %v", err)
	}
}
