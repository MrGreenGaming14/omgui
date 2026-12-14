mod support;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use omgui_contracts_account::McpTransport;
use omgui_contracts_base::tools::{CallCtx, ToolOutput, ToolSpec, call};
use omgui_mcp::{Manager, ServerSpec, Status, allow_all, to_output};
use omgui_settings::app::RemoteHost;
use omgui_remote::{Action, Approval, Audit, Host, OpenSshCli, Outcome, PromptQueue, REMOTE_BASH, REMOTE_FILE, RemoteHttp, RemoteService, RemoteServiceConfig, import_aliases, load, tools};
use serde_json::{Value, json};
use support::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn bash(host: &str, command: &str) -> Value {
    json!({"host": host, "command": command})
}

fn file(host: &str, op: &str, path: &str, extra: Value) -> Value {
    let mut args = json!({"host": host, "op": op, "path": path});
    args.as_object_mut().unwrap().extend(extra.as_object().cloned().unwrap_or_default());
    args
}

fn open() -> RemoteHost {
    limits(&["/"], false, true, true)
}

#[tokio::test]
async fn limits_refuse_before_connecting_and_every_refusal_is_audited() {
    let tripwire = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = tripwire.local_addr().unwrap().port();
    let dir = tempfile::tempdir().unwrap();
    let config = RemoteServiceConfig { known_hosts: Vec::new(), known_hosts_write: dir.path().join("known_hosts"), agent: None };
    let service = Arc::new(RemoteService::new(Audit::memory(), Arc::new(PromptQueue::new()), config));
    let limits = [
        ("ro", RemoteHost { read_only: true, ..open() }),
        ("nocmd", RemoteHost { commands: false, ..open() }),
        ("srv", RemoteHost { allowed_paths: vec!["/srv".into(), "rel".into()], ..open() }),
        ("none", limits(&[], false, true, true)),
    ];
    service.hosts().replace_all(limits.map(|(name, entry)| Host { name: name.into(), target: endpoint(port), jumps: Vec::new(), entry }));
    let tools = tools(service.clone());
    let (refused, invalid) = (Outcome::Refused, Outcome::Error);
    let cases = [
        (REMOTE_FILE, file("ro", "write", "/srv/x", json!({"content": "x"})), ("ro", Action::Write, "/srv/x", refused)),
        (REMOTE_BASH, bash("ro", "echo"), ("ro", Action::Command, "echo", refused)),
        (REMOTE_BASH, bash("nocmd", "echo"), ("nocmd", Action::Command, "echo", refused)),
        (REMOTE_BASH, bash("nope", "echo"), ("nope", Action::Command, "echo", refused)),
        (REMOTE_FILE, file("nope", "read", "/srv/x", json!({})), ("nope", Action::Read, "/srv/x", refused)),
        (REMOTE_FILE, file("srv", "read", "/srv/../etc/shadow", json!({})), ("srv", Action::Read, "/etc/shadow", refused)),
        (REMOTE_FILE, file("srv", "read", "/srvx/a", json!({})), ("srv", Action::Read, "/srvx/a", refused)),
        (REMOTE_FILE, file("srv", "read", "/rel/a", json!({})), ("srv", Action::Read, "/rel/a", refused)),
        (REMOTE_FILE, file("srv", "read", "srv/a", json!({})), ("srv", Action::Read, "srv/a", refused)),
        (REMOTE_BASH, json!({"host": "srv", "command": "pwd", "cwd": "/etc"}), ("srv", Action::Command, "cd '/etc' && pwd", refused)),
        (REMOTE_FILE, file("none", "list", "/srv", json!({})), ("none", Action::List, "/srv", refused)),
        (REMOTE_FILE, file("srv", "edit", "/srv/a", json!({"old": "", "new": "x"})), ("srv", Action::Edit, "/srv/a", invalid)),
    ];
    let expected = cases.each_ref().map(|(_, _, row)| ("s9", *row));
    for (tool, args, (host, action, target, outcome)) in cases {
        let ctx = CallCtx { session_id: "s9".into(), ..Default::default() };
        let result = tokio::select! {
            biased;
            connection = tripwire.accept() => panic!("unexpected SSH connection for {host} {action:?} {target}: {connection:?}"),
            result = call(&tools, ctx, tool, args) => result.unwrap(),
        };
        assert!(result.is_error, "{host} {action:?} {target}: {result:?}");
        if outcome == invalid {
            assert!(result.joined_text().contains("non-empty `old`"), "{result:?}");
        }
    }
    let rows = service.audit().query(None, expected.len() + 1).unwrap();
    let actual: Vec<_> = rows.iter().rev().map(|row| {
        (row.session_id.as_str(), (row.host.as_str(), row.action, row.target.as_str(), row.outcome))
    }).collect();
    assert_eq!(actual, expected);
}

#[tokio::test]
async fn new_host_keys_are_asked_once_and_changed_ones_refused() {
    let rig = Rig::new(open(), Some(""), true, Vec::new()).await;
    rig.call("s", REMOTE_BASH, bash("box", "echo 1")).await.unwrap();
    assert_eq!(std::fs::read_to_string(&rig.known_hosts).unwrap(), rig.server.known_line);
    rig.service.disconnect("box").await;
    rig.call("s", REMOTE_BASH, bash("box", "echo 2")).await.unwrap();
    assert_eq!((rig.server.seen("connect").len(), rig.asked().0), (2, vec![rig.server.port]));

    let rig = Rig::new(open(), None, false, Vec::new()).await;
    let known = format!("[127.0.0.1]:{} {}\n", rig.server.port, rig.agent);
    std::fs::write(&rig.known_hosts, &known).unwrap();
    let err = rig.call("s", REMOTE_BASH, bash("box", "echo pwned")).await.unwrap_err();
    assert!(err.contains("CHANGED"), "{err}");
    assert!(matches!(&rig.asked.lock().unwrap()[0], omgui_remote::Prompt::HostKey(p) if matches!(p.change, omgui_remote::HostKeyChange::Changed { .. })));
    assert!(rig.server.seen("exec").is_empty());
    assert_eq!((std::fs::read_to_string(&rig.known_hosts).unwrap(), rig.last().outcome), (known, Outcome::Error));
}

#[tokio::test]
async fn proxyjump_chains_resolve_with_ssh_g_and_tunnel_through_each_hop() {
    let rig = Rig::new(open(), None, true, Vec::new()).await;
    let inner = TestServer::start(&rig.agent, rig.dir.path().join("inner")).await;
    let target = TestServer::start(&rig.agent, rig.dir.path().join("target")).await;
    let (outer, mid, end) = (rig.server.port, inner.port, target.port);
    let config = rig.dir.path().join("ssh_config");
    let text = format!(
        "Host outer\n HostName 127.0.0.1\n Port {outer}\nHost inner\n HostName 127.0.0.1\n Port {mid}\n ProxyJump outer\n\
         Host target\n HostName 127.0.0.1\n Port {end}\n ProxyJump inner\nHost a\n ProxyJump b\nHost b\n ProxyJump a\nHost *\n User {USER}\n"
    );
    std::fs::write(&config, text).unwrap();
    let ssh = OpenSshCli::new(config);
    let mut entries = BTreeMap::new();
    assert_eq!(import_aliases(&mut entries, &ssh), ["outer", "inner", "target", "a", "b"]);
    assert!(entries["target"].read_only && !entries["target"].commands && import_aliases(&mut entries, &ssh).is_empty());
    let (hosts, failed) = load(&entries, &ssh);
    let failed: Vec<_> = failed.iter().map(|(name, e)| (name.as_str(), e.msg.contains("loops back"))).collect();
    assert_eq!(failed, [("a", true), ("b", true)]);
    let host = hosts.into_iter().find(|h| h.name == "target").unwrap();
    assert_eq!(host.hops().map(|e| (e.port, e.user.as_str())).collect::<Vec<_>>(), [(outer, USER), (mid, USER), (end, USER)]);
    rig.service.hosts().replace_all([Host { entry: open(), ..host }]);
    assert!(rig.call("s", REMOTE_BASH, bash("target", "echo through")).await.unwrap().contains(r#""stdout": "through\n""#));
    assert_eq!((rig.server.seen("forward"), rig.server.seen("exec")), (vec![mid.to_string()], Vec::<String>::new()));
    assert_eq!((inner.seen("forward"), target.seen("exec")), (vec![end.to_string()], vec!["echo through".to_owned()]));
    assert_eq!(rig.asked().0, [mid, end], "only the unknown hops are asked about");
}

#[tokio::test]
async fn symlinks_cannot_escape_the_allowed_paths() {
    let rig = Rig::new(RemoteHost { allowed_paths: vec!["/srv".into(), "/www".into()], ..open() }, None, false, Vec::new()).await;
    for (path, node) in [
        ("/etc", Node::Dir), ("/data", Node::Dir), ("/data/www", Node::Dir),
        ("/etc/shadow", Node::File("secret")), ("/data/ok.txt", Node::File("fine")), ("/data/www/real.html", Node::File("v1")),
        ("/srv/etc", Node::Link("/etc")), ("/srv/dangling", Node::Link("/etc/missing")), ("/srv/shadow", Node::Link("../etc/shadow")), ("/srv/data", Node::Link("/data")),
        ("/www", Node::Link("/data/www")), ("/data/www/index.html", Node::Link("real.html")),
    ] {
        rig.server.put(path, node);
    }
    let cases = [
        (REMOTE_FILE, file("box", "read", "/srv/shadow", json!({})), "/srv/shadow -> /etc/shadow"),
        (REMOTE_FILE, file("box", "write", "/srv/dangling", json!({"content": "escaped"})), "/srv/dangling"),
        (REMOTE_FILE, file("box", "write", "/srv/etc/passwd", json!({"content": "root::0:0"})), "/srv/etc/passwd -> /etc/passwd"),
        (REMOTE_FILE, file("box", "list", "/srv/etc", json!({})), "/srv/etc -> /etc"),
        (REMOTE_FILE, file("box", "read", "/srv/data/ok.txt", json!({})), "/srv/data/ok.txt -> /data/ok.txt"),
        (REMOTE_BASH, json!({"host": "box", "command": "pwd", "cwd": "/srv/etc"}), "cd '/srv/etc' && pwd"),
    ];
    for (tool, args, target) in cases {
        let result = rig.call("s", tool, args).await;
        let row = rig.last();
        assert!(result.is_err() && (row.outcome, row.target.as_str()) == (Outcome::Refused, target), "{result:?} {row:?}");
    }
    assert!(rig.server.seen("exec").is_empty() && !rig.server.local("/etc/passwd").exists());
    assert!(!rig.server.local("/etc/missing").exists());
    let out = rig.call("s", REMOTE_FILE, file("box", "write", "/www/index.html", json!({"content": "v2"}))).await.unwrap();
    assert!(out.contains(r#""path": "/data/www/real.html""#) && out.contains(r#""mode": "atomic""#), "{out}");
    let real = std::fs::read_to_string(rig.server.local("/data/www/real.html")).unwrap();
    assert_eq!((real.as_str(), rig.server.read_link("/data/www/index.html")), ("v2", String::from("real.html")));
}

#[tokio::test]
async fn approvals_gate_writes_and_commands_per_session_and_class() {
    let limits = limits(&["/"], false, true, false);
    let approvals = vec![Approval::Deny { reason: Some("not now".into()) }, Approval::AllowSession, Approval::AllowSession];
    let rig = Rig::new(limits, None, false, approvals).await;
    rig.server.put("/srv/f", Node::File("orig"));
    let write = |content: &str| file("box", "write", "/srv/f", json!({ "content": content }));
    let steps = [
        ("s1", REMOTE_FILE, write("A"), Err("denied by the user: not now"), 1),
        ("s1", REMOTE_FILE, write("B"), Ok(r#""mode": "atomic""#), 2),
        ("s1", REMOTE_FILE, file("box", "edit", "/srv/f", json!({"old": "B", "new": "C"})), Ok(r#""op": "edit""#), 2),
        ("s1", REMOTE_BASH, bash("box", "fail"), Err(r#""exit_status": 3"#), 3),
        ("s1", REMOTE_BASH, bash("box", "echo approved"), Ok(r#""stdout": "approved\n""#), 3),
        ("s2", REMOTE_FILE, write("D"), Err("denied by the user"), 4),
        ("s3", REMOTE_FILE, file("box", "read", "/srv/f", json!({})), Ok(r#""content": "C""#), 4),
        ("s3", REMOTE_FILE, file("box", "edit", "/srv/f", json!({"old": "C"})), Err("`new` is required for op `edit`"), 4),
        ("s3", REMOTE_BASH, json!([1]), Err("invalid arguments"), 4),
    ];
    for (i, (session, tool, args, want, asked)) in steps.into_iter().enumerate() {
        let got = rig.call(session, tool, args).await;
        let matched = match (&got, want) { (Ok(g), Ok(w)) | (Err(g), Err(w)) => g.contains(w), _ => false };
        assert!(matched && rig.asked().1.len() == asked, "step {i}: {got:?} {:?}", rig.asked());
    }
    assert_eq!(rig.asked().1[2], "fail");
    let rows = rig.service.audit().query(None, 100).unwrap();
    let outcomes: Vec<_> = rows.iter().rev().map(|r| (r.session_id.as_str(), r.outcome)).collect();
    let (ok, denied) = (Outcome::Ok, Outcome::Denied);
    assert_eq!(outcomes, [("s1", denied), ("s1", ok), ("s1", ok), ("s1", ok), ("s1", ok), ("s2", denied), ("s3", ok)]);
}

#[tokio::test]
async fn command_deadline_kills_the_remote_process_and_audits_timeout() {
    let rig = Rig::new(open(), None, false, Vec::new()).await;
    let args = json!({"host": "box", "command": "hang", "timeout_secs": 1});
    let error = rig.call("s", REMOTE_BASH, args).await.unwrap_err();
    assert!(error.contains(r#""end": "timed_out""#), "{error}");
    assert_eq!(rig.last().outcome, Outcome::TimedOut);
    wait_for_kill(&rig).await;
}

async fn status(url: &str, authorization: &str) -> u16 {
    let (addr, path) = url.strip_prefix("http://").unwrap().split_once('/').unwrap();
    let mut tcp = tokio::net::TcpStream::connect(addr).await.unwrap();
    let request = format!("GET /{path} HTTP/1.1\r\nHost: {addr}\r\nAuthorization: {authorization}\r\nConnection: close\r\n\r\n");
    tcp.write_all(request.as_bytes()).await.unwrap();
    let mut head = [0u8; 12];
    tcp.read_exact(&mut head).await.unwrap();
    std::str::from_utf8(&head[9..]).unwrap().parse().unwrap()
}

#[tokio::test]
async fn http_serves_a_session_only_while_its_token_is_valid() {
    let session = ToolSpec::typed("session", "Report the calling session", |ctx, _: BTreeMap<String, Value>| async move {
        Ok(ToolOutput::text(ctx.session_id))
    });
    let http = RemoteHttp::start(vec![session]).await.unwrap();
    let spec = http.session_spec("claude-session");
    let manager = Manager::new(Default::default()).unwrap();
    manager.add(ServerSpec::new(&spec.name, spec.transport.clone()).unwrap()).unwrap();
    let mut connection = manager.watch(&spec.name).unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        assert_eq!(*connection.wait_for(|status| matches!(status, Status::Running | Status::Error(_))).await.unwrap(), Status::Running);
        let result = to_output(manager.call_tool(&spec.name, "session", None, &allow_all).await.unwrap());
        assert!(!result.is_error, "{result:?}");
        assert_eq!(result.joined_text(), "claude-session");

        let McpTransport::Http { url, headers } = spec.transport else { panic!("an HTTP spec") };
        http.forget("claude-session");
        assert_eq!(status(&url, &headers["Authorization"]).await, 401);
        assert_eq!(status(&url, "Bearer nope").await, 401);
        manager.shutdown().await;
    }).await.expect("the HTTP session is served and revoked");
}

#[tokio::test]
async fn sftp_write_falls_back_and_reads_are_capped() {
    let rig = Rig::new_with_mode(open(), None, false, Vec::new(), true).await;
    rig.server.put("/srv/file", Node::File("original"));
    let out = rig.call("s", REMOTE_FILE, file("box", "write", "/srv/file", json!({"content": "updated"}))).await.unwrap();
    assert!(out.contains(r#""mode": "in_place""#), "{out}");
    assert_eq!(std::fs::read_to_string(rig.server.local("/srv/file")).unwrap(), "updated");

    let max = 8 * 1024 * 1024;
    let large = std::fs::File::create(rig.server.local("/srv/oversized")).unwrap();
    large.set_len(max + 1).unwrap();
    let error = rig.call("s", REMOTE_FILE, file("box", "read", "/srv/oversized", json!({}))).await.unwrap_err();
    assert!(error.contains("8388609 bytes, over the 8388608 byte limit"), "{error}");
}

#[tokio::test]
async fn exec_caps_each_output_stream_and_cancellation_signals_the_server() {
    let rig = Rig::new(open(), None, false, Vec::new()).await;
    let out = rig.call("s", REMOTE_BASH, bash("box", "large")).await.unwrap();
    let out: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(out["stdout"].as_str().unwrap().len(), 256 * 1024);
    assert_eq!(out["stderr"].as_str().unwrap().len(), 256 * 1024);
    assert_eq!(out["stdout_dropped"], 17);
    assert_eq!(out["stderr_dropped"], 11);

    let mut hang = Box::pin(rig.call("s", REMOTE_BASH, bash("box", "hang")));
    let wait_for_exec = async {
        while !rig.server.seen("exec").contains(&"hang".to_owned()) {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    };
    tokio::select! {
        result = &mut hang => panic!("unexpected command result: {result:?}"),
        result = tokio::time::timeout(std::time::Duration::from_secs(5), wait_for_exec) => result.unwrap(),
    }
    drop(hang);
    wait_for_kill(&rig).await;
}

async fn wait_for_kill(rig: &Rig) {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while !rig.server.seen("signal").iter().any(|signal| signal == "KILL") {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    }).await.expect("SSH server did not receive KILL");
}

#[tokio::test]
async fn interactive_shell_delivers_data_resize_and_exit_status() {
    use omgui_remote::ShellRead;

    let rig = Rig::new(open(), None, false, Vec::new()).await;
    let mut shell = rig.service.open_shell("box", 80, 24).await.unwrap();
    assert_eq!(shell.reader.read().await, ShellRead::Data(bytes::Bytes::from_static(b"ready")));
    shell.writer.resize(120, 40).await.unwrap();
    shell.writer.write(bytes::Bytes::from_static(b"echo")).await.unwrap();
    assert_eq!(shell.reader.read().await, ShellRead::Data(bytes::Bytes::from_static(b"echo")));
    assert_eq!(shell.reader.read().await, ShellRead::Closed { exit_status: Some(7) });
    assert_eq!(rig.server.seen("pty"), ["80 24"]);
    // The test server logs window-change on its request loop while another goroutine echoes
    // and exits the shell, so the record can land after the exit status.
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while rig.server.seen("resize").is_empty() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    }).await.unwrap();
    assert_eq!(rig.server.seen("resize"), ["120 40"]);

    let mut shell = rig.service.open_shell("box", 80, 24).await.unwrap();
    assert_eq!(shell.reader.read().await, ShellRead::Data(bytes::Bytes::from_static(b"ready")));
    shell.writer.close().await.unwrap();
    let closed = tokio::time::timeout(std::time::Duration::from_secs(5), shell.reader.read()).await.unwrap();
    assert_eq!(closed, ShellRead::Closed { exit_status: None });
}
