//! The built-in protocols as one table, and how a protocol serves accepted streams.

pub mod control;
pub mod extra;
pub mod folder;
pub mod session;

use crate::NodeId;
use crate::node::{Inner, Node};
use crate::transport::{Connection, Handler, Stream};
use crate::wire;
use futures::FutureExt;
use futures::future::BoxFuture;
use loa_util::error::Result;
use std::sync::{Arc, Weak};

/// A built-in protocol: its exact label and its server, one call per accepted stream.
pub(crate) struct Protocol {
    pub label: &'static [u8],
    pub serve: fn(Node, Connection, Stream) -> BoxFuture<'static, Result<()>>,
}

/// Every built-in protocol, in the order a hello announces them.
pub(crate) static PROTOCOLS: &[Protocol] = &[
    Protocol { label: wire::CONTROL, serve: |node, conn, stream| control::serve(node, conn, stream).boxed() },
    Protocol { label: wire::SESSION, serve: |node, conn, stream| session::serve(node, conn, stream).boxed() },
    Protocol { label: wire::FOLDER, serve: |node, conn, stream| folder::serve(node, conn, stream).boxed() },
];

/// The requester side of a granted protocol: dials `label`, sends `opening` and presents this node's grants.
pub(crate) async fn open(node: &Node, peer: NodeId, label: &[u8], opening: &impl prost::Message) -> Result<(Connection, Stream)> {
    let conn = node.dial(peer, label).await?;
    let mut stream = conn.open_stream().await?;
    wire::send(&mut stream.send, opening).await?;
    node.0.grants.present(peer, &mut stream).await?;
    Ok((conn, stream))
}

/// Serves each stream a connection accepts with `serve` on its own task while the node lives.
pub(crate) fn handler<F>(node: Weak<Inner>, serve: F) -> Handler
where F: Fn(Node, Connection, Stream) -> BoxFuture<'static, Result<()>> + Send + Sync + 'static {
    let serve = Arc::new(serve);
    Arc::new(move |conn: Connection| {
        let (node, serve) = (node.clone(), Arc::clone(&serve));
        async move {
            while let Ok(stream) = conn.accept_stream().await {
                let Some(inner) = node.upgrade() else { return };
                let (serve, conn) = (Arc::clone(&serve), conn.clone());
                tokio::spawn(async move {
                    let peer = conn.remote();
                    if let Err(error) = serve(Node(inner), conn, stream).await {
                        tracing::debug!(%peer, %error, "peer stream ended");
                    }
                });
            }
        }
        .boxed()
    })
}
