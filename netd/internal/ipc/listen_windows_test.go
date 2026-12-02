//go:build windows

package ipc

import (
	"crypto/rand"
	"encoding/hex"
	"strings"
	"testing"

	"golang.org/x/sys/windows"
)

func TestUserOnlySDDL(t *testing.T) {
	sddl, err := userOnlySDDL()
	if err != nil {
		t.Fatalf("userOnlySDDL: %v", err)
	}

	var tok windows.Token
	if err := windows.OpenProcessToken(windows.CurrentProcess(), windows.TOKEN_QUERY, &tok); err != nil {
		t.Fatalf("OpenProcessToken: %v", err)
	}
	defer tok.Close()
	u, err := tok.GetTokenUser()
	if err != nil {
		t.Fatalf("GetTokenUser: %v", err)
	}
	if u == nil || u.User.Sid == nil {
		t.Fatal("token has no user SID")
	}

	want := "D:P(A;;GA;;;" + u.User.Sid.String() + ")"
	if sddl != want {
		t.Errorf("SDDL = %q, want %q", sddl, want)
	}
}

func TestValidateEndpointPath(t *testing.T) {
	valid := `\\.\pipe\omgui-netd-0123456789abcdef0123456789abcdef`
	if err := ValidateEndpointPath(valid); err != nil {
		t.Fatalf("valid pipe path rejected: %v", err)
	}

	suffix := strings.Repeat("a", 32)
	tests := []struct {
		name string
		path string
	}{
		{"empty", ""},
		{"wrong prefix", `\\.\pipe\other-` + suffix},
		{"missing pipe root", `omgui-netd-` + suffix},
		{"suffix too short", `\\.\pipe\omgui-netd-abcdef`},
		{"suffix too long", `\\.\pipe\omgui-netd-` + strings.Repeat("a", 33)},
		{"non-hex suffix", `\\.\pipe\omgui-netd-` + strings.Repeat("z", 32)},
	}
	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			if err := ValidateEndpointPath(tt.path); err == nil {
				t.Fatalf("ValidateEndpointPath(%q) succeeded, want error", tt.path)
			}
		})
	}
}

func TestListenWindows(t *testing.T) {
	var b [16]byte
	if _, err := rand.Read(b[:]); err != nil {
		t.Fatal(err)
	}
	path := `\\.\pipe\omgui-netd-` + hex.EncodeToString(b[:])

	ln, err := Listen(path)
	if err != nil {
		t.Fatalf("Listen: %v", err)
	}
	if err := ln.Close(); err != nil {
		t.Fatalf("Close: %v", err)
	}
}
