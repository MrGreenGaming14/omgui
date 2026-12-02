// Package signer provides a crypto.Signer backed by the netd control
// channel. Signing is delegated to the Rust omgui-net peer over the
// auth.sign_tls_verify RPC, so the master Ed25519 seed never enters Go
// memory; the daemon holds only the public key.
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

// Caller invokes a named daemon RPC. Implementations marshal params to JSON,
// send the request over the control channel, and unmarshal the JSON response
// into result.
type Caller interface {
	Call(ctx context.Context, method string, params, result any) error
}

// signTlsVerifyMethod is the RPC method that signs a TLS 1.3 CertificateVerify
// transcript with the node's Ed25519 identity.
const signTlsVerifyMethod = "auth.sign_tls_verify"

// signTlsVerifyParams is the request body of auth.sign_tls_verify.
type signTlsVerifyParams struct {
	// TranscriptB64 is the RFC 8446 §4.4.3 signed message — 64 space bytes,
	// the context string ("TLS 1.3, server/client CertificateVerify\0"), and
	// the handshake transcript hash — standard base64 encoded.
	TranscriptB64 string `json:"transcript_b64"`
}

// signTlsVerifyResult is the response body of auth.sign_tls_verify.
type signTlsVerifyResult struct {
	// SigB64 is the 64-byte Ed25519 signature, standard base64 encoded.
	SigB64 string `json:"sig_b64"`
}

// IpcSigner implements crypto.Signer by delegating signatures to the Rust
// node identity over the daemon control channel. It never holds private key
// material.
type IpcSigner struct {
	ctx  context.Context
	pub  ed25519.PublicKey
	call Caller
}

// New returns an IpcSigner that signs with the Ed25519 key corresponding to
// pub, via caller. ctx is the base context for RPC calls made while signing.
func New(ctx context.Context, pub ed25519.PublicKey, caller Caller) *IpcSigner {
	if ctx == nil {
		ctx = context.Background()
	}
	return &IpcSigner{ctx: ctx, pub: pub, call: caller}
}

// Public returns the Ed25519 public key.
func (s *IpcSigner) Public() crypto.PublicKey {
	return s.pub
}

// Sign signs digest with the node's Ed25519 private key. Only PureEd25519 is
// supported: opts must be nil or have HashFunc() == crypto.Hash(0). digest is
// the RFC 8446 §4.4.3 CertificateVerify signed message, which the Rust peer
// validates for domain separation before signing.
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
