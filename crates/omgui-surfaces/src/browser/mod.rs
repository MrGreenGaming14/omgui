pub mod mcp_app;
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
#[cfg(all(test, unix))]
#[path = "../../../../experiments/astryx-workspace/exercise.rs"]
mod astryx_workspace;

pub use chrome::{BrowserConfig, VIRTUAL_DISPLAY_UNAVAILABLE, browser_label, chrome_candidates, find_chrome, find_xvfb};
pub use server::BrowserServer;
#[cfg(target_os = "linux")]
pub use server::bootstrap_chromium;
pub use structured::{Bounds, OutlineNode, PageInfo};
pub use tab::Tab;

use omgui_util::error::{Errc, Error};

const FRAME_BACKLOG: usize = 8;

pub const SERVER_NAME: &str = "browser";

fn cdp(e: chromiumoxide::error::CdpError) -> Error {
    Error::new(Errc::Io, format!("chrome devtools protocol: {e}"))
}

fn display_error(e: impl std::fmt::Display) -> Error {
    Error::new(Errc::Io, format!("virtual display: {e}"))
}
