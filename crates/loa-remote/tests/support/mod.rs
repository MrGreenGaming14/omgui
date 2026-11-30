//! In-process russh server (SFTP over a temp dir, exec, direct-tcpip), an ssh-agent on a unix socket, and
//! [`Rig`], which wires a [`RemoteService`] and its tools to them. Binds loopback port 0 only.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use loa_contracts::tools::{CallCtx, ToolSpec, call};
use loa_remote::{AgentSocket, Approval, Audit, AuditRecord, Endpoint, Host, HostLimits, Prompt, PromptQueue, RemoteService, RemoteServiceConfig, tools};
use russh::keys::agent::client::AgentClient;
use russh::keys::{Algorithm, PrivateKey, PublicKey};
use russh::server::{Auth, ChannelOpenHandle, Msg, Session, VerifiedPublicKey};
use russh::{Channel, ChannelId, Sig};
use russh_sftp::extensions::HardlinkExtension;
use russh_sftp::protocol::{Attrs, Data, File, FileAttributes, Handle, Name, OpenFlags, Packet, Status, StatusCode, Version};

pub const USER: &str = "tester";

pub fn random_key() -> PrivateKey {
    PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519).unwrap()
}

/// What [`TestServer::put`] creates.
pub enum Node {
    Dir,
    File(&'static str),
    /// A symlink; an absolute target stays inside the server's root.
    Link(&'static str),
}

/// SFTP over the directory `.0`: remote `/a` is `.0/a`; a file's handle is its remote path.
struct DirSftp(PathBuf);

impl DirSftp {
    fn local(&self, path: &str) -> PathBuf {
        self.0.join(path.trim_start_matches('/'))
    }
}

fn status(e: std::io::Error) -> StatusCode {
    if e.kind() == std::io::ErrorKind::NotFound { StatusCode::NoSuchFile } else { StatusCode::Failure }
}

fn ok(id: u32) -> Status {
    Status { id, status_code: StatusCode::Ok, error_message: "Ok".into(), language_tag: "en-US".into() }
}

impl russh_sftp::server::Handler for DirSftp {
    type Error = StatusCode;

    fn unimplemented(&self) -> StatusCode {
        StatusCode::OpUnsupported
    }

    async fn init(&mut self, _: u32, _: HashMap<String, String>) -> Result<Version, StatusCode> {
        let mut v = Version::new();
        v.extensions.insert("posix-rename@openssh.com".into(), "1".into());
        Ok(v)
    }

    async fn open(&mut self, id: u32, path: String, flags: OpenFlags, _: FileAttributes) -> Result<Handle, StatusCode> {
        let mut options = std::fs::OpenOptions::new();
        options.read(true).write(flags.contains(OpenFlags::WRITE)).truncate(flags.contains(OpenFlags::TRUNCATE));
        match flags.contains(OpenFlags::EXCLUDE) {
            true => options.create_new(true),
            false => options.create(flags.contains(OpenFlags::CREATE)),
        };
        options.open(self.local(&path)).map_err(status)?;
        Ok(Handle { id, handle: path })
    }

    async fn close(&mut self, id: u32, _: String) -> Result<Status, StatusCode> {
        Ok(ok(id))
    }

    async fn read(&mut self, id: u32, handle: String, offset: u64, len: u32) -> Result<Data, StatusCode> {
        let data = std::fs::read(self.local(&handle)).map_err(status)?;
        match data.get(offset as usize..).map(|rest| &rest[..rest.len().min(len as usize)]) {
            Some(chunk) if !chunk.is_empty() => Ok(Data { id, data: chunk.to_vec() }),
            _ => Err(StatusCode::Eof),
        }
    }

    async fn write(&mut self, id: u32, handle: String, offset: u64, bytes: Vec<u8>) -> Result<Status, StatusCode> {
        let file = std::fs::OpenOptions::new().write(true).open(self.local(&handle)).map_err(status)?;
        std::os::unix::fs::FileExt::write_all_at(&file, &bytes, offset).map_err(status)?;
        Ok(ok(id))
    }

    async fn lstat(&mut self, id: u32, path: String) -> Result<Attrs, StatusCode> {
        Ok(Attrs { id, attrs: (&std::fs::symlink_metadata(self.local(&path)).map_err(status)?).into() })
    }

    async fn stat(&mut self, id: u32, path: String) -> Result<Attrs, StatusCode> {
        Ok(Attrs { id, attrs: (&std::fs::metadata(self.local(&path)).map_err(status)?).into() })
    }

    async fn fstat(&mut self, id: u32, handle: String) -> Result<Attrs, StatusCode> {
        self.stat(id, handle).await
    }

    async fn realpath(&mut self, id: u32, path: String) -> Result<Name, StatusCode> {
        let real = std::fs::canonicalize(self.local(&path)).map_err(status)?;
        let remote = real.strip_prefix(&self.0).map_err(|_| StatusCode::Failure)?;
        Ok(Name { id, files: vec![File::dummy(format!("/{}", remote.display()))] })
    }

    async fn extended(&mut self, id: u32, _: String, data: Vec<u8>) -> Result<Packet, StatusCode> {
        let names: HardlinkExtension = russh_sftp::de::from_bytes(&mut bytes::Bytes::from(data)).map_err(|_| StatusCode::BadMessage)?;
        std::fs::rename(self.local(&names.oldpath), self.local(&names.newpath)).map_err(status)?;
        Ok(Packet::Status(ok(id)))
    }
}

/// What a server saw, in order: `connect`, `exec <command>`, `signal <name>`, `forward <port>`.
pub type Log = Arc<Mutex<Vec<String>>>;

#[derive(Clone)]
struct Shared {
    authorized: PublicKey,
    root: PathBuf,
    log: Log,
}

struct Conn(Shared, HashMap<ChannelId, Channel<Msg>>);

impl Conn {
    fn log(&self, line: String) {
        self.0.log.lock().unwrap().push(line);
    }
}

impl russh::server::Handler for Conn {
    type Error = russh::Error;

    async fn auth_publickey(&mut self, user: &str, key: VerifiedPublicKey<'_>) -> Result<Auth, Self::Error> {
        Ok(if user == USER && key.public_key.key_data() == self.0.authorized.key_data() { Auth::Accept } else { Auth::reject() })
    }

    async fn channel_open_session(&mut self, channel: Channel<Msg>, reply: ChannelOpenHandle, _: &mut Session) -> Result<(), Self::Error> {
        self.1.insert(channel.id(), channel);
        reply.accept().await;
        Ok(())
    }

    async fn channel_open_direct_tcpip(
        &mut self,
        channel: Channel<Msg>,
        host: &str,
        port: u32,
        _: &str,
        _: u32,
        reply: ChannelOpenHandle,
        _: &mut Session,
    ) -> Result<(), Self::Error> {
        self.log(format!("forward {port}"));
        let mut tcp = tokio::net::TcpStream::connect((host, port as u16)).await?;
        reply.accept().await;
        tokio::spawn(async move { tokio::io::copy_bidirectional(&mut channel.into_stream(), &mut tcp).await });
        Ok(())
    }

    /// `echo X` prints X, `fail` exits 3 with `boom`, `hang` never ends.
    async fn exec_request(&mut self, channel: ChannelId, data: &[u8], session: &mut Session) -> Result<(), Self::Error> {
        let command = String::from_utf8_lossy(data).into_owned();
        self.log(format!("exec {command}"));
        session.channel_success(channel)?;
        let (out, err, status): (String, &[u8], u32) = match command.split_once(' ').unwrap_or((&command, "")) {
            ("hang", _) => return Ok(()),
            ("echo", rest) => (format!("{rest}\n"), b"", 0),
            ("fail", _) => (String::new(), b"boom\n", 3),
            _ => (format!("ran: {command}\n"), b"", 0),
        };
        session.data(channel, out.into_bytes())?;
        session.extended_data(channel, 1, err.to_vec())?;
        session.exit_status_request(channel, status)?;
        session.close(channel)
    }

    async fn signal(&mut self, _: ChannelId, signal: Sig, _: &mut Session) -> Result<(), Self::Error> {
        self.log(format!("signal {signal:?}"));
        Ok(())
    }

    async fn subsystem_request(&mut self, id: ChannelId, name: &str, session: &mut Session) -> Result<(), Self::Error> {
        let Some(channel) = self.1.remove(&id).filter(|_| name == "sftp") else { return session.channel_failure(id) };
        session.channel_success(id)?;
        russh_sftp::server::run(channel.into_stream(), DirSftp(self.0.root.clone())).await;
        Ok(())
    }
}

/// A running in-process SSH server whose SFTP serves `root`.
pub struct TestServer {
    pub port: u16,
    /// The `known_hosts` line for the server's key.
    pub known_line: String,
    pub root: PathBuf,
    pub log: Log,
}

impl TestServer {
    /// Serves `root` (created, with an empty `srv` directory) to the holder of `authorized`.
    pub async fn start(authorized: &PublicKey, root: PathBuf) -> Self {
        std::fs::create_dir_all(root.join("srv")).unwrap();
        let root = std::fs::canonicalize(root).unwrap();
        let (host_key, zero) = (random_key(), Duration::ZERO);
        let config = russh::server::Config { keys: vec![host_key.clone()], auth_rejection_time: zero, auth_rejection_time_initial: Some(zero), ..Default::default() };
        let (config, listener) = (Arc::new(config), tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap());
        let shared = Shared { authorized: authorized.clone(), root: root.clone(), log: Log::default() };
        let (port, log) = (listener.local_addr().unwrap().port(), shared.log.clone());
        tokio::spawn(async move {
            while let Ok((tcp, _)) = listener.accept().await {
                shared.log.lock().unwrap().push("connect".into());
                let (config, conn) = (config.clone(), Conn(shared.clone(), HashMap::new()));
                tokio::spawn(async move { russh::server::run_stream(config, tcp, conn).await?.await });
            }
        });
        let known_line = format!("[127.0.0.1]:{port} {}\n", host_key.public_key().to_openssh().unwrap());
        Self { port, known_line, root, log }
    }

    /// The local path of remote `path`.
    pub fn local(&self, path: &str) -> PathBuf {
        self.root.join(path.trim_start_matches('/'))
    }

    pub fn put(&self, path: &str, node: Node) {
        match node {
            Node::Dir => std::fs::create_dir(self.local(path)).unwrap(),
            Node::File(text) => std::fs::write(self.local(path), text).unwrap(),
            Node::Link(to) => std::os::unix::fs::symlink(if to.starts_with('/') { self.local(to) } else { to.into() }, self.local(path)).unwrap(),
        }
    }

    /// Log lines starting with `prefix`, the prefix stripped.
    pub fn seen(&self, prefix: &str) -> Vec<String> {
        self.log.lock().unwrap().iter().filter_map(|line| line.strip_prefix(prefix).map(|rest| rest.trim_start().to_owned())).collect()
    }
}

/// A service and its tools wired to one server (host `box`), and every question they asked.
pub struct Rig {
    pub dir: tempfile::TempDir,
    pub agent: PublicKey,
    pub server: TestServer,
    pub known_hosts: PathBuf,
    pub asked: Arc<Mutex<Vec<Prompt>>>,
    pub service: Arc<RemoteService>,
    pub tools: Vec<ToolSpec>,
}

/// A direct hop to `127.0.0.1:port` as [`USER`].
pub fn endpoint(port: u16) -> Endpoint {
    Endpoint { alias: "127.0.0.1".into(), hostname: "127.0.0.1".into(), port, user: USER.into(), agent: AgentSocket::Default }
}

impl Rig {
    /// `known` is the `known_hosts` text (`None` trusts the server); host keys are answered with
    /// `accept_keys`, approvals from `approvals` and then denied.
    pub async fn new(limits: HostLimits, known: Option<&str>, accept_keys: bool, mut approvals: Vec<Approval>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let (socket, key) = (dir.path().join("agent.sock"), random_key());
        let listener = tokio_stream::wrappers::UnixListenerStream::new(tokio::net::UnixListener::bind(&socket).unwrap());
        tokio::spawn(async move { drop(russh::keys::agent::server::serve(listener, ()).await) });
        AgentClient::connect_uds(&socket).await.unwrap().add_identity(&key, &[]).await.unwrap();
        let server = TestServer::start(key.public_key(), dir.path().join("box")).await;
        let known_hosts = dir.path().join("known_hosts");
        std::fs::write(&known_hosts, known.unwrap_or(&server.known_line)).unwrap();
        let (queue, asked) = (Arc::new(PromptQueue::new()), Arc::new(Mutex::new(Vec::new())));
        let (answering, log) = (queue.clone(), asked.clone());
        tokio::spawn(async move {
            let mut changes = answering.subscribe();
            loop {
                for view in answering.pending() {
                    log.lock().unwrap().push(view.prompt.clone());
                    match view.prompt {
                        Prompt::HostKey(_) => answering.answer(view.id, accept_keys),
                        Prompt::Approval(_) => answering.answer(view.id, if approvals.is_empty() { Approval::Deny { reason: None } } else { approvals.remove(0) }),
                    };
                }
                if changes.changed().await.is_err() {
                    return;
                }
            }
        });
        let config = RemoteServiceConfig { known_hosts: vec![known_hosts.clone()], known_hosts_write: known_hosts.clone(), agent: Some(socket) };
        let service = Arc::new(RemoteService::new(Audit::memory(), queue, config));
        service.hosts().replace_all([Host { name: "box".into(), target: endpoint(server.port), jumps: Vec::new(), limits }]);
        let agent = key.public_key().clone();
        Self { dir, agent, server, known_hosts, asked, tools: tools(service.clone()), service }
    }

    /// Calls `tool` as `session`; `Err` holds an error result's text.
    pub async fn call(&self, session: &str, tool: &str, args: serde_json::Value) -> Result<String, String> {
        match call(&self.tools, CallCtx { session_id: session.into() }, tool, args).await {
            Ok(out) if !out.is_error => Ok(out.joined_text()),
            Ok(out) => Err(out.joined_text()),
            Err(e) => Err(e.msg),
        }
    }

    /// The newest audit row.
    pub fn last(&self) -> AuditRecord {
        self.service.audit().query(None, 1).unwrap().remove(0)
    }

    /// Ports of the host keys asked about, and targets of the approvals asked for, in order.
    pub fn asked(&self) -> (Vec<u16>, Vec<String>) {
        let asked = self.asked.lock().unwrap();
        let keys = asked.iter().filter_map(|p| if let Prompt::HostKey(k) = p { Some(k.port) } else { None }).collect();
        (keys, asked.iter().filter_map(|p| if let Prompt::Approval(r) = p { Some(r.target.clone()) } else { None }).collect())
    }
}
