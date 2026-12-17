//go:build omgui_netd_test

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

	"github.com/Security-Society-at-LSU/omgui/netd/internal/ipc"
	"github.com/Security-Society-at-LSU/omgui/netd/internal/signer"
	"github.com/Security-Society-at-LSU/omgui/netd/internal/sshtest"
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
			compatMu.Lock()
			defer compatMu.Unlock()
			type rev1Request struct {
				Op       string `json:"op"`
				Revision string `json:"revision"`
				Value    string `json:"value"`
			}
			var req rev1Request
			var note string
			var err error
			if compatRevision == "rev2" {
				var extended struct {
					rev1Request
					Note string `json:"note"`
				}
				err = json.Unmarshal(params, &extended)
				req, note = extended.rev1Request, extended.Note
			} else {
				err = json.Unmarshal(params, &req)
			}
			if err != nil {
				return nil, &ipc.RPCError{Code: "InvalidArgument", Msg: err.Error()}
			}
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
					compatNote = note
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
