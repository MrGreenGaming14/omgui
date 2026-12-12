# GUI

The desktop workspace uses iced. New installations start in the chat-first preset; existing profiles keep their saved layout.

The session list, Chat, Composer, and Side Questions are ordinary tiles. A workspace can have **no Chat tile**. Opening Files, Projects, or a settings page does not bring Chat back; choosing Chat from **Panels** or opening a session does. Drag pane handles or tabs, resize split boundaries, or use **Layout** to add, split, replace, hide or detach tiles. Reopening a detached tile focuses its window.

Projects appear above Sessions in the sidebar. In both Compact and Directory, **Usage** shows 5-hour and 7-day meters; a dash means the provider did not report that window. Expand Usage to see providers, then expand a provider to see its accounts. Usage masks email addresses in the sidebar and full report. If no email is available, it uses a display name or “Email unavailable.” Select **Details** or an account to open the full report.

To hide the cross-provider summary, turn off **Show highest usage in the sidebar** under **Settings → Workspace → Tile appearance**. The setting is on by default and saved per profile. Provider and account meters stay unchanged.

The footer also offers **Updates**, **Configs**, and **Settings**. The Compact sidebar adds **Commands**. When the sidebar collapses, open **Sessions** to reach the Compact controls. Side Questions is available from **Panels**, without a dedicated Chat button. There is no separate activity rail by default. To add one, open **Settings → Workspace**, choose a position, and pin tiles, actions, or custom button bars. **Automatic** places it on the left in wide chat-first windows and above narrow ones. Hiding it never removes tiles or keyboard shortcuts.

In Side Questions, the field at the top always asks a new question. **Follow up** on an answer opens a field inside that answer's card; it keeps its own draft and closes after the follow-up is sent.

Chat, Composer and Sidebar each have their own presentation override. For example, keep the quiet transcript, show the full composer, and use the project directory sidebar. Turn off single-tile tab headers for a quieter editing surface; stacked tabs and the layout editor remain available.

To experiment without replacing a saved layout, choose **Make chat-first preview of current profile** in the command palette and switch to the copy.

In **Appearance**, **Workspace density** changes spacing without changing type size; **Transcript and composer width** sets the reading width. The composer places harness and session mode above the message and reasoning effort below it. Available options depend on the harness. **More** groups secondary actions; a category opens a second menu to its right without replacing the list of categories. Expanding an author label reveals message actions; expanding a tool summary shows its details. Approval requests stay inline.

In **Settings → Appearance → Composer glow**, turn the glow on or off, choose working, live voice or waiting for a decision, and pick a palette or three custom colors. **Reduce motion** keeps the light still. For live voice, choose the microphone, AI speech or both. This changes the visualization, not what the call transmits. When voice glow is enabled at the start of a call, the desktop handles the call audio and may ask for microphone permission. This requires an OMP version with `live_connect`; turn off **During voice chat** before calling to use OMP’s own audio devices instead.

```mermaid
flowchart LR
  EB["Event bus"] --> SB["Sidebar"]
  EB --> TB["Top bar"]
  EB --> CH["Chat"]
  EB --> RP["Right panel"]
  CO["Composer"] -->|"prompt, stop"| EB
  CH -->|"answer, approve, rewind"| EB
```

The advanced workspace also offers:

- Left sidebar with New, Search, Projects, Peers, Pinned and Recents. Recents show sessions from every node, tagged by node; live local sessions with a running turn show a compact running indicator (yielding to the waiting badge while a decision needs input), and a project row shows it while any of its sessions does
- Top bar with project / session breadcrumb and a node indicator showing where the session runs and if it is online
- Center chat with streaming text and collapsed tool rows ("Read 3 files 12s ›") that expand on click
- Composer with stop button, model, effort and mode pickers, `/` commands and `@` file mentions; each session keeps its own unsent text. While the shown session's turn runs, a working line above the editor shows what the agent does ("Thinking…", the running tool's title, "Working…", "Starting session…") with a spinner, omp's accent shimmer, the elapsed time and the Esc hint; it hides while a decision card waits
- After a finished turn in the shown local session (not a delegated one), with an empty composer, the composer asks the small model (`@smol`) for the user's likely next message, as omp's composer predictions do. The model sees the newest turns' typed prompts and final replies (each reply's last 4 KB, about 16 KB in all). The prediction shows as the editor's placeholder until the user sends, a turn starts, the session is rewound or resynced, or Esc drops it; dropping it stops a request still running. When the session isn't busy, Tab or → inserts it, and a draft that begins it shows the rest as ghost text. **Settings → General → Predict my next prompt** turns it off; it is on by default. With **Prediction alternatives** (off by default, omp's `composer.predictionAlternatives`), the same request asks for up to four distinct messages, most likely first, parsed as omp does (list markers, a leading preamble line and repeats up to case and punctuation dropped). The empty composer offers the first, a draft shows the rest of the first alternative it begins, and while the draft is one of the alternatives Tab swaps in the next (wrapping, undoable) and the controls row shows "Tab: N more".
- Right panel for diffs, files, terminal, subagents, the session tree and surfaces
- Escape to interrupt, queue messages mid turn, inline approvals, **Rewind** on user messages, command palette
- Drag within a transcript message to select text, then press Ctrl+C (Cmd+C on macOS). To copy without selecting text, use Tab or Shift+Tab to focus **Copy message** on an assistant reply or **Copy code** on a fenced block, then press Enter or Space. The first copies the original Markdown; the second copies just the code with its indentation.
- In a local omp session, **Dictate** starts draft-only speech input. **Stop dictation** inserts the transcription into that session's draft for editing and sending. Enable `stt.enabled` in omp to use it.
- **Live voice** starts a microphone and speaker conversation that can delegate work into the session. Use **Mute** or **End live voice** in the composer. Switching sessions stops live voice.
- Fenced code blocks show syntax highlighting, a language label (`text` when unspecified), and a fixed line-number gutter beside horizontally scrollable code. Code remains selectable; the label and line numbers are not selectable and are excluded from copied code. Highlighting must never change the displayed or selected code.
- File references in assistant messages become links: Markdown links to local or `file://` targets, inline code that is exactly a path, path-shaped words in prose, and expanded tool-call titles, with an optional `:line` or `:line:col`. Only existing files inside the session's working folder (symlinks resolved) are linked, except that a local session's Markdown link to an absolute or `file://` path opens the file wherever it is (in the app only, never the system opener; network paths refused); fenced code, user messages and directories are not. Clicking a PDF, DOCX, XLSX/XLSM, PPTX or image opens it in Surfaces (focusing it if already open), and HTML (`.html`, `.htm`, `.xhtml`) opens as a `file://` page in its browser when one is available; other files open in an editor tile, where Markdown and SVG start as a rendered preview (unless a `:line` is given) with an **Edit** / **Preview** toggle and Markdown links open relative to the file. Ctrl-click (Cmd on macOS) opens the file in the system's default app. Clicking a file in the Files tile does the same.
- Agents call `surface_open_file` with an absolute path to show the user a file they finished; it routes like a click on the file's link. Only local sessions (or callers outside any session) can show files; when the calling session isn't the active one, the file opens once the user switches to it, once per path. Documents and HTML pages opened from a file check it every 500 ms and reload when it changes; a rewrite that doesn't parse leaves the last version up.
- The editor tile (`editor:<absolute path>`, one tab per file, ` •` while unsaved) highlights syntax and saves with Ctrl+S (Cmd+S on macOS). Files over 1 MiB open read-only; over 8 MiB or binary show a placeholder. It checks the file every 500 ms: a clean buffer reloads, unsaved edits get **Reload** / **Keep mine**, and a deleted file shows a notice. Closing with unsaved edits offers **Save and close**, **Discard and close** or **Keep editing**. Editor tabs are not saved in profile layouts, but a layout reset or profile switch keeps tabs with unsaved edits. No undo/redo.
- Agents panel showing subagents and background jobs live, including anything omp's `wait` is blocked on

## Decision prompts

Whenever the agent needs input, the chat shows an inline card and the turn waits until someone responds.

| Kind | Shows | Response |
| --- | --- | --- |
| Approval | Tool name with the command or a diff preview | Allow once, allow for this session, or deny with an optional reason |
| Question | A question with 2 to 4 options | Click an option (several when allowed) or type your own answer |
| Plan review | The plan as markdown | Approve, edit, or reject with feedback |
| Form | Fields declared by the harness or an MCP server | Fill in and submit |

- Number keys pick an option, Enter confirms, Esc skips or denies
- A waiting session gets a badge in the sidebar (taking precedence over the running indicator) and top bar, plus a system notification when the app is in the background
- Peers with drive access can answer. View only peers see the card but can't click it
- Every answer is recorded in the session DOM with who gave it, so replay and rewind show it
- Unattended runs can set a timeout with a default answer for each kind
- Adapters map each harness's own prompts (permission requests, ask tools, extension dialogs) onto these four kinds

## Notes from the iced mockup

- Built in one pass in about 1,200 lines. Hand built: command palette, diff view, tab bar, `/` popup, virtualized list
- `text_editor` has no undo/redo and no auto grow. Enter to submit is a few lines through `key_binding`
- Markdown parses incrementally with `markdown::Content::push_str`
- Terminal works today with `iced_term` 0.8
- No accessibility upstream. System76's `pop-os/iced` fork has AccessKit. Prefer standard widgets and label hand built ones so switching later is cheap
