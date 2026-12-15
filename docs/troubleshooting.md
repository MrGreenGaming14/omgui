# Troubleshooting and support

[Documentation index](README.md)

## Start with these checks

1. **App version and channel.** Record the app version or nightly tag (for example `v0.8.3-nightly.42`) and the channel (nightly or stable); use the source commit if you built it yourself.
2. **Platform.** Record OS and architecture, and whether you launched an extracted archive or a source build. For graphics issues, include the GPU, driver, and, on Linux, X11 or Wayland.
3. **Harness and installed version.** Name the harness (for example OMP) and record its installed version — `omp --version` output or the harness's own version command — and how you launched it.
4. **Reproducible steps.** List the steps in order, ideally from an empty test project with a harmless prompt. Change one thing at a time; don't rerun commands that might modify files or affect another machine just to reproduce a bug.
5. **Expected versus actual.** Note what you expected, what happened, and the first error or status message. Record the time and time zone so you can find the matching output lines.
6. **Sanitized logs.** Save your work and capture the current output before relaunching (see [Collect logs and escalate safely](#collect-logs-and-escalate-safely)), then copy only the relevant lines and redact anything identifying. Keep your original data and configuration; see [Local data](data.md) before making changes or restoring a backup.

## The app doesn't start or show a window

- Extract the complete archive into a normal user-writable directory. Launch `omgui` from a terminal in that directory (`.\omgui.exe` in PowerShell — see [Install](install.md)). If startup fails, the app tries to write the error to stderr and exits with code 1, but on Windows that output may be unavailable; capture it only if it appears. Check that you chose the correct OS and architecture. See [Install](install.md) for archive verification and source-build prerequisites.
- On Linux, run the interactive app from a local graphical X11 or Wayland session, not a headless SSH shell. Check that the GPU driver and Vulkan runtime are installed; on Ubuntu, the install guide lists the Mesa/Vulkan packages. Xvfb in CI is for tests, not an interactive desktop setup.
- On Windows, graphics initialization or adapter errors may appear on terminal stderr when the app is launched from a terminal, but the output is not guaranteed; capture it only if present. Retry from a local desktop session with the graphics driver installed and up to date. If the error persists, record the exact error line and the GPU/driver details instead of changing system-wide graphics or security settings.

## A companion or harness is unavailable

- Keep the complete extracted archive together. The networking and local sandbox components use `omgui-netd` and `omgui-sandbox-stub`, respectively, and the Electron app uses `omgui-bridge` for MCP bridging (all with `.exe` on Windows). If a companion is missing or mismatched, re-extract the complete verified archive or rebuild it from the same checkout using [Install](install.md). If you set `OMGUI_NETD` or `OMGUI_SANDBOX_STUB`, check that it points to the intended executable rather than a stale copy or test binary.
- Harnesses are separate from the archive. For OMP, check `omp --version` in the terminal you launch the app from. For another harness, check its own executable and installation instructions. Reopen the app after changing `PATH`, and check any configured executable path. See [First run](first-run.md).
- In the Electron desktop's **New session** picker, use the unavailable harness guidance for the adapter you want. For a CLI, correct its entry under `[harness.executables]` in the desktop data directory's `config.toml`, or remove that entry to use `PATH`. Choose **Retry harnesses**; choosing a different default in Settings does not repair the executable.

## Sign-in or model requests fail

In Electron, finding the `omp` executable does not verify model setup. For OMP, a new chat needs a successful model and role catalog for the selected project plus a model selection before **Start session**, **Send**, or Enter can launch it. While the catalog is loading or after a failure, the controls stay unavailable and your new draft remains in the composer. Fix the model or role setup in `omp`, including its default model, then select **Retry session controls**. If the model is configured only in a project, open that project through **Projects** or **New chat** and select its model there. There is no way to bypass an unavailable model or catalog.

Open **Sign in…** from the command palette, check the selected provider and harness, and finish any browser sign-in with the intended account. With OMP, check whether the provider also works in OMP itself; if it fails there, fix that sign-in or provider setup first. If sign-out says you're still signed in through another source, check the named source locally before changing anything. Never paste a token, API key, callback URL, or one-time code into a report. See [First run](first-run.md) for initial setup.

## A chat stopped responding, or a message didn't appear

Check the line beside the composer. Thinking and tool activity mean the current turn is still running. A provider retry means the harness reported that it is trying again; wait rather than sending a duplicate. A failure to refresh the transcript instead means the app couldn't read the latest session state. It doesn't establish that the model stopped or that your internet connection failed.

**Queued** means the message has not been sent. If the session disconnects before dispatch, the message returns to the composer. Sending while disconnected also leaves your draft intact. Choose **Reconnect**, review the transcript and draft, then send when ready. Reconnecting does not send the draft for you. If delivery was already in progress and can't be confirmed, check the transcript before resending.

## A session journal reports a checkpoint failure

A checkpoint is a shortcut for reopening a session. A checkpoint warning alone does not mean the chat was lost: the app continues recording changes in the journal and retries the checkpoint as the session changes. Check for free space and whether the app can still write to its [data directory](data.md). Keep the session files intact. If the warning recurs after fixing storage, capture the revision and error from the terminal used to launch the app.

## A request was declined, timed out, or blocked

Read the decision card or error before retrying. A denied tool request or rejected plan isn't a connectivity error. An unattended decision may also be refused after its timeout. If you still want the task done, ask for a new, narrower action or a revised plan; review the new request before approving it. For a remote operation, check with the owner whether the grant covers that resource and action. Don't broaden a grant, trust a script, or turn off approvals just to clear a denial. See [Permissions](permissions.md).

## Peers or remote resources aren't reachable

Check that the app is running on both devices and that neither reports a networking companion error. In **Peers**, check the local endpoint and use **Check peers now**. If you rely on discovery, check that both devices are on the intended LAN or tailnet; discovery, connection, and permission to open a resource are separate checks. Confirm the intended peer's identity out of band before adding it or accepting a request. See the [user guide](user-guide.md) and [permissions guide](permissions.md).

If the endpoint reports a bind error, record the configured port and check whether another app instance or service is using it. The default peer port is `31415`; on Windows, a port may also be reserved by Hyper-V, WSL, or Docker. If you deliberately change the port, use an available port allowed by your network policy, restart the peer endpoint using the command palette, and check the peer's address settings. Don't disable the firewall or expose a port to the internet to diagnose discovery.

## An update doesn't appear or fails

Open **Updates** to initiate a check. Check the channel (nightly builds are prereleases) and note whether the problem was checking, downloading, verification, or installing and restarting. If turns are active, let them finish or stop them normally before attempting the restart. If verification fails, stop: don't bypass it or replace just one executable. Keep the working install and see [Updates](updates.md) for verification, manual install, and recovery options.

## Collect logs and escalate safely

For Antigravity quota read failures, check `logs/omgui.log` in the [data directory](data.md). If a previous reading is available, Usage keeps showing it with its age while the read fails.

On startup failure the app tries to write the error to stderr and exits with code 1, but that output may be unavailable, especially on Windows. Launch the app from a terminal and keep that terminal open. Capture the stderr lines only if they appear, along with the app version or build (source commit if you built it yourself), the time and time zone, and the OS. If there is no output, those details plus the reproduction steps are still useful for a report. On Windows, a hard crash of the app (not a clean startup failure) may also produce an entry in the application event log in Event Viewer. Copy only the relevant lines and redact anything identifying, as below.

Copy only the relevant lines into a separate file. Review the copy and any screenshots for secrets, OAuth links and codes, prompts, source code, file paths, account names, peer IDs and addresses, and other identifying details. Replace them with labels such as `<project>` or `<peer-A>`. Don't upload a full data directory, raw session, profile bundle, credential store, or private key. Keep the originals local.

Search [GitHub Issues](https://github.com/MrGreenGaming14/omp-gui/issues) for ordinary bugs and open a report if needed, with the checklist details above and a sanitized excerpt. Issues are public. This project has no separate private reporting channel, so if the problem may involve a security vulnerability or confidential data, do not post the details or a reproduction in an issue or pull request; contact the maintainers directly to ask how to report sensitive findings, without describing the issue until a safe channel is confirmed.
