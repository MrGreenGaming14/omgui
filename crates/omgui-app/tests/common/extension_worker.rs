pub async fn start(app: &super::Application, lead: &str) -> String {
    struct Worker;
    impl omgui_ext_api::ExtensionHandle for Worker {
        fn dispatch(&mut self, call: omgui_ext_api::ExtensionCall, host: &mut dyn omgui_ext_api::Host) -> omgui_ext_api::RpcResult {
            use omgui_ext_api::{ExtensionCall, HostCall};
            match call {
                ExtensionCall::Initialize { protocol, .. } => Ok(serde_json::json!({"protocol":protocol})),
                ExtensionCall::Action { payload, .. } => {
                    let session = payload.as_str().unwrap().to_owned();
                    host.call(HostCall::Policy { session:session.clone(), access:"full".into(), paused: Vec::new() })?;
                    host.call(HostCall::Spawn(omgui_ext_api::Spawn {
                        session: session.clone(), native: false, by:"fixture".into(),
                        board_join: Some(omgui_ext_api::BoardJoin { root:session, label:"worker".into() }),
                        args:serde_json::json!({"task":"Inspect references.","harness":"omp","access":"full"}),
                    }))
                }
                _ => Ok(serde_json::Value::Null),
            }
        }
    }
    let manifest = serde_json::from_value(serde_json::json!({
        "manifest":1,"id":"fixture","title":"Fixture","version":"1","trust":"bundled","enabledByDefault":true,
        "permissions":["sessions.spawn"],"entry":{"runtime":"native","main":"fixture"},
        "contributes":{"tiles":[{"id":"fixture","title":"Fixture","icon":"folder","lifecycle":"pause","view":{"kind":"builtin","entry":"fixture"}}]}
    })).unwrap();
    let transport = omgui_ext_api::InProcess::new(Box::new(Worker)).unwrap();
    app.install_extension(manifest, omgui_ext_api::Trust::Bundled, "test", None, Box::new(transport)).unwrap();
    let launch = app.extension_action("fixture", "fixture".into(), "start".into(), serde_json::json!(lead), false).unwrap();
    let worker = launch["session"].as_str().unwrap().to_owned();
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while app.binding(&worker).is_none() { tokio::time::sleep(std::time::Duration::from_millis(10)).await; }
    }).await.expect("trusted Full extension worker did not bind");
    worker
}
