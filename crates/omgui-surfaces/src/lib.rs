pub mod browser;
pub mod docs;
pub mod feed;
mod hub;
pub mod pixels;
pub mod vnc;

pub use hub::{
    CaptureMode, HubConfig, HubEvent, Listed, McpEndpoint, Opened, Origin, SERVER_PREFIX, SurfaceHub, VirtualDisplaySetup,
    dom, normalize_url, visible_to,
};

use omgui_contracts_base::surface::{SurfaceMode, SurfaceUri};
use omgui_util_api::error::{Errc, Error};

pub(crate) fn protocol(message: impl Into<String>) -> Error {
    omgui_util::error::err(Errc::Protocol, message)
}

pub(crate) fn not_found(uri: &SurfaceUri) -> Error {
    omgui_util::error::err(Errc::NotFound, format!("no surface {uri}"))
}

pub(crate) fn mode_error(uri: &SurfaceUri, mode: SurfaceMode) -> Error {
    omgui_util::error::err(Errc::Unsupported, format!("{uri} is a {} surface", mode.as_str()))
}
