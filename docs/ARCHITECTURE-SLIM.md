# ARCHITECTURE-SLIM: the target shape of `crates/` (branch `rust-slim`)

This is the historical `rust-slim` plan preserved at `a0bd80b3`. Its budgets, build instructions and design decisions are not current requirements. See [Architecture](ARCHITECTURE.md) for the Electron desktop and headless Rust services.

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
   with one impl becomes `Arc<X>`. `async_trait` goes with the trait.
3. **Data tables over hierarchies.** Harnesses, commands, settings fields, sandbox providers, p2p protocols,
   updater gates, theme roles: each kind is one `static` table of rows (`&'static [Row]` + `fn find(id)`),
   not a registry of trait objects or a factory trait.
4. **Small public surface.** One or two public modules per crate, split by feature, not by layer. Everything
   else `pub(crate)` or private. Re-export shims, aliases and forwarding modules are deleted.
5. **Keep the process boundary explicit.** Electron calls native services through the host and `omgui-app-node`; Rust domain crates do not depend on the renderer.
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
| Tools | One `ToolSpec { name, description, input_schema, read_only, destructive, run }` value type in `omgui_contracts_base::tools`, `run` a boxed async fn. Every provider returns `Vec<ToolSpec>`. No `Tool` trait with associated types, no `ToolSet` trait objects. |
| DI | Constructor arguments taking concrete objects. Boxed closures only where behaviour varies per row (dialects, commands, gates). |
| GUI composition | React components in `desktop/renderer`, Electron integration in `desktop/host`, shared types in `desktop/shared`. |
| Theme | `omgui-theme` resolves named roles, tokens and recipes for the desktop. |
| Tests | Per crate: table-driven cases against the public surface, using real objects (temp dirs, loopback sockets, in-memory SQLite, a scripted `sh` child). No mocks/fakes of our own traits. No `#[ignore]`/live/network/wall-clock tests. Tests ≤ ~12% of a crate's budget. |

## 4. Target crates and dependency order

```text
omgui-util → omgui-core → omgui-contracts-{base, account} → omgui-contracts-harness → omgui-bus → omgui-settings → omgui-session
omgui-settings → omgui-models → omgui-harness → omgui-mcp → (omgui-remote, omgui-surfaces)
omgui-trust → omgui-net (daemon supervisor) → omgui-p2p ; omgui-projects ; omgui-updater ; omgui-sandbox (+ omgui-sandbox-stub)
omgui-app + omgui-theme + domain services → omgui-app-node → Electron host → preload bridge → renderer
```

The [GUI parity inventory](gui-parity.md) records the historical interactions. For the old feature-crate layout, hook tables and UI budgets, see `git show a0bd80b3:docs/ARCHITECTURE-SLIM.md`. Do not recreate that crate hierarchy for desktop features.

The Go `omgui-netd` companion owns QUIC, the TCP fallback, mDNS discovery, and optional embedded Tailscale. Rust owns peer authorization and the node signing key. Desktop release archives stage the app, sandbox stub, and netd together in one directory for activation and rollback as a unit.

## 5. Per-crate direction (budgets in `scripts/budgets.txt`)

- **omgui-util:** error module (done), locks, fs, exec, time, text, `str_enum!`. Delete `registry`, any helper with one caller (inline it).
- **omgui-core:** Dom/patch/schema/xml/rewind/base64. One schema declaration.
- **omgui-contracts-{base, account, harness}:** value types only; traits only where §2.2 allows. `ToolSpec` per §3. Split so the high-churn harness traits are not below `omgui-settings`, `omgui-models`, `omgui-jam` or `omgui-theme`.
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
