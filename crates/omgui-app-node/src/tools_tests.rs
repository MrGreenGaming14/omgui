use super::*;
use omgui_trust::{GrantId, PublicKey, Scope};

#[test]
fn transports_hide_arguments_and_credentials() {
    let stdio = McpTransport::Stdio { command: "/usr/bin/npx".into(), args: vec!["--token".into(), "secret".into()], env: BTreeMap::from([("KEY".into(), "secret".into())]) };
    assert_eq!(transport_label(&stdio), "npx");
    let http = McpTransport::Http { url: "https://user:pass@mcp.example.com/v1/mcp?token=secret#x".into(), headers: BTreeMap::new() };
    assert_eq!(transport_label(&http), "https://mcp.example.com/v1/mcp");
    let bare = McpTransport::Http { url: "http://localhost:8080".into(), headers: BTreeMap::new() };
    assert_eq!(transport_label(&bare), "http://localhost:8080");
}

fn host_form(alias: &str, hostname: &str, user: &str, port: &str) -> HostForm {
    HostForm { alias: alias.into(), hostname: hostname.into(), user: user.into(), port: port.into() }
}

#[test]
fn new_hosts_start_read_only_and_reject_bad_fields() {
    let (alias, host) = host_entry(&host_form(" build ", "build.internal", "", "2222"), &BTreeMap::new()).unwrap();
    assert_eq!(alias, "build");
    assert_eq!((host.port, host.read_only, host.commands, host.auto_approve), (Some(2222), true, false, false));
    let existing = BTreeMap::from([("build".to_owned(), host)]);
    let errors = host_entry(&host_form("build", "", "a b", "0"), &existing).unwrap_err();
    assert_eq!(errors["alias"], "a host with this alias already exists");
    assert_eq!(errors["hostname"], EMPTY);
    assert_eq!(errors["user"], WHITESPACE);
    assert_eq!(errors["port"], BAD_PORT);
    assert!(host_entry(&host_form("x", "-oProxyCommand=evil", "", ""), &BTreeMap::new()).unwrap_err().contains_key("hostname"));
}

#[test]
fn remote_host_edits_only_persist_absolute_paths_without_parent_segments() {
    let dir = tempfile::tempdir().unwrap();
    let (alias, mut host) = host_entry(&host_form("build", "build.internal", "", ""), &BTreeMap::new()).unwrap();
    host.allowed_paths = vec!["/srv".into()];
    check_paths(&host.allowed_paths).unwrap();
    crate::preferences::edit_app_config(dir.path(), |config| {
        config.remote_hosts.insert(alias.clone(), host);
    }).unwrap();
    for path in ["srv", "~/work", "/srv/../foo"] {
        let paths = vec![path.to_owned()];
        check_paths(&paths).unwrap();
        let error = crate::preferences::edit_app_config(dir.path(), |config| {
            config.remote_hosts.get_mut(&alias).unwrap().allowed_paths = paths;
        }).unwrap_err();
        assert!(error.reason.contains("remote_hosts.build.allowed_paths"), "{error}");
        assert_eq!(load_config(dir.path()).unwrap().remote_hosts[&alias].allowed_paths, ["/srv"]);
    }
}

#[test]
fn allowed_path_requests_are_bounded_clean_and_unique() {
    let paths: Vec<_> = (0..=MAX_PATHS).map(|i| format!("/srv/{i}")).collect();
    assert!(check_paths(&paths[..MAX_PATHS]).is_ok());
    assert!(check_paths(&paths).is_err());
    assert!(check_paths(&["/".repeat(1025)]).is_err());
    for path in ["", " /srv", "/srv ", "/srv\nwork"] {
        assert!(check_paths(&[path.into()]).is_err());
    }
    assert_eq!(check_paths(&["/srv".into(), "/srv".into()]), Err("path is already allowed"));
}

#[test]
fn reserved_and_duplicate_server_names_are_refused() {
    let form = |name: &str| ServerForm { name: name.into(), http: false, command: "npx server".into(), url: String::new() };
    let existing = [ServerSpec { name: "git".into(), enabled: true, transport: omgui_mcp::parse_command("git-mcp").unwrap() }];
    for name in ["git", "remote", "omp"] {
        assert_eq!(server_spec(&form(name), &existing).unwrap_err()["name"], "a server with this name already exists");
    }
    let spec = server_spec(&form("files"), &existing).unwrap();
    assert!(matches!(spec.transport, McpTransport::Stdio { ref command, .. } if command == "npx"));
    let http = ServerForm { name: "web".into(), http: true, command: String::new(), url: "ftp://host".into() };
    assert!(server_spec(&http, &existing).unwrap_err().contains_key("url"));
}

#[test]
fn toggles_record_disabled_tools_per_project() {
    let mut config = Config::default();
    let ids = |pairs: &[(&str, &str)]| pairs.iter().map(|(server, tool)| ToolId { server: (*server).into(), tool: (*tool).into() }).collect();
    set_tools(&mut config, "web".into(), ids(&[("", "bash"), ("git", "push")]), false);
    let settings = config.project_tools("web");
    assert!(settings.disabled_tools.contains("bash"));
    assert!(!settings.mcp_tool_enabled("git", "push"));
    set_tools(&mut config, "web".into(), ids(&[("git", "push")]), true);
    assert!(config.project_tools("web").disabled_mcp_tools.is_empty());
    assert!(config.project_tools("").disabled_tools.is_empty());
}

fn record(holder: u8, scopes: Vec<Scope>, until_ms: Option<i64>, revoked_ms: Option<i64>) -> IssuedRecord {
    IssuedRecord {
        id: GrantId(format!("g{holder}")), holder: PublicKey([holder; 32]), scopes: Some(scopes), ttl_ms: 0, reshare: false,
        until_ms, parent: None, created_ms: 0, revoked_ms,
    }
}

fn server(name: &str, tools: &[&str]) -> ServerRow {
    ServerRow {
        name: name.into(), transport: String::new(), status: "running", error: None, hosted: false, surface: false, note: None,
        tools: tools.iter().map(|tool| ToolRow { name: (*tool).into(), description: String::new(), enabled: true, details: Vec::new() }).collect(),
    }
}

#[test]
fn host_cards_show_only_host_key_questions_and_offer_only_trust_or_reject() {
    use omgui_remote::{Action, ApprovalRequest, HostKeyChange, HostKeyPrompt};

    let host = PromptView {
        id: 7,
        prompt: Prompt::HostKey(HostKeyPrompt {
            host: "build".into(), hostname: "build.internal".into(), port: 2222,
            key_type: "ssh-ed25519".into(), fingerprint: "SHA256:\u{202e}abc".into(), change: HostKeyChange::New,
        }),
    };
    let approval = PromptView {
        id: 8,
        prompt: Prompt::Approval(ApprovalRequest {
            session_id: "s".into(), host: "build".into(), action: Action::Command, target: "ls".into(), detail: String::new(),
        }),
    };
    let cards = host_prompt_cards(vec![host, approval]);
    assert_eq!(cards.len(), 1, "a tool approval must stay in its session's decision card");
    let card = &cards[0];
    assert_eq!(card.id, 7);
    assert_eq!(card.title, "Trust the host key of build?");
    assert_eq!(card.options, ["Trust", "Reject"]);
    assert!(card.body.contains("[build.internal]:2222"));
    assert!(card.body.contains("SHA256:abc"));
    assert!(!card.body.contains('\u{202e}'), "a bidi override must not reach the card");
    assert!(card.body.contains("No key is on file"));
}

#[test]
fn peers_see_only_tools_their_live_grants_cover() {
    let drive = Scope::new(Resource::Session { id: "s".into() }, [Right::Drive]).unwrap();
    let read_build = Scope::new(Resource::Ssh { host: "build".into() }, [Right::Read]).unwrap();
    let issued = [
        record(1, vec![drive.clone(), read_build], None, None),
        record(2, vec![drive.clone()], Some(5), None),
        record(3, vec![drive], None, Some(1)),
    ];
    let servers = [server(omgui_remote::SERVER_NAME, &[omgui_remote::REMOTE_BASH, omgui_remote::REMOTE_FILE]), server("git", &["status"])];
    let hosts = BTreeMap::from([("build".to_owned(), RemoteHost {
        host: "build".into(), user: None, port: None, proxy_jump: None, allowed_paths: Vec::new(), read_only: true, commands: false, auto_approve: false,
    })]);
    let peers = peers(&issued, &servers, &hosts, 10);
    assert_eq!(peers.len(), 1, "expired and revoked grants don't count");
    assert!(peers[0].builtin);
    assert_eq!(peers[0].name, PublicKey([1; 32]).fmt_short());
    assert_eq!(peers[0].tools, [
        (omgui_remote::SERVER_NAME.to_owned(), omgui_remote::REMOTE_FILE.to_owned()),
        ("git".to_owned(), "status".to_owned()),
    ]);
}
