use super::rpc::SpawnOptions;
use omgui_contracts_harness::LspBroker;
use omgui_util::error::{Context, Errc, Error, Result, fail};
use omgui_util::fs::write_atomic;
use serde_json::json;
use std::ffi::{OsStr, OsString};
use std::path::Path;

const ENDPOINT: &str = "OMGUI_LSP_ENDPOINT";
const TOKEN_FILE: &str = "OMGUI_LSP_TOKEN_FILE";
const DISABLE_MUX: &str = "PI_DISABLE_LSPMUX";
pub(super) const ROUTE_ENV: [&str; 3] = [ENDPOINT, TOKEN_FILE, "OMGUI_LSP_TOKEN"];

fn env_key(key: &OsStr, name: &str) -> bool {
    key == name || cfg!(windows) && key.to_str().is_some_and(|key| key.eq_ignore_ascii_case(name))
}

/// An inherited route must never confer access on a different session.
pub(super) fn clear_route(options: &mut SpawnOptions) {
    options.env.retain(|(key, _)| !ROUTE_ENV.iter().any(|name| env_key(key, name)));
    options.env_remove.extend(ROUTE_ENV.map(OsString::from));
}

/// Route OMP's native Rust server, including automatic diagnostics, through the session bridge.
/// `cwd` is the session's absolute working directory. `dir` is a private, absolute per-launch
/// directory retained until OMP exits. It may already contain the session's MCP configuration;
/// this adds the single `--plugin-dir` argument. Apply after setting the session environment.
pub fn configure_lsp_broker(route: &LspBroker, cwd: &Path, dir: &Path, options: &mut SpawnOptions) -> Result<()> {
    if !route.endpoint.ip().is_loopback() || route.endpoint.port() == 0 {
        return fail(Errc::InvalidArgument, "OMGUI shared LSP endpoint is unavailable");
    }
    if !route.command.is_absolute() {
        return fail(Errc::InvalidArgument, "OMGUI shared LSP requires an absolute path to the bridge executable");
    }
    let metadata = route.command.metadata().context("OMGUI shared LSP bridge is unavailable")?;
    if !metadata.is_file() {
        return fail(Errc::InvalidArgument, "OMGUI shared LSP bridge is not a file");
    }
    #[cfg(unix)]
    if std::os::unix::fs::PermissionsExt::mode(&metadata.permissions()) & 0o111 == 0 {
        return fail(Errc::PermissionDenied, "OMGUI shared LSP bridge is not executable");
    }
    if !cwd.is_absolute() || !dir.is_absolute() || route.token.is_empty() {
        return fail(Errc::InvalidArgument, "OMGUI shared LSP requires absolute session paths and a credential");
    }

    // OMP identifies RA by executable basename for workspace readiness, Cargo manifest
    // refresh and flycheck. Use a private absolute alias, never a PATH override.
    let alias = dir.join(if cfg!(windows) { "rust-analyzer.exe" } else { "rust-analyzer" });
    #[cfg(unix)]
    std::os::unix::fs::symlink(&route.command, &alias)?;
    #[cfg(unix)]
    let bridge = alias.as_path();
    // Hard links need no symlink privilege on Windows, but cannot cross volumes.
    #[cfg(not(unix))]
    let bridge = if std::fs::hard_link(&route.command, &alias).is_ok() { alias.as_path() } else { route.command.as_path() };
    let command = bridge.to_str().ok_or_else(|| Error::new(Errc::InvalidArgument, "OMP requires a UTF-8 bridge path"))?;

    // Merge just the transport into OMP's default server, preserving capabilities, settings,
    // root markers and every other language. Do not hand the bridge to OMP's warm-server pool.
    let plugin = json!({"servers": {"rust-analyzer": {"command": command, "args": ["lsp-bridge"]}}});
    write_atomic(&dir.join(".lsp.json"), &serde_json::to_vec(&plugin)?, Some(0o600))?;
    // OMP's task worker threads have separate LSP caches without the CLI's injected plugin roots.
    let policy = dir.join("lsp-policy.yml");
    // Wait until a live app binding exists before the first authorization.
    write_atomic(&policy, br#"{"lsp":{"lazy":true,"shared":false},"task":{"workerThreads":0}}"#, Some(0o600))?;
    let guard = dir.join("lsp-route.ts");
    let extension = concat!(include_str!("launch-admission.ts"), "\n", include_str!("lsp-route.ts"));
    write_atomic(&guard, extension.as_bytes(), Some(0o600))?;
    let token = dir.join("lsp-token");
    write_atomic(&token, route.token.as_bytes(), Some(0o600))?;

    options.cwd = Some(cwd.to_owned());
    options.args.extend([
        "--plugin-dir".into(), dir.into(), "--config".into(), policy.into_os_string(),
        "--extension".into(), guard.into_os_string(), "--omgui-shared-lsp".into(),
    ]);
    clear_route(options);
    options.env.retain(|(key, _)| !env_key(key, DISABLE_MUX));
    options.env_remove.retain(|key| ![ENDPOINT, TOKEN_FILE, DISABLE_MUX].iter().any(|name| env_key(key, name)));
    options.env.extend([
        (DISABLE_MUX.into(), "1".into()),
        (ENDPOINT.into(), route.endpoint.to_string().into()),
        (TOKEN_FILE.into(), token.into_os_string()),
    ]);
    Ok(())
}
