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

const MaxFrameSize = 16 << 20

const authDeadline = 5 * time.Second

const (
	authControl byte = 1
	authData    byte = 2
	ackByte     byte = 0x01
)

type RPCError struct {
	Code string `json:"code"`
	Msg  string `json:"msg"`
}

func (e *RPCError) Error() string {
	return fmt.Sprintf("rpc error: code=%s msg=%q", e.Code, e.Msg)
}

const (
	ErrcInternal         = "Internal"
	ErrcPermissionDenied = "PermissionDenied"
	ErrcMethodNotFound   = "MethodNotFound"
	ErrcInvalidParams    = "InvalidParams"
)

func rpcError(err error) *RPCError {
	if err == nil {
		return nil
	}
	if re, ok := err.(*RPCError); ok {
		return re
	}
	return &RPCError{Code: ErrcInternal, Msg: err.Error()}
}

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

type HandlerFunc func(ctx context.Context, params json.RawMessage) (any, error)

type Peer struct {
	conn net.Conn

	wmu sync.Mutex

	seqMu sync.Mutex
	seq   uint64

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

func (p *Peer) Handle(method string, h HandlerFunc) {
	p.hmu.Lock()
	defer p.hmu.Unlock()
	p.handlers[method] = h
}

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

func (p *Peer) Done() <-chan struct{} {
	return p.doneCh
}

func (p *Peer) Close() error {
	p.terminate(nil)
	return nil
}

func (p *Peer) Run(ctx context.Context) error {
	p.runOnce.Do(func() {
		go p.readLoop()
		go p.watchContext(ctx)
	})
	<-p.doneCh
	return p.readErr
}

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

		case frameNotify:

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

func ack(conn net.Conn) error {
	if err := conn.SetWriteDeadline(time.Now().Add(authDeadline)); err != nil {
		return err
	}
	_, err := conn.Write([]byte{ackByte})
	conn.SetWriteDeadline(time.Time{})
	return err
}

func DialControl(conn net.Conn, secret [32]byte) (*Peer, error) {
	p, err := dialAuth(conn, authControl, secret[:])
	if err != nil {
		return nil, err
	}
	return p, nil
}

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
