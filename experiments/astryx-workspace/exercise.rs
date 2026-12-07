#[path = "host.rs"]
mod host;

use super::{BrowserConfig, BrowserServer, Tab};
use base64::{Engine, engine::general_purpose::STANDARD};
use chromiumoxide::cdp::browser_protocol::{
    accessibility::GetFullAxTreeParams,
    dom::SetFileInputFilesParams,
    input::ImeSetCompositionParams,
    page::{GetFrameTreeParams, SetDocumentContentParams},
};
use host::{Host, Intent, Session};
use omgui_contracts_base::surface::{Input, InputEvent, MouseButton, Surface};
use omgui_contracts_harness::{Adapter, DraftAttachments, SessionConfig, SessionEvent, SessionState};
use omgui_core::{DecisionStatus, Dom, DomWriter, ElementKind, NodeId, attr};
use omgui_harness::{omp::{OmpAdapter, OmpAdapterConfig}, testing::{FakeProcess, WatchSink, handshake_v2}};
use omgui_util::error::Errc;
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{env, fmt::Write as _, fs, path::{Path, PathBuf}, sync::Arc, time::{Duration, Instant}};

const PROMPT: &str = "Review 日本語";
const SIDE: &str = "Why use neutral tokens?";
const CHUNKS: usize = 16;
const PAIRS: usize = 18;
const SAMPLE: &str = "The renderer preserves the workspace hierarchy, including the sidebar, transcript, pinned composer and separate inspector. ";
const PREFIX: &str = "I can check the proposed theme. ";
const SESSIONS: [(&str, &str); 2] = [("settings", "Settings panel"), ("terminal", "Terminal options")];

fn response(script: &mut String, command: &str, data: Value) {
    writeln!(script, "< {command} call\n> {}", json!({"type":"response", "id":"{{call}}", "command":command, "success":true, "data":data})).unwrap();
}

fn event(script: &mut String, value: Value) {
    writeln!(script, "> {value}").unwrap();
}

fn message(script: &mut String, delta: Value) {
    event(script, json!({"type":"message_update", "messageId":"m1", "message":{"role":"assistant"}, "assistantMessageEvent":delta}));
}

fn scenario(id: &str, title: &str) -> String {
    let mut script = handshake_v2();
    for command in ["set_event_filter", "set_subagent_subscription", "set_ask_dialog"] {
        response(&mut script, command, json!({}));
    }
    response(&mut script, "get_state", json!({"sessionId":id,"isStreaming":false}));
    script.push_str("< live_stop call\n> {\"type\":\"response\",\"id\":\"{{call}}\",\"command\":\"live_stop\",\"success\":false,\"error\":\"Unknown command: live_stop\"}\n");
    response(&mut script, "prompt", json!({"agentInvoked":true}));
    event(&mut script, json!({"type":"agent_start"}));
    message(&mut script, json!({"type":"text_start", "contentIndex":0}));
    message(&mut script, json!({"type":"text_delta", "contentIndex":0, "delta":PREFIX}));
    event(&mut script, json!({"type":"extension_ui_request", "id":"review-approval", "method":"confirm", "title":format!("Approve review · {title}"), "message":"Apply the suggested check to this session?"}));
    script.push_str("< extension_ui_response\n");
    let primary = id == SESSIONS[0].0;
    if primary {
        for _ in 0..CHUNKS {
            response(&mut script, "get_session_stats", json!({}));
            message(&mut script, json!({"type":"text_delta", "contentIndex":0, "delta":SAMPLE}));
        }
    }
    let answer = format!("{PREFIX}{}", SAMPLE.repeat(if primary { CHUNKS } else { 0 }));
    message(&mut script, json!({"type":"text_end", "contentIndex":0, "content":answer}));
    event(&mut script, json!({"type":"prompt_result", "status":"completed", "agentInvoked":true}));
    if primary {
        let started = json!({"id":"side-1", "question":SIDE, "answer":"", "status":"running", "updatedAt":1});
        response(&mut script, "btw", json!({"record":started}));
        event(&mut script, json!({"type":"btw_record", "record":started}));
        response(&mut script, "get_session_stats", json!({}));
        event(&mut script, json!({"type":"btw_delta", "recordId":"side-1", "delta":"To reuse "}));
        response(&mut script, "get_session_stats", json!({}));
        event(&mut script, json!({"type":"btw_record", "record":{"id":"side-1", "question":SIDE, "answer":"To reuse the same semantics in both modes.", "status":"complete", "updatedAt":3}}));
    }
    script
}

async fn live(root: &Path, (id, title): (&'static str, &'static str)) -> (Session, FakeProcess) {
    let dir = root.join(id);
    fs::create_dir(&dir).unwrap();
    let rpc = FakeProcess::install(&dir, &scenario(id, title)).unwrap();
    let adapter = OmpAdapter::new(OmpAdapterConfig { executable: rpc.executable().to_owned(), ..OmpAdapterConfig::new("workspace-host", dir.join("state")) });
    let (tx, events) = tokio::sync::mpsc::unbounded_channel();
    let journal = Arc::new(WatchSink::default());
    let config = SessionConfig {
        session_id: id.into(), cwd: dir.clone(), node: "workspace-host".into(), named: true, session_events: Some(tx),
        env: [("HOME".into(), dir.to_string_lossy().into_owned()), ("XDG_CONFIG_HOME".into(), dir.join("config").to_string_lossy().into_owned()),
            ("XDG_DATA_HOME".into(), dir.join("data").to_string_lossy().into_owned()), ("XDG_CACHE_HOME".into(), dir.join("cache").to_string_lossy().into_owned())].into(),
        ..Default::default()
    };
    let harness = adapter.start(config, journal.clone()).await.unwrap();
    let session = journal.inner.with_dom(|dom| dom.root().unwrap().id);
    let writer = DomWriter::new(journal.as_ref());
    for i in 1..=PAIRS {
        let turn = writer.insert(session, ElementKind::Turn, [(attr::STATUS, "done")], "").unwrap();
        writer.insert(turn, ElementKind::Message, [(attr::ROLE, "user")], format!("{title}: review item {i}.")).unwrap();
        writer.insert(turn, ElementKind::Message, [(attr::ROLE, "assistant")], SAMPLE).unwrap();
    }
    (Session { id, title, harness, journal, events, side: Default::default(), attachment: None }, rpc)
}

async fn eval<T: DeserializeOwned>(tab: &Tab, source: impl Into<String>) -> T {
    let source: String = source.into();
    let label: String = source.chars().take(100).collect();
    tab.page.evaluate_expression(source).await.unwrap_or_else(|err| panic!("{label}: {err}"))
        .into_value().unwrap_or_else(|err| panic!("{label}: {err}"))
}

async fn present(tab: &Tab, host: &Host<'_>) -> (usize, f64, f64) {
    let start = Instant::now();
    let snapshot = host.snapshot().to_string();
    // The JSON parses in the isolated renderer; it is not executable JS or HTML.
    let script = format!("window.workspace.present(JSON.parse({}))", serde_json::to_string(&snapshot).unwrap());
    let js_ms = eval(tab, script).await;
    (snapshot.len(), js_ms, start.elapsed().as_secs_f64() * 1000.0)
}

async fn action(tab: &Tab) -> Intent {
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let (Some(intent),) = eval(tab, "window.workspace.take()").await { break intent; }
            tokio::time::sleep(Duration::from_millis(8)).await;
        }
    }).await.expect("renderer action")
}

async fn input(tab: &Tab, input: Input) {
    tab.input(InputEvent { seq: 0, sent_us: 0, input }).await.unwrap();
}

async fn key(tab: &Tab, key: &str) {
    for pressed in [true, false] {
        input(tab, Input::Key { key: key.into(), code: key.into(), pressed, modifiers: Default::default() }).await;
    }
}

async fn type_text(tab: &Tab, text: &str) {
    input(tab, Input::Text { text: text.into() }).await;
}

async fn focus_by_tab(tab: &Tab, match_active: &str) {
    let mut visited = Vec::new();
    for _ in 0..20 {
        if eval::<bool>(tab, format!("(() => {{const el = document.activeElement; return !!el && !!({match_active}); }})()")).await { return; }
        visited.push(eval::<Value>(tab, "[document.activeElement.tagName, document.activeElement.getAttribute('aria-label'), document.activeElement.textContent.slice(0, 100)]").await);
        key(tab, "Tab").await;
    }
    panic!("keyboard could not reach {match_active}: {visited:?}");
}

async fn click(tab: &Tab, name: &str) {
    let outline = tab.outline().await.unwrap();
    let target = outline.iter().find(|node| node.visible && node.name == name).unwrap_or_else(|| panic!("missing {name}: {outline:?}"));
    let (x, y) = target.bounds.center();
    for pressed in [true, false] {
        input(tab, Input::MouseButton { x, y, button: MouseButton::Left, pressed, modifiers: Default::default() }).await;
    }
}

async fn select(tab: &Tab, host: &mut Host<'_>, index: usize) {
    let title = host.sessions[index].title;
    focus_by_tab(tab, &format!("el.getAttribute('aria-label') === {title:?} || el.textContent.trim() === {title:?}")).await;
    key(tab, "Enter").await;
    host.handle(action(tab).await).await.unwrap();
    assert_eq!(host.active, index);
    present(tab, host).await;
}

async fn waiting(session: &Session) -> NodeId {
    let pending = |dom: &Dom| dom.iter().find(|node| node.is_waiting_approval()).map(|node| node.id);
    session.journal.until("session-bound approval", |dom| pending(dom).is_some()).await;
    assert_eq!(session.harness.state(), SessionState::Waiting);
    session.journal.inner.with_dom(pending).unwrap()
}

#[allow(deprecated)]
async fn mount(browser: &BrowserServer, html: &str, width: u32, height: u32) -> Arc<Tab> {
    use chromiumoxide::cdp::browser_protocol::network::EmulateNetworkConditionsParams;
    let tab = browser.open_tab("data:text/html,<!doctype html><title>isolated workspace</title>").await.unwrap();
    input(&tab, Input::Resize { width, height }).await;
    tab.page.execute(EmulateNetworkConditionsParams::new(true, 0.0, -1.0, -1.0)).await.unwrap();
    let frame = tab.page.execute(GetFrameTreeParams::default()).await.unwrap().result.frame_tree.frame.id;
    tab.page.execute(SetDocumentContentParams::new(frame, html)).await.unwrap();
    assert_eq!(eval::<String>(&tab, "location.origin").await, "null");
    assert!(!eval::<bool>(&tab, "navigator.onLine").await);
    assert_eq!(eval::<String>(&tab, "typeof window.workspace").await, "object");
    tab
}

async fn save(tab: &Tab, path: &Path) {
    eval::<bool>(tab, "document.fonts.ready.then(() => true)").await;
    fs::write(path, tab.screenshot().await.unwrap()).unwrap();
}

async fn write_ax_tree(tab: &Tab, output: &Path) {
    let tree = tab.page.execute(GetFullAxTreeParams::default()).await.unwrap().result.nodes;
    let actual = serde_json::to_value(&tree).unwrap();
    for (role, name) in [("navigation", "Sessions"), ("complementary", "Side Questions"), ("heading", "Settings panel"),
        ("textbox", "Message"), ("textbox", "Side question"), ("button", "Attach image"), ("button", "Allow once"), ("button", "Deny")] {
        assert!(actual.as_array().unwrap().iter().any(|node| node["ignored"] == false && node["role"]["value"] == role && node["name"]["value"] == name), "missing AX {role}: {name}");
    }
    fs::write(output.join("chromium-ax-tree.json"), serde_json::to_vec_pretty(&tree).unwrap()).unwrap();
}

async fn side_event(session: &mut Session, expected: fn(&SessionEvent) -> bool) {
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let event = session.events.recv().await.expect("side-question events");
            let done = expected(&event);
            session.apply_event(event);
            if done { break; }
        }
    }).await.unwrap();
}

#[derive(Serialize)]
struct Timing {
    snapshot_bytes: usize,
    browser_commit_and_layout_ms: f64,
    host_to_layout_roundtrip_ms: f64,
}

#[tokio::test]
#[ignore = "isolated Chromium renderer experiment; see experiments/astryx-workspace/run.sh"]
async fn astryx_workspace_exercise() {
    tokio::time::timeout(Duration::from_secs(30), exercise()).await.expect("renderer exercise deadline");
}

async fn exercise() {
    let output = PathBuf::from(env::var_os("ASTRYX_SPIKE_OUTPUT").expect("set ASTRYX_SPIKE_OUTPUT with run.sh"));
    let html = fs::read_to_string(output.join("workspace.html")).unwrap();
    let temp = tempfile::tempdir().unwrap();
    let (a, rpc_a) = live(temp.path(), SESSIONS[0]).await;
    let (b, rpc_b) = live(temp.path(), SESSIONS[1]).await;
    let mut host = Host { sessions: [a, b], active: 0, epoch: 1, mode: "light", workspace: temp.path() };
    let config = if let Some(executable) = env::var_os("ASTRYX_CHROME") {
        BrowserConfig { executable: executable.into(), profile_root: None, sandbox: true, xvfb: None }
    } else {
        BrowserConfig::discover().expect("set ASTRYX_CHROME to a sandbox-capable Chromium executable")
    };
    let browser = BrowserServer::launch_app(BrowserConfig { profile_root: Some(temp.path().join("chromium")), ..config }).await.unwrap();
    let tab = mount(&browser, &html, 1280, 800).await;
    present(&tab, &host).await;
    assert!(!eval::<bool>(&tab, "fetch('data:text/plain,policy-probe').then(() => true, () => false)").await,
        "the page's connect-src is closed even to a data URL");
    let mut frames = tab.frames().unwrap();
    let frame = tokio::time::timeout(Duration::from_secs(2), frames.recv()).await.unwrap().unwrap();
    assert!(!frame.data.is_empty(), "existing surface delivered a Chromium frame");
    drop(frames);

    let image = temp.path().join("theme-review.png");
    image::RgbaImage::from_pixel(4, 4, image::Rgba([80, 90, 100, 255])).save(&image).unwrap();
    let file = tab.page.find_element("input[type=file]").await.unwrap();
    let mut set_file = SetFileInputFilesParams::new(vec![image.to_string_lossy().into_owned()]);
    set_file.backend_node_id = Some(file.backend_node_id.clone());
    tab.page.execute(set_file).await.unwrap();
    host.handle(action(&tab).await).await.unwrap();
    present(&tab, &host).await;
    let staged = host.sessions[0].attachment.as_ref().unwrap().1.path().to_owned();
    assert_eq!(fs::read(&image).unwrap(), fs::read(&staged).unwrap());
    assert!(tab.page_text().await.unwrap().contains("theme-review.png"));
    save(&tab, &output.join("astryx-attachment-compose.png")).await;
    select(&tab, &mut host, 1).await;
    assert!(host.sessions[1].attachment.is_none());
    assert!(!tab.page_text().await.unwrap().contains("theme-review.png"));
    select(&tab, &mut host, 0).await;
    assert_eq!(host.sessions[0].attachment.as_ref().unwrap().1.path(), staged);
    let initial_approval_epoch = host.epoch;

    focus_by_tab(&tab, "el.getAttribute('aria-label') === 'Message'").await;
    type_text(&tab, "Review ").await;
    tab.page.execute(ImeSetCompositionParams::new("にほん", 3, 3)).await.unwrap();
    key(&tab, "Enter").await;
    assert!(eval::<(Option<Intent>,)>(&tab, "window.workspace.take()").await.0.is_none(), "composing Enter did not submit");
    assert!(!rpc_a.received().iter().any(|frame| frame["type"] == "prompt"));
    type_text(&tab, "日本語").await;
    key(&tab, "Enter").await;
    host.handle(action(&tab).await).await.unwrap();
    let decision_a = waiting(&host.sessions[0]).await;
    let journal_image = host.sessions[0].journal.inner.with_dom(|dom| {
        let user = dom.iter().find(|n| n.is_user_message() && n.text == PROMPT).expect("composed text in the Rust journal");
        DraftAttachments::from_message(user).unwrap().images.remove(&1).unwrap()
    });
    assert_eq!(journal_image, staged);
    present(&tab, &host).await;
    write_ax_tree(&tab, &output).await;

    for (mode, width, height, size) in [("light", 1280, 800, "wide"), ("dark", 1280, 800, "wide"),
        ("light", 620, 740, "narrow"), ("dark", 620, 740, "narrow")] {
        let preview = mount(&browser, &html, width, height).await;
        host.mode = mode;
        present(&preview, &host).await;
        if size == "wide" {
            click(&preview, "Side Questions").await;
        }
        assert!(eval::<bool>(&preview, "document.getElementById('side-questions').hidden").await);
        save(&preview, &output.join(format!("astryx-{mode}-{size}.png"))).await;
        if size == "narrow" && mode == "light" {
            click(&preview, "Sessions").await;
            assert!(eval::<bool>(&preview, "document.querySelector('nav').classList.contains('is-open')").await);
            click(&preview, "Sessions").await;
            click(&preview, "Side Questions").await;
            assert!(!eval::<bool>(&preview, "document.getElementById('side-questions').hidden").await);
        }
        browser.close_tab(preview.uri()).await.unwrap();
    }
    host.mode = "light";

    select(&tab, &mut host, 1).await;
    assert!(host.sessions[1].attachment.is_none());
    assert!(!tab.page_text().await.unwrap().contains("Approve review · Settings panel"));
    focus_by_tab(&tab, "el.getAttribute('aria-label') === 'Message'").await;
    type_text(&tab, "Check the terminal layout").await;
    key(&tab, "Enter").await;
    host.handle(action(&tab).await).await.unwrap();
    let decision_b = waiting(&host.sessions[1]).await;
    assert_eq!(decision_a, decision_b, "isolated journals deliberately reuse a node id");
    present(&tab, &host).await;
    let stale = serde_json::from_value(json!({"session":"settings", "epoch":initial_approval_epoch, "kind":"answer", "decision":decision_a, "allow":true})).unwrap();
    assert_eq!(host.handle(stale).await.unwrap_err().code, Errc::Conflict);
    assert!(host.sessions.iter().all(|s| s.harness.state() == SessionState::Waiting));
    assert!(!rpc_b.received().iter().any(|frame| frame["id"] == "review-approval"));

    select(&tab, &mut host, 0).await;
    let replay = serde_json::from_value(json!({"session":"settings", "epoch":initial_approval_epoch, "kind":"answer", "decision":decision_a, "allow":true})).unwrap();
    assert_eq!(host.handle(replay).await.unwrap_err().code, Errc::Conflict);
    focus_by_tab(&tab, "el.textContent.trim() === 'Allow once'").await;
    key(&tab, "Enter").await;
    host.handle(action(&tab).await).await.unwrap();
    assert_eq!(host.sessions[1].harness.state(), SessionState::Waiting);
    present(&tab, &host).await;

    let scroll = "document.querySelector('.transcript')";
    let distance = format!("{scroll}.scrollHeight - {scroll}.clientHeight - {scroll}.scrollTop");
    assert!(eval::<f64>(&tab, &distance).await < 2.0);
    let mut timings = Vec::with_capacity(CHUNKS);
    let mut anchor = 0.0;
    for chunk in 1..=CHUNKS {
        if chunk == 5 {
            let (x, y) = eval::<(f32, f32)>(&tab, format!("(() => {{const r = {scroll}.getBoundingClientRect(); return [r.x+r.width/2, r.y+r.height/2]; }})()")).await;
            input(&tab, Input::Scroll { x, y, dx: 0.0, dy: -330.0, modifiers: Default::default() }).await;
            eval::<bool>(&tab, "new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve(true))))").await;
            anchor = eval(&tab, format!("{scroll}.scrollTop")).await;
            assert!(eval::<f64>(&tab, &distance).await > 200.0, "wheel moved a scrollable transcript");
        }
        host.sessions[0].harness.stats().await.unwrap();
        let expected = format!("{PREFIX}{}", SAMPLE.repeat(chunk));
        host.sessions[0].journal.until("assistant delta", |dom| dom.iter().any(|node| node.str_attr(attr::ROLE) == Some("assistant") && node.text == expected)).await;
        let (snapshot_bytes, browser_commit_and_layout_ms, host_to_layout_roundtrip_ms) = present(&tab, &host).await;
        timings.push(Timing { snapshot_bytes, browser_commit_and_layout_ms, host_to_layout_roundtrip_ms });
        assert!(tab.page_text().await.unwrap().contains(&expected), "renderer saw chunk {chunk}");
        if chunk < 5 {
            assert!(eval::<f64>(&tab, &distance).await < 2.0, "following live edge");
        } else {
            assert!((eval::<f64>(&tab, format!("{scroll}.scrollTop")).await - anchor).abs() < 2.0, "reader scroll anchor held during stream {chunk}");
        }
    }
    host.sessions[0].harness.wait_idle().await.unwrap();
    assert_eq!(host.sessions[0].journal.inner.with_dom(|dom| dom.get(decision_a).unwrap().str_attr(attr::STATUS).map(str::to_owned)).as_deref(), Some(DecisionStatus::Answered.as_str()));

    focus_by_tab(&tab, "el.closest('#side-questions') && el.matches('input[type=text]')").await;
    type_text(&tab, SIDE).await;
    click(&tab, "Ask side question").await;
    host.handle(action(&tab).await).await.unwrap();
    assert!(host.sessions[0].side["side-1"].running());
    assert!(host.sessions[1].side.is_empty());
    host.sessions[0].harness.stats().await.unwrap();
    side_event(&mut host.sessions[0], |event| matches!(event, SessionEvent::BtwDelta { .. })).await;
    assert_eq!(host.sessions[0].side["side-1"].answer, "To reuse ");
    present(&tab, &host).await;
    assert!(tab.page_text().await.unwrap().contains("To reuse"));
    host.sessions[0].harness.stats().await.unwrap();
    side_event(&mut host.sessions[0], |event| matches!(event, SessionEvent::BtwRecord(record) if !record.running())).await;
    assert_eq!(host.sessions[0].side["side-1"].answer, "To reuse the same semantics in both modes.");
    assert!(!host.sessions[0].journal.inner.with_dom(|dom| dom.iter().any(|n| n.text == SIDE)), "Side Questions stay out of the main journal");
    present(&tab, &host).await;
    save(&tab, &output.join("astryx-side-question.png")).await;

    select(&tab, &mut host, 1).await;
    assert!(!tab.page_text().await.unwrap().contains(SIDE));
    click(&tab, "Deny").await;
    host.handle(action(&tab).await).await.unwrap();
    host.sessions[1].harness.wait_idle().await.unwrap();
    for (session, rpc, allow) in [(&host.sessions[0], &rpc_a, true), (&host.sessions[1], &rpc_b, false)] {
        session.harness.shutdown().await.unwrap();
        let frames = rpc.received();
        let answers = frames.iter().filter(|row| row["id"] == "review-approval").collect::<Vec<_>>();
        assert_eq!(answers.len(), 1);
        assert_eq!(answers[0]["confirmed"], allow);
        if allow {
            let wire = frames.iter().find(|row| row["type"] == "prompt").unwrap();
            assert_eq!(wire["message"], PROMPT);
            assert_eq!(wire["images"][0]["mimeType"], "image/png");
            assert_eq!(wire["images"][0]["data"], STANDARD.encode(fs::read(&image).unwrap()));
            assert!(frames.iter().any(|row| row["type"] == "btw" && row["question"] == SIDE));
        } else {
            assert!(!frames.iter().any(|row| row["type"] == "btw"));
        }
    }
    browser.shutdown().await.unwrap();
    fs::write(output.join("stream-timing.json"), serde_json::to_vec_pretty(&timings).unwrap()).unwrap();
    println!("{PAIRS} seeded turns per session, {CHUNKS} asserted assistant deltas; evidence: {}", output.display());
}
