# Design docs

> **Status: proposals and history.** These files are design proposals exported from the omp2 app docs project. They describe direction and are not a reference for shipped behavior — some describe features that have not been built, and some describe transport details that the implementation has since moved away from (for example, the networking stack is now a Go companion daemon, `omgui-netd`, not an in-process Rust/iroh endpoint). For what actually ships, see the [docs index](../README.md): user guides for behavior, maintainer runbooks for process.

The original vision was an all-Rust desktop app on top of omp that looks and works like Claude Code, with a p2p network between instances on port 31415.

Issue bodies historically named a tab like "Tai > GUI". The table below maps each tab to its file.
| Tab | File | Covers |
| --- | --- | --- |
| Overview | [overview.md](overview.md) | Architecture map, patterns, engineering practices, tech stack |
| Sessions | [sessions.md](sessions.md) | Session DOM, patch journal, harness support and adapters |
| Session Activity | [session-activity.md](session-activity.md) | Native timeline, recording and grant boundaries, harness coverage and release fixture |
| GUI | [gui.md](gui.md) | Claude Code style layout, decision prompts |
| Tools and MCP panel | [tools-and-mcp.md](tools-and-mcp.md) | Tools panel, MCP servers, remote hosts (SSH) |
| Proposed tools | [proposed-tools.md](proposed-tools.md) | New app tools, app hosted remote MCP server, MCP exposed tools |
| Surfaces | [surfaces.md](surfaces.md) | Universal streamed views, latency budget, built in surfaces |
| Models and providers | [models-and-providers.md](models-and-providers.md) | Sign in, model picker and settings through omp |
| Projects | [projects.md](projects.md) | Session digests, project context, project_search and project_read |
| Networking | [networking.md](networking.md) | netd companion on 31415, QUIC/TCP, ALPN split, Tailscale modes; grants and revocation are also covered in the [permissions guide](../permissions.md) |
| Feature ideas | [feature-ideas.md](feature-ideas.md) | P2P network and grants |
| Updater | [updater.md](updater.md) | Keeping the app and omp in sync |

## Historical design assumptions

These design assumptions are preserved for context from `a0bd80b3`. The current desktop uses Electron and React over headless Rust services; see [Architecture](../ARCHITECTURE.md).

- Rust only. No TypeScript anywhere in this repo
- UI is iced 0.14 (chosen over GPUI after building a mockup in each)
- omp is driven over RPC (`omp --mode rpc`). The app never patches omp or modifies its tools
- Harness agnostic from day one. Every omp feature works on every harness, provided by the app where a harness lacks it
- The app has no model or provider code of its own. It calls omp's mechanisms
- New tools are new tools (`sandbox_task`, `project_search`, `project_read`, and the `remote` MCP server with `remote_bash` and `remote_file`), never changes to omp's tools
- Surface tools (`surface_*`) live only in surface MCP servers

## Open questions

Questions left open when these proposals were written; some may have been resolved since.

- [ ] Does Chrome's screencast fit the 50 ms budget, or do we need native capture
- [ ] Is hayro good enough on our real PDFs, or do we keep PDFium as a fallback
- [ ] Support MCP Apps (HTML in a webview) for compatibility, or pixel surfaces only
- [ ] Does omp's RPC `btw` follow the session model or can it use the `smol` role
- [ ] Can omp settings be changed over RPC, or does the settings screen edit config files
