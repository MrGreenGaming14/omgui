pub mod browser;
pub mod docs;
pub mod feed;
mod hub;
pub mod pixels;
pub mod stream;
pub mod vnc;

pub use hub::{
    CaptureMode, HubConfig, HubEvent, Listed, McpEndpoint, Opened, Origin, SERVER_PREFIX, SurfaceHub, VirtualDisplaySetup,
    dom, normalize_url, visible_to,
};

use omgui_base_api::surface::SurfaceUri;
use omgui_core_api::SurfaceMode;
use omgui_util_api::error::{Errc, Error};

pub(crate) fn protocol(message: impl Into<String>) -> Error {
    omgui_util_api::error::err(Errc::Protocol, message)
}

pub(crate) fn not_found(uri: &SurfaceUri) -> Error {
    omgui_util_api::error::err(Errc::NotFound, format!("no surface {uri}"))
}

pub(crate) fn mode_error(uri: &SurfaceUri, mode: SurfaceMode) -> Error {
    omgui_util_api::error::err(Errc::Unsupported, format!("{uri} is a {} surface", <&str>::from(mode)))
}
