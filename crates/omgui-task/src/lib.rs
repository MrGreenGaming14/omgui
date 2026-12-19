use omgui_util_api::error::{Errc, Error, err};

pub fn join_error(error: tokio::task::JoinError) -> Error {
    err(if error.is_cancelled() { Errc::Cancelled } else { Errc::Internal }, error.to_string())
}
