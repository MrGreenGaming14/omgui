//go:build no_tsnet

package tailscale

import (
	"errors"
	"os"
	"path/filepath"
	"testing"
)

func TestDisabledStartLeavesNoState(t *testing.T) {
	dir := filepath.Join(t.TempDir(), "tsnet")
	m := NewManager(nil)
	if err := m.Start(Config{StateDir: dir}); !errors.Is(err, ErrUnsupported) {
		t.Fatalf("start returned %v", err)
	}
	if _, err := os.Stat(dir); !os.IsNotExist(err) {
		t.Fatalf("unsupported backend touched state: %v", err)
	}
	if _, _, err := m.Web(8443); !errors.Is(err, ErrUnsupported) {
		t.Fatalf("web listen returned %v", err)
	}
}
