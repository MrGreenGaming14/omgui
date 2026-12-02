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

## Dependency audit

Relative to the `5fc79a5c` baseline, moving transport and remote SSH into netd removes 181 external package versions from `Cargo.lock`. The lockfile contains no iroh, noq, Rust mDNS, yamux, rcgen, wmi, russh, or ssh-key packages. Biscuit still depends on `ed25519-dalek 2.2.0`, tungstenite on `sha1 0.10.7`, and RFC 6979 signing on `hmac 0.12.1`.

CI builds the daemon with the `omgui_netd_test` tag to enable local mock SSH endpoints. Release archives use an untagged daemon alongside the app and sandbox stub.
