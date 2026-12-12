use super::{Client, Key, LanguageServers, admit, denied};
use std::{sync::Arc, time::Duration};
use omgui_mcp::lsp::{read_frame, write_frame};
use omgui_util::error::{Errc, Error, Result, fail};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    sync::mpsc,
    task::JoinSet,
    time::timeout,
};

const HANDSHAKE: Duration = Duration::from_secs(5);
const MAX_PEERS: usize = 16;

pub(super) async fn listen(socket: TcpListener, token: String, client: Arc<Client>, service: Arc<LanguageServers>) {
    // One listener per registration. Aborting it also drops the JoinSet, so a
    // replacement session cannot inherit active tunnels, even with the same ID.
    let mut peers = JoinSet::new();
    let token = Arc::<str>::from(token);
    loop {
        tokio::select! {
            _ = peers.join_next(), if !peers.is_empty() => (),
            result = socket.accept(), if peers.len() < MAX_PEERS => {
                let Ok((stream, _)) = result else { return; };
                let (token, client, service) = (token.clone(), client.clone(), service.clone());
                peers.spawn(async move {
                    if let Err(error) = connect(stream, &token, &client, &service).await {
                        tracing::debug!(code = ?error.code, "LSP peer disconnected");
                    }
                });
            }
        }
    }
}

async fn connect(mut stream: TcpStream, token: &str, client: &Client, service: &LanguageServers) -> Result<()> {
    stream.set_nodelay(true)?;
    let (reader, mut writer) = stream.split();
    let mut reader = BufReader::new(reader);
    let mut init = timeout(HANDSHAKE, async {
        let mut proof = [0; 32];
        reader.read_exact(&mut proof).await?;
        if proof != token.as_bytes()[..32] { return Err(denied()); }
        writer.write_all(&token.as_bytes()[32..]).await?;
        read_frame(&mut reader).await
    }).await.map_err(|_| Error::new(Errc::Timeout, "LSP handshake timed out"))??;
    if init["jsonrpc"] != "2.0" || init["method"] != "initialize" || !(init["id"].is_string() || init["id"].is_i64()) {
        return fail(Errc::Protocol, "Expected LSP initialize");
    }
    let id = init["id"].take();
    let acquire = async {
        client.authorize()?;
        let launch = service.mux.launch(&client.root, &client.env, init["params"].take())?;
        let key = Arc::new(Key { launch, project: client.project.clone() });
        service.acquire(key, admit).await
    };
    let lease = tokio::select! {
        // No messages are legal before initialize returns. Don't leave an
        // abandoned client driving an expensive cold start.
        _ = reader.fill_buf() => return fail(Errc::Closed, "Client left during LSP initialization"),
        result = acquire => match result {
            Ok(lease) => lease,
            Err(error) => {
                let reply = json!({"jsonrpc":"2.0", "id":id, "error":{"code":-32002,"message":error.msg}});
                write_frame(&mut writer, &reply).await?;
                return Err(error);
            }
        },
    };
    let (send, incoming) = mpsc::channel(64);
    let (outgoing, mut receive) = mpsc::channel::<Value>(64);
    let read = async {
        loop {
            let message = read_frame(&mut reader).await?;
            client.authorize()?;
            if send.send(message).await.is_err() { return Ok(()); }
        }
    };
    let write = async {
        while let Some(message) = receive.recv().await {
            client.authorize()?;
            timeout(Duration::from_secs(10), write_frame(&mut writer, &message)).await
                .map_err(|_| Error::new(Errc::Timeout, "Unresponsive LSP client"))??;
        }
        Ok(())
    };
    // A server can exit immediately after a successful reply. Keep the writer
    // alive to drain both that reply and the exit notification, even on error.
    tokio::pin!(write);
    let result = tokio::select! {
        result = lease.serve(id, incoming, outgoing) => result,
        result = read => result,
        result = &mut write => return result,
    };
    write.await?;
    result
}
