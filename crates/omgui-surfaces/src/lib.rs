pub mod browser;
pub mod docs;
pub mod docker;
pub mod feed;
mod hub;
pub mod pixels;
#[cfg(feature = "remote-video")]
pub mod proto;
pub mod vnc;

pub use hub::{
    CaptureMode, HubConfig, HubEvent, Listed, McpEndpoint, Opened, Origin, SERVER_PREFIX, SurfaceHub, VirtualDisplaySetup,
    dom, normalize_url, visible_to,
};
#[cfg(feature = "remote-video")]
pub use hub::{RemoteVideo, VideoConfig};

use omgui_contracts_base::surface::{SurfaceMode, SurfaceUri};
use omgui_util::error::{Errc, Error};

pub(crate) fn protocol(message: impl Into<String>) -> Error {
    Error::new(Errc::Protocol, message)
}

pub(crate) fn not_found(uri: &SurfaceUri) -> Error {
    Error::new(Errc::NotFound, format!("no surface {uri}"))
}

pub(crate) fn mode_error(uri: &SurfaceUri, mode: SurfaceMode) -> Error {
    Error::new(Errc::Unsupported, format!("{uri} is a {} surface", mode.as_str()))
}
