# Oh My GUI

Oh My GUI is a desktop workspace for OMP and other coding-agent harnesses. It brings project chats, files, terminals, and agent tools into one app.

The CLI and binary are named `omgui`; `cargo run -p omgui` builds and launches it.

The app is in development and does not have a packaged release. The [design artifact](https://claude.ai/artifact/4nPNTWD7iG2bp6yuHuKYkL#f6baca39-b36f) and [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) describe the design and crate layout.

## Run from source on Linux

The commands below use Bash on Ubuntu 24.04, matching the Linux CI environment. On other distributions, install the equivalent compiler, build tools, and graphics libraries with your package manager. Run the desktop app from a graphical X11 or Wayland session, not a headless SSH session.

### 1. Install prerequisites

```bash
sudo apt-get update
sudo apt-get install -y build-essential cmake pkg-config curl git python3 \
  libxkbcommon-dev libwayland-dev libvulkan1 mesa-vulkan-drivers
```

Install [stable Rust with rustup](https://rustup.rs/), then load Cargo into your current shell:

```bash
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --default-toolchain stable
. "$HOME/.cargo/env"
rustc --version
cargo --version
```

Install [OMP](https://github.com/can1357/oh-my-pi#install) using its official Linux installer:

```bash
curl -fsSL https://omp.sh/install | sh
```

Follow the installer's `PATH` instructions or open a new terminal, then check `omp --version`. Run `omp` once to configure your model provider or sign in before starting an OMP chat in Oh My GUI.

### 2. Clone, build, and launch

Install Go 1.24 or later to build the networking companion.

```bash
git clone https://github.com/MrGreenGaming14/omp-gui.git
cd omp-gui
go build -C netd -o ../target/debug/omgui-netd ./cmd/omgui-netd
cargo build -p omgui -p omgui-sandbox-stub
./target/debug/omgui
```

Run these commands from the repository root. They build the desktop app, `omgui-sandbox-stub` for local sandbox tasks, and `omgui-netd` for networking. Keep all three executables together if you move them.

For subsequent development, use `cargo run -p omgui` to rebuild and launch the app. Rebuild each companion using the commands above when its source changes.

### 3. Check the desktop

Open a project, start an OMP chat, run `pwd` in the Terminal tab, and use the Files tab to open a project file.

### Process Manager

Open **Process Manager** from a pane's **+** menu or search for **Open Process Manager tab** in the command palette. It shows the shared local budget, usage by session, terminal or job, and task-limit, memory-throttling and OOM events.

On a Linux desktop with cgroup v2 and a delegated systemd user session, protection starts with the app and stays on when the tile is closed. Each app instance gives its workloads a shared CPU quota, a process/thread cap, and soft and hard memory limits based on resources available at startup. The desktop itself is outside that budget. Cargo's default parallelism follows the CPU quota; explicit Cargo job settings are not changed. The kernel can kill workload processes at the hard memory limit.

Use **Interrupt** to stop an active session turn or a terminal's foreground job. **Pause/Resume** applies to local terminals only; pausing does not free memory. **Force Stop** ends the selected workload and its descendants after confirmation. Under sustained memory throttling, the app can request a normal interrupt for a clearly dominant active session, but it does not automatically force-stop sessions.

If the tile reports **Protection unavailable**, it is not imposing limits. This includes Windows, macOS, and Linux sessions without the required delegation. Work running on remote hosts, in VM guests, or under external daemons such as Docker is outside the local budget.

### Optional: run the tests

From the repository root, use Xvfb to provide the display required by GUI tests, as Linux CI does:

```bash
sudo apt-get install -y xvfb
go test -C netd -race -count=1 -tags omgui_netd_test ./...
go build -C netd -tags omgui_netd_test -o ../target/debug/omgui-netd-test ./cmd/omgui-netd
OMGUI_NETD="$PWD/target/debug/omgui-netd-test" xvfb-run -a cargo test --workspace
```

### Troubleshooting

- **`cargo` is not found:** run `. "$HOME/.cargo/env"` or open a new terminal after installing Rust.
- **`omp` is not found:** follow the OMP installer's instructions to add its installation directory to `PATH`, then reopen the terminal.
- **Build errors mention a compiler, CMake, `pkg-config`, Wayland, or xkbcommon:** install the prerequisite packages above (or your distribution's equivalents).
- **No window or no graphics adapter:** launch from your local X11/Wayland desktop and check that your GPU driver or Mesa Vulkan driver is installed. Xvfb is for automated tests, not an interactive desktop.
- **Local sandbox reports that `omgui-sandbox-stub` was not found:** rerun `cargo build -p omgui -p omgui-sandbox-stub` and keep the stub alongside the app.

## Run from source on Windows

Install stable Rust with the MSVC toolchain, Go 1.24 or later, Visual Studio Build Tools with the C++ workload and Windows SDK, and Git for Windows. Install [OMP](https://github.com/can1357/oh-my-pi/releases) and make sure `omp --version` works in PowerShell.

```powershell
go build -C netd -o ../target/debug/omgui-netd.exe ./cmd/omgui-netd
cargo build -p omgui -p omgui-sandbox-stub
.\target\debug\omgui.exe
```

These commands put `omgui.exe`, `omgui-sandbox-stub.exe`, and `omgui-netd.exe` together in `target/debug`. Keep the executables together if you move them. For subsequent development, use `cargo run -p omgui` and rebuild each companion when its source changes.

To test on Windows, install a C compiler supported by Go’s race detector and Python 3 (`python.exe` on `PATH`) and put Git for Windows' Bash ahead of the WSL launcher:

```powershell
$git = (Get-Command git.exe).Source
$env:Path = "$(Split-Path (Split-Path $git))\bin;$env:Path"
$env:ICED_TEST_BACKEND = 'tiny-skia'
$env:OMGUI_NETD = Join-Path (Get-Location) 'target/debug/omgui-netd-test.exe'
go test -C netd -race -count=1 -tags omgui_netd_test ./...
go build -C netd -tags omgui_netd_test -o $env:OMGUI_NETD ./cmd/omgui-netd
cargo test --workspace --no-fail-fast
```

For a desktop smoke check, open a project, start an OMP chat, run `cd` in the Terminal tab, and use the Files tab to open a project file. Browser virtual-display mode requires Linux; Windows can use headed Chrome or Chromium.

## Stage a release archive

Run `bash scripts/stage-release.sh` from the repository root (use Git Bash on Windows). It writes `omgui-<platform>.tar.gz` and its SHA-256 sidecar to `target/release`. The archive contains `omgui`, `omgui-sandbox-stub`, and the production `omgui-netd` together. It is not signed or published by this command.

## Experience and roadmap

- **Projects and chat.** Pin projects in a left sidebar. Selecting one switches the working folder and opens its chats, with project files accessible from the same dashboard. Tabs for open projects are an optional addition. A Claude Code–style layout puts streaming chat and inline approvals in the center, with files, diffs, terminals, and running subagents in a side panel.
- **Chat line length.** In **Settings → General**, set **Chat line length** to 20–240 characters to change how wide messages wrap. The count is approximate and depends on the font and available space. **Theme default** restores the original width. This setting does not resize the composer.
- **Modular layout.** Drag a pane by its grip, or drag a tab onto another tab strip, onto a pane edge to split it, or outside the main window to open it in its own window. Use a pane's **+** menu to add tiles, including a separate composer. The command palette can reset the layout. Press **Ctrl+Shift+L** (**⌘⇧L** on macOS) or run **Lock tile layout** to freeze the arrangement. While locked, tiles can't be moved, resized, added, closed, split, detached or maximized; single-tile headers are hidden and panes with several tabs show only a tab switcher. Press the shortcut again or run **Unlock tile layout** to edit the layout.
- **File links and editor.** File paths in assistant messages are clickable when the file is inside the session's working folder, and Markdown links to an absolute or `file://` path open wherever the file is; a `:line` suffix is allowed. Documents and images open in Surfaces, HTML pages in its browser; Markdown and SVG open rendered in an editor tile with an **Edit** / **Preview** toggle; other files open in the editor tile with syntax highlighting and **Ctrl+S** (**⌘S** on macOS) to save. Ctrl-click (⌘-click) opens the file in its default app. Clicking a file in the Files tile works the same way. Agents can open a finished file for you the same way with the `surface_open_file` tool (for a background session, once you switch to it), and a document or HTML page opened from a file reloads when the file changes.
- **Surfaces source and decks.** Anything in Surfaces that is rendered from text (web pages, HTML, MCP apps, PDF, DOCX, XLSX, PPTX) has a **Rendered** / **Code** toggle that shows the source behind the page in view. PowerPoint decks render with themes, shapes, tables and charts, and open in a viewer with thumbnails, notes, search, zoom and clickable links; **Play** presents them with their builds and slide transitions.
- **Profiles.** Open **Profiles…** in General settings to save and switch layouts, appearance, and scriptable buttons together. Use **Export…** to bundle a profile, its fonts and scripts, and its user theme in an `.omgui-profile` file. Use **Import…** or drop the file on any window, then choose **Switch now** if you want to activate it. The active profile reloads edits from disk and reports where it saved any displaced unsaved edits.
- **Themes.** Write your own theme as a TOML file. [docs/themes.md](docs/themes.md) lists every key with its default and includes a complete example. Themes can also set window backgrounds (image, gradient, pattern), caption and border colours, window opacity, and motion timing.
- **Scriptable buttons.** Open the **Buttons** tile to define buttons using command steps, inline Rhai, or a file from the profile’s `scripts/` folder. Add buttons to the topbar, composer, or a bar tile, or run them from the command palette or an assigned shortcut. Imported buttons ask before running shell commands or sending prompts. **Run once** approves only the listed actions; **Trust this code** also allows future runs of the same code, even if it generates different commands or prompts.
- **Multiple harnesses.** Use OMP, omp², Claude Code, Codex, OpenCode, or another ACP-compatible harness through adapters. The app can preserve a common session history across harnesses and let chats search relevant context from other sessions in the same project.
- **Live tools and viewers.** Watch an agent use a browser and interact with the same view. Use the same interface for other viewers, such as PDFs and Office files. A Tools panel manages built-in tools and MCP servers; proposed remote tools cover SSH hosts and isolated workers.
- **Cross-device work.** Connect app instances directly to access or share projects, sessions, files, or live views. Permissions are scoped to the peer and resource rather than granting access to the whole workspace.
- **Custom agents and workflows.** Build an agent from template fields and permission checkboxes, then save it as a Markdown definition. Define named workflows that allow or disallow specific agents and switch workflows next to the prompt. The proposal stores workflow names in `config.yml` and routing rules in `RULES.md`.

## Proposed architecture

- **Desktop:** Rust with Iced 0.14 for the GUI and `alacritty_terminal` for terminal panes.
- **Core:** One app-owned session format and one app-owned configuration format. Adapters translate harness events into an append-only session journal, with snapshots for faster replay. Model and provider setup reuses OMP’s existing configuration and sign-in flows.
- **Networking:** An iroh peer endpoint on port `31415`, with separate channels for control, sessions, and live views. Peer identities use public keys; resource grants govern what each peer can access.
- **Updates:** Stage app and harness updates, check compatibility before activating them, and retain the prior version for rollback.
