//! omp agent files: Markdown with a YAML frontmatter and the system prompt as body, in `<agent_dir>/agents/`
//! (user) or `<project>/.omp/agents/` (project); `<name>.md.disabled` is disabled. Unknown keys, order and
//! comments survive an edit, and an unedited file is written back byte for byte.

use std::path::{Path, PathBuf};

use loa_util::error::{Context, Errc, Error, Result, fail};
use loa_util::fs::write_atomic;

use super::files::invalid;
use super::selector::THINKING_LEVELS;
use super::yaml::{Yaml, YamlDocument, ystr, ystrs};

const MAX_NAME_LEN: usize = 64;

/// The `model` key: one model or role alias, or a fallback chain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModelSpec {
    One(String),
    Chain(Vec<String>),
}

impl ModelSpec {
    pub fn entries(&self) -> &[String] {
        match self {
            Self::One(m) => std::slice::from_ref(m),
            Self::Chain(c) => c,
        }
    }
}

/// A parsed agent file.
#[derive(Debug, Clone)]
pub struct AgentDefinition {
    /// The `---` lines, with their line endings.
    open: String,
    close: String,
    crlf: bool,
    /// Frontmatter with LF line endings.
    front: YamlDocument,
    body: String,
}

impl AgentDefinition {
    /// A blank agent with only `name` and `description`.
    pub fn new(name: &str, description: &str) -> Result<Self> {
        let front = YamlDocument::parse("", "agent")?;
        let mut def = Self { open: "---\n".into(), close: "---\n".into(), crlf: false, front, body: String::new() };
        def.set_name(name)?;
        def.set_description(description)?;
        Ok(def)
    }

    pub fn name(&self) -> &str { self.str_key("name").unwrap_or("") }
    pub fn description(&self) -> &str { self.str_key("description").unwrap_or("") }
    pub fn thinking_level(&self) -> Option<&str> { self.str_key("thinkingLevel") }
    /// `None` when absent (omp's default tools).
    pub fn tools(&self) -> Option<Vec<String>> { self.list_key("tools") }
    pub fn spawns(&self) -> Option<Vec<String>> { self.list_key("spawns") }
    pub fn body(&self) -> &str { &self.body }
    pub fn set_name(&mut self, name: &str) -> Result<()> { self.front.set(&["name"], ystr(name)) }
    pub fn set_description(&mut self, description: &str) -> Result<()> { self.front.set(&["description"], ystr(description)) }
    pub fn set_thinking_level(&mut self, level: Option<&str>) -> Result<()> { self.front.put(&["thinkingLevel"], level.map(ystr)) }
    pub fn set_tools(&mut self, tools: Option<Vec<String>>) -> Result<()> { self.front.put(&["tools"], tools.map(ystrs)) }
    pub fn set_spawns(&mut self, spawns: Option<Vec<String>>) -> Result<()> { self.front.put(&["spawns"], spawns.map(ystrs)) }
    pub fn set_body(&mut self, body: impl Into<String>) { self.body = body.into() }

    pub fn model(&self) -> Option<ModelSpec> {
        match self.front.get(&["model"])? {
            Yaml::String(s) => Some(ModelSpec::One(s.clone())),
            Yaml::Array(items) => Some(ModelSpec::Chain(items.iter().filter_map(|i| i.as_str().map(str::to_owned)).collect())),
            _ => None,
        }
    }

    pub fn set_model(&mut self, model: Option<ModelSpec>) -> Result<()> {
        self.front.put(&["model"], model.map(|m| match m {
            ModelSpec::One(m) => ystr(m),
            ModelSpec::Chain(c) => ystrs(c),
        }))
    }

    /// The file text; the parsed input when nothing was edited.
    pub fn to_text(&self) -> String {
        let front = self.front.text();
        let front = if self.crlf { front.replace('\n', "\r\n") } else { front.to_owned() };
        format!("{}{front}{}{}", self.open, self.close, self.body)
    }

    fn str_key(&self, key: &str) -> Option<&str> {
        self.front.get(&[key])?.as_str()
    }

    fn list_key(&self, key: &str) -> Option<Vec<String>> {
        match self.front.get(&[key])? {
            Yaml::Array(items) => Some(items.iter().filter_map(|i| i.as_str().map(str::to_owned)).collect()),
            Yaml::String(s) => Some(vec![s.clone()]),
            _ => None,
        }
    }
}

/// Parses an agent file.
pub fn parse(text: &str) -> Result<AgentDefinition> {
    let mut lines = text.split_inclusive('\n');
    let Some(open) = lines.next().filter(|l| l.trim_end() == "---") else {
        return fail(Errc::Parse, "agent file: the first line must be `---`");
    };
    let crlf = open.ends_with("\r\n");
    let (mut offset, mut front, mut close) = (open.len(), String::new(), None);
    for line in lines {
        offset += line.len();
        if line.trim_end() == "---" {
            close = Some(line);
            break;
        }
        front.push_str(line);
    }
    let Some(close) = close else {
        return fail(Errc::Parse, "agent file: the frontmatter is not closed by a `---` line");
    };
    let front = if crlf { front.replace("\r\n", "\n") } else { front };
    let front = YamlDocument::parse(&front, "agent frontmatter")?;
    Ok(AgentDefinition { open: open.to_owned(), close: close.to_owned(), crlf, front, body: text[offset..].to_owned() })
}

/// Where an agent file was found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentSource {
    User,
    Project,
}

/// An agent file on disk.
#[derive(Debug, Clone)]
pub struct AgentFile {
    pub definition: AgentDefinition,
    pub path: PathBuf,
    pub source: AgentSource,
    pub enabled: bool,
}

/// The user's and, when given, the project's agents sorted by name, and the files that fail to read or parse.
pub fn list(agent_dir: &Path, project: Option<&Path>) -> (Vec<AgentFile>, Vec<(PathBuf, Error)>) {
    let (mut files, mut broken) = (Vec::new(), Vec::new());
    let dirs = [(agent_dir.join("agents"), AgentSource::User)].into_iter().chain(project.map(|p| (p.join(".omp").join("agents"), AgentSource::Project)));
    for (dir, source) in dirs {
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => {
                broken.push((dir.clone(), Error::from(e)));
                continue;
            }
        };
        for path in entries.flatten().map(|e| e.path()) {
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
            let enabled = name.ends_with(".md");
            if !(enabled || name.ends_with(".md.disabled")) || !path.is_file() {
                continue;
            }
            match std::fs::read_to_string(&path).with_context(|| path.display()).and_then(|text| parse(&text)) {
                Ok(definition) => files.push(AgentFile { definition, path, source, enabled }),
                Err(e) => broken.push((path, e)),
            }
        }
    }
    files.sort_by(|a: &AgentFile, b| a.definition.name().to_lowercase().cmp(&b.definition.name().to_lowercase()).then_with(|| a.path.cmp(&b.path)));
    broken.sort_by(|a, b| a.0.cmp(&b.0));
    (files, broken)
}

/// A problem with one field of an agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldError {
    pub field: &'static str,
    pub message: String,
}

fn name_problem(name: &str) -> Option<String> {
    match name {
        "" => Some("is required".into()),
        _ if name.len() > MAX_NAME_LEN => Some(format!("must be at most {MAX_NAME_LEN} characters")),
        _ if name.starts_with('.') => Some("must not start with '.'".into()),
        _ if !name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')) => Some("may only contain ASCII letters, digits, '-', '_' and '.'".into()),
        _ => None,
    }
}

/// Checks an agent; tool and agent names only against non-empty lists.
pub fn validate(def: &AgentDefinition, known_tools: &[String], known_agents: &[String]) -> Vec<FieldError> {
    let mut errors = Vec::new();
    let mut push = |field: &'static str, message: String| errors.push(FieldError { field, message });
    let name = def.name();
    if let Some(problem) = name_problem(name) {
        push("name", format!("name {problem}"));
    }
    if def.description().trim().is_empty() {
        push("description", "description is required".into());
    }
    for tool in def.tools().unwrap_or_default().iter().filter(|t| !known_tools.is_empty() && !known_tools.contains(t)) {
        push("tools", format!("unknown tool '{tool}'"));
    }
    for spawn in def.spawns().unwrap_or_default() {
        if spawn == name {
            push("spawns", "an agent cannot spawn itself".into());
        } else if !known_agents.is_empty() && !known_agents.contains(&spawn) {
            push("spawns", format!("unknown agent '{spawn}'"));
        }
    }
    if let Some(level) = def.thinking_level().filter(|l| !THINKING_LEVELS.contains(l)) {
        push("thinkingLevel", format!("unknown thinking level '{level}'"));
    }
    if def.model().is_some_and(|m| m.entries().is_empty() || m.entries().iter().any(|m| m.trim().is_empty())) {
        push("model", "model entries must not be empty".into());
    }
    errors
}

/// Whether [`write`] may replace an existing agent file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Overwrite {
    No,
    Yes,
}

fn disabled_twin(path: &Path) -> PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(".disabled");
    PathBuf::from(s)
}

fn refuse_existing(path: &Path) -> Result<()> {
    if path.symlink_metadata().is_ok() {
        return fail(Errc::AlreadyExists, format!("{} already exists", path.display()));
    }
    Ok(())
}

/// Writes `<dir>/<name>.md` atomically; [`Overwrite::No`] refuses an existing file or `.md.disabled` twin.
pub fn write(dir: &Path, def: &AgentDefinition, overwrite: Overwrite) -> Result<PathBuf> {
    if let Some(problem) = name_problem(def.name()) {
        return Err(invalid("name", problem));
    }
    let path = dir.join(format!("{}.md", def.name()));
    if overwrite == Overwrite::No {
        refuse_existing(&path)?;
        refuse_existing(&disabled_twin(&path))?;
    }
    write_atomic(&path, def.to_text().as_bytes(), None).with_context(|| path.display())?;
    Ok(path)
}

/// Renames `.md` ⇄ `.md.disabled`; returns the new path, or `path` when already in that state.
pub fn set_enabled(path: &Path, enabled: bool) -> Result<PathBuf> {
    let name = path.to_string_lossy();
    let target = match name.strip_suffix(".disabled") {
        Some(stripped) if enabled && stripped.ends_with(".md") => PathBuf::from(stripped),
        None if !enabled && name.ends_with(".md") => disabled_twin(path),
        _ => return Ok(path.to_owned()),
    };
    refuse_existing(&target)?;
    std::fs::rename(path, &target).with_context(|| path.display())?;
    Ok(target)
}

pub fn delete(path: &Path) -> Result<()> {
    std::fs::remove_file(path).with_context(|| path.display())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCOUT: &str = "---\nname: code-scout\ndescription: Read-only research specialist.\nmodel: anthropic/claude-haiku-5-5\nthinkingLevel: low\ntools:\n  - read\n  - grep\n---\n\nYou are Code Scout.\n";
    const PLAN: &str = "---\nname: plan\n# why: planning only\ndescription: \"Software architect: plans\"\nmodel:\n  - \"@slow\"\n  - anthropic/claude-opus-5-5\nspawns:\n  - explore\ntools: [read, grep]\noutput:\n  properties:\n    plan:\n      type: string\n---\nNo trailing newline";

    fn strs(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn files_round_trip_and_edits_keep_the_rest() {
        for text in [SCOUT.to_owned(), PLAN.to_owned(), SCOUT.replace('\n', "\r\n"), PLAN.replace('\n', "\r\n")] {
            let mut def = parse(&text).unwrap();
            assert_eq!(def.to_text(), text);
            def.set_thinking_level(Some("high")).unwrap();
            def.set_spawns(None).unwrap();
            let edited = def.to_text();
            let back = parse(&edited).unwrap();
            assert_eq!((back.thinking_level(), back.spawns(), back.body(), back.model(), back.tools()), (Some("high"), None, def.body(), def.model(), def.tools()));
            assert!(!text.contains('\r') || edited.matches('\n').count() == edited.matches("\r\n").count(), "{edited:?}");
        }
        let mut plan = parse(PLAN).unwrap();
        assert_eq!((plan.model(), plan.tools()), (Some(ModelSpec::Chain(strs(&["@slow", "anthropic/claude-opus-5-5"]))), Some(strs(&["read", "grep"]))));
        plan.set_tools(Some(strs(&["read", "bash"]))).unwrap();
        assert!(plan.to_text().contains("# why: planning only") && plan.to_text().contains("output:\n  properties:\n    plan:\n      type: string\n"));
        let new = parse(&AgentDefinition::new("helper", "Does things: well").unwrap().to_text()).unwrap();
        assert_eq!((new.name(), new.description(), new.tools()), ("helper", "Does things: well", None));
        assert!(parse("name: x\n").is_err() && parse("---\nname: x\n").is_err());
    }

    #[test]
    fn validate_names_each_bad_field() {
        let scout = parse(SCOUT).unwrap();
        for (tools, fields) in [(vec![], vec![]), (strs(&["read", "grep"]), vec![]), (strs(&["read"]), vec!["tools"])] {
            assert_eq!(validate(&scout, &tools, &[]).iter().map(|e| e.field).collect::<Vec<_>>(), fields);
        }
        let mut bad = AgentDefinition::new("bad name", "").unwrap();
        bad.set_thinking_level(Some("extreme")).unwrap();
        bad.set_spawns(Some(strs(&["bad name", "ghost"]))).unwrap();
        bad.set_model(Some(ModelSpec::Chain(strs(&["a", ""])))).unwrap();
        let fields: Vec<_> = validate(&bad, &[], &strs(&["other"])).iter().map(|e| e.field).collect();
        assert_eq!(fields, ["name", "description", "spawns", "spawns", "thinkingLevel", "model"]);
        for name in ["", ".hidden", "a/b", "../x", "x".repeat(65).as_str()] {
            assert!(validate(&AgentDefinition::new(name, "d").unwrap(), &[], &[]).iter().any(|e| e.field == "name"), "{name}");
        }
    }

    #[test]
    fn files_on_disk() {
        let tmp = tempfile::tempdir().unwrap();
        let (user, project) = (tmp.path().join("agent/agents"), tmp.path().join("proj"));
        std::fs::create_dir_all(&user).unwrap();
        std::fs::create_dir_all(project.join(".omp/agents")).unwrap();
        for (path, text) in [(user.join("plan.md.disabled"), PLAN), (user.join("broken.md"), "none"), (user.join("notes.txt"), "x"), (project.join(".omp/agents/alpha.md"), "---\nname: alpha\ndescription: d\n---\n")] {
            std::fs::write(path, text).unwrap();
        }
        let path = write(&user, &parse(SCOUT).unwrap(), Overwrite::No).unwrap();
        assert_eq!((path.clone(), std::fs::read_to_string(&path).unwrap()), (user.join("code-scout.md"), SCOUT.to_owned()));
        let (files, broken) = list(&tmp.path().join("agent"), Some(&project));
        let seen: Vec<_> = files.iter().map(|f| (f.definition.name(), f.source, f.enabled)).collect();
        assert_eq!(seen, [("alpha", AgentSource::Project, true), ("code-scout", AgentSource::User, true), ("plan", AgentSource::User, false)]);
        assert!(broken.len() == 1 && broken[0].0.ends_with("broken.md"));
        assert_eq!(list(&tmp.path().join("missing"), None).0.len(), 0);

        assert_eq!(write(&user, &parse(SCOUT).unwrap(), Overwrite::No).unwrap_err().code, Errc::AlreadyExists);
        write(&user, &parse(SCOUT).unwrap(), Overwrite::Yes).unwrap();
        let off = set_enabled(&path, false).unwrap();
        assert!(!path.exists() && off.ends_with("code-scout.md.disabled") && set_enabled(&off, false).unwrap() == off);
        assert_eq!(write(&user, &parse(SCOUT).unwrap(), Overwrite::No).unwrap_err().code, Errc::AlreadyExists);
        assert_eq!(set_enabled(&off, true).unwrap(), path);
        delete(&path).unwrap();
        assert!(!path.exists());
        for name in ["../x", "a/b", ".hidden", ""] {
            assert_eq!(write(&user, &AgentDefinition::new(name, "d").unwrap(), Overwrite::Yes).unwrap_err().code, Errc::InvalidArgument, "{name}");
        }
        assert!(!tmp.path().join("agent/x.md").exists());
    }
}
