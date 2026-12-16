pub mod control;
pub mod extra;
pub mod folder;
pub mod session;

use crate::NodeId;
use crate::node::{Inner, Node};
use crate::transport::{CLOSE_BUSY, CLOSE_IDLE, Connection, Handler, Stream};
use crate::wire;
use futures::FutureExt;
use futures::future::BoxFuture;
use omgui_util::error::{Errc, Error, Result};
use std::sync::{Arc, Weak};

pub(crate) struct Protocol {
    pub label: &'static [u8],
    pub serve: fn(Node, Connection, Stream) -> BoxFuture<'static, Result<()>>,
}

pub(crate) static PROTOCOLS: &[Protocol] = &[
    Protocol { label: wire::CONTROL, serve: |node, conn, stream| control::serve(node, conn, stream).boxed() },
    Protocol { label: wire::SESSION, serve: |node, conn, stream| session::serve(node, conn, stream).boxed() },
    Protocol { label: wire::FOLDER, serve: |node, conn, stream| folder::serve(node, conn, stream).boxed() },
];

pub(crate) async fn open(node: &Node, peer: NodeId, label: &[u8], opening: &impl prost::Message) -> Result<(Connection, Stream)> {
    let conn = node.dial(peer, label).await?;
    let mut stream = conn.open_stream().await?;
    wire::send(&mut stream.send, opening).await?;
    node.0.grants.present(peer, &mut stream).await?;
    Ok((conn, stream))
}

pub(crate) fn handler<F>(node: Weak<Inner>, serve: F) -> Handler
where F: Fn(Node, Connection, Stream) -> BoxFuture<'static, Result<()>> + Send + Sync + 'static {
    let serve = Arc::new(serve);
    Arc::new(move |conn: Connection| {
        let (node, serve) = (node.clone(), Arc::clone(&serve));
        async move {
            loop {
                let Some(inner) = node.upgrade() else { return };
                let limits = inner.limits.clone();
                drop(inner);
                let stream = match tokio::time::timeout(limits.connection_idle_timeout(), conn.accept_stream()).await {
                    Ok(Ok(stream)) => stream,
                    _ => return,
                };
                let Some(inner) = node.upgrade() else { return };
                let peer = conn.remote();
                let Ok(permit) = limits.try_acquire_stream(peer) else {
                    tracing::debug!(%peer, "peer stream limit reached");
                    conn.close(CLOSE_BUSY, b"peer stream limit reached");
                    return;
                };
                let (serve, conn) = (Arc::clone(&serve), conn.clone());
                let task_conn = conn.clone();
                tokio::spawn(async move {
                    let _permit = permit;
                    let (stream, mut idle) = limits.track(stream);
                    let mut closed = task_conn.closed_watch();
                    let result = tokio::select! {
                        biased;
                        _ = closed.wait_for(Option::is_some) => Err(Error::new(Errc::Closed, "the peer connection ended")),
                        _ = &mut idle => {
                            task_conn.close(CLOSE_IDLE, b"peer stream idle");
                            Err(Error::new(Errc::Timeout, "peer stream was idle"))
                        }
                        result = serve(Node(inner), conn, stream) => result,
                    };
                    if let Err(error) = result {
                        tracing::debug!(%peer, %error, "peer stream ended");
                    }
                    drop(task_conn);
                });
            }
        }
        .boxed()
    })
}
