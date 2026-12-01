//! The app driven headless over a scripted harness: routing tables and the session lifecycle.

use std::sync::Arc;
use std::time::{Duration, Instant};

use iced::futures::channel::mpsc;
use iced::futures::{FutureExt, StreamExt};
use iced::keyboard::key::{Named, NativeCode, Physical};
use iced::keyboard::{self, Key, Modifiers};
use iced::widget::text_editor::{Action, Edit};
use iced::{Size, Task};
use iced_futures::subscription::{Tracker, into_recipes};
use iced_runtime::Action as RuntimeAction;
use loa_contracts::harness::Adapter;
use loa_harness::omp::account::OmpLaunch;
use loa_harness::testing::ScriptedAdapter;
use loa_models::service::FilesSource;
use loa_settings::models::files::OmpFiles;
use loa_settings::models::login::UrlOpener;
use loa_trust::NodeIdentity;
use loa_util::error::{Errc, Result, fail};
use tempfile::TempDir;
use tokio::runtime::Runtime;

use super::*;
use crate::services::{Dirs, Harnesses, NodeServices, Parts, models_parts};
use crate::chat::composer;
use crate::shell::palette::{CommandId, Platform};
use crate::shell::windows::{self, Overlay, SettingsTab};

const PATIENCE: Duration = Duration::from_secs(10);

fn key_event(key: Key, modifiers: Modifiers) -> keyboard::Event {
    let physical_key = Physical::Unidentified(NativeCode::Unidentified);
    keyboard::Event::KeyPressed { modified_key: key.clone(), key, physical_key, location: keyboard::Location::Standard, modifiers, repeat: false, text: None }
}

/// The app on a scripted harness in a temp home, with tasks and subscriptions run on its own runtime.
pub(crate) struct TestApp {
    pub app: App,
    pub harness: ScriptedAdapter,
    dir: TempDir,
    runtime: Arc<Runtime>,
    tracker: Tracker,
    feed: (mpsc::Sender<Message>, mpsc::Receiver<Message>),
}

impl App {
    /// An app on harness `id` in a fresh home, as tests drive it.
    pub(crate) fn test(id: &'static str) -> TestApp {
        let capabilities = loa_contracts::harness::Capabilities::builder().host_tools().mcp_servers().build();
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("a runtime");
        TestApp::open(Arc::new(runtime), ScriptedAdapter::new(id).capabilities(capabilities), "testhost", tempfile::tempdir().expect("a temp dir"))
    }
}

impl TestApp {
    fn open(runtime: Arc<Runtime>, harness: ScriptedAdapter, name: &str, dir: TempDir) -> Self {
        let dirs = Dirs::new(dir.path().join("loa"));
        let config = loa_settings::app::ConfigStore::in_dir(&dirs.data);
        let mut settings = config.load().expect("the default config");
        settings.network.discovery.mdns = false;
        settings.network.discovery.tailscale = false;
        config.save(&settings).expect("config saved");
        let mut harnesses = Harnesses::default();
        let id = harness.harness();
        harnesses.add_adapter(Arc::new(harness.clone()), id, true, None, None);
        let identity = NodeIdentity::from_secret_bytes(&[name.len() as u8; 32]);
        let node = NodeServices::open(identity, name.to_owned(), loa_trust::KeySource::Memory { reason: "test".into() }, &dirs.data).expect("the node");
        let launch = OmpLaunch { executable: dir.path().join("no-omp"), cwd: None, env: Vec::new() };
        let models = loa_models::service::Parts { files: FilesSource::Fixed(OmpFiles::new(dir.path().join("omp"))), validator: Arc::new(NoOmp), ..models_parts(launch, &Harnesses::default()) };
        let summarize: loa_contracts::Summarize = Arc::new(|_: String, _: String| -> futures::future::BoxFuture<'static, Result<String>> { Box::pin(async { fail::<String>(Errc::Unsupported, "no model calls in tests") }) });
        let parts = Parts { harnesses, models, summarizer: Arc::new(move |_: Option<&str>| (Arc::clone(&summarize), None::<String>)), home: dir.path().join("home"), opener: Arc::new(NoBrowser), omp: dir.path().join("omp-usage") };
        let services = Services::assemble(node, dirs, dir.path().to_owned(), parts).expect("services");
        let entered = runtime.enter();
        // Startup tasks reach outside the test: dropped, Recents read here instead.
        let (app, startup) = App::build(services);
        drop((startup, entered));
        let mut test = Self { app, harness, dir, runtime, tracker: Tracker::new(), feed: mpsc::channel(256) };
        let (rows, problems, empty) = crate::sessions::scan(&test.app.services.library);
        test.send(Message::Sessions(sessions::Msg::Stored { rows, problems, empty }));
        test
    }

    /// The app started again over the same home.
    fn reopen(self) -> Self {
        let Self { app, harness, dir, runtime, tracker, .. } = self;
        let name = app.services.node.label.clone();
        {
            let _entered = runtime.enter();
            drop((app, tracker));
        }
        runtime.block_on(async { tokio::time::sleep(Duration::from_millis(5)).await });
        Self::open(runtime, harness, &name, dir)
    }

    pub(crate) fn send(&mut self, message: Message) {
        let task = {
            let _entered = self.runtime.enter();
            self.app.update(message)
        };
        self.run(task);
    }

    fn run(&mut self, task: Task<Message>) {
        let mut pending = vec![task];
        while let Some(task) = pending.pop() {
            let Some(stream) = iced_runtime::task::into_stream(task) else { continue };
            let outputs = self.runtime.block_on(async {
                let outputs = stream.filter_map(|action| async move {
                    match action {
                        RuntimeAction::Output(message) => Some(message),
                        _ => None,
                    }
                });
                tokio::time::timeout(PATIENCE, outputs.collect::<Vec<_>>()).await.expect("the task finished")
            });
            let _entered = self.runtime.enter();
            pending.extend(outputs.into_iter().map(|message| self.app.update(message)));
        }
    }

    pub(crate) fn command(&mut self, id: &str) { self.send(Message::Run(id.to_owned())) }

    fn type_text(&mut self, text: &str) {
        for c in text.chars() {
            self.send(Message::Chat(chat::Msg::Composer(composer::Message::Edit(Action::Edit(Edit::Insert(c))))));
        }
    }

    pub(crate) fn prompt(&mut self, text: &str) {
        self.type_text(text);
        self.send(Message::Chat(chat::Msg::Composer(composer::Message::Submit)));
    }

    fn key(&mut self, key: Key, modifiers: Modifiers) { self.send(Message::Key(key_event(key, modifiers))) }

    fn pump_feeds(&mut self) {
        let _entered = self.runtime.enter();
        let futures = self.tracker.update(into_recipes(self.app.subscription()).into_iter(), self.feed.0.clone());
        for future in futures {
            self.runtime.spawn(future);
        }
        let messages = self.runtime.block_on(async {
            tokio::time::sleep(Duration::from_millis(5)).await;
            let mut messages = Vec::new();
            while let Some(Some(message)) = self.feed.1.next().now_or_never() {
                messages.push(message);
            }
            messages
        });
        messages.into_iter().for_each(|message| self.send(message));
    }

    pub(crate) fn until(&mut self, what: &str, done: impl Fn(&App) -> bool) {
        let deadline = Instant::now() + PATIENCE;
        while !done(&self.app) {
            assert!(Instant::now() < deadline, "timed out waiting until {what}");
            self.pump_feeds();
        }
    }

    /// Starts a session with `text` and waits for its turn to end.
    pub(crate) fn session(&mut self, text: &str) -> String {
        if let Some(prev) = self.active().map(str::to_owned) {
            self.command("session.new");
            self.until("a new session is active", |app| app.sessions.active.as_ref().is_some_and(|id| id.as_str() != prev));
        }
        self.prompt(text);
        self.until("the session ran", |app| app.sessions.active().is_some_and(|s| s.harness.is_some() && crate::sessions::turns(&s.dom).next().is_some() && !s.busy()));
        self.active().expect("an active session").to_owned()
    }

    fn active(&self) -> Option<&str> { self.app.sessions.active.as_ref().map(|id| id.as_str()) }
    fn notice(&self) -> &str { self.app.shell.notice.as_deref().unwrap_or_default() }
    fn composer(&self) -> String { self.app.chat.composer.text() }
}

struct NoBrowser;

impl UrlOpener for NoBrowser {
    fn open_url(&self, url: &str) -> Result<()> { fail(Errc::Unsupported, format!("no browser in tests: {url}")) }
}

struct NoOmp;

#[async_trait::async_trait]
impl loa_settings::models::files::SettingsValidator for NoOmp {
    async fn check_config(&self, _: &str, _: &[(String, serde_json::Value)]) -> Result<()> { Ok(()) }
    async fn check_models(&self, _: &str) -> Result<()> { Ok(()) }
}

#[test]
fn keymap_chords_run_app_commands() {
    let keymap = crate::commands::keymap(Platform::Other);
    let char = |c: &str, m| key_event(Key::Character(c.into()), m);
    let named = |n, m| key_event(Key::Named(n), m);
    let table = [
        (char("k", Modifiers::CTRL), "palette.toggle"),
        (char("b", Modifiers::CTRL), "panel.toggle"),
        (char("a", Modifiers::ALT), "panel.agents"),
        (char("n", Modifiers::CTRL), "session.new"),
        (char("l", Modifiers::CTRL), "composer.focus"),
        (char("/", Modifiers::CTRL), "keymap.show"),
        (char("f", Modifiers::CTRL | Modifiers::SHIFT), "sidebar.search"),
        (char("3", Modifiers::CTRL), "session.goto.3"),
        (char("2", Modifiers::CTRL | Modifiers::ALT), "panel.tab.2"),
        (named(Named::Tab, Modifiers::CTRL), "session.next"),
        (named(Named::PageDown, Modifiers::CTRL), "project.tab.next"),
        (named(Named::Escape, Modifiers::empty()), "session.interrupt"),
    ];
    for (event, id) in table {
        assert_eq!(keymap.resolve(&event).map(CommandId::as_str), Some(id));
        assert!(crate::commands::find(id).is_some(), "{id} has no command");
    }
}

#[test]
fn commands_slash_names_and_windows_route() {
    let mut test = App::test("fake");
    for id in ["panel.toggle", "tab.files", "theme.dark", "session.goto.x"] {
        test.app.shell.notice = None;
        test.command(id);
        assert!(!test.notice().starts_with("Unknown command") || id == "session.goto.x", "{id}: {}", test.notice());
    }
    assert_eq!(test.notice(), "Unknown command session.goto.x");
    test.command("nobody.here");
    assert_eq!(test.notice(), "Unknown command nobody.here");
    for (text, id) in [("/new", Some("session.new")), ("/model a/b", Some("sessions.model")), ("/nope", None)] {
        assert_eq!(crate::commands::find_slash(text).map(|(c, _)| c.id), id, "{text}");
    }
    let cases = [
        (windows::Msg::OpenSettings(SettingsTab::General), Some(Overlay::Settings(SettingsTab::General))),
        (windows::Msg::OpenUsage, Some(Overlay::Usage)),
        (windows::Msg::CloseOverlay, None),
    ];
    for (msg, overlay) in cases {
        test.send(Message::Shell(shell::Msg::Window(msg)));
        assert_eq!(test.app.shell.windows.overlay, overlay);
    }
    test.send(Message::Shell(shell::Msg::Sidebar(shell::sidebar::Msg::OpenPeers)));
    assert_eq!(test.app.shell.windows.overlay, Some(Overlay::Settings(SettingsTab::Peers)));
    test.key(Key::Named(Named::Escape), Modifiers::empty());
    assert_eq!(test.app.shell.windows.overlay, None, "Esc closes the window");
    test.send(Message::Shell(shell::Msg::Sidebar(shell::sidebar::Msg::Delete("peer:node/session".into()))));
    assert!(test.notice().starts_with("A peer's session is deleted on its own node"));
}

#[test]
fn prompt_round_trip_renders_the_reply() {
    let mut test = App::test("omp");
    test.session("hi");
    assert_eq!(test.harness.seen().prompts, ["hi"]);
    let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), Size::new(1280.0, 800.0), shell::view(&test.app));
    assert!(ui.find("ok").is_ok(), "the transcript shows the reply");
}

#[test]
fn sessions_keep_their_drafts_interrupt_and_survive_a_restart() {
    let mut test = App::test("fake");
    let first = test.session("hello");
    assert_eq!(test.harness.seen().prompts, ["hello"]);
    test.prompt("ask");
    test.until("the approval waits", |app| app.sessions.active().and_then(|s| crate::sessions::turn_status(&s.dom)) == Some("Waiting"));
    test.prompt("queued");
    test.type_text("typed");

    test.command("session.new");
    test.until("the new session is active", |app| app.sessions.active.as_ref().is_some_and(|id| id.as_str() != first));
    let second = test.active().unwrap().to_owned();
    assert_eq!(test.composer(), "", "a new session starts empty");
    test.type_text("second");
    test.send(Message::Shell(shell::Msg::OpenRecent(first.clone())));
    assert_eq!(test.composer(), "queued\n\ntyped", "the queue went back into the first session's own draft");
    // Esc dismisses the focused card first, then interrupts the turn.
    test.key(Key::Named(Named::Escape), Modifiers::empty());
    test.key(Key::Named(Named::Escape), Modifiers::empty());
    assert_eq!(test.harness.seen().interrupts, 1, "Esc interrupts the harness");
    test.send(Message::Shell(shell::Msg::OpenRecent(second.clone())));
    assert_eq!(test.composer(), "second");
    let delete = crate::sessions::delete(&mut test.app, &second);
    test.run(delete);
    assert!(test.app.sessions.get(&second).is_none_or(|s| s.draft.is_none()), "a deleted session's draft is dropped");

    let test = test.reopen();
    let recents: Vec<_> = shell::sidebar::recents(&test.app).iter().map(|s| s.id.clone()).collect();
    assert!(recents.contains(&first), "Recents reload the session: {recents:?} {}", test.notice());
    assert!(!test.app.sessions.running(&first), "disk recents are never marked running");
}

#[test]
fn outside_config_edits_reach_the_app_and_survive_its_saves() {
    let mut test = App::test("omp");
    let config = test.app.services.config.clone();
    // Each outside edit lengthens the file, so its stamp changes within the clock's resolution too.
    config.edit(|c| (c.pinned.insert("outside".into()), c.project_tabs = true)).unwrap();
    test.send(Message::Shell(shell::Msg::CheckConfig));
    assert!(test.app.shell.sidebar.pins.contains("outside") && test.app.shell.project_tabs, "the check applies the edit");
    config.edit(|c| c.pinned_projects.insert("outside".into())).unwrap();
    test.send(Message::Shell(shell::Msg::Sidebar(shell::sidebar::Msg::TogglePin("mine".into()))));
    let saved = config.load().unwrap();
    assert!(saved.pinned.contains("mine") && saved.pinned.contains("outside") && saved.pinned_projects.contains("outside"), "{saved:?}");
    assert!(test.app.shell.sidebar.pinned_projects.contains("outside"), "the app's save picks up the edit before it");
}
