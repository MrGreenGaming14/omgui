package signer

import (
	"context"
	"crypto"
	"crypto/ed25519"
	"encoding/base64"
	"errors"
	"fmt"
	"io"
)

type Caller interface {
	Call(ctx context.Context, method string, params, result any) error
}

const signTlsVerifyMethod = "auth.sign_tls_verify"

type signTlsVerifyParams struct {
	TranscriptB64 string `json:"transcript_b64"`
}

type signTlsVerifyResult struct {
	SigB64 string `json:"sig_b64"`
}

type IpcSigner struct {
	ctx  context.Context
	pub  ed25519.PublicKey
	call Caller
}

func New(ctx context.Context, pub ed25519.PublicKey, caller Caller) *IpcSigner {
	if ctx == nil {
		ctx = context.Background()
	}
	return &IpcSigner{ctx: ctx, pub: pub, call: caller}
}

func (s *IpcSigner) Public() crypto.PublicKey {
	return s.pub
}

func (s *IpcSigner) Sign(_ io.Reader, digest []byte, opts crypto.SignerOpts) ([]byte, error) {
	if opts != nil && opts.HashFunc() != crypto.Hash(0) {
		return nil, errors.New("signer: only PureEd25519 signing is supported")
	}
	var res signTlsVerifyResult
	err := s.call.Call(s.ctx, signTlsVerifyMethod, signTlsVerifyParams{
		TranscriptB64: base64.StdEncoding.EncodeToString(digest),
	}, &res)
	if err != nil {
		return nil, fmt.Errorf("signer: %s: %w", signTlsVerifyMethod, err)
	}
	sig, err := base64.StdEncoding.DecodeString(res.SigB64)
	if err != nil {
		return nil, fmt.Errorf("signer: decoding sig_b64: %w", err)
	}
	if len(sig) != ed25519.SignatureSize {
		return nil, fmt.Errorf("signer: invalid signature length %d (want %d)", len(sig), ed25519.SignatureSize)
	}
	return sig, nil
}
