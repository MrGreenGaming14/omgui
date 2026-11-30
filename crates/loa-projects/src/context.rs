//! Project context for new chats: instructions, shared ideas notes, pinned files and the other sessions' digests.

use crate::digest::{Digest, digest_of};
use crate::sessions::{LiveSessions, SessionInfo, is_excluded};
use crate::settings::FileSettingsStore;
use loa_core::{Dom, attr};
use loa_settings::projects::ProjectSettings;
use loa_util::error::Result;
use std::collections::HashMap;
use std::fmt::Write as _;

/// Relevance's share of a digest's score; recency, halving every week, gets the rest.
const RELEVANCE: f64 = 0.7;
const HALF_LIFE_MS: f64 = 7.0 * 24.0 * 3600.0 * 1000.0;

/// One session's digest offered for project context.
pub(crate) struct Candidate {
    pub session: String,
    pub title: Option<String>,
    pub digest: Digest,
    pub last_active: i64,
}

impl Candidate {
    /// `None` without a digest or when excluded.
    pub fn new(info: &SessionInfo, dom: &Dom) -> Option<Self> {
        let title = dom.root()?.str_attr(attr::TITLE).map(str::to_owned);
        let digest = digest_of(dom).filter(|_| !is_excluded(dom))?;
        Some(Self { session: info.id.clone(), title, digest, last_active: info.last_active })
    }

    /// The digest's searchable fields.
    fn fields(&self) -> impl Iterator<Item = &str> {
        let d = &self.digest.content;
        let files = d.files.iter().flat_map(|f| [f.path.as_str(), f.note.as_str()]);
        let lists = d.decisions.iter().chain(&d.open_items).map(String::as_str);
        self.title.as_deref().into_iter().chain([d.summary.as_str()]).chain(lists).chain(files)
    }

    /// The markdown section for this digest.
    fn section(&self) -> String {
        let d = &self.digest.content;
        let title = self.title.as_deref().unwrap_or("Untitled session");
        let mut out = format!("\n### {title} (session `{}`)\n\n", self.session);
        if self.digest.stale {
            out.push_str("_This digest may be out of date._\n\n");
        }
        let _ = writeln!(out, "{}", d.summary.trim());
        let files: Vec<String> = d.files.iter().map(|f| if f.note.is_empty() { format!("`{}`", f.path) } else { format!("`{}`: {}", f.path, f.note) }).collect();
        for (heading, items) in [("Decisions", &d.decisions), ("Files", &files), ("Open items", &d.open_items)] {
            if !items.is_empty() {
                let _ = write!(out, "\n{heading}:\n");
            }
            for item in items {
                let _ = writeln!(out, "- {item}");
            }
        }
        if !d.pointers.is_empty() {
            let ids: Vec<String> = d.pointers.iter().map(ToString::to_string).collect();
            let _ = write!(out, "\nTurns: {}\n", ids.join(", "));
        }
        out
    }
}

/// Lowercase alphanumeric runs of two or more chars, minus English stop words.
fn words(text: &str) -> impl Iterator<Item = String> + '_ {
    const STOP: &[&str] = &[
        "a", "an", "and", "are", "as", "at", "be", "by", "for", "from", "in", "into", "is", "it", "of", "on", "or", "that",
        "the", "this", "to", "was", "were", "with",
    ];
    let words = text.split(|c: char| !c.is_alphanumeric()).filter(|w| w.chars().nth(1).is_some());
    words.map(str::to_lowercase).filter(|w| !STOP.contains(&w.as_str()))
}

/// BM25 scores of `docs` (word counts) against `query`, each divided by the best.
fn bm25(docs: &[HashMap<String, usize>], query: &[String]) -> Vec<f64> {
    const K1: f64 = 1.2;
    const B: f64 = 0.75;
    let lens: Vec<f64> = docs.iter().map(|d| d.values().sum::<usize>() as f64).collect();
    let avg_len = (lens.iter().sum::<f64>() / docs.len().max(1) as f64).max(1.0);
    let n = docs.len() as f64;
    let score = |doc: &HashMap<String, usize>, len: f64, t: &String| {
        let df = docs.iter().filter(|d| d.contains_key(t)).count() as f64;
        let idf = if df > 0.0 { (1.0 + (n - df + 0.5) / (df + 0.5)).ln() } else { 0.0 };
        let tf = *doc.get(t).unwrap_or(&0) as f64;
        idf * tf * (K1 + 1.0) / (tf + K1 * (1.0 - B + B * len / avg_len))
    };
    let raw: Vec<f64> = docs.iter().zip(&lens).map(|(doc, len)| query.iter().map(|t| score(doc, *len, t)).sum::<f64>()).collect();
    let best = raw.iter().copied().fold(0.0, f64::max);
    raw.into_iter().map(|r| if best > 0.0 { r / best } else { 0.0 }).collect()
}

/// Ranks `candidates` against `query` at `now` (Unix ms) and keeps, best first (ties: most recently active, then
/// lower id), the `(session, section)`s that fit `budget` tokens, four bytes each.
pub(crate) fn rank_and_pack(candidates: Vec<Candidate>, query: &str, now: i64, budget: usize) -> Vec<(String, String)> {
    let mut query: Vec<String> = words(query).collect();
    query.sort();
    query.dedup();
    let docs: Vec<HashMap<String, usize>> = candidates.iter().map(|c| c.fields().flat_map(words).fold(HashMap::new(), |mut counts, w| {
        *counts.entry(w).or_insert(0) += 1;
        counts
    })).collect();
    let recency = |c: &Candidate| 0.5f64.powf(now.saturating_sub(c.last_active).max(0) as f64 / HALF_LIFE_MS);
    let mut ranked: Vec<(f64, Candidate)> = bm25(&docs, &query).into_iter().zip(candidates).map(|(r, c)| (RELEVANCE * r + (1.0 - RELEVANCE) * recency(&c), c)).collect();
    ranked.sort_by(|(sa, a), (sb, b)| sb.total_cmp(sa).then(b.last_active.cmp(&a.last_active)).then_with(|| a.session.cmp(&b.session)));
    let mut left = budget;
    let mut packed = Vec::new();
    for (_, c) in ranked {
        let section = c.section();
        if estimate_tokens(&section) <= left {
            left -= estimate_tokens(&section);
            packed.push((c.session, section));
        }
    }
    packed
}

fn estimate_tokens(text: &str) -> usize {
    text.len().div_ceil(4)
}

/// Markdown context for a new chat in `project`; `session` is the chat itself, left out. `None` when empty. Shared
/// ideas notes that can't be read are left out; the rest still goes in.
pub(crate) fn render(sessions: &LiveSessions, store: &FileSettingsStore, project: &str, session: Option<&str>, query: &str, budget: usize) -> Result<Option<String>> {
    let settings = store.load(project)?;
    let ideas = settings.ideas_in_context.then(|| store.load_ideas(project)).and_then(|ideas| {
        let ideas = ideas.inspect_err(|error| tracing::warn!(project, %error, "leaving unreadable ideas notes out of the project context"));
        ideas.ok().map(|ideas| ideas.text).filter(|text| !text.trim().is_empty())
    });
    let mut candidates = Vec::new();
    for (info, dom) in sessions.project(project)? {
        if session != Some(info.id.as_str()) {
            candidates.extend(Candidate::new(&info, &dom));
        }
    }
    let header = estimate_tokens(&render_header(project, &settings, ideas.as_deref(), true));
    let digests = rank_and_pack(candidates, query, loa_core::now_ms(), budget.saturating_sub(header));
    if digests.is_empty() && settings.instructions.trim().is_empty() && settings.pinned.is_empty() && ideas.is_none() {
        return Ok(None);
    }
    let mut out = render_header(project, &settings, ideas.as_deref(), !digests.is_empty());
    digests.iter().for_each(|(_, section)| out.push_str(section));
    Ok(Some(out))
}

fn render_header(project: &str, settings: &ProjectSettings, ideas: Option<&str>, with_digests: bool) -> String {
    let mut out = format!("# Project context: {project}\n");
    let instructions = settings.instructions.trim();
    if !instructions.is_empty() {
        let _ = write!(out, "\n## Shared instructions\n\n{instructions}\n");
    }
    if let Some(ideas) = ideas {
        let _ = write!(out, "\n## Ideas and notes\n\nThe user's own development ideas and notes for this project.\n\n{}\n", ideas.trim());
    }
    if !settings.pinned.is_empty() {
        out.push_str("\n## Pinned files\n\n");
    }
    for file in &settings.pinned {
        let note = file.note.as_deref().map(str::trim).filter(|n| !n.is_empty()).map(|n| format!(": {n}"));
        let _ = writeln!(out, "- `{}`{}", file.path, note.unwrap_or_default());
    }
    if with_digests {
        out.push_str(
            "\n## Other sessions in this project\n\nDigests of other sessions. Call `project_search` to search \
             them, and `project_read` with a session id (and a node id from the turns listed) to read the full record.\n",
        );
    }
    out
}
