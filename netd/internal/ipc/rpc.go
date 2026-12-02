// Package ipc implements the authenticated local-transport layer between the
// omgui UI and the omgui-netd companion daemon (implementation plan Phase 1).
//
// It provides two channel kinds over a single listener:
//
//   - a control channel: one authenticated connection carrying bidirectional,
//     length-prefixed JSON RPC frames (requests, responses, notifications);
//   - data sockets: raw byte streams authenticated with single-use, short-lived
//     tokens issued by the Tokens registry.
//
// # Wire protocol
//
// Every accepted connection starts with a one-byte mode: 1 selects control and
// must be followed by the 32-byte launch secret; 2 selects data and must be
// followed by a 16-byte token. The server replies with exactly one byte 0x01
// on success, after which plain traffic flows; any other outcome closes the
// connection without a 0x01.
//
// Control frames are JSON, prefixed by a 4-byte big-endian length. Frame
// payloads are capped at MaxFrameSize (16 MiB). Requests carry an id and a
// method; responses carry the same id plus either result or error; one-way
// notifications carry an event name. Each side numbers its own outgoing
// requests with an independent uint64 sequence.
//
// Peer is symmetric: both ends can install handlers, make calls, and send
// notifications. Writes are serialized through a single lock so frames leave
// the process in submission order and never interleave.
package ipc

import (
	"context"
	"crypto/subtle"
	"encoding/binary"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net"
	"sync"
	"time"
)

// MaxFrameSize is the maximum size, in bytes, of a single control frame
// payload (the JSON body, excluding the 4-byte length prefix).
const MaxFrameSize = 16 << 20 // 16 MiB

// authDeadline bounds the handshake on each side so a stalled or hostile peer
// cannot pin a connection open forever.
const authDeadline = 5 * time.Second

// Wire modes and the success acknowledgement byte.
const (
	authControl byte = 1
	authData    byte = 2
	ackByte     byte = 0x01
)

// RPCError is the wire representation of a failed RPC invocation. Code uses
// PascalCase Errc strings (see the Errc* constants); anything else is mapped
// to ErrcInternal.
type RPCError struct {
	Code string `json:"code"`
	Msg  string `json:"msg"`
}

func (e *RPCError) Error() string {
	return fmt.Sprintf("rpc error: code=%s msg=%q", e.Code, e.Msg)
}

// Standard RPC error codes.
const (
	ErrcInternal         = "Internal"
	ErrcPermissionDenied = "PermissionDenied"
	ErrcMethodNotFound   = "MethodNotFound"
	ErrcInvalidParams    = "InvalidParams"
)

// rpcError converts err into a *RPCError, mapping generic errors to ErrcInternal.
func rpcError(err error) *RPCError {
	if err == nil {
		return nil
	}
	if re, ok := err.(*RPCError); ok {
		return re
	}
	return &RPCError{Code: ErrcInternal, Msg: err.Error()}
}

// frame is a single wire message.
type frame struct {
	ID     uint64          `json:"id,omitempty"`
	Method string          `json:"method,omitempty"`
	Params json.RawMessage `json:"params,omitempty"`
	Result json.RawMessage `json:"result,omitempty"`
	Error  *RPCError       `json:"error,omitempty"`
	Event  string          `json:"event,omitempty"`
	Data   json.RawMessage `json:"data,omitempty"`
}

type frameKind int

const (
	frameRequest frameKind = iota
	frameResponse
	frameNotify
)

func (f *frame) kind() frameKind {
	switch {
	case f.Event != "":
		return frameNotify
	case f.ID != 0 && f.Method != "":
		return frameRequest
	default:
		return frameResponse
	}
}

// writeFrame encodes v as a length-prefixed JSON frame.
func writeFrame(w io.Writer, v any) error {
	b, err := json.Marshal(v)
	if err != nil {
		return fmt.Errorf("ipc: encode frame: %w", err)
	}
	if len(b) > MaxFrameSize {
		return fmt.Errorf("ipc: frame payload %d bytes exceeds maximum %d", len(b), MaxFrameSize)
	}
	var hdr [4]byte
	binary.BigEndian.PutUint32(hdr[:], uint32(len(b)))
	if _, err := w.Write(hdr[:]); err != nil {
		return err
	}
	_, err = w.Write(b)
	return err
}

// readFrame reads one length-prefixed JSON frame.
func readFrame(r io.Reader) (frame, error) {
	var hdr [4]byte
	if _, err := io.ReadFull(r, hdr[:]); err != nil {
		return frame{}, err
	}
	n := binary.BigEndian.Uint32(hdr[:])
	if n > MaxFrameSize {
		return frame{}, fmt.Errorf("ipc: frame length %d exceeds maximum %d", n, MaxFrameSize)
	}
	b := make([]byte, n)
	if _, err := io.ReadFull(r, b); err != nil {
		return frame{}, err
	}
	var f frame
	if err := json.Unmarshal(b, &f); err != nil {
		return frame{}, fmt.Errorf("ipc: decode frame: %w", err)
	}
	return f, nil
}

// HandlerFunc handles one RPC request. A returned *RPCError is delivered as
// is; any other error is reported with code ErrcInternal.
type HandlerFunc func(ctx context.Context, params json.RawMessage) (any, error)

// Peer is one end of a control channel. It is used both by the server (after
// successful authentication) and by clients (via DialControl / NewPeer).
//
// RPC traffic only flows while its Run method is executing; handlers installed
// through Handle are dispatched by the Run reader loop.
type Peer struct {
	conn net.Conn

	// wmu serializes frames onto the wire, preserving submission order (FIFO)
	// and preventing frame interleaving between concurrent writers.
	wmu sync.Mutex

	seqMu sync.Mutex
	seq   uint64 // outgoing request id; independent per direction

	pmu     sync.Mutex
	pending map[uint64]chan frame

	hmu      sync.Mutex
	handlers map[string]HandlerFunc

	base       context.Context
	baseCancel context.CancelFunc

	closeOnce sync.Once
	doneCh    chan struct{}
	readErr   error
	runOnce   sync.Once
}

// NewPeer wraps conn in a Peer. The caller must run Run to process RPC
// traffic. This is the constructor used for testing and client connections.
func NewPeer(conn net.Conn) *Peer {
	base, cancel := context.WithCancel(context.Background())
	return &Peer{
		conn:       conn,
		pending:    make(map[uint64]chan frame),
		handlers:   make(map[string]HandlerFunc),
		base:       base,
		baseCancel: cancel,
		doneCh:     make(chan struct{}),
	}
}

// Handle registers a handler for method. A later Handle for the same method
// replaces the earlier one. Handlers run concurrently, each in its own
// goroutine; they may call Call and Notify on the same peer.
func (p *Peer) Handle(method string, h HandlerFunc) {
	p.hmu.Lock()
	defer p.hmu.Unlock()
	p.handlers[method] = h
}

// Call invokes method with params and blocks until the response arrives, ctx
// is canceled, or the peer closes. On an RPC error, it returns a *RPCError.
// If result is non-nil and the response carries a body, it is decoded into
// result (which must be a pointer).
func (p *Peer) Call(ctx context.Context, method string, params any, result any) error {
	b, err := json.Marshal(params)
	if err != nil {
		return fmt.Errorf("ipc: marshal params: %w", err)
	}
	if len(b) > MaxFrameSize {
		return fmt.Errorf("ipc: params exceed maximum frame size")
	}

	p.seqMu.Lock()
	p.seq++
	id := p.seq
	p.seqMu.Unlock()

	resp := make(chan frame, 1)
	p.pmu.Lock()
	select {
	case <-p.doneCh:
		p.pmu.Unlock()
		return errors.New("ipc: peer closed")
	default:
	}
	p.pending[id] = resp
	p.pmu.Unlock()

	if err := p.write(&frame{ID: id, Method: method, Params: b}); err != nil {
		p.removePending(id)
		return err
	}

	select {
	case <-ctx.Done():
		p.removePending(id)
		return fmt.Errorf("ipc: call %s: %w", method, ctx.Err())
	case <-p.doneCh:
		p.removePending(id)
		return errors.New("ipc: peer closed before response")
	case res := <-resp:
		p.removePending(id)
		if res.Error != nil {
			return res.Error
		}
		if result != nil && len(res.Result) > 0 && string(res.Result) != "null" {
			if err := json.Unmarshal(res.Result, result); err != nil {
				return fmt.Errorf("ipc: decode result of %s: %w", method, err)
			}
		}
		return nil
	}
}

// Notify sends a one-way notification to the peer. It never blocks on the
// peer's response to anything.
func (p *Peer) Notify(event string, data any) error {
	b, err := json.Marshal(data)
	if err != nil {
		return fmt.Errorf("ipc: marshal notification data: %w", err)
	}
	if len(b) > MaxFrameSize {
		return fmt.Errorf("ipc: notification data exceed maximum frame size")
	}
	return p.write(&frame{Event: event, Data: b})
}

// Done is closed when the peer has shut down, for any reason.
func (p *Peer) Done() <-chan struct{} {
	return p.doneCh
}

// Close shuts the peer down, closing the connection and waking all pending
// calls. It is safe to call multiple times and from any goroutine.
func (p *Peer) Close() error {
	p.terminate(nil)
	return nil
}

// Run starts processing RPC traffic on the peer and blocks until the peer
// shuts down (Close, a read/write failure, or ctx cancellation). It returns
// the error that ended the session: nil for a clean shutdown, otherwise the
// underlying transport/reason error.
func (p *Peer) Run(ctx context.Context) error {
	p.runOnce.Do(func() {
		go p.readLoop()
		go p.watchContext(ctx)
	})
	<-p.doneCh
	return p.readErr
}

// write serializes a frame onto the wire. The lock makes concurrent writes
// atomic and preserves FIFO order.
func (p *Peer) write(f *frame) error {
	p.wmu.Lock()
	defer p.wmu.Unlock()
	if err := writeFrame(p.conn, f); err != nil {
		p.terminate(err)
		return err
	}
	return nil
}

func (p *Peer) removePending(id uint64) {
	p.pmu.Lock()
	delete(p.pending, id)
	p.pmu.Unlock()
}

func (p *Peer) readLoop() {
	for {
		f, err := readFrame(p.conn)
		if err != nil {
			p.terminate(err)
			return
		}
		switch f.kind() {
		case frameRequest:
			go p.serveRequest(f)
		case frameResponse:
			p.pmu.Lock()
			ch, ok := p.pending[f.ID]
			p.pmu.Unlock()
			if ok {
				select {
				case ch <- f:
				case <-p.doneCh:
				}
			}
			// Responses for unknown ids are dropped.
		case frameNotify:
			// No consumer hooks exist in this layer; notifications are
			// acknowledged implicitly by being well-formed.
		}
	}
}

func (p *Peer) serveRequest(f frame) {
	p.hmu.Lock()
	h, ok := p.handlers[f.Method]
	p.hmu.Unlock()

	resp := frame{ID: f.ID}
	switch {
	case !ok:
		resp.Error = &RPCError{Code: ErrcMethodNotFound, Msg: fmt.Sprintf("no handler for method %q", f.Method)}
	default:
		if v, err := h(p.base, f.Params); err != nil {
			resp.Error = rpcError(err)
		} else if b, err := json.Marshal(v); err != nil {
			resp.Error = rpcError(fmt.Errorf("encode result: %w", err))
		} else {
			resp.Result = b
		}
	}
	if err := p.write(&resp); err != nil {
		p.terminate(err)
	}
}

func (p *Peer) watchContext(ctx context.Context) {
	select {
	case <-ctx.Done():
		p.Close()
	case <-p.doneCh:
	}
}

// terminate is the single shutdown path: it fires exactly once, records the
// ending error, and wakes every waiter.
func (p *Peer) terminate(err error) {
	p.closeOnce.Do(func() {
		if err == nil {
			err = errors.New("ipc: peer closed")
		}
		p.readErr = err
		close(p.doneCh)
		p.baseCancel()
		p.conn.Close()
	})
}

// Serve accepts connections on ln until the single control session ends or ctx
// is canceled. Each accepted connection is authenticated before any traffic
// flows (see the package docs). Exactly one control session may be active at a
// time; further control connections are closed even with a correct secret.
//
// onControl is called synchronously with the authenticated control Peer before
// the peer begins processing, so handlers installed there are guaranteed to be
// in place for every request. Serve stays alive only for that control session:
// when it ends (or ctx is canceled) Serve returns and closes ln.
func Serve(ctx context.Context, ln net.Listener, secret [32]byte, onControl func(*Peer), tokens *Tokens) error {
	if onControl == nil {
		onControl = func(*Peer) {}
	}
	s := &server{
		ctx:       ctx,
		ln:        ln,
		secret:    secret,
		onControl: onControl,
		tokens:    tokens,
		ctrlDone:  make(chan struct{}),
	}
	defer ln.Close()
	return s.run()
}

type server struct {
	ctx       context.Context
	ln        net.Listener
	secret    [32]byte
	onControl func(*Peer)
	tokens    *Tokens

	ctrlMu     sync.Mutex
	ctrlActive bool
	ctrlDone   chan struct{}
	ctrlOnce   sync.Once
}

func (s *server) run() error {
	// Shutdown must interrupt an idle Accept even before any control auth:
	// closing the listener is the only way to wake a blocked Accept, so watch
	// the terminal conditions here.
	go func() {
		select {
		case <-s.ctx.Done():
		case <-s.ctrlDone:
		}
		s.ln.Close()
	}()
	for {
		select {
		case <-s.ctx.Done():
			return s.ctx.Err()
		case <-s.ctrlDone:
			return nil
		default:
		}
		conn, err := s.ln.Accept()
		if err != nil {
			select {
			case <-s.ctx.Done():
				return s.ctx.Err()
			case <-s.ctrlDone:
				return nil
			default:
			}
			if ne, ok := err.(net.Error); ok && ne.Temporary() {
				continue
			}
			return err
		}
		go s.serveConn(conn)
	}
}

func (s *server) serveConn(conn net.Conn) {
	head, err := readAuthHeader(conn)
	if err != nil {
		conn.Close()
		return
	}
	switch head[0] {
	case authControl:
		if subtle.ConstantTimeCompare(head[1:], s.secret[:]) != 1 {
			conn.Close()
			return
		}
		s.ctrlMu.Lock()
		if s.ctrlActive {
			s.ctrlMu.Unlock()
			conn.Close()
			return
		}
		s.ctrlActive = true
		s.ctrlMu.Unlock()

		if err := ack(conn); err != nil {
			conn.Close()
			s.releaseCtrl()
			return
		}
		p := NewPeer(conn)
		s.onControl(p)
		p.Run(s.ctx)
		s.releaseCtrl()
		s.ctrlOnce.Do(func() {
			close(s.ctrlDone)
			// Unblock the accept loop: Serve's life is tied to the control
			// session, and closing the listener is how it notices the end.
			s.ln.Close()
		})
	case authData:
		if s.tokens != nil {
			s.tokens.acceptData(conn, head[1:])
		} else {
			conn.Close()
		}
	default:
		conn.Close()
	}
}

func (s *server) releaseCtrl() {
	s.ctrlMu.Lock()
	s.ctrlActive = false
	s.ctrlMu.Unlock()
}

// readAuthHeader reads the mode byte followed by exactly the 32-byte secret or
// 16-byte token, never more, so the following data is not swallowed. The read
// is bounded by authDeadline.
func readAuthHeader(conn net.Conn) ([]byte, error) {
	if err := conn.SetReadDeadline(time.Now().Add(authDeadline)); err != nil {
		return nil, err
	}
	defer conn.SetReadDeadline(time.Time{})
	var mode [1]byte
	if _, err := io.ReadFull(conn, mode[:]); err != nil {
		return nil, err
	}
	var n int
	switch mode[0] {
	case authControl:
		n = 32
	case authData:
		n = 16
	default:
		return nil, fmt.Errorf("ipc: unknown auth mode %d", mode[0])
	}
	rest := make([]byte, n)
	if _, err := io.ReadFull(conn, rest); err != nil {
		return nil, err
	}
	head := make([]byte, 0, 1+n)
	head = append(head, mode[0])
	head = append(head, rest...)
	return head, nil
}

// ack writes the single success byte, bounded by authDeadline.
func ack(conn net.Conn) error {
	if err := conn.SetWriteDeadline(time.Now().Add(authDeadline)); err != nil {
		return err
	}
	_, err := conn.Write([]byte{ackByte})
	conn.SetWriteDeadline(time.Time{})
	return err
}

// DialControl authenticates conn as the control channel using secret and
// returns a Peer ready for Run. Any failure closes conn.
func DialControl(conn net.Conn, secret [32]byte) (*Peer, error) {
	p, err := dialAuth(conn, authControl, secret[:])
	if err != nil {
		return nil, err
	}
	return p, nil
}

// DialData authenticates conn as a data stream identified by token. Any
// failure closes conn.
func DialData(conn net.Conn, token [16]byte) error {
	_, err := dialAuth(conn, authData, token[:])
	return err
}

func dialAuth(conn net.Conn, mode byte, key []byte) (*Peer, error) {
	buf := make([]byte, 0, 1+len(key))
	buf = append(buf, mode)
	buf = append(buf, key...)
	if err := conn.SetWriteDeadline(time.Now().Add(authDeadline)); err != nil {
		conn.Close()
		return nil, err
	}
	if _, err := conn.Write(buf); err != nil {
		conn.Close()
		return nil, err
	}
	if err := conn.SetReadDeadline(time.Now().Add(authDeadline)); err != nil {
		conn.Close()
		return nil, err
	}
	var ack [1]byte
	if _, err := io.ReadFull(conn, ack[:]); err != nil {
		conn.Close()
		return nil, err
	}
	conn.SetReadDeadline(time.Time{})
	if ack[0] != ackByte {
		conn.Close()
		return nil, fmt.Errorf("ipc: unexpected auth ack %d", ack[0])
	}
	if mode == authControl {
		return NewPeer(conn), nil
	}
	return nil, nil
}
