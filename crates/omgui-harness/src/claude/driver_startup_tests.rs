use super::*;
use omgui_contracts_account::McpServerSpec;
use omgui_core::{DomWriter, MemorySink};

#[tokio::test]
async fn boot_and_mcp_timeouts_distinguish_stages_and_retry_only_registration() {
    for (kind, attempts, message) in [
        ("boot-timeout", 1, Some("did not start within five minutes")),
        ("mcp-timeout", 2, None),
        ("mcp-repeat", 2, Some("MCP registration within 90 seconds")),
        ("mcp-legacy", 2, None),
    ] {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("fixture");
        omgui_util::exec::write_executable(&path, include_str!("../../fixtures/claude/fake-cli.sh")).unwrap();
        let adapter = ClaudeAdapter {
            executable: path,
            boot_limit: Duration::from_millis(500),
            mcp_limit: Duration::from_millis(300),
        };
        let path = |name| directory.path().join(name);
        let env = [
            ("ARGS_FILE", path("argv").display().to_string()),
            ("LOG_FILE", path("requests").display().to_string()),
            ("STARTUP_ATTEMPTS", path("attempts").display().to_string()),
            ("STARTUP_KIND", kind.to_owned()),
        ].into_iter().map(|(k, v)| (k.to_owned(), v)).collect();
        let config = SessionConfig {
            session_id: "startup-fixture".into(),
            node: "fixture-node".into(),
            cwd: directory.path().into(),
            env,
            mcp_servers: vec![McpServerSpec {
                name: "fixture-mcp".into(),
                transport: McpTransport::Http { url: "http://127.0.0.1:9/mcp".into(), headers: Default::default() },
            }],
            ..SessionConfig::default()
        };
        const CURSOR: &str = "11111111-2222-4333-8444-555555555555";
        let sink = Arc::new(MemorySink::new());
        Mapper::create(sink.clone(), &config).unwrap();
        let root = sink.dom().root().unwrap().id;
        let writer = DomWriter::new(&*sink);
        writer.set(root, attr::NATIVE_ID, "native-fixture").unwrap();
        writer.set(root, RESUME_AT_ATTR, CURSOR).unwrap();
        let dom = sink.dom();
        let mapper = Mapper::attach(sink.clone(), &dom).unwrap();
        let result = adapter.launch(config, mapper, &resume_args(&dom, false, None).unwrap()).await;
        if let Some(message) = message {
            let error = result.err().expect("startup should time out");
            assert_eq!(error.code, Errc::Timeout);
            assert!(error.msg.contains(message), "{error}");
        } else {
            result.expect("MCP retry should succeed").shutdown().await.unwrap();
        }
        let launches = std::fs::read_to_string(path("attempts")).unwrap();
        let launches: Vec<_> = launches.lines().collect();
        assert_eq!(launches.len(), attempts, "{kind}");
        assert!(launches[0].contains("--resume=native-fixture"));
        let cutoff = format!("--resume-session-at={CURSOR}");
        assert!(launches[0].contains(&cutoff));
        let stored = sink.dom();
        let root = stored.root().unwrap();
        if kind == "mcp-legacy" {
            assert!(launches[1].contains("--resume=native-fixture"));
            assert!(launches[1].contains(&cutoff));
            assert!(launches[1].contains("--mcp-config") && launches[1].contains("fixture-mcp"));
            assert_eq!(root.str_attr(RESUME_AT_ATTR), Some(CURSOR));
        } else {
            assert!(launches.iter().skip(1).all(|argv| !argv.contains("--resume=") && !argv.contains(&cutoff)));
        }
        if kind == "mcp-timeout" {
            assert_eq!(root.str_attr(attr::NATIVE_ID), Some("fresh-after-timeout"));
            assert_eq!(resume_cursor(&stored), None);
        }
    }
}

#[tokio::test]
async fn reopening_a_confirmed_rewind_keeps_its_native_lineage_on_mcp_timeout() {
    const NATIVE_ID: &str = "99999999-2222-4333-8444-555555555555";
    const CURSOR: &str = "11111111-2222-4333-8444-555555555555";
    for (attribute, value) in [(RESUME_AT_ATTR, CURSOR), (REWIND_RESET_ATTR, "true")] {
        let directory = tempfile::tempdir().unwrap();
        let path = |name| directory.path().join(name);
        let executable = path("fixture");
        omgui_util::exec::write_executable(&executable, include_str!("../../fixtures/claude/fake-cli.sh")).unwrap();
        let adapter = ClaudeAdapter {
            executable,
            boot_limit: Duration::from_millis(500),
            mcp_limit: Duration::from_millis(300),
        };
        let config = SessionConfig {
            session_id: "rewind-reopen-fixture".into(),
            node: "fixture-node".into(),
            cwd: directory.path().into(),
            env: [
                ("ARGS_FILE", path("argv").display().to_string()),
                ("LOG_FILE", path("requests").display().to_string()),
                ("STARTUP_ATTEMPTS", path("attempts").display().to_string()),
                ("STARTUP_KIND", "mcp-timeout".to_owned()),
            ].into_iter().map(|(key, value)| (key.to_owned(), value)).collect(),
            mcp_servers: vec![McpServerSpec {
                name: "fixture-mcp".into(),
                transport: McpTransport::Http { url: "http://127.0.0.1:9/mcp".into(), headers: Default::default() },
            }],
            ..SessionConfig::default()
        };
        let sink = Arc::new(MemorySink::new());
        Mapper::create(sink.clone(), &config).unwrap();
        let root = sink.dom().root().unwrap().id;
        let writer = DomWriter::new(&*sink);
        writer.set(root, attr::NATIVE_ID, NATIVE_ID).unwrap();
        writer.set(root, attribute, value).unwrap();

        let error = adapter.resume(config, &sink.dom(), sink.clone()).await.err().expect("a rewind must not launch a fresh conversation");
        assert_eq!(error.code, Errc::Timeout);
        assert!(error.msg.contains("MCP registration"), "{error}");
        let launches = std::fs::read_to_string(path("attempts")).unwrap();
        assert_eq!(launches.lines().count(), 1);
        assert!(launches.contains(&format!("--resume={NATIVE_ID}")));
        assert_eq!(launches.contains(&format!("--resume-session-at={CURSOR}")), attribute == RESUME_AT_ATTR);
        let stored = sink.dom();
        let root = stored.root().unwrap();
        assert_eq!(root.str_attr(attr::NATIVE_ID), Some(NATIVE_ID));
        assert_eq!(root.str_attr(attribute), Some(value));
    }
}
