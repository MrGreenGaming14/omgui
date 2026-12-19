# Oh My GUI

Oh My GUI is a desktop workspace for OMP and other coding-agent harnesses. It brings project chats, files, terminals, and agent tools into one app.

## Status

The app is in active development and ships as **nightly prereleases** — there is no stable release yet. Published archives are built by CI from the `main` branch for **Linux x64** and **Windows x64** only.

## Download

Get the latest build from the [releases page](https://github.com/Security-Society-at-LSU/omgui/releases).

The repository moved from `MrGreenGaming14/omgui` to `Security-Society-at-LSU/omgui` on December 17, 2026. Builds published before the move can't verify newer releases, so in-app updates fail on them. Download and install a current build from the releases page once; later builds update in the app again.

Each release provides one archive per platform:

| Asset | Platform |
| --- | --- |
| `omgui-linux-x64.tar.gz` | Linux x64 |
| `omgui-windows-x64.tar.gz` | Windows x64 |

The archive contains the Electron desktop, its runtime and resources, and native helpers. Extract the **entire archive** into one directory. Each archive ships with a `.sha256` checksum and a `.sigstore.json` attestation. Verify both before extracting it; the [install guide](docs/install.md) gives commands for each platform.

## Quickstart

1. **Download and verify** the archive for your platform before extracting it. Follow [Install](docs/install.md) for desktop requirements and both verification checks.
2. **Launch `omgui`** (`omgui.exe` on Windows) from the extracted directory. Do not move the executable away from its runtime files.
3. **Set up a harness and start a chat.** Follow [First run](docs/first-run.md) to install OMP, sign in to a model provider, open a project, and try Files and Terminal.
4. If you get stuck, see [Troubleshooting](docs/troubleshooting.md).

## Build from source

To build the same Electron archive from a checkout, follow [Build from source](docs/install.md#build-from-source).

## Tool permissions

- **Desktop sessions:** OMGUI filters project and session tools when listing them and checks again when a tool is called. The `mcp-bridge` transport forwards requests to the desktop, which binds its bearer token to a session. Reconnect after changing permissions. The selected harness controls its built-in tools and approval prompts. For delegated read-only work, OMGUI limits host tools and checks OMP's active tool list at launch. Enforcement of native tools still depends on the harness honoring its access mode.
- **Standalone OMP bridge:** `omgui-bridge omp-bridge --state-dir DIR --cwd PROJECT --tools read,ast_grep` serves the selected tools over stdio. The bridge starts OMP with automatic approval. The calling MCP client must approve requests **before** forwarding them. Use a private state directory and trust the OMP executable, configuration overlays and environment. Do not give an untrusted client an editing, debugging, language-server or shell tool.
- **Third-party MCP:** A local server runs as your OS user, including during startup and discovery. Only configure trusted executables, arguments and environment variables. A remote server receives the arguments and credentials you send it. Check the server and its permissions independently: a tool's read-only annotation is not enforcement. The calling harness controls confirmations; disabling a tool in OMGUI does not limit what the server process itself can access.

A working directory selects where relative paths start. It does not restrict absolute paths, parent directories, subprocesses or network access. Use a separate account or a suitably configured VM when you need OS containment.

### Sandbox changes

`sandbox_task` now defaults to an isolated Git checkout and returns a patch for review. Check the patch against your current work before applying it. In a non-Git directory or when an isolated checkout cannot be created, the task refuses to run rather than silently writing to your files. Existing callers that depend on direct writes must explicitly set `isolation: false`. This lets the worker modify the workspace; cancellation is not an undo operation. Checkout isolation is separate from OS containment: the local provider still runs as your user.

### Peer and SSH limits

Each peer can open 16 inbound connections and 32 streams, subject to totals of 256 connections and 512 streams. Idle connections expire after a minute and idle streams after five minutes. Shared folders allow two blocking jobs per peer and 16 overall. Transfers reserve up to 32 MiB per peer and 64 MiB overall, with a 16 MiB file limit. A directory listing is limited to 4,096 entries and 512 KiB of names. Retry a busy request after other transfers finish.

SSH allows four sessions and eight operations per host, with 16 sessions and 32 operations across hosts. Interactive shells close after ten minutes of inactivity. SFTP limits files to 8 MiB and listings to 1,024 entries and 1 MiB of names. Split larger directories rather than relying on a partial listing. A peer grant cannot override the configured host's allowed paths, read-only setting or command policy.

## Verifying desktop downloads

Check the archive's SHA-256 against its sidecar and verify the signed provenance before extracting into a new directory. For example, for Linux x64:

```sh
sha256sum -c omgui-linux-x64.tar.gz.sha256
gh attestation verify omgui-linux-x64.tar.gz --bundle omgui-linux-x64.tar.gz.sigstore.json --repo Security-Society-at-LSU/omgui --signer-workflow Security-Society-at-LSU/omgui/.github/workflows/nightly.yml --source-ref refs/heads/main
```

Use `omgui-windows-x64.tar.gz` and its matching sidecars on Windows. The updater checks the installed files against the authenticated archive before switching builds or handing off startup. Keep the installation private to your account. Both platforms use an unpacked `resources/app` directory for compatibility with older updaters and the native addon. Electron's embedded ASAR integrity check is available on Windows but not Linux and does not protect this directory. A manual launch from a modified installation is not a verified update.

## Documentation

- [Documentation index](docs/README.md) — user guides, maintainer runbooks, and design docs
- [User guide](docs/user-guide.md) — chats, files, terminals, tiles, themes, profiles, and settings
- [Contributing](docs/contributing.md)
- [Release runbook](docs/release-runbook.md)
- [GitHub Wiki](https://github.com/Security-Society-at-LSU/omgui/wiki) — quick links and FAQ.
