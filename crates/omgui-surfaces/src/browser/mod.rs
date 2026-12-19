pub mod mcp_app;
mod chrome;
mod input;
mod screencast;
mod server;
mod structured;
mod tab;
#[path = "../platform/mod.rs"]
pub(crate) mod platform;

pub use chrome::{BrowserConfig, browser_label, chrome_candidates, find_chrome, find_xvfb};
pub use server::BrowserServer;
pub use platform::*;
pub use structured::{Bounds, OutlineNode, PageInfo};
pub use tab::Tab;

use omgui_util_api::error::{Errc, Error};

const FRAME_BACKLOG: usize = 8;

pub const SERVER_NAME: &str = "browser";

fn cdp(e: chromiumoxide::error::CdpError) -> Error {
    omgui_util_api::error::err(Errc::Io, format!("chrome devtools protocol: {e}"))
}
