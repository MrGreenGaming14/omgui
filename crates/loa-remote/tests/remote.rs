//! End to end: the `remote` tools against in-process russh servers.
#![cfg(unix)]

mod support;

use std::collections::BTreeMap;

use loa_contracts::harness::McpTransport;
use loa_remote::{Action, Approval, Host, HostLimits, OpenSshCli, Outcome, REMOTE_BASH, REMOTE_FILE, RemoteHttp, import_aliases, load};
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

fn open() -> HostLimits {
    HostLimits { allowed_paths: vec!["/".into()], auto_approve: true, ..HostLimits::default() }
}

#[tokio::test]
async fn limits_refuse_before_connecting_and_every_refusal_is_audited() {
    let rig = Rig::new(open(), None, false, Vec::new()).await;
    let limits = [
        ("ro", HostLimits { read_only: true, ..open() }),
        ("nocmd", HostLimits { commands: false, ..open() }),
        ("srv", HostLimits { allowed_paths: vec!["/srv".into(), "rel".into()], ..open() }),
        ("none", HostLimits::default()),
    ];
    rig.service.hosts().replace_all(limits.map(|(name, limits)| Host { name: name.into(), target: endpoint(rig.server.port), jumps: Vec::new(), limits }));
    let x = json!({"content": "x"});
    let cases = [
        (REMOTE_FILE, file("ro", "write", "/srv/x", x.clone()), Action::Write, Outcome::Refused),
        (REMOTE_BASH, bash("ro", "echo"), Action::Command, Outcome::Refused),
        (REMOTE_BASH, bash("nocmd", "echo"), Action::Command, Outcome::Refused),
        (REMOTE_BASH, bash("nope", "echo"), Action::Command, Outcome::Refused),
        (REMOTE_FILE, file("nope", "read", "/srv/x", json!({})), Action::Read, Outcome::Refused),
        (REMOTE_FILE, file("srv", "read", "/srv/../etc/shadow", json!({})), Action::Read, Outcome::Refused),
        (REMOTE_FILE, file("srv", "read", "/srvx/a", json!({})), Action::Read, Outcome::Refused),
        (REMOTE_FILE, file("srv", "read", "/rel/a", json!({})), Action::Read, Outcome::Refused),
        (REMOTE_FILE, file("srv", "read", "srv/a", json!({})), Action::Read, Outcome::Refused),
        (REMOTE_BASH, json!({"host": "srv", "command": "pwd", "cwd": "/etc"}), Action::Command, Outcome::Refused),
        (REMOTE_FILE, file("none", "list", "/srv", json!({})), Action::List, Outcome::Refused),
        (REMOTE_FILE, file("srv", "edit", "/srv/a", json!({"old": "", "new": "x"})), Action::Edit, Outcome::Error),
    ];
    for (i, (tool, args, action, outcome)) in cases.into_iter().enumerate() {
        let result = rig.call("s9", tool, args).await;
        let row = rig.last();
        assert!(result.is_err() && (row.session_id.as_str(), row.action, row.outcome) == ("s9", action, outcome), "case {i}: {result:?} {row:?}");
    }
    assert!(rig.server.seen("connect").is_empty(), "nothing may be sent");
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
    let known = format!("[127.0.0.1]:{} {}\n", rig.server.port, random_key().public_key().to_openssh().unwrap());
    std::fs::write(&rig.known_hosts, &known).unwrap();
    let err = rig.call("s", REMOTE_BASH, bash("box", "echo pwned")).await.unwrap_err();
    assert!(err.contains("CHANGED"), "{err}");
    assert!(matches!(&rig.asked.lock().unwrap()[0], loa_remote::Prompt::HostKey(p) if matches!(p.change, loa_remote::HostKeyChange::Changed { .. })));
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
    rig.service.hosts().replace_all([Host { limits: open(), ..host }]);
    assert!(rig.call("s", REMOTE_BASH, bash("target", "echo through")).await.unwrap().contains(r#""stdout": "through\n""#));
    assert_eq!((rig.server.seen("forward"), rig.server.seen("exec")), (vec![mid.to_string()], Vec::<String>::new()));
    assert_eq!((inner.seen("forward"), target.seen("exec")), (vec![end.to_string()], vec!["echo through".to_owned()]));
    assert_eq!(rig.asked().0, [mid, end], "only the unknown hops are asked about");
}

#[tokio::test]
async fn symlinks_cannot_escape_the_allowed_paths() {
    let rig = Rig::new(HostLimits { allowed_paths: vec!["/srv".into(), "/www".into()], ..open() }, None, false, Vec::new()).await;
    for (path, node) in [
        ("/etc", Node::Dir), ("/data", Node::Dir), ("/data/www", Node::Dir),
        ("/etc/shadow", Node::File("secret")), ("/data/ok.txt", Node::File("fine")), ("/data/www/real.html", Node::File("v1")),
        ("/srv/etc", Node::Link("/etc")), ("/srv/shadow", Node::Link("../etc/shadow")), ("/srv/data", Node::Link("/data")),
        ("/www", Node::Link("/data/www")), ("/data/www/index.html", Node::Link("real.html")),
    ] {
        rig.server.put(path, node);
    }
    let cases = [
        (REMOTE_FILE, file("box", "read", "/srv/shadow", json!({})), "/srv/shadow -> /etc/shadow"),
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
    // An allowed prefix that is itself a symlink, and a link inside it, are followed.
    let out = rig.call("s", REMOTE_FILE, file("box", "write", "/www/index.html", json!({"content": "v2"}))).await.unwrap();
    assert!(out.contains(r#""path": "/data/www/real.html""#) && out.contains(r#""mode": "atomic""#), "{out}");
    let real = std::fs::read_to_string(rig.server.local("/data/www/real.html")).unwrap();
    assert_eq!((real.as_str(), std::fs::read_link(rig.server.local("/data/www/index.html")).unwrap()), ("v2", "real.html".into()));
}

#[tokio::test]
async fn approvals_gate_writes_and_commands_per_session_and_class() {
    let limits = HostLimits { allowed_paths: vec!["/".into()], ..HostLimits::default() };
    let approvals = vec![Approval::Deny { reason: Some("not now".into()) }, Approval::AllowSession, Approval::AllowSession];
    let rig = Rig::new(limits, None, false, approvals).await;
    rig.server.put("/srv/f", Node::File("orig"));
    let write = |content: &str| file("box", "write", "/srv/f", json!({ "content": content }));
    let steps = [
        ("s1", REMOTE_FILE, write("A"), Err("denied by the user: not now"), 1),
        ("s1", REMOTE_FILE, write("B"), Ok(r#""mode": "atomic""#), 2),
        ("s1", REMOTE_FILE, file("box", "edit", "/srv/f", json!({"old": "B", "new": "C"})), Ok(r#""op": "edit""#), 2),
        ("s1", REMOTE_BASH, bash("box", "fail"), Err(r#""exit_status": 3"#), 3),
        ("s1", REMOTE_BASH, json!({"host": "box", "command": "hang", "timeout_secs": 1}), Err(r#""end": "timed_out""#), 3),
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
    assert!(rig.server.seen("signal").contains(&"KILL".to_owned()));
    let rows = rig.service.audit().query(None, 100).unwrap();
    let outcomes: Vec<_> = rows.iter().rev().map(|r| (r.session_id.as_str(), r.outcome)).collect();
    let (ok, denied) = (Outcome::Ok, Outcome::Denied);
    assert_eq!(outcomes, [("s1", denied), ("s1", ok), ("s1", ok), ("s1", ok), ("s1", Outcome::TimedOut), ("s2", denied), ("s3", ok)]);
}

/// Status code of a request to `url` with `authorization`.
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
    let rig = Rig::new(open(), None, false, Vec::new()).await;
    let http = RemoteHttp::start(rig.tools.clone()).await.unwrap();
    let McpTransport::Http { url, headers } = http.session_spec("claude-session").transport else { panic!("an HTTP spec") };
    let token = &headers["Authorization"];
    assert_ne!(status(&url, token).await, 401);
    http.forget("claude-session");
    assert_eq!((status(&url, token).await, status(&url, "Bearer nope").await), (401, 401));
}
