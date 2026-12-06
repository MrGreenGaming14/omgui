//! Orderly exit: stop child processes before iced drops its tokio runtime, whose shutdown waits for their pipe reads.
use omgui_ui_session::sessions::StateAccess as _;
use omgui_ui_core::app::{App, Message};
use iced::Task;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

static QUITTING: AtomicBool = AtomicBool::new(false);
static RELAUNCH: AtomicBool = AtomicBool::new(false);
const GRACE: Duration = Duration::from_secs(2);
const WATCHDOG: Duration = Duration::from_secs(5);

/// Set by the launcher on the build it hands off to, so a restart goes back through the
/// launcher, which picks whichever build the updater made active (newer or rolled back).
pub const LAUNCHER_ENV: &str = "OMGUI_LAUNCHER";

pub(crate) fn quit(app: &mut App) -> Task<Message> {
    if QUITTING.swap(true, Ordering::SeqCst) { return Task::none(); }
    // Unsaved project page edits would otherwise be lost with the process.
    drop(omgui_ui_settings::settings::projects::flush(app));
    let _ = std::thread::Builder::new().name("quit-watchdog".into()).spawn(|| {
        std::thread::sleep(WATCHDOG);
        relaunch_if_requested();
        std::process::exit(0);
    });
    let harnesses: Vec<_> = app.sessions().open.values().filter_map(|session| session.harness.clone()).collect();
    let (mcp, netd) = (app.services.node.mcp.clone(), app.services.netd.clone());
    let terminals = cfg!(target_os = "linux") && omgui_ui_terminal::terminal::close_for_quit(app);
    Task::future(async move {
        let sessions = futures::future::join_all(harnesses.iter().map(|harness| tokio::time::timeout(GRACE, harness.shutdown())));
        let terminal_grace = async {
            if terminals { tokio::time::sleep(Duration::from_secs(1)).await; }
        };
        let _ = tokio::join!(sessions, tokio::time::timeout(GRACE, mcp.shutdown()), terminal_grace);
        netd.shutdown().await;
        omgui_util::workload::shutdown();
    }).discard().chain(iced::exit())
}

/// Quits like [`quit`], then starts the app again once this process has let go of it.
pub(crate) fn restart(app: &mut App) -> Task<Message> {
    RELAUNCH.store(true, Ordering::SeqCst);
    quit(app)
}

/// Starts the app again when a restart was requested; runs at most once. On Unix this replaces
/// the process and only returns on failure.
pub fn relaunch_if_requested() {
    if !RELAUNCH.swap(false, Ordering::SeqCst) {
        return;
    }
    let launcher = std::env::var_os(LAUNCHER_ENV).map(std::path::PathBuf::from).or_else(|| std::env::current_exe().ok());
    let Some(launcher) = launcher else {
        eprintln!("restart: can't find this app's executable");
        return;
    };
    let mut command = std::process::Command::new(&launcher);
    command.args(std::env::args_os().skip(1)).env_remove(omgui_updater::HANDOFF_ENV).env_remove(LAUNCHER_ENV);
    #[cfg(unix)]
    let error = std::os::unix::process::CommandExt::exec(&mut command);
    #[cfg(not(unix))]
    let error = match command.spawn() {
        Ok(_) => return,
        Err(error) => error,
    };
    eprintln!("restart: can't start {} again: {error}", launcher.display());
}
