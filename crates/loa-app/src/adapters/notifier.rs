//! Desktop notifications for the decision desk, through `notify-rust` (D-Bus on Linux).

use futures::future::BoxFuture;
use loa_core::{DecisionKind, NodeId};
use loa_util::error::{Errc, Error, Result};

/// A system notification about a session that needs input.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notice {
    pub session: String,
    pub session_title: Option<String>,
    pub decision: NodeId,
    pub kind: DecisionKind,
    /// The notification's title, e.g. "A session needs approval".
    pub heading: String,
    /// One line about what is asked: tool and command, question, title.
    pub summary: String,
}

/// Raises notifications under this app name, off the UI thread.
#[derive(Clone, Debug)]
pub struct DesktopNotifier(pub String);

impl DesktopNotifier {
    pub fn new(app_name: impl Into<String>) -> Self { Self(app_name.into()) }

    pub fn notify(&self, n: &Notice) -> BoxFuture<'static, Result<()>> {
        let mut notification = notify_rust::Notification::new();
        notification.appname(&self.0).summary(&n.heading).body(&n.summary);
        let failed = |e: &dyn std::fmt::Display| Error::new(Errc::Io, format!("system notification failed: {e}"));
        Box::pin(async move {
            #[cfg(all(unix, not(target_os = "macos")))]
            let shown = notification.show_async().await;
            // `show_async` does not exist on Windows and macOS: run the blocking `show` on its own thread.
            #[cfg(any(windows, target_os = "macos"))]
            let shown = {
                let (sender, receiver) = futures::channel::oneshot::channel();
                std::thread::spawn(move || {
                    let _ = sender.send(notification.show());
                });
                receiver.await.map_err(|e| failed(&e))?
            };
            shown.map(drop).map_err(|e| failed(&e))
        })
    }
}
