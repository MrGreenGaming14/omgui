use super::{BTreeMap, Errc, Error, Launch, Path, PathBuf, Result, Value, fail, json};
use omgui_util::fs::canonicalize;
use url::Url;

// Never forward session credentials, plugin configuration or arbitrary overrides
// from a client. Only variables that actually affect the analyzer participate.
pub(super) const ENV: &[&str] = &[
    "HOME", "PATH", "RUSTUP_HOME", "RUSTUP_TOOLCHAIN", "RUSTC", "RUSTFLAGS", "CARGO_HOME", "CARGO",
    "CARGO_BUILD_JOBS", "CARGO_NET_OFFLINE", "RAYON_NUM_THREADS",
    "CARGO_TARGET_DIR", "CARGO_BUILD_TARGET", "CARGO_ENCODED_RUSTFLAGS", "RUST_SRC_PATH", "RUSTC_WRAPPER",
    "RUSTC_WORKSPACE_WRAPPER", "TMPDIR", "TEMP", "TMP", "USERPROFILE", "SystemRoot", "LOCALAPPDATA",
];

fn file_path(uri: &Value) -> Result<PathBuf> {
    let path = uri.as_str().and_then(|s| Url::parse(s).ok()).and_then(|url| url.to_file_path().ok())
        .ok_or_else(|| Error::new(Errc::InvalidArgument, "Expected a local LSP workspace URI"))?;
    Ok(canonicalize(&path)?)
}

pub(super) fn launch(executable: &Path, session: &Path, overrides: &BTreeMap<String, String>, mut init: Value) -> Result<Launch> {
    let root = file_path(&init["rootUri"])?;
    if !root.starts_with(session) || !root.is_dir() || !init["capabilities"].is_object() {
        return fail(Errc::PermissionDenied, "LSP workspace outside the authorized session");
    }
    if let Some(folders) = init.get("workspaceFolders").filter(|v| !v.is_null()) {
        let folders = folders.as_array().ok_or_else(|| Error::new(Errc::Protocol, "Invalid workspaceFolders"))?;
        for folder in folders {
            if file_path(&folder["uri"])? != root {
                return fail(Errc::PermissionDenied, "Shared LSP requires one workspace root");
            }
        }
    }
    let uri = Url::from_file_path(&root).map_err(|_| Error::new(Errc::InvalidArgument, "Invalid workspace root"))?;
    // The process the server watches must outlive individual OMP clients.
    init["processId"] = json!(std::process::id());
    init["rootUri"] = json!(uri.as_str());
    init["rootPath"] = json!(root);
    init["workspaceFolders"] = json!([{"uri":uri.as_str(), "name":root.file_name().unwrap_or_default().to_string_lossy()}]);
    init.as_object_mut().unwrap().remove("workDoneToken");
    let env: BTreeMap<_, _> = ENV.iter().filter_map(|&key| {
        let value = overrides.get(key).cloned().or_else(|| std::env::var(key).ok())?;
        Some((key.to_owned(), value))
    }).collect();
    // A server path may be a rustup proxy. Preserve argv[0], but invalidate on
    // executable replacement or toolchain selection changes, even for a warm slot.
    let mut revision = Vec::new();
    let mut record = |path: PathBuf| -> Result<()> {
        let metadata = std::fs::metadata(&path)?;
        revision.push((path, metadata.len(), metadata.modified().ok()));
        Ok(())
    };
    record(executable.into())?;
    for dir in root.ancestors() {
        if let Some(path) = ["rust-toolchain", "rust-toolchain.toml"].map(|name| dir.join(name)).into_iter().find(|p| p.is_file()) {
            record(path)?;
            break;
        }
    }
    if let Some(home) = env.get("RUSTUP_HOME").map(PathBuf::from)
        .or_else(|| env.get("HOME").or_else(|| env.get("USERPROFILE")).map(|p| Path::new(p).join(".rustup"))) {
        let settings = home.join("settings.toml");
        if settings.is_file() { record(settings)?; }
        // rustup replaces the selected toolchain binary without replacing the
        // proxy. Include installed revisions conservatively instead of running
        // a probe that could install a toolchain before admission.
        if let Ok(entries) = std::fs::read_dir(home.join("toolchains")) {
            let binary = if cfg!(windows) { "rust-analyzer.exe" } else { "rust-analyzer" };
            for entry in entries {
                let path = entry?.path().join("bin").join(binary);
                if path.is_file() { record(path)?; }
            }
            revision.sort_unstable();
        }
    }
    Ok(Launch { root, executable: executable.into(), revision, env, args: Vec::new(), init })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn processes_share_identity_but_not_changed_options_toolchain_or_worktree() {
        let dir = tempfile::tempdir().unwrap();
        let session = canonicalize(dir.path()).unwrap();
        let other = tempfile::tempdir().unwrap();
        let server = session.join("server");
        std::fs::write(&server, "v1").unwrap();
        let uri = Url::from_file_path(&session).unwrap();
        let mut init = json!({"processId":1, "rootUri":uri.as_str(), "capabilities":{}, "initializationOptions":{}});
        let key = |params: &Value| launch(&server, &session, &BTreeMap::new(), params.clone()).unwrap();
        let original = key(&init);
        init["processId"] = json!(2);
        assert!(original == key(&init));
        let env = BTreeMap::from([("RUSTUP_TOOLCHAIN".into(), "other-toolchain".into()), ("API_TOKEN".into(), "private".into())]);
        let other_toolchain = launch(&server, &session, &env, init.clone()).unwrap();
        assert!(original != other_toolchain && !other_toolchain.env.contains_key("API_TOKEN"));
        init["initializationOptions"]["checkOnSave"] = json!(false);
        assert!(original != key(&init));
        init["initializationOptions"] = json!({});
        std::fs::write(session.join("rust-toolchain"), "nightly").unwrap();
        let pinned = key(&init);
        assert!(original != pinned);
        std::fs::write(&server, "updated").unwrap();
        assert!(pinned != key(&init));
        let foreign = Url::from_file_path(other.path()).unwrap();
        init["workspaceFolders"] = json!([{"uri":foreign.as_str()}]);
        assert!(launch(&server, &session, &env, init.clone()).is_err());
        init["rootUri"] = json!(foreign.as_str());
        assert!(launch(&server, &session, &env, init.clone()).is_err());
        assert!(launch(&server, &canonicalize(other.path()).unwrap(), &env, init).unwrap() != original);
    }
}
