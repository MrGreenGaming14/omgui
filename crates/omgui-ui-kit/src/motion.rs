//! The single switch for animation: the user's **Reduce motion** preference over the OS setting.
//!
//! `System` (the default, `None`) follows the OS; `On`/`Off` (`Some(true)`/`Some(false)`) override it.
//! The OS value is read lazily, cached, and re-read by [`refresh_system`] (the window calls it on focus).

#[derive(Clone, Copy)]
struct State {
    preference: Option<bool>,
    /// The cached OS setting; `None` until first needed.
    system: Option<bool>,
}

const FRESH: State = State { preference: None, system: None };

#[cfg(any(test, feature = "testing"))]
thread_local! {
    static STATE: std::cell::Cell<State> = const { std::cell::Cell::new(FRESH) };
}

#[cfg(not(any(test, feature = "testing")))]
static STATE: std::sync::Mutex<State> = std::sync::Mutex::new(FRESH);

fn load() -> State {
    #[cfg(any(test, feature = "testing"))]
    { STATE.with(std::cell::Cell::get) }
    #[cfg(not(any(test, feature = "testing")))]
    { *STATE.lock().unwrap_or_else(|e| e.into_inner()) }
}

fn update(change: impl FnOnce(&mut State)) {
    #[cfg(any(test, feature = "testing"))]
    {
        STATE.with(|state| {
            let mut next = state.get();
            change(&mut next);
            state.set(next);
        });
    }
    #[cfg(not(any(test, feature = "testing")))]
    { change(&mut STATE.lock().unwrap_or_else(|e| e.into_inner())) }
}

/// Sets the user's preference: `None` follows the system, `Some(true)` always reduces, `Some(false)` never does.
pub fn set_preference(p: Option<bool>) { update(|state| state.preference = p) }

/// The user's Reduce motion choice: `None` is System.
pub fn preference() -> Option<bool> { load().preference }

/// Re-reads the OS setting. Best effort: an unreadable setting counts as "not reduced".
pub fn refresh_system() {
    let system = query_system();
    update(|state| state.system = Some(system));
}

/// Whether motion is reduced right now: the preference if set, otherwise the OS setting.
pub fn reduced() -> bool {
    let state = load();
    if let Some(on) = state.preference { return on }
    if let Some(system) = state.system { return system }
    refresh_system();
    load().system.unwrap_or(false)
}

#[cfg(any(test, feature = "testing"))]
fn query_system() -> bool { false }

#[cfg(all(windows, not(any(test, feature = "testing"))))]
fn query_system() -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{SPI_GETCLIENTAREAANIMATION, SystemParametersInfoW};
    let mut enabled: i32 = 1;
    // SAFETY: `SPI_GETCLIENTAREAANIMATION` writes one BOOL through `pvparam`, which points at a live i32.
    let read = unsafe { SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, (&raw mut enabled).cast(), 0) };
    read != 0 && enabled == 0
}

#[cfg(all(not(windows), not(any(test, feature = "testing"))))]
fn query_system() -> bool {
    use omgui_util::workload::{Owner, track};

    let (program, args, reduced): (&str, &[&str], &str) = if cfg!(target_os = "macos") {
        ("defaults", &["read", "com.apple.universalaccess", "reduceMotion"], "1")
    } else {
        ("gsettings", &["get", "org.gnome.desktop.interface", "enable-animations"], "false")
    };
    let mut command = std::process::Command::new(program);
    command.args(args);
    if track(&mut command, Owner::Job("System motion preference".into())).is_err() { return false; }
    command.output().ok().filter(|out| out.status.success())
        .is_some_and(|out| String::from_utf8_lossy(&out.stdout).trim() == reduced)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn system(reduced: bool) { update(|state| state.system = Some(reduced)) }

    #[test]
    fn follows_the_system_until_a_preference_overrides_it() {
        set_preference(None);
        system(false);
        assert!(!reduced());
        system(true);
        assert!(reduced(), "the cached OS setting applies on System");
        set_preference(Some(false));
        assert!(!reduced(), "Off beats a reducing OS");
        system(false);
        set_preference(Some(true));
        assert!(reduced(), "On beats an animating OS");
        set_preference(None);
        assert!(!reduced(), "System follows the OS again");
    }

    #[test]
    fn the_system_value_is_cached_until_refreshed() {
        set_preference(None);
        system(true);
        assert!(reduced());
        refresh_system();
        assert!(!reduced(), "a refresh re-reads the OS (tests read `false`)");
    }
}
