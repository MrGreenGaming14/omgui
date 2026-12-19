use crate::provider::Channel;
use crate::proto::{self, ExecRequest, ExitStatus, Request, Response};
use omgui_util::LockExt;
use omgui_util::error::fail;
use omgui_util_api::error::{Errc, Error, Result};
use std::collections::HashMap;
use std::io::{BufReader, Read};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncWrite, AsyncWriteExt};
use tokio::sync::{mpsc, oneshot};

type Routes = Arc<Mutex<Option<HashMap<u32, mpsc::UnboundedSender<Response>>>>>;

pub struct StubClient {
    writer: tokio::sync::Mutex<Box<dyn AsyncWrite + Send + Unpin>>,
    routes: Routes,
    next_id: AtomicU32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExecOutput {
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub status: ExitStatus,
}

fn disconnected() -> Error {
    omgui_util::error::err(Errc::Closed, "the sandbox stub disconnected")
}

fn refused(response: Response) -> Error {
    match response {
        Response::Error { message, .. } => omgui_util::error::err(Errc::Rejected, format!("sandbox: {message}")),
        other => omgui_util::error::err(Errc::Protocol, format!("sandbox: unexpected answer {other:?}")),
    }
}

impl StubClient {
    pub async fn connect(channel: Channel) -> Result<Self> {
        let routes = Routes::new(Mutex::new(Some(HashMap::new())));
        let (ready, hello) = oneshot::channel();
        let reader = tokio_util::io::SyncIoBridge::new(channel.reader);
        let task_routes = Arc::clone(&routes);
        tokio::task::spawn_blocking(move || route(BufReader::new(reader), &task_routes, ready));
        hello.await.map_err(|_| disconnected())??;
        Ok(Self { writer: tokio::sync::Mutex::new(channel.writer), routes, next_id: AtomicU32::new(1) })
    }

    async fn send(&self, request: &Request) -> Result<()> {
        let mut writer = self.writer.lock().await;
        writer.write_all(&proto::frame(request)).await.map_err(|_| disconnected())?;
        writer.flush().await.map_err(|_| disconnected())
    }

    pub async fn exec(&self, exec: ExecRequest) -> Result<ExecOutput> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, mut rx) = mpsc::unbounded_channel();
        self.routes.locked().as_mut().ok_or_else(disconnected)?.insert(id, tx);
        self.send(&Request::Exec { id, exec }).await?;
        let mut out = ExecOutput::default();
        loop {
            match rx.recv().await.ok_or_else(disconnected)? {
                Response::Stdout { data, .. } => out.stdout.extend(data),
                Response::Stderr { data, .. } => out.stderr.extend(data),
                Response::Exit { status, .. } => return Ok(ExecOutput { status, ..out }),
                other => return Err(refused(other)),
            }
        }
    }

    pub async fn run(&self, exec: ExecRequest) -> Result<Vec<u8>> {
        let out = self.exec(exec).await?;
        match out.status.success() {
            true => Ok(out.stdout),
            false => fail(Errc::Rejected, format!("sandbox: exit status {:?}: {}", out.status.code, String::from_utf8_lossy(&out.stderr).trim())),
        }
    }

    pub async fn shutdown(&self) -> Result<()> {
        self.send(&Request::Shutdown).await
    }
}

fn route(mut reader: impl Read, routes: &Routes, ready: oneshot::Sender<Result<()>>) {
    let mut buf = Vec::new();
    let hello = match proto::skip_to_magic(&mut reader).and_then(|_| proto::read_frame(&mut reader, &mut buf)) {
        Ok(false) => Err(disconnected()),
        Ok(true) => match proto::decode(&buf) {
            Ok(Response::Ready { version }) if version == proto::VERSION => Ok(()),
            Ok(Response::Ready { version }) => fail(Errc::Protocol, format!("sandbox: stub speaks protocol {version}, the host speaks {}", proto::VERSION)),
            Ok(other) => Err(refused(other)),
            Err(e) => Err(e.into()),
        },
        Err(e) => Err(e.into()),
    };
    let connected = hello.is_ok();
    if ready.send(hello).is_ok() && connected {
        while let Ok(true) = proto::read_frame(&mut reader, &mut buf) {
            let Ok(response) = proto::decode::<Response>(&buf) else { break };
            let Some(id) = response.id() else { continue };
            let mut guard = routes.locked();
            let Some(routes) = guard.as_mut() else { break };
            let done = !matches!(response, Response::Stdout { .. } | Response::Stderr { .. });
            let _ = routes.get(&id).map(|tx| tx.send(response));
            if done {
                routes.remove(&id);
            }
        }
    }
    routes.locked().take();
}
