use crate::sessions::StateAccess as _;
use crate::surfaces::StateAccess as _;
use super::{Msg as SurfacesMsg, TAB, body, code, hint, m, tab, warning};
use crate::app::{App, Message};
use crate::kit::style::{ButtonKind, Tone};
use crate::kit::theme::{SpaceRole as Sp, TextRole, sp, tokens};
use crate::kit::widgets::{action, label};
use crate::sessions::Session;
use crate::tools::Shared;
use crate::watch::{PtrKey, watch};
use iced::widget::{column, container, row, scrollable, space};
use iced::{Element, Fill, Subscription, Task};
use omgui_bus::SessionId;
use omgui_contracts::harness::{HarnessSession, McpAppPermission, SessionState};
use omgui_core::NodeId;
use omgui_surfaces::browser::mcp_app::{BrowserApp, ToolRequest};
use serde_json::Value;
use std::sync::Arc;
use std::time::Duration;

#[derive(Default)]
pub(super) struct State {
    generation: u64,
    open: Option<Open>,
}

struct Open {
    generation: u64,
    owner: SessionId,
    harness: Arc<dyn HarnessSession>,
    result: NodeId,
    server: String,
    /// The app's HTML resource, shown by the Code view.
    html: Arc<str>,
    browser: Option<Arc<BrowserApp>>,
    view: Option<tab::State>,
    requested: Option<ToolRequest>,
    running: bool,
    call: Option<iced::task::Handle>,
    error: Option<String>,
}

#[derive(Clone)]
pub enum Msg {
    Open(SessionId, NodeId),
    Opened(u64, Result<Shared<BrowserApp>, String>),
    Tab(u64, tab::Message),
    Tick,
    Request(u64, Result<Option<ToolRequest>, String>),
    Confirm(u64, Value, bool),
    NativeConfirm(u64, String, bool),
    Replied(u64, Option<String>),
    Changed,
    Close,
}

impl std::fmt::Debug for Msg {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str("McpApp") }
}

fn msg(value: Msg) -> Message { m(SurfacesMsg::McpApp(value)) }

fn harness(session: &Session) -> Option<&Arc<dyn HarnessSession>> {
    session.harness.as_ref().filter(|h| session.is_local() && h.state() != SessionState::Closed)
}

pub(crate) fn results(session: &Session) -> Vec<NodeId> {
    harness(session).and_then(|h| h.mcp_apps()).map_or_else(Vec::new, |apps| apps.borrow().iter().map(|app| app.result).collect())
}

fn current(app: &App, open: &Open) -> bool {
    app.sessions().active.as_ref() == Some(&open.owner) && app.sessions().get(open.owner.as_str()).and_then(harness)
        .is_some_and(|harness| Arc::ptr_eq(harness, &open.harness) && harness.mcp_apps().is_some_and(|apps| apps.borrow().iter().any(|app| app.result == open.result)))
}

impl State {
    pub(super) fn close(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.open = None;
    }
}

pub(super) fn changed(app: &mut App) {
    if app.surfaces().mcp_app.open.as_ref().is_some_and(|open| !current(app, open)) {
        app.surfaces_mut().mcp_app.close();
    }
}

pub(super) fn subscription(app: &App) -> Subscription<Message> {
    let changes = app.sessions().active().and_then(harness).and_then(|h| {
        let mut apps = h.mcp_apps()?;
        apps.mark_changed();
        Some(watch(PtrKey(h), move || apps, |()| Some(msg(Msg::Changed))))
    });
    let permissions = app.sessions().active().and_then(harness).and_then(|h| {
        let mut permissions = h.mcp_app_permission()?;
        permissions.mark_changed();
        Some(watch((PtrKey(h), "MCP app permissions"), move || permissions, |()| Some(msg(Msg::Changed))))
    });
    let poll = app.surfaces().mcp_app.open.as_ref().filter(|open| current(app, open) && open.browser.is_some())
        .map(|_| iced::time::every(Duration::from_millis(200)).map(|_| msg(Msg::Tick)));
    Subscription::batch(changes.into_iter().chain(permissions).chain(poll))
}

fn start(app: &mut App, owner: SessionId, result: NodeId) -> Task<Message> {
    if app.sessions().active.as_ref() != Some(&owner) { return Task::none() }
    let Some(harness) = app.sessions().get(owner.as_str()).and_then(harness).cloned() else { return Task::none() };
    let Some(apps) = harness.mcp_apps() else { return Task::none() };
    let Some(snapshot) = apps.borrow().iter().find(|app| app.result == result).cloned() else { return Task::none() };
    let Some(config) = app.surfaces().hub.as_ref().and_then(|hub| hub.config().browser.clone()) else {
        app.notify("Install Chrome or Chromium to view this MCP app");
        return Task::none();
    };
    let state = &mut app.surfaces_mut().mcp_app;
    state.close();
    let generation = state.generation;
    state.open = Some(Open { generation, owner, harness, result, server: snapshot.server.clone(), html: Arc::from(snapshot.html.as_str()), browser: None, view: None, requested: None, running: false, call: None, error: None });
    let dark = tokens().is_dark();
    let open = Task::perform(async move {
        BrowserApp::open(config, &snapshot, dark).await.map(|browser| Shared(Arc::new(browser)))
            .map_err(|_| "Chrome could not start the isolated MCP app view".to_owned())
    }, move |result| msg(Msg::Opened(generation, result)));
    Task::batch([crate::shell::open_tab(app, TAB), open])
}

pub(super) fn update(app: &mut App, message: Msg) -> Task<Message> {
    match message {
        Msg::Open(owner, result) => return start(app, owner, result),
        Msg::Close => app.surfaces_mut().mcp_app.close(),
        _ => changed(app),
    }
    let surfaces = app.surfaces_mut();
    let state = &mut surfaces.mcp_app;
    let Some(open) = &mut state.open else { return Task::none() };
    let generation = state.generation;
    match message {
        Msg::Opened(g, Ok(Shared(browser))) if g == generation => {
            let Some(hub) = &surfaces.hub else { return Task::none() };
            let (mut view, task) = tab::State::open(browser.surface(), &hub.config().fonts);
            view.set_source(code::Origin::Html(Arc::clone(&open.html)));
            (open.view, open.browser) = (Some(view), Some(browser));
            return task.map(move |value| msg(Msg::Tab(g, value)));
        }
        Msg::Opened(g, Err(error)) if g == generation => open.error = Some(error),
        Msg::Tab(g, value) if g == generation => {
            let Some(view) = &mut open.view else { return Task::none() };
            return view.update(value).0.map(move |value| msg(Msg::Tab(g, value)));
        }
        Msg::Tick if !open.running && open.requested.is_none() => {
            let Some(browser) = &open.browser else { return Task::none() };
            let browser = browser.clone();
            open.running = true;
            return Task::perform(async move { browser.poll().await.map_err(|error| error.msg) }, move |value| msg(Msg::Request(generation, value)));
        }
        Msg::Request(g, result) if g == generation => {
            open.running = false;
            match result {
                Ok(request) => open.requested = request,
                Err(error) => {
                    open.error = Some(error);
                    open.view = None;
                    open.browser = None;
                }
            }
        }
        Msg::Confirm(g, id, allowed) if g == generation => {
            if open.requested.as_ref().is_none_or(|request| request.id != id) { return Task::none() }
            let (Some(request), Some(browser)) = (open.requested.take(), open.browser.clone()) else { return Task::none() };
            open.running = true;
            let (harness, result) = (open.harness.clone(), open.result);
            let (task, handle) = Task::perform(async move {
                let reply = if allowed {
                    harness.call_mcp_app_tool(g, result, &request.name, request.arguments).await.map_err(|error| error.msg)
                } else {
                    Err("The user declined this tool call".to_owned())
                };
                let error = if allowed { reply.as_ref().err().cloned() } else { None };
                browser.reply(&request.id, reply).await.err().map(|e| e.msg).or(error)
            }, move |error| msg(Msg::Replied(g, error))).abortable();
            open.call = Some(handle.abort_on_drop());
            return task;
        }
        Msg::NativeConfirm(g, id, allowed) if g == generation => {
            if let Err(error) = open.harness.answer_mcp_app_permission(g, open.result, &id, allowed) {
                open.error = Some(error.msg);
            }
        }
        Msg::Replied(g, error) if g == generation => {
            (open.running, open.error, open.call) = (false, error, None);
        }
        _ => {}
    }
    Task::none()
}

pub(super) fn view(app: &App) -> Option<Element<'_, Message>> {
    let state = &app.surfaces().mcp_app;
    let open = state.open.as_ref().filter(|open| current(app, open))?;
    let generation = state.generation;
    let header = row![body("MCP app"), space::horizontal(), action("Close app", ButtonKind::Ghost, Some(msg(Msg::Close)))];
    let app_view = match &open.view {
        Some(view) => view.view(super::overlay_open(app)).map(move |value| msg(Msg::Tab(generation, value))),
        None if open.error.is_none() => hint("Opening MCP app…").into(),
        None => space().into(),
    };
    let permission = native_permission(open);
    let confirmation = if let Some(permission) = permission {
        let answer = |allow| msg(Msg::NativeConfirm(generation, permission.request_id.clone(), allow));
        Some(confirm(format!("Claude asks to allow {}", permission.tool), &permission.arguments, answer))
    } else {
        open.requested.as_ref().map(|request| {
            let answer = |allow| msg(Msg::Confirm(generation, request.id.clone(), allow));
            confirm(format!("Allow {} to run {}?", open.server, request.name), &request.arguments, answer)
        })
    };
    let controls = column![header].push(confirmation).push(open.error.as_deref().map(warning)).spacing(sp(Sp::S)).padding(sp(Sp::M));
    Some(column![controls, container(app_view).height(Fill)].into())
}

fn native_permission(open: &Open) -> Option<Arc<McpAppPermission>> {
    let permissions = open.harness.mcp_app_permission()?;
    let active = permissions.borrow();
    active.as_ref().filter(|request| request.result == open.result && request.view == open.generation).cloned()
}

fn confirm(prompt: String, args: &Value, answer: impl Fn(bool) -> Message) -> Element<'static, Message> {
    let prompt = body(prompt);
    let args = label(serde_json::to_string_pretty(args).unwrap_or_default(), TextRole::Caption, Tone::Normal);
    let args = container(scrollable(args).height(iced::Length::Shrink)).max_height(128);
    let allow = action("Run tool", ButtonKind::Accent, Some(answer(true)));
    let deny = action("Decline", ButtonKind::Ghost, Some(answer(false)));
    column![prompt, args, row![allow, deny].spacing(sp(Sp::S))].spacing(sp(Sp::Xs)).into()
}
