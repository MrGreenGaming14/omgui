mod board;
mod canvas;
mod editor;
mod runs;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use iced::futures::{StreamExt, stream};
use iced::widget::{markdown, text_editor};
use iced::{Element, Subscription, Task, Vector};
use omgui_jam::board::{Board, Event};
use omgui_jam::graph;
use omgui_jam::run::{Control, NodeState, Run};
use omgui_jam::{MAIN, USER};
use omgui_ui_core::app::{App, FeatureMsg, Message};
use omgui_ui_core::commands::Command;
use omgui_ui_core::shell::{self, picker::{Choice, picker}};
use omgui_ui_kit::icons::Icon;
use omgui_ui_session::{hooks, sessions::StateAccess as _};

#[derive(Default)]
pub struct State {
    boards: HashMap<String, BoardUi>,
}

pub trait StateAccess {
    fn jam(&self) -> &State;
    fn jam_mut(&mut self) -> &mut State;
}

impl StateAccess for App {
    fn jam(&self) -> &State { self.state() }
    fn jam_mut(&mut self) -> &mut State { self.state_mut() }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Page { Channel(String), Runs }

impl Default for Page {
    fn default() -> Self { Self::Channel(MAIN.into()) }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum DraftKey { Post(String), Reply(String), Edit(String) }

#[derive(Default)]
struct Draft {
    title: String,
    content: text_editor::Content,
}

#[derive(Default)]
struct BoardUi {
    board: Option<Arc<Board>>,
    error: Option<String>,
    page: Page,
    unread_only: bool,
    mentions_only: bool,
    unread: usize,
    unread_posts: HashSet<String>,
    open: HashSet<String>,
    opened_unread: HashSet<String>,
    deleting: Option<String>,
    drafts: HashMap<DraftKey, Draft>,
    empty: Draft,
    prose: HashMap<String, (Option<i64>, Vec<markdown::Item>)>,
    runs: Vec<Result<Run, String>>,
    graphs: HashMap<String, runs::RunUi>,
    graph_error: Option<String>,
}

impl BoardUi {
    fn update_snapshot(&mut self, board: Arc<Board>) {
        if self.board.as_ref().is_some_and(|old| Arc::ptr_eq(old, &board)) { return; }
        let unread = board.unread(USER);
        self.unread = unread.len();
        self.unread_posts = unread.into_iter().map(|item| item.post).collect();
        let prior = self.board.replace(board);
        let board = self.board.as_deref().unwrap();
        let mut old_runs = std::mem::take(&mut self.runs).into_iter();
        self.runs.extend(board.runs.iter().enumerate().map(|(index, entry)| {
            let prev = old_runs.next();
            let old = prior.as_ref().and_then(|old| old.runs.get(index)).filter(|old| old.id == entry.id);
            if old == Some(entry) { return prev.unwrap(); }
            if old.is_some_and(|old| old.record == entry.record) {
                let prev = prev.unwrap();
                if let Ok(run) = &prev { self.graphs.get_mut(&entry.id).unwrap().refresh(entry, old, run, Some(run)); }
                return prev;
            }
            let run = Run::from_record(&entry.record);
            if let Ok(run) = &run {
                self.graphs.entry(entry.id.clone()).or_default().refresh(entry, old, run, prev.as_ref().and_then(|run| run.as_ref().ok()));
            }
            run
        }));
    }

    fn cache_open(&mut self) {
        let Some(board) = &self.board else { return; };
        if !self.open.is_empty() {
            for post in board.posts.iter().filter(|post| self.open.contains(&post.id)) { cache_thread(&mut self.prose, post); }
        }
    }

    fn draft(&self, key: &DraftKey) -> &Draft { self.drafts.get(key).unwrap_or(&self.empty) }
}

fn cache_thread(cache: &mut HashMap<String, (Option<i64>, Vec<markdown::Item>)>, post: &omgui_jam::board::Post) {
    for (id, edited, content) in std::iter::once((&post.id, post.edited, &post.content)).chain(post.replies.iter().map(|r| (&r.id, r.edited, &r.content))) {
        if !cache.get(id).is_some_and(|(stamp, _)| *stamp == edited) {
            cache.insert(id.clone(), (edited, markdown::parse(content).collect()));
        }
    }
}

#[derive(Clone, Debug)]
enum Action {
    Page(Page), Unread(bool), Mentions(bool), Toggle(String),
    Title(DraftKey, String), Body(DraftKey, text_editor::Action), Submit(DraftKey),
    BeginEdit(String), CancelEdit(String), ConfirmDelete(Option<String>), Delete(String),
    Link(markdown::Uri), Session(String), Control(String, Control),
    NewGraph, Graph(String, editor::Edit), Place(String, String, (f32, f32)), Pan(String, Vector), History(String),
    Approve(String, String, bool),
}

#[derive(Clone, Debug)]
enum Msg { Load(String), Changed(Result<Event, u64>), Act(String, Action) }

impl FeatureMsg for Msg {
    fn update(self, app: &mut App) -> Task<Message> { update(app, self) }
}

fn active_root(app: &App) -> Option<String> { hooks::jam_root(app, app.sessions().active.as_ref()?.as_str()) }

pub fn subscription(app: &App) -> Subscription<Message> {
    let boards = app.services.boards.clone();
    let changes = omgui_ui_core::watch::watch("jam-ui", move || boards.subscribe(), |event| Some(Message::from(Msg::Changed(event))));
    let load = active_root(app).map_or_else(Subscription::none, |root| Subscription::run_with(root, |root| {
        stream::iter([Message::from(Msg::Load(root.clone()))]).chain(stream::pending())
    }));
    Subscription::batch([changes, load])
}

fn refresh(app: &mut App, root: String) {
    let board = app.services.boards.load(&root);
    let ui = app.jam_mut().boards.entry(root).or_default();
    match board {
        Ok(board) => { ui.error = None; ui.update_snapshot(board); ui.cache_open(); }
        Err(error) => ui.error = Some(error.to_string()),
    }
}

fn update(app: &mut App, msg: Msg) -> Task<Message> {
    match msg {
        Msg::Load(root) => refresh(app, root),
        Msg::Changed(Ok(event)) => {
            let root = event.root();
            if !app.jam().boards.contains_key(root) && active_root(app).as_deref() != Some(root) { return Task::none(); }
            if let Some(ui) = app.jam_mut().boards.get_mut(root) {
                match &event {
                    Event::Edited { post, reply, .. } => {
                        ui.prose.remove(reply.as_ref().unwrap_or(post));
                    }
                    Event::Deleted { post, reply, .. } => {
                        let id = reply.as_ref().unwrap_or(post);
                        ui.prose.remove(id);
                        ui.drafts.remove(&DraftKey::Edit(id.clone()));
                        if reply.is_none() {
                            ui.open.remove(id);
                            ui.opened_unread.remove(id);
                            ui.drafts.remove(&DraftKey::Reply(id.clone()));
                            if let Some(post) = ui.board.as_ref().and_then(|board| board.post(id)) {
                                for reply in &post.replies {
                                    ui.prose.remove(&reply.id);
                                    ui.drafts.remove(&DraftKey::Edit(reply.id.clone()));
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
            refresh(app, root.to_owned());
        }
        Msg::Changed(Err(_)) => {
            let roots: Vec<_> = app.jam().boards.keys().cloned().collect();
            for root in roots {
                app.jam_mut().boards.get_mut(&root).unwrap().prose.clear();
                refresh(app, root);
            }
        }
        Msg::Act(root, action) => return act(app, root, action),
    }
    Task::none()
}

fn act(app: &mut App, root: String, action: Action) -> Task<Message> {
    if active_root(app).as_deref() != Some(&root) { return Task::none(); }
    let boards = app.services.boards.clone();
    let ui = app.jam_mut().boards.get_mut(&root).unwrap();
    let result = match action {
        Action::Page(page) => { ui.page = page; return Task::none(); }
        Action::Unread(only) => { ui.unread_only = only; ui.opened_unread.clear(); return Task::none(); }
        Action::Mentions(only) => { ui.mentions_only = only; return Task::none(); }
        Action::Title(key, title) => { ui.drafts.entry(key).or_default().title = title; return Task::none(); }
        Action::Body(key, edit) => { ui.drafts.entry(key).or_default().content.perform(edit); return Task::none(); }
        Action::CancelEdit(id) => { ui.drafts.remove(&DraftKey::Edit(id)); return Task::none(); }
        Action::ConfirmDelete(id) => { ui.deleting = id; return Task::none(); }
        Action::Link(uri) => { app.open_link(uri.as_str()); return Task::none(); }
        Action::Session(id) => return shell::open_session(app, id),
        Action::Control(id, control) => return hooks::jam_control(app, &root, &id, control),
        Action::NewGraph => return apply_graph(app, root, None),
        Action::Graph(run, editor::Edit::Apply) => return apply_graph(app, root, Some(run)),
        Action::Graph(id, edit) => {
            let Some(index) = ui.board.as_ref().unwrap().runs.iter().position(|entry| entry.id == id) else { return Task::none(); };
            let Ok(run) = &ui.runs[index] else { return Task::none(); };
            let state = ui.graphs.get_mut(&id).unwrap();
            if matches!(&edit, editor::Edit::Discard) { state.draft_positions.clear(); }
            if state.editor.edit(run.loaded.top(), edit) { state.arrange(run.loaded.top()); }
            return Task::none();
        }
        Action::Place(run, node, position) => {
            let Some(index) = ui.board.as_ref().unwrap().runs.iter().position(|entry| entry.id == run) else { return Task::none(); };
            let Ok(record) = &ui.runs[index] else { return Task::none(); };
            let state = ui.graphs.get_mut(&run).unwrap();
            if record.loaded.top().nodes.iter().any(|n| n.id == node) {
                let previous = state.positions.insert(node.clone(), position);
                if let Err(error) = save_layout(&boards, &root, &run, &state.positions) {
                    if let Some(previous) = previous { state.positions.insert(node, previous); } else { state.positions.remove(&node); }
                    state.layout_error = Some(error);
                } else { state.layout_error = None; }
            } else if state.editor.graph(record.loaded.top()).nodes.iter().any(|n| n.id == node) {
                state.draft_positions.insert(node, position);
            }
            return Task::none();
        }
        Action::Pan(run, pan) => { ui.graphs.get_mut(&run).unwrap().pan = pan; return Task::none(); }
        Action::History(run) => {
            let state = ui.graphs.get_mut(&run).unwrap();
            state.history = !state.history;
            return Task::none();
        }
        Action::Approve(run, path, yes) => return hooks::jam_approve(app, &root, &run, &path, yes),
        Action::Toggle(id) => {
            if ui.open.remove(&id) { ui.opened_unread.remove(&id); return Task::none(); }
            let Some(post) = ui.board.as_ref().and_then(|board| board.post(&id)) else { return Task::none(); };
            cache_thread(&mut ui.prose, post);
            ui.open.insert(id.clone());
            if ui.unread_posts.contains(&id) {
                let ids = std::iter::once(post.id.clone()).chain(post.replies.iter().map(|r| r.id.clone())).collect::<Vec<_>>();
                // Keep a just-read thread visible under the unread filter until it is closed.
                if ui.unread_only { ui.opened_unread.insert(id); }
                boards.mark_read(&root, USER, &ids)
            } else {
                return Task::none();
            }
        }
        Action::BeginEdit(id) => {
            let Some(post) = ui.board.as_ref().and_then(|board| board.post(&id)) else { return Task::none(); };
            let (title, content) = if post.id == id {
                (post.title.clone(), &post.content)
            } else {
                let reply = post.replies.iter().find(|reply| reply.id == id).unwrap();
                (String::new(), &reply.content)
            };
            ui.drafts.insert(DraftKey::Edit(id), Draft { title, content: text_editor::Content::with_text(content) });
            return Task::none();
        }
        Action::Submit(key) => {
            let Some(draft) = ui.drafts.get(&key) else { return Task::none(); };
            let content = draft.content.text();
            let result = match &key {
                DraftKey::Post(channel) => boards.post(&root, USER, Some(channel), &draft.title, &content).map(|_| ()),
                DraftKey::Reply(post) => boards.reply(&root, USER, post, &content).map(|_| ()),
                DraftKey::Edit(id) => boards.edit(&root, USER, id, ui.board.as_ref().and_then(|board| board.post(id)).filter(|post| post.id == *id).map(|_| draft.title.as_str()), Some(&content)),
            };
            if result.is_ok() { ui.drafts.remove(&key); }
            result
        }
        Action::Delete(id) => {
            ui.deleting = None;
            boards.delete(&root, USER, &id)
        }
    };
    if let Err(error) = result { app.notify(format!("Jam: {error}")); }
    Task::none()
}

fn apply_graph(app: &mut App, root: String, id: Option<String>) -> Task<Message> {
    let source = if let Some(id) = &id {
        // Load the latest revision before committing a draft, even if its Run event is still queued.
        refresh(app, root.clone());
        let ui = app.jam_mut().boards.get_mut(&root).unwrap();
        let state = ui.graphs.get_mut(id).unwrap();
        if state.editor.conflict || !state.editor.dirty() { return Task::none(); }
        let index = ui.board.as_ref().unwrap().runs.iter().position(|entry| entry.id == *id).unwrap();
        let Ok(run) = &ui.runs[index] else { return Task::none(); };
        let graph = state.editor.graph(run.loaded.top());
        if let Some(error) = state.editor.program_error(graph) {
            state.editor.error = Some(error);
            return Task::none();
        }
        graph::to_toml(graph)
    } else {
        graph::to_toml(&editor::starter())
    };
    match hooks::jam_graph_apply(app, &root, id.as_deref(), &source, id.is_none()) {
        Ok(task) => {
            let boards = app.services.boards.clone();
            let ui = app.jam_mut().boards.get_mut(&root).unwrap();
            if let Some(id) = &id {
                let state = ui.graphs.get_mut(id).unwrap();
                let index = ui.board.as_ref().unwrap().runs.iter().position(|entry| entry.id == *id).unwrap();
                let graph = state.editor.graph(ui.runs[index].as_ref().unwrap().loaded.top());
                if !state.draft_positions.is_empty() {
                    let mut positions = state.positions.clone();
                    positions.extend(std::mem::take(&mut state.draft_positions).into_iter().filter(|(id, _)| graph.nodes.iter().any(|node| node.id == *id)));
                    state.layout_error = save_layout(&boards, &root, id, &positions).err();
                }
                state.editor = editor::Editor::default();
            } else { ui.graph_error = None; }
            refresh(app, root);
            task
        }
        Err(error) => {
            let ui = app.jam_mut().boards.get_mut(&root).unwrap();
            if let Some(id) = &id { ui.graphs.get_mut(id).unwrap().editor.error = Some(error); }
            else { ui.graph_error = Some(error); }
            Task::none()
        }
    }
}

fn save_layout(boards: &omgui_jam::board::Boards, root: &str, run: &str, positions: &canvas::Positions) -> Result<(), String> {
    let json = serde_json::to_string(positions).map_err(|error| error.to_string())?;
    boards.save_layout(root, run, &json).map_err(|error| error.to_string())
}

pub const COMMANDS: &[Command] = &[
    Command::new("jam.open", "Open Jam board", "Jam", |app, _| open(app, false)),
    Command::new("jam.runs", "Open Jam runs", "Jam", |app, _| open(app, true)),
];

fn open(app: &mut App, runs: bool) -> Task<Message> {
    if let Some(root) = active_root(app) {
        refresh(app, root.clone());
        let ui = app.jam_mut().boards.get_mut(&root).unwrap();
        if runs { ui.page = Page::Runs; }
        else if ui.page == Page::Runs { ui.page = Page::default(); }
    }
    shell::open_tab(app, "jam")
}

pub fn chip(app: &App) -> Option<Element<'_, Message>> {
    let root = active_root(app)?;
    let ui = app.jam().boards.get(&root)?;
    let mut label = format!("Jam · {} unread", ui.unread);
    if let Some(run) = ui.runs.iter().rev().filter_map(|run| run.as_ref().ok()).find(|run| runs::active(&run.status)) {
        label.push_str(" · run ");
        label.push_str(runs::status(&run.status));
    }
    if ui.runs.iter().filter_map(|run| run.as_ref().ok()).any(|run| run.nodes.iter().any(|node| node.state == NodeState::Held)) {
        label.push_str(" · approval needed");
    }
    let choices = [("Open board", "jam.open"), ("Open runs", "jam.runs")].into_iter().map(|(label, id)| Choice {
        label: label.to_owned(), detail: None, current: false, on: Some(Message::Run(id.to_owned())),
    }).collect();
    Some(picker(app, "jam", Icon::CircleDot, label, false, false, choices))
}

pub fn view(app: &App) -> Element<'_, Message> {
    let Some(root) = active_root(app) else { return board::empty("Send jammin to start a Jam for this session."); };
    let Some(ui) = app.jam().boards.get(&root) else { return board::empty("Loading Jam…"); };
    if let Some(error) = &ui.error { return board::empty(error); }
    board::view(ui, ui.board.as_deref().unwrap()).map(move |action| Message::from(Msg::Act(root.clone(), action)))
}
