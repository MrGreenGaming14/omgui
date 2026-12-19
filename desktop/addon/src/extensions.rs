use std::{fs, io, path::{Path, PathBuf}};
use napi::{Error, Result};
use napi_derive::napi;
use omgui_app::extensions::Approval;
use omgui_ext_api::{Capability, Manifest, Runtime, Trust, ViewKind, valid_id};
use omgui_fs::{confined, write_atomic_checked};
use omgui_napi::{blocking, config_edit};
use omgui_settings::app::ConfigStore;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use crate::runtime::Lease;

type StoreResult<T> = std::result::Result<T, String>;

fn record(data: &Path, id: &str) -> StoreResult<PathBuf> {
    if !valid_id(id) { return Err("Invalid extension id".into()); }
    confined(data, &Path::new("extension-grants").join(id)).map_err(|e| e.to_string())
}

fn fingerprint(manifest: &Manifest, revision: &str) -> StoreResult<Vec<u8>> {
    if revision.is_empty() || manifest.version.is_empty() || manifest.manifest != 1 {
        return Err("Missing extension identity".into());
    }
    let bytes = serde_json::to_vec(&(manifest, revision)).map_err(|e| e.to_string())?;
    Ok(Sha256::digest(bytes).to_vec())
}

pub(crate) fn approval(data: &Path, manifest: &Manifest, revision: &str) -> StoreResult<Option<Approval>> {
    let path = record(data, &manifest.id)?;
    let expected = fingerprint(manifest, revision)?;
    match fs::read(path) {
        Ok(bytes) if bytes == expected => Ok(Some(Approval {
            id: manifest.id.clone(), version: manifest.version.clone(), revision: revision.into(),
            grants: manifest.permissions.clone(),
        })),
        Ok(_) => Ok(None),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}

fn save_approval(data: &Path, manifest: &Manifest, revision: &str, approve: bool) -> StoreResult<()> {
    let path = record(data, &manifest.id)?;
    if !approve {
        return match fs::remove_file(path) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e.to_string()),
            _ => Ok(()),
        };
    }
    write_atomic_checked(&path, &fingerprint(manifest, revision)?, Some(0o600), || {
        record(data, &manifest.id).map(drop).map_err(io::Error::other)
    }).map_err(|e| e.to_string())
}

#[derive(Serialize)]
struct State<'a> {
    manifest: &'a Manifest,
    revision: &'a str,
    enabled: bool,
    approved: bool,
    granted: Vec<Capability>,
}

fn state<'a>(data: &Path, manifest: &'a Manifest, revision: &'a str, configured: Option<bool>) -> StoreResult<State<'a>> {
    let approved = manifest.trust == Trust::Bundled || approval(data, manifest, revision)?.is_some();
    let mut granted = vec![Capability::Ui];
    for &cap in &manifest.permissions {
        if (approved || (manifest.trust == Trust::Imported && cap == Capability::StorageExtension)) && !granted.contains(&cap) {
            granted.push(cap);
        }
    }
    let enabled = configured.unwrap_or(manifest.enabled_by_default)
        && (manifest.trust != Trust::Local || manifest.permissions.iter().all(|cap| granted.contains(cap)));
    Ok(State { manifest, revision, enabled, approved, granted })
}

pub(crate) fn enabled(data: &Path, manifest: &Manifest, revision: &str) -> StoreResult<bool> {
    let config = ConfigStore::in_dir(data).load().map_err(|e| e.to_string())?;
    Ok(state(data, manifest, revision, config.extensions.get(&manifest.id).and_then(|item| item.enabled))?.enabled)
}

fn encode(value: impl Serialize) -> Result<String> {
    serde_json::to_string(&value).map_err(|e| Error::from_reason(e.to_string()))
}

#[napi]
pub(crate) async fn extension_list(data_dir: String, ids: Vec<String>) -> Result<String> {
    let lease = Lease::acquire(data_dir).await?;
    let app = lease.load_application().await?.clone();
    blocking(move || {
        let manifests = ids.iter().map(|id| app.extension_manifest(id).map_err(Error::from_reason)).collect::<Result<Vec<_>>>()?;
        let config = app.config().load().map_err(|e| Error::from_reason(e.to_string()))?;
        let states = manifests.iter().map(|m| {
            if !matches!(m.trust, Trust::Bundled | Trust::Trusted) { return Err(Error::from_reason("Expected installed extension")); }
            state(lease.data_dir(), m, &m.version, config.extensions.get(&m.id).and_then(|item| item.enabled)).map_err(Error::from_reason)
        }).collect::<Result<Vec<_>>>()?;
        encode(states)
    }).await
}

#[napi]
pub(crate) async fn extension_set_enabled(data_dir: String, id: String, enabled: bool) -> Result<()> {
    let lease = Lease::acquire(data_dir).await?;
    let app = lease.load_application().await?.clone();
    blocking(move || {
        let _edit = config_edit();
        let mut config = app.config().load().map_err(|e| Error::from_reason(e.to_string()))?;
        let settings = config.extensions.remove(&id).unwrap_or_default().settings;
        app.configure_extension(&id, enabled, Value::Object(settings)).map_err(Error::from_reason)
    }).await
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
enum Change { Get, Enable, Disable, Approve, Revoke }

#[napi]
pub(crate) async fn extension_grant(data_dir: String, descriptor: String, revision: String, change: String) -> Result<String> {
    let lease = Lease::acquire(data_dir).await?;
    let m: Manifest = serde_json::from_str(&descriptor).map_err(|e| Error::from_reason(e.to_string()))?;
    if m.trust == Trust::Bundled || m.entry.runtime != Runtime::Js || !valid_id(&m.id) {
        return Err(Error::from_reason("Invalid dynamic extension"));
    }
    let change = Change::deserialize(Value::String(change)).map_err(|e| Error::from_reason(e.to_string()))?;
    blocking(move || {
        let data = lease.data_dir();
        let _edit = config_edit();
        let store = ConfigStore::in_dir(data);
        let before = store.load().map_err(|e| Error::from_reason(e.to_string()))?;
        let configured = before.extensions.get(&m.id).and_then(|item| item.enabled);
        let current = state(data, &m, &revision, configured).map_err(Error::from_reason)?;
        let next = match change {
            Change::Get => return encode(current),
            Change::Approve => {
                save_approval(data, &m, &revision, true).map_err(Error::from_reason)?;
                Some(true)
            }
            Change::Revoke => {
                save_approval(data, &m, &revision, false).map_err(Error::from_reason)?;
                if m.trust == Trust::Local { Some(false) } else { configured }
            }
            Change::Enable => {
                if m.trust == Trust::Local && !m.permissions.iter().all(|cap| current.granted.contains(cap)) {
                    return Err(Error::from_reason("Approval required"));
                }
                Some(true)
            }
            Change::Disable => Some(false),
        };
        if next != configured {
            store.edit(|config| config.extensions.entry(m.id.clone()).or_default().enabled = next)
                .map_err(|e| Error::from_reason(e.to_string()))?;
        }
        encode(state(data, &m, &revision, next).map_err(Error::from_reason)?)
    }).await
}

#[napi]
pub(crate) async fn extension_frame_source(root: String, id: String, entry: String) -> Result<String> {
    blocking(move || {
        if !valid_id(&id) { return Err(Error::from_reason("Invalid extension id")); }
        let path = confined(Path::new(&root), &Path::new(&id).join(entry)).map_err(|e| Error::from_reason(e.to_string()))?;
        fs::read_to_string(path).map_err(|e| Error::from_reason(e.to_string()))
    }).await
}

#[napi]
pub(crate) async fn extension_frame_action(data_dir: String, id: String, tile: String, action: String, payload: String) -> Result<String> {
    let lease = Lease::acquire(data_dir).await?;
    let app = lease.load_application().await?.clone();
    blocking(move || {
        let m = app.extension_manifest(&id).map_err(Error::from_reason)?;
        if !matches!(m.trust, Trust::Bundled | Trust::Trusted)
            || !m.contributes.tiles.iter().any(|t| t.id == tile && t.view.kind == ViewKind::Frame)
            || !m.contributes.gated_actions.iter().any(|gate| gate.action == action && gate.tiles.contains(&tile)) {
            return Err(Error::from_reason("Undeclared frame action"));
        }
        let value = serde_json::from_str(&payload).map_err(|e| Error::from_reason(e.to_string()))?;
        encode(app.extension_action(&id, tile, action, value, true).map_err(Error::from_reason)?)
    }).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use omgui_napi::test_host::{response, with_workspace};

    #[tokio::test]
    async fn bundled_enablement_is_persisted_and_builtin_tiles_cannot_receive_frame_actions() {
        with_workspace(async |dir| {
            crate::runtime::test_host::install_local(dir, &omgui_trust::NodeIdentity::generate().unwrap()).await;
            let list = async || response(extension_list(dir.into(), vec!["jam".into()]).await);
            assert_eq!(list().await[0]["enabled"], true);
            let denied = extension_frame_action(dir.into(), "jam".into(), "jam".into(), "jamLibrary".into(), "{}".into()).await.unwrap_err();
            assert!(denied.reason.contains("Undeclared frame action"));
            extension_set_enabled(dir.into(), "jam".into(), false).await.unwrap();
            assert_eq!(list().await[0]["enabled"], false);
            extension_set_enabled(dir.into(), "jam".into(), true).await.unwrap();
            assert_eq!(list().await[0]["enabled"], true);
        }).await;
    }

    #[tokio::test]
    async fn enabling_a_local_extension_requires_consent_and_preserves_other_settings() {
        with_workspace(async |dir| {
            let manifest = json!({"manifest":1,"id":"writer","title":"Writer","version":"1","enabledByDefault":false,
                "permissions":["sessions.send"],"trust":"local","entry":{"runtime":"js","main":"writer.js"},"contributes":{}}).to_string();
            let config = ConfigStore::in_dir(Path::new(dir));
            config.edit(|config| {
                config.extensions.entry("writer".into()).or_default().settings.insert("limit".into(), json!(3));
            }).unwrap();
            let edit = |change: &str| extension_grant(dir.into(), manifest.clone(), "source-a".into(), change.into());
            assert!(edit("enable").await.is_err());
            assert_eq!(response(edit("approve").await)["enabled"], true);
            assert_eq!(response(edit("disable").await)["enabled"], false);
            assert_eq!(response(edit("enable").await)["granted"], json!(["ui", "sessions.send"]));
            assert_eq!(response(edit("get").await)["enabled"], true);
            assert_eq!(response(edit("revoke").await)["enabled"], false);
            assert!(edit("enable").await.is_err());
            assert_eq!(config.load().unwrap().extensions["writer"].settings["limit"], 3);
        }).await;
    }

    #[tokio::test]
    async fn frame_entry_cannot_escape_its_extension() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("sketch");
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("sketch.js"), "draw()").unwrap();
        let read = |entry: &str| extension_frame_source(tmp.path().to_str().unwrap().into(), "sketch".into(), entry.into());
        assert_eq!(read("sketch.js").await.unwrap(), "draw()");
        assert!(read("../sketch/sketch.js").await.is_err());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&dir, dir.join("link")).unwrap();
            assert!(read("link/sketch.js").await.is_err());
        }
    }

    #[test]
    fn approval_tracks_provenance_source_version_and_permissions() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path();
        let mut m: Manifest = serde_json::from_value(json!({"manifest":1,"id":"counter","title":"Counter","version":"1",
            "enabledByDefault":true,"permissions":["storage.extension","sessions.read"],"trust":"local",
            "entry":{"runtime":"js","main":"counter.js"},"contributes":{}})).unwrap();
        assert!(!enabled(data, &m, "A").unwrap());
        save_approval(data, &m, "A", true).unwrap();
        assert!(enabled(data, &m, "A").unwrap());
        assert!(!enabled(data, &m, "B").unwrap());
        m.version = "2".into();
        assert!(!enabled(data, &m, "A").unwrap());
        m.version = "1".into();
        m.permissions.push(Capability::ExecGated);
        assert!(!enabled(data, &m, "A").unwrap());
        m.permissions.pop();
        m.trust = Trust::Imported;
        let minimal = vec![Capability::Ui, Capability::StorageExtension];
        assert_eq!(state(data, &m, "A", None).unwrap().granted, minimal);
        save_approval(data, &m, "A", true).unwrap();
        assert!(state(data, &m, "A", None).unwrap().granted.contains(&Capability::SessionsRead));
        save_approval(data, &m, "A", false).unwrap();
        assert_eq!(state(data, &m, "A", None).unwrap().granted, minimal);
    }
}
