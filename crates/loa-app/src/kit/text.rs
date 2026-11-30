//! Text helpers for views: fuzzy matching and highlighting, ellipsis by measurement, durations and sizes.

use iced::Font;
use std::ops::Range;
/// Indices of `candidates` matching `query`, best first (class, score, shorter, earlier), at
/// most `limit`. An empty query keeps the original order.
pub fn filter<'a>(query: &str, candidates: impl IntoIterator<Item = &'a str>, limit: usize) -> Vec<usize> {
    let mut m = Matcher::new();
    m.set_query(query);
    let mut hits: Vec<_> = candidates
        .into_iter()
        .enumerate()
        .filter_map(|(i, c)| m.matches(c).map(|h| (h.class, std::cmp::Reverse(h.score), if m.is_empty() { 0 } else { c.len() }, i)))
        .collect();
    hits.sort_unstable();
    hits.into_iter().take(limit).map(|h| h.3).collect()
}

/// "0.4s", "12s", "2m 5s", "1h 3m".
pub fn format_duration(ms: i64) -> String {
    match ms {
        ..1_000 => format!("{:.1}s", ms as f64 / 1000.0),
        1_000..60_000 => format!("{}s", ms / 1000),
        60_000..3_600_000 => format!("{}m {}s", ms / 60_000, ms % 60_000 / 1000),
        _ => format!("{}h {}m", ms / 3_600_000, ms % 3_600_000 / 60_000),
    }
}

/// "512 B", "1.5 KB", "3.0 MB", "2.1 GB".
pub fn format_bytes(bytes: u64) -> String {
    let mut v = bytes as f64;
    for unit in ["B", "KB", "MB", "GB"] {
        if v < 1024.0 || unit == "GB" {
            return if unit == "B" { format!("{bytes} B") } else { format!("{v:.1} {unit}") };
        }
        v /= 1024.0;
    }
    unreachable!()
}

/// `s` cut to at most `max` chars, ending in `…` when cut.
pub fn truncate_trailing(s: &str, max: usize) -> String {
    match s.char_indices().nth(max.saturating_sub(1)) {
        Some((cut, _)) if s.chars().count() > max => format!("{}…", &s[..cut]),
        _ => s.to_owned(),
    }
}

const ELLIPSIS: &str = "…";

/// How overflowing single-line text is shortened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EllipsisMode {
    /// Keep as much of the start as fits and append `…`.
    End,
    /// Keep the last path component (`/` or `\`), eliding parent segments.
    Path,
}

/// The single-line rendered width of `content` at `size` logical pixels in `font`.
pub fn measure_text_width(content: &str, size: f32, font: Font) -> f32 {
    use iced::advanced::graphics::text::Paragraph;
    use iced::advanced::text::{self, Paragraph as _};
    use iced::{Pixels, Size, alignment};

    if content.is_empty() || size <= 0.0 || !size.is_finite() {
        return 0.0;
    }
    let shaping = if content.is_ascii() { text::Shaping::Basic } else { text::Shaping::Advanced };
    let paragraph = Paragraph::with_text(text::Text {
        content,
        bounds: Size::INFINITE,
        size: Pixels(size),
        line_height: text::LineHeight::default(),
        font,
        align_x: text::Alignment::Left,
        align_y: alignment::Vertical::Top,
        shaping,
        wrapping: text::Wrapping::None,
    });
    paragraph.min_bounds().width
}

/// `content` shortened to fit `max_width`.
pub fn ellipsize_text(content: &str, max_width: f32, size: f32, font: Font, mode: EllipsisMode) -> String {
    ellipsize_with(content, max_width, mode, &mut |candidate| measure_text_width(candidate, size, font))
}

fn ellipsize_with(text: &str, max_width: f32, mode: EllipsisMode, measure: &mut dyn FnMut(&str) -> f32) -> String {
    if text.is_empty() || max_width <= 0.0 || max_width.is_nan() {
        return String::new();
    }
    if max_width == f32::INFINITY || measure(text) <= max_width {
        return text.to_owned();
    }
    if mode == EllipsisMode::Path {
        let trimmed = text.trim_end_matches(['/', '\\']);
        if !trimmed.is_empty() && trimmed.len() < text.len() && measure(trimmed) <= max_width {
            return trimmed.to_owned();
        }
        if let Some(at) = trimmed.rfind(['/', '\\']).filter(|&at| at > 0) {
            let tail = &trimmed[at + 1..];
            let suffix = format!("{ELLIPSIS}{}{tail}", &trimmed[at..at + 1]);
            if measure(&suffix) > max_width {
                return ellipsize_with(tail, max_width, EllipsisMode::End, measure);
            }
            return longest_prefix(&trimmed[..at], &suffix, max_width, measure);
        }
    }
    if measure(ELLIPSIS) > max_width {
        return String::new();
    }
    longest_prefix(text, ELLIPSIS, max_width, measure)
}

/// The longest char prefix of `text` that fits `max_width` with `suffix` after it.
fn longest_prefix(text: &str, suffix: &str, max_width: f32, measure: &mut dyn FnMut(&str) -> f32) -> String {
    let boundaries: Vec<usize> = text.char_indices().map(|(i, _)| i).collect();
    let (mut lo, mut hi) = (0, boundaries.len());
    let with = |n: usize| format!("{}{suffix}", &text[..boundaries[n]]);
    while lo + 1 < hi {
        let mid = lo + (hi - lo) / 2;
        if measure(&with(mid)) <= max_width { lo = mid } else { hi = mid }
    }
    if boundaries.is_empty() { suffix.to_owned() } else { with(lo) }
}

/// How well a query lines up with a title. Lower ranks first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Class {
    /// The title starts with the query (`tog` in `Toggle panel`).
    Prefix,
    /// A word of the title starts with the query (`pan`).
    WordPrefix,
    /// Every run of matched characters starts a word (`tp`).
    WordBoundary,
    /// Any in-order subsequence (`gl`).
    Fuzzy,
}

/// A successful match; `indices` are ascending char (not byte) indices into the title.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Match {
    pub class: Class,
    pub score: i32,
    pub indices: Vec<usize>,
}

const BASE: i32 = 16;
const BOUNDARY_BONUS: i32 = 8;
const CONSECUTIVE_BONUS: i32 = 12;
const MAX_LEADING_PENALTY: i32 = 15;
const NONE: i32 = i32::MIN / 2;

fn int(n: usize) -> i32 { i32::try_from(n).unwrap_or(i32::MAX / 4) }

/// Reusable matcher; keeps scratch buffers so filtering on each keystroke does not allocate.
#[derive(Debug, Default)]
pub struct Matcher {
    query: Vec<char>,
    title: Vec<char>,
    boundary: Vec<bool>,
    score: Vec<i32>,
    parent: Vec<usize>,
}

impl Matcher {
    pub fn new() -> Self { Self::default() }

    /// Sets the query; whitespace is ignored, so `tog pan` and `togpan` behave alike.
    pub fn set_query(&mut self, query: &str) {
        self.query.clear();
        self.query.extend(query.chars().filter(|c| !c.is_whitespace()).map(fold));
    }

    /// Whether the query is empty (every title matches).
    pub fn is_empty(&self) -> bool { self.query.is_empty() }

    pub fn matches(&mut self, title: &str) -> Option<Match> {
        if self.query.is_empty() { return Some(Match { class: Class::Prefix, score: 0, indices: vec![] }) }
        self.title.clear();
        self.boundary.clear();
        let mut prev = None;
        for c in title.chars() {
            self.boundary.push(is_boundary(prev, c));
            self.title.push(fold(c));
            prev = Some(c);
        }
        let m = self.query.len();
        if m > self.title.len() { return None }
        if let Some(start) = (0..=self.title.len() - m).find(|&j| self.boundary[j] && self.title[j..j + m] == self.query[..]) {
            let indices: Vec<usize> = (start..start + m).collect();
            let class = if start == 0 { Class::Prefix } else { Class::WordPrefix };
            return Some(Match { class, score: self.score_of(&indices), indices });
        }
        if let Some((score, indices)) = self.align(true) { return Some(Match { class: Class::WordBoundary, score, indices }) }
        self.align(false).map(|(score, indices)| Match { class: Class::Fuzzy, score, indices })
    }

    fn base(&self, j: usize) -> i32 { BASE + if self.boundary[j] { BOUNDARY_BONUS } else { 0 } }

    fn leading(j: usize) -> i32 { int(j).min(MAX_LEADING_PENALTY) }

    /// Score of an alignment, with the same rules as [`Matcher::align`].
    fn score_of(&self, indices: &[usize]) -> i32 {
        indices.iter().enumerate().fold(0, |total, (i, &j)| {
            total + self.base(j) + match i {
                0 => -Self::leading(j),
                _ if j == indices[i - 1] + 1 => CONSECUTIVE_BONUS,
                _ => -int(j - indices[i - 1] - 1),
            }
        })
    }

    /// Best alignment of the query in the title. With `word_runs`, a matched character must start
    /// a word or directly follow the previous match.
    fn align(&mut self, word_runs: bool) -> Option<(i32, Vec<usize>)> {
        let (m, n) = (self.query.len(), self.title.len());
        self.score.clear();
        self.score.resize(m * n, NONE);
        self.parent.clear();
        self.parent.resize(m * n, 0);
        for j in 0..n {
            if self.title[j] == self.query[0] && (!word_runs || self.boundary[j]) { self.score[j] = self.base(j) - Self::leading(j) }
        }
        for i in 1..m {
            let (prev_row, row) = ((i - 1) * n, i * n);
            // Best score[i-1][k] + k over k < j - 1 for gap transitions:
            // score[i-1][k] - (j - k - 1) == (score[i-1][k] + k) - (j - 1).
            let mut best_gap: Option<(i32, usize)> = None;
            for j in 1..n {
                if j >= 2 && self.score[prev_row + j - 2] > NONE {
                    let v = self.score[prev_row + j - 2] + int(j - 2);
                    if best_gap.is_none_or(|(b, _)| v > b) { best_gap = Some((v, j - 2)) }
                }
                if self.title[j] != self.query[i] { continue }
                let base = self.base(j);
                let (mut best, mut from) = (NONE, 0);
                if self.score[prev_row + j - 1] > NONE { (best, from) = (self.score[prev_row + j - 1] + base + CONSECUTIVE_BONUS, j - 1) }
                if let Some((v, k)) = best_gap.filter(|_| !word_runs || self.boundary[j])
                    && v - int(j - 1) + base > best
                {
                    (best, from) = (v - int(j - 1) + base, k);
                }
                (self.score[row + j], self.parent[row + j]) = (best, from);
            }
        }
        let last = (m - 1) * n;
        let (end, &score) = self.score[last..last + n].iter().enumerate().filter(|&(_, &s)| s > NONE).max_by(|a, b| a.1.cmp(b.1).then(b.0.cmp(&a.0)))?;
        let mut indices = vec![0; m];
        let mut j = end;
        for i in (0..m).rev() {
            indices[i] = j;
            j = self.parent[i * n + j];
        }
        Some((score, indices))
    }
}

fn fold(c: char) -> char {
    let mut lower = c.to_lowercase();
    match (lower.next(), lower.next()) {
        (Some(l), None) => l,
        _ => c,
    }
}

/// Whether `c` starts a word: first character, after a non-alphanumeric, or a camelCase hump.
fn is_boundary(prev: Option<char>, c: char) -> bool { prev.is_none_or(|p| !p.is_alphanumeric() || (p.is_lowercase() && c.is_uppercase())) }

/// Byte ranges of `title` flagged true where matched, for highlighting `indices`.
pub fn highlight_runs(title: &str, indices: &[usize]) -> Vec<(Range<usize>, bool)> {
    let mut runs: Vec<(Range<usize>, bool)> = Vec::new();
    let mut next = indices.iter().copied().peekable();
    for (i, (byte, c)) in title.char_indices().enumerate() {
        let matched = next.next_if_eq(&i).is_some();
        match runs.last_mut() {
            Some((range, flag)) if *flag == matched => range.end = byte + c.len_utf8(),
            _ => runs.push((byte..byte + c.len_utf8(), matched)),
        }
    }
    runs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_match_and_shorten() {
        assert_eq!([400, 125_000, 3_780_000].map(format_duration), ["0.4s", "2m 5s", "1h 3m"]);
        assert_eq!([512, 1536, 5 << 40].map(format_bytes), ["512 B", "1.5 KB", "5120.0 GB"]);
        assert_eq!((truncate_trailing("abcdef", 4), filter("main", ["crates/model.rs", "src/main.rs"], 10)), ("abc…".into(), vec![1]));
        let mut m = Matcher::new();
        for (q, class, indices) in [("tog", Class::Prefix, vec![0, 1, 2]), ("PAN", Class::WordPrefix, vec![7, 8, 9]), ("tp", Class::WordBoundary, vec![0, 7]), ("gl", Class::Fuzzy, vec![3, 4])] {
            m.set_query(q);
            let found = m.matches("Toggle panel").unwrap();
            assert_eq!((found.class, found.indices), (class, indices), "{q}");
        }
        assert_eq!(highlight_runs("Über", &[0]), [(0..2, true), (2..5, false)]);
        let mut mono = |s: &str| s.chars().count() as f32 * 10.0;
        let cases = [
            ("abcdef", 40.0, EllipsisMode::End, "abc…"),
            ("/Users/alice/projects/loa-ui-kit", 130.0, EllipsisMode::Path, "/…/loa-ui-kit"),
            (r"C:\Users\alice\projects\loa-ui-kit", 170.0, EllipsisMode::Path, r"C:\Us…\loa-ui-kit"),
            ("/a/b/long_component", 100.0, EllipsisMode::Path, "long_comp…"),
            ("hello", 10.0, EllipsisMode::End, "…"),
        ];
        for (text, width, mode, want) in cases { assert_eq!(ellipsize_with(text, width, mode, &mut mono), want, "{text} at {width}") }
    }
}
