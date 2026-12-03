use super::{append_context, turn_transcript};
use omgui_contracts::Summarize;
use omgui_contracts::harness::SessionConfig;
use omgui_core::{Dom, Draft, ElementKind, MessageStatus, NodeId, PatchSink, Role, Value, attr};
use omgui_util::error::Result;
use omgui_settings::models::agents::split_front_matter;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub const ADVISOR: &str = "advisor";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rule {
    pub name: String,
    pub path: PathBuf,
    pub description: Option<String>,
    pub always: bool,
    pub body: String,
}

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
    let Ok(split) = split_front_matter(text) else {
        return Rule { name, path, description: None, always: true, body: text.trim().to_owned() };
    };
    let (mut description, mut always) = (None, false);
    for (key, value) in split.front.lines().filter_map(|l| l.split_once(':')) {
        let value = value.trim().trim_matches(['"', '\'']).trim();
        match key.trim() {
            "description" if !value.is_empty() => description = Some(value.to_owned()),
            "alwaysApply" => always = value == "true",
            _ => {}
        }
    }
    Rule { name, path, description, always, body: split.body.trim().to_owned() }
}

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

#[derive(Debug, Default)]
pub struct TurnHooks {
    rules: Option<String>,
    note: Option<String>,
}

impl TurnHooks {
    pub fn start(config: &mut SessionConfig, rules: Option<String>) -> Self {
        if let Some(rules) = &rules {
            append_context(config, rules);
        }
        Self { rules, note: None }
    }

    pub fn resumed(rules: Option<String>) -> Self {
        Self { rules, note: None }
    }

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

    pub fn advise(&mut self, note: String) {
        self.note = Some(note);
    }

    pub fn rules(&self) -> Option<&str> {
        self.rules.as_deref()
    }
}

#[derive(Clone)]
pub struct Advisor {
    model: Summarize,
}

impl Advisor {
    pub fn new(model: Summarize) -> Self {
        Self { model }
    }

    pub async fn review(&self, dom: &Dom, turn: NodeId, rules: Option<&str>) -> Result<Option<String>> {
        let mut prompt = String::from(
            "You are the advisor of a coding agent. Check the agent's last turn against the project rules and \
             the user's request: broken rules, bugs, missed parts of the request, risky actions, wrong \
             assumptions. If you find a problem, write a short note to the agent (at most five sentences) that \
             names it and says what to do. Only if there is no problem at all, answer with the single word OK.\n",
        );
        if let Some(root) = dom.root() {
            let (harness, model) = (root.str_attr(attr::HARNESS).unwrap_or("unknown"), root.str_attr(attr::MODEL).unwrap_or("unknown"));
            prompt.push_str(&format!(
                "\nThe agent runs on the {harness} harness with model {model}. You run elsewhere: never judge the agent's \
                 identity, harness or models by your own.\n"
            ));
        }
        if let Some(rules) = rules {
            prompt.push_str(&format!("\nProject rules:\n{}\n", rules.trim_end()));
        }
        prompt.push_str(&format!("\nThe agent's last turn:\n{}\nEnd of the turn. Now give your note to the agent, or the single word OK.\n", turn_transcript(dom, turn)));
        let answer = (self.model)(String::new(), prompt).await?;
        let note = answer.trim().trim_end_matches('.').trim();
        Ok((!note.is_empty() && !note.eq_ignore_ascii_case("OK")).then(|| answer.trim().to_owned()))
    }
}

pub fn record_note(sink: &dyn PatchSink, turn: NodeId, note: &str) -> Result<NodeId> {
    let attrs = [(attr::ROLE, Value::from(Role::System)), (attr::BY, Value::from(ADVISOR)), (attr::STATUS, Value::from(MessageStatus::Done))];
    Ok(sink.commit(Draft::insert(turn, ElementKind::Message, attrs, note))?.node)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rule_front_matter_survives_lines_that_are_not_yaml() {
        let text = "---\ndescription: Style: Rust\nglobs: *.rs\nalwaysApply: true\n---\nUse rustfmt.\n";
        let rule = parse_rule("style".into(), "style.md".into(), text);
        assert!(rule.always);
        assert_eq!(rule.description.as_deref(), Some("Style: Rust"));
        assert_eq!(rule.body, "Use rustfmt.");
    }
}
