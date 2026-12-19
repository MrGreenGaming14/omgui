use super::{Client, LanguageServers, admit, denied};
use std::{sync::Arc, time::Duration};
use omgui_mcp::lsp::{read_frame, write_frame};
use omgui_util::error::fail;
use omgui_util_api::error::{Errc, Error, Result};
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
    }).await.map_err(|_| omgui_util::error::err(Errc::Timeout, "LSP handshake timed out"))??;
    if init["jsonrpc"] != "2.0" || init["method"] != "initialize" || !(init["id"].is_string() || init["id"].is_i64()) {
        return fail(Errc::Protocol, "Expected LSP initialize");
    }
    let id = init["id"].take();
    let acquire = async {
        let key = service.key(client, init["params"].take())?;
        let lease = service.acquire(key, || { client.authorize()?; admit() }).await?;
        client.authorize()?;
        Ok::<_, Error>(lease)
    };
    let lease = tokio::select! {
        _ = reader.fill_buf() => return fail(Errc::Closed, "Client left during LSP initialization"),
        result = acquire => match result {
            Ok(lease) => lease,
            Err(error) => {
                let reply = json!({"jsonrpc":"2.0", "id":id, "error":{"code":-32002,"message":error.message}});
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
                .map_err(|_| omgui_util::error::err(Errc::Timeout, "Unresponsive LSP client"))??;
        }
        Ok(())
    };
    tokio::pin!(write);
    let result = tokio::select! {
        result = lease.serve(id, incoming, outgoing) => result,
        result = read => result,
        result = &mut write => return result,
    };
    write.await?;
    result
}
