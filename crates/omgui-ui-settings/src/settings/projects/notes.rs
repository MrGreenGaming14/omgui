use super::{Answer, StateAccess, call, refresh_context};
use iced::widget::{Space, column, container, row, text_editor};
use iced::{Alignment, Element, Fill, Task};
use omgui_projects::model::Notes;
use omgui_ui_core::app::{App, FeatureMsg, Message};
use omgui_ui_core::shell;
use omgui_ui_kit::style::{self, ButtonKind, Tone};
use omgui_ui_kit::theme::{SpaceRole, TextRole, sp, text_size, tokens};
use omgui_ui_kit::widgets::{action, check, label};
use omgui_util::error::Errc;
use omgui_util::fs::Snapshot;

pub const TAB: &str = "notes";
pub const COMMAND: &str = "panel.notes";

#[derive(Clone, Debug)]
pub enum Msg {
    Loaded(u64, Answer<(bool, Answer<Notes>)>),
    Edit(text_editor::Action),
    Share(bool),
    Save,
    Saved(String, Option<bool>, Answer<SavedNotes>),
    Revert,
    Reload,
}

#[derive(Clone, Debug)]
pub enum SavedNotes {
    Stored(Option<Notes>),
    ChangedOnDisk(Answer<Notes>),
}

#[derive(Default)]
pub(super) struct State { page: Option<Page>, request: u64 }

pub fn page(app: &App) -> Option<&Page> { app.projects().notes.page.as_ref() }

pub(super) fn saving(app: &App, project: &str) -> bool { page(app).is_some_and(|p| p.project == project && p.saving) }

pub(super) fn forget(app: &mut App, project: &str) {
    if page(app).is_some_and(|p| p.project == project) { app.projects_mut().notes.page = None; }
}

pub(super) fn has_changes(app: &App, project: &str) -> bool {
    page(app).is_some_and(|p| p.project == project && (p.is_dirty() || p.saving))
}

pub(super) fn renamed(app: &mut App, from: &str, to: &str) -> Task<Message> {
    if !page(app).is_some_and(|p| p.project == from) { return Task::none() }
    app.projects_mut().notes.page = Some(Page::new(to.to_owned()));
    load(app)
}

pub fn open_active(app: &mut App) -> Task<Message> {
    if let Some(project) = app.shell.workspace.project.clone() { return open(app, project); }
    app.notify("Open a project to edit its notes");
    Task::none()
}

pub fn open(app: &mut App, project: String) -> Task<Message> {
    let tab = shell::open_tab(app, TAB);
    if !app.shell.tiles.contains(TAB) && !app.shell.windows.is_detached(TAB) { return tab; }
    if page(app).is_none_or(|p| p.project != project) {
        if page(app).is_some_and(|p| p.is_dirty() || p.saving) {
            app.notify("Save or revert the current project's notes before opening another project's notes");
            return tab;
        }
        app.projects_mut().notes.page = Some(Page::new(project));
    }
    Task::batch([tab, load(app)])
}

fn load(app: &mut App) -> Task<Message> {
    let s = &mut app.projects_mut().notes;
    let Some(project) = s.page.as_ref().filter(|p| !p.saving).map(|p| p.project.clone()) else { return Task::none() };
    s.request += 1;
    let request = s.request;
    call(app, move |s| s.load_notes(&project), move |r| Msg::Loaded(request, r))
}

fn save(app: &mut App) -> Task<Message> {
    let s = app.projects_mut();
    let Some(p) = s.notes.page.as_mut() else { return Task::none() };
    if s.busy.contains(&p.project) {
        app.notify("Wait for the current project operation to finish");
        return Task::none();
    }
    let Some((shared, notes)) = p.save() else { return Task::none() };
    s.notes.request += 1;
    let (project, name) = (p.project.clone(), p.project.clone());
    call(app, move |s| match s.save_notes(&name, shared, notes) {
        Ok(stored) => Ok(SavedNotes::Stored(stored)),
        Err(e) if e.code == Errc::Conflict => Ok(SavedNotes::ChangedOnDisk(s.load_notes(&name).map_err(|e| e.to_string()).and_then(|(_, notes)| notes))),
        Err(e) => Err(e),
    }, move |r| Msg::Saved(project, shared, r))
}

impl FeatureMsg for Msg {
    fn update(self, app: &mut App) -> Task<Message> {
        if matches!(self, Self::Save) { return save(app); }
        let renaming = page(app).is_some_and(|p| app.shell.sidebar.renaming_project(&p.project));
        let s = &mut app.projects_mut().notes;
        let Some(p) = &mut s.page else { return Task::none() };
        match self {
            Self::Loaded(request, result) if request == s.request => match result {
                Ok((shared, notes)) => p.set_loaded(shared, notes),
                Err(e) => { (p.reloading, p.error) = (false, Some(e)); }
            },
            Self::Edit(action) if !renaming => p.edit(action),
            Self::Share(on) if !renaming && p.stored.is_some() => p.shared = on,
            Self::Revert if !p.saving => p.revert(),
            Self::Reload if p.reload() => return load(app),
            Self::Saved(project, shared, result) if p.project == project => {
                p.saved(shared, result);
                let context = if shared.is_some() || p.stored_shared { refresh_context(app, project) } else { Task::none() };
                return Task::batch([load(app), context]);
            }
            _ => {}
        }
        Task::none()
    }
}

pub fn view_tab(app: &App) -> Element<'_, Message> {
    let body = match page(app) {
        Some(p) => p.view(app.shell.sidebar.renaming_project(&p.project)),
        None => action("Open notes", ButtonKind::Secondary, Some(Message::Run(COMMAND.into()))).into(),
    };
    container(body).padding(sp(SpaceRole::M)).width(Fill).height(Fill).into()
}

#[derive(Debug, Default)]
pub struct Page {
    project: String,
    stored: Option<Answer<Notes>>,
    pub notes: text_editor::Content,
    original: Option<Snapshot>,
    pending: Option<Snapshot>,
    stored_shared: bool,
    shared: bool,
    saving: bool,
    reloading: bool,
    error: Option<String>,
}

impl Page {
    pub fn new(project: String) -> Self { Self { project, ..Self::default() } }
    pub fn project(&self) -> &str { &self.project }
    pub fn stored_text(&self) -> Option<&str> { self.stored_notes().map(|notes| notes.text.as_str()) }
    fn stored_notes(&self) -> Option<&Notes> { self.stored.as_ref()?.as_ref().ok() }
    fn edited(&self, text: &str) -> bool { self.stored_text().map_or(self.original.is_some(), |stored| stored != text) }
    fn shared_edit(&self) -> Option<bool> { (self.stored_shared != self.shared).then_some(self.shared) }
    pub fn is_dirty(&self) -> bool { self.shared_edit().is_some() || self.edited(&self.notes.text()) }
    fn current_matches(&self, file: &Snapshot) -> bool { self.stored_notes().is_some_and(|n| n.file.contents() == file.contents()) }
    pub fn conflict(&self) -> bool { self.original.as_ref().is_some_and(|base| !self.current_matches(base)) }
    fn editable(&self) -> bool { self.stored_notes().is_some() && !self.reloading }
    fn reset_notes(&mut self) {
        self.notes = text_editor::Content::with_text(self.stored_text().unwrap_or_default());
        self.original = None;
    }
    fn revert(&mut self) {
        self.reset_notes();
        (self.shared, self.error) = (self.stored_shared, None);
    }

    pub fn set_loaded(&mut self, shared: bool, notes: Answer<Notes>) {
        let text = self.notes.text();
        let keep = !self.reloading && self.edited(&text) && !notes.as_ref().is_ok_and(|n| n.text == text);
        let old = self.stored.replace(notes);
        if old.is_none() { self.error = None; }
        if !keep { self.reset_notes(); }
        else if self.original.is_none() { self.original = old.and_then(Result::ok).map(|n| n.file); }
        self.shared = self.shared_edit().unwrap_or(shared);
        (self.stored_shared, self.reloading) = (shared, false);
    }

    pub fn edit(&mut self, action: text_editor::Action) {
        if !self.editable() { return; }
        self.notes.perform(action);
        if self.original.is_some() && !self.edited(&self.notes.text()) { self.original = None; }
    }

    pub fn save(&mut self) -> Option<(Option<bool>, Option<(String, Snapshot)>)> {
        if self.saving || self.reloading { return None; }
        let text = self.notes.text();
        let notes = self.edited(&text).then(|| self.original.as_ref().or_else(|| self.stored_notes().map(|n| &n.file))).flatten().map(|file| (text, file.clone()));
        let shared = self.shared_edit();
        if notes.is_none() && shared.is_none() { return None; }
        self.pending = notes.as_ref().map(|(_, file)| file.clone());
        (self.saving, self.error) = (true, None);
        Some((shared, notes))
    }

    pub fn saved(&mut self, shared: Option<bool>, result: Answer<SavedNotes>) {
        self.saving = false;
        let pending = self.pending.take();
        let saved = match result {
            Ok(saved) => saved,
            Err(error) => return self.error = Some(error),
        };
        self.error = None;
        if let Some(shared) = shared { self.stored_shared = shared; }
        let Some(base) = pending else { return };
        if !self.current_matches(&base) {
            if let SavedNotes::Stored(Some(stored)) = saved
                && self.original.as_ref().is_some_and(|original| original.contents() == base.contents())
            {
                self.original = Some(stored.file);
            }
            return;
        }
        match saved {
            SavedNotes::Stored(Some(stored)) => {
                (self.stored, self.original) = (Some(Ok(stored)), None);
            }
            SavedNotes::ChangedOnDisk(current) => {
                self.stored = Some(current);
                self.original = (self.stored_text() != Some(self.notes.text().as_str())).then_some(base);
            }
            SavedNotes::Stored(None) => {}
        }
    }

    fn reload(&mut self) -> bool {
        if self.reloading || self.saving { return false; }
        (self.reloading, self.error) = (true, None);
        true
    }

    fn view(&self, renaming: bool) -> Element<'_, Message> {
        let title = label(&self.project, TextRole::Title, Tone::Normal);
        let hint = label("Your own notes for this project. Chats see them only while shared.", TextRole::Label, Tone::Muted);
        let unreadable = self.stored.as_ref().and_then(|n| n.as_ref().err()).map(|e| label(e.as_str(), TextRole::Caption, Tone::Danger));
        let changed = self.conflict().then(|| {
            let reload = action("Reload", ButtonKind::Secondary, (!self.saving && !self.reloading).then_some(Msg::Reload.into()));
            row![label("Changed outside Oh My GUI — reload before saving", TextRole::Caption, Tone::Danger), Space::new().width(Fill), reload].spacing(sp(SpaceRole::S)).align_y(Alignment::Center)
        });
        let loading = (self.reloading || self.stored.is_none() && self.error.is_none()).then(|| label(if self.reloading { "Reloading the notes…" } else { "Loading notes…" }, TextRole::Caption, Tone::Muted));
        let notes = text_editor(&self.notes).placeholder("Features to try, open questions, plans…").size(text_size(TextRole::Body)).font(tokens().font(TextRole::Body))
            .padding(style::editor_padding(sp(SpaceRole::S))).height(Fill).style(style::editor);
        let notes = if self.editable() && !renaming { notes.on_action(|a| Msg::Edit(a).into()) } else { notes };
        let share = self.stored.as_ref().map(|_| check(self.shared, "Use notes as agent context", |on| Msg::Share(on).into()));
        let dirty = self.is_dirty();
        let status = match &self.error {
            Some(e) => Some(label(e.as_str(), TextRole::Caption, Tone::Danger)),
            None => (!dirty && !self.saving && self.stored.is_some()).then(|| label("All changes saved", TextRole::Caption, Tone::Muted)),
        };
        let revert = dirty.then(|| action("Revert", ButtonKind::Ghost, (!self.saving).then_some(Msg::Revert.into())));
        let save = action(if self.saving { "Saving…" } else { "Save" }, ButtonKind::Primary, (dirty && !self.saving && !self.reloading).then_some(Msg::Save.into()));
        let actions = row![status, Space::new().width(Fill), revert, save].spacing(sp(SpaceRole::S)).align_y(Alignment::Center);
        column![title, hint, unreadable, changed, loading, notes, share, actions].spacing(sp(SpaceRole::S)).into()
    }
}
