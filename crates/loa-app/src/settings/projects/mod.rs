//! The project page (instructions, ideas, pins, digest model, sessions, terminal history) and the New project form.

use crate::areas::projects::{History, Listing, Message, SavedIdeas};
use crate::kit::icons::{Icon, tinted};
use crate::kit::style::{self, ButtonKind, Surface, Tone};
use crate::kit::theme::{LayoutRole, SpaceRole, TextRole, sp, text_size, width};
use crate::kit::widgets::{label, list_editor};
use crate::settings::{action, check, field, scroll, section};
use iced::widget::{Column, Space, button, column, container, row, text_editor};
use iced::{Alignment, Element, Fill};
use loa_settings::projects::{DigestState, PinnedFile, ProjectOverview, ProjectSettings, SessionRow};
use loa_util::fs::Snapshot;
use loa_util::time::ago;
use std::path::PathBuf;

/// Decisions shown under a digest summary.
const SHOWN_DECISIONS: usize = 3;
/// Id of the New project name input, focused when the form opens.
pub const NAME_ID: &str = "loa-new-project-name";

/// An edit of the project screen that stays on the screen.
#[derive(Clone, Debug)]
pub enum Edit {
    Instructions(text_editor::Action),
    Ideas(text_editor::Action),
    ShareIdeas(bool),
    DigestModel(String),
    PinPath(String),
    PinNote(String),
    AddPin,
    RemovePin(usize),
    Revert,
    /// Delete project pressed (`true`) or cancelled.
    AskDelete(bool),
    /// A terminal conversation's Delete pressed, or cancelled with `None`.
    AskDeleteHistory(Option<String>),
}

/// The project screen of `project`: its overview and the settings draft.
#[derive(Debug, Default)]
pub struct Page {
    pub project: String,
    pub overview: Option<ProjectOverview>,
    now: i64,
    instructions: text_editor::Content,
    ideas: text_editor::Content,
    // If an overview arrived mid-edit, save against the file as it was before the edit.
    original_ideas: Option<Snapshot>,
    ideas_in_context: bool,
    /// Saving found the notes changed outside; their edit stays until reloaded.
    ideas_changed: bool,
    /// Reload pressed: the notes take no edit and nothing saves until the fresh overview arrives.
    ideas_reloading: bool,
    pinned: Vec<PinnedFile>,
    digest_model: String,
    new_pin: (String, String),
    saving: bool,
    error: Option<String>,
    pub confirm_delete: bool,
    pub confirm_delete_history: Option<String>,
}

impl Page {
    pub fn new(project: String) -> Self { Self { project, ..Self::default() } }

    /// Refreshes the overview without overwriting unsaved edits.
    pub fn set_overview(&mut self, overview: ProjectOverview, now: i64) {
        let keep_ideas = !self.ideas_reloading && self.ideas_edit().is_some();
        let keep = keep_ideas || self.settings_edited();
        let old = self.overview.replace(overview);
        if keep_ideas && self.original_ideas.is_none() {
            self.original_ideas = old.and_then(|o| o.ideas.ok()).map(|i| i.file);
        }
        (self.now, self.ideas_reloading) = (now, false);
        if !keep { self.reset(); } else if !keep_ideas { self.reset_ideas(); }
    }

    fn reset_ideas(&mut self) {
        self.ideas = text_editor::Content::with_text(self.stored_ideas().unwrap_or_default());
        (self.ideas_changed, self.original_ideas) = (false, None);
    }

    pub fn set_error(&mut self, error: String) { (self.saving, self.ideas_reloading, self.error) = (false, false, Some(error)); }

    /// A save finished: the settings, and the notes when stored, become the stored ones; changed notes keep their edit.
    pub fn saved(&mut self, result: Result<(ProjectSettings, SavedIdeas), String>) {
        self.saving = false;
        let (settings, ideas) = match result {
            Ok(saved) => saved,
            Err(error) => return self.error = Some(error),
        };
        (self.error, self.ideas_changed) = (None, matches!(ideas, SavedIdeas::ChangedOnDisk));
        if let Some(o) = &mut self.overview {
            o.settings = settings;
            if let SavedIdeas::Stored(Some(ideas)) = ideas { o.ideas = Ok(ideas); self.original_ideas = None; }
        }
    }

    /// The settings as edited; the folder is kept as stored.
    fn draft(&self) -> ProjectSettings {
        ProjectSettings {
            instructions: self.instructions.text().trim_end().to_owned(),
            pinned: self.pinned.clone(),
            digest_model: self.model().map(str::to_owned),
            folder: self.overview.as_ref().and_then(|o| o.settings.folder.clone()),
            ideas_in_context: self.ideas_in_context,
        }
    }

    fn model(&self) -> Option<&str> { Some(self.digest_model.trim()).filter(|m| !m.is_empty()) }

    fn stored_ideas(&self) -> Option<&str> { self.overview.as_ref().and_then(|o| o.ideas.as_ref().ok()).map(|i| i.text.as_str()) }

    fn ideas_editable(&self) -> bool { self.stored_ideas().is_some() && !self.ideas_reloading }

    fn ideas_edit(&self) -> Option<String> {
        let saved = self.stored_ideas()?;
        let ideas = self.ideas.text();
        (saved != ideas).then_some(ideas)
    }

    fn settings_edited(&self) -> bool {
        self.overview.as_ref().is_some_and(|o| {
            let s = &o.settings;
            s.instructions != self.instructions.text().trim_end() || s.pinned != self.pinned
                || s.digest_model.as_deref() != self.model() || s.ideas_in_context != self.ideas_in_context
        })
    }

    pub fn is_dirty(&self) -> bool { self.settings_edited() || self.ideas_edit().is_some() }

    fn reset(&mut self) {
        if let Some(o) = &self.overview {
            self.instructions = text_editor::Content::with_text(&o.settings.instructions);
            self.pinned.clone_from(&o.settings.pinned);
            self.digest_model = o.settings.digest_model.clone().unwrap_or_default();
            self.ideas_in_context = o.settings.ideas_in_context;
        }
        self.reset_ideas();
    }

    pub fn edit(&mut self, edit: Edit) {
        match edit {
            Edit::Instructions(action) => self.instructions.perform(action),
            Edit::Ideas(action) if self.ideas_editable() => self.ideas.perform(action),
            Edit::Ideas(_) => {}
            Edit::ShareIdeas(on) => self.ideas_in_context = on,
            Edit::DigestModel(model) => self.digest_model = model,
            Edit::PinPath(path) => self.new_pin.0 = path,
            Edit::PinNote(note) => self.new_pin.1 = note,
            Edit::AddPin => {
                let (path, note) = (self.new_pin.0.trim(), self.new_pin.1.trim());
                if !path.is_empty() && !self.pinned.iter().any(|p| p.path == path) {
                    self.pinned.push(PinnedFile { path: path.to_owned(), note: (!note.is_empty()).then(|| note.to_owned()) });
                    self.new_pin = Default::default();
                }
            }
            Edit::RemovePin(i) => {
                if i < self.pinned.len() {
                    self.pinned.remove(i);
                }
            }
            Edit::Revert => {
                self.reset();
                self.error = None;
            }
            Edit::AskDelete(ask) => self.confirm_delete = ask,
            Edit::AskDeleteHistory(id) => self.confirm_delete_history = id,
        }
    }

    /// Starts saving the draft and the notes, when edited, against the file as read.
    pub fn save(&mut self) -> Option<(ProjectSettings, Option<(String, Snapshot)>)> {
        if self.saving || self.ideas_reloading { return None; }
        let notes = self.ideas_edit().and_then(|text| {
            let file = self.original_ideas.as_ref().or_else(|| self.overview.as_ref()?.ideas.as_ref().ok().map(|i| &i.file))?;
            Some((text, file.clone()))
        });
        if notes.is_none() && !self.settings_edited() { return None; }
        (self.saving, self.error) = (true, None);
        Some((self.draft(), notes))
    }

    /// Starts reloading the notes; `false` while a reload is pending.
    pub fn reload_ideas(&mut self) -> bool {
        if self.ideas_reloading { return false; }
        (self.ideas_changed, self.ideas_reloading) = (false, true);
        true
    }

    /// Flips a listed session's context toggle; `false` when it already is so or isn't listed.
    pub fn set_included(&mut self, session: &str, included: bool) -> bool {
        let Some(row) = self.overview.as_mut().and_then(|o| o.sessions.iter_mut().find(|s| s.id == session && s.excluded == included)) else { return false };
        row.excluded = !included;
        true
    }

    pub fn view<'a>(&'a self, history: &'a History) -> Element<'a, Message> {
        let sessions = self.overview.as_ref().map(|o| o.sessions.len());
        // Asked for, the confirmation sits on top where it is seen, also when asked from the sidebar.
        let confirm = self.confirm_delete.then(|| container(self.delete_view(sessions)).padding(sp(SpaceRole::M)).style(style::container(Surface::Card)));
        let body: Element<'_, Message> = match &self.overview {
            None => label("Loading project…", TextRole::Label, Tone::Muted).into(),
            Some(o) => column![self.settings_view(), sessions_view(&o.sessions, self.now), (!self.confirm_delete).then(|| self.delete_view(sessions))].spacing(sp(SpaceRole::Xl)).into(),
        };
        let history = history.listing.as_ref().map(|listing| self.history_view(listing, history.busy.contains(&self.project)));
        scroll(container(column![self.header(), confirm, history, body].spacing(sp(SpaceRole::Xl)).max_width(width(LayoutRole::ContentWidth))).center_x(Fill))
    }

    fn history_view<'a>(&'a self, listing: &'a Listing, busy: bool) -> Element<'a, Message> {
        let hint = label("Open a terminal conversation to import it into this project.", TextRole::Label, Tone::Muted);
        let content: Element<'a, Message> = match listing {
            Ok(None) => label("Loading terminal history…", TextRole::Label, Tone::Muted).into(),
            Err(error) => label(error.as_str(), TextRole::Label, Tone::Danger).into(),
            Ok(Some(rows)) if rows.is_empty() => label("No saved terminal conversations.", TextRole::Label, Tone::Muted).into(),
            Ok(Some(rows)) => {
                let rows = rows.iter().map(|r| {
                    let body = column![label(r.title.as_str(), TextRole::Body, Tone::Normal), label(ago(self.now, r.modified), TextRole::Caption, Tone::Muted)].spacing(sp(SpaceRole::Xs)).width(Fill);
                    if self.confirm_delete_history.as_deref() == Some(r.id.as_str()) {
                        let actions = row![
                            label("Delete this terminal conversation?", TextRole::Caption, Tone::Danger),
                            Space::new().width(Fill),
                            action("Cancel", ButtonKind::Ghost, Some(Message::Edit(Edit::AskDeleteHistory(None)))),
                            action("Delete", ButtonKind::Danger, (!busy).then_some(Message::ConfirmDeleteHistory)),
                        ];
                        return container(column![body, actions.spacing(sp(SpaceRole::S)).align_y(Alignment::Center)].spacing(sp(SpaceRole::S))).padding([sp(SpaceRole::S), sp(SpaceRole::M)]).width(Fill).into();
                    }
                    // The Delete button takes its own clicks, as a session row's context toggle does.
                    let delete = action("Delete", ButtonKind::Ghost, (!busy).then(|| Message::Edit(Edit::AskDeleteHistory(Some(r.id.clone())))));
                    button(row![body, delete].spacing(sp(SpaceRole::M)).align_y(Alignment::Center)).padding([sp(SpaceRole::S), sp(SpaceRole::M)]).width(Fill)
                        .style(style::button(ButtonKind::Row { selected: false }))
                        .on_press_maybe((!busy).then(|| Message::OpenHistory(r.id.clone()))).into()
                });
                container(Column::with_children(rows)).style(style::container(Surface::Card)).into()
            }
        };
        section("OMP terminal history", column![hint, content].spacing(sp(SpaceRole::S)))
    }

    /// The Delete project section; after a press it asks to confirm.
    fn delete_view(&self, sessions: Option<usize>) -> Element<'_, Message> {
        let kept = match sessions {
            None | Some(0) => "Its instructions, ideas and pins are removed.".to_owned(),
            Some(1) => "Its instructions, ideas and pins are removed. Its session is kept, in no project.".to_owned(),
            Some(n) => format!("Its instructions, ideas and pins are removed. Its {n} sessions are kept, in no project."),
        };
        let actions = if self.confirm_delete {
            row![
                label(format!("Delete {}?", self.project), TextRole::Caption, Tone::Danger),
                Space::new().width(Fill),
                action("Cancel", ButtonKind::Ghost, Some(Message::Edit(Edit::AskDelete(false)))),
                action("Delete", ButtonKind::Danger, Some(Message::ConfirmDelete)),
            ]
        } else {
            row![Space::new().width(Fill), action("Delete project", ButtonKind::Secondary, Some(Message::Edit(Edit::AskDelete(true))))]
        };
        section("Delete project", column![label(kept, TextRole::Label, Tone::Muted), actions.spacing(sp(SpaceRole::S)).align_y(Alignment::Center)].spacing(sp(SpaceRole::S)))
    }

    fn header(&self) -> Element<'_, Message> {
        let details = self.overview.as_ref().map(|o| {
            let count = if o.sessions.len() == 1 { "1 session".to_owned() } else { format!("{} sessions", o.sessions.len()) };
            let folder = action(if o.cwd.is_some() { "Change folder…" } else { "Set folder…" }, ButtonKind::Ghost, Some(Message::ChangeFolder));
            row![label(format!("{}  ·  {count}", o.cwd.as_deref().unwrap_or("No folder")), TextRole::Caption, Tone::Muted), folder].spacing(sp(SpaceRole::S)).align_y(Alignment::Center)
        });
        let title = row![tinted(Icon::Folder, TextRole::Title, Tone::Normal), label(&self.project, TextRole::Title, Tone::Normal)].spacing(sp(SpaceRole::S)).align_y(Alignment::Center);
        let new_chat = button(row![tinted(Icon::Plus, TextRole::Body, Tone::Normal), label("New chat", TextRole::Body, Tone::Normal)].spacing(sp(SpaceRole::Xs)).align_y(Alignment::Center));
        let new_chat = new_chat.padding([sp(SpaceRole::Xs), sp(SpaceRole::M)]).style(style::button(ButtonKind::Secondary)).on_press(Message::NewChatIn(self.project.clone()));
        row![column![title, details].spacing(sp(SpaceRole::Xs)), Space::new().width(Fill), new_chat].align_y(Alignment::Center).into()
    }

    fn settings_view(&self) -> Element<'_, Message> {
        let hint = |s| label(s, TextRole::Label, Tone::Muted);
        let instructions = column![hint("Given to every chat in this project, like a CLAUDE.md for the whole project."), editor(&self.instructions, "Conventions, constraints, where things live…", Some(|a| Message::Edit(Edit::Instructions(a))))];
        let share = check(self.ideas_in_context, "Use ideas as agent context", |on| Message::Edit(Edit::ShareIdeas(on)));
        let unreadable = self.overview.as_ref().and_then(|o| o.ideas.as_ref().err()).map(|error| label(error.as_str(), TextRole::Caption, Tone::Danger));
        let changed = self.ideas_changed.then(|| {
            let reload = action("Reload", ButtonKind::Secondary, Some(Message::ReloadIdeas));
            row![label("Changed outside Loa — reload before saving", TextRole::Caption, Tone::Danger), Space::new().width(Fill), reload].spacing(sp(SpaceRole::S)).align_y(Alignment::Center)
        });
        let reloading = self.ideas_reloading.then(|| label("Reloading the notes…", TextRole::Caption, Tone::Muted));
        let notes = editor(&self.ideas, "Features to try, open questions, plans…", self.ideas_editable().then_some(|a| Message::Edit(Edit::Ideas(a))));
        let ideas = column![hint("Your own notes and ideas for this project. Chats see them only while shared."), unreadable, changed, reloading, notes, share];
        let pin_label = |p: &PinnedFile| p.note.as_ref().map_or_else(|| p.path.clone(), |n| format!("{}  ·  {n}", p.path));
        let pins = list_editor(&self.pinned, pin_label, |i| Message::Edit(Edit::RemovePin(i)), None, &self.new_pin.0, |p| Message::Edit(Edit::PinPath(p)), Message::Edit(Edit::AddPin));
        let note = field("Why it matters (optional)", &self.new_pin.1, |n| Message::Edit(Edit::PinNote(n))).on_submit(Message::Edit(Edit::AddPin));
        let empty = self.pinned.is_empty().then(|| hint("No pinned files. Type the path of a file every chat should know about."));
        let digest = column![hint("Model or role that writes session digests. Empty uses omp's smol role."), field("@smol", &self.digest_model, |m| Message::Edit(Edit::DigestModel(m))).width(width(LayoutRole::LabelColumn) * 2.0)];
        let dirty = self.is_dirty();
        let status = match &self.error {
            Some(error) => Some(label(error.as_str(), TextRole::Caption, Tone::Danger)),
            None => (!dirty && !self.saving).then(|| label("All changes saved", TextRole::Caption, Tone::Muted)),
        };
        let revert = dirty.then(|| action("Revert", ButtonKind::Ghost, (!self.saving).then_some(Message::Edit(Edit::Revert))));
        let save = action(if self.saving { "Saving…" } else { "Save" }, ButtonKind::Primary, (dirty && !self.saving && !self.ideas_reloading).then_some(Message::Save));
        let actions = row![status, Space::new().width(Fill), revert, save].spacing(sp(SpaceRole::S)).align_y(Alignment::Center);
        let gap = sp(SpaceRole::S);
        column![section("Shared instructions", instructions.spacing(gap)), section("Ideas", ideas.spacing(gap)), section("Pinned files", column![empty, pins, note].spacing(gap)), section("Digest model", digest.spacing(gap)), actions].spacing(sp(SpaceRole::L)).into()
    }
}

/// A multi-line editor of `content`, a few paragraphs high; disabled without `on_action`.
fn editor<'a>(content: &'a text_editor::Content, placeholder: &'a str, on_action: Option<impl Fn(text_editor::Action) -> Message + 'a>) -> Element<'a, Message> {
    let editor = text_editor(content).placeholder(placeholder);
    let editor = match on_action {
        Some(on_action) => editor.on_action(on_action),
        None => editor,
    };
    editor.size(text_size(TextRole::Body)).padding(sp(SpaceRole::S)).height(sp(SpaceRole::Xl) * 6.0).style(style::editor).into()
}

fn sessions_view(sessions: &[SessionRow], now: i64) -> Element<'_, Message> {
    let hint = label("Each session's digest is shared with new chats in this project. Turn a session off to keep it out.", TextRole::Label, Tone::Muted);
    let rows: Element<'_, Message> = if sessions.is_empty() {
        label("No sessions in this project yet.", TextRole::Label, Tone::Muted).into()
    } else {
        container(Column::with_children(sessions.iter().map(|s| session_row(s, now)))).style(style::container(Surface::Card)).into()
    };
    section("Sessions", column![hint, rows].spacing(sp(SpaceRole::S)))
}

/// A session: title, meta line ending in the digest state, the digest and the context toggle; the row opens it.
fn session_row(s: &SessionRow, now: i64) -> Element<'_, Message> {
    let title = s.title.as_deref().filter(|t| !t.trim().is_empty()).unwrap_or("Untitled session");
    let turns = if s.turns == 1 { "1 turn".to_owned() } else { format!("{} turns", s.turns) };
    let meta: Vec<String> = s.harness.clone().into_iter().chain([turns, ago(now, s.last_active)]).collect();
    let (state, tone) = match (s.excluded, s.digest_state, &s.digest_model) {
        (true, _, _) => ("not in context".to_owned(), Tone::Muted),
        (false, DigestState::Fresh, Some(model)) => (format!("digest by {model}"), Tone::Muted),
        (false, DigestState::Fresh, None) => ("digest up to date".to_owned(), Tone::Muted),
        (false, DigestState::Stale, _) => ("digest out of date".to_owned(), Tone::Warn),
        (false, DigestState::Missing, _) => ("no digest yet".to_owned(), Tone::Muted),
    };
    let meta = row![label(meta.join("  ·  "), TextRole::Caption, Tone::Muted), label("  ·  ", TextRole::Caption, Tone::Muted), label(state, TextRole::Caption, tone)];
    let digest = s.digest.iter().flat_map(|d| std::iter::once(label(d.summary.as_str(), TextRole::Label, Tone::Muted)).chain(d.decisions.iter().take(SHOWN_DECISIONS).map(|x| label(format!("• {x}"), TextRole::Caption, Tone::Muted))));
    let body = column![label(title, TextRole::Body, Tone::Normal), meta].extend(digest.map(Into::into)).spacing(sp(SpaceRole::Xs)).width(Fill);
    let session = s.id.clone();
    let include = check(!s.excluded, "In context", move |included| Message::SetIncluded { session: session.clone(), included });
    button(row![body, include].spacing(sp(SpaceRole::M)).align_y(Alignment::Center)).padding([sp(SpaceRole::S), sp(SpaceRole::M)]).width(Fill).style(style::button(ButtonKind::Row { selected: false })).on_press(Message::OpenSession(s.id.clone())).into()
}

/// An edit of the New project form.
#[derive(Clone, Debug)]
pub enum FormEdit {
    Name(String),
    Folder(String),
    Instructions(text_editor::Action),
}

/// The New project form: a name, the project's folder and optional shared instructions.
#[derive(Debug)]
pub struct NewProject {
    name: String,
    pub folder: String,
    instructions: text_editor::Content,
    creating: bool,
    pub error: Option<String>,
}

impl NewProject {
    pub fn new(folder: String) -> Self { Self { name: String::new(), folder, instructions: text_editor::Content::new(), creating: false, error: None } }

    pub fn edit(&mut self, edit: FormEdit) {
        match edit {
            FormEdit::Name(name) => self.name = name,
            FormEdit::Folder(folder) => (self.folder, self.error) = (folder, None),
            FormEdit::Instructions(action) => self.instructions.perform(action),
        }
    }

    pub fn failed(&mut self, error: String) { (self.creating, self.error) = (false, Some(error)) }

    fn can_create(&self) -> bool { !self.creating && !self.name.trim().is_empty() && !self.folder.trim().is_empty() }

    /// Starts creating: the name and settings; `None` while incomplete or already creating.
    pub fn create(&mut self) -> Option<(String, ProjectSettings)> {
        if !self.can_create() { return None; }
        (self.creating, self.error) = (true, None);
        let settings = ProjectSettings { instructions: self.instructions.text().trim_end().to_owned(), folder: Some(PathBuf::from(self.folder.trim())), ..ProjectSettings::default() };
        Some((self.name.trim().to_owned(), settings))
    }

    pub fn view(&self) -> Element<'_, Message> {
        let title = row![tinted(Icon::Folder, TextRole::Title, Tone::Normal), label("New project", TextRole::Title, Tone::Normal)].spacing(sp(SpaceRole::S)).align_y(Alignment::Center);
        let create = self.can_create().then_some(Message::Create);
        let hint = |s| label(s, TextRole::Label, Tone::Muted);
        let name = field("Launch plan", &self.name, |n| Message::Form(FormEdit::Name(n))).id(NAME_ID).on_submit_maybe(create.clone());
        let folder = row![field("/path/to/folder", &self.folder, |f| Message::Form(FormEdit::Folder(f))), action("Choose…", ButtonKind::Secondary, Some(Message::ChooseFormFolder))];
        let folder = column![hint("New chats in this project start here. Its .omgui folder links to every folder the project's chats run in."), folder.spacing(sp(SpaceRole::S)).align_y(Alignment::Center)];
        let editor = editor(&self.instructions, "Conventions, constraints, where things live…", Some(|a| Message::Form(FormEdit::Instructions(a))));
        let instructions = column![hint("Optional. Given to every chat in this project, like a CLAUDE.md for the whole project."), editor];
        let error = self.error.as_deref().map(|e| label(e, TextRole::Caption, Tone::Danger));
        let actions = row![error, Space::new().width(Fill), action("Cancel", ButtonKind::Ghost, Some(Message::CancelForm)), action(if self.creating { "Creating…" } else { "Create project" }, ButtonKind::Primary, create)];
        let gap = sp(SpaceRole::S);
        let content = column![title, section("Name", name), section("Folder", folder.spacing(gap)), section("Shared instructions", instructions.spacing(gap)), actions.spacing(gap).align_y(Alignment::Center)];
        scroll(container(content.spacing(sp(SpaceRole::L)).max_width(width(LayoutRole::ContentWidth))).center_x(Fill))
    }
}

#[cfg(test)]
#[test]
fn project_page_saves_ideas_separately_and_leaves_external_edits_alone() {
    use iced::widget::text_editor::{Action, Edit as TextEdit};
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("project.ideas.md");
    let load = || {
        let file = Snapshot::load(&file).unwrap();
        let text = String::from_utf8(file.contents().unwrap().to_vec()).unwrap();
        ProjectOverview { name: "project".into(), cwd: None, settings: ProjectSettings::default(), ideas: Ok(loa_settings::projects::Ideas { text, file }), sessions: vec![] }
    };
    std::fs::write(&file, "terminal\r\n").unwrap();
    let mut page = Page::new("project".into());
    page.set_overview(load(), 0);
    assert!(!page.is_dirty());
    page.edit(Edit::ShareIdeas(true));
    let (settings, notes) = page.save().unwrap();
    assert!(settings.ideas_in_context && notes.is_none());
    page.saved(Ok((settings, SavedIdeas::Stored(None))));
    page.edit(Edit::Ideas(Action::Edit(TextEdit::Paste(std::sync::Arc::new("local ".into())))));
    let (settings, notes) = page.save().unwrap();
    let (text, mut seen) = notes.unwrap();
    std::fs::write(&file, "changed outside").unwrap();
    assert!(!seen.save(text.as_bytes()).unwrap());
    page.saved(Ok((settings, SavedIdeas::ChangedOnDisk)));
    assert!(page.is_dirty());
    assert!(page.reload_ideas() && page.save().is_none());
    page.set_overview(load(), 0);
    assert!(!page.is_dirty());
}
