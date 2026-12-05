#[cfg(feature = "claude")]
mod claude;
#[cfg(feature = "omp")]
mod omp;

use serde::Deserialize;
use std::path::Path;

#[cfg(any(feature = "claude", feature = "omp"))]
#[derive(Clone, Debug, Default)]
struct Inventory {
    installed: Listing,
    available: Listing,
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

impl Listing {
    fn noticed(message: String) -> Self {
        Self { rows: Vec::new(), notices: vec![message] }
    }
}

#[cfg(any(feature = "claude", feature = "omp"))]
impl Inventory {
    fn unavailable(message: String) -> Self {
        Self { installed: Listing::noticed(message.clone()), available: Listing::noticed(message) }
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

pub async fn installed(id: &str, program: &Path, cwd: &Path) -> Listing {
    #[cfg(not(feature = "codex"))]
    let _ = program;
    match id {
        #[cfg(feature = "codex")]
        "codex" => codex_installed(program, cwd).await,
        #[cfg(feature = "claude")]
        "claude" => metadata(cwd, claude::list, false).await,
        #[cfg(feature = "omp")]
        "omp" => metadata(cwd, omp::list, false).await,
        _ => Listing::noticed(format!("Plugin inventory is unsupported for {id}.")),
    }
}

pub async fn available(id: &str, program: &Path, cwd: &Path) -> Listing {
    #[cfg(not(feature = "codex"))]
    let _ = program;
    match id {
        #[cfg(feature = "codex")]
        "codex" => codex_available(program, cwd).await,
        #[cfg(feature = "claude")]
        "claude" => metadata(cwd, claude::list, true).await,
        #[cfg(feature = "omp")]
        "omp" => metadata(cwd, omp::list, true).await,
        _ => Listing::noticed(format!("Plugin inventory is unsupported for {id}.")),
    }
}

/// Read the harness' local metadata once and keep the requested half. Catalogs need the installed rows to dedupe against.
#[cfg(any(feature = "claude", feature = "omp"))]
async fn metadata(cwd: &Path, read: fn(&Path, &Path) -> Inventory, available: bool) -> Listing {
    let Some(home) = omgui_util::fs::home() else { return Listing::noticed("Cannot locate the harness home directory.".into()) };
    let cwd = cwd.to_owned();
    tokio::task::spawn_blocking(move || {
        let inventory = read(&home, &cwd);
        if available { inventory.available } else { inventory.installed }
    })
    .await
    .unwrap_or_else(|err| Listing::noticed(err.to_string()))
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

/// The installed list is local; the available list downloads a remote catalog.
#[cfg(feature = "codex")]
async fn codex_installed(program: &Path, cwd: &Path) -> Listing {
    let unsupported = "This Codex version does not support JSON plugin discovery.";
    codex_output(program, cwd, &["plugin", "list", "--json"], std::time::Duration::from_secs(10), "Codex plugin discovery timed out.", unsupported).await
        .and_then(|(stdout, _)| parse_codex(&stdout, false))
        .unwrap_or_else(Listing::noticed)
}

#[cfg(feature = "codex")]
async fn codex_available(program: &Path, cwd: &Path) -> Listing {
    let unsupported = "This Codex version cannot list catalog plugins.";
    codex_output(program, cwd, &["plugin", "list", "--available", "--json"], std::time::Duration::from_secs(30), "Codex catalog download timed out after 30 s.", unsupported).await
        .and_then(|(stdout, stderr)| {
            let mut listing = parse_codex(&stdout, true)?;
            if String::from_utf8_lossy(&stderr).contains("failed to list remote marketplace") {
                listing.notices.push("Codex could not read its remote catalog; local results are shown.".into());
            }
            if listing.rows.is_empty() && listing.notices.is_empty() {
                listing.notices.push("Codex returned no plugins from its marketplaces.".into());
            }
            Ok(listing)
        })
        .unwrap_or_else(Listing::noticed)
}

#[cfg(feature = "codex")]
async fn codex_output(program: &Path, cwd: &Path, args: &[&str], timeout: std::time::Duration, timed_out: &str, unsupported: &str) -> Result<(Vec<u8>, Vec<u8>), String> {
    use std::io::ErrorKind;
    use tokio::process::Command;

    let mut cmd = Command::new(omgui_util::exec::resolve(program));
    cmd.args(args).current_dir(cwd);
    match tokio::time::timeout(timeout, omgui_util::exec::output(&mut cmd)).await {
        Err(_) => Err(timed_out.into()),
        Ok(Err(err)) if err.kind() == ErrorKind::NotFound => Err("Codex executable not found.".into()),
        Ok(Err(err)) => Err(format!("Could not run Codex plugin discovery: {err}")),
        Ok(Ok(output)) if output.status.success() => Ok((output.stdout, output.stderr)),
        Ok(Ok(output)) => {
            let message = String::from_utf8_lossy(&output.stderr);
            if message.contains("unrecognized subcommand") || message.contains("unexpected argument") {
                Err(unsupported.into())
            } else if message.contains("failed to load configured marketplace") {
                Err("Codex could not load a configured marketplace. Check the catalog with the Codex CLI.".into())
            } else {
                Err(format!("Codex plugin discovery failed ({}).", output.status))
            }
        }
    }
}

/// Keeps the requested half; a missing field is an error, not an empty list.
#[cfg(feature = "codex")]
fn parse_codex(stdout: &[u8], available: bool) -> Result<Listing, String> {
    let list: CodexList = serde_json::from_slice(stdout).map_err(|err| format!("Invalid Codex plugin inventory: {err}"))?;
    let (field, rows) = if available { ("available", list.available) } else { ("installed", list.installed) };
    let rows = rows.ok_or_else(|| format!("Invalid Codex plugin inventory: missing `{field}`."))?;
    Ok(Listing {
        rows: rows.into_iter().map(|row| Plugin { id: row.plugin_id, name: row.name, catalog: Some(row.marketplace_name), version: row.version, scope: None }).collect(),
        notices: Vec::new(),
    })
}

#[cfg(feature = "codex")]
#[derive(Deserialize)]
struct CodexList {
    installed: Option<Vec<CodexRow>>,
    available: Option<Vec<CodexRow>>,
}

#[cfg(feature = "codex")]
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CodexRow { plugin_id: String, name: String, marketplace_name: String, version: Option<String> }

#[cfg(all(test, feature = "codex"))]
mod tests {
    use super::*;

    #[tokio::test]
    async fn codex_plugins_split_installed_and_available_listings() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().join("project");
        std::fs::create_dir(&cwd).unwrap();
        std::fs::write(cwd.join("installed.json"), br#"{"installed":[{"pluginId":"review@team","name":"review","marketplaceName":"team","version":"1.0"}],"available":[]}"#).unwrap();
        std::fs::write(cwd.join("available.json"), br#"{"installed":[],"available":[{"pluginId":"review@other","name":"review","marketplaceName":"other"}]}"#).unwrap();
        let program = crate::account_support::fake_program(dir.path(), "codex-list", r#"
case "$*" in
  'plugin list --json') cat installed.json ;;
  'plugin list --available --json') printf 'Warning: failed to list remote marketplace plugins\n' >&2; cat available.json ;;
  *) exit 2 ;;
esac
"#);
        let installed_rows = installed("codex", &program, &cwd).await;
        assert_eq!(installed_rows.rows.len(), 1);
        assert_eq!((installed_rows.rows[0].id.as_str(), installed_rows.rows[0].version.as_deref()), ("review@team", Some("1.0")));
        assert!(installed_rows.notices.is_empty());
        let available_rows = available("codex", &program, &cwd).await;
        assert_eq!(available_rows.rows[0].id, "review@other");
        assert_eq!(available_rows.notices, ["Codex could not read its remote catalog; local results are shown."]);
    }

    #[tokio::test]
    async fn codex_available_failures_stay_out_of_the_installed_listing() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("fixture.json"), br#"{"installed":[{"pluginId":"review@team","name":"review","marketplaceName":"team","version":"1.0"}],"available":[]}"#).unwrap();
        let program = crate::account_support::fake_program(dir.path(), "codex-available-fails", r#"
case "$*" in
  'plugin list --json') cat fixture.json ;;
  *) echo 'error: marketplace download failed' >&2; exit 3 ;;
esac
"#);
        let installed_rows = installed("codex", &program, dir.path()).await;
        assert_eq!(installed_rows.rows[0].id, "review@team");
        assert!(installed_rows.notices.is_empty());
        let available_rows = available("codex", &program, dir.path()).await;
        assert!(available_rows.rows.is_empty());
        assert_eq!(available_rows.notices.len(), 1);
        assert!(available_rows.notices[0].starts_with("Codex plugin discovery failed ("));
    }

    #[tokio::test]
    async fn codex_plugins_reports_an_old_binary_instead_of_an_empty_catalog() {
        let dir = tempfile::tempdir().unwrap();
        let program = crate::account_support::fake_program(dir.path(), "old-codex", "echo 'error: unrecognized subcommand plugin' >&2\nexit 2");
        let installed_rows = installed("codex", &program, dir.path()).await;
        assert_eq!(installed_rows.notices, ["This Codex version does not support JSON plugin discovery."]);
    }

    #[test]
    fn codex_output_without_the_requested_list_is_an_error_not_an_empty_list() {
        assert_eq!(parse_codex(br#"{"available":[]}"#, false).unwrap_err(), "Invalid Codex plugin inventory: missing `installed`.");
        assert!(parse_codex(br#"{"installed":[]}"#, false).unwrap().rows.is_empty(), "the other half may be absent");
    }
}
