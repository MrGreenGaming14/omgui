use super::api;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Layer {
    Contract,
    Primitive,
    Domain(&'static str),
    Binding(&'static str),
    Root,
}

fn layer(name: &str) -> Option<Layer> {
    use Layer::*;
    Some(match name {
        name if api(name) => Contract,
        "omgui-app" | "omgui-app-node" => Root,

        // Files and processes are shared by project discovery, providers and updates.
        "omgui-fs" | "omgui-exec" | "omgui-workload" => Primitive,
        // Identity, deadlines and task management across local and network services.
        "omgui-id" | "omgui-time" | "omgui-task" => Primitive,
        // TLS for downloads and MCP, SSH for sandbox and remote, framed transport for peers and remote.
        "omgui-tls" | "omgui-ssh" | "omgui-net" => Primitive,
        // Patch storage, event distribution and journal codecs shared by adapters, sessions and peers.
        "omgui-core" | "omgui-bus" | "omgui-journal" | "omgui-codec" => Primitive,
        // Typed dispatch across projects, sandbox, remote, surfaces and provider drivers.
        "omgui-tools" => Primitive,
        // Framing for plugins and drivers; generic execution for ACP, Antigravity and OMP2.
        "omgui-rpc" | "omgui-engine" => Primitive,
        // Adapter lifecycle shared by session, sandbox and surfaces; CLI account/process
        // primitives shared by Claude, Codex, OMP and Antigravity (not provider adapters).
        "omgui-harness-runtime" | "omgui-backend" => Primitive,
        // Agent Client Protocol transport and mapping for standalone ACP and Antigravity.
        "omgui-acp" => Primitive,

        "omgui-api-lint" => Domain("lint"),
        "omgui-ci-features" => Domain("ci"),
        "omgui-harness" => Domain("harness"),
        "omgui-harness-antigravity" => Domain("antigravity"),
        "omgui-harness-claude" => Domain("claude"),
        "omgui-harness-codex" => Domain("codex"),
        "omgui-harness-omp" => Domain("omp"),
        "omgui-harness-omp2" => Domain("omp2"),
        "omgui-harness-opencode" => Domain("opencode"),
        "omgui-jam" => Domain("jam"),
        "omgui-mcp" => Domain("mcp"),
        "omgui-models" | "omgui-model-config" => Domain("models"),
        "omgui-p2p" => Domain("p2p"),
        "omgui-plugins" => Domain("plugins"),
        "omgui-button-script" | "omgui-tile-runtime" => Domain("profiles"),
        "omgui-projects" | "omgui-project-files" => Domain("projects"),
        "omgui-remote" => Domain("remote"),
        "omgui-sandbox" | "omgui-sandbox-stub" => Domain("sandbox"),
        "omgui-session" | "omgui-session-view" => Domain("session"),
        "omgui-settings" => Domain("settings"),
        "omgui-surfaces" => Domain("surfaces"),
        "omgui-theme" => Domain("theme"),
        "omgui-trust" => Domain("trust"),
        "omgui-updater" => Domain("updater"),

        // Error translation, leases and resource lifetime for independent Node bindings.
        "omgui-napi" => Primitive,

        "omgui-node-accounts" => Binding("models"),
        "omgui-node-files" => Binding("projects"),
        "omgui-node-peers" => Binding("p2p"),
        "omgui-node-sessions" => Binding("session"),
        "omgui-node-settings" => Binding("settings"),
        "omgui-node-surfaces" => Binding("surfaces"),
        _ => return None,
    })
}

pub(super) fn classified(name: &str, manifest: &std::path::Path) -> bool {
    let Some(owner) = layer(name) else { return false };
    if manifest.starts_with("desktop/addon/bindings") || name.starts_with("omgui-node-") {
        return matches!(owner, Layer::Binding(_));
    }
    true
}

pub(super) fn root(name: &str) -> bool { matches!(layer(name), Some(Layer::Root)) }

pub(super) fn forbidden_edge(from: &str, to: &str) -> bool {
    use Layer::*;
    if (from.starts_with("omgui-node-") && matches!(to, "omgui-app" | "omgui-harness"))
        || (from.starts_with("omgui-harness-") && to == "omgui-harness") {
        return true;
    }
    match (layer(from), layer(to)) {
        (None, _) | (_, None) => true,
        (_, Some(Contract)) | (Some(Root), _) => false,
        (Some(Contract), _) => true,
        (_, Some(Primitive)) => false,
        (Some(Domain(owner) | Binding(owner)), Some(Domain(target))) => owner != target,
        _ => true,
    }
}
