//! Chrome tabs as pixel surfaces `surface://browser/<tab>`, driven over CDP: frames from Chrome's screencast on a
//! headless browser, or from a headed browser on an Xvfb display captured raw; [`Tab`] also reads pages for the agent.

mod chrome;
mod input;
mod screencast;
mod server;
mod structured;
mod tab;
#[cfg(target_os = "linux")]
mod x11;
#[cfg(target_os = "linux")]
mod xvfb;

pub use chrome::{BrowserConfig, VIRTUAL_DISPLAY_UNAVAILABLE, chrome_candidates, find_chrome, find_xvfb};
pub use server::BrowserServer;
pub use structured::{Bounds, OutlineNode, PageInfo};
pub use tab::Tab;

use loa_util::error::{Errc, Error};

/// Frames a slow viewer may fall behind before it loses the oldest.
const FRAME_BACKLOG: usize = 8;

/// Server part of every browser surface uri.
pub const SERVER_NAME: &str = "browser";

fn cdp(e: chromiumoxide::error::CdpError) -> Error {
    Error::new(Errc::Io, format!("chrome devtools protocol: {e}"))
}

fn display_error(e: impl std::fmt::Display) -> Error {
    Error::new(Errc::Io, format!("virtual display: {e}"))
}
