//! Editor tiles: one `editor:<path>` tab per local text file. `open_ref` routes
//! every in-app file open: Ctrl/Cmd to the OS opener, renderable documents to
//! the Surfaces tile, anything else to an editor tab.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use iced::advanced::text::highlighter::Format;
use iced::widget::text_editor::{Action, Binding, Content, Cursor, KeyPress, Position, Status};
use iced::widget::{Space, column, container, markdown, row, scrollable, svg, text_editor};
use iced::{Alignment, Element, Fill, Font, Task};

use crate::app::{App, Message};
use crate::kit::icons::{Icon, tinted};
use crate::kit::style::{self, ButtonKind, Tone};
use crate::kit::text::format_bytes;
use crate::kit::theme::{SpaceRole as Sp, TextRole as T, sp, syntax_color, text_size as ts, tokens};
use crate::kit::widgets::{label, plain, text_button};

pub const PREFIX: &str = "editor:";
/// Larger text files open read-only; larger still get no text view.
const EDITABLE_MAX: u64 = 1 << 20;
pub(crate) const VIEW_MAX: u64 = 8 << 20;

pub fn is_tab(id: &str) -> bool { id.starts_with(PREFIX) }
fn tab_id(path: &Path) -> String { format!("{PREFIX}{}", path.display()) }

/// A file to open, with an optional 1-based line and column to put the cursor on.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct FileRef {
    pub path: PathBuf,
    pub line: Option<usize>,
    pub column: Option<usize>,
}

#[derive(Clone, Debug)]
pub enum Msg {
    Edit(String, Action),
    Save(String),
    Reload(String),
    /// Dismisses the changed-on-disk or deleted banner and keeps the buffer.
    KeepMine(String),
    SaveAndClose(String),
    DiscardAndClose(String),
    KeepEditing(String),
    /// Switches a Markdown or SVG file between its rendered preview and the editor.
    TogglePreview(String),
    /// A link clicked in a Markdown preview.
    Link(String, markdown::Uri),
}

impl crate::app::FeatureMsg for Msg {
    fn update(self, app: &mut crate::app::App) -> iced::Task<crate::app::Message> { update(app, self) }
}


fn own(msg: Msg) -> Message { Message::from(msg) }

#[derive(Default)]
pub struct State {
    docs: HashMap<String, Doc>,
}

/// Reaches this feature's state in [`App`](crate::app::App).
pub trait StateAccess {
    fn editor(&self) -> &State;
    fn editor_mut(&mut self) -> &mut State;
}

impl StateAccess for crate::app::App {
    fn editor(&self) -> &State { self.state() }
    fn editor_mut(&mut self) -> &mut State { self.state_mut() }
}


pub(crate) type Stamp = (SystemTime, u64);

struct Doc {
    path: PathBuf,
    name: String,
    /// The tab label: the file name, marked while there are unsaved edits.
    title: String,
    body: Body,
    stamp: Option<Stamp>,
    dirty: bool,
    banner: Option<Banner>,
    /// The rendering shown instead of the editor while a Markdown or SVG file is in preview.
    preview: Option<Preview>,
}

enum Preview {
    Markdown(Vec<markdown::Item>),
    Svg(svg::Handle),
}

enum Body {
    Text { content: Content, editable: bool },
    Binary(u64),
    TooLarge(u64),
    Unreadable(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Banner {
    /// The file changed on disk while the buffer has unsaved edits.
    Changed,
    /// The file was deleted or moved away.
    Gone,
    /// A close was requested while the buffer has unsaved edits.
    Closing,
}

impl Doc {
    fn set_dirty(&mut self, dirty: bool) {
        self.dirty = dirty;
        self.title = if dirty { format!("{} •", self.name) } else { self.name.clone() };
    }

    fn reload(&mut self) {
        let cursor = match &self.body { Body::Text { content, .. } => Some(content.cursor()), _ => None };
        (self.body, self.stamp) = load(&self.path);
        if let (Some(cursor), Body::Text { content, .. }) = (cursor, &mut self.body) {
            let line = cursor.position.line.min(content.line_count().saturating_sub(1));
            content.move_to(Cursor { position: Position { line, column: 0 }, selection: None });
        }
        if self.preview.is_some() { self.preview = rendered(&self.path, &self.body) }
        self.banner = None;
        self.set_dirty(false);
    }
}

/// Whether the editor tile can show `path` rendered: Markdown and SVG are text that renders.
fn previewable(path: &Path) -> bool {
    path.extension().is_some_and(|ext| ["md", "markdown", "svg"].iter().any(|known| ext.eq_ignore_ascii_case(known)))
}

/// The buffer rendered, unsaved edits included.
fn rendered(path: &Path, body: &Body) -> Option<Preview> {
    let Body::Text { content, .. } = body else { return None };
    match path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("svg")) {
        true => Some(Preview::Svg(svg::Handle::from_memory(content.text().into_bytes()))),
        false => previewable(path).then(|| Preview::Markdown(markdown::parse(&content.text()).collect())),
    }
}

pub(crate) fn stamp(path: &Path) -> Option<Stamp> {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

fn load(path: &Path) -> (Body, Option<Stamp>) {
    let stamp = stamp(path);
    let body = match std::fs::metadata(path) {
        Err(error) => Body::Unreadable(error.to_string()),
        Ok(meta) if meta.len() > VIEW_MAX => Body::TooLarge(meta.len()),
        Ok(meta) => match std::fs::read(path) {
            Err(error) => Body::Unreadable(error.to_string()),
            Ok(bytes) => match String::from_utf8(bytes) {
                Ok(text) if !text.contains('\0') => Body::Text { content: Content::with_text(&text), editable: meta.len() <= EDITABLE_MAX },
                _ => Body::Binary(meta.len()),
            },
        },
    };
    (body, stamp)
}

/// Puts the cursor on 1-based `line` and `column`, clamped to the text.
fn goto(content: &mut Content, line: usize, column: usize) {
    let line = line.saturating_sub(1).min(content.line_count().saturating_sub(1));
    let column = content.line(line).map_or(0, |text| {
        text.text.char_indices().nth(column.saturating_sub(1)).map_or(text.text.len(), |(index, _)| index)
    });
    content.move_to(Cursor { position: Position { line, column }, selection: None });
}

/// Opens a local file in the app: with `os` through the system opener, a
/// renderable document in the Surfaces tile, anything else in an editor tab.
pub fn open_ref(app: &mut App, file: FileRef, os: bool) -> Task<Message> {
    let path = match omgui_util::fs::canonicalize(&file.path) {
        Ok(path) if path.is_file() => path,
        Ok(path) => {
            app.notify(format!("Can't open {}: not a file", path.display()));
            return Task::none();
        }
        Err(error) => {
            app.notify(format!("Can't open {}: {error}", file.path.display()));
            return Task::none();
        }
    };
    if os {
        let opened = app.services.opener.open_path(&path);
        app.report(&format!("Can't open {}", path.display()), opened);
        return Task::none();
    }
    // A line to go to means editing the text, which for HTML is the editor; other documents still render.
    if crate::surfaces::renders(app, &path) && !(file.line.is_some() && crate::surfaces::is_html(&path)) {
        return crate::surfaces::open_document(app, path);
    }
    let id = tab_id(&path);
    let doc = app.editor_mut().docs.entry(id.clone()).or_insert_with(|| {
        let (body, stamp) = load(&path);
        let name = path.file_name().map_or_else(|| path.display().to_string(), |name| name.to_string_lossy().into_owned());
        // Markdown and SVG open rendered, unless the reference points at a line to edit.
        let preview = file.line.is_none().then(|| rendered(&path, &body)).flatten();
        Doc { title: name.clone(), name, path, body, stamp, dirty: false, banner: None, preview }
    });
    if let (Some(line), Body::Text { content, .. }) = (file.line, &mut doc.body) {
        doc.preview = None;
        goto(content, line, file.column.unwrap_or(1));
    }
    let focus = text_editor_id(&id);
    Task::batch([crate::shell::open_tab(app, &id), iced::widget::operation::focus(focus)])
}

fn text_editor_id(id: &str) -> iced::widget::Id { iced::widget::Id::from(format!("omgui-{id}")) }

/// The tab label and icon of an open editor tab.
pub(crate) fn tab_label<'a>(app: &'a App, id: &str) -> Option<(&'a str, Option<Icon>)> {
    app.editor().docs.get(id).map(|doc| (doc.title.as_str(), Some(Icon::FileText)))
}

/// Whether closing tab `id` has to wait for the user: a dirty buffer shows the
/// unsaved-changes banner instead. Callers check that the close can happen first.
pub fn close_blocked(app: &mut App, id: &str) -> bool {
    let Some(doc) = app.editor_mut().docs.get_mut(id) else { return false };
    if !doc.dirty {
        app.editor_mut().docs.remove(id);
        return false;
    }
    doc.banner = Some(Banner::Closing);
    if let Some((pane, index)) = app.shell.tiles.find(id) {
        app.shell.tiles.select(pane, index);
    }
    true
}

/// The profile tick: forgets clean buffers whose tab is gone, puts back tabs of
/// dirty ones (a layout reset or profile switch must not drop edits), and
/// reloads files changed on disk, or flags them when the buffer is dirty.
pub fn check(app: &mut App) -> Task<Message> {
    let ids: Vec<String> = app.editor().docs.keys().cloned().collect();
    for id in ids {
        if !app.shell.tiles.holds(&id) {
            if app.editor().docs.get(&id).is_some_and(|doc| doc.dirty) {
                app.shell.tiles.open(&id, false);
            } else {
                app.editor_mut().docs.remove(&id);
                continue;
            }
        }
        let Some(doc) = app.editor_mut().docs.get_mut(&id) else { continue };
        let now = stamp(&doc.path);
        if now == doc.stamp { continue }
        doc.stamp = now;
        match (now, doc.dirty) {
            (None, _) => doc.banner = Some(Banner::Gone),
            (Some(_), false) => doc.reload(),
            (Some(_), true) if doc.banner != Some(Banner::Closing) => doc.banner = Some(Banner::Changed),
            (Some(_), true) => {}
        }
    }
    Task::none()
}

pub fn update(app: &mut App, msg: Msg) -> Task<Message> {
    match msg {
        Msg::Edit(id, action) => {
            if let Some(doc) = app.editor_mut().docs.get_mut(&id) && let Body::Text { content, editable } = &mut doc.body {
                let edit = action.is_edit();
                if edit && !*editable { return Task::none() }
                content.perform(action);
                if edit && !doc.dirty { doc.set_dirty(true) }
            }
        }
        Msg::Save(id) => { save(app, &id); }
        Msg::Reload(id) => if let Some(doc) = app.editor_mut().docs.get_mut(&id) { doc.reload() },
        Msg::KeepMine(id) | Msg::KeepEditing(id) => if let Some(doc) = app.editor_mut().docs.get_mut(&id) { doc.banner = None },
        Msg::TogglePreview(id) => if let Some(doc) = app.editor_mut().docs.get_mut(&id) {
            doc.preview = if doc.preview.is_some() { None } else { rendered(&doc.path, &doc.body) };
            if doc.preview.is_none() { return iced::widget::operation::focus(text_editor_id(&id)) }
        },
        Msg::Link(id, uri) => return preview_link(app, &id, &uri),
        Msg::SaveAndClose(id) => if save(app, &id) { return close(app, &id) },
        Msg::DiscardAndClose(id) => return close(app, &id),
    }
    Task::none()
}

/// Follows a link clicked in a Markdown preview: web links go to the browser,
/// local ones open relative to the Markdown file.
fn preview_link(app: &mut App, id: &str, uri: &str) -> Task<Message> {
    if omgui_util::text::is_http_url(uri) {
        app.open_link(uri);
        return Task::none();
    }
    let Some(base) = app.editor().docs.get(id).and_then(|doc| doc.path.parent().map(Path::to_path_buf)) else { return Task::none() };
    let target = uri.split('#').next().unwrap_or_default();
    if target.is_empty() { return Task::none() }
    let target = target.strip_prefix("file://").unwrap_or(target);
    open_ref(app, FileRef { path: base.join(target), line: None, column: None }, false)
}

fn close(app: &mut App, id: &str) -> Task<Message> {
    app.editor_mut().docs.remove(id);
    crate::shell::tiles::close_tab(app, id)
}

/// Writes the buffer back (temp file and rename); whether it is now saved.
fn save(app: &mut App, id: &str) -> bool {
    let Some(doc) = app.editor_mut().docs.get_mut(id) else { return false };
    let Body::Text { content, editable: true } = &doc.body else { return false };
    if !doc.dirty { return true }
    match omgui_util::fs::write_atomic(&doc.path, content.text().as_bytes(), None) {
        Ok(()) => {
            doc.stamp = stamp(&doc.path);
            doc.banner = None;
            doc.set_dirty(false);
            true
        }
        Err(error) => {
            let text = format!("Can't save {}: {error}", doc.path.display());
            app.notify(text);
            false
        }
    }
}

fn bind(press: KeyPress, id: &str) -> Option<Binding<Message>> {
    if !matches!(press.status, Status::Focused { .. }) { return None }
    let m = press.modifiers;
    if m.command() {
        match press.key.to_latin(press.physical_key) {
            Some('s') => return Some(Binding::Custom(own(Msg::Save(id.to_owned())))),
            Some('c' | 'x' | 'v' | 'a') => {}
            // Leave other shortcuts to the app keymap instead of typing the letter.
            Some(_) if !(cfg!(windows) && m.alt()) => return None,
            _ => {}
        }
    }
    Binding::from_key_press(press)
}

pub(crate) fn highlight(highlight: &iced::highlighter::Highlight, _theme: &iced::Theme) -> Format<Font> {
    let t = tokens();
    Format { color: highlight.color().map(|color| syntax_color(color, &t)), font: highlight.font() }
}

/// Renders editor tab `id`; `None` when no buffer is open for it.
pub(crate) fn view<'a>(app: &'a App, id: &str) -> Option<Element<'a, Message>> {
    let doc = app.editor().docs.get(id)?;
    let editable = matches!(doc.body, Body::Text { editable: true, .. });
    let status: Element<'a, Message> = match (&doc.body, doc.dirty) {
        (Body::Text { editable: true, .. }, dirty) => text_button(if dirty { "Save" } else { "Saved" }, ButtonKind::Primary, dirty.then(|| own(Msg::Save(id.to_owned())))),
        (Body::Text { .. }, _) => label(format!("Read only, over {}", format_bytes(EDITABLE_MAX)), T::Caption, Tone::Muted).into(),
        _ => Space::new().into(),
    };
    let toggle = (previewable(&doc.path) && matches!(doc.body, Body::Text { .. }))
        .then(|| text_button(if doc.preview.is_some() { "Edit" } else { "Preview" }, ButtonKind::Secondary, Some(own(Msg::TogglePreview(id.to_owned())))));
    let header = row![
        tinted(Icon::FileText, T::Body, Tone::Muted),
        label(doc.path.display().to_string(), T::Caption, Tone::Muted).width(Fill),
    ].push(toggle).push(status).spacing(sp(Sp::S)).align_y(Alignment::Center);
    let tab = id.to_owned();
    let msg = move |make: fn(String) -> Msg| Some(own(make(tab.clone())));
    let banner: Option<Element<'a, Message>> = doc.banner.map(|banner| {
        let (text, actions): (&str, Vec<Element<'a, Message>>) = match banner {
            Banner::Changed => ("This file changed on disk.", vec![
                text_button("Reload", ButtonKind::Danger, msg(Msg::Reload)),
                text_button("Keep mine", ButtonKind::Secondary, msg(Msg::KeepMine)),
            ]),
            Banner::Gone => ("This file is no longer on disk. Saving writes it again.", vec![text_button("Dismiss", ButtonKind::Secondary, msg(Msg::KeepMine))]),
            Banner::Closing => ("This file has unsaved changes.", vec![
                text_button("Save and close", ButtonKind::Primary, if editable { msg(Msg::SaveAndClose) } else { None }),
                text_button("Discard and close", ButtonKind::Danger, msg(Msg::DiscardAndClose)),
                text_button("Keep editing", ButtonKind::Secondary, msg(Msg::KeepEditing)),
            ]),
        };
        row![plain(text, T::Caption).width(Fill)].extend(actions).spacing(sp(Sp::S)).align_y(Alignment::Center).into()
    });
    let placeholder = |text: String| -> Element<'a, Message> { container(label(text, T::Body, Tone::Muted)).center(Fill).into() };
    let body = match &doc.body {
        Body::Text { .. } if let Some(Preview::Markdown(items)) = &doc.preview => {
            let link = id.to_owned();
            let rendered = markdown::view(items, style::markdown(&tokens())).map(move |uri| own(Msg::Link(link.clone(), uri)));
            scrollable(container(rendered).padding(sp(Sp::M)).width(Fill)).height(Fill).style(style::scrollbar_iced).into()
        }
        Body::Text { .. } if let Some(Preview::Svg(handle)) = &doc.preview => {
            container(svg(handle.clone()).width(Fill).height(Fill)).padding(sp(Sp::M)).center(Fill).into()
        }
        Body::Text { content, .. } => {
            let (edit, keys) = (id.to_owned(), id.to_owned());
            let token = doc.path.extension().map_or_else(String::new, |ext| ext.to_string_lossy().into_owned());
            text_editor(content)
                .id(text_editor_id(id))
                .on_action(move |action| own(Msg::Edit(edit.clone(), action)))
                .key_binding(move |press| bind(press, &keys))
                .highlight_with::<iced::highlighter::Highlighter>(iced::highlighter::Settings { theme: iced::highlighter::Theme::Base16Ocean, token }, highlight)
                .font(tokens().font(T::Mono))
                .size(ts(T::Label))
                .height(Fill)
                .padding(sp(Sp::S))
                .style(style::editor)
                .into()
        }
        Body::Binary(size) => placeholder(format!("Binary file, {}; no text view", format_bytes(*size))),
        Body::TooLarge(size) => placeholder(format!("{} is over {}; no text view", format_bytes(*size), format_bytes(VIEW_MAX))),
        Body::Unreadable(error) => placeholder(format!("Can't read this file: {error}")),
    };
    Some(column![header].push(banner).push(body).spacing(sp(Sp::S)).padding(sp(Sp::S)).height(Fill).into())
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use iced::widget::text_editor::Edit;
    use omgui_contracts::harness::UrlOpener;
    use omgui_util::error::{Errc, Result, fail};

    use super::*;
    use crate::app::tests::TestApp;
    use crate::shell::tiles;

    struct Recorder(Arc<Mutex<Vec<PathBuf>>>);

    impl UrlOpener for Recorder {
        fn open_url(&self, _url: &str) -> Result<()> { fail(Errc::Unsupported, "no web opening in tests") }
        fn open_path(&self, path: &Path) -> Result<()> {
            self.0.lock().unwrap().push(path.to_path_buf());
            Ok(())
        }
    }

    fn file(test: &TestApp, name: &str, text: &str) -> PathBuf {
        let path = test.dir.path().join(name);
        std::fs::write(&path, text).unwrap();
        omgui_util::fs::canonicalize(path).unwrap()
    }

    fn open(test: &mut TestApp, path: &Path, line: Option<usize>, column: Option<usize>, os: bool) {
        let task = { let _e = test.runtime.enter(); open_ref(&mut test.app, FileRef { path: path.to_owned(), line, column }, os) };
        test.run(task);
    }

    fn buffer(test: &TestApp, id: &str) -> String {
        match &test.app.editor().docs[id].body { Body::Text { content, .. } => content.text(), _ => panic!("not text") }
    }

    fn banner(test: &TestApp, id: &str) -> Option<Banner> { test.app.editor().docs[id].banner }
    fn send(test: &mut TestApp, msg: Msg) { test.send(Message::from(msg)) }
    fn type_x(test: &mut TestApp, id: &str) { send(test, Msg::Edit(id.into(), Action::Edit(Edit::Insert('x')))) }
    fn tick(test: &mut TestApp) { test.send(Message::Shell(crate::shell::Msg::CheckProfile)) }
    fn tile_close(test: &mut TestApp, id: &str) {
        let (pane, index) = test.app.shell.tiles.find(id).expect("the tab is open");
        test.send(Message::Shell(crate::shell::Msg::Tiles(tiles::Msg::Close(pane, index))));
    }

    #[test]
    fn open_ref_routes_to_editor_surfaces_os_or_notice() {
        let opened = Arc::new(Mutex::new(Vec::new()));
        let mut test = crate::app::tests::TestApp::test_with_opener("fake", Arc::new(Recorder(Arc::clone(&opened))));
        let rs = file(&test, "main.rs", "fn main() {\n    let a = 1;\n}\n");
        let id = tab_id(&rs);
        open(&mut test, &rs, Some(2), Some(5), false);
        assert!(test.app.shell.tiles.holds(&id));
        let Body::Text { content, editable: true } = &test.app.editor().docs[&id].body else { panic!("an editable buffer") };
        assert_eq!(content.cursor().position, Position { line: 1, column: 4 });

        let png = file(&test, "x.png", "not really a png");
        open(&mut test, &png, None, None, false);
        assert!(!test.app.editor().docs.contains_key(&tab_id(&png)));
        assert!(!test.app.shell.tiles.holds(&tab_id(&png)));

        let other = file(&test, "notes.txt", "hi");
        open(&mut test, &other, None, None, true);
        assert_eq!(*opened.lock().unwrap(), vec![other.clone()]);
        assert!(!test.app.editor().docs.contains_key(&tab_id(&other)));
        assert!(!test.app.shell.tiles.holds(&tab_id(&other)));

        let missing = test.dir.path().join("missing.rs");
        open(&mut test, &missing, None, None, false);
        assert!(test.app.shell.notice.as_deref().unwrap_or_default().contains("missing.rs"));
        assert!(!test.app.shell.tiles.holds(&tab_id(&missing)));
        let dir = test.dir.path().to_owned();
        open(&mut test, &dir, None, None, false);
        assert!(test.app.shell.notice.as_deref().unwrap_or_default().contains("not a file"));
        assert_eq!(test.app.editor().docs.len(), 1);
    }

    #[test]
    fn dirty_tabs_ask_before_closing() {
        let mut test = crate::app::tests::TestApp::test("fake");
        let path = file(&test, "a.rs", "abc");
        let id = tab_id(&path);
        open(&mut test, &path, None, None, false);
        type_x(&mut test, &id);
        tile_close(&mut test, &id);
        assert!(test.app.shell.tiles.holds(&id));
        assert_eq!(banner(&test, &id), Some(Banner::Closing));
        send(&mut test, Msg::KeepEditing(id.clone()));
        assert_eq!(banner(&test, &id), None);
        let task = { let _e = test.runtime.enter(); tiles::close_tab(&mut test.app, &id) };
        test.run(task);
        assert!(test.app.shell.tiles.holds(&id));
        assert_eq!(banner(&test, &id), Some(Banner::Closing));
        send(&mut test, Msg::DiscardAndClose(id.clone()));
        assert!(!test.app.shell.tiles.holds(&id) && !test.app.editor().docs.contains_key(&id));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "abc");

        open(&mut test, &path, None, None, false);
        type_x(&mut test, &id);
        tile_close(&mut test, &id);
        send(&mut test, Msg::SaveAndClose(id.clone()));
        assert!(!test.app.shell.tiles.holds(&id) && !test.app.editor().docs.contains_key(&id));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "xabc");

        open(&mut test, &path, None, None, false);
        tile_close(&mut test, &id);
        assert!(!test.app.shell.tiles.holds(&id) && !test.app.editor().docs.contains_key(&id));
    }

    #[test]
    fn disk_changes_reload_or_flag_and_saves_write() {
        let mut test = crate::app::tests::TestApp::test("fake");
        let path = file(&test, "a.rs", "one");
        let id = tab_id(&path);
        open(&mut test, &path, None, None, false);
        std::fs::write(&path, "two two").unwrap();
        tick(&mut test);
        assert_eq!(buffer(&test, &id), "two two");

        type_x(&mut test, &id);
        std::fs::write(&path, "three three three").unwrap();
        tick(&mut test);
        assert_eq!(buffer(&test, &id), "xtwo two");
        assert_eq!(banner(&test, &id), Some(Banner::Changed));
        send(&mut test, Msg::Reload(id.clone()));
        assert_eq!(buffer(&test, &id), "three three three");
        assert!(!test.app.editor().docs[&id].dirty && banner(&test, &id).is_none());

        type_x(&mut test, &id);
        send(&mut test, Msg::Save(id.clone()));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "xthree three three");
        assert!(!test.app.editor().docs[&id].dirty);
        tick(&mut test);
        assert!(banner(&test, &id).is_none(), "our own save is not a disk change");

        std::fs::remove_file(&path).unwrap();
        tick(&mut test);
        assert_eq!(banner(&test, &id), Some(Banner::Gone));

        let big = file(&test, "big.txt", &"a".repeat((EDITABLE_MAX + 1) as usize));
        let big_id = tab_id(&big);
        open(&mut test, &big, None, None, false);
        type_x(&mut test, &big_id);
        assert!(!test.app.editor().docs[&big_id].dirty);
        assert!(matches!(test.app.editor().docs[&big_id].body, Body::Text { editable: false, .. }));
        assert_eq!(buffer(&test, &big_id).len(), (EDITABLE_MAX + 1) as usize);
    }

    #[test]
    fn layout_reset_keeps_only_dirty_buffers() {
        let mut test = crate::app::tests::TestApp::test("fake");
        let dirty = file(&test, "dirty.rs", "d");
        let clean = file(&test, "clean.rs", "c");
        let (dirty_id, clean_id) = (tab_id(&dirty), tab_id(&clean));
        open(&mut test, &dirty, None, None, false);
        open(&mut test, &clean, None, None, false);
        type_x(&mut test, &dirty_id);
        test.send(Message::Shell(crate::shell::Msg::Tiles(tiles::Msg::Reset)));
        assert!(!test.app.shell.tiles.holds(&dirty_id) && !test.app.shell.tiles.holds(&clean_id));
        tick(&mut test);
        assert!(test.app.shell.tiles.holds(&dirty_id));
        assert_eq!(buffer(&test, &dirty_id), "xd");
        assert!(!test.app.shell.tiles.holds(&clean_id) && !test.app.editor().docs.contains_key(&clean_id));
    }

    #[test]
    fn markdown_opens_rendered_toggles_and_follows_relative_links() {
        let mut test = crate::app::tests::TestApp::test("fake");
        let notes = file(&test, "notes.md", "# Notes\n\nSee [main](main.rs).\n");
        let main = file(&test, "main.rs", "fn main() {}\n");
        let id = tab_id(&notes);
        open(&mut test, &notes, None, None, false);
        assert!(test.app.editor().docs[&id].preview.is_some(), "Markdown opens rendered");
        send(&mut test, Msg::Link(id.clone(), "main.rs".into()));
        assert!(test.app.shell.tiles.holds(&tab_id(&main)), "a relative link opens beside the Markdown file");
        send(&mut test, Msg::TogglePreview(id.clone()));
        assert!(test.app.editor().docs[&id].preview.is_none());
        type_x(&mut test, &id);
        send(&mut test, Msg::TogglePreview(id.clone()));
        assert!(test.app.editor().docs[&id].preview.is_some(), "the preview renders the unsaved buffer");
        let other = file(&test, "other.md", "a\nb\n");
        open(&mut test, &other, Some(2), None, false);
        assert!(test.app.editor().docs[&tab_id(&other)].preview.is_none(), "a line reference opens the editor");
        let logo = file(&test, "logo.svg", "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"4\" height=\"4\"/>\n");
        open(&mut test, &logo, None, None, false);
        assert!(matches!(test.app.editor().docs[&tab_id(&logo)].preview, Some(Preview::Svg(_))), "SVG opens rendered");
    }
}
