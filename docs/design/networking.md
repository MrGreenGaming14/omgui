# Networking

The app starts `omgui-netd` as a companion process. The Rust `omgui-net` supervisor establishes authenticated local IPC. Peer transport uses QUIC over UDP and TLS 1.3 with yamux over TCP when QUIC cannot connect. Both transports use the same peer identity and protocol roles, normally on port 31415. LAN discovery uses mDNS.

`omgui-trust` retains the node signing key. The daemon uses a `crypto.Signer` backed by IPC for TLS 1.3 CertificateVerify and receives the public certificate. Authorization for peer actions remains in Rust.

Tailscale mode defaults to `off`, which leaves account-free LAN connections available. `system` discovers peers on an existing OS Tailscale instance. `builtin` starts the app-managed Tailscale node on demand and supports a Headscale control URL. Switching back to `off` stops the embedded node.

| ALPN | Carries |
| --- | --- |
| `omp/control/1` | Discovery, presence, grants, revocations |
| `omp/session/1` | Prompts, responses, session updates, file transfers |
| `omp/surface/1` | Surface frames and input |

A breaking protocol change adds a new version such as `omp/session/2`.
