use crate::digest::{Digest, digest_of};
use crate::sessions::{LiveSessions, is_excluded};
use crate::settings::FileSettingsStore;
use crate::model::ProjectSettings;
use omgui_util::error::Result;
use std::collections::BTreeMap;
use std::fmt::Write as _;

const RELEVANCE: f64 = 0.7;
const HALF_LIFE_MS: f64 = 7.0 * 24.0 * 3600.0 * 1000.0;
const CONTEXT_BUDGET: usize = 4_000;

pub(crate) struct Candidate {
    pub session: String,
    pub title: Option<String>,
    pub digest: Digest,
    pub last_active: i64,
}

impl Candidate {
    fn fields(&self) -> impl Iterator<Item = &str> {
        let d = &self.digest.content;
        let files = d.files.iter().flat_map(|f| [f.path.as_str(), f.note.as_str()]);
        let lists = d.decisions.iter().chain(&d.open_items).map(String::as_str);
        self.title.as_deref().into_iter().chain([d.summary.as_str()]).chain(lists).chain(files)
    }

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

fn words(text: &str) -> impl Iterator<Item = String> + '_ {
    const STOP: &[&str] = &[
        "a", "an", "and", "are", "as", "at", "be", "by", "for", "from", "in", "into", "is", "it", "of", "on", "or", "that",
        "the", "this", "to", "was", "were", "with",
    ];
    let words = text.split(|c: char| !c.is_alphanumeric()).filter(|w| w.chars().nth(1).is_some());
    words.map(str::to_lowercase).filter(|w| !STOP.contains(&w.as_str()))
}

fn bm25(ranked: &mut [(f64, Candidate)], query: &str) {
    const K1: f64 = 1.2;
    const B: f64 = 0.75;
    // Keep only query terms, in deterministic score order. Each posting
    // represents one matching document, so its list length is the frequency.
    let mut terms: BTreeMap<_, Vec<(usize, usize)>> = words(query).map(|word| (word, Vec::new())).collect();
    if terms.is_empty() || ranked.is_empty() { return; }
    let mut lengths = vec![0usize; ranked.len()];
    for (i, (_, candidate)) in ranked.iter().enumerate() {
        for word in candidate.fields().flat_map(words) {
            lengths[i] += 1;
            let Some(hits) = terms.get_mut(&word) else { continue };
            match hits.last_mut() {
                Some((doc, count)) if *doc == i => *count += 1,
                _ => hits.push((i, 1)),
            }
        }
    }
    let n = ranked.len() as f64;
    let avg = (lengths.iter().sum::<usize>() as f64 / n).max(1.0);
    for hits in terms.into_values() {
        let df = hits.len() as f64;
        let idf = (1.0 + (n - df + 0.5) / (df + 0.5)).ln();
        for (i, tf) in hits {
            let tf = tf as f64;
            ranked[i].0 += idf * tf * (K1 + 1.0) / (tf + K1 * (1.0 - B + B * lengths[i] as f64 / avg));
        }
    }
    let best = ranked.iter().map(|(r, _)| *r).fold(0.0, f64::max);
    if best > 0.0 { for (score, _) in ranked { *score /= best; } }
}

pub(crate) fn rank_and_pack(candidates: Vec<Candidate>, query: &str, now: i64, budget: usize) -> Vec<(String, String)> {
    let mut ranked: Vec<_> = candidates.into_iter().map(|c| (0.0, c)).collect();
    bm25(&mut ranked, query);
    for (score, c) in &mut ranked {
        let recency = 0.5f64.powf(now.saturating_sub(c.last_active).max(0) as f64 / HALF_LIFE_MS);
        *score = RELEVANCE * *score + (1.0 - RELEVANCE) * recency;
    }
    ranked.sort_unstable_by(|(sa, a), (sb, b)| sb.total_cmp(sa).then(b.last_active.cmp(&a.last_active)).then_with(|| a.session.cmp(&b.session)));
    let mut left = budget;
    let mut packed = Vec::new();
    for (_, c) in ranked {
        let section = c.section();
        let cost = section.len().div_ceil(4);
        if cost <= left {
            left -= cost;
            packed.push((c.session, section));
        }
    }
    packed
}

/// Render persisted project instructions, shared notes, pins and recent digests without a rebuild worker.
pub fn project_context(sessions: &LiveSessions, store: &FileSettingsStore, project: &str, session: Option<&str>, query: &str) -> Result<Option<String>> {
    let settings = store.load(project)?;
    let notes = settings.notes_in_context.then(|| store.load_notes(project)).and_then(|notes| {
        notes.inspect_err(|error| tracing::warn!(project, %error, "leaving unreadable notes out of the project context"))
            .ok().map(|notes| notes.text).filter(|text| !text.trim().is_empty())
    });
    // A save can turn sharing off before replacing the file with private text.
    // Do not combine an earlier opt-in with the contents of that later file.
    let notes = if notes.is_some() && !store.load(project)?.notes_in_context { None } else { notes };
    let mut candidates = Vec::new();
    sessions.library.visit_project(project, |info, dom| {
        if session != Some(&info.id) && !is_excluded(dom) && let Some(digest) = digest_of(dom) {
            candidates.push(Candidate { session: info.id.clone(), title: omgui_contracts_base::session::title(dom), digest, last_active: info.last_active });
        }
    })?;
    let mut out = render_header(project, &settings, notes.as_deref());
    let budget = CONTEXT_BUDGET.saturating_sub((out.len() + DIGEST_HEADER.len()).div_ceil(4));
    let digests = rank_and_pack(candidates, query, omgui_util::time::now_ms(), budget);
    if digests.is_empty() && settings.instructions.trim().is_empty() && settings.pinned.is_empty() && notes.is_none() {
        return Ok(None);
    }
    if !digests.is_empty() { out.push_str(DIGEST_HEADER); }
    digests.iter().for_each(|(_, section)| out.push_str(section));
    Ok(Some(out))
}

const DIGEST_HEADER: &str = "\n## Other sessions in this project\n\nDigests of other sessions. Call `project_search` to search \
    them, and `project_read` with a session id (and a node id from the turns listed) to read the full record.\n";

fn render_header(project: &str, settings: &ProjectSettings, notes: Option<&str>) -> String {
    let mut out = format!("# Project context: {project}\n");
    let instructions = settings.instructions.trim();
    if !instructions.is_empty() {
        let _ = write!(out, "\n## Shared instructions\n\n{instructions}\n");
    }
    if let Some(notes) = notes {
        let _ = write!(out, "\n## Project notes\n\nThe user's own notes for this project.\n\n{}\n", notes.trim());
    }
    if !settings.pinned.is_empty() {
        out.push_str("\n## Pinned files\n\n");
    }
    for file in &settings.pinned {
        let note = file.note.as_deref().map(str::trim).filter(|n| !n.is_empty()).map(|n| format!(": {n}"));
        let _ = writeln!(out, "- `{}`{}", file.path, note.unwrap_or_default());
    }
    out
}
