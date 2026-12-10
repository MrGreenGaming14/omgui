//! Native Win32 application of window chrome and effects.
//!
//! Every `unsafe` call for window effects lives here. `sync_effects` in the
//! parent module decides *what* to apply (caption colours, border, opacity,
//! system backdrop); this module knows *how*.

use std::ffi::c_void;
use std::mem::size_of;

use iced::window::Window;
use iced::window::raw_window_handle::RawWindowHandle;
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::Graphics::Dwm::{
    DWMSBT_AUTO, DWMSBT_MAINWINDOW, DWMSBT_TABBEDWINDOW, DWMSBT_TRANSIENTWINDOW, DWMWA_BORDER_COLOR,
    DWMWA_CAPTION_COLOR, DWMWA_COLOR_DEFAULT, DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_TEXT_COLOR,
    DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GWL_EXSTYLE, GetWindowLongPtrW, LWA_ALPHA, SetLayeredWindowAttributes, SetWindowLongPtrW,
    WS_EX_LAYERED,
};

use super::{AppliedEffects, opacity_alpha};
use omgui_ui_kit::theme::Backdrop;

/// The HWND behind an iced window, if it is a Win32 surface.
fn hwnd(window: &dyn Window) -> Option<HWND> {
    match window.window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(win32) => Some(win32.hwnd.get() as HWND),
        _ => None,
    }
}

/// Applies `effects` to `window`. A window without a Win32 handle is skipped.
pub(super) fn apply(window: &dyn Window, effects: &AppliedEffects) {
    let Some(hwnd) = hwnd(window) else { return };
    colours(hwnd, effects);
    opacity(hwnd, effects.opacity);
    backdrop(hwnd, effects.backdrop);
}

fn set_dwm<T>(hwnd: HWND, attribute: i32, value: T) -> bool {
    // SAFETY: `value` outlives the call and `size_of::<T>()` is its exact size; DWM
    // reads the attribute payload only for the duration of the call.
    unsafe { DwmSetWindowAttribute(hwnd, attribute as u32, (&value as *const T).cast::<c_void>(), size_of::<T>() as u32) >= 0 }
}

/// Caption background/text and border colours. Windows 11 (22H2+) understands
/// the `DWMWA_*_COLOR` attributes; on older builds DWM rejects them and the
/// immersive dark-mode toggle (Windows 10 1809+) is the only caption option.
/// Unset colours restore the system default.
fn colours(hwnd: HWND, effects: &AppliedEffects) {
    let colour = |value: Option<u32>| value.unwrap_or(DWMWA_COLOR_DEFAULT);
    let accepted = set_dwm(hwnd, DWMWA_CAPTION_COLOR, colour(effects.caption_bg));
    if accepted {
        set_dwm(hwnd, DWMWA_TEXT_COLOR, colour(effects.caption_fg));
        set_dwm(hwnd, DWMWA_BORDER_COLOR, colour(effects.border));
    } else {
        set_dwm(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, effects.dark_mode as i32);
    }
}

/// Whole-window opacity via `WS_EX_LAYERED`; the style is removed at 1.0 so the
/// window behaves exactly like an ordinary top-level window again.
fn opacity(hwnd: HWND, opacity: f32) {
    // SAFETY: `hwnd` is a live window of this process; these calls only read and
    // write its extended style and layered attributes.
    unsafe {
        let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let layered = style & WS_EX_LAYERED as isize != 0;
        if opacity >= 1.0 {
            if layered {
                SetWindowLongPtrW(hwnd, GWL_EXSTYLE, style & !(WS_EX_LAYERED as isize));
            }
            return;
        }
        if !layered {
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, style | WS_EX_LAYERED as isize);
        }
        SetLayeredWindowAttributes(hwnd, 0, opacity_alpha(opacity), LWA_ALPHA);
    }
}

/// DWM system backdrop. `backdrop_supported` keeps non-`None` values dormant
/// until the renderer is shown to composite with alpha; `None` always resets
/// the backdrop type so removing the key restores the default.
fn backdrop(hwnd: HWND, backdrop: Backdrop) {
    let kind = match backdrop {
        Backdrop::None | Backdrop::Blur => DWMSBT_AUTO,
        Backdrop::Mica => DWMSBT_MAINWINDOW,
        Backdrop::MicaAlt => DWMSBT_TABBEDWINDOW,
        Backdrop::Acrylic => DWMSBT_TRANSIENTWINDOW,
    };
    set_dwm(hwnd, DWMWA_SYSTEMBACKDROP_TYPE, kind);
}
