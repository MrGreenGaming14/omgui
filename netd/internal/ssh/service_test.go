package ssh

import (
	"bytes"
	"context"
	"crypto/ed25519"
	"crypto/rand"
	"errors"
	"fmt"
	"net"
	"os"
	"path/filepath"
	"testing"
	"time"

	"golang.org/x/crypto/ssh"
	"golang.org/x/crypto/ssh/knownhosts"
)

type routingTestTailnet struct {
	host   string
	dialed string
}

func (r *routingTestTailnet) Matches(host string, sshRouting bool) bool {
	return host == r.host && sshRouting
}

func (r *routingTestTailnet) Dial(_ context.Context, network, addr string) (net.Conn, error) {
	r.dialed = network + " " + addr
	wire, peer := net.Pipe()
	_ = peer.Close()
	return wire, nil
}

func TestSSHDialPrefersMatchingTailnet(t *testing.T) {
	tailnet := &routingTestTailnet{host: "nas"}
	s := &Service{tailnet: tailnet}
	ctx, cancel := context.WithTimeout(context.Background(), 3*time.Second)
	defer cancel()
	wire, err := s.dialHost(ctx, "nas", "nas:22")
	if err != nil {
		t.Fatal(err)
	}
	_ = wire.Close()
	if tailnet.dialed != "tcp nas:22" {
		t.Fatalf("unexpected tailnet dial %q", tailnet.dialed)
	}

	local, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	defer local.Close()
	wire, err = s.dialHost(ctx, "127.0.0.1", local.Addr().String())
	if err != nil {
		t.Fatal(err)
	}
	_ = wire.Close()
	if tailnet.dialed != "tcp nas:22" {
		t.Fatal("unmatched address used the tailnet")
	}
}

func makeSigner(t *testing.T) ssh.Signer {
	t.Helper()
	_, private, err := ed25519.GenerateKey(rand.Reader)
	if err != nil {
		t.Fatal(err)
	}
	signer, err := ssh.NewSignerFromKey(private)
	if err != nil {
		t.Fatal(err)
	}
	return signer
}

func TestHostCallbacksKeepHashedPinsRevocationsAndCertificateAuthorities(t *testing.T) {
	held, replacement, authority, revoked := makeSigner(t), makeSigner(t), makeSigner(t), makeSigner(t)
	addr := "host.example:2222"
	name := knownhosts.Normalize(addr)
	lines := "# existing enrollment\n" +
		knownhosts.Line([]string{knownhosts.HashHostname(name)}, held.PublicKey()) + "\n" +
		"@cert-authority " + knownhosts.Line([]string{addr}, authority.PublicKey()) + "\n" +
		"@revoked " + knownhosts.Line([]string{addr}, revoked.PublicKey())
	file := filepath.Join(t.TempDir(), "known_hosts")
	if err := os.WriteFile(file, []byte(lines), 0600); err != nil {
		t.Fatal(err)
	}
	full, pins, locations, cleanup, err := hostCallbacks([]string{file})
	defer cleanup()
	if err != nil {
		t.Fatal(err)
	}
	remote := hostAddress(addr)
	if err := pins(addr, remote, held.PublicKey()); err != nil {
		t.Fatal(err)
	}
	var changed *knownhosts.KeyError
	for _, key := range []ssh.PublicKey{replacement.PublicKey(), authority.PublicKey()} {
		if err := pins(addr, remote, key); !errors.As(err, &changed) || len(changed.Want) != 1 {
			t.Fatalf("expected a changed key with one previous pin, got %v", err)
		}
		if previous := changed.Want[0]; previous.Line != 2 || locations[previous.Filename] != file {
			t.Fatalf("unexpected previous key location: %v", previous)
		}
	}
	var denied *knownhosts.RevokedError
	if err := full(addr, remote, revoked.PublicKey()); !errors.As(err, &denied) || denied.Revoked.Line != 4 {
		t.Fatalf("expected a revoked key on line four, got %v", err)
	}
	cert := &ssh.Certificate{
		Key: replacement.PublicKey(), CertType: ssh.HostCert, ValidPrincipals: []string{"host.example"}, ValidBefore: ssh.CertTimeInfinity,
	}
	if err := cert.SignCert(rand.Reader, authority); err != nil {
		t.Fatal(err)
	}
	if err := full(addr, remote, cert); err != nil {
		t.Fatal(err)
	}

	if err := addKnownKey(file, addr, replacement.PublicKey()); err != nil {
		t.Fatal(err)
	}
	recorded, err := os.ReadFile(file)
	if err != nil {
		t.Fatal(err)
	}
	appended := lines + "\n" + knownhosts.Line([]string{addr}, replacement.PublicKey()) + "\n"
	if string(recorded) != appended {
		t.Fatalf("unexpected trust file %q", recorded)
	}
}

// GO-2026-5021: a host certificate whose signing CA is simultaneously
// trusted (@cert-authority) and @revoked must be rejected. The full
// callback must reject it upstream, and Service.verify must refuse even
// when a raw pin matches the certificate's underlying key.
func TestHostCallbacksRejectCertificatesFromRevokedAuthority(t *testing.T) {
	replacement, authority := makeSigner(t), makeSigner(t)
	addr := "host.example:2222"
	lines := "# enrollment\n" +
		"@cert-authority " + knownhosts.Line([]string{addr}, authority.PublicKey()) + "\n" +
		"@revoked " + knownhosts.Line([]string{addr}, authority.PublicKey()) + "\n" +
		knownhosts.Line([]string{addr}, replacement.PublicKey())
	file := filepath.Join(t.TempDir(), "known_hosts")
	if err := os.WriteFile(file, []byte(lines), 0600); err != nil {
		t.Fatal(err)
	}
	full, pins, _, cleanup, err := hostCallbacks([]string{file})
	defer cleanup()
	if err != nil {
		t.Fatal(err)
	}
	remote := hostAddress(addr)

	cert := &ssh.Certificate{
		Key: replacement.PublicKey(), CertType: ssh.HostCert, ValidPrincipals: []string{"host.example"}, ValidBefore: ssh.CertTimeInfinity,
	}
	if err := cert.SignCert(rand.Reader, authority); err != nil {
		t.Fatal(err)
	}

	if err := full(addr, remote, cert); err == nil {
		t.Fatal("accepted a certificate signed by a @revoked CA")
	}
	if err := pins(addr, remote, replacement.PublicKey()); err != nil {
		t.Fatalf("pin-only view rejected the pinned underlying key: %v", err)
	}

	s := &Service{}
	ctx, cancel := context.WithTimeout(context.Background(), 3*time.Second)
	defer cancel()
	want := fmt.Sprintf("key %s is marked @revoked in %s:%d", ssh.FingerprintSHA256(authority.PublicKey()), file, 3)
	if err := s.verify(ctx, request{KnownHosts: []string{file}}, endpoint{Hostname: "host.example", Port: 2222}, addr, cert); err == nil || err.Error() != want {
		t.Fatalf("verify error = %v, want %q", err, want)
	}
}

func TestCappedOutputReportsAllDroppedBytes(t *testing.T) {
	var output cappedOutput
	data := bytes.Repeat([]byte("a"), maxOutput+5)
	if n, err := output.Write(data); n != len(data) || err != nil {
		t.Fatalf("write = %d, %v", n, err)
	}
	if n, err := output.Write([]byte("123")); n != 3 || err != nil {
		t.Fatalf("write = %d, %v", n, err)
	}
	if kept, dropped := output.snapshot(); len(kept) != maxOutput || dropped != 8 {
		t.Fatalf("kept %d bytes and dropped %d", len(kept), dropped)
	}
}
