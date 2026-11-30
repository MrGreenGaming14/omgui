//! A peer's shared folder opened on this node: its files listed over `omp/folder/1`, folders entered, a file
//! opened in a preview, and with a write grant edited and saved back to the peer.

use iced::widget::{button, column, container, row, scrollable, text_editor};
use iced::{Alignment, Element, Fill, Task};
use loa_p2p::{FolderEntry, Node};

use super::{Message, State};
use crate::area::{Ctx, perform};
use crate::kit::icons::{Icon, tinted};
use crate::kit::style::{self, ButtonKind, Tone};
use crate::kit::theme::{LayoutRole, SpaceRole, TextRole, sp, text_size as ts, width};
use crate::kit::widgets::{card, icon_button, label, text_button};

type Answer<T> = Result<T, String>;

#[derive(Clone, Debug)]
pub enum FolderMessage {
    /// Enter the subfolder of the current folder with this name.
    Enter(String),
    /// Go to the folder `depth` levels below the shared folder (0 is the shared folder).
    Crumb(usize),
    Refresh,
    Listed(String, Answer<Vec<FolderEntry>>),
    /// Open the file of the current folder with this name.
    Open(String),
    Opened(String, Answer<Vec<u8>>),
    Edit(text_editor::Action),
    Save,
    Saved(String, Answer<()>),
    CloseFile,
    Close,
}

/// What an opened file shows: its text, or the size of a binary file.
enum Preview {
    Text(text_editor::Content),
    Binary(usize),
}

struct OpenFile {
    path: String,
    preview: Preview,
    dirty: bool,
    saving: bool,
}

/// The shared folder on screen.
pub struct Browser {
    node: Node,
    peer: String,
    peer_name: String,
    /// The granted folder, absolute on the peer.
    folder: String,
    /// The folder shown, relative to `folder`; empty for the folder itself.
    path: String,
    entries: Vec<FolderEntry>,
    can_write: bool,
    file: Option<OpenFile>,
    /// A listing is on its way.
    loading: bool,
}

/// `name` inside the relative folder `dir`.
fn join(dir: &str, name: &str) -> String { if dir.is_empty() { name.to_owned() } else { format!("{dir}/{name}") } }

fn size_text(bytes: u64) -> String {
    match bytes {
        b if b < 1024 => format!("{b} B"),
        b if b < 1024 * 1024 => format!("{:.1} KiB", b as f64 / 1024.0),
        b => format!("{:.1} MiB", b as f64 / (1024.0 * 1024.0)),
    }
}

impl Browser {
    pub fn new(node: Node, peer: String, peer_name: String, folder: String, entries: Vec<FolderEntry>, can_write: bool) -> Self {
        Self { node, peer, peer_name, folder, path: String::new(), entries, can_write, file: None, loading: false }
    }

    /// Asks the peer about `path` with `work(node, peer, folder, path)` and answers with `done(path, result)`.
    fn ask<T, F>(&self, path: String, work: impl FnOnce(Node, String, String, String) -> F, done: fn(String, Answer<T>) -> FolderMessage) -> Task<Message>
    where
        T: Send + 'static,
        F: Future<Output = loa_util::error::Result<T>> + Send + 'static,
    {
        let work = work(self.node.clone(), self.peer.clone(), self.folder.clone(), path.clone());
        perform(work, move |result| Message::Folder(done(path, result)))
    }

    fn list(&mut self, path: String) -> Task<Message> {
        self.loading = true;
        self.ask(path, |node, peer, folder, path| async move { node.list_folder(&peer, &folder, &path).await }, FolderMessage::Listed)
    }

    pub fn view(&self) -> Element<'_, FolderMessage> {
        let access = if self.can_write { "read, write" } else { "read only" };
        let title = column![label(self.folder.as_str(), TextRole::Title, Tone::Normal), label(format!("Shared by {} · {access}", self.peer_name), TextRole::Caption, Tone::Muted)];
        let actions = [text_button("Refresh", ButtonKind::Secondary, Some(FolderMessage::Refresh)), icon_button(Icon::X, "Close", Some(FolderMessage::Close))];
        let header = row![title.spacing(sp(SpaceRole::Xs)).width(Fill)].extend(actions).spacing(sp(SpaceRole::M)).align_y(Alignment::Center);

        let parts: Vec<&str> = self.path.split('/').filter(|part| !part.is_empty()).collect();
        let root = self.folder.rsplit('/').find(|part| !part.is_empty()).unwrap_or(self.folder.as_str());
        let crumbs = std::iter::once(root).chain(parts.iter().copied()).enumerate().map(|(depth, part)| {
            let chevron = (depth > 0).then(|| tinted(Icon::ChevronRight, TextRole::Caption, Tone::Muted));
            let crumb = button(label(part, TextRole::Label, Tone::Normal)).padding(sp(SpaceRole::Xs) / 2.0).style(style::button(ButtonKind::Row { selected: depth == parts.len() }));
            row![].push(chevron).push(crumb.on_press(FolderMessage::Crumb(depth))).align_y(Alignment::Center).into()
        });
        let crumbs = row(crumbs).spacing(sp(SpaceRole::Xs) / 2.0);

        let empty = self.entries.is_empty().then(|| label(if self.loading { "Listing…" } else { "This folder is empty" }, TextRole::Label, Tone::Muted));
        let selected = self.file.as_ref().and_then(|f| {
            let (dir, name) = f.path.rsplit_once('/').unwrap_or(("", f.path.as_str()));
            (dir == self.path).then_some(name)
        });
        let entries = self.entries.iter().map(|entry| {
            let selected = selected == Some(entry.name.as_str());
            let (glyph, detail, message) = match entry.dir {
                true => (Icon::Folder, String::new(), FolderMessage::Enter(entry.name.clone())),
                false => (Icon::FileText, size_text(entry.size), FolderMessage::Open(entry.name.clone())),
            };
            let content = row![tinted(glyph, TextRole::Body, Tone::Muted), label(entry.name.as_str(), TextRole::Label, Tone::Normal).width(Fill), label(detail, TextRole::Caption, Tone::Muted)];
            let content = content.spacing(sp(SpaceRole::S)).align_y(Alignment::Center);
            button(content).width(Fill).padding([sp(SpaceRole::Xs), sp(SpaceRole::S)]).style(style::button(ButtonKind::Row { selected })).on_press(message).into()
        });
        let list = column![].push(empty).extend(entries).spacing(sp(SpaceRole::Xs) / 2.0);
        let files = card(scrollable(list).height(Fill)).padding(sp(SpaceRole::Xs)).width(width(LayoutRole::ListWidth)).height(Fill);

        let preview = match &self.file {
            None => card(label("Pick a file to open it here", TextRole::Label, Tone::Muted)).center(Fill),
            Some(file) => {
                let editable = self.can_write && matches!(file.preview, Preview::Text(_));
                let state: Element<'_, FolderMessage> = match editable {
                    true => text_button(if file.saving { "Saving…" } else if file.dirty { "Save" } else { "Saved" }, ButtonKind::Primary, (file.dirty && !file.saving).then_some(FolderMessage::Save)),
                    false => label("View only", TextRole::Caption, Tone::Muted).into(),
                };
                let bar = row![tinted(Icon::FileText, TextRole::Body, Tone::Muted), label(file.path.as_str(), TextRole::Label, Tone::Normal).width(Fill), state, icon_button(Icon::X, "Close file", Some(FolderMessage::CloseFile))];
                let body: Element<'_, FolderMessage> = match &file.preview {
                    Preview::Text(content) => {
                        let editor = text_editor(content).size(ts(TextRole::Label)).font(iced::Font::MONOSPACE).height(Fill).padding(sp(SpaceRole::S));
                        if editable { editor.on_action(FolderMessage::Edit).into() } else { editor.into() }
                    }
                    Preview::Binary(size) => container(label(format!("Binary file, {}; no text preview", size_text(*size as u64)), TextRole::Label, Tone::Muted)).center(Fill).into(),
                };
                card(column![bar.spacing(sp(SpaceRole::S)).align_y(Alignment::Center), body].spacing(sp(SpaceRole::S))).padding(sp(SpaceRole::S)).height(Fill)
            }
        };
        let panes = row![files, container(preview).width(Fill).height(Fill)].spacing(sp(SpaceRole::M)).height(Fill);
        column![header, crumbs, panes].spacing(sp(SpaceRole::M)).padding([sp(SpaceRole::L), sp(SpaceRole::Xl)]).into()
    }
}

impl State {
    pub(super) fn folder_update(&mut self, message: FolderMessage, ctx: &mut Ctx) -> Task<Message> {
        use FolderMessage as M;
        let Some(browser) = &mut self.folder else { return Task::none() };
        match message {
            M::Enter(name) => return browser.list(join(&browser.path, &name)),
            M::Crumb(depth) => {
                let path = browser.path.split('/').filter(|p| !p.is_empty()).take(depth).collect::<Vec<_>>().join("/");
                return browser.list(path);
            }
            M::Refresh => return browser.list(browser.path.clone()),
            M::Listed(path, result) => {
                browser.loading = false;
                match result {
                    Ok(entries) => (browser.path, browser.entries) = (path, entries),
                    Err(e) => ctx.notify(format!("{} didn't list the folder: {e}", browser.peer_name)),
                }
            }
            M::Open(name) => return browser.ask(join(&browser.path, &name), |node, peer, folder, path| async move {
                node.read_folder_file(&peer, &folder, &path).await
            }, M::Opened),
            M::Opened(path, Ok(bytes)) => {
                let size = bytes.len();
                let preview = match String::from_utf8(bytes) {
                    Ok(text) if !text.contains('\0') => Preview::Text(text_editor::Content::with_text(&text)),
                    _ => Preview::Binary(size),
                };
                browser.file = Some(OpenFile { path, preview, dirty: false, saving: false });
            }
            M::Opened(path, Err(e)) => ctx.notify(format!("{} didn't open {path}: {e}", browser.peer_name)),
            M::Edit(action) => {
                let edit = action.is_edit();
                if (!edit || browser.can_write) && let Some(OpenFile { preview: Preview::Text(content), dirty, .. }) = &mut browser.file {
                    content.perform(action);
                    *dirty |= edit;
                }
            }
            M::Save => {
                let Some(file) = browser.file.as_mut().filter(|f| browser.can_write && !f.saving) else { return Task::none() };
                let Preview::Text(content) = &file.preview else { return Task::none() };
                let (bytes, path) = (content.text().into_bytes(), file.path.clone());
                file.saving = true;
                return browser.ask(path, move |node, peer, folder, path| async move {
                    node.write_folder_file(&peer, &folder, &path, &bytes).await
                }, M::Saved);
            }
            M::Saved(path, result) => {
                if let Some(file) = browser.file.as_mut().filter(|f| f.path == path) {
                    (file.saving, file.dirty) = (false, file.dirty && result.is_err());
                }
                match result {
                    Ok(()) => {
                        ctx.notify(format!("Saved {path} on {}", browser.peer_name));
                        return browser.list(browser.path.clone());
                    }
                    Err(e) => ctx.notify(format!("{} didn't save {path}: {e}", browser.peer_name)),
                }
            }
            M::CloseFile => browser.file = None,
            M::Close => { self.folder = None; ctx.close_screen(); }
        }
        Task::none()
    }
}
