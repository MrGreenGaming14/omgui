mod windows;

use napi::bindgen_prelude::BufferSlice;
use napi::{Error, Result, Status};
use napi_derive::napi;

/// Only Electron's main process supplies a BrowserWindow handle; this API is not exposed over IPC.
#[napi]
pub(crate) fn theme_window_caption(handle: BufferSlice<'_>, bg: Option<u32>, fg: Option<u32>, border: Option<u32>, dark: bool) -> Result<()> {
    let bytes = handle.as_ref().try_into().map_err(|_| Error::new(Status::InvalidArg, "Invalid native window handle"))?;
    windows::caption_colours(isize::from_ne_bytes(bytes), bg, fg, border, dark);
    Ok(())
}
