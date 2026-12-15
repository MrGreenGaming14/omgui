package p2p

import (
	"bytes"
	"crypto"
	"crypto/ed25519"
	"crypto/tls"
	"crypto/x509"
	"errors"
	"fmt"
)

func TLSConfig(pub ed25519.PublicKey, certDER []byte, signer crypto.Signer, alpns []string) (*tls.Config, error) {
	if signer == nil {
		return nil, errors.New("p2p: nil signer")
	}
	leaf, err := x509.ParseCertificate(certDER)
	if err != nil {
		return nil, fmt.Errorf("p2p: parse leaf certificate: %w", err)
	}
	leafPub, ok := leaf.PublicKey.(ed25519.PublicKey)
	if !ok {
		return nil, errors.New("p2p: leaf certificate must use an Ed25519 public key")
	}
	if pub != nil && !bytes.Equal(pub, leafPub) {
		return nil, errors.New("p2p: leaf certificate public key differs from provided key")
	}
	spub, ok := signer.Public().(ed25519.PublicKey)
	if !ok || !bytes.Equal(spub, leafPub) {
		return nil, errors.New("p2p: signer key does not match leaf certificate")
	}

	return &tls.Config{
		MinVersion: tls.VersionTLS13,
		Certificates: []tls.Certificate{{
			Certificate: [][]byte{certDER},
			PrivateKey:  signer,
		}},
		NextProtos: alpns,

		InsecureSkipVerify: true,
		ClientAuth:         tls.RequireAnyClientCert,
		VerifyPeerCertificate: func(rawCerts [][]byte, _ [][]*x509.Certificate) error {
			if len(rawCerts) != 1 {
				return fmt.Errorf("p2p: peer must present a single leaf certificate, got %d", len(rawCerts))
			}
			cert, err := x509.ParseCertificate(rawCerts[0])
			if err != nil {
				return fmt.Errorf("p2p: parse peer leaf: %w", err)
			}
			if _, ok := cert.PublicKey.(ed25519.PublicKey); !ok {
				return fmt.Errorf("p2p: peer leaf must use an Ed25519 public key")
			}
			return nil
		},
	}, nil
}
