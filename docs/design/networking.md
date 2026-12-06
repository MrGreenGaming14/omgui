# Networking

> **Implementation status.** This document describes the shipped transport: the app starts the Go `omgui-netd` companion process and supervises it over authenticated local IPC. Earlier proposals referenced an in-process iroh endpoint; the current implementation does not use iroh (see the dependency audit below).

Permissions for peer actions, grants, and revocations are covered in the [permissions guide](../permissions.md).

`omgui-trust` retains the node signing key. The daemon uses a `crypto.Signer` backed by IPC for TLS 1.3 CertificateVerify and receives the public certificate. Authorization for peer actions remains in Rust.

Tailscale mode defaults to `off`, which leaves account-free LAN connections available. `system` discovers peers on an existing OS Tailscale instance. `builtin` starts the app-managed Tailscale node on demand. Switching back to `off` stops the embedded node.

| ALPN | Carries |
| --- | --- |
| `omp/control/1` | Discovery, presence, grants, revocations |
| `omp/session/1` | Prompts, responses, session updates, file transfers |
| `omp/surface/1` | Surface frames and input |

A breaking protocol change adds a new version such as `omp/session/2`.

## Live session projections

On `omp/session/1`, a subscriber can advertise `supports_continuations`. The owner can then send several projected patches for one source revision, each in its own Update frame. Every frame carries the same source sequence. The subscriber applies each patch in order and advances its drive base sequence when the final frame arrives. This lets a late Call acquire references from existing Jobs and Decisions, and lets the owner clear those references before removing the Call.

An owner serving a subscriber that omits this capability sends exactly one Update per source revision. Its seed and live updates omit the optional numeric `call` attribute on Jobs and Decisions. The records and their stable IDs still reach the subscriber under its view grants. A shell Job can still group by matching harness IDs, and a Decision can still show an ancestor Call's tool. Other Jobs appear independently and Decisions without an ancestor Call omit the tool label. Answers target the Decision's own ID and require a current drive grant.

## Dependency audit

The original migration of transport and remote SSH to netd removed 181 external package versions from `Cargo.lock` relative to the `5fc79a5c` baseline. The lockfile contains no iroh, noq, Rust mDNS, yamux, rcgen, wmi, russh, or ssh-key packages. Biscuit still depends on `ed25519-dalek 2.2.0`, tungstenite on `sha1 0.10.7`, and RFC 6979 signing on `hmac 0.12.1`.

CI builds the daemon with the `omgui_netd_test` tag to enable local mock SSH endpoints. Release archives use an untagged daemon alongside the app and sandbox stub.
