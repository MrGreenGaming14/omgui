# Sessions

Each session is one DOM tree rebuilt from an append only journal of patches. Adapters turn every harness's events into patches, so the app, peers and grants all work on one format.

```mermaid
flowchart LR
  H["Harness events<br/>CC, Codex, omp, OpenCode"] --> AD["Adapter"]
  O2["omp2 patch@1"] --> AD
  AD -->|"patches"| J[("Journal<br/>append only")]
  J -->|"replay"| D["Session DOM"]
  J -.->|"every N patches"| SN[("Snapshot")]
  SN --> D
  D --> UI["UI"]
  J -->|"session/1"| PE["Peers"]
```

## Harness support

Harness agnostic from day one. Every adapter targets the same contract, and every omp feature works no matter which harness runs the session. When a harness lacks a feature, the app provides it on top.

| omp feature | Harness has it | Harness lacks it |
| --- | --- | --- |
| Fork | Adapter calls the harness's fork | App forks the DOM and starts a new harness session seeded with the translated history |
| Branch and rewind | Adapter maps to the harness's own tree | App keeps the tree in the DOM. A rewind becomes a fork at the earlier point |
| Compaction | Harness compacts, adapter records it | App writes the summary and starts a fresh harness session from it |
| Model roles | Adapter sets the model for each role | App picks the model per call where the harness allows switching |
| Subagents | Adapter maps them to `<job>` elements | App runs another harness session as a child and links it in the DOM |
| Plan mode | Adapter toggles it | App limits tools to read only and adds a plan step |
| omp tools (hashline edits, LSP, DAP, AST edits) | Built in | Served to the harness as an MCP server |
| Advisor and rules | Built in | Optional app hooks, configured per harness |

| Harness | Updater product | Owns process tree | Startup stages reported | Resume | Gaps |
| --- | --- | --- | --- | --- | --- |
| omp | omp | yes | spawn, ready, negotiate, get_state | native session file | — |
| Claude Code | claude | yes | spawn, initialize, MCP registration | `--resume` | — |
| Codex | codex | yes | spawn, initialize, initialized, thread start/resume/fork | `thread/resume` | — |
| OpenCode | opencode | no | server connect | server session | connects to a server it doesn't own, so the app cleans up no process |
| ACP | — | yes | initialize, session/new, session/load, config | `session/load` when the agent offers it | not in the updater catalog |
| Antigravity | agy | yes | initialize, session/new, session/load, config | `session/load` | — |
| omp2 | — | yes | setup, get_state | DOM replay | unreleased; not in the updater catalog |

A `yes` covers the harness and every descendant it starts in the same process group/job; on Unix a descendant that detaches with `setsid` leaves that group and escapes cleanup.

The updater catalog lists omp, Claude Code, Codex, OpenCode and Antigravity only (`omgui-updater/src/service.rs`); every other harness is installed and updated by the user.

Adapters planned from the start are omp, omp2 (on release), Claude Code, Codex, OpenCode and generic ACP.

The hardest features to provide on top are the ones inside the harness's own loop, like rules injected mid stream. Those depend on the hooks each harness exposes. Claude Code and Codex also use undocumented session files, so expect upkeep on those adapters.

Antigravity uses Google's official `agy acp` server, requires `agy` 1.5.1 or newer, and identifies the client as `omgui`. Models → Sign in runs `agy acp --login`. The app doesn't read Antigravity tokens or call Google's internal APIs. Every interactive and delegated launch also consults the `agy-run` wrapper's shared state in `~/.omp/agy-rate`: a `STOP` file refuses the launch after a possible account problem, a future `cooldown` refuses it after repeated rate limiting, and an `<epoch> omgui` line in `runs.log` keeps launches ten seconds apart. While a session runs, agy's stderr and ACP error responses are watched for the same account and `RESOURCE_EXHAUSTED`/429 signals, which write `STOP` or a fifteen-minute `cooldown` for both clients.

Antigravity delegation runs at Read-only, Ask, Edits or Full. A delegated `agy` needs version 1.5.25 or newer and starts in the ACP `default` mode with an isolated settings folder holding `toolPermission: strict` and no trusted workspaces, a private `TEMP`/`TMP` scratch folder, and API keys removed from the child's environment. agy sends workspace writes, shell commands and MCP tool calls to the app as permission requests; unattended timeouts only deny.

At Read-only, OMGUI answers safe workspace `read_file` requests. Reads that fail the workspace checks ask for one-time approval. Writes, edits, shell commands, MCP calls and unknown tools are denied, even if a command matches the Full allow list. The app denies requests received before setup or from a different session. Read-only refuses to start on unverified agy versions (1.6.0 or later) or when the session folder or an ancestor contains `.agents/hooks.json` or `.agents/mcp_config.json`: agy would run those files without asking. The app checks just before launch and again before opening the ACP session, but can't prevent concurrent changes to those files. This is permission enforcement, not an OS sandbox.

At Edits the app answers a `read_file`, `write_file` or `edit_file` request itself when its absolute path resolves inside the child's own working directory, outside `.git` and `.agents`. A relative path, a path containing `..`, an escape through a link, a disagreeing `locations` entry, a hard-linked file, or a Windows form that aliases another file (alternate data streams, trailing dots or spaces, reserved device names, device namespaces, 8.3 short names) still asks. These checks are pathname based: a process already running in the workspace could swap a path between the app's check and agy's use.

At Full the app also answers `run_command` when the command line is a plain invocation of the configured allow list with no shell metacharacters, daemon flag or sandbox bypass: by default `cargo build|test|check|clippy|fmt` without `--config`, `-Z`, `--manifest-path`, `--target-dir`, `--artifact-dir`, `--out-dir` or a `+toolchain`, `npm run <script>`, `npm test`, `npx vitest|jest|eslint|tsc` (exactly, with no `-y`, `--yes`, `-p`, `--package`, `-c` or `--call`; an allow-listed npx runner may download its package from npm when it isn't installed locally), and read-only `git status|diff|log|show|grep|ls-files|blame` without `-c`/`-C`, `--no-index`, `--textconv`, `--config-env`, output flags or any long-option abbreviation of a denied flag. Full is the user's explicit grant to run the repository's own build and test code with the user's OS privileges. The list comes from `[interop.harness.antigravity] commands = ["npm run *"]` (token prefixes; a trailing `*` matches one token); unset keeps the defaults and an empty list allows no commands.

Every auto-answer is a settled decision in the child's transcript, attributed to `antigravity-policy` with the matching rule. Auto-approval arms only once agy's version is verified, `default` mode is set and `session/new` or `session/load` returned. For Ask, Edits and Full, requests before setup or from another session ask the user. A newer agy keeps the strict settings but falls back to asking at Edits or Full. For these three grants, the app shows startup files and launches only after the user approves them; linked, non-regular or over-64 KiB startup files still refuse the launch (#800). Regular Antigravity sessions and their separate tool injection setting remain available. The [Antigravity terms](https://antigravity.google/terms) (§6) and [FAQ](https://antigravity.google/docs/faq) permit calling the unmodified harness as a subagent through its supported interfaces, not using its credentials outside agy or using agy as another agent's model backend.

After each finished turn the app reads the token counters from agy's conversation database and appends one usage line per model call to TokenMunchers' external usage file. Delegated calls are attributed to the parent OMP session when available. The app reports nothing outside the verified usage range (agy 1.5.25 up to, but not including, 1.6.0).

Turning on **Inject session tools** for Antigravity in Settings → Interop shows a terms and permissions warning that references §6 of the Antigravity terms. The setting turns on only after you confirm. Turning it off applies immediately.

**Settings → Interop → App rules and Advisor** controls these hooks independently of tool injection. **App rules** adds instructions from `.omp/rules/` (and `~/.omp/agent/rules/`) to the session's startup instructions when supported, or to its first outgoing prompt. Later prompts include changes to the rules. **Advisor** sends a finished turn to omp's `@smol` role and attaches any review note to the next prompt. If the review fails, the app shows at most one failure notice per open session. Delegated sessions receive neither app hook. Harnesses with native rules and advisor are not affected.

Both hooks default to **off** for Antigravity and **on** for other harnesses that use app hooks. Enabling either for Antigravity requires a separate terms confirmation. Turning a hook off stops future injection; it does not remove instructions already sent. Antigravity can read `AGENTS.md`, `GEMINI.md`, and `.agents/rules/` natively without the app hooks.

### How the omp adapter talks to omp

omp runs as `omp --mode rpc`. The app writes one JSON command per line to omp's stdin (prompt, abort, fork, set_model, login) and reads one JSON event per line from its stdout (message_update, tool events, agent_start, agent_end, prompt_result). omp can also call the app back for host tools, host URI schemes and UI requests such as approvals. Only omp makes model calls. See omp's `docs/rpc.md`.

### Delegation

For ordinary work in the current harness, use a subagent. In omp this uses its native `task` protocol: workers share the parent CLI process and its lifetime. Follow them through omp’s native job events and `wait`, not the interop `task_wait`. On other harnesses that expose interop, call `subagent` without a `harness` argument. OMGUI uses the caller’s harness and the same launch review, permission checks and child-session limits as `delegate`.

Native Jam graph nodes are not retained child sessions. A node visit has its own board identity, and the run records its owner and launch attempt before starting it. If the lead closes or the attempt cannot be reconciled, the node fails rather than being started again in a separate session.

Opening a session still starts a separate harness CLI process. Use `delegate` explicitly for a separate child session, including when selecting another harness or when a worker needs a separate permission boundary. Its `<job kind="subagent">` in the parent journal links to that session. Follow the child with `task_status` (poll), `task_wait` (block) or `task_cancel`, and answer its questions with `task_answer` when the delegation set `answer_by: parent`.

Pass `cwd` to run a child in an **existing** checkout. It must be an absolute directory in the caller's Git checkout or in a registered worktree of the same repository, including a subfolder. The app resolves links and `..` before checking the boundary, rejects paths in another repository, and uses the resolved folder for startup review and for workspace-scoped approvals. It rechecks the checkout before launch. `cwd` cannot be combined with `isolation: "worktree"`, which creates a new checkout instead. Omit `cwd` to keep the caller's working folder with shared isolation.
Explicit checkout selection requires Git 2.36 or newer. On Windows, it accepts local drive paths, not UNC or mapped network shares.

`task_wait` waits outside the app loop for the child to finish or need input. Observing a task changes nothing. A terminal result is acknowledged only when the app handles the acknowledgement while the call still listens, and only if the child's status has not changed and no follow-up turn started since the observation. The acknowledgement commits the result and drops the queued wake notice; a newer turn is never acknowledged by the old result, and a call the caller abandons before then leaves the notice owed. The wait returns the child's result, or its waiting question, and returns `working` when it ends while the child still runs. The default timeout is ten minutes; the cap is 25 minutes, which fits inside the per-server omp MCP timeout the generated config requests (1,560,000 ms). An `OMP_MCP_TIMEOUT_MS` environment variable overrides that per-server timeout for every omp MCP server and must be larger than the wait. Only tasks the caller may see are reachable; unknown and foreign ids fail with `task_not_found`, like `task_status`.

omp keeps `set_host_tools` tools in the root RPC session's registry only, so its native `task` subagents cannot call the host-tool copies (can1357/oh-my-pi#19429). The app therefore also serves the interop tools to a main omp session through the `loa` MCP server it already runs for other harnesses, writing the session's `loa` entry into an omp plugin directory and passing it with `--plugin-dir` when the installed omp supports that flag. omp exposes MCP tools to its subagents as proxies, so they reach `interop_capabilities`, `delegate`, `task_status`, `task_wait`, `task_cancel` and the rest. Each call carries the session's own bearer token, so `caller_access`, approval mode and scoping are the same as for a host-tool call. The host-tool copies are left out for that session so the main agent has no duplicate tools. Both routes follow the interop injection setting; a delegated omp child keeps host tools because its access policy forbids extra MCP servers.

For an omp launch with the app's `loa` server, OMGUI uses a per-launch `--config` overlay to turn off `tools.commands` and `mcp.evalNamespaces`. OMP then presents enabled tools directly, so a root `delegate` call has its own journal entry and its arguments can be matched exactly. A `bash` or `eval` entry does not identify a delegation and is not used as an anchor. The overlay changes tool presentation for that process, not tool permissions or saved omp settings. Reopen an existing omp session to get the overlay.

An omp `task` or workpool worker calls the app through the root session's MCP connection. OMGUI records the worker's actual `delegate` call from omp's subagent events and matches its typed arguments, even if the spawning call or turn has finished. Without a matching live call, `delegate` fails with `parent_call_pending`. The child still counts against the root's limits and is subject to the root's access ceiling and approval mode. `task_wait` can collect its result without waking the root; if the worker exits without collecting it, OMGUI delivers the queued notice once the root is ready.

omp names a plugin's MCP tools `mcp__<plugin>_<server>_<tool>` and shortens names over 64 characters, so the plugin directory is `<state>/mcp/omgui-<8 hex>` and its tools are `mcp__omgui_<8 hex>_loa_<tool>`. The app recognizes exactly that shape (plus `mcp__loa__` and `mcp__loa_`) when it matches journal calls or Jam approvals, so another MCP server whose name merely contains `loa` is never treated as the app's. The directory is created exclusively, and it holds the bearer token in `.mcp.json`, written 0600 inside a 0700 directory on Unix (Windows relies on the per-user app state directory's inherited ACL). It is removed when the session closes or the launch fails, including a failed write. The tool server starts once per app run and the token is fixed for the life of the omp process.

## Elements

| Element | Holds | Key attributes |
| --- | --- | --- |
| `<session>` | One conversation | id, harness, project, node, created |
| `<turn>` | One user prompt and everything the agent did for it | id, status |
| `<message>` | User or assistant text | role, model, status (streaming, done) |
| `<call>` | One tool call, with `<input>`, `<result>` and `<usage>` children | tool, status (pending, running, done, error, cancelled) |
| `<decision>` | Anything waiting on the user (approval, question, plan review, form) | kind, options, answer, by |
| `<job>` | A background shell or subagent | kind, status |
| `<todo>` | Plan items | state |
| `<surface>` | A surface opened during the session | uri, mode |
| `<compaction>` | A summary that replaces older turns | covers |
| `<digest>` | The session's compressed digest for project context (see projects.md) | source patch sequence |
| `<ext>` | Harness specific data with no shared element | harness, raw (keeps round trips lossless) |

## Patches

| Patch | Effect |
| --- | --- |
| `insert` | Add a node under a parent at a position |
| `set` | Set or clear an attribute |
| `append` | Append text to a node, used for streaming tokens |
| `remove` | Remove a node and its subtree |

Every patch carries a sequence number, a node id and a timestamp.

## Rules

- Node ids are stable and never reused
- One writer per session. The owner node orders the patches
- A fork is a new journal that starts at a patch position. A rewind diffs two DOM states, so removed elements are cancelled and new ones are resumed
- A snapshot every N patches (around 1,000) so loading never replays from zero
- A typed Rust tree in memory, compact protobuf patches on disk, and XML export only for debugging
- The element schema is versioned like the protocols, and each adapter declares the version it emits
- Grants select subtrees, like one `<turn>` (prompt A) or every `<session>` created after a given time
- Several people editing one session at once would need a CRDT (`loro`). Not planned
