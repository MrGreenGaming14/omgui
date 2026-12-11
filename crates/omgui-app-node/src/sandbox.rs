//! The Sandbox tile: which sandbox providers this machine can run, and their settings.
use std::sync::Arc;

use napi::{Error, Result, Status};
use napi_derive::napi;
use omgui_sandbox::{OpenJournal, SandboxService};
use omgui_settings::app::{ConfigStore, SandboxSettings};
use omgui_util::error::{Errc, Error as AppError};
use serde::{Deserialize, Serialize};

use crate::operation_error;
use crate::runtime::{Lease, blocking};
use crate::tools::{ProviderRow, provider_row};

const MAX_SSH_HOSTS: usize = 64;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SettingsView<'a> { docker_image: &'a str, docker_network: bool, ssh_hosts: &'a [String] }

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Snapshot<'a> { settings: SettingsView<'a>, default_image: String, statuses: Vec<ProviderRow> }

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Edit { docker_image: String, docker_network: bool, ssh_hosts: Vec<String> }

fn plain(value: &str) -> bool {
    !value.is_empty() && value.len() <= 255 && !value.starts_with('-') && !value.chars().any(|c| c.is_control() || c.is_whitespace())
}

/// Apply an edit to the stored settings; the VM paths stay as they are because this build doesn't offer them.
fn apply(mut settings: SandboxSettings, edit: Edit) -> std::result::Result<SandboxSettings, &'static str> {
    let image = edit.docker_image.trim();
    if !image.is_empty() && !plain(image) { return Err("The image must be one name without spaces"); }
    if edit.ssh_hosts.len() > MAX_SSH_HOSTS || !edit.ssh_hosts.iter().all(|host| plain(host)) { return Err("Each SSH host must be one alias without spaces"); }
    settings.docker_image = if image.is_empty() { SandboxSettings::default().docker_image } else { image.to_owned() };
    settings.docker_network = edit.docker_network;
    settings.ssh_hosts = edit.ssh_hosts;
    Ok(settings)
}

async fn probe(config: SandboxSettings) -> Vec<omgui_sandbox::ProviderStatus> {
    // Only the providers are probed here; runs need a session journal the desktop sessions don't offer yet.
    let journal: OpenJournal = Arc::new(|_: &str| Err(AppError::new(Errc::Unsupported, "sandbox runs aren't available here")));
    SandboxService::new(config, journal).probe().await
}

fn load(lease: &Lease) -> Result<SandboxSettings> {
    ConfigStore::in_dir(lease.data_dir()).load().map(|config| config.sandbox).map_err(|e| operation_error("Read sandbox settings", e))
}

fn snapshot(settings: &SandboxSettings, statuses: &[omgui_sandbox::ProviderStatus]) -> Result<String> {
    let view = Snapshot {
        settings: SettingsView { docker_image: &settings.docker_image, docker_network: settings.docker_network, ssh_hosts: &settings.ssh_hosts },
        default_image: SandboxSettings::default().docker_image,
        statuses: statuses.iter().map(provider_row).collect(),
    };
    serde_json::to_string(&view).map_err(|e| operation_error("Serialize sandbox", e))
}

/// The saved settings and provider availability, checked again when `recheck` is set or never checked.
#[napi]
pub(crate) async fn sandbox_snapshot(data_dir: String, recheck: bool) -> Result<String> {
    let lease = Lease::acquire(data_dir).await?;
    let runtime = lease.tools();
    let (lease, settings) = blocking(move || { let settings = load(&lease)?; Ok((lease, settings)) }).await?;
    drop(lease);
    let statuses = match runtime.sandbox_statuses().filter(|_| !recheck) {
        Some(statuses) => statuses,
        None => {
            let statuses = probe(settings.clone()).await;
            runtime.set_sandbox_statuses(statuses.clone());
            statuses
        }
    };
    snapshot(&settings, &statuses)
}

#[napi]
pub(crate) async fn sandbox_save(data_dir: String, edit: String) -> Result<String> {
    if edit.len() > 64 * 1024 { return Err(Error::new(Status::InvalidArg, "Sandbox settings are too large")); }
    let edit: Edit = serde_json::from_str(&edit).map_err(|e| Error::new(Status::InvalidArg, format!("Invalid sandbox settings: {e}")))?;
    let lease = Lease::acquire(data_dir).await?;
    let runtime = lease.tools();
    let settings = blocking(move || {
        let mut saved = None;
        crate::preferences::edit_app_config(lease.data_dir(), |config| {
            apply(config.sandbox.clone(), edit).map(|settings| {
                config.sandbox = settings.clone();
                saved = Some(settings);
            })
        })?.map_err(|message| Error::new(Status::InvalidArg, message))?;
        Ok(saved.expect("saved settings"))
    }).await?;
    let statuses = probe(settings.clone()).await;
    runtime.set_sandbox_statuses(statuses.clone());
    snapshot(&settings, &statuses)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edit(image: &str, hosts: &[&str]) -> Edit {
        Edit { docker_image: image.into(), docker_network: true, ssh_hosts: hosts.iter().map(|host| (*host).to_owned()).collect() }
    }

    #[test]
    fn an_empty_image_restores_the_default_and_keeps_vm_paths() {
        let stored = SandboxSettings { docker_image: "alpine".into(), vm_disk: Some("/disk.img".into()), ..SandboxSettings::default() };
        let saved = apply(stored, edit("  ", &["build"])).unwrap();
        assert_eq!(saved.docker_image, SandboxSettings::default().docker_image);
        assert_eq!(saved.vm_disk.as_deref(), Some(std::path::Path::new("/disk.img")));
        assert!(saved.docker_network);
        assert_eq!(saved.ssh_hosts, ["build"]);
    }

    #[test]
    fn options_and_spaces_are_refused() {
        assert!(apply(SandboxSettings::default(), edit("--privileged", &[])).is_err());
        assert!(apply(SandboxSettings::default(), edit("debian stable", &[])).is_err());
        assert!(apply(SandboxSettings::default(), edit("debian", &["-oProxyCommand=x"])).is_err());
        assert!(apply(SandboxSettings::default(), edit("debian", &[""])).is_err());
    }
}
