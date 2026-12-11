//! Saved agent graphs: the data model (fixed by the contract), TOML loading and load-time checks.

use omgui_contracts_base::delegation::AccessLevel;
use omgui_settings::app::{JAM_MAX_DEPTH, JamSettings};
use omgui_settings::models::selector::{Selector, THINKING_LEVELS};
use serde::{Deserialize, Serialize};

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use toml::{Spanned, de::{DeTable, DeValue}};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ArgReq {
    Required,
    Optional,
}

/// One graph file after parsing. Field names follow the TOML keys.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Graph {
    pub name: String,
    pub description: String,
    /// Where it was loaded from; error messages and the run view show it.
    pub path: PathBuf,
    /// Top-level `args`, or `[interface] args` when the graph has an interface.
    pub args: BTreeMap<String, ArgReq>,
    /// Nodes running at the same time in this run (or instance). `None` = no own limit.
    pub concurrency: Option<u32>,
    pub interface: Option<Interface>,
    pub nodes: Vec<Node>,
    pub edges: Vec<Edge>,
}

/// File extension of a jam folder's graphs: `<name>/<name>.jam`, TOML inside.
pub const JAM_EXT: &str = "jam";

/// Where a saved graph keeps its node positions: `layout.json` in a jam folder, `<name>.layout.json` next to a `.toml`.
pub fn layout_path(config: &Path) -> PathBuf {
    if config.extension().is_some_and(|ext| ext == JAM_EXT) {
        config.with_file_name("layout.json")
    } else {
        config.with_extension("layout.json")
    }
}

/// Set (or, when blank, remove) a node's `description` in a saved graph, keeping the rest of the file as written.
pub fn set_description(config: &Path, node: &str, text: &str) -> Result<(), String> {
    let at = |error: &dyn std::fmt::Display| format!("{}: {error}", config.display());
    let source = std::fs::read_to_string(config).map_err(|e| at(&e))?;
    let mut doc: toml_edit::DocumentMut = source.parse().map_err(|e| at(&e))?;
    let tables = doc.get_mut("node").and_then(toml_edit::Item::as_array_of_tables_mut).ok_or_else(|| at(&"no [[node]] tables"))?;
    let table = tables.iter_mut().find(|table| table.get("id").and_then(toml_edit::Item::as_str) == Some(node))
        .ok_or_else(|| at(&format!("no node {node:?}")))?;
    let text = text.trim();
    if text.is_empty() {
        table.remove("description");
    } else {
        table.insert("description", toml_edit::value(text));
    }
    std::fs::write(config, doc.to_string()).map_err(|e| at(&e))
}

impl Graph {
    /// The jam folder this graph was loaded from, for its scripts, agents and sibling graphs.
    pub fn folder(&self) -> Option<&Path> {
        folder_at(&self.path)
    }
}

fn folder_at(path: &Path) -> Option<&Path> {
    path.parent().filter(|_| path.extension().is_some_and(|ext| ext == JAM_EXT))
}

/// A definition local to the owning graph's bundle, before project/user fallback.
pub fn bundled_agent(folder: &Path, name: &str) -> Option<omgui_settings::models::agents::AgentDefinition> {
    if !valid_name(name) { return None; }
    let text = std::fs::read_to_string(folder.join("agents").join(format!("{name}.md"))).ok()?;
    omgui_settings::models::agents::parse(&text).ok()
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Interface {
    pub args: BTreeMap<String, ArgReq>,
    /// Output ports: the outcomes a run of this graph can finish with.
    pub outcomes: Vec<String>,
    /// Description of the optional output item list.
    pub items: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Node {
    pub id: String,
    pub kind: NodeKind,
    /// Outcomes this node may report through `jam_done` (agent) or finish with (graph instance).
    pub outcomes: Vec<String>,
    /// `"<node>.items"`: start one worker (or instance) per item of that node's items.
    pub for_each: Option<String>,
    /// Wait until every listed node has finished.
    pub after: Vec<String>,
    /// Agent node: the private channel its workers share. Graph node: the channel the child's `#main` maps to.
    pub channel: Option<String>,
    /// What the node is for, written by whoever designs the graph; shown when the node is selected.
    #[serde(default)]
    pub description: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum NodeKind {
    Agent(AgentNode),
    Program(ProgramNode),
    /// `graph = "name"`: an instance of another graph; `args` values are templates.
    Graph { graph: String, args: BTreeMap<String, String> },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Execution {
    #[default]
    Auto,
    Native,
    Session,
}

impl Execution {
    // The graph parser defaults new source to Auto. Serde reads the graph snapshot in a run record.
    pub(crate) fn legacy() -> Self { Self::Session }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AgentNode {
    /// Agent definition name from `.omp/agents` (project) or the user agent dir. `None` = no definition.
    pub agent: Option<String>,
    /// Prompt template: `{{args.x}}`, `{{item}}`, `{{<node>.summary}}`, `{{<node>.items}}`.
    pub prompt: String,
    /// Only "omp" is accepted today (delegation targets); `None` = omp.
    pub harness: Option<String>,
    /// Auto chooses native execution only when it can honor this node's requirements.
    #[serde(default = "Execution::legacy")]
    pub execution: Execution,
    /// The worker must not depend on the lifetime of the lead's process.
    #[serde(default)]
    pub independent: bool,
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
    /// "read-only" (default), "ask", "edits", or "full", capped at launch by the board and lead.
    pub access: Option<String>,
    /// "shared" (default) or "worktree".
    pub isolation: Option<String>,
    /// Existing checkout of the lead's repository to start in; a template, relative to the lead's directory.
    #[serde(default)]
    pub cwd: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProgramNode {
    pub argv: Option<Vec<String>>,
    pub shell: Option<String>,
    pub exit: BTreeMap<String, String>,
    pub timeout_ms: Option<u64>,
}

/// Literal commands newly added or changed in this graph, in declaration order.
pub fn changed_literal_programs<'a>(old: Option<&'a Graph>, new: &'a Graph) -> impl Iterator<Item = &'a ProgramNode> {
    new.nodes.iter().filter_map(move |node| {
        let NodeKind::Program(program) = &node.kind else { return None };
        if program.argv.as_ref().is_some_and(|args| args.iter().any(|arg| arg.contains("{{"))) { return None; }
        let previous = old.and_then(|graph| graph.nodes.iter().find(|old| old.id == node.id));
        if let Some(Node { kind: NodeKind::Program(previous), .. }) = previous
            && program.argv == previous.argv && program.shell == previous.shell
        {
            return None;
        }
        Some(program)
    })
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Edge {
    pub from: String,
    pub on: String,
    pub to: String,
    /// Required on an edge that closes a loop: the most times `to` may be entered through it.
    pub max_visits: Option<u32>,
}

/// A graph and every graph it instantiates, checked together. New loads use resolved file paths as keys.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Loaded {
    pub root: PathBuf,
    pub graphs: BTreeMap<PathBuf, Graph>,
    /// Resolved targets by caller key and instance node id. Older records used declared names as keys.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) targets: BTreeMap<PathBuf, BTreeMap<String, PathBuf>>,
    /// Bound top-level args (required ones checked present).
    pub args: BTreeMap<String, String>,
}

impl Loaded {
    pub fn graph(&self, key: &Path) -> &Graph { &self.graphs[key] }
    pub fn top(&self) -> &Graph { self.graph(&self.root) }

    pub(crate) fn instance_key<'a>(&'a self, caller: &Path, node: &'a Node) -> Option<&'a Path> {
        let NodeKind::Graph { graph, .. } = &node.kind else { return None };
        match self.targets.get(caller) {
            Some(targets) => targets.get(&node.id).map(PathBuf::as_path),
            None => Some(Path::new(graph)),
        }
    }

    pub(crate) fn retain_graph(&mut self, previous: &Self, key: &Path) {
        if self.graphs.contains_key(key) { return; }
        // An older record may have dropped the definition of a closed scope during an edit.
        let Some(graph) = previous.graphs.get(key) else { return };
        for node in &graph.nodes {
            if let Some(target) = previous.instance_key(key, node) {
                self.retain_graph(previous, target);
            }
        }
        if let Some(targets) = previous.targets.get(key) {
            self.targets.insert(key.to_owned(), targets.clone());
        }
        self.graphs.insert(key.to_owned(), graph.clone());
    }
}

/// A load or check failure, pointing at the file and line it came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoadError {
    pub file: PathBuf,
    /// 1-based; 0 when the problem has no location (e.g. a missing file).
    pub line: usize,
    pub message: String,
    pub node: Option<String>,
    pub edge: Option<(String, String, String)>,
}

impl LoadError {
    fn at_node(mut self, id: &str) -> Self {
        self.node = Some(id.into());
        self
    }

    fn at_edge(mut self, from: &str, on: &str, to: &str) -> Self {
        self.edge = Some((from.into(), on.into(), to.into()));
        self
    }
}

impl std::fmt::Display for LoadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.line {
            0 => write!(f, "{}: {}", self.file.display(), self.message),
            line => write!(f, "{}:{line}: {}", self.file.display(), self.message),
        }
    }
}

/// Where graphs and agent definitions are looked up.
#[derive(Clone, Debug)]
pub struct Roots {
    /// The project graph directory, searched first.
    pub project: Option<PathBuf>,
    /// Additional graph directories, searched in order after the project.
    pub extra: Vec<PathBuf>,
    /// `<data>/jams`, searched last.
    pub global: PathBuf,
    /// Names of the agent definitions that exist (enabled `.md` files), for the unknown-agent check.
    pub agents: Vec<String>,
    /// Known omp role names; `None` skips the unknown-role check.
    pub roles: Option<Vec<String>>,
    /// Deepest permitted graph instance, with the top-level graph at depth 1.
    pub max_depth: usize,
}

impl Default for Roots {
    fn default() -> Self {
        Self {
            project: None,
            extra: Vec::new(),
            global: PathBuf::new(),
            agents: Vec::new(),
            roles: None,
            max_depth: JamSettings::DEFAULT_MAX_DEPTH,
        }
    }
}

impl Roots {
    fn search_dirs(&self) -> impl Iterator<Item = (&PathBuf, bool)> {
        self.project.iter().map(|dir| (dir, false))
            .chain(self.extra.iter().chain([&self.global]).map(|dir| (dir, true)))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigInfo {
    pub name: String,
    pub description: String,
    pub path: PathBuf,
    pub global: bool,
}

pub fn list_configs(roots: &Roots) -> Vec<ConfigInfo> {
    let mut configs = BTreeMap::new();
    for (dir, global) in roots.search_dirs() {
        let Ok(entries) = std::fs::read_dir(dir) else { continue };
        let mut found: Vec<_> = entries.flatten().filter_map(|entry| {
            let path = entry.path();
            let name = if path.is_dir() { path.file_name() } else if path.extension().is_some_and(|ext| ext == "toml") { path.file_stem() } else { None };
            let name = name.and_then(|name| name.to_str()).filter(|name| valid_name(name))?.to_owned();
            let file = if path.is_dir() { folder_file(dir, &name) } else { path };
            file.is_file().then_some((name, file))
        }).collect();
        // A folder wins over a `.toml` of the same name, as in `find`.
        found.sort_by_key(|(name, file)| (name.clone(), file.extension().is_none_or(|ext| ext != JAM_EXT)));
        for (name, path) in found {
            configs.entry(name.clone()).or_insert_with(|| {
                let description = std::fs::read_to_string(&path).ok().and_then(|text| {
                    let doc = DeTable::parse(&text).ok()?;
                    doc.get_ref().get("description")?.get_ref().as_str().map(str::to_owned)
                }).unwrap_or_default();
                ConfigInfo { name, description, path, global }
            });
        }
    }
    configs.into_values().collect()
}

/// Find a graph by name in search order: `<dir>/<name>/<name>.jam`, then `<dir>/<name>.toml`.
pub fn find(name: &str, roots: &Roots) -> Option<PathBuf> {
    find_with_source(name, roots, None)
}

fn find_with_source(name: &str, roots: &Roots, source: Option<&Path>) -> Option<PathBuf> {
    if !valid_name(name) { return None; }
    roots.search_dirs().flat_map(|(dir, _)| [folder_file(dir, name), dir.join(format!("{name}.toml"))])
        .find(|path| source == Some(path.as_path()) || path.is_file())
}

fn folder_file(dir: &Path, name: &str) -> PathBuf { dir.join(name).join(format!("{name}.{JAM_EXT}")) }

pub fn valid_name(name: &str) -> bool {
    !name.is_empty() && !matches!(name, "." | "..") && !name.contains(['/', '\\', ':', '\0'])
}

/// Parse a graph and check references that can be resolved within this file.
pub fn parse(path: &Path, text: &str) -> Result<Graph, Vec<LoadError>> {
    let mut errors = Vec::new();
    let parsed = parse_file(path, text, None, &mut errors).map_err(|error| vec![error])?;
    if errors.is_empty() { Ok(parsed.graph) } else { Err(errors) }
}

/// Load a graph and resolve its referenced graphs and agent names.
pub fn load(name: &str, roots: &Roots, args: BTreeMap<String, String>) -> Result<Loaded, Vec<LoadError>> {
    let file = find(name, roots).ok_or_else(|| {
        let path = if valid_name(name) { roots.global.join(format!("{name}.toml")) } else { roots.global.clone() };
        vec![load_error(&path, 0, format!("unknown graph {name:?}"))]
    })?;
    let key = omgui_util::fs::canonicalize(&file).map_err(|error| vec![load_error(&file, 0, error.to_string())])?;
    let mut loader = Loader { roots, files: HashMap::new(), errors: Vec::new() };
    let Some(root) = loader.read(&key) else { return Err(loader.errors) };
    loader.finish(key, root, Some(args))
}

const SESSION_GRAPH_PATH: &str = "session graph";

/// Load a session's TOML source, resolving child graphs through the normal search path.
pub fn load_source(text: &str, roots: &Roots, args: BTreeMap<String, String>) -> Result<Loaded, Vec<LoadError>> {
    load_source_at(text, Path::new(SESSION_GRAPH_PATH), roots, args)
}

/// [`load_source`] for an edit of a graph loaded from `path`, so a jam folder keeps its scripts, agents and siblings.
pub fn load_source_at(text: &str, path: &Path, roots: &Roots, args: BTreeMap<String, String>) -> Result<Loaded, Vec<LoadError>> {
    load_source_with(text, path, roots, Some(args))
}

/// Validate an editable graph at its intended location, without requiring runtime argument values.
pub fn check_source_at(text: &str, path: &Path, roots: &Roots) -> Result<(), Vec<LoadError>> {
    load_source_with(text, path, roots, None).map(drop)
}

fn load_source_with(
    text: &str, path: &Path, roots: &Roots, args: Option<BTreeMap<String, String>>,
) -> Result<Loaded, Vec<LoadError>> {
    // The saved source, not whatever now occupies its path, owns the graph.
    let key = path.parent().zip(path.file_name())
        .and_then(|(dir, name)| omgui_util::fs::canonicalize(dir).ok().map(|dir| dir.join(name)))
        .unwrap_or_else(|| path.to_owned());
    let mut loader = Loader { roots, files: HashMap::new(), errors: Vec::new() };
    let root = parse_file(&key, text, roots.roles.as_deref(), &mut loader.errors).map_err(|error| vec![error])?;
    loader.finish(key, root, args)
}

/// Serialize the file format, not the run-record representation of the model.
pub fn to_toml(graph: &Graph) -> String {
    #[derive(Serialize)]
    struct File<'a> {
        name: &'a str,
        description: &'a str,
        concurrency: Option<u32>,
        args: Option<&'a BTreeMap<String, ArgReq>>,
        interface: Option<&'a Interface>,
        node: Vec<Row<'a>>,
        edge: &'a [Edge],
    }
    #[derive(Serialize)]
    struct Row<'a> {
        id: &'a str,
        outcomes: Option<&'a [String]>,
        for_each: Option<&'a str>,
        after: &'a [String],
        channel: Option<&'a str>,
        description: Option<&'a str>,
        #[serde(flatten)]
        kind: Kind<'a>,
    }
    #[derive(Serialize)]
    #[serde(untagged)]
    enum Kind<'a> {
        Agent(&'a AgentNode),
        Graph { graph: &'a str, args: &'a BTreeMap<String, String> },
        Program { run: Command<'a>, exit: &'a BTreeMap<String, String>, timeout_ms: Option<u64> },
    }
    #[derive(Serialize)]
    #[serde(untagged)]
    enum Command<'a> {
        Argv(&'a [String]),
        Shell(&'a str),
    }
    let node = graph.nodes.iter().map(|node| Row {
        id: &node.id, outcomes: (!node.outcomes.is_empty()).then_some(&node.outcomes),
        for_each: node.for_each.as_deref(), after: &node.after, channel: node.channel.as_deref(),
        description: node.description.as_deref(),
        kind: match &node.kind {
            NodeKind::Agent(agent) => Kind::Agent(agent),
            NodeKind::Graph { graph, args } => Kind::Graph { graph, args },
            NodeKind::Program(program) => Kind::Program {
                run: match (&program.argv, &program.shell) {
                    (Some(argv), None) => Command::Argv(argv),
                    (None, Some(shell)) => Command::Shell(shell),
                    _ => unreachable!("a program must specify either argv or shell"),
                },
                exit: &program.exit, timeout_ms: program.timeout_ms,
            },
        },
    }).collect();
    toml::to_string_pretty(&File {
        name: &graph.name, description: &graph.description, concurrency: graph.concurrency,
        args: graph.interface.is_none().then_some(&graph.args), interface: graph.interface.as_ref(),
        node, edge: &graph.edges,
    }).expect("graph consists of TOML-serializable fields")
}

/// Place nodes by longest forward path, preserving declaration order within each layer.
pub fn layout(graph: &Graph) -> BTreeMap<String, (f32, f32)> {
    let ids: HashMap<_, _> = graph.nodes.iter().enumerate().map(|(i, n)| (n.id.as_str(), i)).collect();
    let mut links = vec![Vec::new(); graph.nodes.len()];
    let mut incoming = vec![0; links.len()];
    let mut add = |links: &mut [Vec<usize>], from: usize, to: usize| {
        links[from].push(to);
        incoming[to] += 1;
    };
    for (to, node) in graph.nodes.iter().enumerate() {
        for from in node.after.iter().filter_map(|id| ids.get(id.as_str())) {
            add(&mut links, *from, to);
        }
    }
    let edges = graph.edges.iter().filter_map(|edge| Some((*ids.get(edge.from.as_str())?, *ids.get(edge.to.as_str())?, edge.max_visits.is_some())));
    for (from, to, _) in edges.clone().filter(|&(_, _, bounded)| !bounded) {
        add(&mut links, from, to);
    }
    // Only bounded edges can close a cycle in a checked graph. Keep bounded forward edges.
    let mut seen = vec![false; links.len()];
    let mut stack = Vec::new();
    for (from, to, _) in edges.filter(|&(_, _, bounded)| bounded) {
        seen.fill(false);
        stack.push(to);
        while let Some(node) = stack.pop() {
            if node == from { seen[from] = true; break }
            if !std::mem::replace(&mut seen[node], true) { stack.extend(&links[node]); }
        }
        let cycle = seen[from];
        stack.clear();
        if !cycle { add(&mut links, from, to); }
    }
    let mut ranks = vec![0; links.len()];
    let mut next: Vec<_> = (0..links.len()).filter(|&i| incoming[i] == 0).collect();
    while let Some(from) = next.pop() {
        for &to in &links[from] {
            ranks[to] = ranks[to].max(ranks[from] + 1);
            incoming[to] -= 1;
            if incoming[to] == 0 { next.push(to); }
        }
    }
    let mut rows = vec![0; links.len()];
    graph.nodes.iter().zip(ranks).map(|(node, rank)| {
        let row = rows[rank];
        rows[rank] += 1;
        (node.id.clone(), (rank as f32, row as f32))
    }).collect()
}

/// Parse a `jammin <graph> key=value…` command with single- or double-quoted words.
pub fn parse_invocation(text: &str) -> Option<(String, BTreeMap<String, String>)> {
    let text = text.trim_start().strip_prefix("jammin")?;
    if !text.starts_with(char::is_whitespace) { return None; }
    let mut chars = text.chars();
    let graph = word(&mut chars).ok()??;
    if graph.is_empty() { return None; }
    let mut args = BTreeMap::new();
    while let Some(mut argument) = word(&mut chars).ok()? {
        let eq = argument.find('=')?;
        if eq == 0 { return None; }
        let value = argument[eq + 1..].to_owned();
        argument.truncate(eq);
        args.insert(argument, value);
    }
    Some((graph, args))
}

fn word(chars: &mut std::str::Chars<'_>) -> Result<Option<String>, ()> {
    let Some(mut ch) = chars.find(|ch| !ch.is_whitespace()) else { return Ok(None) };
    let mut quote = None;
    let mut word = String::new();
    loop {
        match quote {
            Some(q) if ch == q => quote = None,
            None if matches!(ch, '\'' | '"') => quote = Some(ch),
            None if ch.is_whitespace() => break,
            None if ch == '\\' => word.push(chars.next().ok_or(())?),
            Some('"') if ch == '\\' => {
                let next = chars.next().ok_or(())?;
                if !matches!(next, '"' | '\\') { word.push(ch); }
                word.push(next);
            }
            _ => word.push(ch),
        }
        match chars.next() {
            Some(next) => ch = next,
            None => break,
        }
    }
    if quote.is_some() { Err(()) } else { Ok(Some(word)) }
}

fn load_error(path: &Path, line: usize, message: impl Into<String>) -> LoadError {
    LoadError { file: path.to_owned(), line, message: message.into(), node: None, edge: None }
}

struct Source<'a> {
    path: &'a Path,
    newlines: Vec<usize>,
}

impl Source<'_> {
    fn line(&self, offset: usize) -> usize { self.newlines.partition_point(|&nl| nl < offset) + 1 }

    fn error(&self, offset: usize, message: impl Into<String>) -> LoadError {
        load_error(self.path, self.line(offset), message)
    }
}

#[derive(Clone, Copy)]
struct Table<'a, 'text> {
    source: &'a Source<'text>,
    body: &'a DeTable<'text>,
    offset: usize,
}

impl<'a, 'text> Table<'a, 'text> {
    fn new(source: &'a Source<'text>, value: &'a Spanned<DeValue<'text>>) -> Result<Self, LoadError> {
        let offset = value.span().start;
        let body = value.get_ref().as_table().ok_or_else(|| source.error(offset, "expected a table"))?;
        Ok(Self { source, body, offset })
    }

    fn key_offset(self, key: &str) -> Option<usize> {
        self.body.get_key_value(key).map(|(key, _)| key.span().start)
    }

    fn offset(self, key: &str) -> usize { self.key_offset(key).unwrap_or(self.offset) }

    fn error(self, key: &str, message: impl Into<String>) -> LoadError {
        self.source.error(self.offset(key), message)
    }

    fn read<T: ReadField>(self, key: &str) -> Result<Option<T>, LoadError> {
        self.body.get(key).map(|value| T::read_field(value.get_ref())
            .map_err(|expected| self.error(key, format!("{key}: expected {expected}")))).transpose()
    }

    fn require<T: ReadField>(self, key: &str) -> Result<T, LoadError> {
        self.read(key)?.ok_or_else(|| self.error(key, format!("missing {key:?}")))
    }

    fn rows(self, key: &str) -> Result<Vec<Self>, LoadError> {
        let Some(value) = self.body.get(key) else { return Ok(Vec::new()) };
        let rows = value.get_ref().as_array().ok_or_else(|| self.error(key, format!("{key}: expected an array of tables")))?;
        rows.iter().map(|row| Self::new(self.source, row)).collect()
    }
}

trait ReadField: Sized {
    fn read_field(value: &DeValue<'_>) -> Result<Self, &'static str>;
}

impl ReadField for String {
    fn read_field(value: &DeValue<'_>) -> Result<Self, &'static str> {
        value.as_str().map(str::to_owned).ok_or("a string")
    }
}

impl ReadField for u32 {
    fn read_field(value: &DeValue<'_>) -> Result<Self, &'static str> {
        value.as_integer().and_then(|n| i64::from_str_radix(n.as_str(), n.radix()).ok())
            .and_then(|n| u32::try_from(n).ok()).ok_or("an unsigned 32-bit integer")
    }
}

impl ReadField for u64 {
    fn read_field(value: &DeValue<'_>) -> Result<Self, &'static str> {
        value.as_integer().and_then(|n| i64::from_str_radix(n.as_str(), n.radix()).ok())
            .and_then(|n| u64::try_from(n).ok()).ok_or("a nonnegative integer")
    }
}

impl ReadField for ArgReq {
    fn read_field(value: &DeValue<'_>) -> Result<Self, &'static str> {
        match value.as_str() {
            Some("required") => Ok(Self::Required),
            Some("optional") => Ok(Self::Optional),
            _ => Err("\"required\" or \"optional\""),
        }
    }
}

impl ReadField for Execution {
    fn read_field(value: &DeValue<'_>) -> Result<Self, &'static str> {
        match value.as_str() {
            Some("auto") => Ok(Self::Auto),
            Some("native") => Ok(Self::Native),
            Some("session") => Ok(Self::Session),
            _ => Err("\"auto\", \"native\", or \"session\""),
        }
    }
}

impl ReadField for bool {
    fn read_field(value: &DeValue<'_>) -> Result<Self, &'static str> {
        value.as_bool().ok_or("a boolean")
    }
}

impl<T: ReadField> ReadField for Vec<T> {
    fn read_field(value: &DeValue<'_>) -> Result<Self, &'static str> {
        value.as_array().ok_or("an array")?.iter().map(|value| T::read_field(value.get_ref())).collect()
    }
}

impl<T: ReadField> ReadField for BTreeMap<String, T> {
    fn read_field(value: &DeValue<'_>) -> Result<Self, &'static str> {
        value.as_table().ok_or("a table")?.iter().map(|(key, value)| {
            Ok((key.get_ref().to_string(), T::read_field(value.get_ref())?))
        }).collect()
    }
}

struct Parsed {
    graph: Graph,
    targets: BTreeMap<String, PathBuf>,
    args: usize,
    nodes: Vec<NodeSite>,
    edges: Vec<usize>,
    deepest: usize,
}

struct NodeSite {
    target: usize,
    args: usize,
    outcomes: Option<usize>,
}

fn parse_file(path: &Path, text: &str, roles: Option<&[String]>, errors: &mut Vec<LoadError>) -> Result<Parsed, LoadError> {
    let source = Source { path, newlines: text.match_indices('\n').map(|(pos, _)| pos).collect() };
    let doc = DeTable::parse(text).map_err(|err| source.error(err.span().map_or(0, |span| span.start), err.message()))?;
    let top = Table { source: &source, body: doc.get_ref(), offset: doc.span().start };
    let interface = top.body.get("interface").map(|value| Table::new(&source, value)).transpose()?;
    let node_tables = top.rows("node")?;
    let edge_tables = top.rows("edge")?;
    let mut args: BTreeMap<String, ArgReq> = top.read("args")?.unwrap_or_default();
    let interface_model = interface.map(|table| -> Result<_, LoadError> {
        args = table.read("args")?.unwrap_or_default();
        Ok(Interface { args: args.clone(), outcomes: table.read("outcomes")?.unwrap_or_default(), items: table.read("items")? })
    }).transpose()?;
    let graph = Graph {
        name: top.read("name")?.unwrap_or_else(|| path.file_stem().unwrap_or_default().to_string_lossy().into_owned()),
        description: top.read("description")?.unwrap_or_default(),
        path: path.to_owned(),
        args,
        concurrency: top.read("concurrency")?,
        interface: interface_model,
        nodes: node_tables.iter().map(|&table| {
            let id: String = table.require("id")?;
            let before = errors.len();
            let node = parse_node(table, &id, roles, errors);
            for error in &mut errors[before..] { error.node = Some(id.clone()); }
            node.map_err(|error| error.at_node(&id))
        }).collect::<Result<_, _>>()?,
        edges: edge_tables.iter().map(|table| {
            let from: String = table.require("from")?;
            let on: String = table.require("on")?;
            let to: String = table.require("to")?;
            let max_visits = table.read("max_visits").map_err(|error| error.at_edge(&from, &on, &to))?;
            Ok(Edge { from, on, to, max_visits })
        }).collect::<Result<_, LoadError>>()?,
    };
    validate(&graph, &node_tables, &edge_tables, errors);
    Ok(Parsed {
        graph, targets: BTreeMap::new(), deepest: 0,
        args: source.line(interface.unwrap_or(top).offset("args")),
        nodes: node_tables.iter().map(|table| NodeSite {
            target: source.line(table.key_offset("graph").unwrap_or_else(|| table.offset("agent"))),
            args: source.line(table.offset("args")),
            outcomes: table.key_offset("outcomes").map(|offset| source.line(offset)),
        }).collect(),
        edges: edge_tables.iter().map(|table| source.line(table.offset("on"))).collect(),
    })
}

fn parse_node(table: Table<'_, '_>, id: &str, roles: Option<&[String]>, errors: &mut Vec<LoadError>) -> Result<Node, LoadError> {
    let outcomes: Vec<String> = table.read("outcomes")?.unwrap_or_default();
    let kind = match table.body.get("run") {
        Some(command) => parse_program(table, command, &outcomes, errors)?,
        None => {
            for key in ["exit", "timeout_ms"] {
                if table.key_offset(key).is_some() { errors.push(table.error(key, format!("{key} requires run"))); }
            }
            parse_non_program(table, roles, errors)?
        }
    };
    Ok(Node { id: id.into(), kind, outcomes, for_each: table.read("for_each")?,
        after: table.read("after")?.unwrap_or_default(), channel: table.read("channel")?,
        description: table.read::<String>("description")?.filter(|text| !text.trim().is_empty()) })
}

fn parse_program(table: Table<'_, '_>, command: &Spanned<DeValue<'_>>, outcomes: &[String], errors: &mut Vec<LoadError>) -> Result<NodeKind, LoadError> {
    for key in ["agent", "prompt", "graph", "args", "harness", "model", "access", "isolation", "cwd", "execution", "independent"] {
        if table.key_offset(key).is_some() { errors.push(table.error(key, format!("{key} cannot be used with run"))); }
    }
    let (argv, shell) = if let Some(shell) = command.get_ref().as_str() {
        if shell.trim().is_empty() { errors.push(table.error("run", "shell command must not be empty")); }
        if shell.contains("{{") { errors.push(table.error("run", "shell commands cannot use templates; use JAM_* environment variables or argv")); }
        (None, Some(shell.to_owned()))
    } else {
        let argv = Vec::<String>::read_field(command.get_ref()).map_err(|_| table.error("run", "run must be a shell string or an array of strings"))?;
        if argv.first().is_none_or(|program| program.trim().is_empty()) {
            errors.push(table.error("run", "argv must start with a non-empty program"));
        }
        (Some(argv), None)
    };
    let exit: BTreeMap<String, String> = table.read("exit")?.unwrap_or_default();
    if let Some(entries) = table.body.get("exit").and_then(|v| v.get_ref().as_table()) {
        for (key, _) in entries {
            let code = key.get_ref().as_ref();
            let outcome = &exit[code];
            if code != "*" && code.parse::<i32>().is_err() {
                errors.push(table.source.error(key.span().start, format!("invalid exit code {code:?}; use an integer or \"*\"")));
            }
            if !outcomes.contains(outcome) {
                errors.push(table.source.error(key.span().start, format!("unknown outcome {outcome:?} in exit mapping")));
            }
        }
    }
    Ok(NodeKind::Program(ProgramNode { argv, shell, exit, timeout_ms: table.read("timeout_ms")? }))
}

fn parse_non_program(table: Table<'_, '_>, roles: Option<&[String]>, errors: &mut Vec<LoadError>) -> Result<NodeKind, LoadError> {
    let harness = table.read::<String>("harness")?;
    let access = table.read::<String>("access")?;
    let isolation = table.read::<String>("isolation")?;
    for (key, value, allowed) in [
        ("harness", harness.as_deref(), &["omp"][..]),
        ("access", access.as_deref(), &AccessLevel::ALL.map(AccessLevel::as_str)),
        ("isolation", isolation.as_deref(), &["shared", "worktree"][..]),
    ] {
        if let Some(value) = value.filter(|value| !allowed.contains(value)) {
            errors.push(table.error(key, format!("unsupported {key} {value:?}; use {}", allowed.join(" or "))));
        }
    }
    let cwd = table.read::<String>("cwd")?;
    if cwd.as_deref().is_some_and(|cwd| cwd.trim().is_empty()) { errors.push(table.error("cwd", "cwd must not be empty")); }
    if cwd.is_some() && isolation.as_deref() == Some("worktree") {
        errors.push(table.error("cwd", "cwd cannot be used with isolation = \"worktree\""));
    }
    Ok(match (table.read("prompt")?, table.read::<String>("graph")?) {
        (Some(prompt), None) => {
            let model = table.read::<String>("model")?;
            if let Some(model) = &model {
                match Selector::parse_launch(model) {
                    Err(error) => errors.push(table.error("model", format!("invalid model selector {model:?}: {error}"))),
                    Ok(Selector::Role { role, .. }) => {
                        if let Some(roles) = roles && !roles.contains(&role) {
                            errors.push(table.error("model", format!("unknown model role @{role}; available roles: {}", roles.join(", "))));
                        }
                    }
                    Ok(_) => {}
                }
            }
            let effort = table.read::<String>("effort")?;
            if let Some(effort) = effort.as_deref().filter(|effort| *effort == "inherit" || !THINKING_LEVELS.contains(effort)) {
                errors.push(table.error("effort", format!("unknown effort {effort:?}")));
            }
            let execution = table.read("execution")?.unwrap_or_default();
            let independent = table.read("independent")?.unwrap_or_default();
            NodeKind::Agent(AgentNode { agent: table.read("agent")?, prompt, harness, execution, independent, model, effort, access, isolation, cwd })
        }
        (None, Some(graph)) => {
            if !valid_name(&graph) { return Err(table.error("graph", format!("invalid graph name {graph:?}"))); }
            if cwd.is_some() { errors.push(table.error("cwd", "cwd cannot be used with graph; set it on the child graph's agent nodes")); }
            for key in ["execution", "independent"] {
                if table.key_offset(key).is_some() {
                    errors.push(table.error(key, format!("{key} cannot be used with graph; set it on the child graph's agent nodes")));
                }
            }
            NodeKind::Graph { graph, args: table.read("args")?.unwrap_or_default() }
        }
        _ => return Err(table.source.error(table.offset, "a node must specify exactly one of prompt or graph (or run for a program)")),
    })
}

#[derive(Clone, Copy)]
struct Link {
    to: usize,
    offset: usize,
    edge: Option<usize>,
}

fn validate(graph: &Graph, nodes: &[Table<'_, '_>], edges: &[Table<'_, '_>], errors: &mut Vec<LoadError>) {
    let mut ids = HashMap::with_capacity(nodes.len());
    for (i, node) in graph.nodes.iter().enumerate() {
        if ids.insert(node.id.as_str(), i).is_some() {
            errors.push(nodes[i].error("id", format!("duplicate node id {:?}", node.id)).at_node(&node.id));
        }
    }

    let mut links = vec![Vec::new(); nodes.len()];
    for (i, (node, &table)) in graph.nodes.iter().zip(nodes).enumerate() {
        for (key, from) in node.after.iter().map(|id| ("after", id.as_str())).chain(
            node.for_each.as_deref().and_then(|value| value.strip_suffix(".items")).map(|id| ("for_each", id)),
        ) {
            if let Some(&from) = ids.get(from) {
                links[from].push(Link { to: i, offset: table.offset(key), edge: None });
            } else {
                errors.push(table.error(key, format!("unknown node {from:?} in {key}")).at_node(&node.id));
            }
        }
        if node.for_each.as_deref().is_some_and(|value| !value.ends_with(".items")) {
            errors.push(table.error("for_each", "for_each must reference <node>.items").at_node(&node.id));
        }
        match &node.kind {
            NodeKind::Agent(agent) => {
                check_template(&agent.prompt, table.offset("prompt"), table.source, graph, node, &ids, errors);
                if let Some(cwd) = &agent.cwd { check_template(cwd, table.offset("cwd"), table.source, graph, node, &ids, errors); }
            }
            NodeKind::Program(ProgramNode { argv: Some(argv), .. }) => {
                let entries = table.body["run"].get_ref().as_array().unwrap();
                for (arg, entry) in argv.iter().zip(entries) {
                    check_template(arg, entry.span().start, table.source, graph, node, &ids, errors);
                }
            }
            NodeKind::Program(_) => {}
            NodeKind::Graph { args, .. } => {
                if let Some(args_table) = table.body.get("args").and_then(|v| v.get_ref().as_table()) {
                    for (key, _) in args_table {
                        check_template(&args[key.get_ref().as_ref()], key.span().start, table.source, graph, node, &ids, errors);
                    }
                }
            }
        }
    }
    for (index, (edge, &table)) in graph.edges.iter().zip(edges).enumerate() {
        let from = ids.get(edge.from.as_str()).copied();
        let to = ids.get(edge.to.as_str()).copied();
        for (id, key, index) in [(&edge.from, "from", from), (&edge.to, "to", to)] {
            if index.is_none() {
                errors.push(table.error(key, format!("unknown node {id:?} in edge {key}")).at_edge(&edge.from, &edge.on, &edge.to));
            }
        }
        if let Some(from) = from {
            let node = &graph.nodes[from];
            if (!matches!(node.kind, NodeKind::Graph { .. }) || nodes[from].key_offset("outcomes").is_some())
                && !node.outcomes.contains(&edge.on)
                && !(matches!(node.kind, NodeKind::Program(_)) && matches!(edge.on.as_str(), "failed" | "denied"))
            {
                errors.push(table.error("on", format!("unknown outcome {:?} on node {:?}", edge.on, edge.from))
                    .at_edge(&edge.from, &edge.on, &edge.to));
            }
            if let Some(to) = to.filter(|_| edge.max_visits.is_none()) {
                links[from].push(Link { to, offset: table.offset, edge: Some(index) });
            }
        }
    }
    if let Some(table) = nodes.first() { check_cycles(graph, &links, table.source, errors); }
}

fn check_template(
    mut text: &str, offset: usize, source: &Source<'_>, graph: &Graph, node: &Node,
    ids: &HashMap<&str, usize>, errors: &mut Vec<LoadError>,
) {
    while let Some((expression, rest)) = text.split_once("{{").and_then(|(_, tail)| tail.split_once("}}")) {
        text = rest;
        let expression = expression.trim();
        let message = if expression == "item" && node.for_each.is_none() {
            "template {{item}} requires for_each".to_owned()
        } else if let Some(arg) = expression.strip_prefix("args.") {
            if graph.args.contains_key(arg) { continue; }
            format!("unknown argument {arg:?} in template")
        } else if let Some((id, "summary" | "items")) = expression.rsplit_once('.') {
            if ids.contains_key(id) { continue; }
            format!("unknown node {id:?} in template")
        } else {
            continue;
        };
        errors.push(source.error(offset, message).at_node(&node.id));
    }
}

fn check_cycles(graph: &Graph, links: &[Vec<Link>], source: &Source<'_>, errors: &mut Vec<LoadError>) {
    // Removing bounded edges must leave a DAG, including implicit prerequisites.
    enum Mark { New, Visiting(usize), Done }
    let mut marks: Vec<_> = links.iter().map(|_| Mark::New).collect();
    let mut stack: Vec<(usize, usize, Option<Link>)> = Vec::new();
    for root in 0..links.len() {
        if !matches!(marks[root], Mark::New) { continue; }
        marks[root] = Mark::Visiting(0);
        stack.push((root, 0, None));
        while let Some((node, next, _)) = stack.last_mut() {
            let Some(&link) = links[*node].get(*next) else {
                marks[*node] = Mark::Done;
                stack.pop();
                continue;
            };
            *next += 1;
            match marks[link.to] {
                Mark::New => {
                    marks[link.to] = Mark::Visiting(stack.len());
                    stack.push((link.to, 0, Some(link)));
                }
                Mark::Visiting(start) => {
                    let edge = link.edge.is_some().then_some(link).or_else(|| {
                        stack[start + 1..].iter().rev().filter_map(|entry| entry.2).find(|link| link.edge.is_some())
                    });
                    let error = if let Some(link) = edge {
                        let edge = &graph.edges[link.edge.unwrap()];
                        source.error(link.offset, "cycle edge requires max_visits").at_edge(&edge.from, &edge.on, &edge.to)
                    } else {
                        source.error(link.offset, "cyclic node prerequisites").at_node(&graph.nodes[link.to].id)
                    };
                    errors.push(error);
                }
                Mark::Done => {}
            }
        }
    }
}

fn check_required(
    required: &BTreeMap<String, ArgReq>, bound: &BTreeMap<String, String>,
    file: &Path, line: usize, node: Option<&str>, errors: &mut Vec<LoadError>,
) {
    for (arg, req) in required {
        if *req == ArgReq::Required && !bound.contains_key(arg) {
            let mut error = load_error(file, line, format!("required argument {arg:?} is not bound"));
            error.node = node.map(str::to_owned);
            errors.push(error);
        }
    }
}

struct Loader<'a> {
    roots: &'a Roots,
    files: HashMap<PathBuf, Option<Parsed>>,
    errors: Vec<LoadError>,
}

impl Loader<'_> {
    fn finish(mut self, key: PathBuf, mut root: Parsed, args: Option<BTreeMap<String, String>>) -> Result<Loaded, Vec<LoadError>> {
        if let Some(args) = &args { check_required(&root.graph.args, args, &root.graph.path, root.args, None, &mut self.errors); }
        self.walk(&mut root, [key.as_path(); JAM_MAX_DEPTH], 1);
        if !self.errors.is_empty() {
            self.errors.sort_by(|a, b| (&a.file, a.line, &a.message).cmp(&(&b.file, b.line, &b.message)));
            self.errors.dedup();
            return Err(self.errors);
        }
        let mut graphs = BTreeMap::new();
        let mut targets = BTreeMap::new();
        for (path, file) in self.files.into_iter().filter_map(|(path, file)| file.map(|file| (path, file)))
            .chain([(key.clone(), root)])
        {
            if !file.targets.is_empty() { targets.insert(path.clone(), file.targets); }
            graphs.insert(path, file.graph);
        }
        Ok(Loaded { root: key, graphs, targets, args: args.unwrap_or_default() })
    }

    fn read(&mut self, path: &Path) -> Option<Parsed> {
        match std::fs::read_to_string(path) {
            Ok(text) => match parse_file(path, &text, self.roots.roles.as_deref(), &mut self.errors) {
                Ok(file) => return Some(file),
                Err(error) => self.errors.push(error),
            },
            Err(error) => self.errors.push(load_error(path, 0, error.to_string())),
        }
        None
    }

    fn walk(&mut self, file: &mut Parsed, stack: [&Path; JAM_MAX_DEPTH], depth: usize) {
        if file.deepest >= depth { return; }
        let first = file.deepest == 0;
        let max_depth = self.roots.max_depth.min(JAM_MAX_DEPTH);
        file.deepest = depth;
        let path = &file.graph.path;
        let folder = folder_at(path);
        let mut instance_edges = HashMap::<&str, Vec<(usize, &Edge)>>::new();
        // First visits validate links; revisits only check longer inclusion paths.
        if first && file.graph.nodes.iter().any(|node| matches!(node.kind, NodeKind::Graph { .. })) {
            for (i, edge) in file.graph.edges.iter().enumerate() {
                instance_edges.entry(&edge.from).or_default().push((file.edges[i], edge));
            }
        }
        for (node, site) in file.graph.nodes.iter_mut().zip(&file.nodes) {
            let NodeKind::Graph { graph: child_name, args } = &node.kind else {
                if first && let NodeKind::Agent(agent) = &node.kind
                    && let Some(name) = &agent.agent && !self.roots.agents.contains(name)
                    && folder.and_then(|folder| bundled_agent(folder, name)).is_none()
                {
                    self.errors.push(load_error(path, site.target, format!("unknown agent {name:?}")).at_node(&node.id));
                }
                continue;
            };
            if first {
                let top = stack[0];
                let sibling = folder.map(|dir| dir.join(format!("{child_name}.{JAM_EXT}")))
                    .filter(|path| path.as_path() == top || path.is_file());
                let Some(child_path) = sibling.or_else(|| find_with_source(child_name, self.roots, Some(top))) else {
                    self.errors.push(load_error(path, site.target, format!("unknown graph {child_name:?}")).at_node(&node.id));
                    continue;
                };
                if child_path.as_path() == top {
                    self.errors.push(load_error(path, site.target, format!("recursive inclusion of graph {child_name:?}")).at_node(&node.id));
                    continue;
                }
                match omgui_util::fs::canonicalize(&child_path) {
                    Ok(key) => { file.targets.insert(node.id.clone(), key); }
                    Err(error) => { self.errors.push(load_error(&child_path, 0, error.to_string())); }
                }
            }
            let Some(target) = file.targets.get(&node.id) else { continue };
            let error = if stack[..depth].contains(&target.as_path()) {
                format!("recursive inclusion of graph {child_name:?}")
            } else if depth >= max_depth {
                format!("graph {child_name:?} exceeds nesting depth {max_depth}")
            } else {
                let (key, mut child) = self.files.remove_entry(target)
                    .unwrap_or_else(|| (target.clone(), self.read(target)));
                if let Some(child) = &mut child {
                    if first {
                        let edges = instance_edges.get(node.id.as_str()).map_or(&[][..], Vec::as_slice);
                        check_instance(path, &node.id, child_name, args, &mut node.outcomes, site, edges, child, &mut self.errors);
                    }
                    let mut stack = stack;
                    stack[depth] = target;
                    self.walk(child, stack, depth + 1);
                }
                self.files.insert(key, child);
                continue;
            };
            self.errors.push(load_error(path, site.target, error).at_node(&node.id));
        }
    }
}

fn check_instance(
    path: &Path, id: &str, graph: &str, args: &BTreeMap<String, String>, outcomes: &mut Vec<String>,
    site: &NodeSite, edges: &[(usize, &Edge)], child: &Parsed, errors: &mut Vec<LoadError>,
) {
    let Some(interface) = &child.graph.interface else {
        errors.push(load_error(path, site.target, format!("graph {graph:?} has no [interface]")).at_node(id));
        return;
    };
    check_required(&interface.args, args, path, site.args, Some(id), errors);
    if let Some(line) = site.outcomes {
        for outcome in outcomes {
            if !interface.outcomes.contains(outcome) {
                errors.push(load_error(path, line, format!("outcome {outcome:?} is not in graph {graph:?}'s interface")).at_node(id));
            }
        }
    } else {
        outcomes.clone_from(&interface.outcomes);
    }
    for &(line, edge) in edges {
        if !interface.outcomes.contains(&edge.on) {
            errors.push(load_error(path, line, format!("edge outcome {:?} is not in graph {graph:?}'s interface", edge.on))
                .at_edge(&edge.from, &edge.on, &edge.to));
        }
    }
}

#[cfg(test)]
mod tests;
