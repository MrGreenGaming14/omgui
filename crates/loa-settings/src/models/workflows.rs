//! Workflows stored as omp model roles and sections of the agent RULES.md.

use std::fmt::Display;
use std::ops::Range;
use std::path::PathBuf;

use loa_util::error::{Context, Errc, Error, Result, fail};
use loa_util::fs::{self, Snapshot};

use super::config::OmpConfig;
use super::files::{OmpFiles, SettingsValidator, invalid, load_snapshot, read_optional, save_snapshot};
use super::selector::{Selector, validate_role_name};

const START: &str = "<!-- omp-gui:workflow ";
const START_PREFIX: &str = "<!-- omp-gui:workflow";
const END: &str = "<!-- /omp-gui:workflow -->";
const END_PREFIX: &str = "<!-- /omp-gui:workflow";
const WHEN: &str = "When the active model role is `";
const ALLOWED: &str = "- Allowed agents: ";
const DISALLOWED: &str = "- Disallowed agents: ";
const FIELD: &str = "<!-- loa:workflow-field -->";
const NOTES_FIELD: &str = "<!-- loa:workflow-notes -->";

/// The structured fields of a managed section: "When to use", "Routing", "Steps" and other `###` blocks.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ManagedFields { pub description: String, pub routing: Vec<RoutingNote>, pub steps: Vec<String>, pub blocks: Vec<RuleBlock> }

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RoutingNote { pub agent: String, pub note: String }

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RuleBlock { pub heading: String, pub text: String }

/// A workflow: an omp model role and its section of `RULES.md`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Workflow { pub role: String, pub models: Vec<Selector>, pub rules: Rules }

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Rules {
    /// A marker-delimited section; `name` is its display name.
    Managed { name: String, allowed: Vec<String>, disallowed: Vec<String>, notes: String, fields: ManagedFields },
    /// A marker-delimited body that cannot be represented by the structured editor.
    External { text: String },
    HandWritten { text: String },
    None,
}

/// Immutable load-time contents of both files, used to reject stale edits.
#[derive(Clone, Debug)]
pub struct WorkflowSnapshot { config: Snapshot, rules: Snapshot }

#[derive(Clone, Debug)]
pub struct WorkflowFiles { pub config: PathBuf, pub rules: PathBuf }

struct Block { role: String, span: Range<usize>, rules: Rules }
struct Parsed { blocks: Vec<Block>, crlf: bool }

fn malformed(reason: impl Display) -> Error { invalid("RULES.md", reason) }

/// Derives a role from a display name.
pub fn role_for(name: &str) -> Result<String> {
    let mut role = String::new();
    let mut gap = false;
    for c in name.trim().chars() {
        if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
            if gap && !role.is_empty() { role.push('_'); }
            gap = false;
            role.push(c.to_ascii_uppercase());
        } else { gap = true; }
    }
    let role = role.trim_matches('_').to_owned();
    validate_role_name(&role).map_err(|_| invalid("workflow name", "must contain letters or digits"))?;
    Ok(role)
}

fn heading(line: &str) -> Option<(usize, &str)> {
    let level = line.bytes().take_while(|b| *b == b'#').count();
    if (1..=6).contains(&level) && line.as_bytes().get(level) == Some(&b' ') {
        Some((level, line[level + 1..].trim()))
    } else { None }
}

fn backticked(line: &str) -> Vec<String> {
    line.split_once(". ").map_or(line, |(a, _)| a).split('`').skip(1).step_by(2).map(str::to_owned).collect()
}

fn structured_tail(lines: &[(usize, &str)]) -> Option<(String, ManagedFields)> {
    let boundary = |line| matches!(line, FIELD | NOTES_FIELD);
    let first = lines.iter().position(|(_, line)| boundary(*line)).unwrap_or(lines.len());
    let mut notes = lines[..first].iter().map(|(_, line)| *line).collect::<Vec<_>>().join("\n").trim_matches('\n').to_owned();
    let mut fields = ManagedFields::default();
    let mut i = first;
    while i < lines.len() {
        if lines[i].1 == NOTES_FIELD {
            if !notes.is_empty() || lines.get(i + 1)?.1 != "### Notes" || lines.get(i + 2)?.1 != "" { return None; }
            notes = lines[i + 3..].iter().map(|(_, line)| *line).collect::<Vec<_>>().join("\n");
            break;
        }
        let end = (i + 1..lines.len()).find(|&j| boundary(lines[j].1)).unwrap_or(lines.len());
        let section = &lines[i + 1..end];
        let heading = section.first()?.1.strip_prefix("### ")?;
        if section.get(1)?.1 != "" { return None; }
        let content_lines = &section[2..];
        let content_lines = if end < lines.len() && content_lines.last().is_some_and(|(_, line)| line.is_empty()) {
            &content_lines[..content_lines.len() - 1]
        } else { content_lines };
        let content = content_lines.iter().map(|(_, line)| *line).collect::<Vec<_>>().join("\n");
        let content = content.as_str();
        match heading {
            "When to use" if fields.description.is_empty() => fields.description = content.to_owned(),
            "Routing" if fields.routing.is_empty() => {
                for line in content.lines() {
                    let (agent, note) = line.strip_prefix("- `")?.split_once("`: ")?;
                    fields.routing.push(RoutingNote { agent: agent.to_owned(), note: note.to_owned() });
                }
            }
            "Steps" if fields.steps.is_empty() => {
                for (index, line) in content.lines().enumerate() {
                    fields.steps.push(line.strip_prefix(&format!("{}. ", index + 1))?.to_owned());
                }
            }
            "When to use" | "Routing" | "Steps" => return None,
            _ => fields.blocks.push(RuleBlock { heading: heading.to_owned(), text: content.to_owned() }),
        }
        i = end;
    }
    Some((notes, fields))
}

fn parse(text: &str) -> Result<Parsed> {
    let crlf = text.find('\n').is_some_and(|i| text[..i].ends_with('\r'));
    let mut lines = Vec::new();
    let mut offset = 0;
    for raw in text.split_inclusive('\n') {
        lines.push((offset, raw.trim_end_matches(['\r', '\n'])));
        offset += raw.len();
    }
    let mut blocks: Vec<Block> = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let (start, line) = lines[i];
        let trimmed = line.trim();
        if trimmed.starts_with(END_PREFIX) { return Err(malformed(format!("line {} has an unmatched workflow end marker", i + 1))); }
        if trimmed.starts_with(START_PREFIX) {
            let role = trimmed.strip_prefix(START).and_then(|s| s.strip_suffix("-->"))
                .map(str::trim).filter(|s| !s.is_empty() && !s.contains(char::is_whitespace))
                .ok_or_else(|| malformed(format!("line {} has a malformed workflow start marker", i + 1)))?;
            let mut close = None;
            for (j, (_, line)) in lines.iter().enumerate().skip(i + 1) {
                let t = line.trim();
                if t.starts_with(START_PREFIX) { return Err(malformed("nested workflow start marker")); }
                if t.starts_with(END_PREFIX) {
                    if t != END { return Err(malformed("malformed workflow end marker")); }
                    close = Some(j); break;
                }
            }
            let close = close.ok_or_else(|| malformed("workflow start marker has no end marker"))?;
            let body = &lines[i + 1..close];
            // The first role declaration binds the marked section. Notes may quote other modes.
            let when = body.iter().position(|(_, line)| line.starts_with(WHEN));
            if let Some((named, _)) = when.and_then(|i| body[i].1[WHEN.len()..].split_once('`'))
                && named != role
            {
                return Err(malformed(format!("workflow marker `{role}` does not match its role line")));
            }
            let span = start..lines[close].0 + lines[close].1.len();
            let body_start = lines.get(i + 1).map_or(lines[close].0, |(offset, _)| *offset);
            let external = || Rules::External { text: text[body_start..lines[close].0].to_owned() };
            let candidate = when.and_then(|when| {
                let name = body.iter().find_map(|(_, l)| l.strip_prefix("## "))
                    .and_then(|s| s.trim().strip_suffix(" Mode")).unwrap_or(role).trim().to_owned();
                let (mut allowed, mut disallowed) = (Vec::new(), Vec::new());
                let mut n = when + 1;
                if body.get(n).is_some_and(|(_, line)| line.is_empty()) { n += 1; }
                loop {
                    match body.get(n).map(|(_, l)| *l) {
                        Some(l) if l.starts_with(ALLOWED) => allowed = backticked(l),
                        Some(l) if l.starts_with(DISALLOWED) => disallowed = backticked(l),
                        _ => break,
                    }
                    n += 1;
                }
                let (notes, fields) = structured_tail(&body[n..])?;
                Some(Rules::Managed { name, allowed, disallowed, notes, fields })
            });
            let rules = candidate.filter(|rules| {
                render(role, rules, false).is_ok_and(|rendered| rendered == text[span.clone()].replace("\r\n", "\n"))
            }).unwrap_or_else(external);
            blocks.push(Block { role: role.to_owned(), span, rules });
            i = close + 1;
            continue;
        }
        if let Some((level, title)) = heading(line)
            && let Some(_name) = title.strip_suffix(" Mode")
        {
            let mut end = i + 1;
            while end < lines.len() {
                let t = lines[end].1.trim();
                if t.starts_with(START_PREFIX) || t.starts_with(END_PREFIX) || heading(lines[end].1).is_some_and(|(l, _)| l <= level) { break; }
                end += 1;
            }
            let role = lines[i + 1..end].iter().find_map(|(_, l)| {
                let tail = l.split_once(WHEN)?.1;
                Some(tail.split_once('`')?.0)
            });
            if let Some(role) = role {
                let finish = lines.get(end).map_or(text.len(), |(p, _)| *p);
                blocks.push(Block { role: role.to_owned(), span: start..finish, rules: Rules::HandWritten { text: text[start..finish].to_owned() } });
            }
            i = end;
            continue;
        }
        i += 1;
    }
    for (i, block) in blocks.iter().enumerate() {
        if blocks[..i].iter().any(|b| b.role.eq_ignore_ascii_case(&block.role)) {
            return Err(malformed(format!("the role `{}` is defined more than once", block.role)));
        }
    }
    Ok(Parsed { blocks, crlf })
}

fn render(role: &str, rules: &Rules, crlf: bool) -> Result<String> {
    match rules {
        Rules::None => Ok(String::new()),
        Rules::HandWritten { text } => {
            if text.contains("omp-gui:workflow") { return Err(invalid("rules", "hand-written rules must not contain workflow markers")); }
            // The editor keeps old lines' endings and gives typed lines its own: the section takes the file's.
            let lf = text.replace("\r\n", "\n");
            Ok(if crlf { lf.replace('\n', "\r\n") } else { lf })
        }
        Rules::External { .. } => Err(invalid("rules", "external rules must retain their existing markers")),
        Rules::Managed { name, allowed, disallowed, notes, fields } => {
            if name.trim().is_empty() || name.trim() != name || name.contains(['\n', '\r', '`']) { return Err(invalid("workflow name", "must be one line without backticks")); }
            if allowed.iter().chain(disallowed).any(|a| a.trim().is_empty() || a.contains(['\n', '\r', '`'])) { return Err(invalid("agents", "invalid agent name")); }
            let has_workflow_marker = |s: &str| s.lines().map(str::trim_start).any(|line| line.starts_with(START_PREFIX) || line.starts_with(END_PREFIX));
            let valid_text = |s: &str| !has_workflow_marker(s) && !s.lines().any(|line| matches!(line, FIELD | NOTES_FIELD));
            if has_workflow_marker(notes) || !valid_text(&fields.description)
                || fields.blocks.iter().any(|b| !valid_text(&b.text))
                || fields.steps.iter().any(|s| s.is_empty() || s.contains(['\n', '\r']) || !valid_text(s))
                || fields.routing.iter().enumerate().any(|(index, r)| {
                    !allowed.contains(&r.agent) || r.note.is_empty() || r.note.contains(['\n', '\r']) || !valid_text(&r.note)
                        || fields.routing[..index].iter().any(|other| other.agent == r.agent)
                })
                || fields.blocks.iter().any(|b| b.heading.is_empty() || b.heading.trim() != b.heading || b.heading.contains(['\n', '\r']) || matches!(b.heading.as_str(), "When to use" | "Routing" | "Steps"))
            {
                return Err(invalid("workflow fields", "invalid field text, routing agent, or block heading"));
            }
            let mut out = format!("{START}{role} -->\n## {name} Mode\n\n{WHEN}{role}`, operate in {name} Mode.\n");
            for (label, rule, agents) in [(ALLOWED, "Route work only to these agents.", allowed), (DISALLOWED, "Never route work to these agents.", disallowed)] {
                if !agents.is_empty() {
                    if out.ends_with("Mode.\n") { out.push('\n'); }
                    let list = agents.iter().map(|a| format!("`{a}`")).collect::<Vec<_>>().join(", ");
                    out.push_str(&format!("{label}{list}. {rule}\n"));
                }
            }
            let notes = notes.replace("\r\n", "\n");
            let notes = notes.trim_matches('\n');
            let marked_notes = notes.lines().any(|line| matches!(line, FIELD | NOTES_FIELD))
                || [ALLOWED, DISALLOWED].iter().any(|prefix| notes.starts_with(*prefix));
            if !notes.is_empty() && !marked_notes { out.push('\n'); out.push_str(notes); out.push('\n'); }
            let mut section = |heading: &str, content: &str| {
                out.push_str(&format!("\n{FIELD}\n### {heading}\n\n"));
                out.push_str(content);
                out.push('\n');
            };
            if !fields.description.is_empty() { section("When to use", &fields.description.replace("\r\n", "\n")); }
            if !fields.routing.is_empty() {
                let routing = fields.routing.iter().map(|r| format!("- `{}`: {}", r.agent, r.note)).collect::<Vec<_>>().join("\n");
                section("Routing", &routing);
            }
            if !fields.steps.is_empty() {
                let steps = fields.steps.iter().enumerate().map(|(i, step)| format!("{}. {step}", i + 1)).collect::<Vec<_>>().join("\n");
                section("Steps", &steps);
            }
            for block in &fields.blocks { section(&block.heading, &block.text.replace("\r\n", "\n")); }
            // When copied Markdown contains reserved lines, a terminal Notes field
            // takes the remainder verbatim instead of interpreting those lines.
            if marked_notes {
                out.push_str("\n");
                out.push_str(NOTES_FIELD);
                out.push_str("\n### Notes\n\n");
                out.push_str(notes);
                out.push('\n');
            }
            out.push_str(END);
            Ok(if crlf { out.replace('\n', "\r\n") } else { out })
        }
    }
}

/// Refuses `new_rules` unless every section other than the edited one reads as before (blank
/// lines that now separate it from a new section aside) and the edited one spans `edited`
/// (empty when it has no section).
fn check_blocks(text: &str, parsed: &Parsed, previous_role: Option<&str>, new_rules: &str, workflow: &Workflow, edited: Range<usize>) -> Result<()> {
    let after = parse(new_rules)?;
    let before = parsed.blocks.iter().filter(|b| Some(b.role.as_str()) != previous_role).map(|b| (b.role.as_str(), text[b.span.clone()].trim_end()));
    let kept = after.blocks.iter().filter(|b| b.role != workflow.role).map(|b| (b.role.as_str(), new_rules[b.span.clone()].trim_end()));
    let block = after.blocks.iter().find(|b| b.role == workflow.role);
    if matches!(workflow.rules, Rules::Managed { .. }) && !block.is_some_and(|b| matches!(b.rules, Rules::Managed { .. })) {
        return Err(invalid("workflow fields", "these fields cannot be read back as structured rules"));
    }
    let span = block.map(|b| b.span.clone());
    if !before.eq(kept) || span.unwrap_or(edited.start..edited.start) != edited {
        return Err(invalid("rules", "the edit would change other sections of RULES.md: keep the section's heading level"));
    }
    Ok(())
}

impl WorkflowFiles {
    pub fn new(files: &OmpFiles) -> Self { Self { config: files.config(), rules: files.agent_dir.join("RULES.md") } }

    /// Loads all config roles and an optimistic-concurrency snapshot of both files.
    pub fn load(&self) -> Result<(Vec<Workflow>, WorkflowSnapshot)> {
        let (rules, text) = load_snapshot(&self.rules)?;
        let parsed = parse(text.as_deref().unwrap_or(""))?;
        let (config_snapshot, _) = load_snapshot(&self.config)?;
        let config = OmpConfig::load(&self.config)?;
        self.check_one(&config_snapshot)?;
        let workflows = config.model_roles()?.into_iter().map(|assignment| {
            let rules = parsed.blocks.iter().find(|b| b.role == assignment.role).map_or(Rules::None, |b| b.rules.clone());
            Workflow { role: assignment.role, models: assignment.candidates, rules }
        }).collect();
        Ok((workflows, WorkflowSnapshot { config: config_snapshot, rules }))
    }

    fn check_one(&self, snapshot: &Snapshot) -> Result<()> {
        let current = fs::read_optional(snapshot.path()).with_context(|| snapshot.path().display())?;
        if current.as_deref() != snapshot.contents() { return fail(Errc::Conflict, format!("{} changed on disk since it was loaded", snapshot.path().display())); }
        Ok(())
    }
    fn check_snapshot(&self, snapshot: &WorkflowSnapshot) -> Result<()> {
        if snapshot.config.path() != self.config || snapshot.rules.path() != self.rules { return Err(invalid("snapshot", "snapshot belongs to different workflow files")); }
        self.check_one(&snapshot.config)?;
        self.check_one(&snapshot.rules)
    }

    /// Creates (`previous_role` `None`), updates or renames a workflow; hand-written sections stay hand-written.
    /// Load again after a successful edit for a fresh snapshot.
    pub async fn save(&self, workflow: &Workflow, previous_role: Option<&str>, snapshot: &WorkflowSnapshot, validator: &dyn SettingsValidator) -> Result<()> {
        self.check_snapshot(snapshot)?;
        validate_role_name(&workflow.role)?;
        if workflow.role.eq_ignore_ascii_case("default") { return Err(invalid("role", "`default` is reserved")); }
        let text = std::str::from_utf8(snapshot.rules.contents().unwrap_or_default()).map_err(|e| invalid("RULES.md", e.to_string()))?;
        let parsed = parse(text)?;
        let mut config = OmpConfig::load(&self.config)?;
        self.check_snapshot(snapshot)?;
        let old = previous_role.map(|role| config.model_role(role)).transpose()?.flatten();
        if previous_role.is_some() && old.is_none() { return Err(invalid("role", "workflow role no longer exists")); }
        if previous_role != Some(workflow.role.as_str()) {
            if config.model_roles()?.iter().any(|r| Some(r.role.as_str()) != previous_role && r.role.eq_ignore_ascii_case(&workflow.role)) || parsed.blocks.iter().any(|b| Some(b.role.as_str()) != previous_role && b.role.eq_ignore_ascii_case(&workflow.role)) {
                return Err(invalid("role", "role already exists (case insensitive)"));
            }
        }
        let existing = previous_role.and_then(|r| parsed.blocks.iter().find(|b| b.role == r));
        if let Some(block) = existing {
            if std::mem::discriminant(&block.rules) != std::mem::discriminant(&workflow.rules) { return Err(invalid("rules", "cannot convert between managed and hand-written sections")); }
        }
        let eol = if parsed.crlf { "\r\n" } else { "\n" };
        let mut replacement = if let Rules::External { text: body } = &workflow.rules {
            let block = existing.ok_or_else(|| invalid("rules", "external rules must retain their existing marker"))?;
            if previous_role != Some(workflow.role.as_str()) {
                return Err(invalid("role", "an externally edited workflow cannot be renamed"));
            }
            let original = &text[block.span.clone()];
            if block.rules == workflow.rules {
                original.to_owned()
            } else {
                if body.lines().any(|line| {
                    let line = line.trim_start();
                    line.starts_with(START_PREFIX) || line.starts_with(END_PREFIX)
                }) {
                    return Err(invalid("rules", "the raw text must not contain workflow markers"));
                }
                let start = original.find('\n').ok_or_else(|| malformed("workflow marker has no body"))? + 1;
                let end = original.rfind('\n').ok_or_else(|| malformed("workflow marker has no end"))? + 1;
                let boundary = if body.is_empty() || body.ends_with('\n') { "" }
                    else if original[..start].ends_with("\r\n") { "\r\n" } else { "\n" };
                format!("{}{body}{boundary}{}", &original[..start], &original[end..])
            }
        } else if let Some(block) = existing
            && matches!(workflow.rules, Rules::Managed { .. })
            && previous_role == Some(workflow.role.as_str())
            && block.rules == workflow.rules
        {
            text[block.span.clone()].to_owned()
        } else {
            render(&workflow.role, &workflow.rules, parsed.crlf)?
        };
        if matches!(workflow.rules, Rules::HandWritten { .. }) {
            if let Some(previous) = previous_role && previous != workflow.role {
                replacement = replacement.replace(&format!("`{previous}`"), &format!("`{}`", workflow.role));
            }
            // Text that follows must still start on its own line.
            if !replacement.ends_with('\n') && existing.is_none_or(|block| block.span.end < text.len()) { replacement.push_str(eol); }
            let checked = parse(&replacement)?;
            if checked.blocks.len() != 1 || checked.blocks[0].role != workflow.role || checked.blocks[0].span != (0..replacement.len()) { return Err(invalid("rules", "hand-written text must remain one mode section naming its role")); }
        }
        let (start, new_rules) = if let Some(block) = existing {
            (block.span.start, format!("{}{}{}", &text[..block.span.start], replacement, &text[block.span.end..]))
        } else if replacement.is_empty() { (text.len(), text.to_owned()) } else {
            let mut out = text.to_owned();
            if !out.is_empty() { if !out.ends_with('\n') { out.push_str(eol); } out.push_str(eol); }
            let start = out.len();
            out.push_str(&replacement);
            if !out.ends_with('\n') { out.push_str(eol); }
            (start, out)
        };
        check_blocks(text, &parsed, previous_role, &new_rules, workflow, start..start + replacement.len())?;
        let candidates = match previous_role {
            None if workflow.models.is_empty() => config.model_role("default")?.ok_or_else(|| invalid("modelRoles", "there is no default role to copy"))?.candidates,
            _ => workflow.models.clone(),
        };
        if previous_role != Some(workflow.role.as_str()) || old.as_ref().is_some_and(|r| r.candidates != candidates) {
            config.set_model_role(&workflow.role, &candidates)?;
            if let Some(previous) = previous_role && previous != workflow.role { config.clear_model_role(previous)?; }
        }
        self.commit(config, snapshot, &new_rules, validator).await
    }

    pub async fn delete(&self, role: &str, snapshot: &WorkflowSnapshot, validator: &dyn SettingsValidator) -> Result<()> {
        self.check_snapshot(snapshot)?;
        if role.eq_ignore_ascii_case("default") { return Err(invalid("role", "`default` is reserved")); }
        let text = std::str::from_utf8(snapshot.rules.contents().unwrap_or_default()).map_err(|e| invalid("RULES.md", e.to_string()))?;
        let parsed = parse(text)?;
        let mut config = OmpConfig::load(&self.config)?;
        self.check_snapshot(snapshot)?;
        if config.model_role(role)?.is_none() { return Err(invalid("role", "workflow role does not exist")); }
        config.clear_model_role(role)?;
        let new_rules = if let Some(block) = parsed.blocks.iter().find(|b| b.role == role) {
            let (mut start, mut end) = (block.span.start, block.span.end);
            if matches!(block.rules, Rules::Managed { .. }) {
                if text[end..].starts_with("\r\n") { end += 2; } else if text[end..].starts_with('\n') { end += 1; }
                let before = &text[..start];
                let len = if before.ends_with("\r\n") { 2 } else { usize::from(before.ends_with('\n')) };
                if len > 0 && before[..before.len() - len].ends_with('\n') { start -= len; }
            }
            format!("{}{}", &text[..start], &text[end..])
        } else { text.to_owned() };
        self.commit(config, snapshot, &new_rules, validator).await
    }

    async fn commit(&self, mut config: OmpConfig, snapshot: &WorkflowSnapshot, new_rules: &str, validator: &dyn SettingsValidator) -> Result<()> {
        self.check_snapshot(snapshot)?;
        let edited = config.is_edited();
        if edited { config.validate(validator).await?; self.check_snapshot(snapshot)?; config.save()?; }
        // A models-only edit leaves RULES.md alone, absent or not.
        if snapshot.rules.contents().unwrap_or_default() == new_rules.as_bytes() { return Ok(()); }
        let mut rules_snapshot = snapshot.rules.clone();
        if let Err(err) = save_snapshot(&mut rules_snapshot, new_rules) {
            if !edited { return Err(err); }
            match read_optional(&self.config) {
                Ok(current) if current.as_deref() == Some(config.text()) => {
                    let restored = match snapshot.config.contents() {
                        Some(bytes) => fs::write_atomic(&self.config, bytes, None),
                        None => std::fs::remove_file(&self.config),
                    };
                    return match restored { Ok(()) => Err(err), Err(e) => Err(invalid("workflow", format!("writing RULES.md failed ({err}); restoring config.yml failed ({e})"))) };
                }
                _ => return Err(invalid("workflow", format!("writing RULES.md failed ({err}); config.yml changed afterwards and was not restored"))),
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// omp's check of the edited `config.yml`: accepts all, or rejects all.
    struct Omp(bool);
    #[async_trait::async_trait]
    impl SettingsValidator for Omp {
        async fn check_config(&self, _: &str, _: &[(String, serde_json::Value)]) -> Result<()> {
            if self.0 { Ok(()) } else { fail(Errc::Rejected, "omp rejected config.yml") }
        }
        async fn check_models(&self, _: &str) -> Result<()> {
            Ok(())
        }
    }

    const CONFIG: &str = "modelRoles:\n  default: vendor/default\n  DEEP: vendor/model:high\n  OTHER: vendor/other\n";
    const DEEP: &str = "## Deep Mode\nWhen the active model role is `DEEP`, act.\n";

    fn setup(rules: &str, config: &str) -> (tempfile::TempDir, WorkflowFiles) {
        let dir = tempfile::tempdir().unwrap();
        let files = WorkflowFiles::new(&OmpFiles::new(dir.path()));
        std::fs::write(&files.config, config).unwrap();
        std::fs::write(&files.rules, rules).unwrap();
        (dir, files)
    }

    fn read(path: &std::path::Path) -> String {
        std::fs::read_to_string(path).unwrap()
    }

    fn find(files: &WorkflowFiles, role: &str) -> (Workflow, WorkflowSnapshot) {
        let (list, snapshot) = files.load().unwrap();
        (list.into_iter().find(|w| w.role == role).unwrap(), snapshot)
    }

    fn managed(role: &str, notes: &str, fields: ManagedFields) -> Workflow {
        let rules = Rules::Managed { name: "Research".into(), allowed: vec!["scout".into()], disallowed: vec![], notes: notes.into(), fields };
        Workflow { role: role.into(), models: vec![], rules }
    }

    fn research(role: &str) -> Workflow {
        managed(role, "Cite sources.", ManagedFields::default())
    }

    #[tokio::test]
    async fn edits_rewrite_only_their_section() {
        let hand = |text: &str| Some(Rules::HandWritten { text: text.into() });
        let mention = "outside `DEEP`\n\n## Deep Mode\nWhen the active model role is `DEEP`, mention `DEEP`.\n\n## Other\noutside `DEEP`\n";
        let crlf = DEEP.replace('\n', "\r\n");
        let mut cases: Vec<(String, &str, Option<Rules>, String)> = vec![
            (mention.into(), "STUDY", None, mention.replacen("`DEEP`, mention `DEEP`", "`STUDY`, mention `STUDY`", 1)),
            (format!("# Rules\r\n\r\n{crlf}"), "DEEP", hand(&format!("{}Typed line.\n", DEEP.replacen('\n', "\r\n", 1))), format!("# Rules\r\n\r\n{crlf}Typed line.\r\n")),
        ];
        for eol in ["\n", "\r\n"] {
            let n = |s: &str| s.replace('\n', eol);
            let section = "## Deep Mode\n\nWhen the active model role is `DEEP`, follow this.\n\n### Nested\ntext\n\n";
            let around = |s: &str| n(&format!("# Rules\n\nBefore\n\n{s}## Other\n\nAfter\n"));
            let changed = section.replace("text", "changed");
            cases.push((around(section), "DEEP", hand(&n(&changed)), around(&changed)));
            let other = n("## Other Mode\nWhen the active model role is `OTHER`, other.\n");
            let changed = n("## Deep Mode\nWhen the active model role is `DEEP`, changed.");
            cases.push((format!("{}{eol}{other}", n(DEEP)), "DEEP", hand(&changed), format!("{changed}{eol}{other}")));
            let body = "Custom preamble\n\nWhen the active model role is `DEEP`, use custom instructions.\nText changed outside.  \n\n";
            let external = |body: &str| n(&format!("before\n  {START}DEEP -->\n{body}  {END}\nafter\n"));
            let edited = body.replace("outside", "inside");
            cases.push((external(body), "DEEP", None, external(body)));
            cases.push((external(body), "DEEP", Some(Rules::External { text: n(&edited) }), external(&edited)));
        }
        for (original, role, rules, expected) in cases {
            let (_dir, files) = setup(&original, CONFIG);
            let (mut workflow, snapshot) = find(&files, "DEEP");
            workflow.role = role.into();
            workflow.rules = rules.unwrap_or(workflow.rules);
            files.save(&workflow, Some("DEEP"), &snapshot, &Omp(true)).await.unwrap();
            assert_eq!(read(&files.rules), expected);
            assert_eq!(find(&files, role).0.models, [Selector::parse("vendor/model:high").unwrap()]);
        }
    }

    #[tokio::test]
    async fn create_rename_delete_restores_both_files() {
        let fields = ManagedFields {
            description: "Use for research.\n\nMore detail.".into(),
            routing: vec![RoutingNote { agent: "scout".into(), note: "Gather references.".into() }],
            steps: vec!["Read sources.".into(), "Summarize findings.".into()],
            blocks: vec![RuleBlock { heading: "Guidance".into(), text: "First paragraph.\n\n#### Detail\nKeep context.\n".into() }],
        };
        let marked = format!("{ALLOWED}this is notes\n{FIELD}\n{NOTES_FIELD}\nKeep this.");
        let created = [research("RESEARCH"), managed("RESEARCH", "  \nKeep this indentation.", fields.clone()), managed("RESEARCH", &marked, fields)];
        for (original, workflow) in [("# Rules\n\nUser text.\n\n", &created[0]), ("# Rules\r\n\r\n\r\nkeep\r\n\r\n\r\n", &created[2]), ("", &created[1]), (DEEP, &created[0])] {
            let (_dir, files) = setup(original, CONFIG);
            let (_, snapshot) = files.load().unwrap();
            files.save(workflow, None, &snapshot, &Omp(true)).await.unwrap();
            let text = read(&files.rules);
            let crlf = if original.contains('\r') { text.matches('\n').count() } else { 0 };
            assert!(text.starts_with(original) && text.matches("\r\n").count() == crlf, "{text:?}");
            let (mut loaded, snapshot) = find(&files, "RESEARCH");
            assert_eq!((&loaded.models, &loaded.rules), (&vec![Selector::parse("vendor/default").unwrap()], &workflow.rules));
            files.save(&loaded, Some("RESEARCH"), &snapshot, &Omp(true)).await.unwrap();
            assert_eq!(read(&files.rules), text, "an unchanged save keeps the bytes");
            let (_, snapshot) = files.load().unwrap();
            let Rules::Managed { notes, .. } = &mut loaded.rules else { unreachable!() };
            *notes = "Changed".into();
            loaded.role = "STUDY".into();
            files.save(&loaded, Some("RESEARCH"), &snapshot, &Omp(true)).await.unwrap();
            let (_, snapshot) = files.load().unwrap();
            files.delete("STUDY", &snapshot, &Omp(true)).await.unwrap();
            assert_eq!((read(&files.rules), read(&files.config)), (original.to_owned(), CONFIG.to_owned()));
        }
        let (_dir, files) = setup("", CONFIG);
        std::fs::remove_file(&files.rules).unwrap();
        let (mut workflow, snapshot) = find(&files, "DEEP");
        assert_eq!(workflow.rules, Rules::None);
        workflow.models = vec![Selector::parse("vendor/changed").unwrap()];
        files.save(&workflow, Some("DEEP"), &snapshot, &Omp(true)).await.unwrap();
        let (_, snapshot) = files.load().unwrap();
        assert!(read(&files.config).contains("DEEP: vendor/changed") && !files.rules.exists());
        files.delete("DEEP", &snapshot, &Omp(true)).await.unwrap();
        assert!(!read(&files.config).contains("DEEP") && !files.rules.exists());
    }

    #[tokio::test]
    async fn refused_edits_write_nothing() {
        type Make = fn(Option<Workflow>) -> (Workflow, Option<&'static str>);
        let new: [Make; 4] = [|_| (research("Default"), None), |_| (research("deep"), None), |_| (research("OTHER"), None), |_| (research("NEW"), None)];
        let two = "## Deep Mode\nWhen the active model role is `DEEP`, act.\n\n## Other Mode\nWhen the active model role is `OTHER`, other.\n";
        let cases: [(&str, &str, Make, bool); 10] = [
            ("", CONFIG, new[0], true),
            ("", CONFIG, new[1], true),
            ("", CONFIG, new[2], true),
            ("# Rules\n", CONFIG, new[3], false),
            ("", "modelRoles: {default: vendor/default}\n", new[3], true),
            ("", "modelRoles:\n  OTHER: vendor/model\n", new[3], true),
            ("", CONFIG, |_| (managed("NEW", END, ManagedFields::default()), None), true),
            (DEEP, CONFIG, |w| (Workflow { rules: research("DEEP").rules, ..w.unwrap() }, Some("DEEP")), true),
            (two, CONFIG, |w| (Workflow { rules: Rules::HandWritten { text: "# Deep Mode\nWhen the active model role is `DEEP`, act.\n\n".into() }, ..w.unwrap() }, Some("DEEP")), true),
            ("<!-- omp-gui:workflow DEEP -->\nbody\n<!-- /omp-gui:workflow -->\n", CONFIG, |w| (Workflow { role: "STUDY".into(), ..w.unwrap() }, Some("DEEP")), true),
        ];
        for (rules, config, make, accept) in cases {
            let (_dir, files) = setup(rules, config);
            let (list, snapshot) = files.load().unwrap();
            let (workflow, previous) = make(list.into_iter().find(|w| w.role == "DEEP"));
            assert!(files.save(&workflow, previous, &snapshot, &Omp(accept)).await.is_err(), "{rules:?} {config:?}");
            assert_eq!((read(&files.rules), read(&files.config)), (rules.to_owned(), config.to_owned()));
        }
        for change_config in [false, true] {
            let (_dir, files) = setup(DEEP, CONFIG);
            let (mut workflow, snapshot) = find(&files, "DEEP");
            let path = if change_config { &files.config } else { &files.rules };
            let changed = format!("{}# external\n", read(path));
            std::fs::write(path, &changed).unwrap();
            assert_eq!(files.delete("DEEP", &snapshot, &Omp(true)).await.unwrap_err().code, Errc::Conflict);
            workflow.role = "STUDY".into();
            assert_eq!(files.save(&workflow, Some("DEEP"), &snapshot, &Omp(true)).await.unwrap_err().code, Errc::Conflict);
            assert_eq!(read(path), changed);
        }
    }

    #[test]
    fn markers_and_reserved_text_are_checked() {
        let canonical = render("DEEP", &research("DEEP").rules, false).unwrap();
        let bad = [
            "<!-- omp-gui:workflow X -->\n".to_owned(),
            "<!-- /omp-gui:workflow -->\n".into(),
            "<!-- omp-gui:workflow -->\n".into(),
            canonical.replace("workflow DEEP", "workflow WRONG"),
            canonical.replace("role is `DEEP`", "role is `OTHER`"),
            format!("{canonical}\n{canonical}\n"),
            canonical.replace(END, "<!-- /omp-gui:workflow bad -->"),
            format!("{START}OUTER -->\n{canonical}\n{END}"),
        ];
        bad.iter().for_each(|text| assert!(parse(text).is_err(), "{text}"));
        let external = [
            canonical.replace("Route work only to these agents.", "Use discretion."),
            canonical.replace("## Research Mode", "## Changed header"),
            canonical.replace("When the active model role is `DEEP`,", "This role"),
            canonical.replace(END, &format!("\n{FIELD}\n### Routing\n\n- `scout`: a\n- `scout`: b\n{END}")),
        ];
        external.iter().for_each(|text| assert!(matches!(parse(text).unwrap().blocks[0].rules, Rules::External { .. }), "{text}"));
        let note = |agent: &str| RoutingNote { agent: agent.into(), note: "Look up.".into() };
        let block = |heading: &str, text: &str| RuleBlock { heading: heading.into(), text: text.into() };
        for fields in [
            ManagedFields { routing: vec![note("scout"), note("scout")], ..Default::default() },
            ManagedFields { routing: vec![note("other")], ..Default::default() },
            ManagedFields { blocks: vec![block("Routing", "Text")], ..Default::default() },
            ManagedFields { blocks: vec![block("Notes", &format!("Before\n{FIELD}\nAfter"))], ..Default::default() },
        ] {
            assert!(render("DEEP", &managed("DEEP", "", fields).rules, false).is_err());
        }
        assert_eq!((role_for("Deep Research").unwrap().as_str(), role_for("  my  weird!!name-1 ").unwrap().as_str()), ("DEEP_RESEARCH", "MY_WEIRD_NAME-1"));
        assert!(role_for("!!!").is_err());
    }
}
