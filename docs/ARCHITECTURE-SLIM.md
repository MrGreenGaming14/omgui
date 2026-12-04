# ARCHITECTURE-SLIM: the target shape of `crates/` (branch `rust-slim`)

This supersedes the abstraction design in `docs/REFACTOR.md` (ports, adapters, registries, `AreaDyn`,
`ThemeLoader`). REFACTOR.md's **user decisions** (its last section) still hold. Its cluster findings
(`docs/refactor-cluster-plans.json`) are hints, not instructions; many are already done.

The philosophy comes from the C++ slim port (`git show origin/cpp-refactor:docs/cpp-port/ARCHITECTURE-SLIM.md`):
fewer layers, one pattern per concern, concrete types, data tables. Its code is **not** a reference; `main`'s
Rust code is.

## 1. Constraints

- **Size.** `find crates -name '*.rs' | xargs cat | wc -l` ≤ **68,000**, tests included (baseline 111,869).
  Per-crate budgets are in `scripts/budgets.txt`; check with `scripts/budget.sh`.
- **No feature loss.** Every user-visible feature and every harness survives. "Smaller" means fewer layers,
  not fewer features. Platform `cfg` branches (Windows/macOS/Linux) are kept and move with their code.
- **User data stays readable.** Journals, `config.toml`, omp YAML files, grant tokens and the peer/audit
  databases written by `main` must still load. Wire formats between peers stay compatible.
- **Goldens are not a constraint.** Golden/fixture/replay tests may be rewritten, shrunk or deleted. Never add new goldens.
- **User decisions kept** (REFACTOR.md §User decisions): network video behind the off-by-default `remote-video`
  feature; omp2 kept; `ssh -G`; jsonedit gone; `Relay::Default → Off` unchanged with its `TODO(relay)`;
  Firecracker/QEMU/ovnfs behind the off-by-default `vm` feature.

## 2. Principles

1. **One pattern per concern** (§3). A second way of doing the same thing is a defect: delete it.
2. **Concrete types by default.** A trait exists only with **two or more production implementations**, or at a
   process/plugin boundary. Test doubles do not count. A trait with one impl becomes that struct; `Arc<dyn X>`
   with one impl becomes `Arc<X>`. `async_trait` goes with the trait. Exceptions: `FeatureMsg`, and a feature's
   `StateAccess` accessor trait on `App` (Rust's only way to add methods to a type from another crate).
3. **Data tables over hierarchies.** Harnesses, commands, settings fields, sandbox providers, p2p protocols,
   updater gates, theme roles: each kind is one `static` table of rows (`&'static [Row]` + `fn find(id)`),
   not a registry of trait objects or a factory trait.
4. **Small public surface.** One or two public modules per crate, split by feature, not by layer. Everything
   else `pub(crate)` or private. Re-export shims, aliases and forwarding modules are deleted.
5. **The GUI calls libs directly.** No view-model crate (`omgui-view` dies), no intent/message ladders between
   features of the same binary. Feature messages travel type-erased (`Message::Feature`) only so the GUI can be
   split into crates (§4.1); each still routes straight to its own feature's `update`.
6. **Delete on the way.** When an API moves, every caller migrates in the same phase. No compatibility shims,
   no deprecated aliases, no `TODO` left behind (except `TODO(relay)`).
7. **Comments.** One line per public item at most; no module essays, no per-variant docs restating the name.

## 3. One pattern per concern

| Concern | The pattern |
|---|---|
| Errors | `omgui_util::error::{Error, Errc, Result, fail, Context}`: `Error { code: Errc, msg: String }`. Context is a prefix: `.context("opening journal")?`. No per-crate error enums, no `thiserror`. Callers branch on `e.code`. |
| Async | tokio stays. Long-lived objects own their tasks and deliver through a channel or a callback; cancellation by dropping the task handle or the channels already in use. No `async_trait` on single-impl traits. |
| Locks | `omgui_util::{LockExt, RwLockExt}` (`.locked()`, `.read_ok()`, `.write_ok()`). |
| Files | `omgui_util::fs::write_atomic`; one text format per file. |
| Processes | `tokio::process` through `omgui_util::exec` helpers; one kill-tree/timeout path. |
| JSON / TOML / YAML | serde_json; `toml` with `#[serde(default)]` structs (unknown keys preserved where the config needs it); omp YAML edited in place to keep comments. |
| Binary wire | prost from `.proto`; postcard for the sandbox stub. Hand framing only for RFB, yamux and the stub frame header. |
| Registries | `static ROWS: &[Row]` + `find(id)`. `omgui_util::registry` is deleted. |
| Harnesses | `omgui_harness`: one table of harness rows (meta, caps, launch, account). One engine type runs every session: it owns the child process, one transport (JSON lines, JSON-RPC 2.0, HTTP+SSE) and the turn state, and writes DOM patches. A per-harness *dialect* is plain functions/closures in a struct (encode command, decode frame → DOM ops, caps), plus its mapper and native import/export. No per-harness adapter/session trait impls; no factory trait. |
| Tools | One `ToolSpec { name, description, input_schema, read_only, destructive, run }` value type in `omgui_contracts::tools`, `run` a boxed async fn. Every provider returns `Vec<ToolSpec>`. No `Tool` trait with associated types, no `ToolSet` trait objects. |
| DI | Constructor arguments taking concrete objects. Boxed closures only where behaviour varies per row (dialects, commands, gates). |
| GUI composition | A small core (`omgui-ui-core`) below one crate per feature group, under a thin `omgui` root. Each feature owns its `State` (kept in `App`'s state map, reached through its `StateAccess` trait) with `update`/`view`. `Message` carries feature messages as `Message::Feature` (`FeatureMsg`); a lower crate reaches code above it only through a `Hooks` row of `fn` pointers the root fills in. No `AreaDyn`, `AreaMsg`, `Typed`, `Intent` mirrors, `Component` trait or `PanelPane` trait. |
| Commands / keys | One `static COMMANDS: &[Command]` table (id, title, section, keys, slash) read by palette, slash popup and shortcuts. |
| Theme | Named roles + one built-in token table + one `style` module of recipe functions. No `ThemeSource`/`ThemeLoader`/`ThemeRegistry` traits. `scripts/lint-ui-literals.sh` keeps passing. |
| Tests | Per crate: table-driven cases against the public surface, using real objects (temp dirs, loopback sockets, in-memory SQLite, a scripted `sh` child). No mocks/fakes of our own traits. No `#[ignore]`/live/network/wall-clock tests. Tests ≤ ~12% of a crate's budget. |

## 4. Target crates and dependency order

```text
omgui-util → omgui-core → omgui-contracts → omgui-bus → omgui-settings → omgui-session
omgui-settings → omgui-models → omgui-harness → omgui-mcp → (omgui-remote, omgui-surfaces)
omgui-trust → omgui-net (daemon supervisor) → omgui-p2p ; omgui-projects ; omgui-updater ; omgui-sandbox (+ omgui-sandbox-stub)
omgui-ui-kit → omgui-ui-core → omgui-ui-session → { omgui-ui-chat, omgui-ui-decisions, omgui-ui-terminal, omgui-ui-sandbox,
  omgui-ui-tools, omgui-ui-surfaces, omgui-ui-panels, omgui-ui-profiles, omgui-ui-settings, omgui-ui-usage } → omgui (root binary)
```

- **GUI = a thin root `omgui` over the `omgui-ui-*` crates** (issue #640), with the same end-to-end interactions
  as commit `2cbc690e`; `docs/gui-parity.md` lists every interaction as a row `P<n>`. The feature crates in braces
  form one flat layer: each depends only on kit, core and session, so an edit in a feature rebuilds that crate
  and the root only.
- No library crate depends on `iced`.

### 4.1 GUI design (`omgui`)

1. **Small core, feature crates, free functions.** `omgui-ui-core` holds `App` (`services: Services`, `shell:
   Shell` (layout, sidebar, tabs, overlays, notice, theme, windows, workspace) and a state map with one `State` per
   feature), `Message`, `FeatureMsg`, the command machinery and the shell's state types; it never names a feature.
   Each feature crate exposes `State` (with its `StateAccess` trait: `app.chat()`, `app.chat_mut()`), `Msg` (a
   `FeatureMsg` routed to its `update(app: &mut App, msg) -> Task<Message>`), `view(app: &App)` (plus
   `view_tab`/`view_screen`), optional `subscription(app)`, and `COMMANDS: &[Command]`. **Flat rule:** a feature
   crate never depends on another feature crate. Pure items two features share live in the lowest layer that fits
   (the patch view in kit, the decision model, `ToolInfo` and the tools' value types in session or core); a call into
   another feature goes through a hooks row: `omgui_ui_core::hooks::Hooks` for shell operations (`open_remote`,
   `close_overlay`, tabs, screens) and `omgui_ui_session::hooks::Hooks` for feature upcalls (delegation, omp tools,
   script runs, chat and decisions), one row per layer, each field with a same-named wrapper; the root fills both
   when it builds `App`. `Message` has `Shell`, `Feature`, `Key`, `Window`, `Tick`, `Run(String)` and `Notice(String)`.
2. **Sessions: one purpose, one owner, one place.** `src/sessions/` holds every session the app knows (local, on
   disk, a peer's mirror, a subagent's transcript, a read-only copy, a sandbox worker), runs its lifecycle and
   answers every question about it; `app.sessions` is the only place a `Dom`, a `SessionWriter`, a feed, a
   `SessionSummary` list or a map keyed by session id lives. `State { open: HashMap<SessionId, Session>, active,
   starting, stored }` (`stored`: sessions on disk and peers' shared sessions, as sidebar rows and fork links).
   `Session { source, writer, dom, harness, sent, summary, … }` holds one field per feature's per-session type
   (composer draft, decision cards, plan, role switch, turn hooks, subagent tabs, tree turn rows, model pick,
   recorded surfaces); closing a session drops all of it, so no feature keeps `forget`/`closed` cleanup. Busy
   (`dom busy || sent`), status, waiting decisions, mode, cwd and harness are read from the DOM. Other modules read
   `app.sessions` and call `sessions::*` (`ops`: `start`, `open`, `send`, `interrupt`, `close`, `replace`,
   `delete`, `spawn`, restart on access change; `branch`: fork, rewind, compact; `transfer`: import, export;
   `plan`, `roles`, `hooks`, `remote`); they never copy session facts. `omgui-ui-session` holds `sessions/`,
   `harness.rs`, `decision/` (the decision model and form), `tool_info.rs` and its `hooks.rs`; `decisions/` (`omgui-ui-decisions`) and `chat/` (`omgui-ui-chat`) sit side by side
   above it, neither naming the other, and are reached through its `Hooks` (the `changed_chat`/`changed_decisions`
   fan-out, the chat upcalls and `card` for the transcript's decision cards); the per-session decision cards live in the session as an opaque `sessions::Cards` slot. `feed.rs` is the one feed reader for every
   session with a writer (`FRAME` 16 ms, `FEED_CAPACITY` 4096); `react` hands each `Change` (`Activated`,
   `Loaded`, `Patch`, `TurnStarted`, `TurnEnded`, `DecisionWaiting`, `DecisionAnswered`, `Compaction`, `Closed`)
   to the reactors by name; appended text goes only to the transcripts and subagent tabs, a session not run here
   only to its transcript and cards. New-session defaults live with their owners: project and cwd in
   `shell::workspace`, harness and approval mode in `settings::harness`. `chat/` (composer, transcript) and
   `panels/` (agents, subagents, tree, files, diff) are views over `app.sessions` with UI state only.
3. **Session config is one function.** `sessions::config(app, &Target, dom) -> SessionConfig` calls the
   contributors (`plan`, `tools`, `surfaces`, `models`, `projects`, `updater`, `workflows`) and host-tool providers
   (`tools`, `surfaces`, `projects`, `sandbox`) by name. `sessions::send` rewrites the prompt with the role note,
   rules and advisor note, plan mode and `updater::before_send` first.
4. **Commands are one table.** `omgui_ui_core::commands::Command { id, title, section, keys, slash, shown, each,
   run }`; the root's `commands::ALL: &[&[Command]]` lists every feature's `COMMANDS` and reaches core through
   `Hooks`; palette, `/` popup and keymap read it. An id ending in `.` takes the rest as its argument.
5. **Views pull.** Every `view(app: &App)` reads the owning data directly; no `set_*` setters, no mirror structs.
6. **Async has one helper:** `app::task(fut, ok, err)` maps a `Result<T, E>` future to `ok(value)` or `err(error)`;
   `app::notice` is the `err` that shows a `omgui_util` error as `Message::Notice(String)`.
7. **Kit.** `omgui-ui-kit` (`theme`, `style`, `widgets`, `text`, `icons`, `patch`); `scripts/lint-ui-literals.sh` holds outside
   its `theme`. `kit::ground` (the theme background) stays in the root.
8. **Tests.** The root's `TestApp::test()` on temp dirs with `omgui_harness::testing::ScriptedAdapter`, driving
   `app.update(msg)`; tests that need the whole app live in the root, the rest in their crate. Crates with
   per-thread test state (`omgui-ui-kit`, `omgui-ui-session`) expose a `testing` feature the root's tests enable.

| Path | Budget (lines, tests included) |
|---|---|
| `main.rs`, `app.rs`, `commands.rs` | 900 |
| `kit/` | 1,200 |
| `shell/` (layout, sidebar, palette, windows/detach, workspace, keys) | 1,300 |
| `sessions/` (state, ops, feed, branch, plan, roles, hooks, remote, transfer) | 900 |
| `chat/` (composer, transcript), `panels/` (agents, subagents, tree) | 2,900 |
| `decisions/` | 700 |
| `settings/` (models, agents, workflows, projects, peers, updates, harness) | 2,400 |
| `tools/`, `sandbox.rs`, `surfaces/`, `terminal/` | 1,400 |
| `panels/` (files, diff), `usage.rs` | 300 |
| **Total** | **12,000** (target; the rewrite keeps every interaction at ~21,900, so `budgets.txt` holds 22,000) |

The Go `omgui-netd` companion owns QUIC, the TCP fallback, mDNS discovery, and optional embedded Tailscale. Rust owns peer authorization and the node signing key. Desktop release archives stage the app, sandbox stub, and netd together in one directory for activation and rollback as a unit.

## 5. Per-crate direction (budgets in `scripts/budgets.txt`)

- **omgui-util:** error module (done), locks, fs, exec, time, text, `str_enum!`. Delete `registry`, any helper with one caller (inline it).
- **omgui-core:** Dom/patch/schema/xml/rewind/base64. One schema declaration.
- **omgui-contracts:** value types only; traits only where §2.2 allows. `ToolSpec` per §3.
- **omgui-bus:** One `Journal` type (create/open/lock, append, durability, torn-tail recovery, truncate, snapshots, fork links). Format byte-compatible.
- **omgui-settings:** `Config` + `Store` (atomic save, edit, watch), omp YAML/models/workflows editing. Field tables, not hand-written per-field code.
- **omgui-session:** Library on the journal, plan gate, turn hooks.
- **omgui-harness:** catalog table + one engine + dialects (§3). Target ≈ half of today. Mappers share one DOM-writing path.
- **omgui-models:** one blocking-or-async service over harness accounts; no duplicated settings types.
- **omgui-mcp / omgui-remote / omgui-surfaces / omgui-sandbox / omgui-projects / omgui-updater / omgui-trust / omgui-p2p:** `ToolSpec` tools, provider/gate/protocol tables, one error type, real-object tests.

## 6. Rules for slim agents

- Work only inside your assigned folders. Read `main`'s code there first; the C++ tree is philosophy only.
- You may change your crate's public API when that deletes code. List every public API change (old → new) in
  your final report so callers can be migrated; do not edit crates you do not own.
- Never add a dependency crate to replace a few lines; removing dependencies is welcome.
- Do not run cargo, tests, clippy or rustfmt; the orchestrator verifies once per phase. Use `lsp` for
  references/definitions.
- Stop when your crate is at or under budget **and** follows §2–§3, not before.
