//! Saved agent graphs: the data model (fixed by the contract), TOML loading and load-time checks.

use serde::{Deserialize, Serialize};

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use toml::{Spanned, de::{DeTable, DeValue}};

/// Deepest allowed nesting of graph instances, the top-level graph counting as depth 1.
pub const MAX_DEPTH: usize = 4;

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
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum NodeKind {
    Agent(AgentNode),
    /// `graph = "name"`: an instance of another graph; `args` values are templates.
    Graph { graph: String, args: BTreeMap<String, String> },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AgentNode {
    /// Agent definition name from `.omp/agents` (project) or the user agent dir. `None` = no definition.
    pub agent: Option<String>,
    /// Prompt template: `{{args.x}}`, `{{item}}`, `{{<node>.summary}}`, `{{<node>.items}}`.
    pub prompt: String,
    /// Only "omp" is accepted today (delegation targets); `None` = omp.
    pub harness: Option<String>,
    pub model: Option<String>,
    /// Only "read-only" is accepted today; `None` = read-only.
    pub access: Option<String>,
    /// "shared" (default) or "worktree".
    pub isolation: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Edge {
    pub from: String,
    pub on: String,
    pub to: String,
    /// Required on an edge that closes a loop: the most times `to` may be entered through it.
    pub max_visits: Option<u32>,
}

/// A graph and every graph it instantiates, checked together. Keyed by graph name.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Loaded {
    pub root: String,
    pub graphs: BTreeMap<String, Graph>,
    /// Bound top-level args (required ones checked present).
    pub args: BTreeMap<String, String>,
}

impl Loaded {
    pub fn graph(&self, name: &str) -> &Graph { &self.graphs[name] }
    pub fn top(&self) -> &Graph { self.graph(&self.root) }
}

/// A load or check failure, pointing at the file and line it came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoadError {
    pub file: PathBuf,
    /// 1-based; 0 when the problem has no location (e.g. a missing file).
    pub line: usize,
    pub message: String,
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
#[derive(Clone, Debug, Default)]
pub struct Roots {
    /// `<project>/.omp/jams`, searched first.
    pub project: Option<PathBuf>,
    /// `<data>/jams`.
    pub global: PathBuf,
    /// Names of the agent definitions that exist (enabled `.md` files), for the unknown-agent check.
    pub agents: Vec<String>,
}

/// Find a graph by file stem, preferring the project over the global directory.
pub fn find(name: &str, roots: &Roots) -> Option<PathBuf> {
    let file = filename(name)?;
    roots.project.iter().chain(std::iter::once(&roots.global))
        .map(|dir| dir.join(&file)).find(|path| path.is_file())
}

fn filename(name: &str) -> Option<String> {
    (!name.is_empty() && !matches!(name, "." | "..") && !name.contains(['/', '\\', '\0']))
        .then(|| format!("{name}.toml"))
}

/// Parse a graph and check references that can be resolved within this file.
pub fn parse(path: &Path, text: &str) -> Result<Graph, Vec<LoadError>> {
    let mut errors = Vec::new();
    let parsed = parse_file(path, text, &mut errors).map_err(|error| vec![error])?;
    if errors.is_empty() { Ok(parsed.graph) } else { Err(errors) }
}

/// Load a graph and resolve its referenced graphs and agent names.
pub fn load(name: &str, roots: &Roots, args: BTreeMap<String, String>) -> Result<Loaded, Vec<LoadError>> {
    let file = find(name, roots).ok_or_else(|| {
        let path = filename(name).map_or_else(|| roots.global.clone(), |file| roots.global.join(file));
        vec![load_error(&path, 0, format!("unknown graph {name:?}"))]
    })?;
    let mut loader = Loader { roots, files: HashMap::new(), errors: Vec::new() };
    let Some(mut root) = loader.read(&file) else { return Err(loader.errors) };
    check_required(&root.graph.args, &args, &file, root.args, &mut loader.errors);
    let mut stack = [""; MAX_DEPTH];
    stack[0] = name;
    loader.walk(&mut root, stack, 1);
    if !loader.errors.is_empty() {
        loader.errors.sort_by(|a, b| (&a.file, a.line, &a.message).cmp(&(&b.file, b.line, &b.message)));
        loader.errors.dedup();
        return Err(loader.errors);
    }
    let mut graphs: BTreeMap<_, _> = loader.files.into_iter()
        .filter_map(|(name, file)| Some((name, file?.graph))).collect();
    graphs.insert(name.to_owned(), root.graph);
    Ok(Loaded { root: name.to_owned(), graphs, args })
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
    LoadError { file: path.to_owned(), line, message: message.into() }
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

impl ReadField for ArgReq {
    fn read_field(value: &DeValue<'_>) -> Result<Self, &'static str> {
        match value.as_str() {
            Some("required") => Ok(Self::Required),
            Some("optional") => Ok(Self::Optional),
            _ => Err("\"required\" or \"optional\""),
        }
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

fn parse_file(path: &Path, text: &str, errors: &mut Vec<LoadError>) -> Result<Parsed, LoadError> {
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
        nodes: node_tables.iter().map(|table| parse_node(*table, errors)).collect::<Result<_, _>>()?,
        edges: edge_tables.iter().map(|table| Ok(Edge {
            from: table.require("from")?, on: table.require("on")?, to: table.require("to")?,
            max_visits: table.read("max_visits")?,
        })).collect::<Result<_, LoadError>>()?,
    };
    validate(&graph, &node_tables, &edge_tables, errors);
    Ok(Parsed {
        graph, deepest: 0,
        args: source.line(interface.unwrap_or(top).offset("args")),
        nodes: node_tables.iter().map(|table| NodeSite {
            target: source.line(table.key_offset("graph").unwrap_or_else(|| table.offset("agent"))),
            args: source.line(table.offset("args")),
            outcomes: table.key_offset("outcomes").map(|offset| source.line(offset)),
        }).collect(),
        edges: edge_tables.iter().map(|table| source.line(table.offset("on"))).collect(),
    })
}

fn parse_node(table: Table<'_, '_>, errors: &mut Vec<LoadError>) -> Result<Node, LoadError> {
    let harness = table.read::<String>("harness")?;
    let access = table.read::<String>("access")?;
    let isolation = table.read::<String>("isolation")?;
    for (key, value, allowed) in [
        ("harness", harness.as_deref(), &["omp"][..]),
        ("access", access.as_deref(), &["read-only"][..]),
        ("isolation", isolation.as_deref(), &["shared", "worktree"][..]),
    ] {
        if let Some(value) = value.filter(|value| !allowed.contains(value)) {
            errors.push(table.error(key, format!("unsupported {key} {value:?}; use {}", allowed.join(" or "))));
        }
    }
    let kind = match (table.read("prompt")?, table.read("graph")?) {
        (Some(prompt), None) => NodeKind::Agent(AgentNode {
            agent: table.read("agent")?, prompt, harness, model: table.read("model")?, access, isolation,
        }),
        (None, Some(graph)) => NodeKind::Graph { graph, args: table.read("args")?.unwrap_or_default() },
        _ => return Err(table.source.error(table.offset, "a node must specify exactly one of prompt or graph")),
    };
    Ok(Node {
        id: table.require("id")?, kind, outcomes: table.read("outcomes")?.unwrap_or_default(),
        for_each: table.read("for_each")?, after: table.read("after")?.unwrap_or_default(),
        channel: table.read("channel")?,
    })
}

#[derive(Clone, Copy)]
struct Link {
    to: usize,
    offset: usize,
    edge: bool,
}

fn validate(graph: &Graph, nodes: &[Table<'_, '_>], edges: &[Table<'_, '_>], errors: &mut Vec<LoadError>) {
    let mut ids = HashMap::with_capacity(nodes.len());
    for (i, node) in graph.nodes.iter().enumerate() {
        if ids.insert(node.id.as_str(), i).is_some() {
            errors.push(nodes[i].error("id", format!("duplicate node id {:?}", node.id)));
        }
    }

    let mut links = vec![Vec::new(); nodes.len()];
    for (i, (node, &table)) in graph.nodes.iter().zip(nodes).enumerate() {
        for (key, from) in node.after.iter().map(|id| ("after", id.as_str())).chain(
            node.for_each.as_deref().and_then(|value| value.strip_suffix(".items")).map(|id| ("for_each", id)),
        ) {
            if let Some(&from) = ids.get(from) {
                links[from].push(Link { to: i, offset: table.offset(key), edge: false });
            } else {
                errors.push(table.error(key, format!("unknown node {from:?} in {key}")));
            }
        }
        if node.for_each.as_deref().is_some_and(|value| !value.ends_with(".items")) {
            errors.push(table.error("for_each", "for_each must reference <node>.items"));
        }
        match &node.kind {
            NodeKind::Agent(agent) => check_template(&agent.prompt, table.offset("prompt"), table.source, graph, node, &ids, errors),
            NodeKind::Graph { args, .. } => {
                if let Some(args_table) = table.body.get("args").and_then(|v| v.get_ref().as_table()) {
                    for (key, _) in args_table {
                        check_template(&args[key.get_ref().as_ref()], key.span().start, table.source, graph, node, &ids, errors);
                    }
                }
            }
        }
    }
    for (edge, &table) in graph.edges.iter().zip(edges) {
        let from = ids.get(edge.from.as_str()).copied();
        let to = ids.get(edge.to.as_str()).copied();
        for (id, key, index) in [(&edge.from, "from", from), (&edge.to, "to", to)] {
            if index.is_none() { errors.push(table.error(key, format!("unknown node {id:?} in edge {key}"))); }
        }
        if let Some(from) = from {
            let node = &graph.nodes[from];
            if (matches!(node.kind, NodeKind::Agent(_)) || nodes[from].key_offset("outcomes").is_some())
                && !node.outcomes.contains(&edge.on)
            {
                errors.push(table.error("on", format!("unknown outcome {:?} on node {:?}", edge.on, edge.from)));
            }
            if let Some(to) = to.filter(|_| edge.max_visits.is_none()) {
                links[from].push(Link { to, offset: table.offset, edge: true });
            }
        }
    }
    if let Some(table) = nodes.first() { check_cycles(&links, table.source, errors); }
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
        errors.push(source.error(offset, message));
    }
}

fn check_cycles(links: &[Vec<Link>], source: &Source<'_>, errors: &mut Vec<LoadError>) {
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
                    let edge = link.edge.then_some(link).or_else(|| {
                        stack[start + 1..].iter().rev().filter_map(|entry| entry.2).find(|link| link.edge)
                    });
                    let (offset, message) = match edge {
                        Some(edge) => (edge.offset, "cycle edge requires max_visits"),
                        None => (link.offset, "cyclic node prerequisites"),
                    };
                    errors.push(source.error(offset, message));
                }
                Mark::Done => {}
            }
        }
    }
}

fn check_required(
    required: &BTreeMap<String, ArgReq>, bound: &BTreeMap<String, String>,
    file: &Path, line: usize, errors: &mut Vec<LoadError>,
) {
    for (arg, req) in required {
        if *req == ArgReq::Required && !bound.contains_key(arg) {
            errors.push(load_error(file, line, format!("required argument {arg:?} is not bound")));
        }
    }
}

struct Loader<'a> {
    roots: &'a Roots,
    files: HashMap<String, Option<Parsed>>,
    errors: Vec<LoadError>,
}

impl Loader<'_> {
    fn read(&mut self, path: &Path) -> Option<Parsed> {
        match std::fs::read_to_string(path) {
            Ok(text) => match parse_file(path, &text, &mut self.errors) {
                Ok(file) => return Some(file),
                Err(error) => self.errors.push(error),
            },
            Err(error) => self.errors.push(load_error(path, 0, error.to_string())),
        }
        None
    }

    fn walk<'a>(&mut self, file: &'a mut Parsed, mut stack: [&'a str; MAX_DEPTH], depth: usize) {
        if file.deepest >= depth { return; }
        let first = file.deepest == 0;
        file.deepest = depth;
        let path = &file.graph.path;
        let mut instance_edges = HashMap::<&str, Vec<(usize, &str)>>::new();
        // First visits validate links; revisits only check longer inclusion paths.
        if first && file.graph.nodes.iter().any(|node| matches!(node.kind, NodeKind::Graph { .. })) {
            for (i, edge) in file.graph.edges.iter().enumerate() {
                instance_edges.entry(&edge.from).or_default().push((file.edges[i], &edge.on));
            }
        }
        for (node, site) in file.graph.nodes.iter_mut().zip(&file.nodes) {
            let NodeKind::Graph { graph: child_name, args } = &node.kind else {
                if first && let NodeKind::Agent(agent) = &node.kind
                    && let Some(name) = &agent.agent && !self.roots.agents.contains(name)
                {
                    self.errors.push(load_error(path, site.target, format!("unknown agent {name:?}")));
                }
                continue;
            };
            let error = if stack[..depth].contains(&child_name.as_str()) {
                format!("recursive inclusion of graph {child_name:?}")
            } else if depth >= MAX_DEPTH {
                format!("graph {child_name:?} exceeds nesting depth {MAX_DEPTH}")
            } else {
                let mut child = match self.files.remove(child_name) {
                    Some(child) => child,
                    None => {
                        let Some(child_path) = find(child_name, self.roots) else {
                            self.errors.push(load_error(path, site.target, format!("unknown graph {child_name:?}")));
                            continue;
                        };
                        self.read(&child_path)
                    }
                };
                if let Some(child) = &mut child {
                    if first {
                        let edges = instance_edges.get(node.id.as_str()).map_or(&[][..], Vec::as_slice);
                        check_instance(path, child_name, args, &mut node.outcomes, site, edges, child, &mut self.errors);
                    }
                    stack[depth] = child_name;
                    self.walk(child, stack, depth + 1);
                }
                self.files.insert(child_name.clone(), child);
                continue;
            };
            self.errors.push(load_error(path, site.target, error));
        }
    }
}

fn check_instance(
    path: &Path, graph: &str, args: &BTreeMap<String, String>, outcomes: &mut Vec<String>,
    site: &NodeSite, edges: &[(usize, &str)], child: &Parsed, errors: &mut Vec<LoadError>,
) {
    let Some(interface) = &child.graph.interface else {
        errors.push(load_error(path, site.target, format!("graph {graph:?} has no [interface]")));
        return;
    };
    check_required(&interface.args, args, path, site.args, errors);
    if let Some(line) = site.outcomes {
        for outcome in outcomes {
            if !interface.outcomes.contains(outcome) {
                errors.push(load_error(path, line, format!("outcome {outcome:?} is not in graph {graph:?}'s interface")));
            }
        }
    } else {
        outcomes.clone_from(&interface.outcomes);
    }
    for &(line, outcome) in edges {
        if !interface.outcomes.iter().any(|port| port == outcome) {
            errors.push(load_error(path, line, format!("edge outcome {outcome:?} is not in graph {graph:?}'s interface")));
        }
    }
}

#[cfg(test)]
mod tests;
