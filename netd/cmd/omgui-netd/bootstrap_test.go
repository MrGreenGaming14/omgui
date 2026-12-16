package main

import (
	"bufio"
	"bytes"
	"encoding/hex"
	"encoding/json"
	"strings"
	"testing"
)

const (
	testPipe   = `\\.\pipe\omgui-netd-0123456789abcdef0123456789abcdef`
	testSecret = "deadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeef"
)

func bootstrapLine(t testing.TB, b bootstrap) string {
	t.Helper()
	data, err := json.Marshal(b)
	if err != nil {
		t.Fatalf("json.Marshal: %v", err)
	}
	return string(data) + "\n"
}

func TestReadBootstrapValid(t *testing.T) {
	line := bootstrapLine(t, bootstrap{Pipe: testPipe, Secret: testSecret}) + "\r\n"
	r := bufio.NewReader(strings.NewReader(line))
	b, err := readBootstrap(r)
	if err != nil {
		t.Fatalf("readBootstrap: %v", err)
	}
	if b.Pipe != testPipe {
		t.Errorf("pipe = %q, want %q", b.Pipe, testPipe)
	}
	if b.Secret != testSecret {
		t.Errorf("secret = %q, want %q", b.Secret, testSecret)
	}
}

var bootstrapErrors = []struct {
	name string
	in   string
}{
	{"empty stdin", ""},
	{"blank line", "\n"},
	{"not json", "hello\n"},
	{"unknown field", `{"pipe":"x","secret":"y","extra":1}` + "\n"},
	{"two values", `{} {}` + "\n"},
}

func TestReadBootstrapErrors(t *testing.T) {
	for _, tt := range bootstrapErrors {
		t.Run(tt.name, func(t *testing.T) {
			r := bufio.NewReader(strings.NewReader(tt.in))
			if _, err := readBootstrap(r); err == nil {
				t.Fatalf("readBootstrap(%q) succeeded, want error", tt.in)
			}
		})
	}
}

func TestReadBootstrapIgnoresTrailingInput(t *testing.T) {
	line := bootstrapLine(t, bootstrap{Pipe: testPipe, Secret: testSecret}) + "extra\n"
	r := bufio.NewReader(strings.NewReader(line))
	if _, err := readBootstrap(r); err != nil {
		t.Fatalf("readBootstrap: %v", err)
	}
}

func TestReadBootstrapEOFWithoutNewline(t *testing.T) {
	line := bootstrapLine(t, bootstrap{Pipe: testPipe, Secret: testSecret})
	r := bufio.NewReader(strings.NewReader(line))
	b, err := readBootstrap(r)
	if err != nil {
		t.Fatalf("readBootstrap: %v", err)
	}
	if b.Pipe != testPipe {
		t.Errorf("pipe = %q", b.Pipe)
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
