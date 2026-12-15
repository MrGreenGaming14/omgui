# Workspace guide

[Documentation home](README.md) · [First run](first-run.md)

## Projects, sessions and history

- In Electron, open **Projects** next to a new chat and choose **New project** to save a named folder for future chats. Use **New chat** on a project to start in that folder. If you start or send without selecting a project, the app asks for a working folder first. The chat shows the working folder the harness uses. Deleting a project removes its settings and leaves its sessions outside any project.
- If the project's folder is unavailable, restore the displayed path and try again, or choose **Choose replacement…** to update the saved folder. Canceling doesn't launch a harness or send your draft. Choosing a replacement doesn't start a chat either: review the new path and start or send again. Changing the saved folder does not move existing chats.
- Start a **New session** with Ctrl/Cmd+N. Use the sidebar search, **Pinned** and **Recents** to find and reopen a conversation; use **Pin session** in the palette to keep one handy. On a project page, **OMP terminal history** lists matching saved terminal conversations when available. Open a row to import it into the project. Its **Delete** action deletes the terminal conversation, not just a shortcut to it.
- **Recents** moves a chat to the top when you send a message or a turn finishes. Opening the chat or completing a background tool does not change its position.
- In Electron, press Ctrl/Cmd+Shift+F to focus **Search sessions**. Ctrl/Cmd+1 opens the first visible session in sidebar order without changing what you typed. To see a truncated session title in full before opening it, hover over the title or move keyboard focus to its row with Tab.
- In Electron, **Show delegated sessions** in the sidebar or **Sessions** tile reveals agent-created sessions in project and recent history. They are hidden by default; pinned sessions and **Session tree** branches remain visible.
- Scroll up near the top of **Chat** to load older messages without losing your place. For keyboard scrolling, focus the transcript and use Page Up or the Up Arrow. **Show earlier messages** loads one page, and Home jumps to the beginning of the conversation. Scroll back to the bottom to follow new messages again.
- Chat folds consecutive tool calls and thoughts into one expandable row. The latest call stays open until the next call or reply. IRC messages appear in labeled, monospaced boxes.
- At the bottom of a chat, the transcript follows your message and the reply. Scroll up to read earlier messages without losing your place when you send. Scroll back to the bottom to resume following.
- In Electron, expand a tool call to scroll through its output. Live output follows the newest line until you scroll up. Scroll back to the bottom to resume following. Earlier lines are slightly muted, and completed calls open at the top.
- Use the **Session tree** tile (**Add tile → Session tree** in Electron) to navigate related conversations and delegated child branches. Expand or collapse session branches, click **Open** to switch to another branch, **Fork** on a turn to start a separate branch from that point, or **Rewind** to go back to an earlier turn and restore its prompt into your composer (or a fresh draft on recovery). Read the rewind dialog before confirming; don't rely on a conversation rewind to reverse external changes. **Import native session…** and **Export session as native file** are for supported harness formats, not general transcript conversion. See [Data and backups](data.md) before deleting or moving history.
- In Electron, open **Sessions** or **Projects** from **Add tile** (+). **Sessions** gives a searchable list with pin, move, rename, delete, native file import (via the system open dialog), and native/XML export (via the system save dialog). **Projects** lists each project's folder path and session count, lets you create projects, change a project's folder, edit shared instructions, pinned files and digest model, toggle which project sessions share digests in context, start a new chat in a project, and rename or delete projects.
- In Electron, **Settings → General → Messages while busy** chooses what Enter does during a turn. **Queue** (the default) saves a follow-up until the turn ends. **Steer** sends guidance into the running turn on harnesses that support it. For example, send “check the tests first” during a file read: the model can use the read result and your guidance together before choosing its next step. Steer does not send **Stop**. The harness controls when it takes input: OMP can leave a shell command running in the background. If steering is unavailable, use **Queue** for a follow-up instead. **Ctrl+Enter** uses the other mode for one message.
- A **Sending…** bubble uses the same dashed outline and inset as a **Queued** message. It becomes a regular chat bubble when the harness accepts it. A **Queued** message is still waiting for its turn.
- On a queued bubble, choose **Edit** to take the message out of the queue and return it to the composer with its attachments. Any newer draft text stays there too. Choose **Cancel** to discard only that queued message. Neither action stops the running turn.
- In Electron, use **Attach files** in the composer to add images, text and code, Word and Excel files, and PowerPoint presentations (including `.ppt`). Supported images, including JPEG, WebP, and GIF, show a thumbnail before you send. Non-PNG attachments keep their original format and are available to the local harness as file references; the harness may need file tools and permission to read them.
- While the assistant streams a reply or visible reasoning, **≈ tok/s** beside the working spinner estimates recent output speed from the text received (roughly four UTF-8 bytes per token). It disappears when output pauses or stops. Use **Session metrics** for reported token counts.
- In Electron chat, the latest command, edit or write opens automatically. Its shaded preview reveals incoming text token by token. Long lines end visually in an ellipsis rather than wrapping; the underlying output is unchanged. Command elapsed time stops when execution finishes. Select an activity row to collapse it or inspect an earlier call.

### Composer settings

- In a short window the message editor scrolls within the composer, leaving room for the transcript, chat controls and **Send**. Resizing the window does not change your draft.

- **Model** selects a model. For omp, **Model role** selects a configured workflow that can choose a model and effort together. A role named `plan` does not restrict tools or put the chat in Plan mode.
- For a local endpoint, open **Add tile → Models → Add provider**. Choose a unique provider ID, enter the base URL and exact model IDs, and select the server’s API. **OpenAI compatible (chat)** and **None** work for many keyless local servers. For **API key**, enter the name of an environment variable available to omp, not the key itself. Use **OAuth** for a provider that supports sign-in. Check the selector preview, save, then choose **View models**. Manage existing endpoints under **Providers**.
- Saved changes and edits to omp’s `models.yml` refresh the catalog and chat model pickers without restarting OMGUI. Select the model explicitly to switch. **Refresh catalog** requests a fresh list; if an edit fails, correct the indicated file or field and retry.
- **Chat mode** is separate from the model role. **Normal** uses the selected tool permissions. Use **Plan** when available to plan before making edits; OMGUI-managed Plan mode requires **Ask first** access. Selecting a mode does not grant more access.
- **Effort** shows the reasoning levels reported for the selected model in new, project and running chats. Open the picker to see the names before choosing. Search **Effort** in the command palette for alternatives to the current value. Models or harnesses that do not report levels may not offer an effort choice.
- **Rules** explains where this chat gets instructions and opens the rules editor. Configured files shown there are not a transcript of what the harness loaded. Rules are not permissions.
- In a local omp chat, Tab completes command names and model arguments, including a blank `/model ` argument. `/switch`, `/role` and `/effort` offer matching values when available. Use the arrow keys to highlight a result, then Tab or Enter to insert it; completing a value does not send it.

## Approvals and declines

A request that needs your input appears as a card in chat. For a tool approval, review the command or change before choosing **Allow once**, **Allow for this session** (only when offered), or **Deny**. You can add a reason when declining. Denying answers the request without authorizing it; it does not undo earlier work or necessarily stop the turn. For plan review, use **Reject** to decline the plan. Questions and forms have their own reply controls.

An approval that names a file shows the exact requested path, including any line range. In **Ask and remember**, the card says whether **Allow for this session** would remember that file, its folder, the exact target or the tool, and the choice is offered only when the harness offers that grant; a card without it asks again on the next request, and **Allow once** covers that call only. If the harness process stops while a card waits, the card settles as cancelled and says why instead of staying answerable.

In Electron, choosing **Permissions → Full access** in a saved OMP chat lets tools run without asking in **that chat only**, from the next message. Choosing it in a new chat applies only to the chat you start. Neither changes the saved OMP default. **Harness default** inherits that default: changing `[harness.approval_modes.omp]` in the desktop data directory's [`config.toml`](data.md#where-app-data-lives) applies to existing and future OMP chats that don't have their own selection, when they start or resume. Delegated chats still follow their grants.

In Electron, Tab or Shift+Tab through the controls to the approval hint or to a choice on the card you want. Number keys select a choice there; press Enter to confirm it. Reaching the hint does not answer the request, and numbers typed in a text field stay in that field. With several approvals open, focus a choice on the specific card rather than using numbers at the shared hint. Esc can deny a focused approval or reject a focused plan; outside a prompt it may close a UI layer or interrupt the turn. If you leave a session running unattended, review **Unattended prompt settings** rather than assuming it will time out. The [permissions guide](permissions.md) explains other trust boundaries.

When Oh My GUI is unfocused or running in the system tray, new requests for input can show a desktop notification with the chat name and a short summary. Start Oh My GUI with `OMGUI_NO_SYSTEM_NOTIFICATIONS=1` to turn off system notifications without changing background or tray behavior.

## Agents and Background Jobs

When a session delegates work through OMGUI, open its child's tab beside **Parent session** in Electron Chat. The child tab streams a read-only transcript without switching the selected session. It shows the child's harness, reported model, granted access and status. **Stop child** cancels that task; the transcript remains available. Choose **Open child session** to answer the child's own pending input. Use **Session tree** to see which harness owns each branch.

Use **Add tile → Live Agents** for the current session's subagents grouped under **Live**, **Idle**, and **Asleep** newest first, or **Open Agent Definitions tab** to edit the reusable definitions. In Live Agents, open **Details** where shown for information the harness reports, such as tool activity or usage; a missing field is not a zero. **Open** switches to a child session when available; **Transcript** opens an available read-only transcript viewer. **Detach**, when offered on a child run, keeps that child session open when its parent closes. This is different from moving the tile to another window. A session that delegates work can wait for a child with `task_wait`, which returns the child's result or its waiting question, and gives up after at most 25 minutes if the child is still running.

In Electron, select **Preview** on a subagent card to see the last five lines of its transcript. A tool call counts as one line. If the latest entry is a tool call, its output opens automatically. Select a tool row to show or hide its details. Previews start collapsed. **Expand All** and **Collapse All** apply across Live, Idle, and Asleep without changing the card's details or job output.

Use **Add tile → Background Jobs** for shell jobs reported by the active session, sorted newest first. Expand a row to see the output tail (with **Show all** when truncated), and check its status and exit code rather than assuming output means success. **Stop** and **Cancel** appear only when the job offers a stop path; cancelling a shell job can interrupt the turn that runs it. Neither tile is a list of every process on your computer.

Chat and Background Jobs preserve basic ANSI colors and emphasis when the harness supplies them. If the harness strips formatting before sending output, both views show plain text.

## Session Activity

In Electron, select a saved or running session and choose **Add tile → Session Activity**. Use the running, failed and pending counts to jump to the next matching record. Select a row to inspect it, or move with the arrow keys or Home/End and select with Enter or Space. Escape closes details from the timeline. **Show in Chat** scrolls to an available source. **Open pending decisions** takes you to the existing decision controls.

The timeline uses one time scale across turns. Bars show recorded intervals, rings mark starts without an end, and dots mark zero duration. Untimed rows have no mark. Overlapping steps can add up to more than elapsed wall time. **Partial** is the known amount; a dash means not reported, not zero. **Session metrics** shows the full breakdown. Context occupancy needs both numbers from one reading. Compaction rows link to a recorded summary or covered turns where available.

Choose **Compare** to select two or three visible local sessions and a baseline. Only comparable recorded readings get a delta. You can open a session's timeline without starting its harness. Session Activity does not open grant-only peer history, collect hidden prompts, monitor external processes, export session content or create a new transcript store. See the [harness coverage audit](design/session-activity.md#harness-coverage-audit).

## Side questions and Harnesses

Use **Add tile → Side questions** in Electron to ask out-of-band questions and follow-ups against a live `omp` session without interrupting its main turn. You can ask new questions, follow up on existing question cards, or **Cancel** an in-flight question. Unstarted sessions show a prompt to send a first message, and non-`omp` sessions report that side questions require `omp`.

Use **Add tile → Harnesses** in Electron to inspect registered harnesses, availability diagnostics, detected versions, and recovery hints. Use **Recheck** to probe again, **Use** to choose the default harness for new sessions, and for CLI-backed harnesses pick a specific program with **Choose program…** (a system file dialog) or return to the one on PATH with **Use default**.

## Usage

In the desktop sidebar, select **Usage** for an overview, or expand a provider and select an account to focus its quota details. Each window shows the highest reported usage independently. **0%** means a measured zero; **<1%** means positive usage that would round to zero. **Not reported** means there is no reading for that window. After a failed refresh, cached readings are marked **last reported**.

Opening **Usage** for a saved conversation also reads its **Session** spend and token totals directly from the local journal, including after restarting the app; it does not resume the model. **Not reported** is different from a measured **$0.0000** or **0 tokens**. **Partial** means some turns have no comparable reading, so the displayed number is only the known amount. Provider quota windows remain separate from the session totals.

When a provider reports saved resets that are usable now, **Use a reset** is available only while the report and its account identifier remain valid. The account row explains when a refresh is needed or the report lacks a valid credential ID; the app never guesses an account to redeem. Clicking the action consumes a saved reset, so refresh the report before using it if the account details have changed.

## Process Manager

Choose **Open Process Manager tab** in the command palette or **Add tile → Process Manager** from a pane’s **+** menu (or **Arrange layout**). The tile shows CPU, memory and process/thread counts by managed session, terminal or job, and reports task-limit hits, memory throttling and OOM kills. In the desktop workbench, the tile refreshes while visible (including when detached into its own window) and supports filtering by workload kind and sorting by CPU, memory, tasks, group or name.

On Windows, Job Objects group local sessions, ACP terminals and jobs with their descendants. The desktop stays outside the shared budget. The limits count processes, not threads, cap CPU time (100% is one core) and cap committed memory at seven eighths of physical RAM. Private commit estimates memory charged to each group; working sets measure resident pages. Process and memory limit notifications are best effort, not evidence of an out-of-memory kill. Windows has no soft throttle, PSI readings or Pause/Resume. Force Stop ends the selected tree, not other groups.

Windows checks available RAM, remaining commit and low-memory notifications even when the tile is closed. It reserves 10% of RAM plus startup estimates and holds background launches when fewer than 256 MiB remain or Windows reports low memory. Queued launches resume after stable recovery. `OMGUI_PRESSURE_MODE=shadow` observes rather than enforces admission; hard limits still apply.

On Linux with cgroup v2 and systemd user delegation, protection starts with the app and stays active when the tile is closed. Local workloads share one CPU, memory and task budget per app instance; the desktop is outside that budget. Cargo’s default parallelism follows the CPU quota without overriding user job settings. The memory budget follows available RAM and ancestor limits, leaving 10% in reserve. The throttle threshold adapts as memory changes. The emergency limit can grow while workloads are running but shrinks only when idle. The kernel or systemd-oomd can still end processes if running work grows too large.

On Linux, the Process Manager highlights the active group with the largest cgroup memory charge, which includes more than resident process memory. It shows memory and swap use against the workload budget, memory stalls (PSI), and `memory.high` throttling separately from kernel OOM kills. PSI measures time stalled, not the percentage of RAM used. A zero kernel OOM count does not rule out a userspace kill.

**Recent memory peaks** keeps up to 32 groups in memory until you quit, including exited workloads. Each row breaks down the highest sampled combined resident memory by analyzer, compiler, agent and other processes. These are estimates from process names sampled once per second. Shared pages can count more than once, short jobs can be missed, and a peak does not prove what caused an exit. No arguments, executable paths or prompts are stored in this history.

On Linux, **Hold** queues new delegated sessions, launch reviews and Jam work without interrupting running sessions or interactive sends. It can start before stalls occur when less than 256 MiB remains after reservations. Sustained memory pressure, workload reclaim with stalls or a new kernel OOM kill can also trigger Hold. After stable recovery, queued launches resume one at a time per sample. Other new managed processes may be refused; retry after recovery. Supported OMP Jam and Rust sharing extensions also check new task, shell, evaluation and debugger launches. This is not a sandbox: it cannot intercept arbitrary forks inside an already running command. Set `OMGUI_PRESSURE_MODE=shadow` before starting OMGUI to observe holds without enforcing them. Use the `workload_status` agent tool for thresholds and queue state.

If OMP disconnects, OMGUI reports a systemd-oomd kill only when the system journal confirms it for that workload. An unexplained SIGKILL is not an OOM diagnosis, and a stop requested by OMGUI is reported separately. If reopening a chat shows a pending tool-call warning, inspect the transcript and any files or external changes before retrying. A call may have taken effect even if OMP did not record its result; reopening does not resubmit it.

**Rust sharing** is off by default. In Process Manager, choose **Trust workspace…**, select a checkout and its actual `rust-analyzer` executable (not a rustup proxy), and review both paths and the SHA-256 fingerprint. Indexing can execute Cargo build scripts and procedural macros. Only enable it for projects and binaries you trust. OMGUI remembers each approved checkout and rechecks the executable before cold starts. Use **Revoke…** to remove access. After replacing the executable, revoke the old grants and review it again.

Start a new local Full-access OMP session with interop enabled. An authorized Full-access Jam or delegated session can share the index, but gets its own connection and permission checks. Restricted and sandbox sessions cannot attach. Review each worktree separately; related unreviewed checkouts do not fall back to an unmanaged server. Other projects retain their normal OMP settings. Use OMP’s usual `lsp` tool for references, navigation, diagnostics, symbols and edits. OMP still handles edit approvals and writes.

Process Manager shows the sharing state, server and consumer counts, and reasons a route was skipped or refused. Use OMP with daemon LSP v1 support (tested with 19.4.4) and the included `omgui-bridge` companion. The legacy `OMGUI_BROKER_RUST_ANALYZER` environment setting overrides desktop trust for all workspaces; unset it and restart to use workspace-specific approvals. Development builds can override the bridge with `OMGUI_LSP_BRIDGE`.

In these sessions, language servers start on demand. OMGUI turns off OMP’s own server sharing and external lspmux wrapping for the session, including other languages, so the app alone owns the Rust connection. OMP’s built-in subagents run on the main OMP thread so they use the same configuration. Conflicting Rust server overrides in project or user LSP configuration must be removed before starting the session. No personal configuration files are changed.

Compatible sessions in the same project and workspace share an analyzer. Worktrees, toolchain changes and incompatible initialization settings use separate slots. `workload_status` reports aggregate counts. Up to two servers can be active. A disconnected server slot expires after a minute idle or can be reclaimed sooner. If both slots are busy, headroom is too low, or memory pressure is on enforced **Hold**, a cold start is refused. Retry after recovery. An unavailable mux fails the request rather than launching a private analyzer. After a crash, retry the command; requests and edits are not replayed automatically.

Task counts are separate emergency limits, not a measure of memory pressure. `OMGUI_INSTANCE_PIDS_MAX` (default 8192) sets the app ceiling, subject to the ancestor budget; `OMGUI_WORKLOAD_PIDS_MAX` (default 1024, at most half the aggregate) limits one workload and its descendants. Set positive integer values before starting the app. Lower ancestor limits still apply.

**Interrupt** requests a session interrupt or sends Ctrl+C to a terminal’s foreground job. **Pause/Resume** applies to local Linux terminals only and does not release memory. **Force Stop** ends the selected workload, including detached descendants, after confirmation. Admission holds do not interrupt running sessions.

**Protection unavailable** means no limits are active. This includes Windows, macOS, and Linux sessions without delegation. Remote hosts, VM guests and external daemons such as Docker are outside the local budget.

## Jams

In Electron, select a conversation and choose **Add tile → Jam**. **Board** shows channels, threads, and member status. Open a thread to read and reply, use **New post** to start one, or filter by unread posts and mentions. **Graph** shows dependencies on a zoomable canvas, run activity, and an outline. Use the header to pause, resume, cancel, or run the graph again. Both views update while open. Choose **Jam Board** and **Jam Graph** as separate tiles to keep them side by side.

Choose **Saved jams** in any Jam tile to see graphs in the conversation’s project folder, even before a run exists. **Open** shows the saved TOML without running it. Choose **Edit TOML**, change the nodes or outcome edges, enter a new name, then **Save copy**. The original stays unchanged. To start a saved graph, choose **Run → Start run**. If the graph changed on disk, reopen it first.

When a program needs approval, review the graph, run ID, node, command arguments and working directory in **Chat**, **Decisions** or the Jam tile. **Approve and run** remembers that invocation for this Jam. **Deny** reports `denied` without running the command. Viewing or saving a graph never approves it.

Drag a graph node to save its position for that run. Click a node to inspect its definition: the agent and prompt, the program and its arguments, the shell command, or the referenced graph. Run status and outcome are shown separately.

Put the word `jammin` in a prompt to start a **jam** for that session. The lead, its delegated agents and you share a board. Agents use `board_*` tools to read it and post updates. Jam sends board context separately to the model; the conversation keeps your message exactly as you typed it.

In Electron, use **Run history** to inspect a past run without changing the active one. Open incidents appear above the toolbar with their available actions. A node waiting for local process capacity shows **Waiting for host capacity**; it starts when there is room.

Session settings take precedence over project settings, which take precedence over app defaults. Model, thinking, timeout and concurrency defaults apply to new runs; graph lookup and notice limits use the current settings. Agent nodes use their own model and thinking settings first, then their agent definition, then the effective Jam defaults, then omp's defaults. Jams search the project graph folder first (`.omp/jams` by default, relative to the lead session's working directory), then extra graph folders in order, then `jams/` in the app data folder. The per-run live node cap cannot exceed the app's global **Interop** live limit.

Jam permissions determine what needs human approval: **Ask first** asks before running unapproved programs or app actions that change things; **Auto agents** allows those app actions but still asks about unapproved programs; **Full access** allows both. Graph agent access is checked when a node starts; changing the policy does not change the native tools of a running node.

**Board.** Private channels are visible only to their members and you. Open a thread to read its content and replies. Write `@name` to mention a member. A mention or reply can reach a busy lead immediately if its harness supports steering; otherwise it waits for idle delivery. Worker pings wait until idle. For ordinary lead messages, the model gets a full unread digest at most once per `jam.digest_interval_secs` (default 600 seconds), and just the unread count between digests. No digest is sent when everything is read.

**Graph.** To reuse a multi-agent setup, save a graph as `<name>.toml` in the project graph folder, or in `jams/` in the app data folder to use it everywhere. Send `jammin <name> key=value` to run it. Each jam has at most one live run. Its graph defines nodes, outcome edges, `for_each` fan-out, `after` joins and `max_visits` limits on loops. A node can also run another graph that declares an `[interface]`. Each agent reports its outcome with `jam_done`. The app checks the graph before running it; restarting the app does not rerun finished nodes.

If a worker exits without reporting an outcome, or a program cannot start, Jam records an incident. A `failed` edge handles it automatically. Without that edge, the branch waits while other branches can continue. The lead receives a notice and a decision card: **Retry** starts another visit; **Skip as …** routes a declared outcome; **Fail node** settles the failure; **Cancel run** stops the whole graph. The lead can also use `jam_incident`. An explicit `failed` outcome or a mapped program timeout follows the graph normally and does not raise a card.

A jam can also be a folder: `<name>/<name>.jam` (the same TOML) next to the files it uses, which makes it easy to zip and share. A folder wins over a `<name>.toml` of the same name. Inside it:

- A program's `run = ["check.py", "{{args.pr}}"]` runs `check.py` from the folder when that file exists. It still runs in the session's folder, with `JAM_DIR` set to the jam folder. `.py`, `.sh`, `.ps1` and `.js` files run through `python3` (`python` on Windows), `sh`, `pwsh` and `node`. On Linux and macOS, a file with its executable bit set runs directly instead, using its shebang line.
- `agents/<agent>.md` are agent definitions for this jam and take precedence over `.omp/agents` and your own.
- Other `.jam` files are child graphs for `graph = "..."` nodes, found before graphs of the same name elsewhere.

On a bare `jammin`, the lead can write a graph for the task with `jam_graph_write` and revise it as the work goes. Applying a revision preserves retained nodes, stops removed nodes and starts new nodes whose inputs are ready. Workers can read the graph but cannot revise it.

In an agent node's TOML, set `model` to an omp selector such as `provider/id` or `@slow`, and `effort` to a thinking level such as `high`. `access` defaults to `read-only`. Choose `ask` for omp's native tool approvals, `edits` to allow file edits automatically but still ask before shell commands, or `full` to allow file edits and shell commands automatically. The lower of the lead's and the board's permissions sets the cap. Requests above that cap are rejected, not downgraded.

`full` uses the regular omp tool set, including Bash for Git and `gh`; repository credentials and explicit tool restrictions still apply. With `ask` or `edits`, project MCP servers, extensions and language servers do not start automatically: they can execute code before omp asks. If an inherited Bash allow rule or cached approval mode would bypass a required prompt, the node refuses to launch. Local `read-only` omp nodes can research with `read`, `grep`, `glob` and `find` when omp supports an exact read-tool list and the lead's filesystem authority is known; otherwise they have only the app-provided tools.

Agent nodes accept `execution = "auto"` (the default), `"native"`, or `"session"`. On Linux x86-64 and ARM64, OMGUI can run native `read-only` workers under a compatible stock OMP lead (currently 19.4.4), with the same working directory and no worktree isolation. The bundled launcher is loaded for the lead, not installed globally. Auto selects a native worker only after the launcher is ready and the node’s requirements match. Otherwise it uses a separate CLI session and `jam_graph` reports why. `"native"` rejects an incompatible launch instead of falling back.

A native node shares the lead’s process and lifetime, not its board identity or tools. It reports `jam_done` as its own board member. Set `independent = true` or `execution = "session"` for work that must outlive the lead. Lost native attempts are not replayed as new CLI sessions.

Set `isolation = "worktree"` to start an agent node in a separate, detached Git checkout. This separates its changes from the lead session's checkout; it is not a sandbox and does not restrict what the agent's tools can access.

To start an agent node in a checkout that already exists, set `cwd` to its path: absolute or relative to the lead session's folder, with templates such as `cwd = ".claude/worktrees/issue-{{args.issue}}"` or `{{item}}` under `for_each`. The folder must be a checkout of the lead's repository (the main checkout or one of its `git worktree`s); otherwise the node fails when it starts. `cwd` cannot be combined with `isolation = "worktree"`, and program nodes still run in the lead's folder. Like isolation, it sets where the agent starts; it does not restrict what its tools can access.

A node can run a program instead of an agent, so the next step depends on a deterministic check such as a test run. Set `run = ["cargo", "test"]` (arguments, no shell) or `run = "make check"` (a shell command), list its `outcomes`, and map exit codes with `exit = { "0" = "pass", "*" = "fail" }`. By default, exit code 0 gives the first outcome and any other code gives the second. A program can instead print a JSON line such as `{"outcome": "fail", "summary": "…"}` as its last output line. The program runs in the session's folder with `JAM_*` environment variables for the run's arguments and earlier results, and its outcome and output are posted to the board. Unless the jam has **Full access**, a program needs approval for its exact command and folder. Commands you add or change yourself and then apply count as approved. Any other command waits on its node with **Approve and run** and **Deny**; denying ends the node with the outcome `denied`, which an edge can branch on.

While a node runs, its box in the graph (and its row in **Outline**) shows what it is doing. An agent node shows the status it set with `board_status`, or else its latest tool call or line of reply. A program node shows its latest status line: a stdout line that is a JSON object with a `status` string and no `outcome`, such as `{"status": "tests", "step": 2, "steps": 5}`. With `step` and `steps`, the node also draws a progress bar. Status lines printed in quick succession show only the latest, a few times per second at most.

## Layout and shortcuts

On Linux, the main window shares its top row with the tile tabs. Drag the empty space beside the tabs to move the window, or drag an edge to resize it. In compact mode, drag the space beside **Manage tiles**. Detached tiles keep their own title bars.

Open a tile through the command palette (for example, **Open Files tab**, **Open Diff tab** or **Open Terminal tab**) or the **Add tile** (+) menu. Group tiles as tabs or split the focused pane with **Split pane left**, **right**, **up** or **down** (Ctrl/Cmd+Left, Right, Up or Down), drag tabs to rearrange them, and resize split panes with their divider. Use **Open in a window** to move a tile into a separate window and **Reattach** to put it back. If layout editing is locked, use **Unlock tile layout** in the palette. **Reset layout** restores the default arrangement for the current profile. For custom panels rather than built-in tiles, see the [scripted tile reference](tiles.md).

In the desktop workbench, open **Arrange layout → Layout templates** or search for **Layout templates** in the command palette. You can also find them under **Profiles → New profile**. Enter an optional profile name, then choose a preview:

- **Development** puts Files in the left quarter, with Chat above Terminal on the right.
- **Code review** puts Chat in the left third and Diff in the remaining space.
- **Blank** opens one empty pane. Select **Choose a tile** to fill it.

Each choice creates and switches to a new profile. Resize, move or replace tiles as usual; choosing the same template again starts from its original proportions. To return to the previous layout, open **Add tile → Profiles** and select **Switch** beside the previous profile.

In the desktop workbench, choose **Arrange layout → Split horizontally → Notes** on Chat to keep a project note beside the conversation. **Add tile → Notes** opens it as a tab instead. Choose a project in Notes, edit, and click **Save**; no session is required. Leave **Use notes as agent context** unchecked to keep the note private, or check it and save to share it with new chats in that project.

Closing just the Notes tile keeps its draft in the workspace. If you close the desktop window or quit with an unsaved note, the app names the project and offers **Save**, **Discard**, or **Keep editing**, even when the tile is hidden or detached. Only **Save** applies changes to **Use notes as agent context**. If a save fails, keep editing to return to the draft.

If the note changed on disk after you opened it, Save won't overwrite the newer version. You can still select and copy your draft. **Reload saved notes** replaces the unsaved text and sharing setting with the saved versions.

Use **Add tile → Peers** to run this node's peer endpoint and manage who can reach what. The tile starts the node on first use and keeps it running while the app is open; **Restart endpoint** applies saved network settings. Add peers by public key or from **Discovered nearby**, filter and sort the list, rename or remove a saved peer, and pick a peer to create, renew or revoke grants. A grant chooses one resource (a prompt, session, configured SSH host, sandbox or folder), a permission (view, suggest, drive or fork), a lifetime and whether re-sharing is allowed; folder grants use **Choose folder…** and a host folder dialog, and SSH grants require an explicit confirmation. **Shared with you** lists sessions a peer shares: **Open** follows one in this app, or **Fork to this node** copies it into a new local session. **Shared folders** opens a read-only or read-write browser over the peer's folder. **Tailscale** offers off, system and built-in modes, a tailnet scan, and a sign-in link or auth key for built-in mode. Copies of node keys and login links go through the host, never renderer clipboard access.

In **Settings → Web app**, turn on **Serve the app to browsers on my Tailscale network**, open the private address on your phone, and approve the matching pairing code on your computer. The switch keeps its setting when Oh My GUI restarts or updates. When it is on, the web app starts as soon as Tailscale is available. Keep the computer awake and Oh My GUI running.

If the phone sleeps or switches networks, the web app reconnects when it can reach the computer again. Leave the page open so the current draft stays in place. If a send loses its connection before confirmation, check the transcript before sending it again.

**Add tile → Peers screen** is the same Peers tile, but while a shared folder or a followed remote session is open it shows that instead of the management panel. Both tiles read the same workspace state, so they survive a renderer reload and stay usable when moved to a separate window. A followed session shows its replicated transcript, pending decisions and a composer when the peer's grant allows driving; view-only grants show the transcript without a composer.

Use **Add tile → Remote shell** for a login shell on a host already configured under remote hosts in the omp config (listed in **Configs → Tools & MCP**). The tile never starts a local shell: it opens the configured host over the SSH transport, shows the host key for you to trust or reject, and keeps the shell open across a renderer reload or a detached window. Enter one command line at a time, or use **Interrupt (Ctrl+C)** and **End input (Ctrl+D)**. Unconfigured or unreachable hosts report an error; there is no local fallback.

From a project conversation, open **Files**, **Diff** or **Terminal** in the same menus. Files previews text without sending it to Chat. In Electron, hover over a truncated file or folder name, or move keyboard focus to its row with Tab, to see the full name before opening it. Close the project tile to return to your draft.

On Windows and Linux, **Diff** shows read-only changes in the selected chat’s registered folder. **Staged** compares the last commit with the index. **Unstaged** compares the index with the working files, so a file you edited again after staging appears in both groups. Git-detected renames show both names, binary changes show a label instead of line counts, and **Untracked** lists new paths without a patch. Choose **Refresh diff** after editing. You need Git on the app’s PATH and Git metadata inside the project, not a linked worktree. If the chat’s folder is missing or no longer matches its registration, Files and Diff report an error rather than opening another folder.

The local **Terminal** requires Linux. It starts only after you request a shell and confirm its folder. Commands run locally with your user permissions, one submitted line at a time (no full-screen terminal programs).

Ctrl/Cmd means Ctrl on Windows and Linux, Cmd on macOS.

| Shortcut | Action |
| --- | --- |
| Ctrl/Cmd+K | Open the command palette from outside text fields. In Electron you can also open **Command palette** in the composer controls. Use Up/Down, Enter and Esc to navigate, run or close it. |
| Ctrl/Cmd+N | Start a new session. |
| Ctrl+Tab / Ctrl+Shift+Tab | Go to the next / previous sidebar session. |
| Ctrl/Cmd+1 (Electron) | Open the first visible sidebar session without changing the search. |
| Ctrl/Cmd+Shift+F | Focus sidebar session search. |
| Ctrl/Cmd+L | Focus the composer. |
| Ctrl/Cmd+B | Toggle the dock. |
| Enter / Shift+Enter in the composer | Send / insert a newline. |

## Next-prompt prediction

After a turn finishes in the session you're viewing, a small model (OMP's `@smol` role) guesses your next message, and the empty composer shows it in place of the placeholder. **Tab** or **→** inserts it without sending; **Esc** dismisses it. Typing the start of it shows the rest as ghost text. Each finished turn makes one extra small-model request; turn it off with **Predict my next prompt** in **Settings → General**. **Prediction alternatives** (off by default) asks for up to four different guesses, most likely first: a draft shows the first one it begins, and after inserting one, **Tab** swaps in the next (the composer shows how many more there are).

## Files and Surfaces

In desktop Chat, paste or attach PNGs and send them with or without text. Previews appear in the message, including when you reopen the session. Click a preview or focus it and press **Enter** to inspect the full image. Press **Esc** to return to the preview. Inspection does not resend the prompt.

For assistant Markdown, a PNG image reference and an ordinary link to the same PNG each have their own **Open** button when the file is available inside the local session folder. If it is missing, restore the file and choose **Retry**. Chat does not fetch remote images or open a system viewer.

Adjacent previews in an assistant reply sit side by side when they fit at the current Chat zoom. They stack in one column when you zoom in or narrow the Chat pane.

- In Electron, **Files** and **Diff** follow the selected chat, not the last project you viewed. They require a local chat whose working folder still matches its saved project. If you reopen a chat without a matching project folder, these tiles are unavailable rather than showing a different checkout. In a macOS source build, **Files** and file search run in a sandboxed helper, `omgui-files`, which `npm run build:native` places beside the addon; without it, projects show as unavailable. In the native workspace, **Files** can open an editable text file; save with Ctrl/Cmd+S. Text files over 1 MiB are read-only; binary files and files over 8 MiB don't get a text view. If the disk file changes while you have edits, choose **Reload** or **Keep mine**.
- **Open document surface** opens the Surfaces launcher. Use the **Document** section to choose a PDF, XLSX/XLSM, DOCX, PPTX, PNG, JPEG, GIF, WebP or BMP file. This is a viewer, not an Office editor; documents are rendered inside the app for local scrolling and zoom. File changes can reload an open document. Supported file links in chat or the Files tile open in Surfaces; HTML files can open in the browser when available.
- **Open browser surface** opens the launcher's **Browser** section. Enter a URL and choose **Open**. This uses Chrome or Chromium detected by the app, not an existing personal browser tab. The launcher reports when no browser is found. **Headless screencast** is available with a detected browser; **Headed on a virtual display** requires the virtual-display prerequisites and is disabled if unavailable.
- The launcher also offers **VM or desktop (VNC)** for a reachable VNC server you already have, and **From MCP servers** for servers that declare a surface. Neither creates a VM. Session-owned surfaces follow the session they were opened for. Pixel surfaces do not expose page contents as screen-reader text.

In the desktop workbench, choose **Add tile → Surfaces** from a pane's **+** menu. The tile shows the surfaces open for the selected session (and those shared with every session) as tabs, with **Open…** for the launcher and **Close** for the shown surface. The browser opens only http and https pages; **Open a file…** asks for the document or HTML file in the system's open dialog. Click a live browser or VNC surface to send it the pointer and keyboard; it follows the tile's size. Documents scroll and zoom in the tile, reload when the file changes on disk, follow links to other pages, and open web links in your browser. Surfaces stay open while you reload the window, detach the tile, or switch sessions; they close with **Close** or when the app quits. The desktop tile doesn't yet show slide animations, speaker notes or a document's source. Sessions whose harness takes MCP servers can open and drive these surfaces, so their agent's tabs appear here as they are opened.

With a document open in **Surfaces**, focus the tile and press **Ctrl +** or **Ctrl −** for the same zoom as its buttons. This changes only the document, not the Chat pane or other tiles.

## Settings, profiles and themes

Use **Settings** for app-wide choices: **General**, **Peers & sharing**, **Harnesses**, **Interop**, and **Updates**. **Configs** shows harness-oriented pages such as model roles, agents, skills, rules and **Tools & MCP**. Use **Appearance settings** for the current profile's theme and visual overrides, and **Profiles settings** to manage layouts, appearance, buttons and scripted tiles as a set. Profiles are workspace setups, not separate accounts or session backups.

In Electron, each **Settings** section opens at the top. Open **Harnesses** and **Peers** from **Add tile**; scrolling one does not change the other, even when both are tabs in the same pane.

In Electron, open **Add tile → Profiles** to list profiles, switch, duplicate, make a chat-first preview, rename, delete, import and export archives, or open the active profile's folder. **Switch** saves the outgoing layout only when you changed it, then applies the profile's layout and theme; an untouched profile keeps its stored detached windows and tabs. **Save current layout** stores the Electron tiles in the active profile so the Rust app opens the same layout; **Apply saved layout** restores it without switching profiles.

Open **Add tile → Buttons** to run and edit the profile's button bars. A **Topbar** bar appears in the chat header, a **Composer** bar beside the composer controls (the bar with ID `pinned` comes first), and a **Tile** bar in the Buttons tile itself. Buttons compile through the same Rust action compiler as the Rust app and run their actions through Electron's own controls. Steps with no Electron equivalent are listed in the editor with the reason and stop the whole run before anything happens. Inline Rhai scripts and script files under the profile's `scripts/` folder also run locally; the compiler checks them on each run. Local `shell:` steps ask for confirmation with the exact command and working folder, then the main process shows its own system dialog for the same retained command and folder. A button from an imported profile asks before its effects run; the main process rechecks that plan's window, expiry and allowed commands before any imported effect starts. Each approved run is one-shot: Electron does not record standing button approvals. The **Keyboard shortcuts** list also shows each profile button shortcut with its run eligibility.

In Electron, **Settings → Appearance** shows the **Active profile** by name. Use **Theme** to select a built-in or a TOML theme. The selection and overrides belong to the active profile. A change in Settings, or an edit to the active theme or one of its parents on disk, repaints the open workspace and detached tiles without discarding drafts or restarting.

If a missing or invalid theme file forces a fallback to **System**, **Theme notices** explains what failed. The profile keeps its saved choice, and repairing the file restores that theme without another save.

Choose **Aurora Glass** for dark graphite panes with frosted controls and subtle edge highlights. Turn on **Plain background** to keep the dark palette without the gradient or translucency.

Focus a tile and press **Ctrl +** or **Ctrl −** to zoom it without resizing the pane or changing other tiles. In **Chat**, this resizes the transcript text, inline previews, and draft; **Settings → Appearance → Text size** shows the saved percentage and can reset it to 100%. In **Surfaces**, documents use the same zoom as the **Zoom in** and **Zoom out** buttons.

In Electron, **Chat line length** sets the reading width independently of text size. Enter 20–480 characters and select **Apply line length**. The transcript and composer fit the available pane even when the window is narrower. **Reset line length** restores the theme default.

If you leave **Appearance** with an unapplied edit, choose **Apply**, **Discard**, or **Continue editing**. Your draft message and any settings you already saved stay as they are.

In the Rust app, **Appearance → Chat transcript** also offers **Chat line length**. Turn on **Expand all thoughts and tool calls** to open activity details by default; individual rows can still be collapsed. Both settings apply across profiles.

Try a theme by saving `harbor.toml` in the [themes folder](themes.md#where-theme-files-live):

```toml
base = "dark"
name = "Harbor"

[color]
accent = "#8ac7ff"
```

Choose **Harbor** in Electron's Theme selector (or **Theme: Harbor** in the Rust command palette). If the profile already overrides the accent, reset that override in **Appearance** to see the file's value. **Export resolved theme** saves the current resolved values. See [Themes](themes.md) for the schema, assets and inheritance rules.

### Try a harmless shell button and its import prompt

1. In the palette, run **Profiles settings**. In **New profile**, enter `Button demo` in **Profile name…** and click **New from current**. Click **Switch** on the new row; creating the copy does not activate it.
2. Run **Open Buttons tab** in the palette. Click **New button**, enter `Print hello` in **Label**, and select **Steps**. Type the single step below in the empty field and press Enter or click **+**. Valid edits save automatically. To place the button in the top bar, use **Bar id** `hello-bar`, select **Topbar**, click **Add bar**, then check `hello-bar` in **Bar membership**. The bar is optional: the palette offers **Button: Print hello** either way.

   ```text
   shell: echo Hello from OMGUI
   ```

3. Click **Test run**. In Electron, confirm the exact command and working folder first; in the Rust app, expect the notice directly. This uses the workspace folder and the host shell (`cmd` on Windows, `sh` elsewhere); it only prints text. Button shell actions do not go through a harness's normal tool approval card.
4. With `Button demo` active, run **Export profile…** (or **Export…** in **Profiles**) and save the `.omgui-profile` archive. Run **Import profile…** (or **Import…** in **Profiles**), choose that archive and click **Switch now** in the import notice. Importing doesn't execute the button. Review any other controls inherited from the original profile before running them.
5. Invoke **Button: Print hello** in the imported profile. In Electron, the confirmation shows the exact shell command, working folder and other effects; **Cancel** stops this run and **Run once** runs it and asks again next time. In the Rust app's **Approve imported script**, confirm that **Shell command** shows `echo Hello from OMGUI`; **Run once** runs it once and **Trust this code** remembers approval for that button's exact source, including future commands or prompts it generates. Editing the step changes what is trusted. Electron never stores that standing approval.

Imported buttons ask before untrusted code runs shell commands or sends prompts; this is not a blanket lock on all button actions. In Electron, any button from an imported profile asks before its prepared effects run. Imported scripted tiles have a separate enable step and effect approvals; see [scripted tile trust](tiles.md#trust). Only import controls you can review. A profile archive is not an export of your session history or instance state.

### Configure delegation

In **Settings → Interop**, turn app session tools on or off for supported harnesses and choose which harnesses can be delegation targets. Injection takes effect on new or reopened sessions. Turning interop or a harness's injection off also blocks calls from already-open sessions. Disabling a target prevents new delegations to it; it does not stop a child that is already running.

Use **Delegation limits** to cap nesting depth, live delegated children per parent and live work across the app. A zero limit blocks new work subject to that limit. These settings do not cap ordinary native omp `task` workers. An app delegation made from an omp worker still counts against its owning session. Jam graph work shares the global live limit.

Targets must be available and able to enforce the granted access. A compatible omp can be a target. The OpenCode server adapter cannot isolate app session tools by session.

On Linux, **Allow Claude Code as a delegation target** and **Allow Codex as a delegation target** let another session send work to your installed CLI using its own sign-in and quota. Both switches start off. Use `interop_capabilities` to see the verified levels for your installed version and the current caller. An unverified version can still run ordinary sessions. Grant **Full** only for trusted projects: commands can run without asking and change files outside the workspace.

Review any repository startup files before the child launches. Changes invalidate that approval. If a saved child needs a new review, start a new delegation. The parent can answer questions, not approvals. Restricted Claude Code and Codex children receive no app tools; a Full child can use them only when injection is also enabled.

**Antigravity** uses the official `agy acp` and your CLI sign-in, including personal Google accounts. Three switches start off. **Inject session tools for Antigravity** lets new or reopened sessions delegate read-only work. **Use Antigravity permissions for delegation** lets those sessions grant up to Ask (`default`), Edits (`accept-edits`) or Full (`auto`) when you select a mode. **Allow Antigravity as a delegation target** lets other sessions start Antigravity tasks using your quota. It does not turn on the other two switches.

On `agy` 1.5.25 through 1.5.x, Read-only children run without MCP servers. Outside that verified range, Antigravity refuses Read-only delegation and treats Edits and Full as Ask without app session tools. This prevents a child from passing on permissions it cannot use itself.

Claude Code and Codex delegate at most Read-only by default. **Use Claude Code permissions for delegation** and **Use Codex permissions for delegation** are separate opt-ins: each lets the harness delegate up to the mode or preset you selected, as confirmed by the active session. Full access can let children edit files and run commands without asking. The switch does not enable tool injection or make the harness a target.

For Codex, choose **Read only**, **Ask**, **Auto** (the default), or **Full access** under **Permissions** before starting a session. **Full access** requires confirmation and removes the sandbox. To change a running Codex session's preset, close it, select the new preset, then resume. A one-time command approval does not change the preset or grant broader delegation access.

## Tools and MCP

In Electron, reconnect after changing a project's tool settings or moving a live session to another project. Its existing workspace tools stop accepting new calls when their project or settings change. OpenCode can use its own MCP configuration, but Electron does not inject workspace tools into OpenCode: its registrations are shared by folder rather than scoped to a session.

Open **Show tools** or **Configs → Tools & MCP**. The page has five sections with a shared filter and a project picker for tool toggles: **Built in** shows app tools, including `sandbox_task`, and the selected harness’s tools where it reports them. **MCP servers** lists registered servers, their live status and tools. Use **Add server** for a **stdio** command or an **HTTP** URL, or **Import** from `.claude`, `.cursor` and `.codex` to review discovered entries before importing. Imported servers stay disabled until **Start**, which confirms before running a local program. Only register trusted commands or URLs: a stdio server runs a local program. **Plugins** reads each harness’s installed plugins when you open it and loads marketplaces or catalogs only when you ask; **Refresh** reloads what was already loaded. Install, update, enable, disable and remove show the exact command a harness will run, and only **Confirm** runs it. **Remote hosts** imports `~/.ssh/config` or adds hosts by hand, then controls each host’s allowed paths, read-only mode, command access and audit log; saving more access asks for confirmation. **Peers** shows which tools each peer’s grant allows. Servers report their status while the page is open; use **Refresh** after changing harness configuration elsewhere. The Sandbox settings in **Built in** share their status with the Sandbox tile. **Check again** rechecks prerequisites without discarding your draft; **Save sandbox settings** shows a confirmation. In Electron, **Add tile → Tools** opens the same page as a tile and **Add tile → Sandbox** opens the Sandbox card in its own tile. See the [OMP tools bridge](omp-tools-bridge.md) for how compatible non-OMP harnesses can use selected OMP tools, and its limits. Installed language servers and debug adapters are still required for the tools that use them.

For OpenCode, **Plugins → Install by exact source** uses OpenCode's native configuration, not an OMGUI installer. Pick the project or user scope, then review the exact npm package or local source and config change. Use **Update** or **Remove** on a configured row to change only that scope. Project scope is not a sandbox: OpenCode can execute plugin code when it starts. **Configured; load not verified** means the source is in config; restart OpenCode and check its native diagnostics before relying on the plugin.

Open the Electron **Sandbox** tile to configure providers, check their prerequisites, and review recent `sandbox_task` results. The tool is available to eligible local, top-level omp sessions in **Full access** using an omp version that supports restricted workers. The agent chooses one of the providers that passed its launch checks. Save changes and start or reconnect the session to pick up the new settings. The desktop refuses worker approval requests and does not offer SSH or peer sandboxes.

- **Local** runs commands on this machine without an OS sandbox.
- **Docker** needs a local Linux daemon, the sandbox stub, and a compatible image already in the daemon's image store. Use a trusted image that can run the stub and includes `/bin/sh` and `tar`. Network access is off unless you enable it in the Sandbox tile.
- **QEMU** uses a raw x86-64 Linux guest disk and, optionally, a separate Linux kernel. **Firecracker** uses a Linux x86-64 host with KVM, a guest kernel, and a raw root filesystem. Supply trusted guest files with absolute paths. Each guest must start the matching sandbox stub on its first serial port; no guest or hypervisor is downloaded automatically. The desktop configures neither VM with network access. A provider's prerequisite check does not boot the guest.

Request **isolation** in the task to work in a separate Git checkout and return a patch. On Linux or macOS, OMGUI prefers an installed [ovnfs](https://github.com/stencil-hq/ovnfs) when creating the checkout. An ovnfs mount failure stops the run; without ovnfs, OMGUI uses a Git worktree or clone. Review the result in **Sandbox**, then choose **Apply patch** to change the original checkout. Without change isolation, successful Docker and VM changes are copied back to the workspace and Local commands use it directly. Closing the parent session cancels its worker runs; it does not undo changes already made without isolation.

## Accessibility limits

Use the palette and shortcut list for keyboard navigation. In settings, **Reduce motion** lets you follow the system preference, always reduce motion or keep animations enabled. See [Accessibility](accessibility.md) for keyboard and screen reader guidance.
