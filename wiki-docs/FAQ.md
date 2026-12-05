# Frequently Asked Questions

## What is Oh My GUI?

Oh My GUI is a desktop workspace for OMP and other coding-agent harnesses. It provides project chats, files, terminals, and agent tools — including multi-harness support (OMP, Claude Code, Codex, OpenCode, and other ACP-compatible harnesses) — in a single application. See the [user guide](https://github.com/MrGreenGaming14/omp-gui/blob/main/docs/user-guide.md) for what the app can do.

## How is Oh My GUI related to OMP?

OMP is one of the harnesses (coding agents) that Oh My GUI works with. Oh My GUI acts as a desktop front end and workspace around OMP and other harnesses: it manages projects, chats, and sessions, and translates harness events into a unified session view. The [first-run guide](https://github.com/MrGreenGaming14/omp-gui/blob/main/docs/first-run.md) explains how to connect a harness and configure a model provider.

## Is omp² supported?

Not as a supported first-run path. omp² support is experimental upstream tracking: the adapter requires an executable that supports the omp² DOM subscription, and capabilities can differ from the released `omp` CLI. See the harness table in the [first-run guide](https://github.com/MrGreenGaming14/omp-gui/blob/main/docs/first-run.md) and [omp² tracking](https://github.com/MrGreenGaming14/omp-gui/blob/main/docs/omp2-tracking.md) for the compatibility gap.

## Is there a stable release?

Not yet. Oh My GUI is in active development and does not have a packaged stable release. Published builds are nightly prereleases on the [GitHub releases page](https://github.com/MrGreenGaming14/omp-gui/releases). See the [updates guide](https://github.com/MrGreenGaming14/omp-gui/blob/main/docs/updates.md) for how builds are delivered and installed.

## Which platforms are supported?

Nightly release archives are published for Linux x64 and Windows x64. Building from source is also possible — see the [installation guide](https://github.com/MrGreenGaming14/omp-gui/blob/main/docs/install.md) for download and source build steps.

## How do I download the app?

Go to the [releases page](https://github.com/MrGreenGaming14/omp-gui/releases) and choose a published nightly for your platform. Verify the checksum and attestation and extract the complete archive as described in the [installation guide](https://github.com/MrGreenGaming14/omp-gui/blob/main/docs/install.md) before running anything. Older nightlies can be pruned, so pick a release whose assets are all still present.

## How do I update to a newer build?

Update guidance is in the [updates guide](https://github.com/MrGreenGaming14/omp-gui/blob/main/docs/updates.md). Because current builds are nightlies, check the [releases page](https://github.com/MrGreenGaming14/omp-gui/releases) for the newest version before updating.

## Where does the app store my data, chats, and configuration?

Chat sessions, configuration, themes, and other data live in the app's data directory. The exact locations (per operating system) are documented in the [data guide](https://github.com/MrGreenGaming14/omp-gui/blob/main/docs/data.md).

## How do permissions and approvals work?

Oh My GUI surfaces harness permissions, approvals, and tool access in the interface, and permission scoping is a core design concern. See the [permissions guide](https://github.com/MrGreenGaming14/omp-gui/blob/main/docs/permissions.md) and the [user guide](https://github.com/MrGreenGaming14/omp-gui/blob/main/docs/user-guide.md) for details.

## Something is not working — where do I start?

Check the [troubleshooting guide](https://github.com/MrGreenGaming14/omp-gui/blob/main/docs/troubleshooting.md) first; it covers common issues with installation, build, networking, and running the desktop app, plus the sanitized bug-report checklist.

## How do I report a bug or request a feature?

Open an issue on the [GitHub issues page](https://github.com/MrGreenGaming14/omp-gui/issues). Follow the sanitized reporting checklist in the [troubleshooting guide](https://github.com/MrGreenGaming14/omp-gui/blob/main/docs/troubleshooting.md): include your platform, the build version (for example `v0.1.1-nightly.22`), steps to reproduce, and the relevant log lines with identifying details removed.

## How can I contribute?

See [Contributing](https://github.com/MrGreenGaming14/omp-gui/blob/main/docs/contributing.md) for the contribution workflow. The repository is [MrGreenGaming14/omp-gui](https://github.com/MrGreenGaming14/omp-gui); bug reports and feature requests go through the [issues page](https://github.com/MrGreenGaming14/omp-gui/issues). The checkout has no repository-wide license file, so review the licensing notes in the contributing guide before relying on any reuse permission.
