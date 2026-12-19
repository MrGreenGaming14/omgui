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

pub use chrome::{BrowserConfig, VIRTUAL_DISPLAY_UNAVAILABLE, browser_label, chrome_candidates, find_chrome, find_xvfb};
pub use server::BrowserServer;
#[cfg(target_os = "linux")]
pub use server::bootstrap_chromium;
pub use structured::{Bounds, OutlineNode, PageInfo};
pub use tab::Tab;

use omgui_util_api::error::{Errc, Error};

const FRAME_BACKLOG: usize = 8;

pub const SERVER_NAME: &str = "browser";

fn cdp(e: chromiumoxide::error::CdpError) -> Error {
    omgui_util::error::err(Errc::Io, format!("chrome devtools protocol: {e}"))
}

#[cfg(target_os = "linux")]
fn display_error(e: impl std::fmt::Display) -> Error {
    omgui_util::error::err(Errc::Io, format!("virtual display: {e}"))
}
