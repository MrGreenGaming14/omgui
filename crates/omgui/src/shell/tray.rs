use omgui_ui_session::sessions::StateAccess as _;
use std::cell::RefCell;
use std::ffi::c_void;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::Duration;

use iced::{Subscription, Task, window};
use tray_icon::menu::{Menu, MenuEvent, MenuItem};
use tray_icon::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use windows_sys::Win32::Foundation::{
    CloseHandle, WAIT_ABANDONED, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::System::Threading::{
    CreateEventW, CreateMutexW, EVENT_MODIFY_STATE, OpenEventW, ReleaseMutex, ResetEvent, SetEvent,
    WaitForSingleObject,
};

use super::windows;
use omgui_ui_core::shell::windows::Msg;
use omgui_ui_core::app::{App, Message};

/// Resolves a launch against the single-instance lock.
pub enum Launch {
    /// This process owns the lock and should start the daemon.
    Primary(Instance),
    /// The running instance acknowledged the wake and will show its window.
    Handled,
    /// The running instance holds the lock but never acknowledged the wake.
    Unresponsive,
}

/// Owns the single-instance lock; `main` holds it until the daemon exits.
pub struct Instance {
    mutex: usize,
}

impl Drop for Instance {
    fn drop(&mut self) {
        unsafe { ReleaseMutex(self.mutex as _) };
        close(self.mutex as _);
    }
}

// The primary keeps the wake event open for the lifetime of the daemon.
struct State {
    key: u64,
    wake: usize,
    requests: PathBuf,
}

static STATE: OnceLock<State> = OnceLock::new();
thread_local! { static ICON: RefCell<Option<(TrayIcon, usize)>> = const { RefCell::new(None) }; }

const OPEN: &str = "omgui.open";
const QUIT: &str = "omgui.quit";
const ACK_TIMEOUT: u32 = 2_000;
const TAKEOVER_TIMEOUT: u32 = 5_000;

pub fn primary() -> std::io::Result<Launch> {
    let key = instance_key();
    let mutex = create_mutex(&format!("Local\\OMGUI.Owner.{key:016x}"))?;
    match claim(mutex, 0) {
        Ok(true) => start(key, mutex),
        Ok(false) => secondary(key, mutex),
        Err(error) => {
            close(mutex);
            Err(error)
        }
    }
}

fn start(key: u64, mutex: *mut c_void) -> std::io::Result<Launch> {
    let wake = create_event(&wake_name(key))?;
    unsafe { ResetEvent(wake) };
    let requests = request_dir()?;
    std::fs::create_dir_all(&requests)?;
    let _ = STATE.set(State { key, wake: wake as usize, requests });
    Ok(Launch::Primary(Instance { mutex: mutex as usize }))
}

fn secondary(key: u64, mutex: *mut c_void) -> std::io::Result<Launch> {
    let pid = std::process::id();
    let ack = create_event(&ack_name(key, pid))?;
    let requests = request_dir()?;
    std::fs::create_dir_all(&requests)?;
    let request = requests.join(pid.to_string());
    std::fs::File::create(&request)?;
    let wake = create_event(&wake_name(key))?;
    if unsafe { SetEvent(wake) } == 0 {
        let error = std::io::Error::last_os_error();
        let _ = std::fs::remove_file(&request);
        close(ack);
        close(wake);
        close(mutex);
        return Err(error);
    }
    if unsafe { WaitForSingleObject(ack, ACK_TIMEOUT) } == WAIT_OBJECT_0 {
        let _ = std::fs::remove_file(&request);
        close(ack);
        close(wake);
        close(mutex);
        return Ok(Launch::Handled);
    }
    // No ack yet: the pending request stays visible while we wait for the lock to release.
    let claimed = match claim(mutex, TAKEOVER_TIMEOUT) {
        Ok(claimed) => claimed,
        Err(error) => {
            let _ = std::fs::remove_file(&request);
            close(ack);
            close(wake);
            close(mutex);
            return Err(error);
        }
    };
    let acknowledged = !claimed && unsafe { WaitForSingleObject(ack, 0) } == WAIT_OBJECT_0;
    let _ = std::fs::remove_file(&request);
    close(ack);
    close(wake);
    if claimed {
        return start(key, mutex);
    }
    close(mutex);
    Ok(if acknowledged { Launch::Handled } else { Launch::Unresponsive })
}

/// Identical spellings of the data directory hash alike, so one instance always wins.
fn instance_key() -> u64 {
    let dir = omgui_util::fs::data_dir("omgui");
    if let Some(dir) = &dir {
        let _ = std::fs::create_dir_all(dir);
    }
    let canonical = dir.as_ref().and_then(|dir| std::fs::canonicalize(dir).ok());
    let mut hash = DefaultHasher::new();
    if let Some(path) = canonical.as_ref().or(dir.as_ref()) {
        path.to_string_lossy().to_lowercase().hash(&mut hash);
    }
    hash.finish()
}

fn wake_name(key: u64) -> String {
    format!("Local\\OMGUI.Wake.{key:016x}")
}

fn ack_name(key: u64, pid: u32) -> String {
    format!("Local\\OMGUI.Ack.{key:016x}.{pid}")
}

fn request_dir() -> std::io::Result<PathBuf> {
    let dir = omgui_util::fs::data_dir("omgui").ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::NotFound, "OMGUI has no data directory")
    })?;
    Ok(dir.join("wake"))
}

fn create_event(name: &str) -> std::io::Result<*mut c_void> {
    let name: Vec<u16> = name.encode_utf16().chain([0]).collect();
    let handle = unsafe { CreateEventW(std::ptr::null(), 0, 0, name.as_ptr()) };
    if handle.is_null() {
        return Err(std::io::Error::last_os_error());
    }
    Ok(handle)
}

fn create_mutex(name: &str) -> std::io::Result<*mut c_void> {
    let name: Vec<u16> = name.encode_utf16().chain([0]).collect();
    let handle = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
    if handle.is_null() {
        return Err(std::io::Error::last_os_error());
    }
    Ok(handle)
}

/// A timeout means another thread owns the lock; a dead owner grants it as abandoned.
fn claim(mutex: *mut c_void, timeout: u32) -> std::io::Result<bool> {
    match unsafe { WaitForSingleObject(mutex, timeout) } {
        WAIT_OBJECT_0 | WAIT_ABANDONED => Ok(true),
        WAIT_TIMEOUT => Ok(false),
        _ => Err(std::io::Error::last_os_error()),
    }
}

fn close(handle: *mut c_void) {
    unsafe { CloseHandle(handle) };
}

#[link(name = "user32")]
unsafe extern "system" {
    fn MessageBoxW(hwnd: *mut c_void, text: *const u16, caption: *const u16, flags: u32) -> i32;
}

/// Shows a launch failure in a native dialog; a GUI-subsystem binary has no console.
pub fn report_launch(message: &str) {
    const MB_ICONWARNING: u32 = 0x30;
    const MB_SETFOREGROUND: u32 = 0x1_0000;
    let text: Vec<u16> = message.encode_utf16().chain([0]).collect();
    let caption: Vec<u16> = "OMGUI".encode_utf16().chain([0]).collect();
    unsafe { MessageBoxW(std::ptr::null_mut(), text.as_ptr(), caption.as_ptr(), MB_ICONWARNING | MB_SETFOREGROUND) };
}

/// Signals the per-launch acknowledgement events requested since the last wake.
fn acknowledge() {
    let Some(state) = STATE.get() else { return };
    let Ok(entries) = std::fs::read_dir(&state.requests) else { return };
    for entry in entries.flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else { continue };
        let name: Vec<u16> = ack_name(state.key, pid).encode_utf16().chain([0]).collect();
        let handle = unsafe { OpenEventW(EVENT_MODIFY_STATE, 0, name.as_ptr()) };
        if !handle.is_null() {
            unsafe { SetEvent(handle) };
            close(handle);
        }
        let _ = std::fs::remove_file(entry.path());
    }
}

fn create_icon(count: usize) -> Result<(), String> {
    ICON.with_borrow_mut(|tray| {
        let live = tray.as_mut().is_some_and(|(icon, old)| {
            icon.set_tooltip(Some(tooltip(count))).is_ok() && {
                *old = count;
                true
            }
        });
        if live {
            return Ok(());
        }
        *tray = None;
        let icon = build_icon(count)?;
        *tray = Some((icon, count));
        Ok(())
    })
}

fn build_icon(count: usize) -> Result<TrayIcon, String> {
    let (rgba, width, height) = windows::icon_rgba();
    let icon = tray_icon::Icon::from_rgba(rgba, width, height).map_err(|e| e.to_string())?;
    let menu = Menu::new();
    menu.append(&MenuItem::with_id(OPEN, "Open OMGUI", true, None))
        .map_err(|e| e.to_string())?;
    menu.append(&MenuItem::with_id(QUIT, "Quit", true, None))
        .map_err(|e| e.to_string())?;
    let icon = TrayIconBuilder::new()
        .with_icon(icon)
        .with_menu(Box::new(menu))
        .with_menu_on_left_click(false)
        .with_tooltip(tooltip(count))
        .build()
        .map_err(|e| e.to_string())?;
    // `build` succeeds even when Explorer rejects NIM_ADD; NIM_MODIFY fails in that case.
    icon.set_tooltip(Some(tooltip(count)))
        .map_err(|_| "the taskbar did not accept the tray icon".to_owned())?;
    Ok(icon)
}

fn tooltip(count: usize) -> String {
    let noun = if count == 1 { "session" } else { "sessions" };
    format!("OMGUI — {count} {noun} running")
}

fn busy_sessions(app: &App) -> usize {
    app.sessions()
        .open
        .values()
        .filter(|s| s.is_local() && s.busy())
        .count()
}

pub(crate) fn active_work(app: &App) -> (usize, usize) {
    let agents = app
        .sessions()
        .open
        .values()
        .filter(|session| session.is_local() && session.harness.is_some())
        .map(|session| omgui_ui_session::sessions::running_jobs(&session.dom, omgui_core::JobKind::Subagent).count())
        .sum();
    (busy_sessions(app), agents)
}

pub(super) fn prepare(app: &App, id: window::Id) -> Task<Message> {
    let count = busy_sessions(app);
    // Tray Win32 messages must be dispatched by the same thread that owns the icon.
    window::run(id, move |_| create_icon(count)).map(move |result| own(Msg::TrayReady(id, result)))
}

/// Shows the tray icon as soon as the main window exists, so it's there before the first close.
pub(super) fn show_at_start(id: window::Id) -> Task<Message> {
    window::run(id, |_| create_icon(0)).map(|result| own(Msg::TrayShown(result)))
}

pub(super) fn first_close() -> Task<Message> {
    Task::perform(
        async {
            tokio::task::spawn_blocking(|| {
                notify_rust::Notification::new()
                    .appname("omgui")
                    .summary("OMGUI is still running in the system tray")
                    .show()
                    .is_ok()
            })
            .await
            .unwrap_or(false)
        },
        |shown| own(Msg::TrayHint(shown)),
    )
}

pub(crate) fn restore(app: &mut App) -> Task<Message> {
    app.shell.windows.tray = false;
    let Some(id) = app.shell.windows.main else { return windows::open_main(app) };
    let detached: Vec<Task<Message>> = app.shell.windows.detached.iter()
        .map(|(detached, _)| window::set_mode(*detached, window::Mode::Windowed))
        .collect();
    Task::batch(detached)
        .chain(window::set_mode(id, window::Mode::Windowed))
        .chain(window::minimize(id, false))
        .chain(window::gain_focus(id))
}

fn own(message: Msg) -> Message {
    Message::Shell(super::Msg::Window(message))
}

pub(super) fn subscription() -> Subscription<Message> {
    iced::time::every(Duration::from_millis(200)).map(|_| own(Msg::TrayPoll))
}

pub(super) fn poll(app: &mut App) -> Task<Message> {
    let woken = STATE.get()
        .is_some_and(|state| unsafe { WaitForSingleObject(state.wake as _, 0) } == WAIT_OBJECT_0);
    let mut open = woken;
    let mut quit = false;
    for event in MenuEvent::receiver().try_iter() {
        open |= event.id.0 == OPEN;
        quit |= event.id.0 == QUIT;
    }
    open |= TrayIconEvent::receiver()
        .try_iter()
        .fold(false, |seen, event| {
            seen || matches!(
                event,
                TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                }
            )
        });
    let count = busy_sessions(app);
    ICON.with_borrow_mut(|tray| {
        if let Some((icon, old)) = tray
            && *old != count
            && icon.set_tooltip(Some(tooltip(count))).is_ok()
        {
            *old = count;
        }
    });
    if quit {
        return Task::done(own(Msg::TrayQuit));
    }
    if !open {
        return Task::none();
    }
    let restored = restore(app);
    if woken {
        restored.chain(Task::perform(async { acknowledge() }, |()| Message::Tick))
    } else {
        restored
    }
}
