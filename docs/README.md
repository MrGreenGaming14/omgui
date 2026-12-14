# Oh My GUI documentation

This is the documentation index for Oh My GUI. The app is in active development; published builds are nightly prereleases for Linux x64 and Windows x64, and there is no stable release yet.

Choose the page that matches what you are doing. User docs describe shipped behavior; maintainer docs describe how the project operates; design docs are proposals and history that may not match what ships.

## For users

| Page | What it covers |
| --- | --- |
| [Install](install.md) | Platform support, prerequisites, downloading, verifying checksums, extracting, and keeping `omgui`, `omgui-sandbox-stub`, and `omgui-netd` together; building from source |
| [First run](first-run.md) | Opening a project, locating/installing a harness, provider sign-in, selecting a model, sending a first prompt, and checking Files/Terminal |
| [User guide](user-guide.md) | Chats, sessions, approvals, agents, layouts/tiles and shortcuts, surfaces, settings, profiles, themes, scriptable buttons, tools and MCP |
| [Permissions](permissions.md) | Trust prompts, approvals, permissions for scripts/profiles, MCP, shared sessions/files/surfaces, browser relay, SSH, sandboxing, and networking grants |
| [Data and configuration](data.md) | Where config, logs, profiles, sessions, node identity, and credentials live; backup, migration, uninstall, and data removal |
| [Troubleshooting](troubleshooting.md) | Help for startup/GPU, missing companions or harnesses, sign-in, approvals, connectivity, and updater failures; bug-report checklist |
| [Updates](updates.md) | Stable vs Nightly channels, verifying archives, installing updates, rollback, and manual recovery |
| [Accessibility](accessibility.md) | Screen-reader and assistive-technology status, keyboard reachability, and UI rules |
| [Themes](themes.md) | Theme file reference and examples |
| [Tiles](tiles.md) | Scripted tile layout and API v1 reference |

## For maintainers

| Page | What it covers |
| --- | --- |
| [Contributing](contributing.md) | Building, testing, code style, and contribution workflow |
| [Release runbook](release-runbook.md) | Version/tag/channel policy, staging and publishing, verification, release notes, and withdrawal/recovery criteria |
| [Release readiness](release-readiness.md) | Candidate acceptance record: SHA, run, digests, open checks, and evidence links |
| [Technical debt](TECH-DEBT.md) | Register of baseline findings, release-polish items, and dispositions |
| [Audit evidence](tech-debt-evidence.md) | Dated audit evidence: historical release, version snapshot, compiler evidence, and #990 decisions |

## References

- [OMP tools bridge](omp-tools-bridge.md) — how the app offers OMP's own tools to non-OMP harnesses over MCP.

## Design and historical docs

- [Design docs](design/README.md) — proposals and architecture notes. These describe direction and are not a reference for shipped behavior.
- [Architecture](ARCHITECTURE.md), [Architecture slim](ARCHITECTURE-SLIM.md), [REFACTOR](REFACTOR.md), [GUI parity](gui-parity.md), [OMP² tracking](omp2-tracking.md).

## Wiki

Use the [GitHub Wiki](https://github.com/MrGreenGaming14/omp-gui/wiki) for navigation and the FAQ. Release-critical instructions live in these versioned repository docs. The [Wiki source pages](../wiki-docs/Home.md) are also kept in the repository.

## Repository

- Back to the repository [README](../README.md).
