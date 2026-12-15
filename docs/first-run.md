# First run

[Documentation index](README.md) · [Install](install.md) · [Troubleshooting](troubleshooting.md)

Use a disposable project with no private files. This walkthrough uses `omp`; the [harness table](#harness-capabilities) shows how other adapters differ.

## 1. Check your harness

The desktop archive does not include agent harnesses. Install [OMP](https://github.com/can1357/oh-my-pi#install) using its upstream instructions, then run `omp --version` in the terminal you will launch Oh My GUI from. If you changed `PATH`, open a fresh terminal and restart the app so it inherits the change.

Press **Ctrl+K** to open the command palette and run **Recheck harness availability**. This opens the **Harnesses** tile. The app checks on startup too: it discovers CLI executables on `PATH`, probes the local OpenCode server, and checks protocol compatibility where the adapter requires it. **Ready** means the availability check passed, not that model credentials work or that OMP’s model and role catalog has loaded. For OMP, a new chat also requires a successful model and role catalog for the selected project and a model selection; if that load is pending or fails, your draft stays intact and the composer shows an error with **Retry session controls**. Fix the model or role setup in `omp`, then retry; to use a project’s own model settings, open that project through **Projects** or **New chat**.

The experimental `omp2` harness is not probed on startup. Its availability is checked when you select it, run an explicit recheck in the **Harnesses** tile, or configure it as the default harness. The current default is marked **New sessions**. The app prefers a ready `omp` when no ready default is saved; you can choose a ready harness with **Use** or the harness picker in the composer. Changing the harness can start a new session rather than convert existing chat history.

For a CLI that isn't on `PATH`, enter its full executable path in its row in the **Harnesses** tile and click **Save**. Clear the field and **Save** to go back to automatic discovery. This is an executable path, not a shell command with arguments. If the updater is managing `omp`, its active executable takes precedence for new sessions; see [Updates](updates.md).

For **OpenCode** (HTTP), configure models and authenticate in OpenCode first, then run `opencode serve --hostname 127.0.0.1 --port 4096` and leave it running. This release expects `http://127.0.0.1:4096`; the server address is displayed, not editable. Keep the listener local. Click **Recheck** until OpenCode is **Ready**. This is different from using OpenCode as a stdio agent under **ACP**.

## 2. Open a disposable project

Use a fresh shell in a writable parent directory where `omgui-first-run` doesn't exist. Run only the block for your platform; note the full path printed at the end.

Linux (Bash):

```bash
mkdir omgui-first-run &&
  printf '%s\n' 'Oh My GUI first-run fixture.' > omgui-first-run/hello.txt &&
  realpath omgui-first-run
```

Windows (PowerShell):

```powershell
$project = New-Item -ItemType Directory -Path omgui-first-run -ErrorAction Stop
Set-Content -LiteralPath (Join-Path $project.FullName 'hello.txt') -Value 'Oh My GUI first-run fixture.' -ErrorAction Stop
$project.FullName
```

On a new chat, open **Projects** next to the composer and choose **New project**. Set **Name** to `First run`. Click **Choose…** and select the folder you created. Leave **Shared instructions** blank and click **Create project**, then **New chat**. The path shown above the composer is the working folder your harness will start in. Use the harness picker if it isn't already set to `omp`.

If you don't need a saved project, start a chat or send your first message without one. The app asks for a working folder before the harness starts; if you cancel, it leaves your draft in place.

## 3. Sign in and select a model

1. Press **Ctrl+K** and run **Sign in…**. You can also open **Settings → Harnesses** for account setup; that is separate from the executable/availability tile.
2. Under `omp`, choose a provider you have access to. If it offers **Sign in**, click it and follow the browser flow. Use **Open browser** or **Copy** if needed. Wait until the app reports **Signed in**. If your provider uses an API key instead, configure it according to the provider's OMP instructions, not in the chat box. You can also configure or sign in from the `omp` CLI first. Restart Oh My GUI if you changed inherited environment variables.
3. Return to the chat. Click the composer model chip (shown as **Model** or the current model), then choose an available model for your provider. Use **All models…** in that menu or run **Switch model…** from the command palette for the full picker. For OMP, confirm that both models and roles loaded for the selected project and that a model is selected. If loading is pending or failed, the composer shows an error and **Retry session controls**; fix the default model or role setup in `omp`, then retry. Your draft stays in the composer until a launch succeeds. If the list is empty or the provider is unavailable, check credentials and model availability in the harness first.

## 4. Send a prompt and check the workspace

- In the composer, enter `Reply with “Hello from Oh My GUI.” Do not use tools or change any files.` Press **Enter** or click the up-arrow labeled **Send (Enter)**. Check that a reply appears in the same chat. No tool approval is needed for this prompt; don't approve an unexpected action.
- Select **Files** in the right-hand tab stack of the default layout. Click `hello.txt` and confirm that the editor shows `Oh My GUI first-run fixture.`
- Select **Terminal** in the same tab stack. If you see **No terminal open**, click **Open a terminal in omgui-first-run**. Run `pwd` on Linux or `cd` with no arguments on Windows, and confirm the path is your `omgui-first-run` folder. This terminal is separate from a harness tool call.

If either tile is missing in a customized layout, use a pane's **+** menu to add it. See [Layout and shortcuts](user-guide.md#layout-and-shortcuts).

## Harness capabilities

This table describes the adapters included in the reference nightly, not live tests of each provider or parity with each harness's own client. Features can depend on the installed version, account, model, or session. Approvals are requests surfaced by the harness; they are not an OS sandbox.

| Harness label | Setup | Models and approvals | Selected session features |
| --- | --- | --- | --- |
| `omp` | Install `omp`; sign in via the app or OMP. | Model picker, roles, effort; approval, question, plan and form cards. | Resume, fork, rewind, compaction, subagent activity and app-hosted tools. |
| **Claude Code** | Install `claude`; use **Sign in** when offered or the CLI. | Model and effort selection; approval, question and plan cards. | Resume, fork, in-place rewind, compaction, subagent activity, app-hosted tools and MCP. |
| **Codex** | Install `codex`; use **Sign in** when offered or the CLI. | Model and effort selection; approval, question and form cards. | Resume, fork, compaction, subagent activity, app-hosted tools and MCP. |
| **OpenCode** | Use the local HTTP server above; account setup stays in OpenCode. | Model selection; approval and question cards. | Resume, fork, rewind, compaction, subagent activity and MCP; no app-hosted tools. |
| **ACP** | Uses `opencode acp` first, then `gemini --experimental-acp` if OpenCode is not on `PATH`. For another agent, point the override to a stdio ACP executable or launcher that needs no extra arguments. Authenticate using that agent's setup. | Approval cards; model, effort and plan controls depend on what the agent reports. | ACP features depend on the agent and protocol negotiation; not the same adapter as OpenCode (HTTP). |
| **Antigravity** | Install `agy`; starts `agy acp`. Use **Sign in** when offered. | ACP model, effort and approval behavior. | Uses the ACP adapter; not a claim of feature parity with the native client. |
| `omp2` | Experimental upstream tracking; requires an executable that supports the omp² DOM subscription. The regular released `omp` is not a substitute. Not probed on startup; checked when selected, explicitly rechecked, or set as the default harness. | Adapter implements model/effort and approval/question handling against the tracked protocol. | Not a supported first-run path. See [omp² tracking](omp2-tracking.md) for the compatibility gap. |
