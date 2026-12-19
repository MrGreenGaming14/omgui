use super::api;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Layer {
    Contract,
    Primitive,
    Internal(&'static str),
    Domain(&'static str),
    Binding(&'static str),
    Root,
}

fn layer(name: &str) -> Option<Layer> {
    use Layer::*;
    Some(match name {
        name if api(name) => Contract,
        "omgui-app" | "omgui-app-node" => Root,

        // Projects and updater use filesystem and subprocess operations.
        "omgui-fs" | "omgui-exec" => Primitive,
        // MCP and sandbox both supervise process trees.
        "omgui-workload" => Primitive,
        // Peer and remote services generate IDs and supervise asynchronous tasks.
        "omgui-id" | "omgui-task" => Primitive,
        // ISO timestamps in provider transcripts and the models binding's usage log.
        "omgui-time" => Primitive,
        // TLS for MCP and updater, SSH for remote and sandbox, transport for p2p and remote.
        "omgui-tls" | "omgui-ssh" | "omgui-net" => Primitive,
        // Sessions and p2p both edit DOMs, distribute patches and read journals.
        "omgui-core" | "omgui-bus" | "omgui-journal" => Primitive,
        // Typed dispatch in projects, remote and sandbox.
        "omgui-tools" => Primitive,
        // Session, sandbox and surfaces all manage adapter lifecycles.
        "omgui-harness-runtime" => Primitive,
        // Resource leases and errors for models, projects, p2p, session and surfaces bindings.
        "omgui-napi" => Primitive,

        // Only provider drivers and the composition roots share these implementation details.
        "omgui-acp" | "omgui-backend" | "omgui-codec" | "omgui-engine" | "omgui-rpc" => Internal("providers"),

        "omgui-api-lint" => Domain("lint"),
        "omgui-ci-features" => Domain("ci"),
        // Plugin inventory and installation target the same provider CLIs. Their use of
        // RPC child handles doesn't make the rest of the provider transport general-purpose.
        "omgui-plugins" | "omgui-harness" | "omgui-harness-antigravity" | "omgui-harness-claude"
        | "omgui-harness-codex" | "omgui-harness-omp" | "omgui-harness-omp2" | "omgui-harness-opencode" => Domain("providers"),
        "omgui-jam" => Domain("jam"),
        "omgui-mcp" => Domain("mcp"),
        "omgui-models" | "omgui-model-config" => Domain("models"),
        "omgui-p2p" => Domain("p2p"),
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

// Count distinct production owners, not roots, tests, shared utilities or individual drivers.
pub(super) fn check_primitives(packages: &[super::Package], problems: &mut super::Problems) {
    use Layer::*;
    let mut consumers = std::collections::BTreeMap::<_, std::collections::BTreeSet<_>>::new();
    for package in packages {
        let Some(Domain(owner) | Binding(owner) | Internal(owner)) = layer(&package.name) else { continue };
        for dep in &package.dependencies {
            if dep.kind.is_none() && layer(&dep.name) == Some(Primitive) {
                consumers.entry(dep.name.as_str()).or_default().insert(owner);
            }
        }
    }
    for package in packages {
        if layer(&package.name) == Some(Primitive) && consumers.get(package.name.as_str()).is_none_or(|owners| owners.len() < 2) {
            problems.report(&package.manifest_path, 1, format!("{}: primitive needs normal consumers in at least two domains", package.name));
        }
    }
}

// Even a justified test dependency must not expose internals or link sibling drivers.
// omgui-harness itself supplies test fixtures, not a concrete driver.
pub(super) fn private_edge(from: &str, to: &str) -> bool {
    use Layer::*;
    match (layer(from), layer(to)) {
        (Some(Root), _) => false,
        (Some(Domain(owner) | Binding(owner) | Internal(owner)), Some(Internal(target))) => owner != target,
        (_, Some(Internal(_))) => true,
        (Some(Domain("providers") | Internal("providers")), Some(Domain("providers"))) => to.starts_with("omgui-harness-"),
        _ => false,
    }
}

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
        (_, Some(Internal(_))) => private_edge(from, to),
        (Some(Domain("providers")), Some(Domain("providers"))) => true,
        (Some(Domain(owner) | Binding(owner)), Some(Domain(target))) => owner != target,
        _ => true,
    }
}
