# Architecture

How the design in [`docs/design`](design/README.md) maps onto this repository. The design docs say what the app does. This file says where the code lives and which rules every crate follows.

## Workspace

The Electron desktop lives in `desktop/`. The Cargo workspace under `crates/` supplies the headless app, native bridge and services. The Go network companion lives in `netd/`.

![Desktop and service boundaries](diagrams/omgui-architecture.svg)

### Contracts

The session schema and shared harness, account and tool types are independent of the renderer.

| Crate | Holds |
| --- | --- |
| `omgui-core` | Session DOM, element schema, patches, XML debug export and rewind |
| `omgui-contracts-base`, `omgui-contracts-account`, `omgui-contracts-harness` | Shared tool, account and harness interfaces |

### Libraries

| Crate | Area | Holds |
| --- | --- | --- |
| `omgui-bus` | core | Session writer, patch feeds, append-only journal, replay, snapshots and forks |
| `omgui-settings` | settings | The settings hub: every app and harness setting in one place. `app` is the central config (schema with version, `ConfigStore`, theme reference); `models` holds the model settings and the omp `config.yml`/`models.yml` editors on a comment-preserving YAML editor, the omp agent definition files (`models::agents`: read, validate, write, enable/disable and delete), the workflows (`models::workflows`: `modelRoles` plus their `RULES.md` sections, marker-delimited or hand-written, saved only against the snapshot they were loaded from), the model selector grammar, the omp RPC types, the sign in rows and the descriptions of stored sign ins (`login::Credential`, never the credential), the shared settings error type and the ports the omp side implements: the omp RPC (`rpc::OmpRpc`, including `get_logout_accounts` and `logout`), provider logins (`login::OmpProviderAccount`), the agent directory (`files::OmpFilesResolver`) and validation (`error::SettingsValidator`); `projects` holds the project settings, digest and overview types; `updates` holds the updater's release, gate, hold and peer status types. Depends only on `omgui-util`, `omgui-core` and `omgui-contracts`. Claude JSON edits normalize whitespace while preserving key order; omp YAML edits retain untouched comments |
| `omgui-util` | core | Domain-free helpers: poison-tolerant locks, atomic files, executables (`write_executable`, `retry_busy`, `which` with `PATHEXT` matching on Windows, `resolve`, `command` for a resolved program without a console window, `probe_cli`, captured `output`), the real home directory and `canonicalize` without Windows verbatim prefixes, time, text, `Registry`, `str_enum!` |
| `omgui-harness` | adapters | Harness implementations, accounts, launch configuration and native session discovery |
| `omgui-session` | sessions | Journal-backed session library, plan gate and turn hooks |
| `omgui-app` | sessions | Headless application logic: session lifecycle, delegation, decisions, branching, rewind and activity |
| `omgui-jam` | jams | Shared board per root session, saved agent graphs and the pure scheduler that runs them; `omgui-app` drives the runtime |
| `omgui-mcp` | tools | rmcp client, server registry, config import |
| `omgui-remote` | tools | `remote` MCP server: `remote_bash`, `remote_file` over SSH through `omgui-net` and the Go `omgui-netd` daemon |
| `omgui-surfaces` | surfaces | Browser, document and remote surfaces |
| `omgui-tile-api` | tiles | Frozen, versioned contract, validation and Rhai binding for scripted tiles |
| `omgui-button-script` | tools | Compiler and shell runner for profile button steps and Rhai scripts |
| `omgui-models` | models | Model catalogs, provider sign-in and settings |
| `omgui-projects` | projects | Digests, context ranking, `project_search`, `project_read` and project settings |
| `omgui-project-files` | projects | Files tile browsing, previews and search confined to the project folder; on macOS the `omgui-files` helper serves each request inside a Seatbelt sandbox |
| `omgui-trust` | p2p | One ed25519 node key (`PublicKey` converts to Biscuit and bus keys) behind the `KeyStore` port (OS keychain, with a private key file fallback: `0600` on Unix, a protected current-user DACL on Windows); Biscuit grants whose scope kinds (sessions, prompts, projects, future sessions, SSH hosts, surfaces, sandbox, folders) come from one `KINDS` table; renewal, narrowing |
| `omgui-net`, `omgui-p2p` | p2p | Network companion integration, discovery, grants and peer sharing. `omgui-net` is the supervised client of the Go `omgui-netd` daemon over IPC; netd runs the QUIC/TCP transport (TLS 1.3, self-signed Ed25519 certificates) and mDNS/Tailscale discovery. Rust keeps the signing key — it signs handshakes over the control channel, so the seed never enters Go — and authorizes peers. |
| `omgui-sandbox`, `omgui-sandbox-stub` | sandbox | `sandbox_task`, providers, exec stub |
| `omgui-updater` | updater | Release feeds, staging, gate checks against the installed omp, swap and rollback; `Updater` service for the Updates screen. Its status types live in `omgui_settings::updates` |
| `omgui-ci-features` | CI | Workspace feature union (hakari) selected only for scoped CI tests; not part of the product |

### Desktop and native boundary

| Location | Responsibility |
| --- | --- |
| `desktop/renderer` | React and TypeScript workspace, tiles, transcript, composer and settings screens |
| `desktop/shared` | Contracts shared by the renderer and host |
| `desktop/host/preload.ts` | Exposes the desktop bridge to the renderer |
| `desktop/host` | Electron main process, IPC handling, window lifecycle and native calls |
| `omgui-app-node` | Node-API bindings and desktop-specific native operations over the headless services |
| `omgui-theme` | Theme catalog, file operations, token resolution, style recipes and versioned snapshots |

Renderer actions go through preload and the host, not directly to Node or Rust. Keep privileged operations in the host or native layer. The renderer displays the resulting snapshots and events; it does not open the session journal or launch harness processes. Session policy belongs in `omgui-app` so it can run without Electron.

The host supplies the system appearance to `ThemeService`. A read returns a schema-versioned snapshot, or no update when the caller already has that revision. The renderer applies the resolved tokens and recipes; the host applies window effects. Keep file parsing, inheritance and edits in `omgui-theme`, not in a second TypeScript theme resolver.

## Dependency rules

- Rust services must work without a window, browser or Node runtime. Keep Node-API bindings in `omgui-app-node`.
- Keep the theme model independent of renderer widgets and platform window handles.
- Declare dependencies and features in Cargo manifests. Inspect a package's direct dependencies with `cargo tree -e normal --depth 1 -p <crate>`.
- Preserve the exact bytes of recorded inputs and sidecars under `omgui-harness/fixtures` for native import and export.

### Settings hub

`omgui-settings` owns the shared settings types. `omgui-models`, `omgui-projects` and `omgui-updater` use them in their services. The settings screens read and edit settings through the desktop bridge.

`models::workflows` writes app-managed rules between workflow markers. Description, agent routing notes, ordered steps and named Markdown blocks have explicit field boundaries so they can be read back without mistaking headings in user text for fields. A marked section that cannot be read back losslessly opens as raw Markdown with an outside-edit notice. Copying creates a new draft: managed fields stay structured, raw or hand-written Markdown goes into Notes, and the source stays untouched.

## Sessions

- A session changes only through patches. Whoever wants a change hands a `Draft` to the session's `PatchSink`, which assigns the sequence number, timestamp and (for inserts) the node id, applies it, journals it and publishes it
- Sequence numbers start at 1 with no gaps. A fork's journal continues the numbering of its source
- Node ids only go up. An id is never used twice in a session, even after its node is removed
- The root `<session>` is inserted under `NodeId::DOCUMENT`
- Data with no place in the schema goes into an `x-` attribute or an `<ext>` child, never into a new attribute name. Promoting it to the schema is a schema version bump

### DOM conventions for adapters

Every adapter writes the same shapes, so the UI, projects and peers never look at the harness.

| Event | Patches |
| --- | --- |
| Session starts | Insert `<session id harness node created schema cwd project model>` |
| Prompt sent | Insert `<turn status="running" started>` under the session, then `<message role="user" status="done" by>` with the text |
| Assistant text starts | Insert `<message role="assistant" status="streaming" model>` under the turn |
| Token | `append` to the message |
| Thinking | Same as text with `kind="thinking"` |
| Assistant text ends | `set status="done"` |
| Tool call starts | Insert `<call tool call_id status="running" title started>` under the turn with an `<input>` child holding the JSON arguments. Arguments that stream are appended |
| Tool call ends | Insert `<result is_error>` with the output, `<usage>` when known, `set status` to `done` or `error`, `set ended` |
| Harness needs input | Insert `<decision kind status="waiting" request_id …>` under the call it is about (or the turn), `set` the turn `status="waiting"` |
| Decision answered | `set answer`, `by`, `reason`, `status="answered"`, `ended` on the decision, `set` the turn `status="running"` |
| Subagent or background shell | Insert `<job kind status="running" …>`. Output is appended. A subagent's own conversation is a child session linked by `session` |
| Plan items | `<todo state>` under the session. State changes are `set` patches |
| Model or mode changes | `set model`, `model_role`, `effort`, `mode` on the session |
| Harness compacts | Insert `<compaction covers>` under the session with the summary. Covered turns stay in the DOM |
| Turn ends | `set` the turn `status` to `done`, `error` or `cancelled`, `set ended`, insert `<usage>` when known |
| Interrupt | Streaming messages, running calls and waiting decisions become `cancelled`, then the turn does |
| Anything else | `<ext harness type>` with the raw data as text |

OMP progress updates use the subagent's lifecycle ID to append to its job, not a standalone transcript row. Unmatched updates are ignored; legacy OMP `subagent_progress` extension nodes stay in the journal but are not rendered.

Decision answers use the constants in `omgui_core::answer` (`allow_once`, `allow_session`, `deny`, `approve`, `edit`, `reject`). Approval decisions that accept session grants advertise canonical `omgui_core::answer::ALLOW_SESSION` (`allow_session`) in `options` (e.g. `['allow_once', 'allow_session', 'deny']`); approval cards show "Allow for this session" only when `options` includes `allow_session`, and unattended policies or decision defaults of `allow_session` fall back to `allow_once` when it is absent. Question answers are the picked option labels or the typed text. Form answers are one JSON object.

Imports produce the same shapes with `commit_at` and the original timestamps. Native ids go into `id`, `call_id`, `request_id` and `native_id`. Whatever the mapping doesn't cover is kept in `<ext>` so the export reproduces the native file.

## Testing boundaries

- Exercise session and theme logic in their Rust crates without launching Electron. Use host and renderer tests for the desktop bridge and presentation, and the smoke scripts in `desktop/` for end-to-end behavior.
- Sandbox integration tests build the real `omgui-sandbox-stub` and obtain its executable path from Cargo's JSON artifact output, independent of the compiler's test-artifact directory layout.

## Protocols and versions

| Name | Value | Owner |
| --- | --- | --- |
| Element schema | `omgui_core::SCHEMA_VERSION` (1) | `omgui-core` |
| Desktop theme snapshot | `schemaVersion` (1) | `omgui-theme` |
| Control ALPN | `omp/control/1` | `omgui-net` |
| Session ALPN | `omp/session/1` | `omgui-p2p` |
| Surface ALPN | `omp/surface/1` | `omgui-surfaces` |
| Port | 31415, QUIC over UDP and TCP fallback | `omgui-net` |

The desktop bridge exchanges structured data, separate from the protobuf formats used for peer traffic and journals.

## Local data

SQLite through `rusqlite` with the bundled library. Each crate owns its tables and creates them itself. No crate reads another crate's tables.

## Secrets

- The node's private key lives in the OS keychain when usable; the private file fallback is under the app data directory
- SSH private keys are never read. Authentication goes through `ssh-agent` (the OpenSSH agent pipe by default on Windows)
- Provider credentials stay in each harness's own store. The app never sees them
