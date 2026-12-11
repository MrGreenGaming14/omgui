//go:build unix

package ipc

import (
	"crypto/rand"
	"encoding/hex"
	"net"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

func randomEndpointPath(t *testing.T) string {
	t.Helper()
	var b [16]byte
	if _, err := rand.Read(b[:]); err != nil {
		t.Fatal(err)
	}
	// Preserve room for the daemon's random suffix within Darwin's sun_path limit.
	root, err := os.MkdirTemp("/tmp", "omgui-ipc-test-")
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = os.RemoveAll(root) })
	return filepath.Join(root, seedPrefix+hex.EncodeToString(b[:]), socketName)
}

func TestListenUnixPermissions(t *testing.T) {
	path := randomEndpointPath(t)
	dir := filepath.Dir(path)

	ln, err := Listen(path)
	if err != nil {
		t.Fatalf("Listen: %v", err)
	}
	defer ln.Close()

	fi, err := os.Stat(dir)
	if err != nil {
		t.Fatalf("stat private dir: %v", err)
	}
	if fi.Mode().Perm() != 0o700 {
		t.Errorf("dir mode = %o, want 700", fi.Mode().Perm())
	}

	fi, err = os.Stat(path)
	if err != nil {
		t.Fatalf("stat socket: %v", err)
	}
	if fi.Mode().Perm() != 0o600 {
		t.Errorf("socket mode = %o, want 600", fi.Mode().Perm())
	}
	if fi.Mode()&os.ModeSocket == 0 {
		t.Errorf("path %s is not a socket (mode %v)", path, fi.Mode())
	}

	conn, err := net.Dial("unix", path)
	if err != nil {
		t.Fatalf("dial socket: %v", err)
	}
	conn.Close()
}

func TestListenRefusesExistingDir(t *testing.T) {
	path := randomEndpointPath(t)
	dir := filepath.Dir(path)
	if err := os.Mkdir(dir, 0o700); err != nil {
		t.Fatal(err)
	}
	defer os.Remove(dir)

	if _, err := Listen(path); err == nil {
		t.Fatal("Listen succeeded while private dir already existed")
	}
	// The preexisting directory must be untouched.
	if fi, err := os.Stat(dir); err != nil || !fi.IsDir() {
		t.Fatalf("preexisting dir was modified: %v", err)
	}
}

func TestListenRefusesExistingSocket(t *testing.T) {
	path := randomEndpointPath(t)
	dir := filepath.Dir(path)
	if err := os.Mkdir(dir, 0o700); err != nil {
		t.Fatal(err)
	}
	defer os.RemoveAll(dir)

	f, err := os.Create(path)
	if err != nil {
		t.Fatal(err)
	}
	f.Close()

	if _, err := Listen(path); err == nil {
		t.Fatal("Listen succeeded while socket file already existed")
	}
	// The preexisting file must be untouched (not unlinked or replaced).
	if fi, err := os.Stat(path); err != nil || fi.Size() != 0 {
		t.Fatalf("preexisting socket file was modified: %v", err)
	}
}

func TestListenCloseCleansUp(t *testing.T) {
	path := randomEndpointPath(t)
	dir := filepath.Dir(path)

	ln, err := Listen(path)
	if err != nil {
		t.Fatalf("Listen: %v", err)
	}
	if err := ln.Close(); err != nil {
		t.Fatalf("Close: %v", err)
	}
	if _, err := os.Stat(path); !os.IsNotExist(err) {
		t.Errorf("socket still exists after Close (%v)", err)
	}
	if _, err := os.Stat(dir); !os.IsNotExist(err) {
		t.Errorf("private dir still exists after Close (%v)", err)
	}
	// Idempotent.
	if err := ln.Close(); err != nil {
		t.Fatalf("second Close: %v", err)
	}
}

func TestValidateEndpointPath(t *testing.T) {
	if err := ValidateEndpointPath(randomEndpointPath(t)); err != nil {
		t.Fatalf("valid endpoint path rejected: %v", err)
	}

	root := t.TempDir()
	suffix := strings.Repeat("a", 32)
	tests := []struct {
		name string
		path string
	}{
		{"empty", ""},
		{"wrong filename", filepath.Join(root, seedPrefix+suffix, "other.sock")},
		{"missing prefix", filepath.Join(root, "other-"+suffix, socketName)},
		{"suffix too short", filepath.Join(root, seedPrefix+"abcdef", socketName)},
		{"suffix too long", filepath.Join(root, seedPrefix+strings.Repeat("a", 33), socketName)},
		{"non-hex suffix", filepath.Join(root, seedPrefix+strings.Repeat("z", 32), socketName)},
	}
	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			if err := ValidateEndpointPath(tt.path); err == nil {
				t.Fatalf("ValidateEndpointPath(%q) succeeded, want error", tt.path)
			}
		})
	}
}
