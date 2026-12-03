package ssh

import (
	"bytes"
	"context"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"strings"

	"golang.org/x/crypto/ssh"
	"golang.org/x/crypto/ssh/knownhosts"
)

type knownKey struct {
	File        string `json:"file"`
	Line        int    `json:"line"`
	KeyType     string `json:"key_type"`
	Fingerprint string `json:"fingerprint"`
}

type hostKeyPrompt struct {
	Operation   string     `json:"operation"`
	Host        string     `json:"host"`
	Hostname    string     `json:"hostname"`
	Port        uint16     `json:"port"`
	KeyType     string     `json:"key_type"`
	Fingerprint string     `json:"fingerprint"`
	Previous    []knownKey `json:"previous"`
}

type hostAddress string

func (a hostAddress) String() string  { return string(a) }
func (a hostAddress) Network() string { return "tcp" }

func (s *Service) verify(ctx context.Context, r request, hop endpoint, addr string, key ssh.PublicKey) error {
	if strings.ContainsAny(hop.Hostname, "\x00\r\n\t ,*?!|[]") {
		return errors.New("invalid hostname for known_hosts")
	}
	s.knownMu.Lock()
	defer s.knownMu.Unlock()
	if err := ctx.Err(); err != nil {
		return err
	}

	paths := append([]string(nil), r.KnownHosts...)
	if r.KnownWrite != "" {
		found := false
		for _, file := range paths {
			found = found || file == r.KnownWrite
		}
		if !found {
			paths = append(paths, r.KnownWrite)
		}
	}
	addr = strings.ToLower(addr)
	remote := hostAddress(addr)
	check, pins, origins, clean, err := hostCallbacks(paths)
	defer clean()
	if err != nil {
		return err
	}

	presented := key.Type()
	if cert, ok := key.(*ssh.Certificate); ok {
		// knownhosts checks the certificate's own revocation. Check the
		// underlying key and CA as well, including on fallback to a pin.
		for _, candidate := range []ssh.PublicKey{cert.Key, cert.SignatureKey} {
			var revoked *knownhosts.RevokedError
			if errors.As(check(addr, remote, candidate), &revoked) {
				return explainRevoked(revoked)
			}
		}
		if err := check(addr, remote, cert); err == nil {
			return nil
		} else {
			var revoked *knownhosts.RevokedError
			if errors.As(err, &revoked) {
				return explainRevoked(revoked)
			}
		}
		key = cert.Key
	}
	if err = pins(addr, remote, key); err == nil {
		return nil
	}
	var revoked *knownhosts.RevokedError
	if errors.As(err, &revoked) {
		return explainRevoked(revoked)
	}
	var mismatch *knownhosts.KeyError
	if !errors.As(err, &mismatch) {
		return err
	}

	prompt := hostKeyPrompt{
		Operation: r.Operation, Host: r.Host, Hostname: hop.Hostname, Port: hop.Port, KeyType: presented,
		Fingerprint: ssh.FingerprintSHA256(key), Previous: make([]knownKey, 0, len(mismatch.Want)),
	}
	for _, k := range mismatch.Want {
		file, ok := origins[k.Filename]
		if !ok {
			file = k.Filename
		}
		prompt.Previous = append(prompt.Previous, knownKey{file, k.Line, k.Key.Type(), ssh.FingerprintSHA256(k.Key)})
	}
	var accepted bool
	if err := s.peer.Call(ctx, "ssh.host_key_prompt", prompt, &accepted); err != nil {
		return err
	}
	if err := ctx.Err(); err != nil {
		return err
	}
	if !accepted {
		if len(prompt.Previous) != 0 {
			return errors.New("the host key CHANGED and the new key was not accepted")
		}
		return errors.New("the new host key was not accepted")
	}
	if err := addKnownKey(r.KnownWrite, addr, key); err != nil {
		return fmt.Errorf("accepted, but saving it failed: %w", err)
	}
	return nil
}

func explainRevoked(e *knownhosts.RevokedError) error {
	return fmt.Errorf("key %s is marked @revoked in %s:%d", ssh.FingerprintSHA256(e.Revoked.Key), e.Revoked.Filename, e.Revoked.Line)
}

// The Go knownhosts fallback includes CA records among raw host pins.
// Preserve their line positions when building a pin-only view.
func hostCallbacks(paths []string) (full, pins ssh.HostKeyCallback, origins map[string]string, clean func(), err error) {
	var original, filtered []string
	origins = make(map[string]string)
	var dir string
	clean = func() {
		if dir != "" {
			_ = os.RemoveAll(dir)
		}
	}
	for _, file := range paths {
		data, err := os.ReadFile(file)
		if errors.Is(err, os.ErrNotExist) {
			continue
		}
		if err != nil {
			return nil, nil, nil, clean, err
		}
		original = append(original, file)
		if !bytes.Contains(data, []byte("@cert-authority")) {
			filtered = append(filtered, file)
			continue
		}
		lines := bytes.Split(data, []byte{'\n'})
		for i, line := range lines {
			if fields := bytes.Fields(line); len(fields) > 0 && bytes.Equal(fields[0], []byte("@cert-authority")) {
				lines[i] = nil
			}
		}
		if dir == "" {
			dir, err = os.MkdirTemp("", "omgui-known-hosts-")
			if err != nil {
				return nil, nil, nil, clean, err
			}
		}
		snapshot := filepath.Join(dir, fmt.Sprint(len(filtered)))
		if err := os.WriteFile(snapshot, bytes.Join(lines, []byte{'\n'}), 0600); err != nil {
			return nil, nil, nil, clean, err
		}
		origins[snapshot] = file
		filtered = append(filtered, snapshot)
	}
	full, err = knownhosts.New(original...)
	if err != nil {
		return nil, nil, nil, clean, err
	}
	if len(origins) == 0 {
		return full, full, origins, clean, nil
	}
	pins, err = knownhosts.New(filtered...)
	return
}

func addKnownKey(file, addr string, key ssh.PublicKey) error {
	if file == "" {
		return errors.New("no writable known_hosts configured")
	}
	// Resolve existing symlinks so an atomic replacement preserves the link.
	if target, err := filepath.EvalSymlinks(file); err == nil {
		file = target
	} else if !errors.Is(err, os.ErrNotExist) {
		return err
	} else if info, statErr := os.Lstat(file); statErr == nil && info.Mode()&os.ModeSymlink != 0 {
		return fmt.Errorf("known_hosts symlink target is missing: %w", err)
	}
	mode := os.FileMode(0600)
	data, err := os.ReadFile(file)
	if err == nil {
		info, err := os.Stat(file)
		if err != nil {
			return err
		}
		mode = info.Mode().Perm()
	} else if !errors.Is(err, os.ErrNotExist) {
		return err
	}
	if len(data) > 0 && data[len(data)-1] != '\n' {
		data = append(data, '\n')
	}
	data = append(data, knownhosts.Line([]string{addr}, key)+"\n"...)
	dir := filepath.Dir(file)
	if err := os.MkdirAll(dir, 0700); err != nil {
		return err
	}
	tmp, err := os.CreateTemp(dir, ".omgui-known-hosts-")
	if err != nil {
		return err
	}
	defer os.Remove(tmp.Name())
	err = tmp.Chmod(mode)
	if err == nil {
		_, err = tmp.Write(data)
	}
	if err == nil {
		err = tmp.Sync()
	}
	if err := errors.Join(err, tmp.Close()); err != nil {
		return err
	}
	return os.Rename(tmp.Name(), file)
}
