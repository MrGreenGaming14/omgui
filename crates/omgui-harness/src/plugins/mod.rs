#[cfg(feature = "claude")]
mod claude;
#[cfg(feature = "omp")]
mod omp;

use serde::Deserialize;
use std::path::Path;

#[derive(Clone, Debug, Default)]
pub struct Inventory {
    pub installed: Listing,
    pub available: Listing,
}

#[derive(Clone, Debug, Default)]
pub struct Listing {
    pub rows: Vec<Plugin>,
    pub notices: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub struct Plugin {
    pub id: String,
    pub name: String,
    pub catalog: Option<String>,
    pub version: Option<String>,
    pub scope: Option<String>,
}

impl Inventory {
    fn unavailable(message: String) -> Self {
        Self {
            installed: Listing { notices: vec![message], ..Listing::default() },
            available: Listing { notices: vec!["Available plugins were not loaded.".into()], ..Listing::default() },
        }
    }
}

#[cfg(any(feature = "claude", feature = "omp"))]
impl Plugin {
    fn qualified(id: String, version: Option<String>, scope: Option<String>) -> Self {
        let (name, catalog) = id.rsplit_once('@').filter(|(name, catalog)| !name.is_empty() && !catalog.is_empty())
            .map_or_else(|| (id.clone(), None), |(name, catalog)| (name.to_owned(), Some(catalog.to_owned())));
        Self { id, name, catalog, version, scope }
    }
}

pub async fn list(id: &str, program: &Path, cwd: &Path) -> Inventory {
    #[cfg(not(feature = "codex"))]
    let _ = program;
    match id {
        #[cfg(feature = "codex")]
        "codex" => codex(program, cwd).await,
        #[cfg(feature = "claude")]
        "claude" => metadata(cwd, claude::list).await,
        #[cfg(feature = "omp")]
        "omp" => metadata(cwd, omp::list).await,
        _ => Inventory::unavailable(format!("Plugin inventory is unsupported for {id}.")),
    }
}

#[cfg(any(feature = "claude", feature = "omp"))]
async fn metadata(cwd: &Path, read: fn(&Path, &Path) -> Inventory) -> Inventory {
    let Some(home) = omgui_util::fs::home() else { return Inventory::unavailable("Cannot locate the harness home directory.".into()) };
    let cwd = cwd.to_owned();
    tokio::task::spawn_blocking(move || read(&home, &cwd)).await.unwrap_or_else(|err| Inventory::unavailable(err.to_string()))
}

#[cfg(any(feature = "claude", feature = "omp"))]
fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> omgui_util::error::Result<Option<T>> {
    use omgui_util::error::{Context, Errc, fail};
    use std::{fs::OpenOptions, io::{ErrorKind, Read}};

    const LIMIT: u64 = 8 * 1024 * 1024;
    let meta = match path.metadata() {
        Ok(meta) => meta,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err).context(path.display()),
    };
    if !meta.is_file() { return fail(Errc::Parse, format!("{} is not a regular metadata file", path.display())) }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    let file = options.open(path).context(path.display())?;
    if !file.metadata().context(path.display())?.is_file() {
        return fail(Errc::Parse, format!("{} is not a regular metadata file", path.display()));
    }
    let mut bytes = Vec::new();
    file.take(LIMIT + 1).read_to_end(&mut bytes).context(path.display())?;
    if bytes.len() as u64 > LIMIT { return fail(Errc::Parse, format!("{} exceeds the plugin metadata size limit", path.display())) }
    serde_json::from_slice(&bytes).map(Some).context(path.display())
}

#[cfg(any(feature = "claude", feature = "omp"))]
fn catalog(out: &mut Listing, path: &Path, catalog_name: &str, installed: &[Plugin]) {
    #[derive(Deserialize)]
    struct Manifest { plugins: Vec<serde_json::Value> }
    #[derive(Deserialize)]
    struct Entry { name: String, version: Option<String> }
    match read_json::<Manifest>(path) {
        Ok(Some(manifest)) => {
            let mut invalid = 0;
            for entry in manifest.plugins {
                let Ok(Entry { name, version }) = serde_json::from_value::<Entry>(entry) else { invalid += 1; continue };
                if name.is_empty() { invalid += 1; continue }
                if installed.iter().any(|p| p.name == name && p.catalog.as_deref() == Some(catalog_name)) { continue }
                out.rows.push(Plugin { id: format!("{name}@{catalog_name}"), name, catalog: Some(catalog_name.into()), version, scope: None });
            }
            if invalid != 0 { out.notices.push(format!("Skipped {invalid} invalid entries in catalog {catalog_name}.")); }
        }
        Ok(None) => out.notices.push(format!("No cached catalog for {catalog_name}. Refresh it in the harness.")),
        Err(err) => out.notices.push(format!("Could not read catalog {catalog_name}: {err}")),
    }
}

#[cfg(feature = "codex")]
async fn codex(program: &Path, cwd: &Path) -> Inventory {
    use omgui_util::workload::{Owner, track_tokio};
    use std::{io::ErrorKind, time::Duration};
    use tokio::process::Command;

    let mut cmd = Command::new(omgui_util::exec::resolve(program));
    cmd.args(["plugin", "list", "--available", "--json"]).current_dir(cwd);
    if let Err(error) = track_tokio(&mut cmd, Owner::Job("Codex plugin discovery".into())) {
        return Inventory::unavailable(format!("Could not run Codex plugin discovery: {error}"));
    }
    let parsed = match tokio::time::timeout(Duration::from_secs(10), omgui_util::exec::output(&mut cmd)).await {
        Err(_) => Err("Codex plugin discovery timed out.".into()),
        Ok(Err(err)) if err.kind() == ErrorKind::NotFound => Err("Codex executable not found.".into()),
        Ok(Err(err)) => Err(format!("Could not run Codex plugin discovery: {err}")),
        Ok(Ok(output)) if output.status.success() => parse_codex(&output.stdout, &output.stderr),
        Ok(Ok(output)) => {
            let message = String::from_utf8_lossy(&output.stderr);
            if message.contains("unrecognized subcommand") || message.contains("unexpected argument") {
                Err("This Codex version does not support JSON plugin discovery.".into())
            } else if message.contains("failed to load configured marketplace") {
                Err("Codex could not load a configured marketplace. Check the catalog with the Codex CLI.".into())
            } else {
                Err(format!("Codex plugin discovery failed ({}).", output.status))
            }
        }
    };
    parsed.unwrap_or_else(Inventory::unavailable)
}

#[cfg(feature = "codex")]
fn parse_codex(stdout: &[u8], stderr: &[u8]) -> Result<Inventory, String> {
    #[derive(Deserialize)]
    struct List { installed: Vec<Row>, available: Vec<Row> }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Row { plugin_id: String, name: String, marketplace_name: String, version: Option<String> }
    fn listing(rows: Vec<Row>) -> Listing {
        Listing { rows: rows.into_iter().map(|row| Plugin { id: row.plugin_id, name: row.name, catalog: Some(row.marketplace_name), version: row.version, scope: None }).collect(), notices: Vec::new() }
    }
    let List { installed, available } = serde_json::from_slice(stdout).map_err(|err| format!("Invalid Codex plugin inventory: {err}"))?;
    let mut available = listing(available);
    if String::from_utf8_lossy(stderr).contains("failed to list remote marketplace") {
        available.notices.push("Codex could not read its remote catalog; local results are shown.".into());
    }
    if available.rows.is_empty() && installed.is_empty() && available.notices.is_empty() {
        available.notices.push("Codex returned no plugins from its marketplaces.".into());
    }
    Ok(Inventory { installed: listing(installed), available })
}

#[cfg(all(test, feature = "codex"))]
mod tests {
    use super::*;

    #[tokio::test]
    async fn codex_plugins_list_in_the_workspace_and_keep_partial_results() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().join("project");
        std::fs::create_dir(&cwd).unwrap();
        std::fs::write(cwd.join("fixture.json"), br#"{"installed":[{"pluginId":"review@team","name":"review","marketplaceName":"team","version":"1.0"}],"available":[{"pluginId":"review@other","name":"review","marketplaceName":"other"}]}"#).unwrap();
        let program = crate::account_support::fake_program(dir.path(), "codex-list", r#"
[ "$*" = 'plugin list --available --json' ] || exit 2
printf 'Warning: failed to list remote marketplace plugins\n' >&2
cat fixture.json
"#);
        let inv = list("codex", &program, &cwd).await;
        assert_eq!(inv.installed.rows[0].id, "review@team");
        assert_eq!(inv.available.rows[0].id, "review@other");
        assert_eq!(inv.available.notices, ["Codex could not read its remote catalog; local results are shown."]);
    }

    #[tokio::test]
    async fn codex_plugins_reports_an_old_binary_instead_of_an_empty_catalog() {
        let dir = tempfile::tempdir().unwrap();
        let program = crate::account_support::fake_program(dir.path(), "old-codex", "echo 'error: unrecognized subcommand plugin' >&2\nexit 2");
        let inv = list("codex", &program, dir.path()).await;
        assert_eq!(inv.installed.notices, ["This Codex version does not support JSON plugin discovery."]);
    }
}
