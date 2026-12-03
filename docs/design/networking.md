# Networking

One iroh endpoint on 31415, with traffic split by ALPN (a protocol label picked when a connection opens). iroh requires an ALPN on every connection anyway.

```mermaid
flowchart LR
  A["Node A"] -->|"dial by public key"| D{"Direct path?"}
  D -->|yes| B["Node B :31415"]
  D -->|no| R["Relay"] --> B
  B --> G{"Grant valid?"}
  G -->|yes| S["Open ALPN<br/>control, session, surface"]
  G -->|no| X["Reject"]
```

| ALPN | Carries |
| --- | --- |
| `omp/control/1` | Discovery, presence, grants, revocations |
| `omp/session/1` | Prompts, responses, session updates, file transfers |
| `omp/surface/1` | Surface frames and input |

- The `/1` is the protocol version. A breaking change adds `omp/session/2` and nodes use the highest version they share
- QUIC over UDP is fine. It adds delivery guarantees, TLS 1.3, and checks against spoofed addresses and amplification on top of UDP
- The real UDP risk is networks that block it (campus, corporate, hotel). TCP on 31415 covers those
- If the control and session traffic ever need separate firewall rules or rate limits, `omp/session/1` moves to its own endpoint on 9265 (3.14159265)

## Live session projections

On `omp/session/1`, a subscriber can advertise `supports_continuations`. The owner can then send several projected patches for one source revision, each in its own Update frame. Every frame carries the same source sequence. The subscriber applies each patch in order and advances its drive base sequence when the final frame arrives. This lets a late Call acquire references from existing Jobs and Decisions, and lets the owner clear those references before removing the Call.

An owner serving a subscriber that omits this capability sends exactly one Update per source revision. Its seed and live updates omit the optional numeric `call` attribute on Jobs and Decisions. The records and their stable IDs still reach the subscriber under its view grants. A shell Job can still group by matching harness IDs, and a Decision can still show an ancestor Call's tool. Other Jobs appear independently and Decisions without an ancestor Call omit the tool label. Answers target the Decision's own ID and require a current drive grant.

## Grant evaluation limits

Production Biscuit rule evaluation uses 250 ms, 1,000 facts and 100 iterations. Scope extraction evaluates token rules under those same limits, then performs fixed single-predicate scans with unchanged trusted origins. It does not use Biscuit 6's cumulative query clock: scheduling delays between scans must not hide valid scopes. Upstream ignores scan-specific query limits; these scans stay linear rather than accepting arbitrary joins.

Only `omgui-trust`'s own unit-test target allows 10 seconds to tolerate slow CI scheduling. Normal library builds, the GUI and dependent crates' tests retain 250 ms; fact and iteration caps never change.
