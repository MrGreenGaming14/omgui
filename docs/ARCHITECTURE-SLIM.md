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
   with one impl becomes `Arc<X>`. `async_trait` goes with the trait.
3. **Data tables over hierarchies.** Harnesses, commands, settings fields, sandbox providers, p2p protocols,
   updater gates, theme roles: each kind is one `static` table of rows (`&'static [Row]` + `fn find(id)`),
   not a registry of trait objects or a factory trait.
4. **Small public surface.** One or two public modules per crate, split by feature, not by layer. Everything
   else `pub(crate)` or private. Re-export shims, aliases and forwarding modules are deleted.
5. **The GUI calls libs directly.** No view-model crate (`loa-view` dies), no intent/message ladders between
   features of the same binary, no type-erased messages.
6. **Delete on the way.** When an API moves, every caller migrates in the same phase. No compatibility shims,
   no deprecated aliases, no `TODO` left behind (except `TODO(relay)`).
7. **Comments.** One line per public item at most; no module essays, no per-variant docs restating the name.

## 3. One pattern per concern

| Concern | The pattern |
|---|---|
| Errors | `loa_util::error::{Error, Errc, Result, fail, Context}`: `Error { code: Errc, msg: String }`. Context is a prefix: `.context("opening journal")?`. No per-crate error enums, no `thiserror`. Callers branch on `e.code`. |
| Async | tokio stays. Long-lived objects own their tasks and deliver through a channel or a callback; cancellation by dropping the task handle or the channels already in use. No `async_trait` on single-impl traits. |
| Locks | `loa_util::{LockExt, RwLockExt}` (`.locked()`, `.read_ok()`, `.write_ok()`). |
| Files | `loa_util::fs::write_atomic`; one text format per file. |
| Processes | `tokio::process` through `loa_util::exec` helpers; one kill-tree/timeout path. |
| JSON / TOML / YAML | serde_json; `toml` with `#[serde(default)]` structs (unknown keys preserved where the config needs it); omp YAML edited in place to keep comments. |
| Binary wire | prost from `.proto`; postcard for the sandbox stub. Hand framing only for RFB, yamux and the stub frame header. |
| Registries | `static ROWS: &[Row]` + `find(id)`. `loa_util::registry` is deleted. |
| Harnesses | `loa_harness`: one table of harness rows (meta, caps, launch, account). One engine type runs every session: it owns the child process, one transport (JSON lines, JSON-RPC 2.0, HTTP+SSE) and the turn state, and writes DOM patches. A per-harness *dialect* is plain functions/closures in a struct (encode command, decode frame → DOM ops, caps), plus its mapper and native import/export. No per-harness adapter/session trait impls; no factory trait. |
| Tools | One `ToolSpec { name, description, input_schema, read_only, destructive, run }` value type in `loa_contracts::tools`, `run` a boxed async fn. Every provider returns `Vec<ToolSpec>`. No `Tool` trait with associated types, no `ToolSet` trait objects. |
| DI | Constructor arguments taking concrete objects. Boxed closures only where behaviour varies per row (dialects, commands, gates). |
| GUI composition | One iced app crate, `loa-app`. One struct per feature that owns its state with `update`/`view`. One top-level `Message` enum with one variant per feature carrying that feature's message enum. No `AreaDyn`, `AreaMsg`, `Typed`, `Intent` mirrors, `Component` trait or `PanelPane` trait. |
| Commands / keys | One `static COMMANDS: &[Command]` table (id, title, section, keys, slash) read by palette, slash popup and shortcuts. |
| Theme | Named roles + one built-in token table + one `style` module of recipe functions. No `ThemeSource`/`ThemeLoader`/`ThemeRegistry` traits. `scripts/lint-ui-literals.sh` keeps passing. |
| Tests | Per crate: table-driven cases against the public surface, using real objects (temp dirs, loopback sockets, in-memory SQLite, a scripted `sh` child). No mocks/fakes of our own traits. No `#[ignore]`/live/network/wall-clock tests. Tests ≤ ~12% of a crate's budget. |

## 4. Target crates and dependency order

```text
loa-util → loa-core → loa-contracts → loa-bus → loa-settings → loa-session
loa-settings → loa-models → loa-harness → loa-mcp → (loa-remote, loa-surfaces)
loa-trust → loa-p2p ; loa-projects ; loa-updater ; loa-sandbox (+ loa-sandbox-stub)
loa-app (iced GUI + headless session runtime) → every lib
```

- **GUI = one crate `loa-app`.** `loa-ui-kit`, `loa-ui-shell`, `loa-ui-session`, `loa-ui-panel`, `loa-ui-settings`,
  `loa-ui-surface`, `loa-ui-terminal`, `loa-view` and `loa-runtime` merge into it as modules:
  `kit/` (theme, widgets, text, icons), `shell/` (frame, sidebar, palette + command table, topbar),
  `session/` (session runtime, session list, composer, transcript, decisions), `panel/` (diff, session tree,
  agents, tools), `settings/` (models, projects, peers, updates, workflows, agents), `surface/`, `terminal/`,
  `sandbox/`, and `app/` (App, routing, windows, workspace, lifecycle). `loa-view`'s view models are deleted:
  features render domain types directly.
- No library crate depends on `iced`.

### 4.1 GUI composition contract (`loa-app`)

- **Areas.** `area::Area` stays: it is the one trait every feature controller implements (12 impls). Its
  signatures stay as they are, except that `host_tools` returns `Vec<ToolSpec>` (`HostToolSet` is deleted)
  and `contribute` receives tools the same way. `Ctx` keeps its public methods.
- **No type erasure.** `AreaMsg`, `AreaDyn`, `Erased` and `Typed` are replaced by one `enum` of area messages
  (one variant per area) inside `app`. `Message::area(m)` keeps its name and signature, so features build
  cross-area messages exactly as today.
- **No view-model layer.** `view/` and `projection/` are deleted. A feature's UI widgets render domain types
  (or the area's own state) directly; what a view model carried becomes fields of the area state or plain
  function arguments. Exception kept only while needed: `view::panel::ToolInfo` (used by `Ctx`).
- **Commands.** Each area's commands stay rows (`CommandSpec`) in a `static` table.
- **Feature folders.** Area controller (`areas/<x>`), its widgets (`session/`, `settings/<x>`, `panel/<x>`,
  `surface/`, `terminal/`) and adapters (`adapters/<x>.rs`) together form one feature; merge them where a
  file only forwards to another.

## 5. Per-crate direction (budgets in `scripts/budgets.txt`)

- **loa-util:** error module (done), locks, fs, exec, time, text, `str_enum!`. Delete `registry`, any helper with one caller (inline it).
- **loa-core:** Dom/patch/schema/xml/rewind/base64. One schema declaration.
- **loa-contracts:** value types only; traits only where §2.2 allows. `ToolSpec` per §3.
- **loa-bus:** Bus + one `Journal` type (create/open/lock, append, durability, torn-tail recovery, truncate, snapshots, fork links). Format byte-compatible.
- **loa-settings:** `Config` + `Store` (atomic save, edit, watch), omp YAML/models/workflows editing. Field tables, not hand-written per-field code.
- **loa-session:** Library on the journal, plan gate, turn hooks.
- **loa-harness:** catalog table + one engine + dialects (§3). Target ≈ half of today. Mappers share one DOM-writing path.
- **loa-models:** one blocking-or-async service over harness accounts; no duplicated settings types.
- **loa-mcp / loa-remote / loa-surfaces / loa-sandbox / loa-projects / loa-updater / loa-trust / loa-p2p:** `ToolSpec` tools, provider/gate/protocol tables, one error type, real-object tests.

## 6. Rules for slim agents

- Work only inside your assigned folders. Read `main`'s code there first; the C++ tree is philosophy only.
- You may change your crate's public API when that deletes code. List every public API change (old → new) in
  your final report so callers can be migrated; do not edit crates you do not own.
- Never add a dependency crate to replace a few lines; removing dependencies is welcome.
- Do not run cargo, tests, clippy or rustfmt; the orchestrator verifies once per phase. Use `lsp` for
  references/definitions.
- Stop when your crate is at or under budget **and** follows §2–§3, not before.
