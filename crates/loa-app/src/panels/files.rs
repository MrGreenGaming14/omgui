//! The Files tab: a lazy tree of the current folder, listed on first expansion, nodes in a flat arena.

use std::collections::HashMap;
use std::ops::Range;
use std::path::{Path, PathBuf};
use iced::widget::{Space, button, column, container, row, scrollable, text};
use iced::{Alignment, Element, Fill, Task};
use crate::app::{App, Message};
use crate::commands::Command;
use crate::kit::icons::{Icon, icon, muted};
use crate::kit::style::{self as kit, ButtonKind, Tone};
use crate::kit::theme::{SpaceRole as Sp, TextRole as T, pad_x, sp, text_size as ts};
use crate::kit::widgets::label;

/// The children of `dir`: `.gitignore`, `.ignore` and git excludes honoured, dotfiles shown, `.git` hidden.
fn list(dir: &Path) -> Result<Vec<(String, bool)>, String> {
    let walk = ignore::WalkBuilder::new(dir).max_depth(Some(1)).hidden(false).require_git(false).parents(true).filter_entry(|e| e.file_name() != ".git").build();
    let mut entries = Vec::new();
    for item in walk {
        match item {
            // A bad glob or one unreadable child leaves the rest listable.
            Err(e) if e.is_partial() || e.depth().is_some_and(|d| d > 0) => {}
            Err(e) => return Err(e.to_string()),
            Ok(e) if e.depth() == 0 => {}
            Ok(e) => entries.push((e.file_name().to_string_lossy().into_owned(), e.file_type().is_some_and(|k| if k.is_symlink() { e.path().is_dir() } else { k.is_dir() }))),
        }
    }
    Ok(entries)
}
/// `Click` carries the clicked row's node index.
#[derive(Clone, Debug)]
pub enum Msg { Click(usize) }
/// A file or directory, `rel` to the root; node 0 is the hidden root. Listed children are contiguous.
#[derive(Default)]
struct Node { depth: usize, name: String, rel: PathBuf, is_dir: bool, expanded: bool, children: Option<Range<usize>>, error: Option<String> }
fn root_node() -> Node { Node { is_dir: true, expanded: true, ..Node::default() } }
/// A visible line: a node, or the load error under a directory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Row { Node(usize), Error(usize) }
pub struct State { root: PathBuf, nodes: Vec<Node>, rows: Vec<Row>, selected: Option<usize> }
impl Default for State {
    fn default() -> Self { Self { root: PathBuf::new(), nodes: vec![root_node()], rows: Vec::new(), selected: None } }
}
impl State {
    fn new(root: PathBuf) -> Self {
        let mut s = Self { root, ..Self::default() };
        s.relist();
        s
    }
    /// Re-lists every loaded directory, keeping expansion and selection where paths remain.
    fn relist(&mut self) {
        let old = std::mem::replace(&mut self.nodes, vec![root_node()]);
        let selected = self.selected.take().map(|i| old[i].rel.clone());
        let mut dirs: HashMap<PathBuf, bool> = old.into_iter().skip(1).filter(|n| n.is_dir && (n.expanded || n.children.is_some())).map(|n| (n.rel, n.expanded)).collect();
        self.load(0);
        let mut i = 1;
        while i < self.nodes.len() {
            if let Some(expanded) = self.nodes[i].is_dir.then(|| dirs.remove(&self.nodes[i].rel)).flatten() {
                self.nodes[i].expanded = expanded;
                self.load(i);
            }
            if selected.as_deref() == Some(self.nodes[i].rel.as_path()) { self.selected = Some(i) }
            i += 1;
        }
        self.rebuild_rows();
    }
    /// Selects a row and toggles a directory; a clicked file's absolute path is returned.
    fn click(&mut self, i: usize) -> Option<PathBuf> {
        if i == 0 || !self.rows.contains(&Row::Node(i)) { return None }
        self.selected = Some(i);
        if !self.nodes[i].is_dir { return Some(self.root.join(&self.nodes[i].rel)) }
        if !self.nodes[i].expanded && self.nodes[i].children.is_none() { self.load(i) }
        self.nodes[i].expanded = !self.nodes[i].expanded;
        self.rebuild_rows();
        None
    }
    /// Lists a directory node and appends its children, directories first, by name ignoring case.
    fn load(&mut self, dir: usize) {
        let rel = self.nodes[dir].rel.clone();
        match list(&self.root.join(&rel)) {
            Ok(mut entries) => {
                entries.sort_unstable_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.to_lowercase().cmp(&b.0.to_lowercase())).then_with(|| a.0.cmp(&b.0)));
                let (first, depth) = (self.nodes.len(), self.nodes[dir].depth + 1);
                self.nodes.extend(entries.into_iter().map(|(name, is_dir)| Node { depth, rel: rel.join(&name), name, is_dir, ..Node::default() }));
                (self.nodes[dir].children, self.nodes[dir].error) = (Some(first..self.nodes.len()), None);
            }
            Err(e) => (self.nodes[dir].children, self.nodes[dir].error) = (None, Some(e)),
        }
    }
    fn rebuild_rows(&mut self) {
        self.rows.clear();
        let mut stack = vec![0];
        while let Some(i) = stack.pop() {
            let n = &self.nodes[i];
            if i != 0 { self.rows.push(Row::Node(i)) }
            if n.is_dir && n.expanded {
                if n.error.is_some() { self.rows.push(Row::Error(i)) }
                stack.extend(n.children.clone().into_iter().flatten().rev());
            }
        }
        if self.selected.is_some_and(|s| !self.rows.contains(&Row::Node(s))) { self.selected = None }
    }
    /// Root-relative paths of the visible rows, top to bottom.
    fn visible(&self) -> impl Iterator<Item = &Path> { self.rows.iter().filter_map(|r| if let Row::Node(i) = *r { Some(self.nodes[i].rel.as_path()) } else { None }) }
}
pub const COMMANDS: &[Command] = &[];
pub fn boot(app: &mut App) -> Task<Message> { let cwd = app.shell.workspace.cwd.clone(); set_root(app, cwd) }
pub fn refresh(app: &mut App) -> Task<Message> { app.files.relist(); Task::none() }
/// Re-roots the tree, forgetting nodes and selection.
pub fn set_root(app: &mut App, root: PathBuf) -> Task<Message> { app.files = State::new(root); Task::none() }
/// Project-relative paths for the composer's `@` popup.
pub fn paths(app: &App) -> Vec<String> { app.files.visible().map(|p| p.to_string_lossy().into_owned()).collect() }
fn row_height() -> f32 { 2.0 * ts(T::Body) }
fn indent() -> f32 { sp(Sp::M) }
/// A clicked file's absolute path shows as a notice.
pub fn update(app: &mut App, msg: Msg) -> Task<Message> {
    let Msg::Click(i) = msg;
    if let Some(path) = app.files.click(i) { app.notify(path.display().to_string()) }
    Task::none()
}

pub fn view_tab<'a>(app: &'a App, id: &str) -> Option<Element<'a, Message>> {
    if id != "files" { return None }
    let s = &app.files;
    let rows = s.rows.iter().map(|r| match *r {
        Row::Node(i) => node_row(s, i),
        Row::Error(i) => {
            let n = &s.nodes[i];
            let gap = Space::new().width((n.depth + 1) as f32 * indent() + sp(Sp::Xl) + sp(Sp::S));
            let line = row![gap, label(n.error.as_deref().unwrap_or_default(), T::Body, Tone::Danger).wrapping(text::Wrapping::None)];
            container(line.align_y(Alignment::Center).height(Fill)).width(Fill).height(row_height()).padding(pad_x(Sp::S)).into()
        }
    });
    Some(scrollable(column(rows).width(Fill).padding(pad_x(Sp::S))).width(Fill).height(Fill).into())
}
fn node_row(s: &State, i: usize) -> Element<'_, Message> {
    let n = &s.nodes[i];
    let chevron: Element<'_, Message> = match (n.is_dir, n.expanded) {
        (false, _) => Space::new().width(indent()).into(),
        (true, open) => muted(if open { Icon::ChevronDown } else { Icon::ChevronRight }, ts(T::Caption)).width(indent()).into(),
    };
    let name = text(n.name.as_str()).size(ts(T::Body)).wrapping(text::Wrapping::None).width(Fill);
    let content = row![Space::new().width((n.depth - 1) as f32 * indent()), chevron, icon(if n.is_dir { Icon::Folder } else { Icon::FileText }, ts(T::Body)), name];
    let style = kit::button(ButtonKind::Row { selected: s.selected == Some(i) });
    button(content.spacing(sp(Sp::S)).align_y(Alignment::Center).height(Fill)).width(Fill).height(row_height()).padding(pad_x(Sp::S)).style(style).on_press(Message::Files(Msg::Click(i))).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn directories_list_lazily_sort_first_and_open_files() {
        let dir = tempfile::tempdir().unwrap();
        for d in ["src/lib", "a", ".git"] { std::fs::create_dir_all(dir.path().join(d)).unwrap() }
        for f in ["b.txt", "Z.md", "src/main.rs", "ignored.log"] { std::fs::write(dir.path().join(f), "").unwrap() }
        std::fs::write(dir.path().join(".gitignore"), "*.log\n").unwrap();
        let mut s = State::new(dir.path().to_owned());
        let click = |s: &mut State, rel: &str| s.click(s.nodes.iter().position(|n| n.rel == Path::new(rel)).unwrap());
        let visible = |s: &State| s.visible().map(|p| p.to_str().unwrap().replace(std::path::MAIN_SEPARATOR, "/")).collect::<Vec<_>>();
        assert_eq!(visible(&s), ["a", "src", ".gitignore", "b.txt", "Z.md"]);
        let steps: [(&str, Option<PathBuf>, &[&str]); 3] = [
            ("src", None, &["a", "src", "src/lib", "src/main.rs", ".gitignore", "b.txt", "Z.md"]),
            ("src", None, &["a", "src", ".gitignore", "b.txt", "Z.md"]),
            ("b.txt", Some(dir.path().join("b.txt")), &["a", "src", ".gitignore", "b.txt", "Z.md"]),
        ];
        for (rel, opened, want) in steps { assert_eq!((click(&mut s, rel), visible(&s)), (opened, want.iter().map(|w| w.to_string()).collect::<Vec<_>>()), "{rel}") }
        std::fs::write(dir.path().join("c.txt"), "").unwrap();
        s.relist();
        assert_eq!((visible(&s).len(), s.selected.map(|i| s.nodes[i].rel.clone())), (6, Some("b.txt".into())), "the selection survives a refresh");
    }
}
