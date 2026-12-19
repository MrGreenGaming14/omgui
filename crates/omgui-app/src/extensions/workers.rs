use super::*;

impl Application {
    /// Quiesce the old transport before activating a new revision. Command and
    /// tool lookups enumerate registry entries, so removing the entry retires
    /// its names too. A failed restart must not leave old grants live.
    pub fn replace_extension(&self, manifest: Manifest, origin: Trust, revision: &str,
        approval: Option<&Approval>, transport: Box<dyn Transport>) -> Result<(), String> {
        if manifest.trust != origin { return Err("extension provenance mismatch".into()); }
        self.remove_extension(&manifest.id, Some(origin))?;
        self.install_extension(manifest, origin, revision, approval, transport)
    }

    pub fn uninstall_extension(&self, id: &str) -> Result<(), String> {
        self.remove_extension(id, None)
    }

    fn remove_extension(&self, id: &str, origin: Option<Trust>) -> Result<(), String> {
        self.try_orchestration(|runtime| {
            let entries = &mut runtime.state.interop.extensions.entries;
            let Some(index) = entries.iter().position(|entry| entry.manifest.id == id) else { return Ok(()); };
            if origin.is_some_and(|trust| trust != entries[index].manifest.trust) {
                return Err("cannot replace an extension from another origin".into());
            }
            let entry = entries.remove(index);
            entry.deactivate(runtime)
        })?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use omgui_bus_api::NodeKey;
    use omgui_ext_api::{ExtensionHandle, InProcess};
    use serde_json::json;

    struct Observer(Arc<AtomicBool>);
    impl ExtensionHandle for Observer {
        fn dispatch(&mut self, call: ExtensionCall, _: &mut dyn Host) -> RpcResult {
            match call {
                ExtensionCall::Initialize { protocol, .. } => Ok(json!({"protocol":protocol})),
                ExtensionCall::Activate {} => { self.0.store(true, Ordering::Release); Ok(Value::Null) }
                ExtensionCall::Deactivate {} => { self.0.store(false, Ordering::Release); Ok(Value::Null) }
                _ => Err("unexpected request".into()),
            }
        }
    }

    #[test]
    fn replacement_retires_old_grants_and_uninstall_releases_names() {
        let dir = tempfile::tempdir().unwrap();
        let app = Application::open_local(dir.path().into(), NodeKey([1; 32]), "local".into()).unwrap();
        let item = |owner: &str| serde_json::from_value::<Manifest>(json!({
            "manifest":1,"id":owner,"title":"Watch","version":"1","enabledByDefault":true,"trust":"imported",
            "entry":{"runtime":"js","main":"watch.ts"},"permissions":["sessions.read"],
            "contributes":{"gatedActions":[{"action":"watch.refresh","tiles":[],"surfaces":[]}]}
        })).unwrap();
        let transport = |flag| Box::new(InProcess::new(Box::new(Observer(flag))).unwrap()) as Box<dyn Transport>;
        let grant = Approval { id: "watch".into(), version: "1".into(), revision: "1".into(), grants: vec![Capability::SessionsRead] };
        let first = Arc::new(AtomicBool::new(false));
        app.replace_extension(item("watch"), Trust::Imported, "1", Some(&grant), transport(first.clone())).unwrap();
        let list = || app.extension_rpc("watch", json!({"jsonrpc":"2.0","id":1,"method":"sessions.list","params":{}})).unwrap();
        assert!(list()["result"].is_array());
        app.replace_extension(item("watch"), Trust::Imported, "2", Some(&grant), transport(Arc::default())).unwrap();
        assert!(!first.load(Ordering::Acquire));
        assert!(list().get("error").is_some());
        assert!(app.replace_extension(item("other"), Trust::Imported, "1", None, transport(Arc::default())).is_err());
        app.uninstall_extension("watch").unwrap();
        app.replace_extension(item("other"), Trust::Imported, "1", None, transport(Arc::default())).unwrap();
        assert!(app.extension_manifest("watch").is_err());
    }
}
