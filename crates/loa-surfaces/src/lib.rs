//! Surfaces: browser tabs, documents and VNC endpoints the agent and the user look at and drive, served by the
//! [`SurfaceHub`] with the `surface_*` tools; `proto` (feature `remote-video`) carries them across the network.

pub mod browser;
pub mod docs;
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

use loa_contracts::surface::{SurfaceMode, SurfaceUri};
use loa_util::error::{Errc, Error, Result};

/// Maps a foreign error to an [`Error`] with `code` and its message.
pub(crate) trait OrErr<T> {
    fn or_err(self, code: Errc) -> Result<T>;
}

impl<T, E: std::fmt::Display> OrErr<T> for std::result::Result<T, E> {
    fn or_err(self, code: Errc) -> Result<T> {
        self.map_err(|e| Error::new(code, e.to_string()))
    }
}

pub(crate) fn not_found(uri: &SurfaceUri) -> Error {
    Error::new(Errc::NotFound, format!("no surface {uri}"))
}

/// What a surface in `mode` answers a request only the other mode serves.
pub(crate) fn mode_error(uri: &SurfaceUri, mode: SurfaceMode) -> Error {
    Error::new(Errc::Unsupported, format!("{uri} is a {} surface", mode.as_str()))
}
