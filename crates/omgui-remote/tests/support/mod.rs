use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, Mutex};

use omgui_contracts::tools::{CallCtx, ToolSpec, call};
use omgui_remote::{
    AgentSocket, Approval, Audit, AuditRecord, Endpoint, Host, Prompt, PromptQueue, RemoteService,
    RemoteServiceConfig, tools,
};
use omgui_settings::app::RemoteHost;
use omgui_util::exec::NoWindow;
use serde::Deserialize;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};

pub const USER: &str = "tester";

pub enum Node {
    Dir,
    File(&'static str),
    Link(&'static str),
}

#[derive(Deserialize)]
struct Started {
    port: u16,
    known_line: String,
    authorized: String,
    agent: String,
}

pub struct TestServer {
    pub port: u16,
    pub known_line: String,
    root: PathBuf,
    authorized: String,
    agent: String,
    _child: Child,
}

impl TestServer {
    pub async fn start(authorized: &str, root: PathBuf) -> Self {
        Self::start_mode(authorized, root, false).await
    }

    async fn start_mode(authorized: &str, root: PathBuf, in_place: bool) -> Self {
        std::fs::create_dir_all(root.join("srv")).unwrap();
        let exe = omgui_net::find_netd()
            .expect("Set OMGUI_NETD to a daemon built with -tags omgui_netd_test");
        let mut child = Command::new(exe)
            .no_window()
            .arg("test-ssh")
            .arg(&root)
            .arg(authorized)
            .arg(if in_place { "in_place" } else { "atomic" })
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let mut line = String::new();
        let mut stdout = BufReader::new(child.stdout.take().unwrap());
        stdout.read_line(&mut line).await.unwrap();
        let Started {
            port,
            known_line,
            authorized,
            agent,
        } = serde_json::from_str(&line)
            .expect("SSH fixture did not start. Build netd with -tags omgui_netd_test");
        Self {
            port,
            known_line,
            root,
            authorized,
            agent,
            _child: child,
        }
    }

    pub fn local(&self, path: &str) -> PathBuf {
        self.root.join(path.trim_start_matches('/'))
    }

    fn link_file(&self, path: &str) -> PathBuf {
        let mut name = self.local(path).into_os_string();
        name.push(".omgui-link");
        PathBuf::from(name)
    }

    pub fn put(&self, path: &str, node: Node) {
        match node {
            Node::Dir => std::fs::create_dir(self.local(path)).unwrap(),
            Node::File(text) => std::fs::write(self.local(path), text).unwrap(),
            Node::Link(to) => std::fs::write(self.link_file(path), to).unwrap(),
        }
    }

    pub fn read_link(&self, path: &str) -> String {
        assert!(!self.local(path).exists(), "the symlink was overwritten");
        std::fs::read_to_string(self.link_file(path)).unwrap()
    }

    pub fn seen(&self, prefix: &str) -> Vec<String> {
        std::fs::read_to_string(self.root.join(".ssh-test-log"))
            .unwrap_or_default()
            .lines()
            .filter_map(|line| {
                line.strip_prefix(prefix)
                    .map(|rest| rest.trim_start().to_owned())
            })
            .collect()
    }
}

pub struct Rig {
    pub dir: tempfile::TempDir,
    pub agent: String,
    pub server: TestServer,
    pub known_hosts: PathBuf,
    pub asked: Arc<Mutex<Vec<Prompt>>>,
    pub service: Arc<RemoteService>,
    pub tools: Vec<ToolSpec>,
}

pub fn endpoint(port: u16) -> Endpoint {
    Endpoint {
        alias: "127.0.0.1".into(),
        hostname: "127.0.0.1".into(),
        port,
        user: USER.into(),
        agent: AgentSocket::Default,
    }
}

pub fn limits(paths: &[&str], read_only: bool, commands: bool, auto_approve: bool) -> RemoteHost {
    RemoteHost {
        host: "127.0.0.1".into(),
        user: None,
        port: None,
        proxy_jump: None,
        allowed_paths: paths.iter().map(|p| (*p).to_owned()).collect(),
        read_only,
        commands,
        auto_approve,
    }
}

impl Rig {
    pub async fn new(
        entry: RemoteHost,
        known: Option<&str>,
        accept_keys: bool,
        approvals: Vec<Approval>,
    ) -> Self {
        Self::new_with_mode(entry, known, accept_keys, approvals, false).await
    }

    pub async fn new_with_mode(
        entry: RemoteHost,
        known: Option<&str>,
        accept_keys: bool,
        mut approvals: Vec<Approval>,
        in_place: bool,
    ) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let server = TestServer::start_mode("", dir.path().join("box"), in_place).await;
        let socket = PathBuf::from(&server.agent);
        let known_hosts = dir.path().join("known_hosts");
        std::fs::write(&known_hosts, known.unwrap_or(&server.known_line)).unwrap();
        let (queue, asked) = (
            Arc::new(PromptQueue::new()),
            Arc::new(Mutex::new(Vec::new())),
        );
        let (answering, log) = (queue.clone(), asked.clone());
        tokio::spawn(async move {
            let mut changes = answering.subscribe();
            loop {
                for view in answering.pending() {
                    log.lock().unwrap().push(view.prompt.clone());
                    match view.prompt {
                        Prompt::HostKey(_) => answering.answer(view.id, accept_keys),
                        Prompt::Approval(_) => answering.answer(
                            view.id,
                            if approvals.is_empty() {
                                Approval::Deny { reason: None }
                            } else {
                                approvals.remove(0)
                            },
                        ),
                    };
                }
                if changes.changed().await.is_err() {
                    return;
                }
            }
        });
        let config = RemoteServiceConfig {
            known_hosts: vec![known_hosts.clone()],
            known_hosts_write: known_hosts.clone(),
            agent: Some(socket),
        };
        let service = Arc::new(RemoteService::new(Audit::memory(), queue, config));
        service.hosts().replace_all([Host {
            name: "box".into(),
            target: endpoint(server.port),
            jumps: Vec::new(),
            entry,
        }]);
        let agent = server.authorized.clone();
        Self {
            dir,
            agent,
            server,
            known_hosts,
            asked,
            tools: tools(service.clone()),
            service,
        }
    }

    pub async fn call(
        &self,
        session: &str,
        tool: &str,
        args: serde_json::Value,
    ) -> Result<String, String> {
        match call(
            &self.tools,
            CallCtx {
                session_id: session.into(),
                ..Default::default()
            },
            tool,
            args,
        )
        .await
        {
            Ok(out) if !out.is_error => Ok(out.joined_text()),
            Ok(out) => Err(out.joined_text()),
            Err(e) => Err(e.msg),
        }
    }

    pub fn last(&self) -> AuditRecord {
        self.service.audit().query(None, 1).unwrap().remove(0)
    }

    pub fn asked(&self) -> (Vec<u16>, Vec<String>) {
        let asked = self.asked.lock().unwrap();
        let keys = asked
            .iter()
            .filter_map(|p| {
                if let Prompt::HostKey(k) = p {
                    Some(k.port)
                } else {
                    None
                }
            })
            .collect();
        (
            keys,
            asked
                .iter()
                .filter_map(|p| {
                    if let Prompt::Approval(r) = p {
                        Some(r.target.clone())
                    } else {
                        None
                    }
                })
                .collect(),
        )
    }
}
