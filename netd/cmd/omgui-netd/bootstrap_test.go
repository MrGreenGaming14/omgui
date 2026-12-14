package main

import (
	"bufio"
	"bytes"
	"encoding/hex"
	"encoding/json"
	"io"
	"strings"
	"testing"
)

// testPipe is a structurally valid full Windows endpoint path. readBootstrap
// only decodes JSON; OS-specific path validation lives in ipc. The Go raw
// string keeps single backslashes; json.Marshal escapes them correctly.
const (
	testPipe   = `\\.\pipe\omgui-netd-0123456789abcdef0123456789abcdef`
	testSecret = "deadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeef"
)

func TestReadBootstrapFraming(t *testing.T) {
	want := bootstrap{Pipe: testPipe, Secret: testSecret}
	data, err := json.Marshal(want)
	if err != nil {
		t.Fatal(err)
	}
	for _, end := range []string{"\n", "\r\n", ""} {
		tail := "extra\n"
		if end == "" {
			tail = "" // EOF terminates the bootstrap line too.
		}
		r := bufio.NewReader(strings.NewReader(string(data) + end + tail))
		if got, err := readBootstrap(r); err != nil || got != want {
			t.Fatalf("ending %q: got %+v, %v, want %+v", end, got, err, want)
		}
		if rest, err := io.ReadAll(r); err != nil || string(rest) != tail {
			t.Fatalf("ending %q: watchdog input = %q, %v, want %q", end, rest, err, tail)
		}
	}
}

func TestReadBootstrapErrors(t *testing.T) {
	tests := []struct {
		name string
		in   string
	}{
		{"empty stdin", ""},
		{"blank line", "\n"},
		{"not json", "hello\n"},
		{"unknown field", `{"pipe":"x","secret":"y","extra":1}` + "\n"},
		{"two values", `{} {}` + "\n"},
	}
	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			r := bufio.NewReader(strings.NewReader(tt.in))
			if _, err := readBootstrap(r); err == nil {
				t.Fatalf("readBootstrap(%q) succeeded, want error", tt.in)
			}
		})
	}
}

func TestParseSecret(t *testing.T) {
	got, err := parseSecret(testSecret)
	if err != nil {
		t.Fatalf("parseSecret: %v", err)
	}
	want, _ := hex.DecodeString(testSecret)
	if !bytes.Equal(got[:], want) {
		t.Errorf("secret = %x, want %x", got[:], want)
	}

	for _, bad := range []string{"", "abc", strings.Repeat("a", 63), strings.Repeat("g", 64)} {
		if _, err := parseSecret(bad); err == nil {
			t.Errorf("parseSecret(%q) succeeded, want error", bad)
		}
	}
}
