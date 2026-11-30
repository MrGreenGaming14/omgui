//! Browse or type the path of a document to open.

use super::theme;
use crate::kit::icons::Icon;
use crate::kit::style::{self, ButtonKind, Surface};
use crate::kit::theme::{SpaceRole as Sp, TextRole, sp, text_size};
use iced::widget::{button, column, container, row, scrollable};
use iced::{Center, Element};
use loa_surfaces::docs::FORMATS;
use std::path::{Path, PathBuf};

struct Entry { path: PathBuf, name: String, is_dir: bool }

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Message { Up, Enter(PathBuf), Choose(PathBuf), PathChanged(String), PathSubmitted }

pub(crate) struct FilePicker { dir: PathBuf, input: String, entries: Vec<Entry>, error: Option<String> }

impl FilePicker {
    pub(crate) fn new(dir: &Path) -> Self {
        let mut picker = Self { dir: PathBuf::new(), input: String::new(), entries: Vec::new(), error: None };
        picker.enter(dir.to_path_buf());
        picker
    }

    fn enter(&mut self, dir: PathBuf) {
        match read(&dir) {
            Ok(entries) => (self.input, self.dir, self.entries, self.error) = (dir.display().to_string(), dir, entries, None),
            Err(e) => self.error = Some(format!("{}: {e}", dir.display())),
        }
    }

    pub(crate) fn update(&mut self, message: Message) -> Option<PathBuf> {
        match message {
            Message::Up => {
                if let Some(parent) = self.dir.parent() { self.enter(parent.to_owned()); }
            }
            Message::Enter(dir) => self.enter(dir),
            Message::Choose(file) => return Some(file),
            Message::PathChanged(path) => self.input = path,
            Message::PathSubmitted => {
                let text = self.input.trim();
                let path = text.strip_prefix("~/").or_else(|| text.strip_prefix("~\\"))
                    .and_then(|rest| loa_util::fs::home().map(|home| home.join(rest))).unwrap_or_else(|| PathBuf::from(text));
                if path.is_dir() {
                    self.enter(path);
                } else if path.is_file() {
                    if supported(&path) { return Some(path) }
                    self.error = Some(format!("{} isn't a PDF, Office or image file", path.display()));
                } else {
                    self.error = Some(format!("{} doesn't exist", path.display()));
                }
            }
        }
        None
    }

    pub(crate) fn view(&self) -> Element<'_, Message> {
        let up = button(theme::icon(Icon::ChevronUp)).on_press_maybe(self.dir.parent().map(|_| Message::Up));
        let up = up.padding(sp(Sp::Xs)).style(style::button(ButtonKind::Row { selected: false }));
        let path = theme::field("Folder or file path", &self.input, Message::PathChanged).on_submit(Message::PathSubmitted);
        let rows = self.entries.iter().map(|entry| {
            let (icon, message) = if entry.is_dir { (Icon::Folder, Message::Enter(entry.path.clone())) } else { (Icon::FileText, Message::Choose(entry.path.clone())) };
            theme::list_row(row![theme::icon(icon), theme::body(&entry.name)].spacing(sp(Sp::S)).align_y(Center), message).into()
        });
        let empty = self.entries.is_empty().then(|| container(theme::hint("No folders or documents here")).padding(theme::field_padding()));
        let list = column![empty].extend(rows);
        let height = 7.0 * (text_size(TextRole::Label) + 3.0 * sp(Sp::Xs));
        let list = container(scrollable(list).height(height)).padding(sp(Sp::Xs) / 2.0).style(style::container(Surface::Card));
        column![row![up, path].spacing(sp(Sp::Xs)).align_y(Center), list, self.error.as_deref().map(theme::warning)].spacing(sp(Sp::Xs)).into()
    }
}

fn supported(path: &Path) -> bool {
    path.extension().and_then(|ext| ext.to_str()).is_some_and(|ext| FORMATS.iter().flat_map(|f| f.exts).any(|e| e.eq_ignore_ascii_case(ext)))
}

fn read(dir: &Path) -> std::io::Result<Vec<Entry>> {
    let mut entries: Vec<_> = std::fs::read_dir(dir)?.flatten().filter_map(|entry| {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') { return None }
        let path = entry.path();
        let is_dir = path.is_dir();
        (is_dir || supported(&path)).then_some(Entry { path, name, is_dir })
    }).collect();
    entries.sort_by_cached_key(|e| (!e.is_dir, e.name.to_lowercase()));
    Ok(entries)
}

#[cfg(test)]
#[test]
fn picker_sorts_visible_folders_and_documents() {
    let dir = tempfile::tempdir().unwrap();
    for folder in ["reports", ".hidden"] { std::fs::create_dir(dir.path().join(folder)).unwrap(); }
    for file in ["b.PDF", "a.xlsx", "notes.txt", "reports/q1.docx"] { std::fs::write(dir.path().join(file), b"").unwrap(); }
    let mut picker = FilePicker::new(dir.path());
    assert_eq!(picker.entries.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), ["reports", "a.xlsx", "b.PDF"]);
    picker.update(Message::Enter(dir.path().join("reports")));
    assert_eq!(picker.dir, dir.path().join("reports"));
    picker.update(Message::Up);
    for (file, usable) in [("b.PDF", true), ("notes.txt", false)] {
        let path = dir.path().join(file);
        picker.update(Message::PathChanged(path.display().to_string()));
        assert_eq!(picker.update(Message::PathSubmitted), usable.then_some(path));
    }
}
