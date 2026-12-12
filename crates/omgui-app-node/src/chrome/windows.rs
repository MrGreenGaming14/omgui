//! Apply shared theme colours to a native Windows caption without replacing the title bar.
use windows_sys::Win32::{Foundation::HWND, Graphics::Dwm::{
    DWMWA_BORDER_COLOR, DWMWA_CAPTION_COLOR, DWMWA_COLOR_DEFAULT, DWMWA_TEXT_COLOR,
    DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute,
}};

/// `hwnd` must be the handle of the calling application's live top-level window.
/// Colours are COLORREF (0x00bbggrr); None restores the system default.
pub(super) fn caption_colours(hwnd: isize, background: Option<u32>, foreground: Option<u32>, border: Option<u32>, dark: bool) {
    let set = |attribute: i32, value: u32| {
        // DWM consumes the DWORD synchronously and ignores unsupported attributes.
        unsafe { DwmSetWindowAttribute(hwnd as HWND, attribute as u32, (&value as *const u32).cast(), size_of::<u32>() as u32) >= 0 }
    };
    if set(DWMWA_CAPTION_COLOR, background.unwrap_or(DWMWA_COLOR_DEFAULT)) {
        set(DWMWA_TEXT_COLOR, foreground.unwrap_or(DWMWA_COLOR_DEFAULT));
        set(DWMWA_BORDER_COLOR, border.unwrap_or(DWMWA_COLOR_DEFAULT));
    } else {
        set(DWMWA_USE_IMMERSIVE_DARK_MODE, u32::from(dark));
    }
}
