//! The app driven headless for tests: [`TestApp`] runs tasks and the app's real subscriptions on a
//! tokio runtime over [`FakeHarness`] sessions.

use std::sync::Arc;
use std::time::{Duration, Instant};

use iced::futures::channel::mpsc;
use iced::futures::{FutureExt, StreamExt};
use iced::keyboard::key::{NativeCode, Physical};
use iced::keyboard::{self, Key, Modifiers};
use iced::widget::text_editor::{Action, Edit};
use iced::{Element, Size, Task};
use iced_futures::subscription::{Tracker, into_recipes};
use iced_runtime::Action as RuntimeAction;
use loa_contracts::harness::Adapter;
use loa_harness::omp::account::OmpLaunch;
use loa_harness::testing::ScriptedAdapter;
use loa_models::service::{FilesSource, Parts};
use loa_settings::models::files::OmpFiles;
use loa_settings::models::login::UrlOpener;
use loa_trust::NodeIdentity;
use loa_util::error::{Errc, Result, fail};
use tempfile::TempDir;
use tokio::runtime::Runtime;

use crate::app::{App, AppParts, Message, runtime_parts};
use crate::areas::Member;
use crate::runtime::harnesses::Harnesses;
use crate::services::{Dirs, NodeServices, Services, open_library};
use crate::session::composer;
use crate::shell::palette;

/// The scripted harness of [`TestApp`] sessions.
pub(crate) type FakeHarness = ScriptedAdapter;

/// How long [`TestApp::until`] waits.
const PATIENCE: Duration = Duration::from_secs(10);

/// The `omp` the Usage window runs: one account with a usable saved reset; resets spent are
/// appended to `<script>.spent`.
const OMP_USAGE: &str = r#"#!/bin/sh
case "$2" in
  --json) echo '{"generatedAt": 1, "reports": [{"provider": "anthropic", "metadata": {"orgName": "Personal", "credentialId": "c1"}, "resetCredits": {"availableCount": 2, "redeemableCount": 1}, "limits": [{"label": "Claude 7 Day", "window": {"id": "7d", "resetsAt": 9000}, "amount": {"usedFraction": 0.6}}]}]}' ;;
  reset) echo "$3" >> "$0.spent" ;;
esac
"#;

/// A key press of `key` with `modifiers`.
pub(crate) fn key_event(key: Key, modifiers: Modifiers) -> keyboard::Event {
    let physical_key = Physical::Unidentified(NativeCode::Unidentified);
    keyboard::Event::KeyPressed { modified_key: key.clone(), key, physical_key, location: keyboard::Location::Standard, modifiers, repeat: false, text: None }
}

/// The messages produced by clicking the widget labelled `label` in `view`.
pub(crate) fn click_label<'a, M>(view: impl Into<Element<'a, M>>, label: &str) -> Vec<M> {
    let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), Size::new(1280.0, 800.0), view);
    ui.click(label).unwrap_or_else(|e| panic!("no `{label}` to click: {e:?}"));
    ui.into_messages().collect()
}

pub(crate) struct TestApp {
    pub app: App,
    pub harness: FakeHarness,
    pub dir: TempDir,
    runtime: Arc<Runtime>,
    tracker: Tracker,
    feed: (mpsc::Sender<Message>, mpsc::Receiver<Message>),
}

impl TestApp {
    /// An app on harness `fake`, taking host tools and MCP servers.
    pub fn new() -> Self {
        let capabilities = loa_contracts::harness::Capabilities::builder().host_tools().mcp_servers().build();
        Self::with(FakeHarness::new("fake").capabilities(capabilities))
    }

    /// An app on `harness` in a fresh home, on its own runtime.
    pub fn with(harness: FakeHarness) -> Self {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("a runtime");
        Self::open(Arc::new(runtime), harness, "testhost", tempfile::tempdir().expect("a temp dir"))
    }

    /// The app started again over the same home, as after a restart.
    pub fn reopen(self) -> Self {
        let Self { app, harness, dir, runtime, tracker, .. } = self;
        let name = app.ctx.services.node.label.clone();
        // Cancelled subscriptions let go of their session writers once polled.
        {
            let _entered = runtime.enter();
            drop((app, tracker));
        }
        runtime.block_on(async { tokio::time::sleep(Duration::from_millis(5)).await });
        Self::open(runtime, harness, &name, dir)
    }

    fn open(runtime: Arc<Runtime>, harness: FakeHarness, name: &str, dir: TempDir) -> Self {
        let dirs = Dirs::new(dir.path().join("loa"));
        let config = loa_settings::app::ConfigStore::in_dir(&dirs.data);
        let mut settings = config.load().expect("the default config");
        settings.network.discovery.mdns = false;
        settings.network.discovery.tailscale = false;
        config.save(&settings).expect("config saved");
        let mut harnesses = Harnesses::default();
        let id = harness.harness();
        crate::services::harness::add(&mut harnesses, Arc::new(harness.clone()), id, true, None, None);
        let identity = NodeIdentity::from_secret_bytes(&[name.len() as u8; 32]);
        let key_source = loa_trust::KeySource::Memory { reason: "the key was handed in".into() };
        let node = NodeServices::open(identity, name.to_owned(), key_source, &dirs.data).expect("the node");
        let services = Services::new(node, dirs, dir.path().to_owned());
        let library = open_library(&services.storage.dirs, &services.node).expect("the session library");
        let omp = dir.path().join("omp-usage");
        loa_util::exec::write_executable(&omp, OMP_USAGE).expect("the omp script");
        // Nothing reaches a real omp, a model, a browser or the developer's home.
        let launch = OmpLaunch { executable: dir.path().join("no-omp"), cwd: None, env: Vec::new() };
        let models = Parts { files: FilesSource::Fixed(OmpFiles::new(dir.path().join("omp"))), validator: Arc::new(NoOmp), ..crate::adapters::models::models_parts(launch, &Harnesses::default()) };
        let summarize: loa_contracts::Summarize = Arc::new(|_: String, _: String| -> futures::future::BoxFuture<'static, Result<String>> { Box::pin(async { fail::<String>(Errc::Unsupported, "no model calls in tests") }) });
        let parts = AppParts {
            runtime: runtime_parts(&services, library, harnesses),
            models,
            summarizer: Arc::new(move |_: Option<&str>| (Arc::clone(&summarize), None::<String>)),
            home: dir.path().join("home"),
            opener: Arc::new(NoBrowser),
            omp: loa_util::exec::resolve(&omp),
        };
        let entered = runtime.enter();
        // The startup tasks (harness probes, update checks, project digests) reach outside the test: dropped.
        let (app, startup) = App::build(services, parts);
        drop((startup, entered));
        let mut test = Self { app, harness, dir, runtime, tracker: Tracker::new(), feed: mpsc::channel(256) };
        // Recents list the stored sessions, as the journal scan `App::build` starts does once it finishes.
        let (summaries, problems, empty) = crate::runtime::session::recents(test.app.ctx.runtime.library());
        test.send(Message::Recents { summaries, problems, empty });
        test
    }

    pub fn area<A: Member>(&self) -> &A { self.app.areas.get::<A>() }

    pub fn area_mut<A: Member>(&mut self) -> &mut A { self.app.areas.get_mut::<A>() }

    /// Updates the app with `message` and runs the task it returns.
    pub fn send(&mut self, message: Message) {
        let task = {
            let _entered = self.runtime.enter();
            self.app.update(message)
        };
        self.run(task);
    }

    /// Runs `task` as the iced runtime would, feeding every message it produces back through
    /// `update`, until no task is left.
    pub fn run(&mut self, task: Task<Message>) {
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

    /// Runs palette command `id` as picking it in the palette does.
    pub fn command(&mut self, id: &str) {
        let task = self.app.command(&palette::CommandId::new(id));
        self.run(task);
    }

    /// Types `text` into the composer without sending it.
    pub fn type_text(&mut self, text: &str) {
        for c in text.chars() {
            self.send(Message::Composer(composer::Message::Edit(Action::Edit(Edit::Insert(c)))));
        }
    }

    /// Types `text` into the composer and submits it.
    pub fn prompt(&mut self, text: &str) {
        self.type_text(text);
        self.send(Message::Composer(composer::Message::Submit));
    }

    pub fn key(&mut self, key: Key, modifiers: Modifiers) { self.send(Message::Keyboard(key_event(key, modifiers))) }

    /// Clicks the button labelled `label` in the app's view.
    pub fn click(&mut self, label: &str) {
        let messages = click_label(self.app.view(), label);
        assert!(!messages.is_empty(), "nothing labelled {label} to click");
        messages.into_iter().for_each(|message| self.send(message));
    }

    /// Delivers what the app's subscriptions produced so far: new subscriptions start, dropped
    /// ones are cancelled, as in iced.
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

    /// Pumps feeds and tasks until `done` holds.
    pub fn until(&mut self, what: &str, done: impl Fn(&App) -> bool) {
        let deadline = Instant::now() + PATIENCE;
        while !done(&self.app) {
            assert!(Instant::now() < deadline, "timed out waiting until {what}");
            self.pump_feeds();
        }
    }

    /// Starts a session with `text` and waits for its turn to end.
    pub fn session(&mut self, text: &str) -> String {
        self.prompt(text);
        self.until("the session ran", |app| app.ctx.runtime.sessions().active().is_some_and(|session| !session.is_busy()));
        self.active().expect("an active session").to_owned()
    }

    pub fn active(&self) -> Option<&str> { self.app.ctx.runtime.sessions().active_id().map(|id| id.as_str()) }

    pub fn notice(&self) -> &str { self.app.ctx.notice().unwrap_or_default() }
}

/// Links clicked in tests open nothing.
struct NoBrowser;

impl UrlOpener for NoBrowser {
    fn open_url(&self, url: &str) -> Result<()> { fail(Errc::Unsupported, format!("no browser in tests: {url}")) }
}

/// Without an omp to ask, every candidate settings file is accepted.
struct NoOmp;

#[async_trait::async_trait]
impl loa_settings::models::files::SettingsValidator for NoOmp {
    async fn check_config(&self, _: &str, _: &[(String, serde_json::Value)]) -> Result<()> { Ok(()) }
    async fn check_models(&self, _: &str) -> Result<()> { Ok(()) }
}
