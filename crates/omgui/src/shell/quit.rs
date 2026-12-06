//! Orderly exit: stop child processes before iced drops its tokio runtime, whose shutdown waits for their pipe reads.
use crate::app::{App, Message};
use iced::Task;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

static QUITTING: AtomicBool = AtomicBool::new(false);
const GRACE: Duration = Duration::from_secs(2);
const WATCHDOG: Duration = Duration::from_secs(5);

pub(crate) fn quit(app: &App) -> Task<Message> {
    if QUITTING.swap(true, Ordering::SeqCst) { return Task::none(); }
    let _ = std::thread::Builder::new().name("quit-watchdog".into()).spawn(|| {
        std::thread::sleep(WATCHDOG);
        std::process::exit(0);
    });
    let harnesses: Vec<_> = app.sessions.open.values().filter_map(|session| session.harness.clone()).collect();
    let (mcp, netd) = (app.services.node.mcp.clone(), app.services.netd.clone());
    Task::future(async move {
        let sessions = futures::future::join_all(harnesses.iter().map(|harness| tokio::time::timeout(GRACE, harness.shutdown())));
        let _ = tokio::join!(sessions, tokio::time::timeout(GRACE, mcp.shutdown()));
        netd.shutdown().await;
        // Release managed processes (including paused terminals) before iced joins its runtime.
        omgui_util::workload::shutdown();
    }).discard().chain(iced::exit())
}
