//! Rules and advisor around each turn, for harnesses without `Feature::AdvisorRules`: omp rule files go into the
//! context (and again when they change); a small model reviews each finished turn and its note rides the next prompt.

use super::{append_context, turn_transcript};
use loa_contracts::Summarize;
use loa_contracts::harness::SessionConfig;
use loa_core::{Dom, Draft, ElementKind, MessageStatus, NodeId, PatchSink, Role, Value, attr};
use loa_util::error::Result;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// `by` of advisor notes.
pub const ADVISOR: &str = "advisor";

/// One rule file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rule {
    /// File stem.
    pub name: String,
    pub path: PathBuf,
    pub description: Option<String>,
    /// Included whole in every turn's context.
    pub always: bool,
    /// Text after the front matter.
    pub body: String,
}

/// The rule files in `~/.omp/agent/rules` and `cwd/.omp/rules` (project overrides global by name), sorted by name.
pub fn discover_rules(cwd: &Path, home: &Path) -> Vec<Rule> {
    let mut rules = BTreeMap::new();
    for dir in [home.join(".omp/agent/rules"), cwd.join(".omp/rules")] {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().is_none_or(|e| e != "md") {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&path) else { continue };
            let name = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            rules.insert(name.clone(), parse_rule(name, path, &text));
        }
    }
    rules.into_values().collect()
}

fn parse_rule(name: String, path: PathBuf, text: &str) -> Rule {
    let Some((front, body)) = text.strip_prefix("---").and_then(|rest| rest.split_once("\n---")) else {
        return Rule { name, path, description: None, always: true, body: text.trim().to_owned() };
    };
    let mut description = None;
    let mut always = false;
    for line in front.lines() {
        let Some((key, value)) = line.split_once(':') else { continue };
        let value = value.trim().trim_matches(['"', '\'']).trim();
        match key.trim() {
            "description" if !value.is_empty() => description = Some(value.to_owned()),
            "alwaysApply" => always = value == "true",
            _ => {}
        }
    }
    let body = body.split_once('\n').map_or("", |(_, rest)| rest).trim().to_owned();
    Rule { name, path, description, always, body }
}

/// The context text for `rules`: always-apply rules whole, the others listed with their path; `None` without rules.
pub fn rules_context(rules: &[Rule]) -> Option<String> {
    if rules.is_empty() {
        return None;
    }
    let mut out = String::from("Rules for this project. Follow them.\n");
    for rule in rules.iter().filter(|r| r.always) {
        out.push_str(&format!("\n## Rule: {}\n{}\n", rule.name, rule.body));
    }
    let listed: Vec<_> = rules.iter().filter(|r| !r.always).collect();
    if !listed.is_empty() {
        out.push_str("\nRules to read when they apply:\n");
        for rule in listed {
            let what = rule.description.as_deref().unwrap_or("no description");
            out.push_str(&format!("- {}: {what} ({})\n", rule.name, rule.path.display()));
        }
    }
    Some(out)
}

/// The per session state of the hooks: the rules text the agent has and the advisor note not sent yet.
#[derive(Debug, Default)]
pub struct TurnHooks {
    rules: Option<String>,
    note: Option<String>,
}

impl TurnHooks {
    /// Hooks of a session starting with `rules`, which go into its context.
    pub fn start(config: &mut SessionConfig, rules: Option<String>) -> Self {
        if let Some(rules) = &rules {
            append_context(config, rules);
        }
        Self { rules, note: None }
    }

    /// Hooks of a resumed session whose context already carries `rules`.
    pub fn resumed(rules: Option<String>) -> Self {
        Self { rules, note: None }
    }

    /// The text to send for the user's `text` given the current rules: changed rules and the pending note go first.
    pub fn before_turn(&mut self, rules: Option<String>, text: &str) -> String {
        let mut out = String::new();
        if rules != self.rules {
            match &rules {
                Some(rules) => out.push_str(&format!("[The project rules changed]\n{rules}\n\n")),
                None => out.push_str("[The project rules were removed]\n\n"),
            }
            self.rules = rules;
        }
        if let Some(note) = self.note.take() {
            out.push_str(&format!("[Advisor note on your last turn]\n{note}\n\n"));
        }
        out.push_str(text);
        out
    }

    /// Queues an advisor note for the next prompt.
    pub fn advise(&mut self, note: String) {
        self.note = Some(note);
    }

    pub fn rules(&self) -> Option<&str> {
        self.rules.as_deref()
    }
}

/// Reviews finished turns with one small-model call each.
#[derive(Clone)]
pub struct Advisor {
    model: Summarize,
}

impl Advisor {
    pub fn new(model: Summarize) -> Self {
        Self { model }
    }

    /// The note on `turn`, or `None` when the model answers OK.
    pub async fn review(&self, dom: &Dom, turn: NodeId, rules: Option<&str>) -> Result<Option<String>> {
        // Plain headings, no XML: omp treats some tags in a prompt (`<rules>`, `<turn>`) as its own.
        let mut prompt = String::from(
            "You are the advisor of a coding agent. Check the agent's last turn against the project rules and \
             the user's request: broken rules, bugs, missed parts of the request, risky actions, wrong \
             assumptions. If you find a problem, write a short note to the agent (at most five sentences) that \
             names it and says what to do. Only if there is no problem at all, answer with the single word OK.\n",
        );
        if let Some(rules) = rules {
            prompt.push_str(&format!("\nProject rules:\n{}\n", rules.trim_end()));
        }
        prompt.push_str(&format!("\nThe agent's last turn:\n{}\nEnd of the turn. Now give your note to the agent, or the single word OK.\n", turn_transcript(dom, turn)));
        let answer = (self.model)(String::new(), prompt).await?;
        let note = answer.trim().trim_end_matches('.').trim();
        Ok((!note.is_empty() && !note.eq_ignore_ascii_case("OK")).then(|| answer.trim().to_owned()))
    }
}

/// Records an advisor note at the end of `turn`.
pub fn record_note(sink: &dyn PatchSink, turn: NodeId, note: &str) -> Result<NodeId> {
    let attrs = [(attr::ROLE, Value::from(Role::System)), (attr::BY, Value::from(ADVISOR)), (attr::STATUS, Value::from(MessageStatus::Done))];
    Ok(sink.commit(Draft::insert(turn, ElementKind::Message, attrs, note))?.node)
}
