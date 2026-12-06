//! Full-app tests of scripted profile tiles (`omgui_ui_profiles::tiles`).

use omgui_ui_profiles::profiles::StateAccess as _;
use std::collections::BTreeMap;

use iced::Size;
use omgui_settings::app::{Axis, Instances, Layout, Origin, Profile, TileDef, Tile};
use omgui_ui_core::app::Message;
use omgui_ui_profiles::tiles;

use crate::app::tests::TestApp;
use crate::app::Lifecycle as _;

const COUNTER: &str = r#"
fn init(params, saved) { #{ n: saved ?? params.start ?? 0, out: "" } }
fn view(state, ctx) {
    ui.column([
        ui.text(`Count: ${state.n}`),
        ui.text(`Out: ${state.out}`),
        ui.button("add", "Add"),
        ui.button("run", "Run"),
        ui.button("boom", "Boom"),
    ])
}
fn update(state, event, ctx) {
    if event.id == "add" {
        state.n += 1;
        return #{ state: state, effects: [fx.persist(state.n)] };
    }
    if event.id == "run" { return #{ state: state, effects: [fx.task("r", "echo hi")] }; }
    if event.id == "boom" { throw "kaput"; }
    if event.kind == "effect_result" { let out = event.value.stdout; out.trim(); state.out = out; return state; }
    state
}
"#;

fn def(id: &str, instances: Instances) -> TileDef {
    TileDef {
        id: id.into(), api: 1, title: format!("Tile {id}"), icon: Some("play".into()), file: "counter.rhai".into(),
        instances, params: BTreeMap::new(), capabilities: vec!["shell".into()],
    }
}

fn stack(tabs: &[&str]) -> Tile { Tile::Stack { tabs: tabs.iter().map(|&tab| tab.into()).collect(), active: 0 } }

fn split(a: Tile, b: Tile) -> Tile { Tile::Split { split: Axis::Row, ratio: 0.5, a: Box::new(a), b: Box::new(b) } }

fn setup(origin: Origin, tiles: Vec<TileDef>, main: Tile) -> TestApp {
    setup_with(origin, tiles, main, &[])
}

/// [`setup`] with extra files written into the profile dir first.
fn setup_with(origin: Origin, tiles: Vec<TileDef>, main: Tile, files: &[(&str, &str)]) -> TestApp {
    let mut test = TestApp::test("tiles");
    let store = &test.app.profiles().store;
    std::fs::create_dir_all(store.dir("default").join("scripts")).unwrap();
    for (path, text) in files { std::fs::write(store.dir("default").join(path), text).unwrap() }
    std::fs::write(store.dir("default").join("scripts/counter.rhai"), COUNTER).unwrap();
    let profile = Profile { name: "default".into(), origin, tiles, layout: Layout { main, hidden: vec![], windows: vec![] }, ..Profile::default() };
    store.save("default", &profile).expect("save test profile");
    test.send(Message::Shell(omgui_ui_core::shell::Msg::CheckProfile));
    test
}

/// Renders only the tab `tab`, clicks `button` and returns the messages without sending them.
fn clicked(test: &TestApp, tab: &str, button: &str) -> Vec<Message> {
    let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), Size::new(800.0, 600.0), crate::shell::tiles::view_kind(&test.app, tab));
    ui.click(button).unwrap_or_else(|_| panic!("`{button}` in {tab}"));
    ui.into_messages().collect()
}

/// Clicks `button` inside the tab `tab` and sends the result.
fn click(test: &mut TestApp, tab: &str, button: &str) {
    for message in clicked(test, tab, button) { test.send(message) }
}

fn shows_in(app: &omgui_ui_core::app::App, tab: &str, text: &str) -> bool {
    let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), Size::new(800.0, 600.0), crate::shell::tiles::view_kind(app, tab));
    ui.find(text).is_ok()
}

fn shows(test: &TestApp, tab: &str, text: &str) -> bool { shows_in(&test.app, tab, text) }

#[test]
fn local_tile_renders_and_buttons_update_the_view() {
    let mut test = setup(Origin::Local, vec![def("counter", Instances::Single)], stack(&["tile.counter"]));
    assert!(shows(&test, "tile.counter", "Count: 0"));
    click(&mut test, "tile.counter", "Add");
    assert!(shows(&test, "tile.counter", "Count: 1"));
    assert!(crate::shell::tiles::kinds(&test.app).any(|(id, title, _)| id == "tile.counter" && title == "Tile counter"));
}

#[test]
fn workspace_switches_redraw_running_tiles() {
    use omgui_ui_core::shell::{self, sidebar};
    use omgui_ui_settings::settings::projects::{FormEdit, Msg, own};

    let script = r#"
fn init(params, saved) { () }
fn view(state, ctx) {
    ui.column([ui.text(`Project: ${ctx.project ?? "-"}`), ui.text(`Folder: ${ctx.cwd}`)])
}
fn update(state, event, ctx) { state }
"#;
    let tile = TileDef { file: "workspace.rhai".into(), ..def("workspace", Instances::Single) };
    let tab = "tile.workspace";
    let mut test = setup_with(Origin::Local, vec![tile], split(stack(&["chat"]), stack(&[tab])), &[("scripts/workspace.rhai", script)]);
    let alpha = test.dir.path().join("alpha");
    let beta = test.dir.path().join("beta");
    for (name, folder) in [("Alpha", &alpha), ("Beta", &beta)] {
        std::fs::create_dir(folder).unwrap();
        test.send(Message::Shell(shell::Msg::Sidebar(sidebar::Msg::NewProject)));
        test.send(own(Msg::Form(FormEdit::Name(name.into()))));
        test.send(own(Msg::Form(FormEdit::Folder(folder.display().to_string()))));
        test.send(own(Msg::Create));
    }
    for (name, folder) in [("Alpha", &alpha), ("Beta", &beta)] {
        test.send(crate::shell::sidebar::open_project(name));
        assert!(shows(&test, tab, &format!("Project: {name}")));
        assert!(shows(&test, tab, &format!("Folder: {}", folder.display())));
    }
    let alpha = alpha.canonicalize().unwrap();
    test.send(Message::Shell(shell::Msg::Folder(alpha.clone())));
    assert!(shows(&test, tab, "Project: Beta"));
    assert!(shows(&test, tab, &format!("Folder: {}", alpha.display())));
}

#[test]
fn multi_instances_keep_independent_state_and_closing_drops_their_data() {
    let mut test = setup(Origin::Local, vec![def("counter", Instances::Multi)], split(stack(&["tile.counter#1"]), stack(&["tile.counter#2", "chat"])));
    click(&mut test, "tile.counter#1", "Add");
    click(&mut test, "tile.counter#1", "Add");
    click(&mut test, "tile.counter#2", "Add");
    assert!(shows(&test, "tile.counter#1", "Count: 2"));
    assert!(shows(&test, "tile.counter#2", "Count: 1"));
    let next = crate::shell::tiles::kinds(&test.app).find(|(id, ..)| id.starts_with("tile.counter")).map(|(id, ..)| id.into_owned());
    assert_eq!(next.as_deref(), Some("tile.counter#3"), "the add menu offers the next free instance");

    let store = &test.app.profiles().store;
    assert!(store.load_tile_instance("default", "tile.counter#2").is_some());
    let (pane, index) = test.app.shell.tiles.find("tile.counter#2").unwrap();
    test.send(Message::Shell(omgui_ui_core::shell::Msg::Tiles(omgui_ui_core::shell::tiles::Msg::Close(pane, index))));
    assert!(test.app.profiles().store.load_tile_instance("default", "tile.counter#2").is_none(), "closing removes the instance file");
    assert!(shows(&test, "tile.counter#1", "Count: 2"));
}

#[test]
fn persisted_value_survives_a_restart() {
    let mut test = setup(Origin::Local, vec![def("counter", Instances::Single)], stack(&["tile.counter"]));
    click(&mut test, "tile.counter", "Add");
    click(&mut test, "tile.counter", "Add");
    let test = test.reopen();
    assert!(shows(&test, "tile.counter", "Count: 2"));
}

#[test]
fn task_effect_returns_its_output() {
    let mut test = setup(Origin::Local, vec![def("counter", Instances::Single)], stack(&["tile.counter"]));
    click(&mut test, "tile.counter", "Run");
    assert!(shows(&test, "tile.counter", "Out: hi"));
}

#[test]
fn imported_tile_waits_for_approval_and_trust_runs_it() {
    let mut test = setup(Origin::Imported, vec![def("counter", Instances::Single)], stack(&["tile.counter"]));
    assert!(!shows(&test, "tile.counter", "Count: 0"), "nothing runs before approval");
    assert!(shows(&test, "tile.counter", "Run shell commands"), "the gate lists capabilities");
    click(&mut test, "tile.counter", "Trust this code");
    assert!(shows(&test, "tile.counter", "Count: 0"));
    assert!(!test.app.services.config.load().unwrap().approved_scripts.is_empty(), "trust stores the digest");
    // Trusted code runs privileged effects without asking.
    click(&mut test, "tile.counter", "Run");
    assert!(shows(&test, "tile.counter", "Out: hi"));
}

#[test]
fn run_once_still_confirms_privileged_effects() {
    let mut test = setup(Origin::Imported, vec![def("counter", Instances::Single)], stack(&["tile.counter"]));
    click(&mut test, "tile.counter", "Run once");
    assert!(shows(&test, "tile.counter", "Count: 0"));
    click(&mut test, "tile.counter", "Run");
    assert!(shows(&test, "tile.counter", "Shell command: echo hi"), "the task waits for confirmation");
    click(&mut test, "tile.counter", "Deny");
    assert!(shows(&test, "tile.counter", "Out: "));
    click(&mut test, "tile.counter", "Run");
    click(&mut test, "tile.counter", "Run once");
    assert!(shows(&test, "tile.counter", "Out: hi"));
}

#[test]
fn errors_stay_inside_the_tile() {
    let mut broken = def("broken", Instances::Single);
    broken.file = "missing.rhai".into();
    let mut test = setup(Origin::Local, vec![def("counter", Instances::Single), broken], split(stack(&["tile.counter"]), stack(&["tile.broken"])));
    assert!(tiles::error(&test.app, "tile.broken").is_some_and(|error| error.contains("Missing script")));
    click(&mut test, "tile.counter", "Add");
    click(&mut test, "tile.counter", "Boom");
    assert!(tiles::error(&test.app, "tile.counter").is_some_and(|error| error.contains("kaput")));
    assert!(shows(&test, "tile.counter", "Count: 1"), "the last good view stays");
    click(&mut test, "tile.counter", "Add");
    assert!(shows(&test, "tile.counter", "Count: 2"), "the tile keeps working");
    assert!(tiles::error(&test.app, "tile.counter").is_none());
}

#[test]
fn detaching_and_reattaching_keep_state() {
    let mut test = setup(Origin::Local, vec![def("counter", Instances::Single)], split(stack(&["tile.counter"]), stack(&["chat"])));
    click(&mut test, "tile.counter", "Add");
    let window = |msg| Message::Shell(omgui_ui_core::shell::Msg::Window(msg));
    test.send(window(omgui_ui_core::shell::windows::Msg::Detach("tile.counter".into())));
    assert!(test.app.shell.windows.is_detached("tile.counter"));
    assert!(shows(&test, "tile.counter", "Count: 1"));
    click(&mut test, "tile.counter", "Add");
    test.send(window(omgui_ui_core::shell::windows::Msg::ReattachTab("tile.counter".into())));
    assert!(test.app.shell.tiles.contains("tile.counter"));
    assert!(shows(&test, "tile.counter", "Count: 2"));
}

#[test]
fn edited_script_recompiles_and_a_broken_instance_recovers() {
    let mut test = setup(Origin::Local, vec![def("counter", Instances::Single)], stack(&["tile.counter"]));
    click(&mut test, "tile.counter", "Add");
    let path = test.app.profiles().store.dir("default").join("scripts/counter.rhai");
    std::fs::write(&path, COUNTER.replace("ui.column([", "throw \"bad view\"; ui.column([")).unwrap();
    test.send(Message::Shell(omgui_ui_core::shell::Msg::CheckProfile));
    assert!(tiles::error(&test.app, "tile.counter").is_some_and(|error| error.contains("bad view")));
    assert!(shows(&test, "tile.counter", "Count: 1"), "the last good view stays");
    std::fs::write(&path, COUNTER.replace("Count:", "Total:")).unwrap();
    test.send(Message::Shell(omgui_ui_core::shell::Msg::CheckProfile));
    assert!(tiles::error(&test.app, "tile.counter").is_none());
    assert!(shows(&test, "tile.counter", "Total: 1"));
}

const SUBS: &str = r#"
fn init(params, saved) { #{ cmd: "", follow: false, session: "-", watched: 0 } }
fn view(state, ctx) {
    ui.column([
        ui.text(`Session: ${state.session}`),
        ui.text(`Watched: ${state.watched}`),
        ui.button("stream", "Stream"),
        ui.button("swap", "Swap"),
        ui.button("follow", "Follow"),
        ui.button("one", "One"),
        ui.button("two", "Two"),
        ui.button("slow", "Slow"),
    ])
}
fn subscriptions(state, ctx) {
    let subs = [sub.watch("w", "profile:watched.txt")];
    if state.cmd != "" { subs.push(sub.stream("s", state.cmd)); }
    if state.follow { subs.push(sub.session_events("sess")); }
    subs
}
fn update(state, event, ctx) {
    if event.id == "stream" { state.cmd = "echo a"; return state; }
    if event.id == "swap" { state.cmd = "echo b"; return state; }
    if event.id == "follow" { state.follow = true; return state; }
    if event.id == "one" { return #{ state: state, effects: [fx.task("r", "echo one")] }; }
    if event.id == "two" { return #{ state: state, effects: [fx.task("r", "echo two")] }; }
    if event.id == "slow" { return #{ state: state, effects: [fx.task("r", "sleep 5")] }; }
    if event.kind == "session" { state.session = event.value.status; return state; }
    if event.kind == "watch" { state.watched += 1; return state; }
    state
}
"#;

fn subs_setup(origin: Origin, main: Tile) -> TestApp {
    let def = TileDef {
        id: "subs".into(), api: 1, title: "Subs".into(), icon: None, file: "subs.rhai".into(), instances: Instances::Single,
        params: BTreeMap::new(), capabilities: vec!["shell".into(), "fs.read".into(), "session.read".into()],
    };
    setup_with(origin, vec![def], main, &[("scripts/subs.rhai", SUBS), ("watched.txt", "x")])
}

#[test]
fn run_once_asks_again_when_a_stream_command_changes() {
    let mut test = subs_setup(Origin::Imported, stack(&["tile.subs"]));
    click(&mut test, "tile.subs", "Run once");
    click(&mut test, "tile.subs", "Stream");
    assert!(shows(&test, "tile.subs", "Long-running command: echo a"));
    click(&mut test, "tile.subs", "Run once");
    assert!(!shows(&test, "tile.subs", "Long-running command: echo a"));
    click(&mut test, "tile.subs", "Swap");
    assert!(shows(&test, "tile.subs", "Long-running command: echo b"), "a new command under an approved id is confirmed again");
}

#[test]
fn a_pending_confirmation_is_kept_and_stale_answers_are_ignored() {
    let mut test = subs_setup(Origin::Imported, stack(&["tile.subs"]));
    click(&mut test, "tile.subs", "Run once");
    click(&mut test, "tile.subs", "One");
    click(&mut test, "tile.subs", "Two");
    assert!(shows(&test, "tile.subs", "Shell command: echo one"), "the pending confirmation stays");
    assert!(!shows(&test, "tile.subs", "Shell command: echo two"));
    assert!(tiles::error(&test.app, "tile.subs").is_some_and(|error| error.contains("confirmation is already pending")));
    let deny = clicked(&test, "tile.subs", "Deny");
    for message in deny.clone() { test.send(message) }
    click(&mut test, "tile.subs", "Two");
    assert!(shows(&test, "tile.subs", "Shell command: echo two"));
    for message in deny { test.send(message) }
    assert!(shows(&test, "tile.subs", "Shell command: echo two"), "an answer to the old confirmation doesn't touch the new one");
}

#[test]
fn a_recreated_instance_gets_fresh_subscriptions() {
    let mut test = subs_setup(Origin::Local, stack(&["tile.subs"]));
    test.until("the first watch event", |app| shows_in(app, "tile.subs", "Watched: 1"));
    let path = test.app.profiles().store.dir("default").join("scripts/subs.rhai");
    std::fs::write(&path, SUBS.replace("ui.column([", "throw \"bad view\"; ui.column([")).unwrap();
    test.send(Message::Shell(omgui_ui_core::shell::Msg::CheckProfile));
    assert!(tiles::error(&test.app, "tile.subs").is_some());
    std::fs::write(&path, SUBS.replace("Watched:", "Seen:")).unwrap();
    test.send(Message::Shell(omgui_ui_core::shell::Msg::CheckProfile));
    assert!(shows(&test, "tile.subs", "Seen: 0"), "the broken instance started over");
    test.until("the new instance's first watch event", |app| shows_in(app, "tile.subs", "Seen: 1"));
}

#[test]
fn closing_a_tile_aborts_its_running_tasks() {
    let mut test = subs_setup(Origin::Local, stack(&["tile.subs", "chat"]));
    let [message] = clicked(&test, "tile.subs", "Slow").try_into().expect("one message");
    let task = {
        let _entered = test.runtime.enter();
        test.app.update(message)
    };
    let (pane, index) = test.app.shell.tiles.find("tile.subs").unwrap();
    test.send(Message::Shell(omgui_ui_core::shell::Msg::Tiles(omgui_ui_core::shell::tiles::Msg::Close(pane, index))));
    let started = std::time::Instant::now();
    test.run(task);
    assert!(started.elapsed() < std::time::Duration::from_secs(4), "the task was aborted, not awaited");
}

#[test]
fn a_new_session_subscriber_gets_the_current_value() {
    let mut test = subs_setup(Origin::Local, stack(&["tile.subs"]));
    assert!(shows(&test, "tile.subs", "Session: -"));
    click(&mut test, "tile.subs", "Follow");
    assert!(shows(&test, "tile.subs", "Session: none"));
}
