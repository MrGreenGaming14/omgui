pub(crate) mod detail;

use std::collections::HashMap;

use iced::keyboard::{Key, Modifiers, key::Named};
use iced::{Element, Task, Vector};
use omgui_jam::{board::RunEntry, graph::{LoadError, to_toml}, run::Run};
use omgui_ui_core::{app::{App, Message}, shell};
use omgui_ui_session::{hooks, sessions::StateAccess as _};

use super::{active_root, current, current_mut, editor::{Edit, Editor, Field, ProgramField}, refresh, runs::{self, RunUi}};

#[derive(Default)]
pub(crate) struct State { pub runs: HashMap<String, RunUi> }

impl State {
    pub(crate) fn refresh(&mut self, entry: &RunEntry, old: Option<&RunEntry>, run: &Run, previous: Option<&Run>) {
        self.runs.entry(entry.id.clone()).or_default().refresh(entry, old, run, previous);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode { Canvas, Outline }

/// `At(scale, pan)`: an explicit scale and pan, e.g. zooming around the cursor.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Zoom { Fit, Actual, Scale(f32), At(f32, Vector) }

#[derive(Clone, Debug)]
pub(crate) enum Msg {
    Edit(Edit), Select(String), Escape, Mode(Mode), Definition(bool), ToggleInstance(String),
    Place(String, (f32, f32)), Pan(Vector), Zoom(Zoom), Focus(i8), Follow(bool), InspectFocus,
    Output, Environment, Copy(String), Session(String), Posts(String), Channel(String), Approve(String, String, bool, Option<String>),
    /// Edit / save the selected node's description.
    About(iced::widget::text_editor::Action), SaveAbout,
    RunPreview(String), ClosePreview,
}

pub(crate) fn app_message(msg: Msg) -> Message { Message::from(super::Msg::Graph(msg)) }
pub(crate) fn message(edit: Edit) -> Msg { Msg::Edit(edit) }

pub(crate) fn view(app: &App, width: f32) -> Element<'_, Message> {
    let Some(jam) = current(app) else { return super::empty::no_graph() };
    if let Some(preview) = &jam.preview {
        return runs::view(app, jam.snapshot.as_deref().unwrap(), &preview.run, &preview.ui, width, Some(&preview.name)).map(app_message);
    }
    let Some(run) = jam.selected_run() else { return super::empty::no_graph() };
    runs::view(app, jam.snapshot.as_deref().unwrap(), run, &jam.graph.runs[&run.id], width, None).map(app_message)
}

pub(crate) fn key(app: &App, key: &Key, mods: Modifiers) -> Option<Msg> {
    let jam = current(app)?;
    let (run, ui) = match &jam.preview {
        Some(preview) => (&preview.run, &preview.ui),
        None => { let run = jam.selected_run()?; (run, &jam.graph.runs[&run.id]) }
    };
    let editing = jam.preview.is_none() && ui.editor.editing() && runs::active(&run.status);
    let canvas = ui.mode != Some(Mode::Outline);
    match key.as_ref() {
        Key::Character("s" | "S") if mods.control() && editing => Some(message(Edit::Apply)),
        Key::Character("c" | "C") if mods.is_empty() && editing && ui.editor.selected().is_some() => Some(message(Edit::Connect)),
        Key::Named(Named::Delete) if mods.is_empty() && editing => Some(message(Edit::Delete)),
        Key::Character("f" | "F") if mods.is_empty() && canvas => Some(Msg::Zoom(Zoom::Fit)),
        Key::Named(Named::Tab) if canvas && !editing && (mods.is_empty() || mods == Modifiers::SHIFT) =>
            Some(Msg::Focus(if mods.shift() { -1 } else { 1 })),
        Key::Named(Named::ArrowDown | Named::ArrowRight) if canvas && mods.is_empty() && !editing => Some(Msg::Follow(true)),
        Key::Named(Named::ArrowUp | Named::ArrowLeft) if canvas && mods.is_empty() && !editing => Some(Msg::Follow(false)),
        Key::Named(Named::Enter) if canvas && mods.is_empty() && ui.focus.is_some() => Some(Msg::InspectFocus),
        _ => None,
    }
}

pub(crate) fn update(app: &mut App, msg: Msg) -> Task<Message> {
    let Some(root) = active_root(app) else { return Task::none() };
    match msg {
        Msg::Copy(value) => return iced::clipboard::write(value),
        Msg::Session(id) => return shell::open_session(app, id),
        Msg::Posts(author) => return super::update(app, super::Msg::ShowPosts { author }),
        Msg::Channel(channel) => return super::update(app, super::Msg::ShowChannel(channel)),
        Msg::Approve(run, path, approve, reviewed) => return (hooks::jam(app).approve)(app, &root, &run, &path, approve, reviewed.as_deref()),
        Msg::Edit(Edit::Apply) => return apply(app, root),
        Msg::RunPreview(name) => {
            let tile = super::keys::focused_tile(app).unwrap_or(super::Tile::Jam);
            return super::update(app, super::Msg::Header(tile, super::header::Msg::RunConfig(name)));
        }
        Msg::SaveAbout => return save_about(app, root),
        _ => {}
    }
    if current(app).is_some_and(|jam| jam.preview.is_some()) {
        update_preview(app, msg);
        return Task::none();
    }
    let model_roles = matches!(msg, Msg::Edit(Edit::Begin)).then(|| (hooks::delegation(app).model_roles)(app, &root));
    let refresh_review = matches!(msg, Msg::Edit(Edit::Add(_) | Edit::Delete | Edit::Node(Field::Id, _)
        | Edit::CommandKind(_) | Edit::Program(ProgramField::Argv | ProgramField::Shell, _)));
    let cwd = if refresh_review { app.sessions().get(&root).and_then(|session| session.cwd()) } else { None };
    let boards = app.services.boards.clone();
    let Some(jam) = current_mut(app) else { return Task::none() };
    let Some(id) = jam.selected_run().map(|run| run.id.clone()) else { return Task::none() };
    let run = jam.runs.iter().filter_map(|run| run.as_ref().ok()).find(|run| run.id == id).unwrap();
    let ui = jam.graph.runs.get_mut(&id).unwrap();
    let saved = run.loaded.top();
    let active = runs::active(&run.status);
    match msg {
        Msg::Select(path) | Msg::Edit(Edit::Select(path)) => ui.select(run, path),
        Msg::Edit(Edit::Close) => ui.close(run),
        Msg::Escape => {
            if ui.editor.connect.take().is_some() {}
            else if ui.editor.editing() { ui.discard(run); }
            else { ui.close(run); }
        }
        Msg::Edit(Edit::Discard) => ui.discard(run),
        Msg::Edit(edit) if active => {
            if let Some(roles) = model_roles { ui.editor.model_roles = roles; }
            let selection = matches!(edit, Edit::Begin | Edit::EditEdge(_) | Edit::Connect);
            let old_id = matches!(edit, Edit::Node(Field::Id, _)).then(|| ui.editor.selected_id(ui.editor.graph(saved)).map(str::to_owned)).flatten();
            let added = matches!(edit, Edit::Add(_));
            if ui.editor.edit(saved, edit) {
                if let Some(new) = ui.editor.selected_id(ui.editor.graph(saved)) {
                    if let Some(old) = old_id.filter(|old| old != new) {
                        let position = ui.position(&old);
                        ui.draft_positions.remove(&old);
                        ui.draft_positions.insert(new.to_owned(), position);
                        if ui.path.as_deref() == Some(&old) { ui.path = Some(new.to_owned()); }
                    } else if added {
                        let rightmost = ui.positions.values().chain(ui.draft_positions.values()).max_by(|a, b| a.0.total_cmp(&b.0));
                        if let Some(&(x, y)) = rightmost { ui.draft_positions.insert(new.to_owned(), (x + 1.0, y)); }
                    }
                }
                ui.arrange(run);
            }
            if refresh_review { ui.review_programs(saved, cwd.as_deref()); }
            if !selection { ui.errors.clear(); ui.apply_error = None; }
        }
        Msg::Mode(mode) => ui.mode = Some(mode),
        Msg::Definition(value) => ui.definition = value,
        Msg::ToggleInstance(path) => {
            if !ui.expanded.remove(&path) { ui.expanded.insert(path); }
            ui.arrange(run);
        }
        Msg::About(action) => if let Some((_, content)) = &mut ui.about { content.perform(action); ui.about_error = None; },
        Msg::Place(node, position) => {
            if !saved.nodes.iter().any(|n| n.id == node) {
                if !active { return Task::none(); }
                ui.draft_positions.insert(node, position);
            } else {
                let previous = ui.positions.insert(node.clone(), position);
                ui.layout_error = save_layout(&boards, &root, &id, &ui.positions).err();
                if ui.layout_error.is_some() {
                    if let Some(previous) = previous { ui.positions.insert(node, previous); } else { ui.positions.remove(&node); }
                }
            }
        }
        Msg::Pan(pan) => ui.pan = pan,
        Msg::Zoom(zoom) => ui.zoom(zoom),
        Msg::Focus(direction) => ui.cycle(saved, direction),
        Msg::Follow(forward) => ui.follow(saved, forward),
        Msg::InspectFocus => { if let Some(focus) = ui.focus.clone() { ui.select(run, focus); } }
        Msg::Output => ui.full_output = !ui.full_output,
        Msg::Environment => ui.full_environment = !ui.full_environment,
        _ => {}
    }
    Task::none()
}

fn apply(app: &mut App, root: String) -> Task<Message> {
    refresh(app, root.clone());
    let Some(jam) = current(app) else { return Task::none() };
    let Some(run) = jam.selected_run() else { return Task::none() };
    let ui = &jam.graph.runs[&run.id];
    let saved = run.loaded.top();
    let graph = ui.editor.graph(saved);
    if !runs::active(&run.status) || ui.editor.conflict || graph == saved || ui.editor.program_error(graph).next().is_some() {
        return Task::none();
    }
    let id = run.id.clone();
    let ids: std::collections::HashSet<_> = graph.nodes.iter().map(|node| node.id.clone()).collect();
    let source = to_toml(graph);
    let errors: Vec<LoadError> = (hooks::jam(app).graph_validate)(app, &root, run, &source);
    if !errors.is_empty() {
        current_mut(app).unwrap().graph.runs.get_mut(&id).unwrap().errors = errors;
        return Task::none();
    }
    let reviewed: Vec<_> = ui.program_review.iter().map(|(key, _)| key.clone()).collect();
    match (hooks::jam(app).graph_apply)(app, &root, Some(&id), &source, false, Some(&reviewed)) {
        Ok(task) => {
            let boards = app.services.boards.clone();
            let jam = current_mut(app).unwrap();
            let ui = jam.graph.runs.get_mut(&id).unwrap();
            let had = ui.positions.len();
            ui.positions.retain(|node, _| ids.contains(node));
            ui.draft_positions.retain(|node, _| ids.contains(node));
            if !ui.draft_positions.is_empty() || had != ui.positions.len() {
                ui.positions.append(&mut ui.draft_positions);
                ui.layout_error = save_layout(&boards, &root, &id, &ui.positions).err();
            }
            ui.editor = Editor::default();
            ui.program_review.clear();
            ui.apply_error = None;
            ui.errors.clear();
            refresh(app, root);
            task
        }
        Err(error) => {
            current_mut(app).unwrap().graph.runs.get_mut(&id).unwrap().apply_error = Some(error);
            Task::none()
        }
    }
}

fn update_preview(app: &mut App, msg: Msg) {
    let Some(preview) = current_mut(app).and_then(|jam| jam.preview.as_mut()) else { return };
    let (run, ui) = (&preview.run, &mut preview.ui);
    let saved = run.loaded.top();
    match msg {
        Msg::Select(path) | Msg::Edit(Edit::Select(path)) => { ui.select(run, path); ui.definition = true; }
        Msg::Edit(Edit::Close) | Msg::Escape => ui.close(run),
        Msg::ClosePreview => current_mut(app).unwrap().preview = None,
        Msg::Mode(mode) => ui.mode = Some(mode),
        Msg::Definition(value) => ui.definition = value,
        Msg::ToggleInstance(path) => {
            if !ui.expanded.remove(&path) { ui.expanded.insert(path); }
            ui.arrange(run);
        }
        Msg::Place(node, position) => {
            if !saved.nodes.iter().any(|n| n.id == node) { return; }
            ui.positions.insert(node, position);
            let path = omgui_jam::graph::layout_path(&preview.file);
            ui.layout_error = super::preview::save_positions(&path, &ui.positions).err();
        }
        Msg::Pan(pan) => ui.pan = pan,
        Msg::Zoom(zoom) => ui.zoom(zoom),
        Msg::Focus(direction) => ui.cycle(saved, direction),
        Msg::Follow(forward) => ui.follow(saved, forward),
        Msg::InspectFocus => if let Some(focus) = ui.focus.clone() { ui.select(run, focus); ui.definition = true; },
        Msg::About(action) => if let Some((_, content)) = &mut ui.about { content.perform(action); ui.about_error = None; },
        _ => {}
    }
}

/// Save the selected node's description: to the config it came from, and into a live run's graph.
fn save_about(app: &mut App, root: String) -> Task<Message> {
    let Some(jam) = current_mut(app) else { return Task::none() };
    if let Some(preview) = &mut jam.preview {
        let Some((node, content)) = &preview.ui.about else { return Task::none() };
        let (node, text) = (node.clone(), content.text());
        preview.ui.about_error = preview.describe(&node, &text).err();
        return Task::none();
    }
    let Some(run) = jam.selected_run() else { return Task::none() };
    let id = run.id.clone();
    let Some((node, content)) = &jam.graph.runs[&id].about else { return Task::none() };
    let (node, text) = (node.clone(), content.text());
    let mut graph = run.loaded.top().clone();
    let Some(target) = graph.nodes.iter_mut().find(|n| n.id == node) else { return Task::none() };
    target.description = Some(text.trim().to_owned()).filter(|text| !text.is_empty());
    let file = graph.path.is_file().then(|| graph.path.clone());
    let saved = file.as_deref().map(|file| omgui_jam::graph::set_description(file, &node, &text));
    let (task, error) = if runs::active(&run.status) {
        match (hooks::jam(app).graph_apply)(app, &root, Some(&id), &to_toml(&graph), false, Some(&[])) {
            Ok(task) => (task, saved.and_then(Result::err)),
            Err(error) => (Task::none(), Some(error)),
        }
    } else {
        let error = match saved {
            Some(result) => result.err(),
            None => Some("This run has finished and its graph wasn't loaded from a saved config, so there is nowhere to save the description.".into()),
        };
        (Task::none(), error)
    };
    refresh(app, root);
    if let Some(ui) = current_mut(app).and_then(|jam| jam.graph.runs.get_mut(&id)) { ui.about_error = error; }
    task
}

fn save_layout(boards: &omgui_jam::board::Boards, root: &str, id: &str, positions: &super::canvas::Positions) -> Result<(), String> {
    let source = serde_json::to_string(positions).map_err(|error| error.to_string())?;
    boards.save_layout(root, id, &source).map_err(|error| error.to_string())
}
