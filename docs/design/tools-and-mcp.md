# Tools and MCP panel

A Tools button in the sidebar opens one place for everything the agent can use.

```mermaid
flowchart LR
  TP["Tools panel"] -->|"add, toggle"| CF[("Central config")]
  IM["Import<br/>.claude .cursor .codex"] --> CF
  CF --> MC["MCP client"]
  MC <--> SV["MCP servers<br/>stdio, HTTP"]
  CF --> AD["Adapters write<br/>native configs"]
  GR["Peer grants"] -.->|"filter tools"| MC
```

The panel separates tools, MCP servers, and harness plugins.

| Section | Holds | Comes from |
| --- | --- | --- |
| Built in tools | Harness tools (omp's `bash`, `read`, `edit`, `task` and the rest) and app tools (`project_search`, `project_read`, `sandbox_task`) | The harness adapter and the app |
| MCP servers | Each server with its own tools and status (running, stopped, error), including surface servers (browser, PDF, Office, VM) | Registered servers, stdio or HTTP |
| Plugins | Installed, configured and available plugins, grouped by harness, catalog, and scope | Codex, Claude Code, omp, Antigravity, and OpenCode |

- MCP tools are always listed under their server, never mixed into the built in list
- Add a server by stdio command or HTTP URL, or import existing configs from `.claude`, `.cursor` and `.codex`
- Turn single tools on or off per project
- Shows which tools each peer is allowed to use through its grant

## Plugins

Open Tools → Plugins to see the current workspace's installed plugins. Installed plugins load when the page opens; available catalogs load only when asked for, are grouped by catalog and collapse by default, and are cached per workspace until Refresh. Refresh reloads the installed listings and any catalog this workspace had already loaded; it does not install or execute plugins or change their configuration. Catalog and discovery errors appear beside that harness's results.

The shared search box matches a plugin's name, id, publisher, description and catalog across installed rows and every loaded catalog, including collapsed ones. While a search or filter is active, matching plugin rows show automatically (still 50 per catalog), non-matching rows and catalogs hide, and each harness whose catalogs are not loaded is listed under "Catalogs not loaded". Filters narrow by harness, installed state, catalog and component kind; the component filter only matches plugins whose details were already inspected and reports how many were not.

Clicking a plugin opens its details inline under the row: id, publisher, description, catalog, source, version, scope, installed and enabled state, homepage, native facts, the components the bundle adds (including skills, rules, agents, MCP servers and hooks), warnings about components that can run, and the actions available for it. Actions the app can preview and run show a button; actions that belong to the harness explain where to run them. Details use bounded local metadata or the harness's inventory; opening them does not install, download or execute plugins.

A native action first shows a preview: the harness, action, exact command or config change, workspace, effects and warnings, with Confirm and Cancel. Cancel runs nothing. After a second confirmation, OMGUI runs the command without a shell or applies the named config change. The result shows success or failure, stderr and exit code where applicable, and any required reload. The gallery refreshes affected inventories from native state.

omp has no central plugin store. When omp reports no configured marketplaces, the card explains that and offers **Add marketplace** for a GitHub `owner/repo`, a git URL, a `.json` catalog URL or a local directory. The same preview/confirm/result flow applies; adding a marketplace registers it with omp and fetches its catalog, installs nothing, and does not change Claude Code or any other harness.

omp's marketplace plugins can also be installed, updated, enabled, disabled and removed from Tools → Plugins. Install asks for a scope first — project (this workspace) or user (every project) — and every action then shows the exact omp command, its effects and the trust warning before Confirm runs it; the plugin's own hooks and MCP servers are disclosed up front when its bundle was already inspected. Success is checked against omp's own plugin list rather than its exit code, so a command that reports success without changing any state is shown as a failure, the copy of the plugin at the other scope is left exactly as it was, and the result says how to reload running omp sessions.

Claude Code marketplace plugins get the same lifecycle through `claude plugin`: install, update, enable, disable and remove, each with the preview, confirm and result flow above. Install asks for a scope first — project (this workspace) or user (every project) — and while Project is chosen the chooser notes that Claude Code records project plugins in `.claude/settings.json`, which is usually committed; the preview then says the same and repeats Claude Code's trust warning. Update, enable, disable and remove reuse the row's own scope, including a local `.claude/settings.local.json` copy. Success is checked against `claude plugin list --json` at that scope, a marketplace-declared command is never auto-accepted, the same plugin at another scope is left as it was, and a successful result says to restart Claude Code sessions.

Codex plugins are managed with `codex plugin add` and `codex plugin remove`. Codex has no plugin scopes — everything it installs is user-wide — so Install skips the scope chooser and previews the user-wide command straight away, and Remove reuses the same user scope. Codex's CLI has no update, enable or disable command, so those rows say why instead of offering a button: update a Codex plugin by removing and reinstalling it, and turn one on or off in the Codex app. Success is checked against `codex plugin list --json`, so a remove that exits cleanly without uninstalling anything is shown as a failure; a successful result reloads the installed listings, and reloads Codex's catalogs only when this workspace had already loaded them.

The Antigravity card reads local inventory from `agy plugin list --json`. Browse the [official Marketplace](https://antigravity.google/docs/marketplace/#browse-marketplace-plugins), then paste the `name@antigravity-plugins-official` (Google) or `name@antigravity-plugins-partners` (partner) ID from **Copy CLI** into **Install by catalog ID**. The preview shows the exact command and user-wide scope before anything runs. Enable, Disable and Uninstall use `agy plugin`, with a fresh native inventory check before and after the action. If agy does not report the catalog, OMGUI confirms installation without attributing a source. Use the native `/plugin` manager for credential setup or other native-only actions, then click **Refresh**.

Installed and enabled are separate from credentials and ACP exposure. The listing names the components agy reports for the user's profile; it does not show which components an ACP session loaded. Check a new top-level Antigravity chat after a change. Delegated sessions retain their separate settings and permission policy.

For OpenCode 1.x, **Install by exact source** takes an npm package name, an exact `name@version`, or a trusted absolute local plugin path. OpenCode has no browsable catalog in the gallery. Select project or user scope before reviewing the specific config file, source and trust warning. Install and Remove only edit the native `plugin` list; Update replaces a local source or selects an exact new version of the same npm package. OpenCode handles resolution and execution when it starts. **Configured; load not verified** does not mean installed, enabled, or successfully loaded. Restart the OpenCode session and check its native diagnostics. There is no separate on/off action for these entries; use Remove. If OMGUI identifies a config it cannot safely edit, manage it in OpenCode and click **Refresh plugins** to reread configuration.

## Remote hosts (SSH)

A Remote hosts section in the same panel lets the agent reach boxes that don't run the app, to read a file, copy something over or run a command.

| Piece | How it works |
| --- | --- |
| Hosts | Import from `~/.ssh/config` (including `ProxyJump`) or add by hand |
| Keys | Uses `ssh-agent` or hardware keys (FIDO2). The app never stores or reads private key material |
| Host keys | Checked against `known_hosts`. A new or changed host key raises a decision prompt |
| Agent tools | `remote_bash` and `remote_file` from the app's `remote` MCP server. omp's own tools are not modified |
| Limits per host | Allowed paths, read only or read write, and whether commands may run |
| Approvals | Writes and commands go through the approval card unless the host allows them |
| Terminal | Open a terminal pane straight to any host |
| Audit | Every remote read, write and command is logged with the session it came from |

- `omgui-netd` owns SSH, SFTP, host-key verification and terminal streams. Rust owns tool limits, approvals and audit records.
- The built-in Tailscale mode can route SSH to tailnet hosts when **Route SSH through Tailscale** is enabled.
- Keys never leave the node. A peer with a grant can ask this node to run an SSH tool, but the connection always starts here
- SSH access is its own grant scope, off by default for every peer
