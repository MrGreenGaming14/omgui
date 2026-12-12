# GUI parity inventory (`crates/omgui` @ 2cbc690e)

> **Historical inventory, preserved at `a0bd80b3`.** The row anchors refer to the original `2cbc690e` baseline, not the Electron desktop. Use them to compare behavior, not as current source paths or implementation guidance.

This file lists every user-visible interaction of the old iced GUI crate `crates/omgui`, so the rewrite can be checked row by row. Each row has a globally unique id `P<n>`, the user action, the observable effect (with exact notice text where the old code shows one), and an anchor `path:line` relative to `crates/omgui/src/`. Rows that mark behaviour present in code but reachable from no control say `dropped: unreachable` with evidence. Notice helpers: `ctx.notify(text)`; `ctx.report(what, r)` → `{what}: {error}`; `read_config(what)` → `Can't read the {what}: {error}`; `edit_config(what, …)` → `Can't save the {what}: {error}` (`area.rs:112-130`). `Primary` = Cmd on macOS, Ctrl elsewhere. Some interactions appear in more than one section, seen from different sides (for example a control in §4 and its lifecycle effect in §7); each such row must be satisfied.

| Section | Rows |
|---|---|
| 1. Commands | 73 |
| 2. Keys | 83 |
| 3. Screens and tabs | 64 |
| 4. Per-screen controls | 473 |
| 5. Composer | 102 |
| 6. Transcript and decisions | 77 |
| 7. Session lifecycle | 246 |
| 8. Startup and shutdown | 54 |
| **Total** | **1172** |

## 1. Commands

| P | id | title | keys | slash | listed | owner | anchor |
|---|---|---|---|---|---|---|---|
| P1 | `session.new` | New session | Primary+N | `/new` "Start a new session" | Always | app | app/keys.rs:40 |
| P2 | `panel.toggle` | Toggle right panel | Primary+B | — | Always | app | app/keys.rs:43 |
| P3 | `panel.agents` | Open Agents tab | Alt+A | — | Always | app | app/keys.rs:48 |
| P4 | `session.interrupt` | Interrupt session | Esc (Esc is intercepted first by `app.rs::escape`, see §2) | — | Always | app | app/keys.rs:49 |
| P5 | `project.tabs.toggle` | "Show project tabs" / "Hide project tabs"; toggles shell project tabs and saves `config.project_tabs` (notice `Can't save the settings: {error}`) | — | — | When (title by state) | app | app/keys.rs:50 |
| P6 | `palette.toggle` | Command palette | Primary+K (runs even while palette open) | — | Always | app | app/keys.rs:57 |
| P7 | `tab.<id>` | "Open {title} tab" per listed-able panel tab except `agents` and `notes`; hint = Primary+Alt+n by tab position | (hinted Primary+Alt+n) | — | Each | app | app/keys.rs:58 |
| P8 | `theme.<key>` | "Theme: {label}" per `kit::theme::THEMES`; sets theme + saves `appearance.theme`; bad key → notice `Unknown command theme.{arg}` | — | — | Each | app | app/keys.rs:60 |
| P9 | `session.next` | Next session (wraps; empty → notice `No sessions yet`) | Ctrl+Tab | — | Always | app | app/keys.rs:67 |
| P10 | `session.previous` | Previous session | Ctrl+Shift+Tab | — | Always | app | app/keys.rs:68 |
| P11 | `project.tab.next` | Next project tab | Primary+PageDown | — | Always | app | app/keys.rs:69 |
| P12 | `project.tab.previous` | Previous project tab | Primary+PageUp | — | Always | app | app/keys.rs:70 |
| P13 | `composer.focus` | Focus the composer (closes a screen; no session → notice `Start or open a session to type a prompt`) | Primary+L | — | Always | app | app/keys.rs:71 |
| P14 | `sidebar.search` | Search sessions (focus sidebar search) | Primary+Shift+F | — | Always | app | app/keys.rs:72 |
| P15 | `focus.next` | Focus the next field | Tab | — | Always | app | app/keys.rs:73 |
| P16 | `focus.previous` | Focus the previous field | Shift+Tab | — | Always | app | app/keys.rs:74 |
| P17 | `keymap.show` | Keyboard shortcuts (palette opens on shortcuts list) | Primary+/ | — | Always | app | app/keys.rs:75 |
| P18 | `sidebar.tools` | Show tools (tools::Message::Open) | — | — | Always | app | app/keys.rs:77 |
| P19 | `sidebar.peers` | Show peers (peers::Message::Open) | — | — | Always | app | app/keys.rs:78 |
| P20 | `session.goto.<n>` | "Go to session: {title}" per sidebar session (Pinned then Recents); missing → notice `There is no session {n} in the sidebar`; non-number → `Unknown command session.goto.{n}` | Primary+1…9 | — | Each | app | app/keys.rs:79 |
| P21 | `sidebar.pin` | "Pin session" / "Unpin session" for the active session; none → notice `Open a session to pin it` | — | — | When (active session in sidebar) | app | app/keys.rs:95 |
| P22 | `composer.mode.<mode>` | "Mode: {mode}" per `SessionMode::ALL`; bad → `Unknown command composer.mode.{arg}` | — | — | Each (active session only) | app | app/keys.rs:107 |
| P23 | `composer.effort.<effort>` | "Effort: {effort}" per composer efforts; bad → `Unknown command composer.effort.{arg}` | — | — | Each (active session only) | app | app/keys.rs:112 |
| P24 | `composer.model.<index>` | "Model: {model}" per composer model by index; bad → `Unknown command composer.model.{arg}` | — | — | Each (active session only) | app | app/keys.rs:117 |
| P25 | `panel.tab.<n>` | Show n-th panel tab; missing → notice `There is no panel tab {n}` | Primary+Alt+1…9 | — | Never | app | app/keys.rs:128 |
| P26 | `agents.new` | "New agent" (NEW_TITLE) — opens agent editor on a new definition | — | — | When (omp session active) | agents | areas/agents/mod.rs:395 |
| P27 | `agents.edit.<name>` | "Edit agent: {name}" per distinct agent definition | — | — | Each (omp session active) | agents | areas/agents/mod.rs:396 |
| P28 | `decisions.settings` | Unattended prompt settings (shows `decisions` screen) | — | — | Always | decisions | areas/decisions/mod.rs:151 |
| P29 | `decisions.unattended.on` | "Unattended prompts: deny approvals and reject plans after 5 min" | — | — | When (policy off) | decisions | areas/decisions/mod.rs:155 |
| P30 | `decisions.unattended.off` | "Unattended prompts: wait for someone" | — | — | When (policy on) | decisions | areas/decisions/mod.rs:157 |
| P31 | `harness.<id>` | "Switch harness: {label}" per available harness | — | — | Each | harness | areas/harness/mod.rs:208 |
| P32 | `harness.recheck` | Recheck harness availability (opens harness tab, probes all) | — | — | Always | harness | areas/harness/mod.rs:212 |
| P33 | `models.model` | Switch model… (models screen, Model page) | — | — | Always | models | areas/models/mod.rs:364 |
| P34 | `models.settings` | Model settings (Settings page) | — | — | Always | models | areas/models/mod.rs:365 |
| P35 | `models.sign-in` | Sign in… (SignIn page) | — | — | Always | models | areas/models/mod.rs:366 |
| P36 | `peers.copy_key` | Copy this node's key (clipboard + notice `Key copied`) | — | — | Always | peers | areas/peers/mod.rs:249 |
| P37 | `peers.refresh` | Check peers now | — | — | Always | peers | areas/peers/mod.rs:253 |
| P38 | `peers.scan_tailnet` | Scan the tailnet for nodes | — | — | Always | peers | areas/peers/mod.rs:254 |
| P39 | `peers.restart` | Restart the peer endpoint with the network settings | — | — | Always | peers | areas/peers/mod.rs:255 |
| P40 | `projects.open:<name>` / `projects.pin:<name>` | "Open project: {name}" and "Pin project: {name}" / "Unpin project: {name}" per project; other arg → notice `Unknown command projects.{arg}` | — | — | Each | projects | areas/projects/mod.rs:290 |
| P41 | `sandbox.refresh` | Recheck sandbox availability (shows sandbox settings, probes) | — | — | Always | sandbox | areas/sandbox/mod.rs:401 |
| P42 | `sandbox.settings` | Sandbox settings | — | — | Always | sandbox | areas/sandbox/mod.rs:405 |
| P43 | `sessions.model` | (none) — `/model <provider/model>` switches model; empty → notice `Name the model: /model <provider/model>, or pick one in the model picker` | — | `/model` "Switch this session's model: /model <provider/model>" | Never | sessions | areas/sessions/mod.rs:351 |
| P44 | `sessions.role` | (none) — `/role <name>` switches to an omp model role | — | `/role` "Switch to one of omp's model roles: /role <name>" | Never | sessions | areas/sessions/mod.rs:360 |
| P45 | `sessions.import` | Import native session… (shows import screen) | — | — | Always | sessions | areas/sessions/mod.rs:362 |
| P46 | `sessions.compact` | (none) — `/compact [instructions]`; first spec with this id, so the palette id also runs it | — | `/compact` "Summarize the session and continue with the summary" | Never | sessions | areas/sessions/mod.rs:366 |
| P47 | `sessions.fork` | Fork session | — | `/fork` "Fork the session into a new one" | Session | sessions | areas/sessions/mod.rs:368 |
| P48 | `sessions.compact` | Compact session (palette row) | — | — | Session | sessions | areas/sessions/mod.rs:372 |
| P49 | `sessions.plan` | "Enter plan mode" / "Leave plan mode" (toggles SessionMode Plan/Normal) | — | — | When (active session) | sessions | areas/sessions/mod.rs:373 |
| P50 | `sessions.mode.plan` | (none) — enter plan mode | — | `/plan` "Plan mode: read only until you approve a plan" | Never | sessions | areas/sessions/mod.rs:381 |
| P51 | `sessions.mode.normal` | (none) — leave plan mode | — | `/normal` "Leave plan mode" | Never | sessions | areas/sessions/mod.rs:383 |
| P52 | `sessions.delete` | Delete session (active) | — | — | Session | sessions | areas/sessions/mod.rs:385 |
| P53 | `sessions.export` | Export session as native file | — | `/export` "Export the session as a native file" | Session | sessions | areas/sessions/mod.rs:389 |
| P54 | `sessions.export-xml` | Export session as XML (debug) | — | `/export-xml` "Export the session as XML for debugging" | Session | sessions | areas/sessions/mod.rs:393 |
| P55 | `sessions.import` | (duplicate id, slash only) shows import screen | — | `/import` "Import a native session" | Never | sessions | areas/sessions/mod.rs:397 |
| P56 | `sessions.role.<role>` | "Model role: {role} ({first model \| no model})" per omp role | — | — | Each (active session) | sessions | areas/sessions/mod.rs:401 |
| P57 | `surfaces.browser` | Open browser surface (opens launcher) | — | — | Always | surfaces | areas/surfaces/mod.rs:199 |
| P58 | `surfaces.document` | Open document surface (opens launcher) | — | — | Always | surfaces | areas/surfaces/mod.rs:200 |
| P59 | `surfaces.vm` | Open VNC surface (opens launcher) | — | — | Always | surfaces | areas/surfaces/mod.rs:201 |
| P60 | `tools.servers` | MCP servers (tools page, Servers section) | — | — | Always | tools | areas/tools/mod.rs:438 |
| P61 | `tools.add-server` | Add MCP server (opens empty server form) | — | — | Always | tools | areas/tools/mod.rs:439 |
| P62 | `tools.import-servers` | Import MCP servers from .claude, .cursor, .codex (shows Servers + scans) | — | — | Always | tools | areas/tools/mod.rs:443 |
| P63 | `tools.hosts` | Remote hosts (Hosts section) | — | — | Always | tools | areas/tools/mod.rs:447 |
| P64 | `tools.import-hosts` | Import Remote hosts from ~/.ssh/config | — | — | Always | tools | areas/tools/mod.rs:448 |
| P65 | `tools.shell.<host>` | "Open a shell on {host}" per configured remote host | — | — | Each | tools | areas/tools/mod.rs:452 |
| P66 | `updater.open` | Updates (opens updater) | — | — | Always | updater | areas/updater/mod.rs:143 |
| P67 | `updater.check` | Check for updates (opens + checks all) | — | — | Always | updater | areas/updater/mod.rs:144 |
| P68 | `workflows.new` | New workflow (editor) | — | — | Always | workflows | areas/workflows/mod.rs:332 |
| P69 | `workflows.edit.<role>` | "Edit workflow: {role}" per workflow | — | — | Each | workflows | areas/workflows/mod.rs:333 |
| P70 | `workflows.use.<role>` | "Use workflow: {role}" per workflow (picks it) | — | — | Each | workflows | areas/workflows/mod.rs:335 |
| P71 | (routing) | Palette/keymap id → `APP_COMMANDS` exact id then first `.`-prefix match, else area commands by prefix; else notice `Unknown command {id}` | — | — | — | app | app.rs:371 |
| P72 | (routing) | Composer `/name args` → app slash first, then area slash; unmatched `/x` goes to the harness as a prompt | — | — | — | app | app.rs:386 |
| P73 | (routing) | Palette lists app commands, then "Keyboard shortcuts" reference rows (disabled), then area commands; shortcut hints filled from keymap | — | — | — | app | app.rs:283 |

## 2. Keys

| P | area / screen | user action | observable effect | old anchor |
|---|---|---|---|---|
| P74 | Global | Keymap platform selection | macOS uses Cmd (LOGO) as PRIMARY; other platforms use Ctrl; chords bound with PRIMARY are rewritten per platform | shell/palette/keymap.rs:12 |
| P75 | Global | Chord matching rules | Only Ctrl/Alt/Shift/Logo count; chars lower-cased; non-latin layouts map to latin key at same physical position (e.g. Ctrl+л = Ctrl+K); modifier-only keys and Unidentified ignored | shell/palette/keymap.rs:40 |
| P76 | Global | Key repeat | Auto-repeated key presses run no keymap command | shell/palette/keymap.rs:87 |
| P77 | Global | Shortcut hint labels | Linux/Win: words `Ctrl+`,`Alt+`,`Shift+`,`Super+` + key (e.g. `Ctrl+K`, `Alt+F5`); macOS glyphs `⌃⌥⇧⌘` (e.g. `⌘K`, `⇧↩`); named keys Esc/Enter/Tab/Space/Backspace/Delete/Up/Down/Left/Right/PageUp/PageDown/Home/End (glyphs ⎋ ↩ ⇥ … ) | shell/palette/keymap.rs:60 |
| P78 | Global | Ctrl/Cmd+N | Runs `session.new` "New session": starts a new session (also `/new` "Start a new session") | app/keys.rs:40 |
| P79 | Global | Ctrl/Cmd+B | `panel.toggle` "Toggle right panel": open/close right panel | app/keys.rs:43 |
| P80 | Global | Alt+A | `panel.agents` "Open Agents tab": lists+shows `agents` panel tab | app/keys.rs:48 |
| P81 | Global | Esc (bound to `session.interrupt` "Interrupt session") | Keymap binding sends Composer Interrupt; in practice plain Esc is intercepted by app escape handler first (see Esc rows) | app/keys.rs:49 |
| P82 | Global | Ctrl/Cmd+K | `palette.toggle` "Command palette": opens palette (refreshes commands) or closes it; only key that works while palette open | app/keys.rs:57 |
| P83 | Global | Ctrl+Tab | `session.next` "Next session": next session in sidebar order (Pinned then Recents, search-filtered), wraps; none highlighted → first; empty → notice `No sessions yet` | app/keys.rs:67 |
| P84 | Global | Ctrl+Shift+Tab | `session.previous` "Previous session": previous, wraps; none highlighted → last; empty → `No sessions yet` | app/keys.rs:68 |
| P85 | Global | Ctrl/Cmd+PageDown | `project.tab.next` "Next project tab"; tabs off → `Project tabs are off; turn them on from the palette`; none open → `No project tabs are open` | app/keys.rs:69 |
| P86 | Global | Ctrl/Cmd+PageUp | `project.tab.previous` "Previous project tab"; same notices as next | app/keys.rs:70 |
| P87 | Global | Ctrl/Cmd+L | `composer.focus` "Focus the composer": closes any screen over chat; no active session → notice `Start or open a session to type a prompt`; else focuses composer editor | app/keys.rs:71 |
| P88 | Global | Ctrl/Cmd+Shift+F | `sidebar.search` "Search sessions": focuses sidebar search field | app/keys.rs:72 |
| P89 | Global | Tab (uncaptured) | `focus.next` "Focus the next field" | app/keys.rs:73 |
| P90 | Global | Shift+Tab (uncaptured) | `focus.previous` "Focus the previous field" | app/keys.rs:74 |
| P91 | Global | Ctrl/Cmd+/ | `keymap.show` "Keyboard shortcuts": opens palette in shortcuts-only mode (placeholder `Search keyboard shortcuts`) | app/keys.rs:75 |
| P92 | Global | Ctrl/Cmd+1…9 | `session.goto.<n>`: opens n-th session in sidebar order like a row click; missing → `There is no session {n} in the sidebar`; non-number → `Unknown command session.goto.{arg}` | app/keys.rs:79 |
| P93 | Global | Ctrl/Cmd+Alt+1…9 | `panel.tab.<n>`: opens n-th listed panel tab; missing → `There is no panel tab {n}`; non-number → `Unknown command panel.tab.{arg}` | app/keys.rs:128 |
| P94 | Global | Digit bindings built | keymap() appends Ctrl/Cmd+digit and Ctrl/Cmd+Alt+digit for 1..=9 after APP_COMMANDS keys | app/keys.rs:142 |
| P95 | Global | Unresolved command id | Notice `Unknown command {id}` | app.rs:379 |
| P96 | Global | Keyboard shortcuts reference rows (palette section `Keyboard shortcuts`, disabled) | Rows: "Close the palette or a screen, dismiss the focused prompt" Esc; "Prompt card: pick option 1 to 9" `1–9`; "Prompt card: confirm the pick" Enter; "Composer: send" Enter; "Composer: new line" Shift+Enter; "Composer: undo, redo" Ctrl+Z Ctrl+Shift+Z; "Composer: move in the / and @ lists, accept" Up Down Tab; "Palette: move, run, close" Up Down Enter Esc; "Go to session 1 to 9 in the sidebar" `Ctrl+1–9`; "Show right panel tab 1 to 9" `Ctrl+Alt+1–9` | app/keys.rs:162 |
| P97 | Global | Open X tab hints | `tab.<id>` palette rows show the Ctrl/Cmd+Alt+n hint of the tab's position in the panel | app/keys.rs:187 |
| P98 | Global | key_press filter | Only KeyPressed events whose status is Ignored (not captured by a widget) reach the app keymap; releases/modifier changes dropped | app.rs:729 |
| P99 | Global | Palette modal | While palette open, only `palette.toggle` resolves; every other keymap chord does nothing | app.rs:533 |
| P100 | Global | Esc (no Ctrl/Alt/Logo; Shift allowed) | Routed to escape(): closes innermost thing, steps below in order | app.rs:528 |
| P101 | Global | Esc step 1 | Palette open → palette closes | app.rs:596 |
| P102 | Global | Esc step 2 | Configs overlay showing a doc in full screen → leaves full screen only (overlay stays) | app.rs:601 |
| P103 | Global | Esc step 3 | Any overlay (Usage/Configs/Settings) open → overlay closes | app.rs:605 |
| P104 | Global | Esc step 4 | A shell pane is full-screen → toggles it back (ToggleFull) | app.rs:608 |
| P105 | Global | Esc step 5 | Decision card focused → dismisses the card (Shortcut::Dismiss) | app.rs:611 |
| P106 | Global | Esc step 6 | A screen (area) is shown over chat → closes screen | app.rs:614 |
| P107 | Global | Esc step 7 | Otherwise → interrupts the harness (Command::Interrupt), even before turn-start patch | app.rs:619 |
| P108 | Palette | Up (any capture status, while open) | SelectPrevious: previous enabled row, wraps, skips disabled, scrolls into view (section header included) | shell/palette/mod.rs:131 |
| P109 | Palette | Down | SelectNext: next enabled row, wraps, scrolls into view | shell/palette/mod.rs:131 |
| P110 | Palette | Enter | Submit: runs selected row (if enabled); palette closes; command moved to front of recents | shell/palette/mod.rs:125 |
| P111 | Palette | Esc | Close palette | shell/palette/mod.rs:131 |
| P112 | Palette | Type in search field | Query filters/ranks rows (match class, score, recency); scrolls to top; empty → `No matching commands`; placeholder `Type a command` | shell/palette/mod.rs:118 |
| P113 | Palette | Click row | Activate: runs row (disabled rows are static text, do nothing) | shell/palette/mod.rs:174 |
| P114 | Palette | Click backdrop | Closes palette | shell/palette/mod.rs:162 |
| P115 | Palette | Open | Clears query, focuses input, scrolls to top | shell/palette/mod.rs:176 |
| P116 | Composer | Enter | Submit (send prompt / run slash command) | session/composer/input.rs:239 |
| P117 | Composer | Shift+Enter | Inserts newline | session/composer/input.rs:237 |
| P118 | Composer | Enter with / or @ popup open | Accepts highlighted popup row | session/composer/input.rs:238 |
| P119 | Composer | Tab with popup open (no Shift) | Accepts highlighted popup row | session/composer/input.rs:240 |
| P120 | Composer | Up / Down with popup open | Moves popup selection -1/+1 | session/composer/input.rs:241 |
| P121 | Composer | Esc with popup open | Closes popup (remembers dismissed trigger) | session/composer/input.rs:243 |
| P122 | Composer | Esc while session busy | Interrupt: unqueues and stops turn (Intent::Stop → Command::Interrupt) | session/composer/input.rs:244 |
| P123 | Composer | IME composing | Enter/Esc/Tab/Up/Down go to IME, not bindings | session/composer/input.rs:219 |
| P124 | Composer | Keys only while focused | Bindings apply only when editor status Focused | session/composer/input.rs:212 |
| P125 | Composer | Ctrl/Cmd+Z | Undo (snapshot history) | session/composer/input.rs:226 |
| P126 | Composer | Ctrl/Cmd+Shift+Z or Ctrl/Cmd+Y | Redo | session/composer/input.rs:225 |
| P127 | Composer | Ctrl/Cmd+V | Text paste, then asks app for clipboard image; image saved & attached; failure notice `Can't paste the image: {error}` | session/composer/input.rs:229 |
| P128 | Composer | Ctrl/Cmd+C/X/A | Normal copy/cut/select-all in editor | session/composer/input.rs:230 |
| P129 | Composer | Other Ctrl/Cmd chords | Not consumed: fall through to app shortcuts (Windows AltGr=Ctrl+Alt still types) | session/composer/input.rs:232 |
| P130 | Composer | Ctrl+Backspace/Delete (Alt on macOS) with selection | Deletes only selection | session/composer/input.rs:246 |
| P131 | Composer | Cmd+Backspace (macOS) | Deletes to line start | session/composer/input.rs:249 |
| P132 | Composer | Ctrl+Backspace (Alt on macOS) | Deletes word left | session/composer/input.rs:250 |
| P133 | Composer | Ctrl+Delete (Alt on macOS) | Deletes word right | session/composer/input.rs:251 |
| P134 | Composer | Esc while a picker menu (mode/effort/model/etc) open | Closes picker (PickerClosed) | session/composer/mod.rs:828 |
| P135 | Composer | IME preedit tracking | Preedit non-empty → composing on; IME closed → off | session/composer/mod.rs:818 |
| P136 | Composer | Window focus/unfocus | Tracks focus; shimmer clock slows to 1/s when unfocused | session/composer/mod.rs:821 |
| P137 | Transcript | Ctrl/Cmd+C with text selected (no Alt/Shift) | Copies selected transcript text to clipboard (Message::Copy) | session/transcript/selection/group.rs:108 |
| P138 | Transcript | Copy suppressed | Copy ignored while palette or an overlay is open | app.rs:497 |
| P139 | Transcript | Left-click / window unfocus | Resets selection gesture | session/transcript/selection/group.rs:104 |
| P140 | Transcript | Copy button on rows | Click copies value to clipboard | session/transcript/rows.rs:177 |
| P141 | Decision card | 1–9 (no Ctrl/Alt/Logo) while active session has focused card | Picks option n-1 | session/decisions/mod.rs:55 |
| P142 | Decision card | Enter while card focused | Confirms the pick/submit | session/decisions/mod.rs:53 |
| P143 | Decision card | Esc | Not from card subscription; app escape step 5 dismisses focused card | areas/decisions/mod.rs:286 |
| P144 | Decision card | Keys while a screen is shown | Ignored (Dismiss closes screen instead) | areas/decisions/mod.rs:181 |
| P145 | Decision card | Keys on view-only card | Ignored | session/decisions/mod.rs:170 |
| P146 | Terminal | Ctrl+Shift+C (Cmd+C macOS) | Copies selection to clipboard | terminal/state.rs:314 |
| P147 | Terminal | Ctrl+Shift+V (Cmd+V macOS) / Shift+Insert | Paste clipboard (bracketed when mode on) | terminal/state.rs:315 |
| P148 | Terminal | Shift+PageUp/PageDown/Home/End | Scroll scrollback page up/down/top/bottom | terminal/state.rs:304 |
| P149 | Terminal | Named keys | Enter `\r`, Backspace `\x7f` (Ctrl `\x08`), Tab, Esc, Space (Ctrl NUL), arrows/Home/End CSI or SS3 in app-cursor mode, F1–F4 SS3, Insert/Delete/PgUp/PgDn/F5–F12 `ESC[n~`, xterm modifier param `;m` | terminal/state.rs:293 |
| P150 | Terminal | Shift+Tab | Sends `ESC[Z` | terminal/state.rs:325 |
| P151 | Terminal | Ctrl+letter / Ctrl+@2[3\4]5^6_-7?8 | Sends control byte | terminal/state.rs:308 |
| P152 | Terminal | Alt+key | Prefixes ESC | terminal/state.rs:323 |
| P153 | Terminal | Typing | Sends text; scrolls display to bottom | terminal/state.rs:153 |
| P154 | Terminal | Keys only when canvas focused | Otherwise ignored | terminal/canvas.rs:151 |
| P155 | Terminal | Mouse wheel in alt-screen full-screen app | Sends arrow keys instead of scrolling | terminal/state.rs:162 |
| P156 | Terminal | Select with mouse | Select start/update; on end copies to primary selection | terminal/state.rs:168 |

## 3. Screens and tabs

| P | area / screen | user action | observable effect | old anchor |
|---|---|---|---|---|
| P157 | Screen agents | Open Agents screen (Message::Open/Edit; via Configs > Agents or palette) | Center shows header "Agents" with Close button and agent editor body; non-omp harness → notice OMP_ONLY instead | areas/agents/mod.rs:453 |
| P158 | Screen agents | Click Close | Closes screen | areas/agents/mod.rs:420 |
| P159 | Screen decisions | Open unattended prompt settings screen | Center shows header "Unattended prompts" with "Done" button, policy card, caption `No prompt is waiting.` / `1 prompt is waiting.` / `{n} prompts are waiting.` | areas/decisions/mod.rs:239 |
| P160 | Screen models | Show models screen (page Model/Settings/SignIn…) | Framed page with page nav (Message::Show) and close (Message::Close) | areas/models/mod.rs:530 |
| P161 | Screen models | Close inside Configs/Settings overlay | Closes overlay and screen | app.rs:578 |
| P162 | Screen peers | Open a peer's remote session or folder | Shows folder browser if open, else remote session view; nothing otherwise | areas/peers/mod.rs:354 |
| P163 | Screen peers | Reopen already-open live remote recent | Clears folder and re-shows `peers` screen | areas/peers/mod.rs:297 |
| P164 | Screen projects | Open project page / create project | Shows creation form if creating, else project page (overview with history) | areas/projects/mod.rs:496 |
| P165 | Screen projects | Project page shown | Sidebar & top bar follow shown project (set_shown_project) | app.rs:471 |
| P166 | Screen sessions | Session transfer screen | Shows transfer view for active session id + harness (`unknown` if none) | areas/sessions/mod.rs:531 |
| P167 | Screen updater | Open Updates (Message::Open) | Shows updater view in center (also drawn in Settings > Updates) | areas/updater/mod.rs:223 |
| P168 | Screen workflows | Open workflows (Message::Open/New/Edit) | Frame with Workflows page, body or busy status | areas/workflows/mod.rs:412 |
| P169 | Screen (none) harness/tools/surfaces/sandbox | No view_screen | dropped: unreachable — these areas define no view_screen; only panel tabs | areas/mod.rs:115 |
| P170 | Screen | Screen precedence | A shown screen replaces transcript/start view in center | app.rs:630 |
| P171 | Screen | Active session center | Transcript with decision cards inline (missing card → `Decision no longer available`), composer floating at bottom; optional subagent strip + child view above | app.rs:633 |
| P172 | Screen | Start screen | No active session & no screen: title "What should we work on?", status `in {place}` or `Starting a session in {place}…`, composer, recents card | app.rs:669 |
| P173 | Screen | Start screen recents | Up to 4 recent sessions of active project (all without project), each row title + `ago` time; header `Recent in {place}` or `Recent`; hidden when empty | app.rs:676 |
| P174 | Screen | Click a start-screen recent | Opens that session (OpenRecent → Command::Open) | app.rs:682 |
| P175 | Screen | Place shown on start screen | Active project name, else folder chip path (home shortened to `~`) | app.rs:674 |
| P176 | Screen | Notice line | Last notice shown as muted caption under center content until replaced | app.rs:646 |
| P177 | Tab diff | Built-in tab id `diff`, title "Diff", icon GitCompare, shown initially | Working-tree diff vs HEAD; not git → note `No git changes to show: {folder} isn't a git repository with a commit`; error notice `Can't read the working tree diff: {error}` | app.rs:248 |
| P178 | Tab files | Built-in `files`, "Files", icon Folder, shown | File browser of cwd; clicking a file shows its path as notice | app.rs:248 |
| P179 | Tab terminal | Built-in `terminal`, "Terminal", icon Terminal, shown | Local login shell terminal in cwd | app.rs:248 |
| P180 | Tab harnesses | `harnesses`, "Harnesses", no icon, hidden initially | Harness list/probe/executable editor | areas/harness/mod.rs:247 |
| P181 | Tab agents | `agents`, "Agents", icon Bot, hidden | Agents pane (subagent jobs); Alt+A opens | panel/agents.rs:259 |
| P182 | Tab jobs | `jobs`, "Background Jobs", icon Terminal, hidden | Background jobs pane | panel/agents.rs:260 |
| P183 | Tab session | `session`, "Session tree", icon GitFork, hidden | Session family tree: open, fork, rewind | panel/session_tree.rs:69 |
| P184 | Tab tools | `tools`, "Tools", icon Wrench, shown initially | Tools/MCP view (also Configs > Tools & MCP) | areas/tools/mod.rs:719 |
| P185 | Tab remote-shell | `remote-shell`, "Remote shell", icon Terminal, hidden | Terminal with remote service | areas/tools/mod.rs:719 |
| P186 | Tab surfaces | `surfaces`, "Surfaces", icon Globe, hidden | Surfaces hub view | areas/surfaces/mod.rs:354 |
| P187 | Tab peers | `peers`, "Peers", no icon, hidden | Peers panel (also Settings > Peers & sharing) | areas/peers/mod.rs:350 |
| P188 | Tab sandbox | `sandbox`, "Sandbox", no icon, hidden | Sandbox runs/settings view | areas/sandbox/mod.rs:480 |
| P189 | Tab | Tab order | diff, files, terminal, then areas in order harness, sessions(agents, jobs, session), decisions, tools(tools, remote-shell), surfaces, models, projects, peers, updater, sandbox, agents, workflows | areas/mod.rs:150 |
| P190 | Tab | Initially listed tabs | Only tabs with shown=true listed at boot: diff, files, terminal, tools | app.rs:225 |
| P191 | Tab | Open tab that isn't listed | Adds it to the bar; unknown id → notice `There is no {id} tab` | app.rs:256 |
| P192 | Tab | Open tab | Lists, selects and scrolls tab bar to it | app.rs:265 |
| P193 | Tab | Reveal tab (area request) | Panel closed → opens tab; panel open → only lists it without switching | app.rs:274 |
| P194 | Tab | Palette "Open {title} tab" | Each tab except `agents` gets palette row `tab.<id>` | app/keys.rs:58 |
| P195 | Tab | Unknown tab view | Renders text `Unknown tab` | app.rs:705 |
| P196 | Overlay Configs | Open Configs (tab) | Modal window over app with side nav groups Models / Delegation / Behavior; rescans doc files; closes any open screen | app/windows.rs:196 |
| P197 | Overlay Configs | Page Models ("Model roles") | Blurb "Which model and effort each role runs on, and where a role falls back when its model fails."; models Settings page body; loads Settings page | app/windows.rs:31 |
| P198 | Overlay Configs | Page Agents ("Agents", Delegation) | Blurb "Agent definitions omp can delegate to. Each is a Markdown file with front matter."; agents configs body, else doc list; triggers agents Open | app/windows.rs:32 |
| P199 | Overlay Configs | Page Skills ("Skills", Delegation) | Blurb "Skills load when a task matches their description."; doc list of `.omp/skills/<name>/SKILL.md` (project) and `~/.omp/agent/skills/` (all) | app/windows.rs:33 |
| P200 | Overlay Configs | Page Tools ("Tools & MCP", Behavior) | Blurb "Built-in tools, MCP servers and remote hosts the harness may call."; tools tab view | app/windows.rs:34 |
| P201 | Overlay Configs | Page Rules ("Rules", Behavior) | Blurb "Instruction files loaded into every session, in this order."; docs: ~/.omp/agent/RULES.md (All projects), RULES.md, AGENTS.md, CLAUDE.md (This project) | app/windows.rs:35 |
| P202 | Overlay Configs | Doc list empty | Card `Nothing yet. omp reads these from {places}.` (places per page) | app/windows.rs:359 |
| P203 | Overlay Configs | Click doc row | Selects doc; viewer shows path, `{n} lines`, monospace scrollable text | app/windows.rs:361 |
| P204 | Overlay Configs | Click "Full screen" / "Exit full screen" | Toggles doc viewer full screen (Esc exits first) | app/windows.rs:365 |
| P205 | Overlay Configs | Click X "Close" | Closes overlay | app/windows.rs:349 |
| P206 | Overlay Settings | Open Settings (tab) | Modal window with nav titled "Settings"; closes open screen | app/windows.rs:216 |
| P207 | Overlay Settings | Page General | "Theme" / "Follows your system unless set"; buttons Dark/Light/System (current primary); click sets theme and saves `settings` (`Can't save the settings: {error}`) | app/windows.rs:393 |
| P208 | Overlay Settings | Page "Peers & sharing" | Peers tab view; triggers peers Refresh; sidebar Peers row opens it | app/windows.rs:382 |
| P209 | Overlay Settings | Page Harnesses | Models SignIn page body; loads SignIn page | app/windows.rs:383 |
| P210 | Overlay Settings | Page Updates | Updater view; triggers updater Open | app/windows.rs:384 |
| P211 | Overlay Settings | Click X "Close" | Closes overlay | app/windows.rs:386 |
| P212 | Overlay Usage | Open Usage | Usage window; refreshes `omp usage --json` | app/windows.rs:192 |
| P213 | Overlay | Click scrim behind overlay | Closes overlay | app.rs:658 |
| P214 | Window | Main window | Opened once at boot; title `Oh My GUI` | app/windows.rs:182 |
| P215 | Window | Detach panel tab | Opens OS window for tab (or focuses existing); size DetachWidth×DetachHeight (surface tabs PopupWidth×TallHeight); tab marked detached in shell | app/windows.rs:260 |
| P216 | Window | Detached transcript (subagent) | Read-only transcript in own window; only link opens pass through; window shows `This transcript is no longer open` if gone; decisions drawn as "Decision" | app/windows.rs:287 |
| P217 | Window | Detached window header | ExternalLink icon, title, "Reattach" button; OS title `{title} — Oh My GUI` (transcript fallback `Subagent`) | app/windows.rs:316 |
| P218 | Window | Click Reattach | Closes window, shows tab back in panel (transcript → shows `agents` tab) | app/windows.rs:240 |
| P219 | Window | Show detached tab | Focuses its window | app/windows.rs:232 |
| P220 | Window | Close detached window via OS | Forgets window, tab returns to panel | app/windows.rs:248 |

## 4. Per-screen controls

| P | area / screen | user action | observable effect | old anchor |
|---|---|---|---|---|
| P221 | Sessions: commands | Run `/model` with no argument | Notice `Name the model: /model <provider/model>, or pick one in the model picker` | areas/sessions/mod.rs:353 |
| P222 | Sessions: commands | Run `/model <provider/model>` | Forwards models::Message::Model(option{id=name=arg}) to Models area (switches session model) | areas/sessions/mod.rs:356 |
| P223 | Sessions: commands | Run `/role <name>` (slash only, not in palette) | Switches model role of the active running session (see role rows) | areas/sessions/mod.rs:360 |
| P224 | Sessions: commands | Palette "Model role: {role} ({first model\|no model})" per omp role (category "Model roles"; only with an active session) | Same as /role {role} | areas/sessions/mod.rs:401 |
| P225 | Sessions: role switch | /role with no active session | Notice `Open a session to switch its model role` | areas/sessions/mod.rs:233 |
| P226 | Sessions: role switch | /role on a session whose harness isn't running | Notice `Model roles switch a running session: send a message to resume it first` | areas/sessions/mod.rs:237 |
| P227 | Sessions: role switch | /role when omp config path couldn't be located | Notice `Can't find omp's config: {error}` | areas/sessions/mod.rs:174 |
| P228 | Sessions: role switch | /role when config roles can't be parsed | Notice `Can't read {path}: {error}` or `Can't read the model roles in {path}: {error}` | areas/sessions/mod.rs:337 |
| P229 | Sessions: role switch | /role with empty name (roles known) | Notice `Name a model role: /role <a\|b\|c>` | areas/sessions/mod.rs:244 |
| P230 | Sessions: role switch | /role with unknown name | Notice `omp has no model role {role}; its roles: {a, b}` | areas/sessions/mod.rs:244 |
| P231 | Sessions: role switch | /role with empty name and config not yet located | Notice `Name a model role: /role <name>` | areas/sessions/mod.rs:246 |
| P232 | Sessions: role switch | /role while turn busy or another switch in flight | Queued as pending role; applied after turn ends / current switch completes (latest wins) | areas/sessions/mod.rs:253 |
| P233 | Sessions: role switch | Role switch starts (async select_role) | Composer shows busy (turn_started) and holds queued prompts until done; re-reads roles from config | areas/sessions/mod.rs:268 |
| P234 | Sessions: role switch | Switch target session stopped running | Notice `Can't switch to model role {role}: the session no longer runs`; releases held queue | areas/sessions/mod.rs:263 |
| P235 | Sessions: role switch | Async switch: role disappeared from config | Notice `Can't switch the model role: omp has no model role {role}; its roles: {…}` | areas/sessions/mod.rs:279 |
| P236 | Sessions: role switch | Async switch fails | Notice `Can't switch the model role: {error}` | areas/sessions/mod.rs:485 |
| P237 | Sessions: role switch | Async switch succeeds | Notice `Model role {role}: {model}` (or `Model role {role}: {model}; {effort_error}`); next prompt prefixed with role note; then runs pending role or releases held prompts | areas/sessions/mod.rs:487 |
| P238 | Sessions: role switch | Send prompt after role switch | Prompt text prefixed with `role_note(role)` + blank line | areas/sessions/mod.rs:544 |
| P239 | Sessions: commands | Palette "Import native session…" / `/import` | Opens Import screen, rescans native sessions, clears status | areas/sessions/mod.rs:362 |
| P240 | Sessions: commands | Palette "Fork session" / `/fork` (Session menu) | Forks the whole active session into a new one | areas/sessions/mod.rs:368 |
| P241 | Sessions: commands | Palette "Compact session" / `/compact [instructions]` | Compacts active session (see compaction rows) | areas/sessions/mod.rs:366 |
| P242 | Sessions: commands | Palette "Enter plan mode"/"Leave plan mode" (only with active session) | Toggles plan mode | areas/sessions/mod.rs:373 |
| P243 | Sessions: commands | `/plan` | Pick Plan mode | areas/sessions/mod.rs:381 |
| P244 | Sessions: commands | `/normal` | Pick Normal mode (leave plan) | areas/sessions/mod.rs:383 |
| P245 | Sessions: commands | Palette "Delete session" | Deletes active session | areas/sessions/mod.rs:385 |
| P246 | Sessions: commands | Palette "Export session as native file" / `/export` | Exports active session to default exports path | areas/sessions/mod.rs:389 |
| P247 | Sessions: commands | Palette "Export session as XML (debug)" / `/export-xml` | Exports active session XML to default exports path | areas/sessions/mod.rs:393 |
| P248 | Sessions: composer | Harness-advertised commands (commands ext node) | Added to slash list as `{harness}: {description}` without duplicating app commands | areas/sessions/mod.rs:308 |
| P249 | Sessions: delete | Sidebar delete / palette Delete on open session | Session discarded; removed from tree; pins cleaned & saved; save failure `Can't save the pins: {error}` | areas/sessions/mod.rs:198 |
| P250 | Sessions: delete | Delete on closed library session | Removed from library and sidebar; failure notice `Can't delete session {id}: {error}` | areas/sessions/mod.rs:202 |
| P251 | Sessions: links | Click a link in transcript (main or subagent) | Non-http(s): notice `Only web links open in the browser: {link}`; open failure `Can't open {link}: {error}` | areas/sessions/mod.rs:286 |
| P252 | Sessions: transcript | Transcript Rewind intent on a turn | Rewinds active session before that turn (see Rewind rows) | areas/sessions/mod.rs:458 |
| P253 | Sessions: mode | Composer mode picker change | pick_mode(mode) | areas/sessions/mod.rs:468 |
| P254 | Sessions: mode | Pick mode on harness with native PlanMode, session not running | Notice `The mode changes once the session runs: send a message first`; picker reverts | areas/sessions/plan.rs:73 |
| P255 | Sessions: mode | Pick mode on harness with native PlanMode, running | async harness.set_mode; failure shows raw error notice | areas/sessions/plan.rs:77 |
| P256 | Sessions: plan mode | Enter Plan while a turn is running | Notice `Plan mode starts between turns: wait for this one to end`; picker reverts to Normal | areas/sessions/plan.rs:82 |
| P257 | Sessions: plan mode | Enter Plan (app-enforced) success | Notice `Plan mode: tools that change files or run commands are blocked until you approve a plan` | areas/sessions/plan.rs:94 |
| P258 | Sessions: plan mode | Enter Plan fails | Notice `Can't enter plan mode on {harness label}: {error}`; picker reverts to Normal | areas/sessions/plan.rs:97 |
| P259 | Sessions: plan mode | Leave plan (Normal) | Drops plan permit; writes mode=normal on root; failure shows raw error notice | areas/sessions/plan.rs:104 |
| P260 | Sessions: plan mode | Activate session restored in plan mode | Re-acquires gate permit; failure notice `Plan mode can't be enforced here: {error}` | areas/sessions/plan.rs:58 |
| P261 | Sessions: plan mode | Prompt sent while plan gate active | Prompt wrapped with plan-step instructions | areas/sessions/mod.rs:548 |
| P262 | Sessions: plan mode | Turn ends Done in plan mode | Raises plan review decision; failure notice `Can't raise the plan review: {error}` | areas/sessions/plan.rs:128 |
| P263 | Sessions: plan mode | Approval decision arrives while gate active | Gate auto-answers blocked tool decisions; failure raw error notice | areas/sessions/mod.rs:600 |
| P264 | Sessions: plan review | Restart or resume a session with an unanswered plan review | Card shows `Cancelled` because the process that raised it is gone; Plan stays active and the next completed planning turn raises a fresh review | areas/sessions/plan.rs:136 |
| P265 | Sessions: plan review | Answer plan card when not in plan mode anymore | Card reopens with error `This session isn't in plan mode anymore` | areas/sessions/plan.rs:140 |
| P266 | Sessions: plan review | Approve / Edit(reason) / Reject(reason) plan (async) | Approve: leaves plan mode and sends execute prompt; Edit/Reject: stays in plan with revise prompt (only if session active) | areas/sessions/plan.rs:144 |
| P267 | Sessions: plan review | Plan answer fails | Card reopens with `Can't answer the plan: {error}`; plan re-restored | areas/sessions/plan.rs:175 |
| P268 | Sessions: compaction | Compact with no active session | Notice `Open a session to compact it` | areas/sessions/branch.rs:134 |
| P269 | Sessions: compaction | Compact when not running | Notice `Compaction needs the session running: send a message to resume it first` | areas/sessions/branch.rs:138 |
| P270 | Sessions: compaction | Compact while busy | Notice `Wait for the turn to end before compacting` | areas/sessions/branch.rs:142 |
| P271 | Sessions: compaction | Compact on harness with native Compaction | Notice `Compacting…`; async harness.compact(instructions); failure raw error notice | areas/sessions/branch.rs:146 |
| P272 | Sessions: compaction | Compact without omp installed | Notice `Compaction needs a small model call through omp, and omp isn't installed` | areas/sessions/branch.rs:150 |
| P273 | Sessions: compaction | Compact via small model | Notice `Summarizing the session with the small model…`; spawns new session titled `{title} (compacted)`; on activation old session detached and replaced in sidebar | areas/sessions/branch.rs:82 |
| P274 | Sessions: compaction | Small-model compaction where harness compacted itself | Spawn fails with `the harness compacted the session itself` | areas/sessions/branch.rs:61 |
| P275 | Sessions: branching | Fork/rewind/compact on session with no harness attr | Notice `Can't {fork\|rewind\|compact} a session that never started` | areas/sessions/branch.rs:72 |
| P276 | Sessions: branching | Branch when harness not runnable | Notice `Can't {verb}: {harness label} is unavailable` | areas/sessions/branch.rs:76 |
| P277 | Sessions: branching | Fork/rewind while source turn running | Notice `The earlier branch keeps running; stop it from its own session if it should end` | areas/sessions/branch.rs:85 |
| P278 | Sessions: branching | Fork/rewind spawned | New session spawned (titled `Fork of {title}` / `{title} (rewound)`); on activation Session tree tab revealed; naming failure `session {id} isn't open` / `session {id} has no root` | areas/sessions/branch.rs:89 |
| P279 | Sessions: branching | Fork active with no session | Notice `Open a session to fork it` | areas/sessions/branch.rs:104 |
| P280 | Sessions: branching | Fork (whole or at turn) load fails | Notice `Can't fork this session: {error}` | areas/sessions/branch.rs:109 |
| P281 | Sessions: branching | Rewind load fails | Notice `Can't rewind this session: {error}` | areas/sessions/branch.rs:126 |
| P282 | Sessions: hooks | Prompt sent on harness without AdvisorRules | Prompt prefixed with discovered RULES context / advisor note via TurnHooks | areas/sessions/hooks.rs:30 |
| P283 | Sessions: hooks | Turn ends Done (omp installed, no AdvisorRules) | Async small-model advisor review | areas/sessions/hooks.rs:50 |
| P284 | Sessions: hooks | Advisor fails | Notice `The advisor failed: {error}` | areas/sessions/hooks.rs:57 |
| P285 | Sessions: hooks | Advisor note can't be recorded | Notice `Can't record the advisor's note: {error}` | areas/sessions/hooks.rs:61 |
| P286 | Sessions: panels | Job inserted (shell / subagent) | Reveals Background Jobs / Agents tab | areas/sessions/mod.rs:582 |
| P287 | Sessions: panels | Running jobs or live subagent tab | 1 s tick updates elapsed times and polls selected subagent transcript | areas/sessions/mod.rs:625 |
| P288 | Agents tab | Panel tab "Agents" (Bot icon) | Shows subagent jobs, newest first; header `{n} running` + `wait blocked` badge; empty `No subagents` | panel/agents.rs:202 |
| P289 | Background Jobs tab | Panel tab "Background Jobs" (Terminal icon) | Shows shell jobs, newest first; empty `No background jobs` | panel/agents.rs:207 |
| P290 | Agents tab | Click subagent title row / "Open" button | Opens/selects subagent tab in center and fetches its transcript | panel/agents.rs:225 |
| P291 | Agents tab | "Transcript" button (tooltip `Read-only copy in a window`) | Detaches read-only transcript window for the subagent session | panel/agents.rs:237 |
| P292 | Agents tab | Transcript of unknown local file | Notice `The subagent's session {reference} isn't on this machine` | areas/sessions/subagents.rs:261 |
| P293 | Agents tab | Transcript with unsupported parent harness | Notice `The parent session's harness isn't supported here` | areas/sessions/subagents.rs:264 |
| P294 | Agents tab | Transcript load/import fails | Notice `Can't open the subagent's transcript: {error}` | areas/sessions/subagents.rs:256 |
| P295 | Agents/Jobs tab | "Cancel" on running job | Notice `Interrupting the turn that runs this job`; async harness.interrupt; failure raw error notice | areas/sessions/mod.rs:160 |
| P296 | Agents/Jobs tab | "Expand"/"Collapse" (when output non-empty) | Toggles output panel (last 200 lines, monospace); collapsed shows last line | panel/agents.rs:239 |
| P297 | Agents/Jobs tab | "Show all {n} lines" / "Show last 200 lines" (>200 lines) | Toggles full output | panel/agents.rs:245 |
| P298 | Agents/Jobs tab | Row display | Status label, `exit {code}`, `waiting on` badge, elapsed duration | panel/agents.rs:229 |
| P299 | Sessions: subagent tabs | Tab strip: conversation tab (session title) | Selects main conversation | areas/sessions/subagents.rs:301 |
| P300 | Sessions: subagent tabs | Click subagent tab `{title} · {id}` | Selects; fetches transcript if missing or live | areas/sessions/subagents.rs:171 |
| P301 | Sessions: subagent tabs | Tab X close button | Closes subagent tab | areas/sessions/subagents.rs:303 |
| P302 | Sessions: subagent tabs | View when parent not running | Note `Parent session is not running` / `This conversation isn't running, so its subagents can't be reached. Resume it to message live subagents.` | areas/sessions/subagents.rs:334 |
| P303 | Sessions: subagent tabs | View when harness lacks subagent messaging | Note `Subagent messaging not supported` / `{harness} doesn't let Oh My GUI message its subagents. Use Transcript in the Agents tab to read a copy.` | areas/sessions/subagents.rs:337 |
| P304 | Sessions: subagent tabs | Async transcript fetch fails | Error box with error text | areas/sessions/subagents.rs:228 |
| P305 | Sessions: subagent tabs | Empty/loading states | `Syncing…`, `No transcript messages yet`, `Loading subagent transcript…`, `No transcript loaded` | areas/sessions/subagents.rs:348 |
| P306 | Sessions: subagent tabs | Non-addressable subagent | `{id} has finished, so OMP no longer accepts messages for it. Its conversation stays readable here.` or `{id} isn't accepting messages right now. Its conversation stays readable here.` | areas/sessions/subagents.rs:354 |
| P307 | Sessions: subagent tabs | Type in message input (placeholder `Message subagent…`/`Sending…`/`Subagent is not accepting messages`) | Edits draft only when addressable and not sending | areas/sessions/subagents.rs:363 |
| P308 | Sessions: subagent tabs | "Send" button / Enter | Async message_subagent; button shows `Sending…`; refetches transcript | areas/sessions/subagents.rs:204 |
| P309 | Sessions: subagent tabs | Send fails | Error box with error; draft restored; Closed error marks non-addressable | areas/sessions/subagents.rs:235 |
| P310 | Sessions: subagent tabs | Subagent job ends | Tab title/status updated; final transcript fetched | areas/sessions/subagents.rs:290 |
| P311 | Session tree tab | Panel tab "Session tree" (GitFork icon) | Shows fork family of active session; current bold, ancestors accent | panel/session_tree.rs:69 |
| P312 | Session tree tab | Chevron Expand/Collapse on session row | Hides/shows subtree | panel/session_tree.rs:144 |
| P313 | Session tree tab | Click row label | Selects row (highlight only) | panel/session_tree.rs:137 |
| P314 | Session tree tab | "Open" on non-current session | Opens that session | areas/sessions/mod.rs:451 |
| P315 | Session tree tab | "Rewind" on current-session turn | Rewind before that turn into new session | areas/sessions/mod.rs:453 |
| P316 | Session tree tab | "Fork" on current-session turn | Fork through that turn into new session | areas/sessions/mod.rs:452 |
| P317 | Session tree tab | Fork-point rows | Muted row showing first line or `at #{seq}` | panel/session_tree.rs:153 |
| P318 | Session tree tab | Tree refresh (async spawn_blocking library scan) | Loads links/turns of closed sessions; panic message `the session tree read panicked` | areas/sessions/tree.rs:147 |
| P319 | Import screen | Header "Import and export sessions" + "Rescan" | Re-discovers native sessions | areas/sessions/transfer.rs:58 |
| P320 | Import screen | "Done" | Closes screen | areas/sessions/transfer.rs:59 |
| P321 | Import screen | Path input `/path/to/session.jsonl` + Enter / "Import" (enabled when non-empty) | Imports file path | areas/sessions/transfer.rs:132 |
| P322 | Import screen | List `Sessions on this machine ({n})` / `No native sessions found in ~/.omp, ~/.claude or ~/.codex`; row "Import" | Imports listed session (badge omp/Claude Code/Codex/OpenCode, project · ago); >200 shows `{n} older sessions are not listed; import them by path.` | areas/sessions/transfer.rs:171 |
| P323 | Import screen | Import success | Status `Imported {path}`; opens new session | areas/sessions/transfer.rs:83 |
| P324 | Import screen | Import failure | Status+notice `Can't import: {error}`; errors `{path} isn't a session file of a known harness`, `This app can't import {harness} sessions` | areas/sessions/transfer.rs:87 |
| P325 | Import screen | Export section with no session | `Open a session to export it.` | areas/sessions/transfer.rs:148 |
| P326 | Import screen | Export path input + "Export {harness} file" / "Export XML (debug)" | Exports (empty path → data/exports/{id}.{jsonl\|json\|xml}) | areas/sessions/transfer.rs:144 |
| P327 | Import screen | Export with no active session (command) | Notice `Open a session to export it` | areas/sessions/transfer.rs:96 |
| P328 | Import screen | Export result | Status+notice `Exported to {path}` or `Can't export: {error}`; errors `{dir}: {error}`, `{harness} sessions can't be exported` | areas/sessions/transfer.rs:113 |
| P329 | Decisions screen | Palette "Unattended prompt settings" (Settings) | Opens Unattended prompts screen | areas/decisions/mod.rs:151 |
| P330 | Decisions screen | Palette "Unattended prompts: deny approvals and reject plans after 5 min" (when off) | Enables unattended policy; saves config, failure `Can't save the unattended prompt settings: {error}` | areas/decisions/mod.rs:155 |
| P331 | Decisions screen | Palette "Unattended prompts: wait for someone" (when on) | Disables unattended policy; saves config | areas/decisions/mod.rs:157 |
| P332 | Decisions screen | Startup config read | Failure notice `Can't read the unattended prompt settings: {error}` | areas/decisions/mod.rs:170 |
| P333 | Decisions screen | Settings card controls (unattended::Message) | Updates policy; persists on change; failure `Can't save the unattended prompt settings: {error}` | areas/decisions/mod.rs:210 |
| P334 | Decisions screen | Waiting caption | `No prompt is waiting.` / `1 prompt is waiting.` / `{n} prompts are waiting.` | areas/decisions/mod.rs:241 |
| P335 | Decisions screen | "Done" button / Esc (Dismiss shortcut while screen open) | Closes screen | areas/decisions/mod.rs:232 |
| P336 | Decisions | Keyboard shortcuts while a card focused | Forwarded to active session's cards | areas/decisions/mod.rs:286 |
| P337 | Decisions | Unattended timeout tick (500 ms) | Auto-answers expired decisions per policy; no notice if harness not running | areas/decisions/mod.rs:196 |
| P338 | Decisions | Answer when harness not running | Card reopened; notice `This session's harness isn't running; send a prompt to resume it, then answer` | areas/decisions/mod.rs:124 |
| P339 | Decisions | Answer async failure | Card reopened; notice `The answer wasn't taken: {error}` | areas/decisions/mod.rs:222 |
| P340 | Decisions | Card link open failure | Raw error notice | areas/decisions/mod.rs:137 |
| P341 | Decisions | New decision while window unfocused | Desktop notification; first failure notice `System notifications are unavailable: {error}` | areas/decisions/mod.rs:206 |
| P342 | Decisions | ViewOnly message | dropped: unreachable — `Message::ViewOnly` has no emitter outside decisions/mod.rs (rg) | areas/decisions/mod.rs:227 |
| P343 | Harness tab | Panel tab "Harnesses"; header "Harnesses" + "Recheck" (`Checking…` disabled while probing) | Re-probes all harness availability (async) | areas/harness/mod.rs:150 |
| P344 | Harness tab | Palette "Recheck harness availability" | Opens Harnesses tab and probes all | areas/harness/mod.rs:212 |
| P345 | Harness tab | Row status | Icon + `Checking…`/`Ready`/`Not installed`/`Not running`/`Incompatible`/`Failed`/`Unknown`; detail, `Version {v}`, `Server {program}` or executable path | areas/harness/mod.rs:193 |
| P346 | Harness tab | "Use" on available harness (selected shows `New sessions`) | Switches harness for new sessions | areas/harness/mod.rs:169 |
| P347 | Harness switch | Palette "Switch harness: {label}" / composer harness picker | Same switch | areas/harness/mod.rs:208 |
| P348 | Harness switch | Switch to unavailable harness | Notice `{label} is unavailable` | areas/harness/mod.rs:99 |
| P349 | Harness switch | Switch while a session is starting | Notice `A session is already starting`; shows harness tab | areas/harness/mod.rs:103 |
| P350 | Harness switch | Switch success | Saves default (failure `Can't save the harness settings: {error}`); empty idle session replaced; requests new session | areas/harness/mod.rs:110 |
| P351 | Harness tab | Executable input (placeholder program name) | Edits draft path | areas/harness/mod.rs:182 |
| P352 | Harness tab | "Save" (enabled when changed) / Enter | Persists executable (empty removes); failure `Can't save the harness settings: {error}`; re-probes | areas/harness/mod.rs:130 |
| P353 | Harness tab | Startup | Read config failure `Can't read the harness settings: {error}`; probes all | areas/harness/mod.rs:223 |
| P354 | Harness tab | Session activated | Shows harness | areas/harness/mod.rs:256 |
| P355 | Agents screen | Palette "New agent" (omp only) / Configs Agents tab | Opens Agents screen with blank form; non-omp notice `Available with OMP sessions` | areas/agents/mod.rs:89 |
| P356 | Agents screen | Palette "Edit agent: {name}" | Opens screen editing that agent; missing notice `No agent named {name}` (closes screen) | areas/agents/mod.rs:103 |
| P357 | Agents screen | Message::Edit | dropped: unreachable — no emitter of agents::Message::Edit outside the area (palette calls open directly) | areas/agents/mod.rs:416 |
| P358 | Agents screen | Async read | Failure notice `Can't find omp's agent directory: {error}`; broken files notice `Some agent files can't be read: {a; b}`; tool list fallback note `Showing omp's default tools: {reason}` | areas/agents/mod.rs:367 |
| P359 | Agents screen | Header "Agents" + "Close" | Closes screen | areas/agents/mod.rs:454 |
| P360 | Agents screen | "New agent" button | Blank form | areas/agents/mod.rs:278 |
| P361 | Agents screen | Agent list row (`User`/`Project` [· disabled]); empty `No agents yet` | Edits that agent | areas/agents/mod.rs:283 |
| P362 | Agents screen | Template picker (`Blank`, `Copy of {name}`) | Fills form as copy named `{name}-copy` | areas/agents/mod.rs:434 |
| P363 | Agents screen | Name / Description inputs | Edit fields (revalidate after first Save) | areas/agents/mod.rs:318 |
| P364 | Agents screen | Model picker (`(omp default)`, @roles, models) | Sets model | areas/agents/mod.rs:320 |
| P365 | Agents screen | Thinking level picker (`(default)`, levels) | Sets thinking | areas/agents/mod.rs:321 |
| P366 | Agents screen | Tools checkboxes | Toggle tools; none ticked hint `None ticked: the agent gets omp's default tools` | areas/agents/mod.rs:322 |
| P367 | Agents screen | May spawn checkboxes | Toggle spawns; empty `No other agents to spawn` | areas/agents/mod.rs:325 |
| P368 | Agents screen | Prompt editor (`The agent's system prompt`) | Edits body | areas/agents/mod.rs:326 |
| P369 | Agents screen | "Save" | Validates (field errors); name clash asks `Replace {name}?` [Replace/Cancel]; success notice `Saved {name}. omp sessions started from now on can use it; sessions already running won't.`; error `omp's agent directory isn't known yet` or write error under form/name | areas/agents/mod.rs:217 |
| P370 | Agents screen | "Disable"/"Enable" (editing) | Notice `{Disabled\|Enabled} {name}. omp sessions started from now on pick up the change; sessions already running won't.`; failure form error | areas/agents/mod.rs:243 |
| P371 | Agents screen | "Delete" → `Delete {name}?` [Delete/Cancel] | Notice `Deleted {name}. omp sessions started from now on won't have it; sessions already running keep it.`; failure form error | areas/agents/mod.rs:254 |
| P372 | Workflows screen | Palette "New workflow" / New button | Opens screen with blank form (reads first) | areas/workflows/mod.rs:332 |
| P373 | Workflows screen | Palette "Edit workflow: {role}" | Opens editing role; missing notice `No workflow {role}` | areas/workflows/mod.rs:384 |
| P374 | Workflows screen | Palette "Use workflow: {role}" / composer workflow picker | Forwards PickRole to models; non-omp notice `Available with OMP sessions` | areas/workflows/mod.rs:109 |
| P375 | Workflows screen | Composer "Open rules" / models page link | Opens screen, reloading last edited role | areas/workflows/mod.rs:362 |
| P376 | Workflows screen | Message::Edit | dropped: unreachable — no external emitter of workflows::Message::Edit (palette calls open directly) | areas/workflows/mod.rs:368 |
| P377 | Workflows screen | Busy states | `Reading workflows…` / `Saving workflow…` / `Deleting workflow…` status replaces body | areas/workflows/mod.rs:413 |
| P378 | Workflows screen | Page frame tabs / Close | Switches to other models page / closes screen | areas/workflows/mod.rs:371 |
| P379 | Workflows screen | Read failure | Error shown in form (not on startup refresh) | areas/workflows/mod.rs:389 |
| P380 | Workflows screen | List row (role, `{models} · {preview}`; `No rules in RULES.md for this role`) | Selects for editing | areas/workflows/mod.rs:250 |
| P381 | Workflows screen | "Copy from {role}…" | New managed draft named `{name} copy`/`{role} copy` | areas/workflows/mod.rs:251 |
| P382 | Workflows screen | Role input (`ROLE`); External shows `Edited outside Oh My GUI — edit the raw Markdown below; this workflow cannot be renamed here.` | Edits role | areas/workflows/mod.rs:268 |
| P383 | Workflows screen | Models input (`provider/model`, comma separated) | Edits models; bad selector errors on save | areas/workflows/mod.rs:271 |
| P384 | Workflows screen | Name (`Research`) / Description inputs (managed) | Edit fields | areas/workflows/mod.rs:273 |
| P385 | Workflows screen | Agent Allow/Disallow/Not set radios (tooltip `{Access} {agent}`; `(disabled)` suffix) | Set access; non-Allow drops routing note | areas/workflows/mod.rs:283 |
| P386 | Workflows screen | Routing note input (`When to use this agent`) for allowed agents | Edit routing note | areas/workflows/mod.rs:290 |
| P387 | Workflows screen | Steps: input, "Up", "Down", "Remove", "Add step" | Edit/reorder/remove/add steps | areas/workflows/mod.rs:295 |
| P388 | Workflows screen | Rule blocks: Heading input, Markdown editor, "Remove block", "Add block" | Edit blocks | areas/workflows/mod.rs:304 |
| P389 | Workflows screen | Notes / Rules markdown editor | Edit text | areas/workflows/mod.rs:312 |
| P390 | Workflows screen | "Save" | Async save; notice `Workflow saved`; error shown in form | areas/workflows/mod.rs:396 |
| P391 | Workflows screen | "Delete" → "Confirm delete"/"Cancel" | Async delete; notice `Workflow deleted` | areas/workflows/mod.rs:318 |
| P392 | Workflows screen | Conflict error | `Changed outside Oh My GUI — reload before saving` + "Reload" button | areas/workflows/mod.rs:263 |
| P393 | Workflows screen | Session start on omp with role | Instructions `The active model role is `{role}`. Follow the RULES.md section for that role.` | areas/workflows/mod.rs:356 |
| P394 | Models screen | Command `models.model` "Switch model…" (group Models) | Shows Models screen on Model (picker) page | areas/models/mod.rs:364 |
| P395 | Models screen | Command `models.settings` "Model settings" | Shows Models screen on Settings page | areas/models/mod.rs:365 |
| P396 | Models screen | Command `models.sign-in` "Sign in…" | Shows Models screen on Sign in page | areas/models/mod.rs:366 |
| P397 | Models screen | Page tab switch (Sign in / Model / Settings / Workflows) in header | `Message::Show(page)`; Workflows forwards to workflows area `Open` instead of showing page | areas/models/mod.rs:103 |
| P398 | Models screen | Header close (X, "Close") | `ctx.close_screen()` (inside Settings/Configs overlay app intercepts Close) | settings/models/mod.rs:22 |
| P399 | Models screen | Show Sign in page | Loading "Reading sign in status…" then provider rows via `backend.providers()` | areas/models/mod.rs:111 |
| P400 | Models screen | Show Settings page | Loads `backend.load_settings()` with "Reading omp's model settings…"; dirty draft kept (no reload) when re-shown; failure page shows `Can't read omp's model settings: {error}` | areas/models/mod.rs:116 |
| P401 | Models screen | Show Model page | Loads picker for active-session/new-session harness: "Reading models…"; no running session & not omp → `{label} lists its models once the session runs` | areas/models/mod.rs:138 |
| P402 | Models screen | Models listed but empty | Picker page shows `{label} doesn't list the models it can switch to` | areas/models/mod.rs:407 |
| P403 | Models screen | omp catalog read fails while picking | Picker page shows `Can't read omp's models: {error}` | areas/models/mod.rs:425 |
| P404 | Composer: model picker | Choose model in composer (ComposerIntent::ModelChanged) | `Message::Model`; no active session → notice `The next session starts on {model}` and pending pick | areas/models/mod.rs:184 |
| P405 | Composer: model picker | Choose model while session not running | Notice `This session continues on {model} when it resumes`; deferred until resume | areas/models/mod.rs:190 |
| P406 | Composer: model picker | Choose model on running session | `set_model` async; ok + role record fails → `Switched to {model}, but the role wasn't recorded: {error}`; Unsupported → `{error}; new sessions start on {model}`; other → `Can't switch to {model}: {error}` | areas/models/mod.rs:431 |
| P407 | Composer: effort picker | Choose effort (EffortChanged), no session | Deferred for next session, composer resynced, no notice | areas/models/mod.rs:201 |
| P408 | Composer: effort picker | Choose effort, session not running | Notice `This session continues with {effort} effort when it resumes` | areas/models/mod.rs:208 |
| P409 | Composer: effort picker | Choose effort, running | `set_effort` async; Unsupported → `{error}; new sessions start with {effort} effort`; other → `Can't set {effort} effort: {error}` | areas/models/mod.rs:448 |
| P410 | Composer: model picker | Model actions "All models…" / "Model settings…" / "Sign in…" (only with an active session) | `Message::Action(id)` shows Model / Settings / SignIn page | areas/models/mod.rs:29 |
| P411 | Composer: model picker | Composer options list | Shows ≤ COMPOSER_MODELS models (plus current + role-assigned), role tags, efforts of current model (omp pre-session efforts if none), current effort appended | areas/models/mod.rs:227 |
| P412 | Models screen | Session activated/loaded/root patched | Composer model/effort pickers resynced; models listed once per harness | areas/models/mod.rs:541 |
| P413 | Models screen | Pending pick applied | Next started/resumed session config gets pending model, role, effort | areas/models/mod.rs:532 |
| P414 | Models screen | Pick role (from picker Roles row or workflows `PickRole`) with running session | Forwards command `sessions.role.{role}` | areas/models/mod.rs:292 |
| P415 | Models screen | Pick role with no running session | Reads omp config; pending model+thinking; errors notified verbatim: `omp has no model role {picked}` / `No model for model role {picked}` / `The role alias {candidate} can't be used as a model` | areas/models/mod.rs:302 |
| P416 | Models screen: Model page | Type in "Search models" field | Filters rows by every whitespace term case-insensitively (role+model / model); selection resets to 0; empty → "No models match" | settings/models/picker.rs:131 |
| P417 | Models screen: Model page | ArrowUp / ArrowDown keys (even while search focused) | Moves selection (clamped) | settings/models/picker.rs:79 |
| P418 | Models screen: Model page | Enter in search field | Picks selected row | settings/models/picker.rs:138 |
| P419 | Models screen: Model page | Click a row | Picks that row; Role row → pick_role; Model row → choose(model id) | areas/models/mod.rs:493 |
| P420 | Models screen: Model page | Picker close (X "Close") | Event::Close — no effect (picker update maps Close → None) | areas/models/mod.rs:492 |
| P421 | Models screen: Model page | Rows display | Groups "Roles" first then by provider; detail `{id} · {roles} · current`; head "Model for this session" | settings/models/picker.rs:93 |
| P422 | Models screen: Model page | Auto-focus search on open | dropped: unreachable — focus task from `picker::State::open` discarded (`_focus`) | areas/models/mod.rs:159 |
| P423 | Models screen: Model page | Esc | Not handled by picker; "Esc is the app's" | settings/models/picker.rs:76 |
| P424 | Models screen: Sign in page | Provider row display | "Signed in" / "Not signed in" / `Signed in as {a}` / `Configured via {s}` / "Not configured" / "Unavailable"+reason; empty → "No providers" | settings/models/signin.rs:183 |
| P425 | Models screen: Sign in page | Click "Sign in" / "Sign in again" / "Retry" (login providers) | Starts login stream; state "Waiting for the sign in URL…" + Cancel | settings/models/signin.rs:123 |
| P426 | Models screen: Sign in page | Login URL arrives | Shows instructions, "Copy" + "Open browser", "Waiting for sign in to finish in the browser…", Cancel | settings/models/signin.rs:213 |
| P427 | Models screen: Sign in page | Click "Open browser" | Opens URL; failure notice `The browser did not open ({error}); copy the URL instead` | areas/models/mod.rs:271 |
| P428 | Models screen: Sign in page | Click "Copy" | Writes copy URL to clipboard | areas/models/mod.rs:274 |
| P429 | Models screen: Sign in page | Cancel during login | State "Sign in cancelled" + Dismiss; backend.cancel | settings/models/signin.rs:131 |
| P430 | Models screen: Sign in page | Type in login prompt field, Enter / "Submit" (enabled when non-empty) | Sends input to backend.submit_input | settings/models/signin.rs:215 |
| P431 | Models screen: Sign in page | Login succeeded | "Signed in" / `Signed in as {a}` + Dismiss; providers reread and models refreshed | areas/models/mod.rs:471 |
| P432 | Models screen: Sign in page | Login failed | `Sign in failed: {message}` + Dismiss | settings/models/signin.rs:224 |
| P433 | Models screen: Sign in page | Dismiss | Clears finished login/sign-out state | settings/models/signin.rs:144 |
| P434 | Models screen: Sign in page | Click "Sign out" (danger; enabled when signed in) | "Reading the stored sign ins…" + Cancel; reads credentials | settings/models/signin.rs:149 |
| P435 | Models screen: Sign in page | Credentials read | none → "No stored sign in to remove"; list → "Remove which sign in?" rows with "In use" badge + "Remove"; error → `Can't read the stored sign ins: {error}` | settings/models/signin.rs:79 |
| P436 | Models screen: Sign in page | Click "Remove" on a credential | "Signing out…"; Ok → "Sign in removed" or `Sign in removed; still signed in through {source}`; Err → `Sign out failed: {error}`; success refreshes providers+models | settings/models/signin.rs:89 |
| P437 | Models screen: Sign in page | Cancel sign-out (Reading/Confirm) | Closes sign-out panel | settings/models/signin.rs:161 |
| P438 | Models screen: Settings page | Header: "Unsaved changes" caption when dirty; "Revert" / "Save" | Revert resets draft to baseline clearing errors | settings/models/settings.rs:202 |
| P439 | Models screen: Settings page | Click "Save" | Local validation; problems listed in error box; else `save_settings` async; ok → notice `Model settings saved` + models refresh; app errors shown `{location}: {message}` | areas/models/mod.rs:516 |
| P440 | Models screen: Settings page | Validation messages | `Role {n} has no name`; `Role "{name}" is listed twice`; `{selector}: {key}: {e}`; `{name}: {e}` (name or `Custom provider {n}`) | settings/models/settings.rs:143 |
| P441 | Models screen: Settings page | Override field validation | `"{raw}" is not a whole number above zero`; `"{raw}" is not true or false` | settings/models/settings.rs:37 |
| P442 | Models screen: Settings page | Custom provider validation | "Provider id is empty"; "Provider id may only contain a-z, 0-9, -, _ and ."; `Another custom provider already uses the id "{id}"`; "API key must be the name of an environment variable (A-Z, 0-9, _), not the key itself" | settings/models/settings.rs:110 |
| P443 | Models screen: Settings page: Model roles | Edit "Role name" field | Renames role | settings/models/settings.rs:218 |
| P444 | Models screen: Settings page: Model roles | "Remove role" | Removes role and its chain input | settings/models/settings.rs:305 |
| P445 | Models screen: Settings page: Model roles | Chain list: type provider/model[:thinking] + Enter / + button | Appends to chain (trimmed, no duplicates) | settings/models/settings.rs:308 |
| P446 | Models screen: Settings page: Model roles | "Add model" pick list | Appends known model to chain | settings/models/settings.rs:221 |
| P447 | Models screen: Settings page: Model roles | Chain row X / up / down arrows | Removes / reorders chain entry (arrows disabled at ends) | settings/models/settings.rs:314 |
| P448 | Models screen: Settings page: Model roles | "New role name" + Enter / "Add role" | Adds empty role if name non-blank | settings/models/settings.rs:297 |
| P449 | Models screen: Settings page: Enabled models | Checkbox per model selector | Toggles enabled; empty → "No models available" | settings/models/settings.rs:232 |
| P450 | Models screen: Settings page: Providers (order) | Checkbox per provider `{name} ({id})` + up/down | Toggles enabled / reorders; empty → "No providers available" | settings/models/settings.rs:241 |
| P451 | Models screen: Settings page: Model overrides | "Override a model" pick list / "or type provider/model" + Enter / "Add" | Adds override card (no duplicates) | settings/models/settings.rs:320 |
| P452 | Models screen: Settings page: Model overrides | Edit override form fields; "Remove override" | Sets field / removes card; inline field errors | settings/models/settings.rs:248 |
| P453 | Models screen: Settings page: Custom providers | "Add custom provider"; fields Id/Base URL/API/API key variable/Models; "Auth" pick; "Remove provider" | Edits custom provider draft; models comma-separated | settings/models/settings.rs:262 |
| P454 | Models screen: Settings page: Other harnesses | "Model" field ("harness default"), "Effort" pick (incl. harness default) | Edits harness model/effort; empty → "No other harness settings found" | settings/models/settings.rs:275 |
| P455 | Projects screen | Command `projects.open.{name}` "Open project: {name}" | Activates project with its folder and shows its page | areas/projects/mod.rs:297 |
| P456 | Projects screen | Command `projects.pin.{name}` "Pin/Unpin project: {name}" | Forwards sidebar ToggleProjectPin | areas/projects/mod.rs:291 |
| P457 | Projects screen | Unknown `projects.` arg | Notice `Unknown command projects.{arg}` | areas/projects/mod.rs:299 |
| P458 | Projects screen | App start / list | Lists projects; failure `Can't list projects: {error}`; sidebar + composer chip updated; contexts built | areas/projects/mod.rs:341 |
| P459 | Projects screen | Build project context | Failure `Can't build the context of project {project}: {error}` | areas/projects/mod.rs:379 |
| P460 | Projects screen | Overview load fails | Page error `Can't load project {project}: {e}`; "Loading project…" while loading | areas/projects/mod.rs:350 |
| P461 | Sidebar: projects | "+" New project | Opens New project form, focuses name | areas/projects/mod.rs:417 |
| P462 | Sidebar: projects | Row "+" New chat in project | Sets pending project+cwd, requests NewSession | areas/projects/mod.rs:388 |
| P463 | Sidebar: projects | Row X delete | Shows project page with delete confirmation open | areas/projects/mod.rs:396 |
| P464 | Sidebar/Workspace | Move session to project (MoveTo) | `move_session`; failure `Can't move the session: {error}`; relists | areas/projects/mod.rs:460 |
| P465 | Workspace | Activate project | Request ActivateProject with its folder | areas/projects/mod.rs:387 |
| P466 | Projects screen | Header: `{cwd or "No folder"}  ·  {n} sessions`; "Change folder…"/"Set folder…" | Opens folder dialog; chosen → set_folder (claimed); failure `Can't change the folder of {project}: {error}`; dialog error notified verbatim | areas/projects/mod.rs:392 |
| P467 | Projects screen | Concurrent op on same project | Notice `Wait for the current project operation to finish` | areas/projects/mod.rs:241 |
| P468 | Projects screen | "New chat" button | New chat in this project | settings/projects/mod.rs:268 |
| P469 | Projects screen | Shared instructions editor | Edits instructions (placeholder "Conventions, constraints, where things live…") | settings/projects/mod.rs:274 |
| P470 | Notes tile | Notes editor (when readable, not reloading); "Save" / "Saving…", "Revert" | Edits and saves notes; "Changed outside Oh My GUI — reload before saving" + "Reload"; "Loading notes…" / "Reloading the notes…" | settings/projects/mod.rs:278 |
| P471 | Notes tile | "Use notes as agent context" checkbox | Toggles notes_in_context | settings/projects/mod.rs:275 |
| P472 | Projects screen | Pinned files list: path input + Enter / + ; "Why it matters (optional)" + Enter; X | Adds pin (trimmed, unique path, optional note) / removes | settings/projects/mod.rs:151 |
| P473 | Projects screen | "Digest model" field (placeholder "@smol") | Edits digest model | settings/projects/mod.rs:288 |
| P474 | Projects screen | "Save" / "Saving…" (enabled when dirty, not saving) | Saves instructions, pins and digest model; error shown in caption; "All changes saved" when clean | areas/projects/mod.rs:187 |
| P475 | Projects screen | "Revert" (when dirty) | Resets draft, clears error | settings/projects/mod.rs:163 |
| P476 | Projects screen: Sessions | Click session row | Closes screen, opens session | areas/projects/mod.rs:375 |
| P477 | Projects screen: Sessions | "In context" checkbox | set_excluded async; failure page error `Can't change the session's context toggle: {error}` | areas/projects/mod.rs:371 |
| P478 | Projects screen: Sessions | Digest rebuild failed | Notice `Digest of session {session} failed: {error}` | areas/projects/mod.rs:384 |
| P479 | Projects screen: OMP terminal history | Click history row | Imports + opens conversation; failure `Can't open OMP terminal session: {error}` (incl. `The terminal session changed since this project was opened`) | areas/projects/mod.rs:469 |
| P480 | Projects screen: OMP terminal history | Row "Delete" → "Delete this terminal conversation?" Cancel/Delete | Deletes; failure `Can't delete OMP terminal session: {error}`; rescans | areas/projects/mod.rs:488 |
| P481 | Projects screen: OMP terminal history | States | "Loading terminal history…", error text, "No saved terminal conversations." | settings/projects/mod.rs:213 |
| P482 | Projects screen: Delete project | "Delete project" → `Delete {project}?` Cancel/Delete | Deletes; failure `Can't delete project {project}: {error}`; success closes screen, forgets project, relists | areas/projects/mod.rs:411 |
| P483 | Projects screen: New project form | "Launch plan" name, "/path/to/folder" folder, "Choose…" dialog, instructions editor | Edits form; Choose opens folder dialog at typed folder | settings/projects/mod.rs:387 |
| P484 | Projects screen: New project form | "Create project"/"Creating…" or Enter in name (needs name+folder) | Folder not dir → `{folder} isn't a folder`; create error shown in form (or notice `Can't create project {name}: {error}` if form closed); success opens project | areas/projects/mod.rs:424 |
| P485 | Projects screen: New project form | "Cancel" | Closes form; closes screen if no page | areas/projects/mod.rs:434 |
| P486 | Peers tab | Startup / restart node | Failure `The peer node can't open its stores: {error}`; endpoint start failure `The peer endpoint didn't start: {error}`; network config read failure `Can't read the network settings, using the defaults: {error}` | areas/peers/mod.rs:122 |
| P487 | Peers tab | Command `sidebar.peers` "Show peers" / Settings Peers tab | Opens Peers panel tab and refreshes (Refresh from Settings) | areas/peers/mod.rs:269 |
| P488 | Peers tab | Command `peers.copy_key` "Copy this node's key" | Clipboard + notice `Key copied` | areas/peers/mod.rs:249 |
| P489 | Peers tab | Command `peers.refresh` "Check peers now" / "Refresh" button | refresh_presence | areas/peers/mod.rs:335 |
| P490 | Peers tab | Command `peers.scan_tailnet` / "Scan tailnet" button (when tailnet) | Notice `Tailnet scan found {n} node{s}` | areas/peers/mod.rs:338 |
| P491 | Peers tab | Command `peers.restart` "Restart the peer endpoint with the network settings" | Closes remote/folder screen, stops and reopens node | areas/peers/mod.rs:255 |
| P492 | Peers tab | Any node action while node down | Notice `The peer node isn't running; see the notice from startup` | areas/peers/mod.rs:180 |
| P493 | Peers tab | Node action error | Error text notified verbatim, panel refreshed | areas/peers/mod.rs:283 |
| P494 | Peers tab: This node | Display | Name, key prefix, key source ("OS keychain" / `{path} (keychain unavailable: …)` / `in memory only (…)`), Endpoint, LAN/Tailscale availability; down → "The peer node isn't running" | settings/peers/mod.rs:279 |
| P495 | Peers tab: This node | "Copy key" | Clipboard + `Key copied` | settings/peers/mod.rs:299 |
| P496 | Peers tab: Peers | "Filter peers" field + sort pick (Name / Online first / Recently seen / App version) | Filters by name/key/source; sorts | settings/peers/mod.rs:266 |
| P497 | Peers tab: Peers | "Copy full key" | Clipboard + `Key copied` | settings/peers/mod.rs:326 |
| P498 | Peers tab: Peers | "Grants" | Selects peer for grant management; resets grant form | settings/peers/mod.rs:330 |
| P499 | Peers tab: Peers | "Rename" → "Peer name" field + Enter/"Save"/"Cancel" | rename_peer when non-blank | areas/peers/mod.rs:321 |
| P500 | Peers tab: Peers | "Remove" → "Remove this peer?" "Confirm remove"/"Cancel" | remove_peer | areas/peers/mod.rs:315 |
| P501 | Peers tab: Discovered nearby | "Add" on nearby node; empty "No other nodes seen on the LAN or tailnet yet" | add_nearby | areas/peers/mod.rs:312 |
| P502 | Peers tab: Add by public key | "Public key", "Address (optional)" fields; "Add peer" (enabled when valid, not own key) | add_peer; invalid → "Invalid public key" | settings/peers/mod.rs:272 |
| P503 | Peers tab: Shared with you | "Open"/"Open and drive" (online only) or Recents click | Opens remote session screen | areas/peers/mod.rs:340 |
| P504 | Peers tab: Shared with you | "Fork to this node" | fork_remote; opens session + notice `Forked into a session on this node; it runs on this node's harness and keys` | areas/peers/mod.rs:198 |
| P505 | Peers tab: Shared folders | "Browse" (online only); empty "No peer has shared a folder with this node" | Lists folder; opens folder browser screen | areas/peers/mod.rs:342 |
| P506 | Peers tab: Grants with {peer} | "Revoke" → "Revoke this grant?" "Confirm revoke" | revoke; notice `Grant revoked` | areas/peers/mod.rs:317 |
| P507 | Peers tab: Grants with {peer} | "Renew" | Extends by original duration (≥60 s); notice `Grant renewed` | areas/peers/mod.rs:333 |
| P508 | Peers tab: Create grant | Resource choice rows, "Filter sessions, prompts, hosts" (when many), `{n} more; filter to find them` | Selects resource; default permission by kind | settings/peers/mod.rs:405 |
| P509 | Peers tab: Create grant | "Folder on this node…" field + Enter / "Use folder" | Selects Folder resource | settings/peers/mod.rs:257 |
| P510 | Peers tab: Create grant | "Include every future session" checkbox (prompt resource) | Toggles future sessions | settings/peers/mod.rs:412 |
| P511 | Peers tab: Create grant | Permission menu rows | Sets permission | settings/peers/mod.rs:413 |
| P512 | Peers tab: Create grant | SSH: "Enable SSH grant" → "Allow this peer to request SSH access through this node?" "Confirm SSH access" | Marks SSH confirmed (required to create) | settings/peers/mod.rs:415 |
| P513 | Peers tab: Create grant | "Lasts (hours)" field (default 24), "Allow re-share" checkbox | Sets TTL / reshare | settings/peers/mod.rs:419 |
| P514 | Peers tab: Create grant | "Create grant" (enabled when ready) | issue_grant; notice `Grant created`; errors e.g. `Can't share {path:?}: give the folder's full path`, `Can't share {path}: not a folder`, `{permission} does not apply to this resource` | areas/peers/mod.rs:327 |
| P515 | Peers tab: Received grants | Display `From {peer}: {summary}`; empty "No peer has granted this node anything" | Read-only | settings/peers/mod.rs:380 |
| P516 | Peers screen: node events | Peer sends prompt | Opens session, sends prompt, notice `{peer} sent a prompt to this session` | areas/peers/mod.rs:219 |
| P517 | Peers screen: node events | Peer answers decision | Forwards answer to decisions area | areas/peers/mod.rs:221 |
| P518 | Peers screen: Remote session | Prompt field `Prompt {peer}'s harness` + Enter / send arrow (when can drive, not sending) | view.prompt; failure `{peer} didn't take the prompt: {error}` | areas/peers/remote.rs:197 |
| P519 | Peers screen: Remote session | Answer decision card | view.answer; failure `{peer} didn't take the answer: {error}` | areas/peers/remote.rs:182 |
| P520 | Peers screen: Remote session | Rewind in chat | Notice `Only the owner rewinds this session; fork it to rewind a copy on this node` | areas/peers/remote.rs:160 |
| P521 | Peers screen: Remote session | Open link | Opens URL; failure error text notified | areas/peers/remote.rs:153 |
| P522 | Peers screen: Remote session | "Fork to this node" (when can fork) | Same as ForkRemote | areas/peers/remote.rs:200 |
| P523 | Peers screen: Remote session | Close (X) | Drops remote, closes screen | areas/peers/remote.rs:204 |
| P524 | Peers screen: Remote session | Owner ends / no drive | `No longer following {peer}: {reason}`; `View only: {peer}'s grant doesn't let this node prompt or answer` | areas/peers/remote.rs:128 |
| P525 | Peers screen: Folder browser | Click folder entry / breadcrumb / "Refresh" | Lists path; failure `{peer} didn't list the folder: {e}`; "Listing…"/"This folder is empty" | areas/peers/folder.rs:155 |
| P526 | Peers screen: Folder browser | Click file entry | Opens file preview (text or `Binary file, {size}; no text preview`); failure `{peer} didn't open {path}: {e}` | areas/peers/folder.rs:169 |
| P527 | Peers screen: Folder browser | Edit text (write access only; otherwise "View only") | Marks dirty | areas/peers/folder.rs:170 |
| P528 | Peers screen: Folder browser | "Save"/"Saving…"/"Saved" | write_folder_file; notice `Saved {path} on {peer}` / `{peer} didn't save {path}: {e}` | areas/peers/folder.rs:192 |
| P529 | Peers screen: Folder browser | Close file (X "Close file") / Close (X) | Closes preview / closes screen | areas/peers/folder.rs:198 |
| P530 | Updater screen | Command `updater.open` "Updates" / Settings Updates tab / sidebar "Updates" | Shows Updates screen and refreshes | areas/updater/mod.rs:143 |
| P531 | Updater screen | Command `updater.check` "Check for updates" | Opens screen + check all | areas/updater/mod.rs:144 |
| P532 | Updater screen | Startup config problems | Notice joined by `; `: `Update settings unreadable ({error}); using defaults`, `updater.trusted_keys: {error}` | areas/updater/mod.rs:157 |
| P533 | Updater screen | Updater unavailable | Screen shows `Updates are unavailable: {error}` | areas/updater/mod.rs:169 |
| P534 | Updater screen | "Check all" (enabled when any idle) / periodic interval / startup | Detects + checks feeds; notice `1 update feed couldn't be read; see Updates` / `{n} update feeds couldn't be read; see Updates` | areas/updater/mod.rs:104 |
| P535 | Updater screen | Click product name | Toggles details (Feed, Newest release, In use, Active, Staged, Pinned, Waiting, Signature, gate report, Release notes) | settings/updates.rs:78 |
| P536 | Updater screen | "Check" per product | Checks feed; busy label "Checking feed…" | settings/updates.rs:117 |
| P537 | Updater screen | `Download {offer}` | Stages; "Downloading…" | settings/updates.rs:109 |
| P538 | Updater screen | "Run gate checks" | Gate; clean → swap with note; harmful → notice `{label} {to} held: {n} gate check(s) found harmful changes` | areas/updater/mod.rs:85 |
| P539 | Updater screen | "Verify signature" (app, staged) | Verifies; "Checking signature…" | settings/updates.rs:114 |
| P540 | Updater screen | `Swap to {pending}` / `Roll back to {v}` | Swap notes: `{name} swaps in once the running turn ends`; `{name} {to} is installed; restart Oh My GUI to use it`; `{name} is now {to}; new sessions use it` | areas/updater/mod.rs:257 |
| P541 | Updater screen | Held: `Update anyway to {v}` / `Pin {current}` / "Wait" | Choose hold choice; update-anyway swaps; the pin lives in the updater's state | areas/updater/mod.rs:201 |
| P542 | Updater screen | "Unpin" | Unpins in the updater's state | areas/updater/mod.rs:208 |
| P543 | Updater screen | Turns finish (running 0) | Applies pending swaps, notifies notes joined by `; ` | areas/updater/mod.rs:133 |
| P544 | Updater screen | Status lines | "Installed …; restart the app to use it", `{v} held: n harmful checks. Update anyway, pin or wait.`, "Checks passed; …", "Not installed; latest is {n}", "Update available: {v}", "Pinned to {v}", "Up to date", etc. | settings/updates.rs:23 |
| P545 | Updater screen: Peers | Peer versions list | "No peers yet." / "No peer is behind." / `{n} peers are behind.` | settings/updates.rs:155 |
| P546 | Updater screen | Session start uses managed executable | Managed install path set as harness executable | areas/updater/mod.rs:225 |
| P547 | Tools tab | Open Tools panel tab ("Tools", wrench icon) | Panel tab exists; alongside "Remote shell" tab (terminal icon) | areas/tools/mod.rs:719 |
| P548 | Tools tab | Startup (area init) | If remote audit log can't open: notice `Can't open the remote audit log {path} ({error}); this run logs in memory` | areas/tools/remote.rs:46 |
| P549 | Tools tab | Startup MCP registry load (async) | On failure notice `Can't load the MCP servers: {error}` | areas/tools/mod.rs:654 |
| P550 | Tools tab | Startup remote MCP HTTP serve (async) | On failure notice `The remote server can't serve MCP clients: {error}` | areas/tools/mod.rs:657 |
| P551 | Tools tab | Section tabs: "Built in", "MCP servers", "Remote hosts" (shows "Remote hosts ({n})" when questions pending), "Peers" with counts | Switches section; reloads omp harness tools | areas/tools/page.rs:200 |
| P552 | Tools tab | Project pick_list (placeholder "Choose a project") | Selects project whose tool toggles are shown/edited; reloads project settings | areas/tools/page.rs:206 |
| P553 | Tools tab | Filter text input "Filter tools, servers and hosts" | Live filters tools/servers/hosts (case-insensitive); while filtering block headers can't collapse | areas/tools/page.rs:209 |
| P554 | Tools tab | Built in section: harness group header "Harness tools · {harness}" / "App tools" | Collapsible block toggle (disabled while filtering) | areas/tools/page.rs:233 |
| P555 | Tools tab | Built in section status lines | Shows "No harness is available" / `Can't read omp's tools: {error}` / "Reading omp's tools…" / `{harness} doesn't report its built in tools to the app` / "No tools" / "No built in tool matches the filter" | areas/tools/page.rs:165 |
| P556 | Tools tab | "Show all {total}" / "Show fewer" row | Expands/collapses long tool list | areas/tools/page.rs:256 |
| P557 | Tools tab | Per-tool checkbox | Enables/disables tool for selected project; saved to config; on failure `Can't save the tool toggles: {error}` | areas/tools/mod.rs:311 |
| P558 | Tools tab | Click tool row | Expands/collapses tool description details (one at a time) | areas/tools/page.rs:282 |
| P559 | Tools tab | MCP servers: "Add server" button | Opens Add server form card | areas/tools/page.rs:286 |
| P560 | Tools tab | Add server form: "stdio" / "HTTP" kind tabs | Switches transport fields (Command vs URL) | areas/tools/page.rs:290 |
| P561 | Tools tab | Add server form fields Name (placeholder "my-server"), Command ("npx -y @scope/server") / URL | Editing clears that field's error | areas/tools/page.rs:31 |
| P562 | Tools tab | Add server "Add" with invalid input | Inline field errors: "required", "must not contain spaces", "a server with this name already exists", or URL/command parse error | areas/tools/page.rs:84 |
| P563 | Tools tab | Add server "Add" valid (async) | Form closes; notice `Connecting to {name}…`; success notice `Added {name} with {n} tools`; failure notice `Can't add {name}: {error}`; registry not loaded → `The MCP servers are still loading` | areas/tools/mod.rs:558 |
| P564 | Tools tab | Add server/host form "Cancel" | Closes form | areas/tools/mod.rs:577 |
| P565 | Tools tab | MCP servers: "Import" button (async scan of .claude/.cursor/.codex) | Shows import card "Import from .claude, .cursor, .codex", "Scanning..."; then list or "No server configs found"; scan errors notice `Some entries can't be imported: {a; b}` (each `{file}: {message}` or `{name} in {file}: {reason}`) | areas/tools/mod.rs:687 |
| P566 | Tools tab | Import row checkbox | Select/deselect entry (pre-selected unless name already registered) | areas/tools/page.rs:352 |
| P567 | Tools tab | "Import selected" (async) | Per-row status "skipped: already registered as {existing}" / `failed: {reason}`; imported rows deselected; failure notice `Can't import the servers: {error}`; disabled when nothing selected | areas/tools/mod.rs:700 |
| P568 | Tools tab | Import card "Close" | Closes import card | areas/tools/page.rs:337 |
| P569 | Tools tab | Server row title click | Collapses/expands server block (disabled while filtering); status shows `error: {e}` in danger tone | areas/tools/page.rs:312 |
| P570 | Tools tab | Server "Tools: {state}" button | Turns all of server's tools on (if any off) or off; saved via tool toggles config | areas/tools/mod.rs:520 |
| P571 | Tools tab | Server "Start"/"Stop"/"Restart"/"Remove" (async; hidden for hosted servers; Start disabled when running, Stop/Restart when not) | On failure notice `{name}: {error}`; refreshes list | areas/tools/mod.rs:526 |
| P572 | Tools tab | Server empty states | "No MCP servers" / "No server matches the filter" / "No tools declared" | areas/tools/page.rs:288 |
| P573 | Tools tab | Remote hosts: "Add host" | Opens Add host form: Alias ("build"), Hostname ("build.internal"), User ("optional"), Port ("optional") | areas/tools/page.rs:366 |
| P574 | Tools tab | Add host "Add" invalid | Inline errors "required", "must not contain spaces", "a host with this alias already exists", "port must be a number from 1 to 65535" | areas/tools/page.rs:104 |
| P575 | Tools tab | Add host "Add" valid | Saved to config (read only, no paths, no commands); failure `Can't save the Remote hosts: {error}`; reload failures `Some Remote hosts can't be reached as configured: {name: error; …}` | areas/tools/mod.rs:569 |
| P576 | Tools tab | "Import from ssh config" | Notice "No new hosts in ~/.ssh/config" or `Imported {n} hosts from ~/.ssh/config, read only until you open their limits` | areas/tools/mod.rs:375 |
| P577 | Tools tab | Hosts block header collapse | Toggle "Hosts" block; empty "No remote hosts" | areas/tools/page.rs:368 |
| P578 | Tools tab | Host row "Edit limits" | Opens limits editor with checkboxes "Read only", "Commands allowed", "Run writes and commands without asking" | areas/tools/page.rs:379 |
| P579 | Tools tab | Limits: allowed paths list editor (input, add, remove) | Add validation errors "required", "path must start with '/' or '~'", "path is already allowed" | areas/tools/page.rs:124 |
| P580 | Tools tab | Limits "Save" | Saved to config; alias gone → notice `{alias} isn't a Remote host`; save failure `Can't save the Remote hosts: {error}` | areas/tools/mod.rs:622 |
| P581 | Tools tab | Limits "Cancel" | Closes limits editor | areas/tools/mod.rs:625 |
| P582 | Tools tab | Host row "Terminal" | Opens Remote shell tab with SSH shell to host | areas/tools/mod.rs:626 |
| P583 | Tools tab | Host row "Audit log" (async) | Shows "Audit log" card with rows (outcome, `{outcome}: {detail}`, session id) or "No entries"; failure notice `Can't read the audit log of {host}: {error}` | areas/tools/mod.rs:704 |
| P584 | Tools tab | Audit log "Close" | Closes audit card | areas/tools/page.rs:437 |
| P585 | Tools tab | Host row "Remove" (danger) | Removes host from config, disconnects it | areas/tools/mod.rs:589 |
| P586 | Tools tab | Remote host question arrives | Notice `Remote host question waiting: {title}` (titles: `Trust the host key of {host}?`, `The host key of {host} CHANGED`, `Run a command on {host}?`, `Write a file on {host}?`, `Edit a file on {host}?`, `Allow {action} on {host}?`); switches to Remote hosts section and opens Tools tab; "Waiting for you" list | areas/tools/mod.rs:672 |
| P587 | Tools tab | Answer prompt buttons "Allow once" / "Allow for session" / "Deny" / "Trust" / "Reject" | Answers; if already gone notice "That remote host question is no longer waiting"; stale waiting notice cleared when all answered | areas/tools/mod.rs:635 |
| P588 | Tools tab | Answer remote decision card in chat | On error notice (e.g. "This remote host question is no longer waiting") | areas/tools/mod.rs:645 |
| P589 | Tools tab | Peers section pick_list ("All peers" / peer names) | Filters grant matrix "Tools each peer's grant allows"; "No peers" / "No tools" | areas/tools/page.rs:400 |
| P590 | Tools tab | Peers grants read | On failure notice `Can't read the grants: {error}` | areas/tools/mod.rs:266 |
| P591 | Tools tab | Palette "MCP servers" / "Remote hosts" | Opens Tools tab on that section | areas/tools/mod.rs:438 |
| P592 | Tools tab | Palette "Add MCP server" | Opens Tools on servers with form open | areas/tools/mod.rs:439 |
| P593 | Tools tab | Palette "Import MCP servers from .claude, .cursor, .codex" | Opens servers section and starts scan | areas/tools/mod.rs:443 |
| P594 | Tools tab | Palette "Import Remote hosts from ~/.ssh/config" | Imports ssh hosts (same notices) | areas/tools/mod.rs:448 |
| P595 | Tools tab | Palette `Open a shell on {host}` (one per host) | Opens Remote shell tab on host | areas/tools/mod.rs:454 |
| P596 | Remote shell tab | Remote shell open fails | Status line in danger: `remote host {host}: {msg}` | terminal/mod.rs:137 |
| P597 | Terminal tab | Empty state button `Open a terminal in {folder}` | Opens local login shell tab; label "No terminal open" | terminal/state.rs:249 |
| P598 | Terminal tab | "+" button | New local terminal sub-tab in current folder | terminal/state.rs:246 |
| P599 | Terminal tab | Click sub-tab | Selects it, resizes grid | terminal/state.rs:244 |
| P600 | Terminal tab | Sub-tab "X" / program exits | Closes tab, neighbour becomes active | terminal/state.rs:224 |
| P601 | Terminal tab | Connecting / failed status | `Connecting to {title}…` muted; first error shown in danger (e.g. `cannot start shell: {e}`, `working directory {path} is not a directory`) | terminal/state.rs:256 |
| P602 | Terminal tab | Click canvas | Focuses terminal; single/double/triple click = simple/word/line selection start | terminal/canvas.rs:129 |
| P603 | Terminal tab | Drag-select and release | Selection copied to primary selection | terminal/state.rs:169 |
| P604 | Terminal tab | Mouse wheel | Scrolls scrollback; in alt-screen apps sends arrow keys | terminal/state.rs:162 |
| P605 | Terminal tab | Ctrl+Shift+C (Cmd+C mac) | Copy selection to clipboard | terminal/state.rs:314 |
| P606 | Terminal tab | Ctrl+Shift+V (Cmd+V mac) / Shift+Insert | Paste clipboard (bracketed paste when enabled, newlines→CR) | terminal/state.rs:315 |
| P607 | Terminal tab | Shift+PageUp/PageDown/Home/End | Scroll scrollback page/top/bottom | terminal/state.rs:304 |
| P608 | Terminal tab | Typing keys (named keys, Ctrl combos, Alt prefix, xterm modifiers) | Bytes sent to PTY; view scrolls to bottom | terminal/state.rs:152 |
| P609 | Terminal tab | Program sets title / OSC 52 clipboard | Tab title updates; clipboard written | terminal/state.rs:138 |
| P610 | Terminal tab | Folder switch | Terminal selects tab already in new cwd or opens new one | app/workspace.rs:157 |
| P611 | Sandbox tab | Header tabs "Runs" / "Settings"; badge `{n} running` | Switch views | areas/sandbox/mod.rs:282 |
| P612 | Sandbox tab | Startup settings read | On failure notice `Can't read the sandbox settings {path}: {error}; using the defaults` | areas/sandbox/mod.rs:416 |
| P613 | Sandbox tab | Runs empty state | "Checking which sandboxes this machine can run…" / "No sandbox provider can run on this machine, …" / `No sandbox_task runs yet. Sessions on harnesses with host tools can call it; ready here: {list}.` | areas/sandbox/mod.rs:303 |
| P614 | Sandbox tab | Click run row | Selects run, shows detail card and patch diff; parse failure notice `Can't read the sandbox patch: {error}` | areas/sandbox/mod.rs:245 |
| P615 | Sandbox tab | Run finishes with patch while parent session active | Auto-opens Sandbox tab Runs and selects run; worker close failure notice `Can't close the worker session {worker}: {error}` | areas/sandbox/mod.rs:228 |
| P616 | Sandbox tab | "Apply patch" (async; shows "Applying…") | Success notice `Applied the sandbox patch to {workspace}` + "Patch applied"; failure `Can't apply the sandbox patch: {error}`; nothing left `This run has no patch left to apply` | areas/sandbox/mod.rs:463 |
| P617 | Sandbox tab | "Open worker session" | Opens worker session in chat | areas/sandbox/mod.rs:470 |
| P618 | Sandbox tab | Settings text inputs (Default image, Guest kernel, Root filesystem, Disk image, Kernel (optional), Hosts) | Edit draft; Enter saves | areas/sandbox/mod.rs:362 |
| P619 | Sandbox tab | Toggler "Containers may use the network" | Edits draft | areas/sandbox/mod.rs:367 |
| P620 | Sandbox tab | "Save" (enabled when changed) | Notice "Sandbox settings saved; new sessions use them" then re-probe; failure `Can't save the sandbox settings {path}: {error}` | areas/sandbox/mod.rs:269 |
| P621 | Sandbox tab | "Recheck" ("Checking…" while probing) | Re-probes providers; statuses "Ready"/"Not configured"/"Unavailable"/"Checking…" | areas/sandbox/mod.rs:372 |
| P622 | Sandbox tab | Palette "Recheck sandbox availability" / "Sandbox settings" | Opens Settings view (+probe) | areas/sandbox/mod.rs:401 |
| P623 | Sandbox tab | Peer run fails on this device | Notice `A sandbox run for peer {peer} failed on this device: {error}` | areas/sandbox/mod.rs:474 |
| P624 | Surfaces tab | Surface sub-tab click / "X" | Select surface / close it (async); close failure `Closing the surface failed: {error}` | areas/surfaces/mod.rs:312 |
| P625 | Surfaces tab | "+" launcher tab | Shows launcher | areas/surfaces/mod.rs:426 |
| P626 | Surfaces tab | Browser URL field "Search or enter a URL" + Enter / "Open" | Opens browser surface (pending `Opening {url}…`); error shown in error box; no browser warning "No Chrome or Chromium installed. Install one, or run `npx playwright install chromium`." | areas/surfaces/mod.rs:459 |
| P627 | Surfaces tab | Capture choices "Headless screencast" / "Headed on a virtual display" | Saves to surface settings (failure `Can't save the surface settings: {error}`); set failure notice error text; unavailable `Virtual display unavailable: {why}` | areas/surfaces/mod.rs:293 |
| P628 | Surfaces tab | Document picker: up button, path field "Folder or file path" + Enter, folder/file rows | Navigate/open document (`Opening {path}…`); errors `{path} isn't a PDF, Office or image file`, `{path} doesn't exist`, `{dir}: {e}`; empty "No folders or documents here" | surface/picker.rs:41 |
| P629 | Surfaces tab | VNC address field "host:port, e.g. localhost:5900", password field (secure), Enter / "Connect" | Opens VM surface (`Connecting to {address}…`) | areas/surfaces/mod.rs:283 |
| P630 | Surfaces tab | Available surface row (From MCP servers) | Opens/selects surface; empty hint "No MCP server declares a surface. Surface servers added in Tools show up here." | areas/surfaces/mod.rs:505 |
| P631 | Surfaces tab | Live video "On"/"Off" (feature remote-video) | Saves surfaces.video; status text e.g. "Trying this machine's encoders…" | areas/surfaces/video.rs:54 |
| P632 | Surfaces tab | MCP surface listing fails | Notice `Can't list the surfaces of MCP servers ({server: error; …})` | areas/surfaces/mod.rs:343 |
| P633 | Surfaces tab | Surface MCP endpoint fails | Notice `The surface MCP servers didn't start: {error}` | areas/surfaces/mod.rs:347 |
| P634 | Surfaces tab | Surface opened / closed recording in session | Failure notices `Can't record {uri} in the session: {error}` / `Can't record {uri} closed in the session: {error}` | areas/surfaces/mod.rs:168 |
| P635 | Surfaces tab | Unsupported stream encoding | Notice `{uri} streams {encoding}, which the renderer can't show (it shows {list})` | areas/surfaces/mod.rs:258 |
| P636 | Surfaces tab | Palette "Open browser surface"/"Open document surface"/"Open VNC surface" | Opens Surfaces launcher | areas/surfaces/mod.rs:199 |
| P637 | Surface view | Pixel surface mouse move/press/release/wheel | Forwarded to remote surface (press focuses; click outside blurs) | surface/tab.rs:273 |
| P638 | Surface view | Keyboard while focused | Key events forwarded (W3C key/code) | surface/pixel.rs:335 |
| P639 | Surface view | Header warnings | "The surface closed"; `{enc} video can't be shown here, asked for PNG, JPEG or RGBA`; `a {w}x{h} frame is too large`; latency chip `Latency {m} ms, p95 {p} ms` | surface/tab.rs:314 |
| P640 | Surface view | Document zoom "−", "{n}%" reset, "+" | Zoom out/reset/in | surface/tab.rs:229 |
| P641 | Files tab | Click folder row | Expand/collapse (lazy list; error row in danger) | panel/files.rs:74 |
| P642 | Files tab | Click file row | Selects; notice shows file's absolute path | app.rs:510 |
| P643 | Diff tab | Click file in list | Selects file diff | panel/diff/mod.rs:112 |
| P644 | Diff tab | "Split"/"Unified" toggle | Switches mode keeping scroll fraction | panel/diff/mod.rs:104 |
| P645 | Diff tab | File header click (chevron/path) | Collapses/expands file lines | panel/diff/mod.rs:103 |
| P646 | Diff tab | "Expand {n} unchanged lines" | Expands fold | panel/diff/mod.rs:143 |
| P647 | Diff tab | Empty/notes | "No changes", "Binary file", "Reading changes…", `No git changes to show: {folder} isn't a git repository with a commit`; read failure notice `Can't read the working tree diff: {error}` | app/workspace.rs:244 |
| P648 | Usage overlay | Sidebar footer "Usage" (with meter `{label} {n}%`) | Opens usage overlay and refreshes (async `omp usage --json`) | app/windows.rs:192 |
| P649 | Usage overlay | Auto refresh every 300s | Re-fetch; sidebar meter updates | app.rs:720 |
| P650 | Usage overlay | "Refresh" | Re-fetch; "Updating…" / `Updated {ago}` | app/usage.rs:229 |
| P651 | Usage overlay | Close "X" | Closes overlay | app/usage.rs:230 |
| P652 | Usage overlay | Provider collapsible `{name} · {n} accounts` | Toggle details (Highest {n}% used, per-limit `{n}% used`/"Not reported", `Resets in {t}`) | app/usage.rs:261 |
| P653 | Usage overlay | "Use a reset" ("Using…") (async `omp usage reset {target}`) | Refresh after; error replaces body | app/usage.rs:275 |
| P654 | Usage overlay | Errors/empty | Body text `Couldn't run omp {what}: {error}` / `omp {what} failed: {stderr}` / `omp usage printed invalid JSON: {error}`; "Reading usage from omp…"; "No signed-in providers report usage." | app/usage.rs:20 |
| P655 | Sidebar | Machine switcher row | Toggle machines popup | shell/sidebar.rs:317 |
| P656 | Sidebar | Machine rows ("All machines", nodes, `{n} need you`/`{n} sessions`) | Filter recents by machine, close popup | shell/sidebar.rs:327 |
| P657 | Sidebar | "Manage peers" | Opens Settings overlay on Peers & sharing | app.rs:437 |
| P658 | Sidebar | "New session" row (Ctrl N) | Runs session.new | shell/sidebar.rs:238 |
| P659 | Sidebar | Search input "Search" (Ctrl+Shift+F focuses) | Filters recents and projects; "No match" | shell/sidebar.rs:237 |
| P660 | Sidebar | Projects header "+" | Projects New (create project) | shell/sidebar.rs:240 |
| P661 | Sidebar | Project row click | Opens project page; empty "No projects yet" | shell/sidebar.rs:252 |
| P662 | Sidebar | Project row hover "+" | New chat in project | shell/sidebar.rs:254 |
| P663 | Sidebar | Project row hover pin | Toggle pinned project; saved; failure `Can't save the settings: {error}` | app.rs:451 |
| P664 | Sidebar | Project row hover "X" | Ask delete project | shell/sidebar.rs:256 |
| P665 | Sidebar | Highlighted project sessions; `All {n} sessions` | Opens project page; "No sessions yet" | shell/sidebar.rs:296 |
| P666 | Sidebar | Session row click | Opens session (peer sessions via peers), closes overlay | app.rs:433 |
| P667 | Sidebar | Session hover pin | Toggle pin, Pinned section; saved; failure `Can't save the settings: {error}` | app.rs:446 |
| P668 | Sidebar | Session hover folder → move menu ("No project" + projects) | Moves session to project | app.rs:443 |
| P669 | Sidebar | Session hover "X" | Deletes session; peer session notice "A peer's session is deleted on its own node; revoke or let the grant end to hide it" | app.rs:439 |
| P670 | Sidebar | `Show {n} more` | Next recents page; empty "No sessions on this machine" | shell/sidebar.rs:272 |
| P671 | Sidebar | Footer "Updates" ({n}) | Opens updater | shell/sidebar.rs:333 |
| P672 | Sidebar | Footer "Configs" / "Settings" | Open overlays (Models / General) | shell/sidebar.rs:341 |
| P673 | Layout | Splitter drag (sidebar / panel) | Resizes within limits | shell/layout.rs:174 |
| P674 | Layout | "Hide panel"/"Show panel" | Toggle right panel | shell/layout.rs:254 |
| P675 | Layout | "Full screen chat"/"Exit full screen" | Toggle center full | shell/layout.rs:255 |
| P676 | Layout | "Fill window"/"Restore panel" | Toggle panel full | shell/layout.rs:233 |
| P677 | Layout | Panel tab click / wheel over strips | Select tab / horizontal scroll | shell/layout.rs:230 |
| P678 | Layout | "Open in a window" | Detach active panel tab | app/windows.rs:231 |
| P679 | Layout | Detached placeholder "Show window" / "Reattach here" | Focus window / reattach; text `{title} is in its own window` | shell/layout.rs:241 |
| P680 | Layout | Project tab click / "X" | Open project / drop tab | shell/layout.rs:220 |
| P681 | Layout | Breadcrumb project click | Opens project page | shell/layout.rs:299 |
| P682 | Settings overlay | Side nav General/Peers & sharing/Harnesses/Updates | Switch tab, load area | app/windows.rs:216 |
| P683 | Settings overlay | Theme buttons | Set theme; failure `Can't save the settings: {error}` | app.rs:488 |
| P684 | Settings overlay | Close "X" | Closes overlay | app/windows.rs:386 |
| P685 | Configs overlay | Nav Model roles/Agents/Skills/Tools & MCP/Rules | Switch tab | app/windows.rs:353 |
| P686 | Configs overlay | Doc row / "Full screen" | Pick doc / toggle; empty `Nothing yet. omp reads these from {places}.` | app/windows.rs:359 |
| P687 | Detached window | "Reattach" / close window | Returns view to panel; main close quits | app/windows.rs:317 |
| P688 | Workspace | Composer folder pick / switch | Notices `{path} isn't a folder`, `Working in {path}`; restarts open session | app/workspace.rs:115 |
| P689 | Workspace | Browse folders dialog (async) | Errors `The folder dialog failed: {error}` / "No folder dialog found: install zenity or kdialog, or pick a recent folder" | app/workspace.rs:87 |
| P690 | Workspace | Project chip pick | Moves session or activates project; saves settings | app/workspace.rs:184 |
| P691 | Workspace | Next/prev project tab | "Project tabs are off; turn them on from the palette" / "No project tabs are open" | app/workspace.rs:282 |
| P692 | Composer media | Ctrl+V image paste (async) | Attaches PNG; failure `Can't paste the image: {error}` | app/media.rs:35 |
| P693 | Composer media | File drop on window | Image attached, else path mentioned | app/media.rs:43 |

## 5. Composer

| P | area / screen | user action | observable effect | old anchor |
|---|---|---|---|---|
| P694 | Composer: editor | Type / edit / move cursor / select in the editor (Message::Edit) | Text edits applied; any open picker menu closes (except on scroll); send button enables when any line has non-blank text; keyword shimmer flag and image-card visibility recomputed; `/` `@` popup refreshed | session/composer/mod.rs:879 |
| P695 | Composer: editor | Scroll the editor (Action::Scroll) | Editor scrolls; picker menu stays open; popup refreshed | session/composer/mod.rs:884 |
| P696 | Composer: editor | Placeholder text | Busy: `Queue a message…`; with harness: `Ask {label} anything. Type / for commands`; else `Ask anything. Type / for commands` | session/composer/mod.rs:649 |
| P697 | Composer: editor | Editor grows with content | min height 2.6×body text, max MAX_EDITOR_HEIGHT, then scrolls | session/composer/mod.rs:655 |
| P698 | Composer: keys | Enter (no popup) | Message::Submit → send/queue trimmed text; empty/whitespace-only text does nothing | session/composer/input.rs:239 |
| P699 | Composer: keys | Shift+Enter | Inserts newline | session/composer/input.rs:237 |
| P700 | Composer: keys | Enter / Tab while popup open | Accepts highlighted popup row (PopupAccept(None)) | session/composer/input.rs:238 |
| P701 | Composer: keys | Shift+Tab while popup open | Not intercepted (default binding) | session/composer/input.rs:240 |
| P702 | Composer: keys | ArrowUp / ArrowDown while popup open | Moves popup highlight -1/+1, wrapping around | session/composer/input.rs:241 |
| P703 | Composer: keys | Esc while popup open | Closes popup; it stays closed while the same word (same anchor) is edited | session/composer/mod.rs:557 |
| P704 | Composer: keys | Esc while busy (no popup) | Message::Interrupt → queued messages moved back into editor, Intent::Stop | session/composer/input.rs:244 |
| P705 | Composer: keys | Enter/Esc/Tab/Up/Down during IME composition | Passed to IME (not bound) | session/composer/input.rs:219 |
| P706 | Composer: keys | Ctrl/Cmd+Z | Undo | session/composer/input.rs:226 |
| P707 | Composer: keys | Ctrl/Cmd+Shift+Z or Ctrl/Cmd+Y | Redo | session/composer/input.rs:225 |
| P708 | Composer: keys | Ctrl/Cmd+V | Pastes text, then Message::PasteImage (clipboard image check) | session/composer/input.rs:229 |
| P709 | Composer: keys | Ctrl/Cmd+C / X / A | Default copy / cut / select-all | session/composer/input.rs:230 |
| P710 | Composer: keys | Other Ctrl/Cmd+letter | Ignored by editor (left to app shortcuts); on Windows Alt-combos (AltGr) still type | session/composer/input.rs:232 |
| P711 | Composer: keys | Ctrl/Alt (jump) or Cmd+Backspace/Delete with selection | Deletes the selection | session/composer/input.rs:246 |
| P712 | Composer: keys | Cmd+Backspace (macOS) | Deletes to line start | session/composer/input.rs:249 |
| P713 | Composer: keys | Ctrl/Alt+Backspace | Deletes word left | session/composer/input.rs:250 |
| P714 | Composer: keys | Ctrl/Alt+Delete | Deletes word right | session/composer/input.rs:251 |
| P715 | Composer: keys | Esc with a picker menu open | Message::PickerClosed → menu closes | session/composer/mod.rs:828 |
| P716 | Composer: keys | Esc (app command `session.interrupt`) | Sends composer Interrupt | app/keys.rs:49 |
| P717 | Composer: undo | Undo (Message::Undo) | Restores previous snapshot (text+cursor); typing groups: consecutive inserts grouped until whitespace follows non-whitespace, consecutive deletes grouped; popup refreshed | session/composer/mod.rs:550 |
| P718 | Composer: undo | Redo (Message::Redo) | Re-applies undone snapshot | session/composer/mod.rs:551 |
| P719 | Composer: undo | Undo history bounds | Depth UNDO_DEPTH; cleared on submit, draft swap; popup accept, image insert/remove, unqueue, give-back each one undo step | session/composer/input.rs:55 |
| P720 | Composer: submit | Click send button (ArrowUp, tooltip `Send (Enter)`) | Message::Send → submit, editor refocused; disabled (faint) when nothing to send | session/composer/mod.rs:661 |
| P721 | Composer: submit | Click stop button while busy (Square, tooltip `Stop (Esc)`) | Message::Interrupt → Stop | session/composer/mod.rs:660 |
| P722 | Composer: submit | Submit while idle | Editor cleared, history cleared, popup closed; prompt built with attachments (resolved @mentions known from popup/drop/file list, and [Image #n] images in text); phase Starting; Intent::Submit | session/composer/mod.rs:961 |
| P723 | Composer: submit | Submit attachments | `@path`/`@"path"` tokens resolved to attachments; image tokens add image with mime; mentions/images cleared once queue and editor empty | session/composer/mod.rs:975 |
| P724 | Composer: intents | Intent::Submit with a `/` app command or area slash command | Command runs, not a turn; composer turn_ended releases next queued message | app.rs:397 |
| P725 | Composer: intents | Intent::Submit with no active session | Command::Start with the prompt (new session) | app.rs:403 |
| P726 | Composer: intents | Intent::Submit with active session | lifecycle send to the session | app.rs:404 |
| P727 | Composer: intents | Start can't happen | Notice `A session is already starting` / `No harness is available on this machine` / `{harness} is unavailable` / start error; prompt given back to editor (ahead of anything typed, separated by blank line), phase idle, focus editor | runtime/lifecycle.rs:174 |
| P728 | Composer: intents | Prompt returned (PromptReturned) | give_back: text put back in editor, undoable | app/lifecycle.rs:200 |
| P729 | Composer: intents | Intent::Stop | Command::Interrupt to runtime | app.rs:406 |
| P730 | Composer: intents | Intent::HarnessChanged(id) | areas::harness::Message::Pick(id) | app.rs:407 |
| P731 | Composer: intents | Intent::ModelChanged(model) | areas::models::Message::Model | app.rs:408 |
| P732 | Composer: intents | Intent::ModelAction(id) | areas::models::Message::Action(id) (e.g. "All models…") | app.rs:409 |
| P733 | Composer: intents | Intent::EffortChanged(level) | areas::models::Message::Effort | app.rs:410 |
| P734 | Composer: intents | Intent::WorkflowPicked(role) | areas::workflows::Message::Pick(role) | app.rs:411 |
| P735 | Composer: intents | Intent::OpenRules | areas::workflows::Message::Open (opens workflows/rules) | app.rs:412 |
| P736 | Composer: intents | Intent::ModeChanged(mode) | areas::sessions::Message::Mode | app.rs:413 |
| P737 | Composer: intents | Intent::AccessChanged(id) | lifecycle set_access on session | app.rs:414 |
| P738 | Composer: intents | Intent::FilesRequested | File index refreshed, visible files fed to `@` popup | app.rs:415 |
| P739 | Composer: intents | Intent::OpenWorkspace | Opens `files` tab | app.rs:420 |
| P740 | Composer: intents | Intent::FolderPicked(path) | switch_folder; not a dir → notice `{path} isn't a folder`; same as cwd → nothing; else folder set and, if a session is active, a new session starts | app/workspace.rs:112 |
| P741 | Composer: intents | Intent::BrowseFolders | Native folder dialog; chosen → switch_folder; cancel → nothing; error → notice with the error text | app/workspace.rs:251 |
| P742 | Composer: intents | Intent::PasteImage | paste_image async (clipboard image read) | app.rs:423 |
| P743 | Composer: intents | Intent::ProjectPicked | Active session: projects Move{session,project}; else Activate(project), or `No project` clears active project (saved; failure `Can't save the settings: {error}`) | app/workspace.rs:184 |
| P744 | Composer: intents | Intent::QueueChanged | No app effect | app.rs:425 |
| P745 | Composer: queue | Submit while busy | Message pushed to queue (shown above composer), editor cleared, Intent::QueueChanged | session/composer/mod.rs:967 |
| P746 | Composer: queue | Queued row view | `Queued` label, editable text input (placeholder `Empty message is skipped`), X button tooltip `Remove queued message` | session/composer/mod.rs:849 |
| P747 | Composer: queue | Edit queued text | Message::Queue(id, Some(text)) updates it | session/composer/mod.rs:561 |
| P748 | Composer: queue | Click X on queued row | Message::Queue(id, None) removes it | session/composer/mod.rs:850 |
| P749 | Composer: queue | Turn ends (After::TurnEnded) | turn_ended: idle, oldest non-blank queued message sent (blank ones dropped); a queued `/` command runs like typed; held if a role switch is due | app.rs:312 |
| P750 | Composer: queue | Role queue release request | If active session idle, next queued message sent | app.rs:353 |
| P751 | Composer: queue | Stop / session goes idle while Running | All queued messages moved back into editor ahead of typed text, joined by blank lines (undoable) | session/composer/mod.rs:1002 |
| P752 | Composer: queue | Start/resume failed | turn_ended (queue release result discarded) | app/lifecycle.rs:152 |
| P753 | Composer: drafts | Switch shown session | Editor text+cursor+images+mentions saved as draft for the old session (if non-empty), new session's draft restored; queued items keep their images | app/lifecycle.rs:237 |
| P754 | Composer: drafts | Send from center (no session) while session starting | Draft carried; on SessionStarted it is prepended ahead of the new session's draft (successor), on StartFailed handed back to center | app/lifecycle.rs:170 |
| P755 | Composer: drafts | Prepend draft | Earlier text goes before current text separated by blank line; images renumbered; cursor shifted | session/composer/mod.rs:267 |
| P756 | Composer: popup | Type `/` at very start of first line | Command popup (`Commands` title) opens listing `/name` + description, fuzzy filtered by text after `/`, up to MAX_ITEMS | session/composer/input.rs:111 |
| P757 | Composer: popup | Type `@` at word start anywhere | File popup (`Files` title) opens; FilesRequested asked on first open; filtered by query | session/composer/input.rs:112 |
| P758 | Composer: popup | Popup with no matches | Hidden | session/composer/mod.rs:875 |
| P759 | Composer: popup | Click popup row | PopupAccept(Some(n)), editor refocused | session/composer/mod.rs:867 |
| P760 | Composer: popup | Accept command | Word replaced with `/{name} ` | session/composer/mod.rs:1023 |
| P761 | Composer: popup | Accept file | Word replaced with `@path ` or `@"path with space" `; path remembered as mention | session/composer/mod.rs:1024 |
| P762 | Composer: popup | Popup hidden while a picker menu is open | Only one floats | session/composer/mod.rs:689 |
| P763 | Composer: popup | Selection kept while query unchanged; clamped on refilter when candidates change |  | session/composer/mod.rs:1059 |
| P764 | Composer: mention | Click `+` button (tooltip `Mention a file (@)`) | Types `@` (with leading space after a word), opens file popup, refocus | session/composer/mod.rs:917 |
| P765 | Composer: images | Ctrl+V with image in clipboard | Saved as PNG under `<data>/pasted/<id>.png`, `[Image #n]` inserted, card shown | app/media.rs:22 |
| P766 | Composer: images | Clipboard has no image / no clipboard | Nothing (text paste only) | app/media.rs:33 |
| P767 | Composer: images | Image paste fails | Notice `Can't paste the image: {error}` (error may be `{dir}: {error}` / `{path}: {error}`) | app/media.rs:35 |
| P768 | Composer: images | Drop image file on window | Attached as image with dimensions, token inserted | app/media.rs:44 |
| P769 | Composer: images | Drop non-image file on window | `@path` mention inserted and remembered | app/media.rs:48 |
| P770 | Composer: images | Image card | Colored border by n (5 colors), `#n`, thumbnail, `{w}x{h}`; shown only while its token is in text | session/composer/mod.rs:801 |
| P771 | Composer: images | Click X on image card | Removes `[Image #n]` token from text (undoable), card hides | session/composer/mod.rs:938 |
| P772 | Composer: pickers | Click chip (Toggle) | Opens its menu (toggle closes; another chip switches); menu floats, closes on outside press | session/composer/mod.rs:562 |
| P773 | Composer: pickers | Pick a row | Menu closes; selection applied; intent emitted | session/composer/mod.rs:606 |
| P774 | Composer: pickers | Harness chip (Bot icon) | Shown only with >1 harness; label harness or `Harness`; unavailable harness rows inert; detail shown | session/composer/mod.rs:668 |
| P775 | Composer: pickers | Model chip (Sparkles) | Shown if models or actions; label short name (strips `Claude `) or `Model`; rows detail `{provider}` or `{provider} · {role}`; action rows after models → ModelAction | session/composer/mod.rs:669 |
| P776 | Composer: pickers | Workflow chip (GitFork) | Label workflow or `Default`; disabled with tooltip `Available with OMP sessions` when workflows disabled; trailing row `Edit workflows…` → OpenRules | session/composer/mod.rs:670 |
| P777 | Composer: pickers | Effort chip (Brain) | Shown if levels; label capitalized level or `Effort`; opens effort card | session/composer/mod.rs:671 |
| P778 | Composer: pickers | Effort card slider drag | Title shows dragged level; dots per level | session/composer/mod.rs:593 |
| P779 | Composer: pickers | Effort slider release | Level applied → EffortChanged; card stays open | session/composer/mod.rs:597 |
| P780 | Composer: pickers | Click model name in effort card | Toggles Model menu | session/composer/mod.rs:759 |
| P781 | Composer: pickers | Access chip (Shield) | Shown if options; label or `Permissions`; two-line rows with detail | session/composer/mod.rs:672 |
| P782 | Composer: pickers | `Rules` button | OpenRules; disabled with tooltip `Available with OMP sessions` | session/composer/mod.rs:676 |
| P783 | Composer: pickers | Project chip (compact, Files icon) | Options `No project` + projects; label ellipsized to 1/3 row; pick → ProjectPicked | session/composer/mod.rs:695 |
| P784 | Composer: pickers | Mode chip (compact, FileText) | SessionMode::ALL; pick → ModeChanged | session/composer/mod.rs:696 |
| P785 | Composer: pickers | Folder chip | Folder path + git branch, path-ellipsized; full path tooltip (hidden while open); rows = workspace + known folders (branch detail) → FolderPicked; actions `Choose another folder…` → BrowseFolders, `Show in Files` → OpenWorkspace | session/composer/mod.rs:780 |
| P786 | Composer: pickers | Palette `composer.mode.<mode>` / `composer.effort.<level>` / `composer.model.<index>` | Picks via pick_key; unknown → notice `Unknown command {prefix}{arg}`; listed only with active session as `Mode: {m}`, `Effort: {e}`, `Model: {m}` | app/keys.rs:107 |
| P787 | Composer: working | Indicator label | Hidden when idle or waiting on a decision; `Starting session…`, `Working…`, `Thinking…`, or running tool call title (≤60 chars + `…`) | session/composer/mod.rs:436 |
| P788 | Composer: working | Trailer | `esc to interrupt`, or `{elapsed} · esc to interrupt` (`Ns`, `Mm SSs`, `Hh MMm`) while Running | session/composer/working.rs:93 |
| P789 | Composer: working | Spinner + shimmer animation | Tick 90ms focused / 1s unfocused (only elapsed updates when window unfocused) | session/composer/mod.rs:837 |
| P790 | Composer: working | Window focus/unfocus | WindowFocused updates focus for own window | session/composer/mod.rs:587 |
| P791 | Composer: highlight | `/command` at start | Accent bold | session/composer/highlight.rs:108 |
| P792 | Composer: highlight | `@mention` tokens | Blue | session/composer/highlight.rs:150 |
| P793 | Composer: highlight | `[Image #n]` tokens | Bold in image color | session/composer/highlight.rs:168 |
| P794 | Composer: highlight | Keywords `ultrathink`, `chillax`, `orchestrate`, `workflowz`, `jevify` (standalone) | Bold animated gradient shimmer | session/composer/highlight.rs:25 |
| P795 | Composer: IME | Preedit / IME closed | Composing flag set/cleared | session/composer/mod.rs:818 |

## 6. Transcript and decisions

| P | area / screen | user action | observable effect | old anchor |
|---|---|---|---|---|
| P796 | Transcript: rows | User message row | Right-aligned raised bubble (max 40 em), selectable text; `Rewind` button (hidden when read-only/detached) and `Copy message` button | session/transcript/rows.rs:205 |
| P797 | Transcript: rows | Assistant message row | Markdown prose (streamed incrementally) or selectable plain text; `[interrupted]` when cancelled; muted local time (`14:02:31`, `Dec 3 14:02:31` on other days) and `Copy message` when non-empty; red `Failed` on error status | session/transcript/rows.rs:217 |
| P798 | Transcript: rows | System message row | Muted label-size text | session/transcript/rows.rs:36 |
| P799 | Transcript: rows | Thinking row | Time + collapsed italic note `Thinking…` while streaming / `Thought`; click header toggles expanded body (muted italic text). A thought next to tool calls joins their run (P801) | session/transcript/rows.rs:37 |
| P800 | Transcript: rows | Compaction row | Note `Conversation compacted` / `Compacted 1 turn` / `Compacted {n} turns`; click expands text | session/transcript/rows.rs:41 |
| P801 | Transcript: rows | Activity run (thoughts and tool calls between two messages, folded into one row) | Start time; header `{verb} {title}` (single) or `{verb} {n} {noun(s)}` (Read/Edited/Wrote/Ran/Searched/Listed/Fetched/Searched the web for/Ran agent; unknown tool: `{tool} {n} calls`), mixed runs add `{n} thought(s)`; `running…` / `thinking…` or duration; `{n} failed` red; `cancelled`; icon red on error | session/transcript/rows.rs:236 |
| P802 | Transcript: rows | Expand activity run | Same-tool runs: per call a time + `{verb} {title}` line, `Input` / `Result` / red `Error` captions with mono well (first MAX_LINES/MAX_BYTES, `… {bytes} more`), `Failed` when errored without result. Mixed runs: one foldable row per thought, call and job, each with its time | session/transcript/rows.rs:254 |
| P803 | Transcript: rows | Job row | Start time, `Agent` (Cpu) or `Shell` (Terminal), name (title/command/agent) mono, status word (`running…`/`done`/`failed`/`cancelled`), `exit {code}` red when nonzero; expand shows tail of output with `… {bytes} more` | session/transcript/rows.rs:272 |
| P804 | Transcript: rows | Todo row | ☐ pending / ◐ in progress / ☑ done (muted) / ☒ cancelled (muted) + text | session/transcript/rows.rs:51 |
| P805 | Transcript: rows | Surface row | `Surface` + name/uri mono + mode | session/transcript/rows.rs:61 |
| P806 | Transcript: rows | Ext event row (non-suppressed) | Wrench, harness, type (`event` default); expand shows raw/text block | session/transcript/rows.rs:65 |
| P807 | Transcript: rows | Decision row | Slot filled by the decision card from decisions area | session/transcript/mod.rs:250 |
| P808 | Transcript: folding | Click a foldable header (Message::Toggle) | Expands/collapses row; chevron right/down | session/transcript/mod.rs:218 |
| P809 | Transcript: prose | Markdown rendering | Paragraphs, headings H1–H6 sizes, bullet `•` lists, task-list checkboxes (display), quotes, inline code sized as code | session/transcript/prose.rs:142 |
| P810 | Transcript: prose | Code block | Horizontally scrollable mono well with `Copy code block` button (copies original source code of that block) | session/transcript/prose.rs:179 |
| P811 | Transcript: copy | Click `Copy message` / `Copy code block` (Message::Copy) | Text written to clipboard | session/transcript/mod.rs:226 |
| P812 | Transcript: links | Click link in assistant prose (press+release on same link span without dragging) | Intent::OpenLink | session/transcript/selection.rs:132 |
| P813 | Transcript: links | OpenLink handled (Message::Chat) | Non-http(s) → notice `Only web links open in the browser: {link}`; open failure → `Can't open {link}: {error}`; else browser opens | areas/sessions/mod.rs:286 |
| P814 | Transcript: selection | Press+drag across text blocks of one message | Selects text across blocks in document order; press elsewhere or window unfocus clears selection | session/transcript/selection/group.rs:104 |
| P815 | Transcript: selection | Ctrl/Cmd+C with selection (no Alt/Shift) | Selected text (blocks joined by blank line) copied via Message::Copy | session/transcript/selection/group.rs:107 |
| P816 | Transcript: selection | Click without dragging | Clears selection | session/transcript/selection/group.rs:123 |
| P817 | Transcript: rewind | Click `Rewind` on a user message | Intent::Rewind → session rewound to before that turn (new branch session); failure notice `Can't rewind this session: {error}` | areas/sessions/branch.rs:122 |
| P818 | Transcript: rewind | Rewind without active session | Nothing | areas/sessions/mod.rs:458 |
| P819 | Transcript: rewind | Rewind on never-started / unavailable harness | Notice `Can't {verb} a session that never started` / `Can't {verb}: {harness} is unavailable` | areas/sessions/branch.rs:72 |
| P820 | Transcript: scrolling | Scroll up | Stops following; `Jump to latest ↓` button appears at bottom | session/transcript/mod.rs:288 |
| P821 | Transcript: scrolling | Scroll to bottom | Resumes following new content | session/transcript/mod.rs:290 |
| P822 | Transcript: scrolling | Click `Jump to latest ↓` | Follow on, snaps to end | session/transcript/mod.rs:227 |
| P823 | Transcript: scrolling | Content grows while following | Auto-snaps to end | session/transcript/mod.rs:297 |
| P824 | Transcript: virtual list | (none: behaviour) | Rows built only around viewport (+overscan, max window); measured heights replace estimates; row above viewport resizing shifts offset to keep reading position | session/transcript/mod.rs:300 |
| P825 | Transcript: virtual list | Live DOM patches | Insert appends rows or restructures turn; Set/Append re-estimate & stream markdown; Remove of session reloads | session/transcript/mod.rs:194 |
| P826 | Decision: all | Card header | `{harness or "The agent"} {label}` + tool (accent) + title (muted; omitted for approval with tool); focused card uses attention surface | session/decisions/card.rs:229 |
| P827 | Decision: all | Footer status | `Sending answer…` (pending); `View only: you can't answer this prompt`; answered: summary + ` by {who}` / ` by timeout (default answer)`; `Skipped` when empty; `Expired` (+ by); `Cancelled`; form answer JSON mono; reason line (mono for edited plan) | session/decisions/card.rs:245 |
| P828 | Decision: all | Who name | Local key shown as local host name; 32+ char alnum ids shortened to 8 chars | session/decisions/card.rs:280 |
| P829 | Decision: all | Focus | Oldest open (waiting, not pending) card of active session takes keys; none when view-only | session/decisions/mod.rs:135 |
| P830 | Decision: keys | Digit 1–9 (no Ctrl/Alt/Logo) | Highlights option n (multi question: toggles it) | session/decisions/mod.rs:55 |
| P831 | Decision: keys | Enter | Confirm focused card (highlighted option / typed text / form / edited plan) | session/decisions/mod.rs:53 |
| P832 | Decision: keys | Esc (app Esc chain, after overlays/full panes) | Dismisses focused card: deny / reject / leave plan edit / skip | app.rs:611 |
| P833 | Decision: keys | Keys while a screen is shown | Ignored; Dismiss closes the screen | areas/decisions/mod.rs:181 |
| P834 | Decision: answer | Any answer | Card locks (pending) until DOM records it; sent to harness; remote-host decisions forwarded to tools area; app plan reviews forwarded to sessions AnswerPlan | areas/decisions/mod.rs:104 |
| P835 | Decision: answer | Harness not running | Card reopens; notice `This session's harness isn't running; send a prompt to resume it, then answer` (not for timeout answers) | areas/decisions/mod.rs:124 |
| P836 | Decision: answer | Harness refuses answer | Card reopens; notice `The answer wasn't taken: {error}` | areas/decisions/mod.rs:222 |
| P837 | Decision: answer | Link click in plan markdown | Opens URL; failure notice is the error text | areas/decisions/mod.rs:135 |
| P838 | Decision: answer | Peer answer (Message::Answer) / view-only peer (ViewOnly) | Routed like own answer / card shows view-only footer and inert controls | areas/decisions/mod.rs:226 |
| P839 | Decision: approval | Header | TriangleAlert, `wants to run` (with tool) / `needs approval` | session/decisions/card.rs:363 |
| P840 | Decision: approval | Preview | Unified diff (path + tinted +/- lines, first 300 lines) or mono body | session/decisions/card.rs:372 |
| P841 | Decision: approval | Click `Show all {n} lines` / `Show fewer lines` | Toggles full diff (diffs >300 lines) | session/decisions/card.rs:375 |
| P842 | Decision: approval | Click `1 Allow once` / `2 Allow for this session` (only if offered) / `Deny` | Answers allow_once / allow_session / deny (+ reason) | session/decisions/card.rs:367 |
| P843 | Decision: approval | Type in `Reason for denying (optional)`; Enter in it | Reason text; Enter denies with reason | session/decisions/card.rs:383 |
| P844 | Decision: approval | Answered tone | Allowed/`Allowed for this session` green, `Denied` red | session/decisions/card.rs:390 |
| P845 | Decision: question | Header | CircleDot `asks` + title; body text | session/decisions/card.rs:406 |
| P846 | Decision: question | Click numbered option (single) | Answers that option | session/decisions/card.rs:410 |
| P847 | Decision: question | Toggle checkbox `{n} {option}` (multi) | Ticks option; `Submit` sends ticked options | session/decisions/card.rs:433 |
| P848 | Decision: question | Type in `Type your own answer`; Enter or `Send` | Sends typed answer (empty ignored) | session/decisions/card.rs:436 |
| P849 | Decision: question | Click `Skip` | Answers with no values (`Skipped`) | session/decisions/card.rs:426 |
| P850 | Decision: plan | Header/body | FileText `proposes a plan`; plan rendered as markdown | session/decisions/card.rs:471 |
| P851 | Decision: plan | Click `Approve` | Answers approve | session/decisions/card.rs:475 |
| P852 | Decision: plan | Click `Edit` | Opens 320px mono editor with plan text | session/decisions/card.rs:461 |
| P853 | Decision: plan | Edit plan text; `Submit edited plan`/Enter | Answers edit with edited text as reason (`Approved with edits`) | session/decisions/card.rs:478 |
| P854 | Decision: plan | `Cancel` / Esc while editing | Leaves editor without answering | session/decisions/card.rs:482 |
| P855 | Decision: plan | Click `Reject`; Enter in `Feedback for rejecting` | Answers reject with feedback | session/decisions/card.rs:483 |
| P856 | Decision: form | Header | SlidersHorizontal `needs input`; optional body text | session/decisions/card.rs:517 |
| P857 | Decision: form | Fields | Label (`{label} *` if required), description, checkbox (boolean), pick list `Choose…` (enum), checkboxes (multi), text input placeholder field name (string/number/integer; Enter submits); errors `Required` / `Enter a number` / `Enter a whole number` | session/decisions/card.rs:557 |
| P858 | Decision: form | Click `Submit` | Validates; sends JSON object; field errors shown on failure | session/decisions/card.rs:522 |
| P859 | Decision: form | Click `Skip` / Esc | Answers with no values | session/decisions/card.rs:528 |
| P860 | Decision: form | Bad schema | Red `This form can't be shown: {error}` (`the field schema is not valid JSON: {e}`, ``the field schema is not an object schema with `properties` ``, ``field `{field}` has unsupported type `{ty}` ``) or `This form declares no fields`; Skip only | session/decisions/card.rs:537 |
| P861 | Decision: notify | New waiting decision while window in background | System notification `{title or "A session"} {needs approval\|has a question\|has a plan to review\|needs a form filled in}` with summary `{tool/title}: {first line}` | session/decisions/mod.rs:120 |
| P862 | Decision: notify | System notification fails | Notice once `System notifications are unavailable: {error}` | areas/decisions/mod.rs:206 |
| P863 | Decision: unattended | Decision's own default+timeout_ms | Applied at deadline (wins over policy), answered by `timeout` | session/decisions/card.rs:164 |
| P864 | Decision: unattended | Policy timeout passes (500ms clock while pending) | Default answer sent once; card locks; refusing answers (deny/reject) get reason `Nobody answered within {30 s\|2 min…}` unless configured | session/decisions/unattended.rs:75 |
| P865 | Decision: unattended | Open settings (`decisions.settings` `Unattended prompt settings`) | Screen `Unattended prompts` with `Done` button; count `No prompt is waiting.` / `1 prompt is waiting.` / `{n} prompts are waiting.` | areas/decisions/mod.rs:151 |
| P866 | Decision: unattended | Toggle `Answer waiting prompts after a timeout` | On: approvals deny + plans reject after 5 min (existing kinds kept); off: clears all; saved, failure `Can't save the unattended prompt settings: {error}` | session/decisions/unattended.rs:105 |
| P867 | Decision: unattended | Palette `Unattended prompts: deny approvals and reject plans after 5 min` / `Unattended prompts: wait for someone` | Enables / disables | areas/decisions/mod.rs:155 |
| P868 | Decision: unattended | Per-kind pick list (Approvals/Plan reviews/Forms) | `Wait for someone`, presets (`Deny`, `Allow for this session`, `Allow once`; `Reject`, `Approve`; `Submit the form's defaults`); unknown config value shows `Value from the config file` | session/decisions/unattended.rs:119 |
| P869 | Decision: unattended | Questions text input `Option or typed answer; empty waits` | Option label picks option, else typed answer; empty = wait | session/decisions/unattended.rs:115 |
| P870 | Decision: unattended | Timeout pick list | 30 s, 1 min, 2 min, 5 min, 15 min, 30 min (+ custom value) | session/decisions/unattended.rs:132 |
| P871 | Decision: unattended | Config read failure at start | `Can't read the unattended prompt settings: {error}` | areas/decisions/mod.rs:170 |
| P872 | Decision: unattended | Click `Done` | Closes settings screen | areas/decisions/mod.rs:232 |

## 7. Session lifecycle

| P | area / screen | user action | observable effect | old anchor |
|---|---|---|---|---|
| P873 | Lifecycle: start | Submit composer prompt with no active session | `Command::Start{prompt}` on selected harness: creates journal, prepares config (areas contribute + host tools), launches adapter.start; prompt sent once running | app.rs:404 |
| P874 | Lifecycle: start | Start while another session is starting | notice `A session is already starting`; prompt returned to composer (give_back) | runtime/lifecycle.rs:174 |
| P875 | Lifecycle: start | Start with no harness selected/available | notice `No harness is available on this machine`; prompt returned to composer | runtime/lifecycle.rs:177 |
| P876 | Lifecycle: start | Start on harness whose probe says unavailable | notice `{label} is unavailable`; prompt returned | runtime/lifecycle.rs:180 |
| P877 | Lifecycle: start | Journal creation fails | notice `Can't create session {id}: {error}`; prompt returned | runtime/session.rs:205 |
| P878 | Lifecycle: start | New session id format | `omgui-{now_ms}-{pid}-{counter}` | runtime/session.rs:345 |
| P879 | Lifecycle: start | Prepared config base | session_id, node, cwd (DOM `cwd` attr else runtime cwd), project (DOM attr else active project), mode (DOM else Normal), executable (harness entry), approval_mode (access) | runtime/lifecycle.rs:155 |
| P880 | Lifecycle: start | PrepareSession for a fresh start (not resume) | clears the current notice before preparing | app/lifecycle.rs:133 |
| P881 | Lifecycle: start | Harness start fails | journal deleted; notice `{error}` or `{error}; Can't close session {id}: {e}`; StartFailed → composer turn ended, harness picker re-synced, carried draft handed back to center | runtime/lifecycle.rs:344 |
| P882 | Lifecycle: start | StartFailed reaction | sidebar running flag synced, `show_harness`, composer turn_ended, carried draft prepended to center draft | app/lifecycle.rs:149 |
| P883 | Lifecycle: started | Session starts/spawn runs | harness attached, session becomes active (Activated), SessionStarted: closes screen, carried draft moved into it, Files refreshed + diff reread; queued prompt sent (SendRequested) | runtime/lifecycle.rs:383 |
| P884 | Lifecycle: started | Started session discarded while starting | harness released (shutdown) | runtime/lifecycle.rs:385 |
| P885 | Lifecycle: started | SessionStarted reaction | close screen, sync running, carried draft hand-over, After::RefreshFiles + After::Diff | app/lifecycle.rs:167 |
| P886 | Lifecycle: complete | Operation completes after its session closed | the started/resumed harness is shut down, nothing else | runtime/lifecycle.rs:329 |
| P887 | Lifecycle: send | Send to active running session | areas' before_send rewrite prompt; session busy; TurnStarted (composer turn_started); harness.send | app/lifecycle.rs:105 |
| P888 | Lifecycle: send | Send to active session with no running harness | resumes instead (Command::Send → resume) | runtime/lifecycle.rs:230 |
| P889 | Lifecycle: send | harness.send/interrupt call fails | notice `{error}`; busy active session marked idle + TurnEnded | runtime/lifecycle.rs:318 |
| P890 | Lifecycle: send | SendRequested after start/resume | sidebar running synced; sends through `send` (before_send applies) | app/lifecycle.rs:201 |
| P891 | Lifecycle: send | PromptReturned | prompt text given back into the composer editor | app/lifecycle.rs:200 |
| P892 | Lifecycle: resume | Send to idle stored session while another starts | notice `A session is already starting`; prompt returned | runtime/lifecycle.rs:200 |
| P893 | Lifecycle: resume | Session's harness not runnable here | notice `This session's harness isn't available here; continuing in a new session`; starts new session with prompt | runtime/lifecycle.rs:206 |
| P894 | Lifecycle: resume | Resume launches | selected harness set to session's; config prepared with resume=true from DOM attrs; adapter.resume(config, dom, writer) | runtime/lifecycle.rs:211 |
| P895 | Lifecycle: resume | Resume succeeds | harness attached, session opened/activated, prompt sent | runtime/lifecycle.rs:359 |
| P896 | Lifecycle: resume | Resume fails Unsupported/Parse | notice `Can't resume this session ({error}); continuing in a new session`; ContinueRequested (folder = session cwd if exists and differs) | runtime/lifecycle.rs:366 |
| P897 | Lifecycle: resume | Resume fails NotFound / msg contains "not found" | notice `This session's harness history is gone; continuing in a new session`; continue in new session | runtime/lifecycle.rs:371 |
| P898 | Lifecycle: resume | Resume fails otherwise | notice `{error.msg}`; ResumeFailed → sidebar sync, composer turn_ended; prompt dropped | runtime/lifecycle.rs:375 |
| P899 | Lifecycle: continue | ContinueRequested | After::Continue: switches folder (notice `Working in {path}`) when given, then Start with the prompt | app.rs:323 |
| P900 | Lifecycle: spawn | Fork/rewind/compact spawn while a session is starting | notice `A session is already starting` | runtime/lifecycle.rs:238 |
| P901 | Lifecycle: spawn | Spawn launches | prepare (contribute/host tools) then area-provided start closure; on success journal loaded, becomes active | runtime/lifecycle.rs:242 |
| P902 | Lifecycle: spawn | Spawned session can't be loaded after start | notice `Can't open session {id}: {error}`; harness released | runtime/lifecycle.rs:350 |
| P903 | Lifecycle: spawn | Spawn start fails | half-created journal deleted; notice `{error}` | runtime/lifecycle.rs:357 |
| P904 | Lifecycle: open | Click Recents/Pinned row / start-view Recent row / session tree row | `Command::Open`: no-op if already active; loads journal; Activated → screen closed, chat/composer/sidebar present it | runtime/lifecycle.rs:251 |
| P905 | Lifecycle: open | Open fails | notice `Can't open session {id}: {error}` | runtime/session.rs:217 |
| P906 | Lifecycle: open | Activated(Some) reaction | closes any screen overlay before dispatch | app/lifecycle.rs:140 |
| P907 | Lifecycle: present | Active session shown | chat loads DOM, composer follows session (draft swap per session, busy state), activity, sidebar upsert+active, top-bar status, After::Present(cwd) → folder chip + terminal follow | app/lifecycle.rs:209 |
| P908 | Lifecycle: present | No active session | chat cleared, composer/terminal follow runtime cwd | app/lifecycle.rs:215 |
| P909 | Lifecycle: drafts | Switch sessions with unsent composer text | text kept as that session's draft; restored when it is shown again (center has its own draft) | app/lifecycle.rs:237 |
| P910 | Lifecycle: drafts | Session closed with a draft and a successor | draft prepended to successor's draft; successor None → carried to the next session that starts | app/lifecycle.rs:290 |
| P911 | Lifecycle: status | Top bar status | latest turn: `Running`, `Waiting`, `Interrupted` (cancelled), `Error`; none when done | app/lifecycle.rs:393 |
| P912 | Lifecycle: status | Sidebar running indicator | session busy and driven by live or starting harness | app/lifecycle.rs:380 |
| P913 | Lifecycle: status | StatusChanged | sidebar running synced; top bar status updated when active | app/lifecycle.rs:192 |
| P914 | Lifecycle: status | SummaryChanged | sidebar row upserted with new title/project/etc. | app/lifecycle.rs:186 |
| P915 | Lifecycle: status | Session with no running harness | composer activity Idle regardless of DOM | app/lifecycle.rs:372 |
| P916 | Lifecycle: feed | Feed frame | events gathered for 16 ms per batch; lag resubscribes from writer DOM (Synced) | runtime/session.rs:18 |
| P917 | Lifecycle: feed | Feed Synced with differing seq | DOM reloaded; Loaded event | runtime/session.rs:238 |
| P918 | Lifecycle: feed | Patch fails to apply | copy reloaded from writer; Loaded event | runtime/session.rs:250 |
| P919 | Lifecycle: feed | Append patches | only transcript and Agents/Jobs tabs updated (no area reactors) | app/lifecycle.rs:282 |
| P920 | Lifecycle: feed | Non-append patch on active session | composer activity refreshed | app/lifecycle.rs:286 |
| P921 | Lifecycle: feed | Feed frame ends: active became busy | TurnStarted (composer busy) | runtime/lifecycle.rs:301 |
| P922 | Lifecycle: feed | Feed frame ends: active became idle | pending access restart runs, then TurnEnded → After::Diff + After::TurnEnded (queued composer message sent unless role hold) | runtime/lifecycle.rs:303 |
| P923 | Lifecycle: feed | Loaded for non-active session | sidebar summary upserted, running synced | app/lifecycle.rs:274 |
| P924 | Lifecycle: derive | Turn inserted | SessionEvent::TurnStarted | runtime/session.rs:326 |
| P925 | Lifecycle: derive | Compaction node inserted | SessionEvent::Compaction | runtime/session.rs:327 |
| P926 | Lifecycle: derive | Decision status waiting/answered | DecisionWaiting / DecisionAnswered (expired/cancelled none) | runtime/session.rs:329 |
| P927 | Lifecycle: derive | Turn status set done/error/cancelled | SessionEvent::TurnEnded{status} | runtime/session.rs:334 |
| P928 | Lifecycle: busy | Busy derivation | any turn Running or Waiting | runtime/session.rs:316 |
| P929 | Lifecycle: turn ended | Turn ends (active) | After::TurnEnded: if sessions.hold(id) skip; else composer.turn_ended next queued message/`/` command runs | app.rs:312 |
| P930 | Lifecycle: interrupt | Stop button / Esc with no screen or card | `Command::Interrupt`: harness.interrupt on busy active session | app.rs:619 |
| P931 | Lifecycle: close | Close session | pending ops dropped; Activated(None) if active; Closed; harness released; close failure notice `Can't close session {id}: {error}` | runtime/lifecycle.rs:263 |
| P932 | Lifecycle: close | Harness shutdown fails | notice `{error}` | runtime/lifecycle.rs:327 |
| P933 | Lifecycle: close | end_session (discard/replace) | close notice stored as ctx notice; deleted session removed from sidebar; active cleared + top-bar status cleared | area.rs:185 |
| P934 | Lifecycle: access | Pick permission in composer access picker | saves `harness.approval_mode` (`Can't save the settings: {error}`), `Command::SetAccess`; same level no-op | app/lifecycle.rs:353 |
| P935 | Lifecycle: access | Access options | `Ask first` (Reads run; edits and commands ask), `Ask and remember`, `Auto-edit`, `Full access`; shown only for harness approval_modes; default always-ask | runtime/lifecycle.rs:17 |
| P936 | Lifecycle: access | Access change while turn runs | notice `{label}: applies once this turn ends`; harness restarted when turn ends | runtime/lifecycle.rs:403 |
| P937 | Lifecycle: access | Access change idle | notice `{label}: applies from your next message`; running harness detached+shut down (restart), next send resumes | runtime/lifecycle.rs:405 |
| P938 | Lifecycle: restart | restart | detach harness, shutdown; failure notice via Done | runtime/lifecycle.rs:412 |
| P939 | Lifecycle: recents | Startup recents load | lists library sessions newest-first; sessions with no turns and no parent are "empty" and deleted unless open; live summaries override; problems joined `; ` as notice | app/lifecycle.rs:318 |
| P940 | Lifecycle: recents | List fails | problem `Can't list sessions: {error}` | runtime/session.rs:290 |
| P941 | Lifecycle: recents | Unreadable session | problem `Session {id} can't be read: {error}` | runtime/session.rs:296 |
| P942 | Lifecycle: recents | Empty session delete fails | problem `Can't delete empty session {id}: {error}` | runtime/mod.rs:73 |
| P943 | Lifecycle: recents | Start view Recent list click | opens that session; list filtered to active project; header `Recent in {place}` / `Recent` | app.rs:682 |
| P944 | Lifecycle: detached | Agents tab Transcript on subagent | read-only transcript window (library session or native file imported to memory); title job label / summary / `Subagent transcript` | areas/sessions/subagents.rs:250 |
| P945 | Lifecycle: detached | Detached transcript load fails | `Can't open the subagent's transcript: {error}` | areas/sessions/subagents.rs:256 |
| P946 | Lifecycle: detached | Native file missing | `The subagent's session {reference} isn't on this machine` | areas/sessions/subagents.rs:261 |
| P947 | Lifecycle: detached | No adapter for parent harness | `The parent session's harness isn't supported here` | areas/sessions/subagents.rs:264 |
| P948 | Lifecycle: detached | Detached chat: rewind intent | ignored; only OpenLink forwarded | app.rs:562 |
| P949 | Lifecycle: harnesses | Default harness | first available with model roles, else first available | runtime/harnesses.rs:66 |
| P950 | Lifecycle: harnesses | Probe result | Unknown status keeps availability; detail always updated | runtime/harnesses.rs:43 |
| P951 | Lifecycle: fork | `/fork` or palette `Fork session` | forks active session as stored; new session `Fork of {title}`, becomes active, Session tab revealed | areas/sessions/mod.rs:368 |
| P952 | Lifecycle: fork | Fork with no active session | `Open a session to fork it` | areas/sessions/branch.rs:104 |
| P953 | Lifecycle: fork | Fork load fails | `Can't fork this session: {error}` | areas/sessions/branch.rs:109 |
| P954 | Lifecycle: fork | Session tree Fork at turn | forks through that turn | areas/sessions/branch.rs:114 |
| P955 | Lifecycle: branch | Branch of never-started session | `Can't {verb} a session that never started` (fork/rewind/compact) | areas/sessions/branch.rs:72 |
| P956 | Lifecycle: branch | Branch harness unavailable | `Can't {verb}: {label} is unavailable` | areas/sessions/branch.rs:76 |
| P957 | Lifecycle: branch | Fork/rewind while source busy | `The earlier branch keeps running; stop it from its own session if it should end` | areas/sessions/branch.rs:85 |
| P958 | Lifecycle: branch | Branch title set fails | spawn fails with `session {id} isn't open` / `session {id} has no root` / commit error | areas/sessions/branch.rs:161 |
| P959 | Lifecycle: rewind | Transcript Rewind on a message / session tree Rewind | new session `{title} (rewound)` = source before that turn; becomes active | areas/sessions/mod.rs:458 |
| P960 | Lifecycle: rewind | Rewind fails | `Can't rewind this session: {error}` | areas/sessions/branch.rs:126 |
| P961 | Lifecycle: compact | `/compact [instructions]` or palette `Compact session` | compacts active session | areas/sessions/mod.rs:366 |
| P962 | Lifecycle: compact | No active session | `Open a session to compact it` | areas/sessions/branch.rs:134 |
| P963 | Lifecycle: compact | Session not running | `Compaction needs the session running: send a message to resume it first` | areas/sessions/branch.rs:138 |
| P964 | Lifecycle: compact | Turn running | `Wait for the turn to end before compacting` | areas/sessions/branch.rs:142 |
| P965 | Lifecycle: compact | Harness has native compaction | notice `Compacting…`; harness.compact(instructions); error notice | areas/sessions/branch.rs:146 |
| P966 | Lifecycle: compact | No small model (omp not installed) | `Compaction needs a small model call through omp, and omp isn't installed` | areas/sessions/branch.rs:150 |
| P967 | Lifecycle: compact | App compaction | notice `Summarizing the session with the small model…`; `@smol` summary into new session `{title} (compacted)`; on activation old session replaced (closed, draft moved, not deleted) | areas/sessions/branch.rs:82 |
| P968 | Lifecycle: compact | Harness compacted itself | spawn error `the harness compacted the session itself` | areas/sessions/branch.rs:61 |
| P969 | Lifecycle: plan mode | Composer mode picker / `/plan` / `/normal` / palette `Enter plan mode`/`Leave plan mode` | sets active session mode | areas/sessions/mod.rs:373 |
| P970 | Lifecycle: plan mode | Harness has native plan mode, not running | `The mode changes once the session runs: send a message first`; picker reverts | areas/sessions/plan.rs:73 |
| P971 | Lifecycle: plan mode | Harness native plan mode, running | harness.set_mode; error notice | areas/sessions/plan.rs:77 |
| P972 | Lifecycle: plan mode | Enter app plan mode during turn | `Plan mode starts between turns: wait for this one to end`; picker → Normal | areas/sessions/plan.rs:82 |
| P973 | Lifecycle: plan mode | Enter app plan mode | gate permit + plan step committed; notice `Plan mode: tools that change files or run commands are blocked until you approve a plan` | areas/sessions/plan.rs:94 |
| P974 | Lifecycle: plan mode | Enter fails | `Can't enter plan mode on {harness label}: {error}`; picker → Normal | areas/sessions/plan.rs:97 |
| P975 | Lifecycle: plan mode | Leave plan mode | plan removed; root `mode=normal` committed; error notice text | areas/sessions/plan.rs:104 |
| P976 | Lifecycle: plan mode | Reopen session in app plan mode | permit restored; failure `Plan mode can't be enforced here: {error}` | areas/sessions/plan.rs:58 |
| P977 | Lifecycle: plan mode | Turn ends done in plan mode | plan text submitted as review decision; failure `Can't raise the plan review: {error}` | areas/sessions/plan.rs:128 |
| P978 | Lifecycle: plan mode | Answer plan card, session not running | card reopened with `The session isn't running: send a message to resume it, then answer the plan` | areas/sessions/plan.rs:136 |
| P979 | Lifecycle: plan mode | Answer plan, not in plan mode | `This session isn't in plan mode anymore` | areas/sessions/plan.rs:140 |
| P980 | Lifecycle: plan mode | Approve / Edit(reason) / Reject(reason) | execute prompt sent, or revise under new permit with prompt sent (active only) | areas/sessions/plan.rs:144 |
| P981 | Lifecycle: plan mode | Plan answer fails | card reopened with `Can't answer the plan: {error}`; plan restored | areas/sessions/plan.rs:175 |
| P982 | Lifecycle: plan mode | before_send in plan mode | prompt wrapped with plan step unless it contains it | areas/sessions/mod.rs:548 |
| P983 | Lifecycle: role | `/role <name>` or palette `Model role: {role} ({first model})` | switch active session's omp model role | areas/sessions/mod.rs:360 |
| P984 | Lifecycle: role | No active session | `Open a session to switch its model role` | areas/sessions/mod.rs:233 |
| P985 | Lifecycle: role | Session not running | `Model roles switch a running session: send a message to resume it first` | areas/sessions/mod.rs:237 |
| P986 | Lifecycle: role | Config not located | `Can't find omp's config: {error}` | areas/sessions/mod.rs:174 |
| P987 | Lifecycle: role | Empty role name | `Name a model role: /role <a\|b\|...>` or `Name a model role: /role <name>` | areas/sessions/mod.rs:244 |
| P988 | Lifecycle: role | Unknown role | `omp has no model role {role}; its roles: {names}` | areas/sessions/mod.rs:244 |
| P989 | Lifecycle: role | Config read errors | `Can't read {path}: {e}` / `Can't read the model roles in {path}: {e}` | areas/sessions/mod.rs:337 |
| P990 | Lifecycle: role | Role while turn running or switching | queued as pending; applied at turn end | areas/sessions/mod.rs:253 |
| P991 | Lifecycle: role | Switch while session gone | `Can't switch to model role {role}: the session no longer runs` | areas/sessions/mod.rs:263 |
| P992 | Lifecycle: role hold | Switch starts on idle active session | composer marked busy so sent prompts queue until switch ends | areas/sessions/mod.rs:268 |
| P993 | Lifecycle: role | Role set ok | notice `Model role {role}: {model}` or `Model role {role}: {model}; {effort_error}`; next prompt gets role note | areas/sessions/mod.rs:487 |
| P994 | Lifecycle: role | Role set fails | `Can't switch the model role: {error}` | areas/sessions/mod.rs:485 |
| P995 | Lifecycle: role hold | Switch ends | held queue released (ReleaseRoleQueue → composer turn_ended if active idle) | areas/sessions/mod.rs:141 |
| P996 | Lifecycle: role hold | Turn end with role due | queued prompts held | areas/sessions/mod.rs:132 |
| P997 | Lifecycle: model | `/model` empty | `Name the model: /model <provider/model>, or pick one in the model picker` | areas/sessions/mod.rs:353 |
| P998 | Lifecycle: model | `/model <id>` | forwarded to Models area Model pick | areas/sessions/mod.rs:356 |
| P999 | Lifecycle: commands | Harness-listed commands | composer `/` list = app commands + harness commands (`{harness}: {description}`) from latest commands ext | areas/sessions/mod.rs:296 |
| P1000 | Lifecycle: delete | Sidebar row X / palette `Delete session` | tree/state forgotten; open session discarded (closed, journal deleted), else library delete + sidebar remove; pin dropped and saved | areas/sessions/mod.rs:194 |
| P1001 | Lifecycle: delete | Delete fails | `Can't delete session {id}: {error}` | areas/sessions/mod.rs:202 |
| P1002 | Lifecycle: delete | Pins save fails | `Can't save the pins: {error}` | areas/sessions/mod.rs:211 |
| P1003 | Lifecycle: delete | Delete a peer's session row | `A peer's session is deleted on its own node; revoke or let the grant end to hide it` | app.rs:439 |
| P1004 | Lifecycle: import | Palette `Import native session…` / `/import` | Import screen: native sessions discovered in ~/.omp, ~/.claude, ~/.codex | areas/sessions/transfer.rs:48 |
| P1005 | Lifecycle: import | Rescan / Done buttons | rediscover / close screen | areas/sessions/transfer.rs:127 |
| P1006 | Lifecycle: import | Path field + Import (or Enter) | imports file (disabled when empty) | areas/sessions/transfer.rs:132 |
| P1007 | Lifecycle: import | Row Import button | imports that discovered file | areas/sessions/transfer.rs:171 |
| P1008 | Lifecycle: import | Listing | up to 200; `{n} older sessions are not listed; import them by path.`; empty `No native sessions found in ~/.omp, ~/.claude or ~/.codex`; badge omp/Claude Code/Codex/OpenCode | areas/sessions/transfer.rs:135 |
| P1009 | Lifecycle: import | Import ok | status `Imported {path}`; session opened | areas/sessions/transfer.rs:83 |
| P1010 | Lifecycle: import | Unknown file | `Can't import: {path} isn't a session file of a known harness` | areas/sessions/transfer.rs:75 |
| P1011 | Lifecycle: import | Harness can't import | `Can't import: This app can't import {harness} sessions` | areas/sessions/transfer.rs:76 |
| P1012 | Lifecycle: import | Import error | status + notice `Can't import: {error}` | areas/sessions/transfer.rs:88 |
| P1013 | Lifecycle: export | `/export` / palette / screen `Export {harness} file` | native export to path or `<data>/exports/{id}.jsonl` (`.json` opencode) | areas/sessions/transfer.rs:94 |
| P1014 | Lifecycle: export | `/export-xml` / `Export XML (debug)` | XML export `{id}.xml` | areas/sessions/mod.rs:393 |
| P1015 | Lifecycle: export | Export path field | empty uses default exports folder | areas/sessions/transfer.rs:145 |
| P1016 | Lifecycle: export | No active session | `Open a session to export it` (screen shows `Open a session to export it.`) | areas/sessions/transfer.rs:96 |
| P1017 | Lifecycle: export | Result | notice+status `Exported to {path}` / `Can't export: {error}`; `{label} sessions can't be exported`; dir error `{dir}: {error}` | areas/sessions/transfer.rs:113 |
| P1018 | Lifecycle: subagents | Agents tab open subagent | subagent tab in center strip (`{title} · {id}`), transcript fetched | areas/sessions/subagents.rs:127 |
| P1019 | Lifecycle: subagents | Click Conversation / child tab | selects; fetch if not loaded or live | areas/sessions/subagents.rs:171 |
| P1020 | Lifecycle: subagents | Tab X | closes subagent tab | areas/sessions/subagents.rs:178 |
| P1021 | Lifecycle: subagents | Type + Send/Enter to subagent | harness.message_subagent; `Sending…`; error box with msg, draft restored, Closed → not addressable; refetch | areas/sessions/subagents.rs:204 |
| P1022 | Lifecycle: subagents | Live polling | every 1s while selected tab live and messaging supported | areas/sessions/mod.rs:627 |
| P1023 | Lifecycle: subagents | Subagent job ends | tab refetched; status badge | areas/sessions/subagents.rs:290 |
| P1024 | Lifecycle: subagents | Notes | `Parent session is not running` / `Subagent messaging not supported` (`{harness} doesn't let Oh My GUI message its subagents. Use Transcript in the Agents tab to read a copy.`) / finished `{id} has finished, so OMP no longer accepts messages for it...` / `{id} isn't accepting messages right now...`; empty `No transcript messages yet`, `Loading subagent transcript…`, `No transcript loaded` | areas/sessions/subagents.rs:334 |
| P1025 | Lifecycle: jobs | Cancel job in Agents/Jobs tab | `Interrupting the turn that runs this job`; harness.interrupt | areas/sessions/mod.rs:160 |
| P1026 | Lifecycle: links | Transcript link click | non-http: `Only web links open in the browser: {link}`; failure `Can't open {link}: {error}` | areas/sessions/mod.rs:288 |
| P1027 | Lifecycle: advisor | Turn ends done on harness without advisor | small model reviews turn; note recorded and joined to next prompt; `The advisor failed: {error}`; `Can't record the advisor's note: {error}` | areas/sessions/hooks.rs:57 |
| P1028 | Lifecycle: tree | Session tab | fork family (parent_session/forked_at), turn rows first line; Open/Fork/Rewind intents | areas/sessions/mod.rs:448 |
| P1029 | Lifecycle: projects | Palette `Open project: {name}` | activate project with its folder, show page | areas/projects/mod.rs:308 |
| P1030 | Lifecycle: projects | Palette `Pin project: {name}` / `Unpin project: {name}` | toggles sidebar project pin (saved) | areas/projects/mod.rs:291 |
| P1031 | Lifecycle: projects | Unknown projects.* command | `Unknown command projects.{arg}` | areas/projects/mod.rs:299 |
| P1032 | Lifecycle: projects | Project list fails | `Can't list projects: {error}` | areas/projects/mod.rs:341 |
| P1033 | Lifecycle: projects | Activate project (chip pick / Activate msg) | ActivateProject: shell active project + project tab; runtime project/cwd set, Files root, recent folders, saved `active_project` (`Can't save the settings: {error}`), areas project_activated, terminal+diff follow | app/workspace.rs:167 |
| P1034 | Lifecycle: projects | Composer project chip with session shown | moves session to picked project (or none) | app/workspace.rs:184 |
| P1035 | Lifecycle: projects | Composer project chip with no session, pick none | clears active project; saved | app/workspace.rs:199 |
| P1036 | Lifecycle: projects | Sidebar project + (new chat in project) | next new session contributes project + folder; starts session | areas/projects/mod.rs:388 |
| P1037 | Lifecycle: projects | Sidebar Move menu (folder icon) → project / none | `Move` via project service; `Can't move the session: {error}`; list reloaded | areas/projects/mod.rs:460 |
| P1038 | Lifecycle: projects | Sidebar project X | page with delete confirmation | areas/projects/mod.rs:396 |
| P1039 | Lifecycle: projects | Confirm delete project | `Can't delete project {project}: {error}`; on success page closed, ForgetProject (tab, pin saved, clear active) | areas/projects/mod.rs:411 |
| P1040 | Lifecycle: projects | Concurrent project op | `Wait for the current project operation to finish` | areas/projects/mod.rs:241 |
| P1041 | Lifecycle: projects | Change folder | folder dialog; `Can't change the folder of {project}: {error}`; re-activates if active | areas/projects/mod.rs:455 |
| P1042 | Lifecycle: projects | Folder dialog error | notice `{error}` | areas/projects/mod.rs:452 |
| P1043 | Lifecycle: projects | Create project | `{folder} isn't a folder` in form; error in form or `Can't create project {name}: {error}`; success opens it | areas/projects/mod.rs:428 |
| P1044 | Lifecycle: projects | Page session toggle include | `Can't change the session's context toggle: {error}` on page | areas/projects/mod.rs:371 |
| P1045 | Lifecycle: projects | Page open session | close screen, open session | areas/projects/mod.rs:375 |
| P1046 | Lifecycle: projects | Context build fails | `Can't build the context of project {project}: {error}` | areas/projects/mod.rs:379 |
| P1047 | Lifecycle: projects | Digest failure | `Digest of session {session} failed: {error}` | areas/projects/mod.rs:384 |
| P1048 | Lifecycle: projects | Overview load fails | page error `Can't load project {project}: {e}` | areas/projects/mod.rs:350 |
| P1049 | Lifecycle: projects | Open terminal-history row | imports omp terminal session into project and opens; `Can't open OMP terminal session: {error}`; conflict `The terminal session changed since this project was opened` | areas/projects/mod.rs:469 |
| P1050 | Lifecycle: projects | Confirm delete terminal-history row | deletes omp session file; `Can't delete OMP terminal session: {error}` | areas/projects/mod.rs:488 |
| P1051 | Lifecycle: projects | Forget project | removes open tab, pin (saved `pinned_projects`), clears active project | app/workspace.rs:206 |
| P1052 | Lifecycle: folder | Composer folder pick | `{path} isn't a folder`; same no-op; else `Working in {path}` and active session replaced by a fresh Start | app/workspace.rs:112 |
| P1053 | Lifecycle: peers | Sidebar row of peer session (`peer:<key>:<id>`) | OpenRecent: reuses open live mirror or `open_remote`, shows Peers screen | areas/peers/mod.rs:293 |
| P1054 | Lifecycle: peers | Peer sessions in Recents | upserted as `peer:{peer}:{id}`, title or `Session {id}`; stale removed | areas/peers/mod.rs:143 |
| P1055 | Lifecycle: peers | Node not running | `The peer node isn't running; see the notice from startup` | areas/peers/mod.rs:180 |
| P1056 | Lifecycle: peers | Node open fails | `The peer node can't open its stores: {error}` | areas/peers/mod.rs:122 |
| P1057 | Lifecycle: peers | Network config read fails | `Can't read the network settings, using the defaults: {error}` | areas/peers/mod.rs:87 |
| P1058 | Lifecycle: peers | Endpoint start fails | `The peer endpoint didn't start: {error}` | areas/peers/mod.rs:275 |
| P1059 | Lifecycle: peers | Node call fails | notice `{error}` | areas/peers/mod.rs:283 |
| P1060 | Lifecycle: peers | Peer prompts this node | opens session, sends prompt by peer; `{peer} sent a prompt to this session` | areas/peers/mod.rs:219 |
| P1061 | Lifecycle: peers | Peer answers a decision | forwarded to decisions Answer | areas/peers/mod.rs:221 |
| P1062 | Lifecycle: peers | Remote view Fork to this node | fork_remote; opens local session; `Forked into a session on this node; it runs on this node's harness and keys` | areas/peers/mod.rs:198 |
| P1063 | Lifecycle: peers | Remote prompt input + send | `{peer} didn't take the prompt: {error}`; input cleared on success | areas/peers/remote.rs:197 |
| P1064 | Lifecycle: peers | Remote decision answer | `{peer} didn't take the answer: {error}`; card reopened | areas/peers/remote.rs:182 |
| P1065 | Lifecycle: peers | Remote transcript Rewind | `Only the owner rewinds this session; fork it to rewind a copy on this node` | areas/peers/remote.rs:160 |
| P1066 | Lifecycle: peers | Remote link | open_url error notice | areas/peers/remote.rs:153 |
| P1067 | Lifecycle: peers | Remote view Close X | closes mirror and screen | areas/peers/remote.rs:204 |
| P1068 | Lifecycle: peers | Remote feed ends | footer `No longer following {peer}: {reason}` (default `the owner closed the session`); cards view-only | areas/peers/remote.rs:83 |
| P1069 | Lifecycle: peers | No drive grant | footer `View only: {peer}'s grant doesn't let this node prompt or answer`; placeholder `Prompt {peer}'s harness` | areas/peers/remote.rs:135 |
| P1070 | Lifecycle: peers | Palette `Copy this node's key` | clipboard + `Key copied` | areas/peers/mod.rs:249 |
| P1071 | Lifecycle: peers | Palette `Check peers now` / `Scan the tailnet for nodes` | presence refresh / `Tailnet scan found {n} node{s}` | areas/peers/mod.rs:336 |
| P1072 | Lifecycle: peers | Palette `Restart the peer endpoint with the network settings` | closes remote/folder screen, stops and reopens node | areas/peers/mod.rs:230 |
| P1073 | Lifecycle: peers | Grant ops | `Grant revoked`, `Grant created`, `Grant renewed`; unknown `unknown grant` | areas/peers/mod.rs:317 |
| P1074 | Lifecycle: sidebar | Pin icon on session row / Ctrl shortcut toggle pin | toggles pin, reorders; saves `pinned` (`Can't save the settings: {error}`) | app.rs:444 |
| P1075 | Lifecycle: sidebar | Project pin icon | toggles project pin; saves `pinned_projects` | app.rs:449 |
| P1076 | Lifecycle: sidebar | Startup | pins and pinned projects restored from saved settings; active project restored if folder exists | app.rs:206 |
| P1077 | Lifecycle: sidebar | `Show {n} more` under Recents | next page of recents | shell/sidebar.rs:272 |
| P1078 | Lifecycle: sidebar | Machine switcher / `Manage peers` | filter recents by node (`All machines`); opens Settings › Peers | app.rs:437 |
| P1079 | Reactor decisions | SessionEvent::Activated | records active id; syncs decision cards of that session | areas/decisions/mod.rs:253 |
| P1080 | Reactor decisions | SessionEvent::Loaded | syncs cards | areas/decisions/mod.rs:257 |
| P1081 | Reactor decisions | SessionEvent::Patch | resync when patch inserts/sets/removes a decision | areas/decisions/mod.rs:258 |
| P1082 | Reactor decisions | SessionEvent::Closed | drops session cards; clears active | areas/decisions/mod.rs:267 |
| P1083 | Reactor harness | SessionEvent::Activated(Some) | show_harness: picker/new-session harness = session's harness | areas/harness/mod.rs:255 |
| P1084 | Reactor models | SessionEvent::Activated / Loaded(active) / Patch(root attr, active, non-append) | sync model/role/effort pickers, list models | areas/models/mod.rs:541 |
| P1085 | Reactor peers | SessionEvent::Loaded / TurnStarted / Closed | refresh panel, nodes, peer recents (grant resources) | areas/peers/mod.rs:364 |
| P1086 | Reactor projects | SessionEvent::TurnEnded | project service notified (digest), list + page reload | areas/projects/mod.rs:526 |
| P1087 | Reactor projects | SessionEvent::Compaction | project service notified | areas/projects/mod.rs:530 |
| P1088 | Reactor projects | SessionEvent::Activated / Closed | project chip synced, list reloaded | areas/projects/mod.rs:535 |
| P1089 | Reactor projects | SessionEvent::Patch (set `project` attr) | chip synced, list reloaded | areas/projects/mod.rs:539 |
| P1090 | Reactor sandbox | SessionEvent::Activated(Some) | clears selected run/diff if it belongs to another parent | areas/sandbox/mod.rs:495 |
| P1091 | Reactor sessions | SessionEvent::Activated | compacted predecessor replaced (closed, not deleted, draft moved); reveal Session tab after fork/rewind; locate omp config; reload tabs/mode/commands/tree/plan | areas/sessions/mod.rs:555 |
| P1092 | Reactor sessions | SessionEvent::Loaded (active) | reload | areas/sessions/mod.rs:568 |
| P1093 | Reactor sessions | SessionEvent::Patch | tree records root turns; subagent job tab follow; Agents/Jobs apply; reveal `jobs` on shell job / `agents` on subagent job; commands ext → composer commands; root mode → composer mode | areas/sessions/mod.rs:569 |
| P1094 | Reactor sessions | SessionEvent::TurnStarted (active) | sync parent, refresh subagent + tree | areas/sessions/mod.rs:595 |
| P1095 | Reactor sessions | SessionEvent::DecisionWaiting | plan gate verdict auto-answers blocked tool decisions | areas/sessions/mod.rs:600 |
| P1096 | Reactor sessions | SessionEvent::TurnEnded | pending role switch; if done: submit plan, advisor review | areas/sessions/mod.rs:607 |
| P1097 | Reactor sessions | SessionEvent::Closed | forget per-session state | areas/sessions/mod.rs:617 |
| P1098 | Reactor surfaces | SessionEvent::Activated(Some) | records surfaces opened without a session into it | areas/surfaces/mod.rs:372 |
| P1099 | Reactor surfaces | SessionEvent::Closed | drops session's recorded surface nodes | areas/surfaces/mod.rs:379 |
| P1100 | Reactor tools | SessionEvent::Loaded | remote: cancel stale prompts | areas/tools/mod.rs:770 |
| P1101 | Reactor tools | SessionEvent::Closed | remote forgets session | areas/tools/mod.rs:771 |
| P1102 | Reactor tools | SessionEvent::Activated / Loaded / Closed | reload omp tools list | areas/tools/mod.rs:775 |
| P1103 | Reactor updater | SessionEvent::TurnStarted / TurnEnded / Closed / Loaded | running-turn count to updater (defers swaps) | areas/updater/mod.rs:240 |
| P1104 | Reactor workflows | any SessionEvent | sync workflow picker | areas/workflows/mod.rs:417 |
| P1105 | Contributor sessions | prepare session | plan gate enforced through approvals when harness asks first; turn hooks (rules) started when harness lacks AdvisorRules | areas/sessions/mod.rs:536 |
| P1106 | Contributor tools | prepare session | `disabled_tools` from session settings; `mcp_servers` (enabled app servers, remote HTTP spec, omp bridge for non-omp); skipped if harness has neither MCP nor host tools | areas/tools/mod.rs:730 |
| P1107 | Contributor surfaces | prepare session | `mcp_servers` += surface endpoint specs when harness has MCP but no host tools | areas/surfaces/mod.rs:358 |
| P1108 | Contributor models | prepare session | `model`, `model_role`, `effort` from pending picker choice for this harness (keyed by session on resume) | areas/models/mod.rs:532 |
| P1109 | Contributor projects | prepare session (not resume) | `project`/`cwd` from New chat in project; `context` += project context | areas/projects/mod.rs:503 |
| P1110 | Contributor updater | prepare session | `executable` = updater-managed install path (`claude` for Claude Code) | areas/updater/mod.rs:225 |
| P1111 | Contributor workflows | prepare session (omp) | `instructions` = `The active model role is `{role}`. Follow the RULES.md section for that role.` | areas/workflows/mod.rs:351 |
| P1112 | Host tools projects | harness supports host tools | `project_search`, `project_read` | areas/projects/mod.rs:520 |
| P1113 | Host tools surfaces | harness supports host tools | `surface_list`, `surface_screenshot`, `surface_click`, `surface_type`, `surface_scroll`, `surface_open_browser`, `surface_navigate`, `surface_page_text`, `surface_elements`, `surface_document_data`, `surface_open_file` | areas/surfaces/mod.rs:366 |
| P1114 | Host tools sandbox | harness supports host tools | `sandbox_task` | areas/sandbox/mod.rs:487 |
| P1115 | Host tools tools | host tools but no MCP | app MCP servers' tools (filtered) + `remote_bash`, `remote_file` | areas/tools/mod.rs:756 |
| P1116 | before_send sessions | send | role note prepended; rules/advisor note (no AdvisorRules); plan wrap | areas/sessions/mod.rs:543 |
| P1117 | before_send updater | send | running count = other busy + 1 | areas/updater/mod.rs:233 |
| P1118 | project_activated tools | project activated | terminal new tab cwd, tools project, refresh projects | areas/tools/mod.rs:780 |

## 8. Startup and shutdown

| P | area / screen | user action | observable effect | old anchor |
|---|---|---|---|---|
| P1119 | Boot | Run `omgui omp-bridge …` | Serves omp tools over stdio MCP (omgui_mcp::bridge::run_cli with remaining args), no GUI; runtime failure prints `omp-bridge: can't start the async runtime: {error}` and exits FAILURE | main.rs:13 |
| P1120 | Boot | Launch app | iced daemon (multi-window) with App::boot/update/view_window, per-window title, theme, subscription, default font "Noto Sans"; run error printed to stderr, exit FAILURE | main.rs:23 |
| P1121 | Boot | Windows build | No console window (windows_subsystem) | main.rs:3 |
| P1122 | Boot | Data dir | `omgui` data dir, else `{temp}/omgui`; dirs data, data/sessions, data/omp | services.rs:83 |
| P1123 | Boot | Node identity | Loads app identity from keychain/key file; failure → warning `Neither the OS keychain nor the key file works ({error}); this node uses a temporary key until restart` and in-memory key; keygen failure panics `Can't create a node key: {error}` | services.rs:84 |
| P1124 | Boot | Node services | Creates data dir (`Can't create the data directory {path}: {error}`), grant store `grants.db` (`Can't open the grant store {path}: {error}`), MCP manager (`Can't set up the MCP client: {error}`); errors panic at startup | services.rs:35 |
| P1125 | Boot | Hostname label | Kernel hostname, /etc/hostname, HOSTNAME, COMPUTERNAME, else `this device` | services.rs:124 |
| P1126 | Boot | Starting folder | First CLI arg if it is a dir (canonicalized), else temp dir | services.rs:135 |
| P1127 | Boot | Session library | Opens session store (`Can't open the session store {path}: {error}` panics) | services.rs:68 |
| P1128 | Boot | Harness detection | Detects harnesses, applies `[harness] executables` from config | app.rs:86 |
| P1129 | Boot | runtime_parts | Saved active project restored if its folder still exists (else no project, workspace folder); saved approval mode applied | app.rs:73 |
| P1130 | Boot | Models/summarizer parts | Model backend from roles harness executable; summarizer uses omp `smol` role | app.rs:92 |
| P1131 | Boot | Services warnings | Non-empty warnings joined with `; ` shown as notice (after build) | app.rs:167 |
| P1132 | Boot | Theme load | shell::State::new resolves saved appearance; unknown theme → error `unknown theme `{name}`` + falls back; bad overrides collected | shell/layout.rs:85 |
| P1133 | Boot | Theme errors notice | Each theme error shown as `Theme: {e}` joined with `; ` as initial notice | app.rs:183 |
| P1134 | Boot | System theme query | Setup task asks OS light/dark mode → SystemTheme | shell/layout.rs:92 |
| P1135 | Boot | Default harness | Sessions default harness set; composer harness options filled | app.rs:181 |
| P1136 | Boot | Terminal & files | Terminal login shell in cwd; files browser on cwd | app.rs:185 |
| P1137 | Boot | Keymap | Built for current platform | app.rs:193 |
| P1138 | Boot | Saved shell state | Restores project_tabs flag, active project (if dir exists), pinned sessions, pinned projects | app.rs:204 |
| P1139 | Boot | Areas built | Areas::new in order harness, sessions, decisions, tools, surfaces, models, projects, peers, updater, sandbox, agents, workflows; their tasks batched | app.rs:210 |
| P1140 | Boot | Slash commands | App + area slash rows set in composer | app.rs:211 |
| P1141 | Boot | Initial tabs | Shown tabs listed | app.rs:225 |
| P1142 | Boot | Workspace chip & recent folders | Composer folder chip for cwd (home→`~`, git branch); cwd remembered in recent folders (max 8) | app.rs:228 |
| P1143 | Boot | Palette commands | refresh_commands | app.rs:230 |
| P1144 | Boot | settle + usage + working diff | Runs queued area requests; reads `omp usage --json` for sidebar meter; runs `git diff HEAD` for Diff tab | app.rs:231 |
| P1145 | Boot | Recents load | Reads sessions off UI thread; join error → problem `Can't read sessions: {error}`; empty sessions deleted; sidebar filled; problems shown as notice joined `; ` | app.rs:235 |
| P1146 | Boot | Main window | Opened at boot, size MainWidth×MainHeight with min size | app/windows.rs:182 |
| P1147 | Boot | Model catalog | models read_catalog at boot; failure while picker open → `Can't read omp's models: {error}` | app.rs:157 |
| P1148 | Boot | Area harness new | Reads `harness settings` (`Can't read the harness settings: {error}`), probes availability of every harness | areas/harness/mod.rs:221 |
| P1149 | Boot | Area sessions new | Locates omp config file (ConfigLocated); small model only if `omp` on PATH | areas/sessions/mod.rs:415 |
| P1150 | Boot | Area decisions new | Reads `unattended prompt settings` (`Can't read the unattended prompt settings: {error}`); desktop notifier "omgui" | areas/decisions/mod.rs:163 |
| P1151 | Boot | Area tools new | Remote service warning notice; reload ssh hosts, projects, omp tools, servers; opens MCP registry (`Can't load the MCP servers: {error}`); starts remote HTTP (`The remote server can't serve MCP clients: {error}`) | areas/tools/mod.rs:460 |
| P1152 | Boot | Area surfaces new | Reads `surface settings`; registers hub tools; starts surface MCP endpoint (`The surface MCP servers didn't start: {error}`), refreshes declared, lists surfaces, video encoders (feature) | areas/surfaces/mod.rs:206 |
| P1153 | Boot | Area models new | No task (Loading state) | areas/models/mod.rs:371 |
| P1154 | Boot | Area projects new | Starts ProjectService, registers tools, lists projects (`Can't list projects: {error}`), refreshes active project context | areas/projects/mod.rs:316 |
| P1155 | Boot | Area peers new | Opens peer node, sets peer access; failure → `The peer node can't open its stores: {error}`; starts endpoint (`The peer endpoint didn't start: {error}`) | areas/peers/mod.rs:260 |
| P1156 | Boot | Area updater new | Loads updater settings (`Update settings unreadable ({error}); using defaults`, `updater.trusted_keys: {error}`; joined `; `); `Updates are unavailable: {error}`; checks all at boot (`1 update feed couldn't be read; see Updates` / `{n} update feeds couldn't be read; see Updates`) | areas/updater/mod.rs:153 |
| P1157 | Boot | Area sandbox new | Loads sandbox settings (`Can't read the sandbox settings {path}: {error}; using the defaults`), registers peer protocol, publishes tool, probes providers | areas/sandbox/mod.rs:413 |
| P1158 | Boot | Area agents new | If omp runnable, reads agents (Refresh; errors silent) | areas/agents/mod.rs:405 |
| P1159 | Boot | Area workflows new | Syncs, reads workflows (Refresh) | areas/workflows/mod.rs:342 |
| P1160 | Subscription | System theme changes | Re-resolves theme on OS light/dark change | shell/layout.rs:94 |
| P1161 | Subscription | Composer events | IME, window focus, picker Esc, shimmer ticks | app.rs:715 |
| P1162 | Subscription | Key presses | Uncaptured key presses → keymap | app.rs:716 |
| P1163 | Subscription | File drop | File dropped on any window → composer attachment | app.rs:717 |
| P1164 | Subscription | Session feeds | One feed per open session (writer DOM then patches, coalescing cap 4096) | watch.rs:66 |
| P1165 | Subscription | Tick | Every 1s while active session busy (elapsed times) | app.rs:719 |
| P1166 | Subscription | Usage refresh | Every 300s re-reads usage | app.rs:720 |
| P1167 | Subscription | Window close events | Close → WindowMessage::Closed | app.rs:721 |
| P1168 | Subscription | Area subs | decisions (focus, 1-9/Enter keys, timeout clock), models picker, peers node events/remote, projects outcomes, sandbox events/peer failures (`A sandbox run for peer {peer} failed on this device: {error}`), sessions 1s tick while jobs run, surfaces hub/mcp, tools mcp/prompt queue, updater CheckAll every interval | areas/mod.rs:142 |
| P1169 | Subscription | Palette keys | Up/Down/Enter/Esc while open | shell/palette/mod.rs:130 |
| P1170 | Shutdown | Close main window | App exits (iced::exit); no explicit session/harness shutdown step | app/windows.rs:247 |
| P1171 | Shutdown | Close detached window | Forgets window; transcript dropped; tab back in panel | app/windows.rs:248 |
| P1172 | Shutdown | Close session in runtime | Harness shutdown effects run after area returns | runtime/lifecycle.rs:426 |
