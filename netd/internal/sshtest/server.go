// Package sshtest provides a loopback SSH and agent fixture for integration tests.
// It is linked only into test-tagged daemon builds.
package sshtest

import (
	"bytes"
	"context"
	"crypto/ed25519"
	"crypto/rand"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net"
	"os"
	"path/filepath"
	"strings"
	"time"

	"github.com/pkg/sftp"
	"golang.org/x/crypto/ssh"
	"golang.org/x/crypto/ssh/agent"
	"golang.org/x/crypto/ssh/knownhosts"
)

type startup struct {
	Port       int    `json:"port"`
	KnownLine  string `json:"known_line"`
	Authorized string `json:"authorized"`
	Agent      string `json:"agent"`
}

func Run(root, public string, inPlace bool) error {
	fx, err := Start(root, public, inPlace, nil)
	if err != nil {
		return err
	}
	defer fx.Close()
	if err := json.NewEncoder(os.Stdout).Encode(startup{
		Port: fx.Addr.Port, KnownLine: knownhosts.Line([]string{fx.Addr.String()}, fx.hostPub) + "\n",
		Authorized: strings.TrimSpace(string(ssh.MarshalAuthorizedKey(fx.allowed))), Agent: fx.Agent,
	}); err != nil {
		return err
	}
	_, err = io.Copy(io.Discard, os.Stdin)
	return err
}

// Fixture is a running loopback SSH and agent fixture.
type Fixture struct {
	Addr  *net.TCPAddr // TCP address of the SSH server.
	Agent string       // Platform-specific ssh-agent socket name.

	ln      net.Listener
	agent   net.Listener
	allowed ssh.PublicKey
	hostPub ssh.PublicKey
}

// Close stops the fixture, closing its listeners. Closing a unix listener
// unlinks its socket file.
func (fx *Fixture) Close() {
	_ = fx.ln.Close()
	if fx.agent != nil {
		_ = fx.agent.Close()
	}
}

// Start runs a loopback SSH, SFTP, and agent server rooted at root. If public
// is empty, a fresh client key is minted and exposed on a platform agent
// socket; otherwise public is an ssh authorized_keys line accepted for login.
// hostSigner provides the host key, or nil to mint a fresh one. Close the
// returned fixture when done.
func Start(root, public string, inPlace bool, hostSigner ssh.Signer) (*Fixture, error) {
	if hostSigner == nil {
		_, hostKey, err := ed25519.GenerateKey(rand.Reader)
		if err != nil {
			return nil, err
		}
		hostSigner, err = ssh.NewSignerFromKey(hostKey)
		if err != nil {
			return nil, err
		}
	}
	var allowed ssh.PublicKey
	var agentLn net.Listener
	var agentPath string
	if public == "" {
		_, key, err := ed25519.GenerateKey(rand.Reader)
		if err != nil {
			return nil, err
		}
		sign, err := ssh.NewSignerFromKey(key)
		if err != nil {
			return nil, err
		}
		allowed = sign.PublicKey()
		keyring := agent.NewKeyring()
		if err := keyring.Add(agent.AddedKey{PrivateKey: key}); err != nil {
			return nil, err
		}
		listener, name, err := listenAgent(root)
		if err != nil {
			return nil, err
		}
		agentLn, agentPath = listener, name
		go accept(listener, func(conn net.Conn) { _ = agent.ServeAgent(keyring, conn) })
	} else {
		var err error
		allowed, _, _, _, err = ssh.ParseAuthorizedKey([]byte(public))
		if err != nil {
			return nil, err
		}
	}
	ln, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		if agentLn != nil {
			_ = agentLn.Close()
		}
		return nil, err
	}
	config := &ssh.ServerConfig{PublicKeyCallback: func(meta ssh.ConnMetadata, key ssh.PublicKey) (*ssh.Permissions, error) {
		if meta.User() != "tester" || !bytes.Equal(allowed.Marshal(), key.Marshal()) {
			return nil, errors.New("unrecognized test user or public key")
		}
		return nil, nil
	}}
	config.AddHostKey(hostSigner)
	srv := &server{root: root, config: config, inPlace: inPlace}
	go accept(ln, srv.handle)
	addr := ln.Addr().(*net.TCPAddr)
	return &Fixture{Addr: addr, Agent: agentPath, ln: ln, agent: agentLn, allowed: allowed, hostPub: hostSigner.PublicKey()}, nil
}

func accept(ln net.Listener, handle func(net.Conn)) {
	for {
		conn, err := ln.Accept()
		if err != nil {
			return
		}
		go func() {
			defer conn.Close()
			handle(conn)
		}()
	}
}

type server struct {
	root    string
	config  *ssh.ServerConfig
	inPlace bool
}

func (s *server) log(format string, args ...any) {
	f, err := os.OpenFile(filepath.Join(s.root, ".ssh-test-log"), os.O_WRONLY|os.O_APPEND|os.O_CREATE, 0600)
	if err != nil {
		return
	}
	defer f.Close()
	_, _ = fmt.Fprintln(f, fmt.Sprintf(format, args...))
}

func (s *server) handle(wire net.Conn) {
	s.log("connect")
	conn, channels, requests, err := ssh.NewServerConn(wire, s.config)
	if err != nil {
		return
	}
	defer conn.Close()
	go ssh.DiscardRequests(requests)
	for ch := range channels {
		switch ch.ChannelType() {
		case "session":
			go s.session(ch)
		case "direct-tcpip":
			go s.forward(ch)
		default:
			_ = ch.Reject(ssh.UnknownChannelType, "fixture only supports sessions and local forwarding")
		}
	}
}

func (s *server) forward(ch ssh.NewChannel) {
	var dest struct {
		Host       string
		Port       uint32
		Origin     string
		OriginPort uint32
	}
	if err := ssh.Unmarshal(ch.ExtraData(), &dest); err != nil || dest.Host != "127.0.0.1" || dest.Port > 65535 {
		_ = ch.Reject(ssh.Prohibited, "fixture only forwards to 127.0.0.1")
		return
	}
	s.log("forward %d", dest.Port)
	ctx, cancel := context.WithTimeout(context.Background(), time.Second)
	defer cancel()
	tcp, err := (&net.Dialer{}).DialContext(ctx, "tcp", fmt.Sprintf("%s:%d", dest.Host, dest.Port))
	if err != nil {
		_ = ch.Reject(ssh.ConnectionFailed, err.Error())
		return
	}
	defer tcp.Close()
	conn, requests, err := ch.Accept()
	if err != nil {
		return
	}
	defer conn.Close()
	go ssh.DiscardRequests(requests)
	go func() { _, _ = io.Copy(tcp, conn); _ = tcp.Close() }()
	_, _ = io.Copy(conn, tcp)
}

func (s *server) session(ch ssh.NewChannel) {
	channel, requests, err := ch.Accept()
	if err != nil {
		return
	}
	defer channel.Close()
	for req := range requests {
		switch req.Type {
		case "exec":
			var msg struct{ Command string }
			if ssh.Unmarshal(req.Payload, &msg) != nil {
				_ = req.Reply(false, nil)
				continue
			}
			s.log("exec %s", msg.Command)
			_ = req.Reply(true, nil)
			if s.command(channel, msg.Command) {
				return
			}
		case "signal":
			var msg struct{ Signal string }
			if ssh.Unmarshal(req.Payload, &msg) == nil {
				s.log("signal %s", msg.Signal)
			}
		case "subsystem":
			var msg struct{ Name string }
			if ssh.Unmarshal(req.Payload, &msg) != nil || msg.Name != "sftp" {
				_ = req.Reply(false, nil)
				continue
			}
			_ = req.Reply(true, nil)
			files := sftpFiles{root: s.root, inPlace: s.inPlace}
			server := sftp.NewRequestServer(channel, sftp.Handlers{FileGet: files, FilePut: files, FileCmd: files, FileList: files})
			defer server.Close()
			_ = server.Serve()
			return
		case "pty-req":
			var msg struct {
				Term                      string
				Cols, Rows, Width, Height uint32
				Modes                     string
			}
			ok := ssh.Unmarshal(req.Payload, &msg) == nil && msg.Term == "xterm-256color"
			if ok {
				s.log("pty %d %d", msg.Cols, msg.Rows)
			}
			_ = req.Reply(ok, nil)
		case "window-change":
			var msg struct{ Cols, Rows, Width, Height uint32 }
			if ssh.Unmarshal(req.Payload, &msg) == nil {
				s.log("resize %d %d", msg.Cols, msg.Rows)
			}
		case "shell":
			_ = req.Reply(true, nil)
			go func() {
				defer channel.Close()
				_, _ = channel.Write([]byte("ready"))
				buf := make([]byte, 4)
				if _, err := io.ReadFull(channel, buf); err != nil {
					return
				}
				_, _ = channel.Write(buf)
				exit(channel, 7)
			}()
		default:
			_ = req.Reply(false, nil)
		}
	}
}

func exit(ch ssh.Channel, status uint32) {
	_, _ = ch.SendRequest("exit-status", false, ssh.Marshal(struct{ Status uint32 }{status}))
}

func (s *server) command(ch ssh.Channel, cmd string) bool {
	name, arg, _ := strings.Cut(cmd, " ")
	code := uint32(0)
	switch name {
	case "hang":
		return false
	case "echo":
		_, _ = io.WriteString(ch, arg+"\n")
	case "fail":
		_, _ = io.WriteString(ch.Stderr(), "boom\n")
		code = 3
	case "large":
		_, _ = io.WriteString(ch, strings.Repeat("a", 256<<10|17))
		_, _ = io.WriteString(ch.Stderr(), strings.Repeat("b", 256<<10|11))
	default:
		_, _ = fmt.Fprintf(ch, "ran: %s\n", cmd)
	}
	exit(ch, code)
	return true
}
