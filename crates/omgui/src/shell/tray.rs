use std::cell::RefCell;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::OnceLock;
use std::time::Duration;

use iced::{Subscription, Task, window};
use tray_icon::menu::{Menu, MenuEvent, MenuItem};
use tray_icon::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, WAIT_OBJECT_0,
};
use windows_sys::Win32::System::Threading::{CreateEventW, SetEvent, WaitForSingleObject};

use super::windows::{self, Msg};
use crate::app::{App, Message};

// The primary process keeps the named event open for the lifetime of the daemon.
static WAKE: OnceLock<usize> = OnceLock::new();
thread_local! { static ICON: RefCell<Option<(TrayIcon, usize)>> = const { RefCell::new(None) }; }

const OPEN: &str = "omgui.open";
const QUIT: &str = "omgui.quit";

pub fn primary() -> std::io::Result<bool> {
    let mut hash = DefaultHasher::new();
    omgui_util::fs::data_dir("omgui").hash(&mut hash);
    let name: Vec<u16> = format!("Local\\OMGUI.Wake.{:016x}", hash.finish())
        .encode_utf16()
        .chain([0])
        .collect();
    let handle = unsafe { CreateEventW(std::ptr::null(), 0, 0, name.as_ptr()) };
    let status = unsafe { GetLastError() };
    if handle.is_null() {
        return Err(std::io::Error::from_raw_os_error(status as i32));
    }
    if status == ERROR_ALREADY_EXISTS {
        let sent = unsafe { SetEvent(handle) };
        let error = std::io::Error::last_os_error();
        unsafe { CloseHandle(handle) };
        if sent == 0 {
            return Err(error);
        }
        return Ok(false);
    }
    let _ = WAKE.set(handle as usize);
    Ok(true)
}

fn create_icon(count: usize) -> Result<(), String> {
    ICON.with_borrow_mut(|tray| {
        if tray.is_none() {
            let (rgba, width, height) = windows::icon_rgba();
            let icon =
                tray_icon::Icon::from_rgba(rgba, width, height).map_err(|e| e.to_string())?;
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
            *tray = Some((icon, count));
        }
        Ok(())
    })
}

fn tooltip(count: usize) -> String {
    let noun = if count == 1 { "session" } else { "sessions" };
    format!("OMGUI — {count} {noun} running")
}

fn busy_sessions(app: &App) -> usize {
    app.sessions
        .open
        .values()
        .filter(|s| s.is_local() && s.busy())
        .count()
}

pub(super) fn active_work(app: &App) -> (usize, usize) {
    let agents = app
        .sessions
        .open
        .iter()
        .filter(|(_, session)| session.is_local() && session.harness.is_some())
        .map(|(id, _)| crate::sessions::running_subagents(app, id))
        .sum();
    (busy_sessions(app), agents)
}

pub(super) fn prepare(app: &App, id: window::Id) -> Task<Message> {
    let count = busy_sessions(app);
    // Tray Win32 messages must be dispatched by the same thread that owns the icon.
    window::run(id, move |_| create_icon(count)).map(move |result| own(Msg::TrayReady(id, result)))
}

pub(super) fn first_close() -> Task<Message> {
    Task::perform(
        async {
            let _ = tokio::task::spawn_blocking(|| {
                notify_rust::Notification::new()
                    .appname("omgui")
                    .summary("OMGUI is still running in the system tray")
                    .show()
            })
            .await;
        },
        |_| Message::Tick,
    )
}

pub(crate) fn restore(app: &mut App) -> Task<Message> {
    if let Some(id) = app.shell.windows.main {
        window::minimize(id, false).chain(window::gain_focus(id))
    } else {
        windows::open_main(app)
    }
}

fn own(message: Msg) -> Message {
    Message::Shell(super::Msg::Window(message))
}

pub(super) fn subscription() -> Subscription<Message> {
    iced::time::every(Duration::from_millis(200)).map(|_| own(Msg::TrayPoll))
}

pub(super) fn poll(app: &mut App) -> Task<Message> {
    let mut open = WAKE
        .get()
        .is_some_and(|handle| unsafe { WaitForSingleObject(*handle as _, 0) } == WAIT_OBJECT_0);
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
    if open { restore(app) } else { Task::none() }
}
