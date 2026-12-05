# Oh My GUI

Oh My GUI is a desktop workspace for OMP and other coding-agent harnesses. It brings project chats, files, terminals, and agent tools into one app.

## Status

The app is in active development and ships as **nightly prereleases** — there is no stable release yet. Published archives are built by CI from the `main` branch for **Linux x64** and **Windows x64** only.

## Download

Get the latest build from the [releases page](https://github.com/MrGreenGaming14/omp-gui/releases).

Each release provides one archive per platform:

| Asset | Platform |
| --- | --- |
| `omgui-linux-x64.tar.gz` | Linux x64 |
| `omgui-windows-x64.tar.gz` | Windows x64 |

Every archive contains three executables that are meant to stay together: `omgui`, `omgui-sandbox-stub`, and `omgui-netd`. Each archive ships with a `.sha256` checksum sidecar and a `.sigstore.json` Sigstore attestation. Verify the checksum and the attestation before opening the archive — the [install guide](docs/install.md) walks through download, verification, and extraction. Older nightlies are pruned automatically, so pick the newest one.

## Quickstart

1. **Download and verify** the archive for your platform before extracting it. Follow [Install](docs/install.md) for desktop requirements and both verification checks.
2. **Launch `omgui`** from a graphical desktop session. Keep all three executables together.
3. **Set up a harness and start a chat.** Follow [First run](docs/first-run.md) to install OMP, sign in to a model provider, open a project, and try Files and Terminal.
4. If you get stuck, see [Troubleshooting](docs/troubleshooting.md).

## Build from source

To build the app and both companions from a checkout instead of downloading a release, follow [Build from source](docs/install.md#build-from-source).

## Documentation

- [Documentation index](docs/README.md) — user guides, maintainer runbooks, and design docs
- [User guide](docs/user-guide.md) — chats, files, terminals, tiles, themes, profiles, and settings
- [Contributing](docs/contributing.md)
- [Release runbook](docs/release-runbook.md)
- [GitHub Wiki](https://github.com/MrGreenGaming14/omp-gui/wiki) (optional) · [Wiki drafts](wiki-docs/Home.md) until the Wiki is published.
