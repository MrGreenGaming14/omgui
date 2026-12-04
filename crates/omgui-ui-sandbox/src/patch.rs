//! Unified-diff parsing and the read-only patch view shared by the diff panel and sandbox runs.

use std::ops::Range;
use iced::widget::{column, container, row, space, text};
use iced::{Element, Fill, Padding, Theme};
use similar::{Algorithm, DiffOp, TextDiff};
use omgui_ui_kit::style::{self as kit, Tone};
use omgui_ui_kit::theme::{AlphaRole, ColorRole as C, LineRole, SpaceRole as Sp, TextRole as T, for_theme, line, pad_x, sp, text_size as ts};
use omgui_ui_kit::widgets::{code, label};

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Tag { Equal, Delete, Insert, Hunk }
#[derive(Clone, Debug, PartialEq)]
pub struct Line { pub tag: Tag, pub old: Option<u32>, pub new: Option<u32>, pub text: String, pub emph: Vec<Range<usize>> }
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FileDiff { pub old_path: Option<String>, pub new_path: Option<String>, pub binary: bool, pub git: bool, pub lines: Vec<Line> }
#[derive(Copy, Clone, Debug, PartialEq)]
pub enum Row { One(usize), Pair(Option<usize>, Option<usize>) }
impl FileDiff {
    pub fn path(&self) -> &str { self.new_path.as_deref().or(self.old_path.as_deref()).unwrap_or_default() }
    pub fn digits(&self) -> usize { self.lines.iter().flat_map(|l| l.old.max(l.new)).max().unwrap_or(0).max(1).ilog10() as usize + 1 }
    pub fn count(&self, tag: Tag) -> usize { self.lines.iter().filter(|l| l.tag == tag).count() }
    pub fn marker(&self) -> &'static str {
        match (&self.old_path, &self.new_path) { (None, _) => "A", (_, None) => "D", (Some(o), Some(n)) if o != n => "R", _ => "M" }
    }
    fn blocks(&self) -> Vec<Range<usize>> {
        let class = |i: usize| match self.lines[i].tag { Tag::Equal => 0, Tag::Hunk => 1, _ => 2 };
        let ends = (1..=self.lines.len()).filter(|&i| i == self.lines.len() || class(i) != class(i - 1) || class(i) == 1 || class(i - 1) == 1);
        let mut start = 0;
        ends.map(|i| { let r = start..i; start = i; r }).collect()
    }
    pub fn rows(&self, split: bool) -> Vec<Row> {
        if !split { return (0..self.lines.len()).map(Row::One).collect() }
        self.blocks().into_iter().flat_map(|b| -> Vec<Row> {
            match self.lines[b.start].tag {
                Tag::Hunk => vec![Row::One(b.start)],
                Tag::Equal => b.map(|i| Row::Pair(Some(i), Some(i))).collect(),
                _ => {
                    let (d, n): (Vec<usize>, Vec<usize>) = b.partition(|&i| self.lines[i].tag == Tag::Delete);
                    (0..d.len().max(n.len())).map(|k| Row::Pair(d.get(k).copied(), n.get(k).copied())).collect()
                }
            }
        }).collect()
    }
    fn emphasize(&mut self) {
        for b in self.blocks() {
            let (d, n): (Vec<usize>, Vec<usize>) = b.partition(|&i| self.lines[i].tag == Tag::Delete);
            let pairs: Vec<(usize, usize)> = d.into_iter().zip(n).filter(|&(_, i)| self.lines[i].tag == Tag::Insert).collect();
            for (o, i) in pairs { if let Some([a, b]) = intra_line(&self.lines[o].text, &self.lines[i].text) { (self.lines[o].emph, self.lines[i].emph) = (a, b) } }
        }
    }
}
fn intra_line(old: &str, new: &str) -> Option<[Vec<Range<usize>>; 2]> {
    if old.len() > 4_000 || new.len() > 4_000 || old.is_empty() || new.is_empty() { return None }
    let diff = TextDiff::configure().algorithm(Algorithm::Myers).diff_words(old, new);
    if diff.ratio() < 0.4 { return None }
    fn offsets<'a>(tokens: impl Iterator<Item = &'a str>) -> Vec<usize> { std::iter::once(0).chain(tokens.scan(0, |at, t| { *at += t.len(); Some(*at) })).collect() }
    let offsets = [offsets(diff.iter_old_slices()), offsets(diff.iter_new_slices())];
    let mut ranges: [Vec<Range<usize>>; 2] = Default::default();
    for op in diff.ops().iter().filter(|op| !matches!(op, DiffOp::Equal { .. })) {
        for ((ranges, at), r) in ranges.iter_mut().zip(&offsets).zip([op.old_range(), op.new_range()]).filter(|(_, r)| !r.is_empty()) {
            match ranges.last_mut() { Some(last) if last.end == at[r.start] => last.end = at[r.end], _ => ranges.push(at[r.start]..at[r.end]) }
        }
    }
    let whole = |r: &[Range<usize>], len| r.len() == 1 && r[0] == (0..len);
    (!(ranges[0].is_empty() && ranges[1].is_empty()) && !whole(&ranges[0], old.len()) && !whole(&ranges[1], new.len())).then_some(ranges)
}
pub fn parse(input: &str) -> Result<Vec<FileDiff>, String> {
    let (mut files, mut left, mut next, mut last) = (Vec::<FileDiff>::new(), [0u32; 2], [0u32; 2], 0);
    let header = |rest: &str, prefix: &str| {
        let path = rest.split('\t').next().unwrap_or(rest).trim_end();
        (path != "/dev/null").then(|| path.strip_prefix(prefix).unwrap_or(path).to_owned())
    };
    for (n, line) in input.lines().enumerate() {
        let n = n + 1;
        let orphan = || format!("line {n}: hunk or file header outside a file");
        last = n;
        if left != [0, 0] {
            let (tag, sides) = match line.chars().next() {
                None | Some(' ') => (Tag::Equal, [1, 1]),
                Some('-') => (Tag::Delete, [1, 0]),
                Some('+') => (Tag::Insert, [0, 1]),
                Some('\\') => continue,
                _ => return Err(format!("line {n}: hunk ends with {} old and {} new lines missing", left[0], left[1])),
            };
            if left[0] < sides[0] || left[1] < sides[1] { return Err(format!("line {n}: hunk has more lines than its header says")) }
            let text = line.get(1..).unwrap_or_default().to_owned();
            files.last_mut().ok_or_else(orphan)?.lines.push(Line { tag, old: (sides[0] == 1).then_some(next[0]), new: (sides[1] == 1).then_some(next[1]), text, emph: Vec::new() });
            (left, next) = ([left[0] - sides[0], left[1] - sides[1]], [next[0] + sides[0], next[1] + sides[1]]);
        } else if let Some(rest) = line.strip_prefix("diff --git ") {
            let rest = rest.trim_end();
            let (old, new) = rest.strip_prefix("a/").and_then(|r| r.rsplit_once(" b/")).unwrap_or_else(|| rest.split_once(' ').unwrap_or((rest, rest)));
            files.push(FileDiff { old_path: Some(old.into()), new_path: Some(new.into()), git: true, ..FileDiff::default() });
        } else if let Some(rest) = line.strip_prefix("--- ") {
            match files.last_mut() {
                Some(f) if f.git && f.lines.is_empty() => f.old_path = header(rest, "a/"),
                _ => files.push(FileDiff { old_path: header(rest, "a/"), ..FileDiff::default() }),
            }
        } else if let Some(rest) = line.strip_prefix("+++ ") {
            files.last_mut().ok_or_else(orphan)?.new_path = header(rest, "b/");
        } else if let Some(rest) = line.strip_prefix("@@ ") {
            let f = files.last_mut().ok_or_else(orphan)?;
            (left, next) = hunk_header(rest).ok_or_else(|| format!("line {n}: malformed hunk header"))?;
            f.lines.push(Line { tag: Tag::Hunk, old: None, new: None, text: line.to_owned(), emph: Vec::new() });
        } else if let Some(f) = files.last_mut() {
            if let Some(p) = line.strip_prefix("rename from ") { f.old_path = Some(p.into()) }
            else if let Some(p) = line.strip_prefix("rename to ") { f.new_path = Some(p.into()) }
            else if line.starts_with("new file mode") { f.old_path = None }
            else if line.starts_with("deleted file mode") { f.new_path = None }
            else if line.starts_with("Binary files ") || line == "GIT binary patch" { f.binary = true }
        }
    }
    if left != [0, 0] { return Err(format!("line {last}: hunk ends with {} old and {} new lines missing", left[0], left[1])) }
    files.iter_mut().for_each(FileDiff::emphasize);
    Ok(files)
}
fn hunk_header(rest: &str) -> Option<([u32; 2], [u32; 2])> {
    let range = |t: &str| -> Option<(u32, u32)> { match t.split_once(',') { Some((s, l)) => Some((s.parse().ok()?, l.parse().ok()?)), None => Some((t.parse().ok()?, 1)) } };
    let mut parts = rest.split_once("@@")?.0.split_whitespace();
    let ((os, ol), (ns, nl)) = (range(parts.next()?.strip_prefix('-')?)?, range(parts.next()?.strip_prefix('+')?)?);
    let first = |s: u32, l: u32| if l == 0 { s + 1 } else { s };
    parts.next().is_none().then_some(([ol, nl], [first(os, ol), first(ns, nl)]))
}
pub fn row_height() -> f32 { ts(T::Mono) * line(LineRole::Code) + 2.0 * sp(Sp::Xs) }
pub fn patch_view<'a, M: 'a>(patch: &str, limit: usize) -> Element<'a, M> {
    let Ok(files) = parse(patch) else { return column(patch.lines().take(limit).map(|l| mono(l.to_owned()).into())).into() };
    let mut rows = Vec::new();
    for f in &files {
        rows.push(muted_mono(f.path().to_owned()).into());
        rows.extend((0..f.lines.len()).map(|i| sized(row_view(f, Row::One(i), f.digits()))));
    }
    column(rows.into_iter().take(limit)).width(Fill).into()
}
pub fn sized<'a, M: 'a>(row: Element<'a, M>) -> Element<'a, M> { container(row).width(Fill).height(row_height()).clip(true).into() }
pub fn mono<'a>(content: impl text::IntoFragment<'a>) -> text::Text<'a> { code(content, T::Mono).line_height(line(LineRole::Code)).wrapping(text::Wrapping::None) }
fn muted_mono<'a>(content: impl text::IntoFragment<'a>) -> text::Text<'a> { toned_mono(content, Tone::Muted) }
fn toned_mono<'a>(content: impl text::IntoFragment<'a>, tone: Tone) -> text::Text<'a> { label(content, T::Mono, tone).line_height(line(LineRole::Code)).wrapping(text::Wrapping::None) }
fn paint<'a, M: 'a>(content: Element<'a, M>, tag: Tag) -> Element<'a, M> {
    let painted = container(content).width(Fill).height(Fill);
    match tag { Tag::Delete => painted.style(kit::fill(C::RemovedBg, 0.0)).into(), Tag::Insert => painted.style(kit::fill(C::AddedBg, 0.0)).into(), _ => painted.into() }
}
pub fn row_view<'a, M: 'a>(file: &FileDiff, r: Row, digits: usize) -> Element<'a, M> {
    let number = |no: Option<u32>| container(muted_mono(no.map_or_else(String::new, |n| n.to_string()))).width(digits as f32 * ts(T::Mono) * 0.6 + sp(Sp::L)).align_x(iced::alignment::Horizontal::Right);
    match r {
        Row::One(i) if file.lines[i].tag == Tag::Hunk => container(muted_mono(file.lines[i].text.clone())).width(Fill).height(Fill).align_y(iced::Center).style(kit::fill(C::Raised, 0.0)).padding(pad_x(Sp::M)).into(),
        Row::One(i) => {
            let l = &file.lines[i];
            let (sign, tone) = match l.tag { Tag::Delete => ("-", Tone::Danger), Tag::Insert => ("+", Tone::Ok), _ => (" ", Tone::Muted) };
            let sign = container(toned_mono(sign, tone)).padding(Padding::ZERO.left(sp(Sp::M)).right(sp(Sp::S)));
            paint(row![number(l.old), number(l.new), sign, line_content(l)].into(), l.tag)
        }
        Row::Pair(old, new) => {
            let side = |i: Option<usize>, no: fn(&Line) -> Option<u32>| -> Element<'a, M> {
                let Some(l) = i.map(|i| &file.lines[i]) else { return container(space()).width(Fill).height(Fill).style(kit::fill(C::Raised, 0.0)).into() };
                container(paint(row![number(no(l)), line_content(l)].into(), l.tag)).width(Fill).clip(true).into()
            };
            row![side(old, |l| l.old), side(new, |l| l.new)].into()
        }
    }
}
fn line_content<'a, M: 'a>(l: &Line) -> Element<'a, M> {
    if l.emph.is_empty() { return mono(l.text.clone()).into() }
    let strong = if l.tag == Tag::Insert { C::Ok } else { C::Danger };
    let tint = move |theme: &Theme| { let t = for_theme(theme); container::Style::default().background(t.color(strong).scale_alpha(t.alpha(AlphaRole::Tint))) };
    let (mut parts, mut at) = (row![], 0);
    for r in &l.emph {
        parts = parts.push((r.start > at).then(|| mono(l.text[at..r.start].to_owned()))).push(container(mono(l.text[r.clone()].to_owned())).style(tint));
        at = r.end;
    }
    parts.push((at < l.text.len()).then(|| mono(l.text[at..].to_owned()))).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_git_diffs_into_rows_with_word_emphasis() {
        let patch = "commit text\ndiff --git a/src/a.rs b/src/a.rs\n--- a/src/a.rs\n+++ b/src/a.rs\n@@ -1,3 +1,3 @@ fn main\n keep\n-let x = 1;\n+let x = 2;\n same\n\\ No newline at end of file\ndiff --git a/new.txt b/new.txt\nnew file mode 100644\n--- /dev/null\n+++ b/new.txt\n@@ -0,0 +1 @@\n+hi\ndiff --git a/img.png b/img.png\nBinary files a/img.png and b/img.png differ\n";
        let files = parse(patch).unwrap();
        let summary: Vec<_> = files.iter().map(|f| (f.path(), f.marker(), f.count(Tag::Insert), f.count(Tag::Delete), f.binary)).collect();
        assert_eq!(summary, [("src/a.rs", "M", 1, 1, false), ("new.txt", "A", 1, 0, false), ("img.png", "M", 0, 0, true)]);
        let a = &files[0];
        assert_eq!((a.lines[2].old, a.lines[3].new, a.lines[2].emph.clone(), a.lines[3].emph.clone()), (Some(2), Some(2), vec![8..10], vec![8..10]));
        assert_eq!(a.rows(true), [Row::One(0), Row::Pair(Some(1), Some(1)), Row::Pair(Some(2), Some(3)), Row::Pair(Some(4), Some(4))]);
        assert_eq!(files[1].lines[1].new, Some(1));
        for (bad, error) in [("--- a\n+++ b\n@@ -1,2 +1,2 @@\n x\n", "line 4: hunk ends with 1 old and 1 new lines missing"), ("@@ -1 +1 @@\n", "line 1: hunk or file header outside a file"), ("--- a\n@@ nope @@\n", "line 2: malformed hunk header")] {
            assert_eq!(parse(bad), Err(error.to_owned()), "{bad}");
        }
    }
}
