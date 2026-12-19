use omgui_util_api::error::{Errc, Error, Result, err};
use tokio_util::sync::CancellationToken;

pub async fn detached<T: Send + 'static, F: Future<Output = Result<T>> + Send + 'static>(work: impl FnOnce(CancellationToken) -> F) -> Result<T> {
    let cancel = CancellationToken::new();
    let _guard = cancel.clone().drop_guard();
    tokio::spawn(work(cancel)).await.map_err(join_error)?
}

pub fn join_error(error: tokio::task::JoinError) -> Error {
    err(if error.is_cancelled() { Errc::Cancelled } else { Errc::Internal }, error.to_string())
}
