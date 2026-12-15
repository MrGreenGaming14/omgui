//go:build omgui_netd_test

// Test-only control routes compiled into omgui-netd when the
// omgui_netd_test build tag is set. Production builds omit this file.
package main

import (
	"context"
	"encoding/base64"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net"
	"sync"

	"github.com/MrGreenGaming14/omp-gui/netd/internal/ipc"
	"github.com/MrGreenGaming14/omp-gui/netd/internal/signer"
	"github.com/MrGreenGaming14/omp-gui/netd/internal/sshtest"
)

func init() {
	extraCommand = func(args []string) (bool, error) {
		if len(args) == 0 || args[0] != "test-ssh" {
			return false, nil
		}
		if len(args) != 4 {
			return true, errors.New("test-ssh requires root, authorized key and write mode")
		}
		return true, sshtest.Run(args[1], args[2], args[3] == "in_place")
	}

	extraControl = append(extraControl, func(p *ipc.Peer, tokens *ipc.Tokens) {
		// test.sign {payload_b64} signs the base64-encoded transcript through
		// the Rust node identity and returns {sig_b64}; the Rust-side rejection
		// (e.g. a grant-proof payload) propagates unchanged as a *RPCError.
		p.Handle("test.sign", func(ctx context.Context, params json.RawMessage) (any, error) {
			var req struct {
				PayloadB64 string `json:"payload_b64"`
			}
			if err := json.Unmarshal(params, &req); err != nil {
				return nil, err
			}
			digest, err := base64.StdEncoding.DecodeString(req.PayloadB64)
			if err != nil {
				return nil, fmt.Errorf("test.sign: decode payload_b64: %w", err)
			}
			sig, err := signer.New(ctx, nil, p).Sign(nil, digest, nil)
			if err != nil {
				var rpcErr *ipc.RPCError
				if errors.As(err, &rpcErr) {
					return nil, rpcErr
				}
				return nil, err
			}
			return map[string]any{"sig_b64": base64.StdEncoding.EncodeToString(sig)}, nil
		})

		// test.echo_stream {} registers a data token and replies {stream_token};
		// the connecting data stream is echoed byte-for-byte until EOF, then
		// half-closed.
		p.Handle("test.echo_stream", func(ctx context.Context, params json.RawMessage) (any, error) {
			token, connCh, err := tokens.Register(ctx)
			if err != nil {
				return nil, err
			}
			go func() {
				select {
				case <-ctx.Done():
				case conn := <-connCh:
					if conn != nil {
						echoStream(conn)
					}
				}
			}()
			return map[string]any{"stream_token": hex.EncodeToString(token[:])}, nil
		})

		var compatMu sync.Mutex
		compatRevision, compatValue, compatNote := "rev2", "", ""
		var compatSeq uint64
		p.Handle("test.compat", func(_ context.Context, params json.RawMessage) (any, error) {
			var req struct {
				Op       string `json:"op"`
				Revision string `json:"revision"`
				Value    string `json:"value"`
				Note     string `json:"note"`
			}
			if err := json.Unmarshal(params, &req); err != nil {
				return nil, &ipc.RPCError{Code: "InvalidArgument", Msg: err.Error()}
			}
			compatMu.Lock()
			defer compatMu.Unlock()
			switch req.Op {
			case "set_revision":
				if req.Revision != "rev1" && req.Revision != "rev2" {
					return nil, &ipc.RPCError{Code: "InvalidArgument", Msg: "unknown revision"}
				}
				compatRevision = req.Revision
			case "status":
			case "record":
				if req.Value == "" {
					return nil, &ipc.RPCError{Code: "InvalidArgument", Msg: "value required"}
				}
				compatSeq++
				compatValue = req.Value
				if compatRevision == "rev2" {
					compatNote = req.Note
				}
			case "v2_only":
				if compatRevision != "rev2" {
					return nil, &ipc.RPCError{Code: "Unsupported", Msg: "v2_only requires rev2"}
				}
				compatSeq++
				compatValue = "v2:" + req.Value
			case "unsupported":
				return nil, &ipc.RPCError{Code: "Unsupported", Msg: "unsupported operation"}
			default:
				return nil, &ipc.RPCError{Code: "InvalidArgument", Msg: "unknown op"}
			}
			resp := map[string]any{
				"revision": compatRevision,
				"seq":      compatSeq,
				"value":    compatValue,
			}
			if compatRevision == "rev2" {
				resp["note"] = compatNote
			}
			return resp, nil
		})
	})
}

// echoStream copies every byte read from conn back onto conn until EOF, then
// half-closes the write side and exits.
func echoStream(conn net.Conn) {
	defer conn.Close()
	buf := make([]byte, 64*1024)
	for {
		n, err := conn.Read(buf)
		if n > 0 {
			if _, werr := conn.Write(buf[:n]); werr != nil {
				return
			}
		}
		if err != nil {
			if err == io.EOF {
				if cw, ok := conn.(interface{ CloseWrite() error }); ok {
					_ = cw.CloseWrite()
				}
			}
			return
		}
	}
}
