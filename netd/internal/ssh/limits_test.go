package ssh

import (
	"bytes"
	"context"
	"encoding/binary"
	"errors"
	"fmt"
	"io"
	"net"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/Security-Society-at-LSU/omgui/netd/internal/ipc"
	"github.com/Security-Society-at-LSU/omgui/netd/internal/sshtest"
	"golang.org/x/crypto/ssh/knownhosts"
)

func startSSHFixture(t *testing.T) (string, string, endpoint) {
	t.Helper()
	signer := makeSigner(t)
	root := t.TempDir()
	fx, err := sshtest.Start(root, "", false, signer)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(fx.Close)
	trusted := filepath.Join(t.TempDir(), "known_hosts")
	line := knownhosts.Line([]string{fx.Addr.String()}, signer.PublicKey()) + "\n"
	if err := os.WriteFile(trusted, []byte(line), 0600); err != nil {
		t.Fatal(err)
	}
	return root, trusted, endpoint{Hostname: "127.0.0.1", Port: uint16(fx.Addr.Port), User: "tester", Agent: fx.Agent}
}

func connectTestSession(t *testing.T, svc *Service, host, operation, trusted string, hop endpoint) uint64 {
	t.Helper()
	ctx, cancel := context.WithTimeout(context.Background(), 20*time.Second)
	defer cancel()
	out, err := svc.connect(ctx, request{Host: host, Operation: operation, Hops: []endpoint{hop}, KnownHosts: []string{trusted}})
	if err != nil {
		t.Fatalf("connect %s: %v", operation, err)
	}
	return out.(uint64)
}

func assertBusy(t *testing.T, err error) {
	t.Helper()
	var rpcErr *ipc.RPCError
	if !errors.As(err, &rpcErr) || rpcErr.Code != "Busy" {
		t.Fatalf("expected Busy error, got %v", err)
	}
}

func assertCounts(t *testing.T, svc *Service, sessions, operations int) {
	t.Helper()
	svc.mu.Lock()
	defer svc.mu.Unlock()
	if svc.sessionTotal != sessions || len(svc.hostSessions) != sessions || svc.operationTotal != operations || len(svc.hostOperations) != operations {
		t.Fatalf("counts = sessions %d/%d operations %d/%d, want %d/%d", svc.sessionTotal, len(svc.hostSessions), svc.operationTotal, len(svc.hostOperations), sessions, operations)
	}
}

func waitUntil(t *testing.T, what string, cond func() bool) {
	t.Helper()
	deadline := time.Now().Add(3 * time.Second)
	for !cond() {
		if time.Now().After(deadline) {
			t.Fatalf("timed out waiting for %s", what)
		}
		time.Sleep(5 * time.Millisecond)
	}
}

func countLog(t *testing.T, root, prefix string) int {
	t.Helper()
	data, err := os.ReadFile(filepath.Join(root, ".ssh-test-log"))
	if errors.Is(err, os.ErrNotExist) {
		return 0
	}
	if err != nil {
		t.Fatal(err)
	}
	count := 0
	for _, line := range strings.Split(string(data), "\n") {
		if strings.HasPrefix(line, prefix) {
			count++
		}
	}
	return count
}

func TestSessionAndOperationCaps(t *testing.T) {
	svc := NewService(nil, nil, nil)
	for range maxSessionsPerHost {
		if err := svc.reserveSession("box"); err != nil {
			t.Fatal(err)
		}
	}
	assertBusy(t, svc.reserveSession("box"))
	if err := svc.reserveSession("other"); err != nil {
		t.Fatal(err)
	}
	for range maxSessionsPerHost {
		svc.releaseSession("box")
	}
	if err := svc.reserveSession("box"); err != nil {
		t.Fatalf("reserve after release: %v", err)
	}

	globalSessions := NewService(nil, nil, nil)
	for i := range maxSessions {
		if err := globalSessions.reserveSession(fmt.Sprintf("host-%d", i)); err != nil {
			t.Fatalf("reserve %d: %v", i, err)
		}
	}
	assertBusy(t, globalSessions.reserveSession("overflow"))
	globalSessions.releaseSession("host-0")
	if err := globalSessions.reserveSession("overflow"); err != nil {
		t.Fatalf("reserve after global release: %v", err)
	}

	ops := NewService(nil, nil, nil)
	releases := make([]func(), 0, maxOperationsPerHost)
	for range maxOperationsPerHost {
		release, err := ops.acquireOperation("box")
		if err != nil {
			t.Fatal(err)
		}
		releases = append(releases, release)
	}
	_, err := ops.acquireOperation("box")
	assertBusy(t, err)
	otherRelease, err := ops.acquireOperation("other")
	if err != nil {
		t.Fatal(err)
	}
	releases[0]()
	releases[0]()
	extra, err := ops.acquireOperation("box")
	if err != nil {
		t.Fatalf("acquire after release: %v", err)
	}
	for _, release := range append(releases, extra, otherRelease) {
		release()
	}

	globalOps := NewService(nil, nil, nil)
	var globalReleases []func()
	for host := range maxOperations / maxOperationsPerHost {
		for range maxOperationsPerHost {
			release, err := globalOps.acquireOperation(fmt.Sprintf("host-%d", host))
			if err != nil {
				t.Fatal(err)
			}
			globalReleases = append(globalReleases, release)
		}
	}
	_, err = globalOps.acquireOperation("overflow")
	assertBusy(t, err)
	globalReleases[0]()
	if release, err := globalOps.acquireOperation("overflow"); err != nil {
		t.Fatalf("acquire after global release: %v", err)
	} else {
		release()
	}
}

func TestConnectDisconnectReleasesSessionSlots(t *testing.T) {
	root, trusted, hop := startSSHFixture(t)
	svc := NewService(nil, nil, nil)
	t.Cleanup(svc.Close)
	ctx, cancel := context.WithTimeout(context.Background(), 20*time.Second)
	defer cancel()
	var ids []uint64
	for i := range maxSessionsPerHost {
		hosts := []string{trusted}
		if i > 0 {
			hosts = append(hosts, filepath.Join(t.TempDir(), fmt.Sprintf("missing-%d", i)))
		}
		out, err := svc.connect(ctx, request{Host: "box", Operation: fmt.Sprintf("connect-%d", i), Hops: []endpoint{hop}, KnownHosts: hosts})
		if err != nil {
			t.Fatalf("connect %d: %v", i, err)
		}
		ids = append(ids, out.(uint64))
	}
	_, err := svc.connect(ctx, request{Host: "box", Operation: "over", Hops: []endpoint{hop}, KnownHosts: []string{trusted, filepath.Join(t.TempDir(), "missing-over")}})
	assertBusy(t, err)
	if got := countLog(t, root, "connect"); got != maxSessionsPerHost {
		t.Fatalf("fixture saw %d connections, want %d", got, maxSessionsPerHost)
	}
	if _, err := svc.disconnect(ctx, request{Host: "box"}); err != nil {
		t.Fatal(err)
	}
	for _, id := range ids {
		if _, err := svc.lookup(id); err == nil {
			t.Fatalf("session %d remained open after disconnect", id)
		}
	}
	assertCounts(t, svc, 0, 0)
	next := connectTestSession(t, svc, "box", "reconnect", trusted, hop)
	if next == ids[0] {
		t.Fatal("reconnect reused a closed session id")
	}
	if got := countLog(t, root, "connect"); got != maxSessionsPerHost+1 {
		t.Fatalf("fixture saw %d connections after reconnect, want %d", got, maxSessionsPerHost+1)
	}
	session, err := svc.lookup(next)
	if err != nil {
		t.Fatal(err)
	}
	session.close()
	waitUntil(t, "closed session cleanup", func() bool {
		svc.mu.Lock()
		defer svc.mu.Unlock()
		return svc.sessionTotal == 0 && len(svc.hostSessions) == 0 && len(svc.sessions) == 0
	})
	again := connectTestSession(t, svc, "box", "reconnect-2", trusted, hop)
	if again == next {
		t.Fatal("reconnect after close reused a closed session id")
	}
}

type blockingTailnet struct {
	started chan struct{}
}

func (b *blockingTailnet) Matches(string, bool) bool { return true }

func (b *blockingTailnet) Dial(ctx context.Context, _, _ string) (net.Conn, error) {
	select {
	case b.started <- struct{}{}:
	default:
	}
	<-ctx.Done()
	return nil, ctx.Err()
}

func TestConnectCancelAndTimeoutReleaseSessionSlot(t *testing.T) {
	tailnet := &blockingTailnet{started: make(chan struct{}, 4)}
	svc := NewService(nil, nil, tailnet)
	t.Cleanup(svc.Close)
	hop := endpoint{Hostname: "slow", Port: 22, User: "tester", Agent: "agent"}
	ctx, cancel := context.WithCancel(context.Background())
	result := make(chan error, 1)
	go func() {
		_, err := svc.connect(ctx, request{Host: "slow", Operation: "cancelled", Hops: []endpoint{hop}})
		result <- err
	}()
	select {
	case <-tailnet.started:
	case <-time.After(2 * time.Second):
		t.Fatal("dial did not start")
	}
	cancel()
	select {
	case err := <-result:
		if err == nil {
			t.Fatal("cancelled connect succeeded")
		}
	case <-time.After(2 * time.Second):
		t.Fatal("cancelled connect did not stop")
	}
	assertCounts(t, svc, 0, 0)

	disconnectResult := make(chan error, 1)
	go func() {
		_, err := svc.connect(context.Background(), request{Host: "slow", Operation: "disconnected", Hops: []endpoint{hop}})
		disconnectResult <- err
	}()
	select {
	case <-tailnet.started:
	case <-time.After(2 * time.Second):
		t.Fatal("dial did not start")
	}
	if _, err := svc.disconnect(context.Background(), request{Host: "slow"}); err != nil {
		t.Fatal(err)
	}
	select {
	case err := <-disconnectResult:
		if err == nil {
			t.Fatal("disconnected connect succeeded")
		}
	case <-time.After(2 * time.Second):
		t.Fatal("disconnected connect did not stop")
	}
	assertCounts(t, svc, 0, 0)

	timeoutCtx, timeoutCancel := context.WithTimeout(context.Background(), 50*time.Millisecond)
	defer timeoutCancel()
	if _, err := svc.connect(timeoutCtx, request{Host: "slow", Operation: "timed-out", Hops: []endpoint{hop}}); err == nil {
		t.Fatal("timed out connect succeeded")
	}
	assertCounts(t, svc, 0, 0)
}

type execResult struct {
	out execOutput
	err error
}

func newExecResult(out any, err error) execResult {
	if err != nil {
		return execResult{err: err}
	}
	result, ok := out.(execOutput)
	if !ok {
		return execResult{err: fmt.Errorf("unexpected exec output type %T", out)}
	}
	return execResult{out: result}
}

func TestExecCancelAndDisconnectReleaseOperations(t *testing.T) {
	root, trusted, hop := startSSHFixture(t)
	svc := NewService(nil, nil, nil)
	t.Cleanup(svc.Close)
	ctx, cancel := context.WithTimeout(context.Background(), 20*time.Second)
	defer cancel()
	id := connectTestSession(t, svc, "box", "connect", trusted, hop)

	var holds []func()
	for range maxOperationsPerHost {
		release, err := svc.acquireOperation("box")
		if err != nil {
			t.Fatal(err)
		}
		holds = append(holds, release)
	}
	_, err := svc.exec(ctx, request{Session: id, Operation: "blocked", Command: "echo blocked", TimeoutSecs: 5})
	assertBusy(t, err)
	for _, release := range holds {
		release()
	}
	outAny, err := svc.exec(ctx, request{Session: id, Operation: "echo", Command: "echo ok", TimeoutSecs: 5})
	if err != nil {
		t.Fatalf("exec after release: %v", err)
	}
	out := outAny.(execOutput)
	if out.End != "exited" || out.ExitStatus == nil || *out.ExitStatus != 0 {
		t.Fatalf("unexpected exec output: %+v", out)
	}
	assertCounts(t, svc, 1, 0)

	first := make(chan execResult, 1)
	go func() {
		o, e := svc.exec(ctx, request{Session: id, Operation: "hang-1", Command: "hang", TimeoutSecs: 30})
		first <- newExecResult(o, e)
	}()
	waitUntil(t, "hang-1 registration", func() bool {
		svc.mu.Lock()
		defer svc.mu.Unlock()
		return svc.operations["exec:hang-1"] != nil
	})
	waitUntil(t, "hang-1 channel open", func() bool {
		return countLog(t, root, "exec hang") >= 1
	})
	found, err := svc.cancelOperation("exec")(ctx, request{Operation: "hang-1"})
	if err != nil || found != true {
		t.Fatalf("cancel returned %v, %v", found, err)
	}
	select {
	case result := <-first:
		if result.err != nil {
			t.Fatalf("cancelled exec error: %v", result.err)
		}
		if result.out.End != "cancelled" {
			t.Fatalf("cancelled exec end = %q", result.out.End)
		}
	case <-time.After(3 * time.Second):
		t.Fatal("cancelled exec did not return")
	}
	assertCounts(t, svc, 1, 0)

	timedOut, err := svc.exec(ctx, request{Session: id, Operation: "timeout", Command: "hang", TimeoutSecs: 1})
	if err != nil {
		t.Fatalf("timed out exec error: %v", err)
	}
	if out := timedOut.(execOutput); out.End != "timed_out" {
		t.Fatalf("timed out exec end = %q", out.End)
	}
	assertCounts(t, svc, 1, 0)

	second := make(chan execResult, 1)
	go func() {
		o, e := svc.exec(ctx, request{Session: id, Operation: "hang-2", Command: "hang", TimeoutSecs: 30})
		second <- newExecResult(o, e)
	}()
	waitUntil(t, "hang-2 registration", func() bool {
		svc.mu.Lock()
		defer svc.mu.Unlock()
		return svc.operations["exec:hang-2"] != nil
	})
	waitUntil(t, "hang-2 channel open", func() bool {
		return countLog(t, root, "exec hang") >= 2
	})
	if _, err := svc.disconnect(ctx, request{Host: "box"}); err != nil {
		t.Fatal(err)
	}
	select {
	case <-second:
	case <-time.After(3 * time.Second):
		t.Fatal("exec did not return after disconnect")
	}
	assertCounts(t, svc, 0, 0)
	if _, err := svc.lookup(id); err == nil {
		t.Fatal("session remained open after disconnect")
	}
	next := connectTestSession(t, svc, "box", "reconnect", trusted, hop)
	if next == id {
		t.Fatal("reconnect reused a closed session id")
	}
}

func TestShellIdleExpiresAndReleasesOperation(t *testing.T) {
	_, trusted, hop := startSSHFixture(t)
	tokens := ipc.NewTokens()
	t.Cleanup(tokens.Close)
	ln, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	ctx, cancel := context.WithCancel(context.Background())
	t.Cleanup(func() {
		cancel()
		_ = ln.Close()
	})
	go func() { _ = ipc.Serve(ctx, ln, [32]byte{1}, func(*ipc.Peer) {}, tokens) }()
	svc := NewService(nil, tokens, nil)
	t.Cleanup(svc.Close)
	svc.shellIdle = 80 * time.Millisecond
	sessionCtx, sessionCancel := context.WithTimeout(context.Background(), 20*time.Second)
	defer sessionCancel()
	id := connectTestSession(t, svc, "box", "connect", trusted, hop)
	opened, err := svc.openShell(sessionCtx, request{Session: id, Rows: 24, Cols: 80})
	if err != nil {
		t.Fatalf("open shell: %v", err)
	}
	token := opened.(map[string]any)["stream_token"].([16]byte)
	data, err := net.Dial("tcp", ln.Addr().String())
	if err != nil {
		t.Fatal(err)
	}
	defer data.Close()
	if err := ipc.DialData(data, token); err != nil {
		t.Fatalf("dial shell stream: %v", err)
	}
	if err := data.SetReadDeadline(time.Now().Add(2 * time.Second)); err != nil {
		t.Fatal(err)
	}
	var header [5]byte
	if _, err := io.ReadFull(data, header[:]); err != nil {
		t.Fatalf("read shell frame header: %v", err)
	}
	if header[0] != frameData {
		t.Fatalf("shell frame type = %d", header[0])
	}
	payload := make([]byte, binary.BigEndian.Uint32(header[1:]))
	if _, err := io.ReadFull(data, payload); err != nil {
		t.Fatalf("read shell frame payload: %v", err)
	}
	if string(payload) != "ready" {
		t.Fatalf("shell payload = %q", payload)
	}
	if err := data.SetReadDeadline(time.Now().Add(2 * time.Second)); err != nil {
		t.Fatal(err)
	}
	var one [1]byte
	if _, err := data.Read(one[:]); err == nil {
		t.Fatal("idle shell stream remained open")
	}
	waitUntil(t, "shell operation release", func() bool {
		svc.mu.Lock()
		defer svc.mu.Unlock()
		return svc.operationTotal == 0 && len(svc.hostOperations) == 0
	})
	assertCounts(t, svc, 1, 0)
}

func TestReadShellFramesNotifiesActivity(t *testing.T) {
	var wire bytes.Buffer
	var header [5]byte
	header[0] = frameData
	binary.BigEndian.PutUint32(header[1:], 4)
	wire.Write(header[:])
	wire.WriteString("abcd")
	wire.WriteByte(frameClose)
	var stdin bytes.Buffer
	touches := 0
	if err := readShellFrames(&wire, nil, &stdin, func() { touches++ }); err != nil {
		t.Fatal(err)
	}
	if stdin.String() != "abcd" {
		t.Fatalf("stdin = %q", stdin.String())
	}
	if touches != 2 {
		t.Fatalf("touches = %d, want 2", touches)
	}
}

func TestShellOutputNotifiesActivity(t *testing.T) {
	local, remote := net.Pipe()
	defer local.Close()
	defer remote.Close()
	go func() { _, _ = io.Copy(io.Discard, remote) }()
	touches := 0
	stream := &shellFrames{ctx: context.Background(), ready: make(chan struct{}), wire: local, touch: func() { touches++ }}
	close(stream.ready)
	if _, err := stream.Write([]byte("building...")); err != nil {
		t.Fatal(err)
	}
	if touches != 1 {
		t.Fatalf("touches = %d, want 1: remote output must keep a shell from idling out", touches)
	}
}

func TestSFTPListSortedAndBounded(t *testing.T) {
	root, trusted, hop := startSSHFixture(t)
	listDir := filepath.Join(root, "list")
	if err := os.Mkdir(listDir, 0700); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(listDir, "b.txt"), []byte("bb"), 0600); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(listDir, "a.txt"), []byte("a"), 0600); err != nil {
		t.Fatal(err)
	}
	if err := os.Mkdir(filepath.Join(listDir, "dir"), 0700); err != nil {
		t.Fatal(err)
	}
	manyDir := filepath.Join(root, "many")
	if err := os.Mkdir(manyDir, 0700); err != nil {
		t.Fatal(err)
	}
	for i := range maxListEntries + 1 {
		f, err := os.Create(filepath.Join(manyDir, fmt.Sprintf("f%04d", i)))
		if err != nil {
			t.Fatal(err)
		}
		if err := f.Close(); err != nil {
			t.Fatal(err)
		}
	}
	svc := NewService(nil, nil, nil)
	t.Cleanup(svc.Close)
	ctx, cancel := context.WithTimeout(context.Background(), 20*time.Second)
	defer cancel()
	id := connectTestSession(t, svc, "box", "connect", trusted, hop)
	out, err := svc.sftpList(ctx, request{Session: id, Path: "/list"})
	if err != nil {
		t.Fatalf("sftp list: %v", err)
	}
	entries := out.([]attributes)
	if len(entries) != 3 || entries[0].Name != "a.txt" || entries[1].Name != "b.txt" || entries[2].Name != "dir" {
		t.Fatalf("unexpected listing: %+v", entries)
	}
	if entries[0].Kind != "file" || entries[0].Size != 1 || entries[1].Kind != "file" || entries[1].Size != 2 || entries[2].Kind != "dir" {
		t.Fatalf("unexpected attributes: %+v", entries)
	}
	_, err = svc.sftpList(ctx, request{Session: id, Path: "/many"})
	var rpcErr *ipc.RPCError
	if !errors.As(err, &rpcErr) || rpcErr.Code != "InvalidArgument" || !strings.Contains(rpcErr.Msg, "1024") {
		t.Fatalf("expected bounded listing refusal, got %v", err)
	}
	assertCounts(t, svc, 1, 0)
}

func TestParseListNamesEnforcesLimits(t *testing.T) {
	payload := appendSftpUint32(nil, 1)
	payload = appendSftpUint32(payload, maxListEntries+1)
	var entries []attributes
	total := 0
	var limit listLimitError
	if err := parseListNames(1, payload, &entries, &total); !errors.As(err, &limit) {
		t.Fatalf("expected entry limit error, got %v", err)
	}
	big := strings.Repeat("x", maxListBytes+1)
	payload = appendSftpUint32(nil, 2)
	payload = appendSftpUint32(payload, 1)
	payload = appendSftpString(payload, big)
	payload = appendSftpString(payload, "")
	payload = appendSftpUint32(payload, 0)
	entries = nil
	total = 0
	if err := parseListNames(2, payload, &entries, &total); !errors.As(err, &limit) {
		t.Fatalf("expected byte limit error, got %v", err)
	}
}

func TestSFTPWireRejectsOversizedPacket(t *testing.T) {
	var buf bytes.Buffer
	var header [4]byte
	binary.BigEndian.PutUint32(header[:], maxListPacket+1)
	buf.Write(header[:])
	wire := &sftpWire{r: &buf}
	if _, _, err := wire.read(); err == nil {
		t.Fatal("oversized SFTP packet accepted")
	}
}
