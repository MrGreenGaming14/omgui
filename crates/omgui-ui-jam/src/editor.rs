use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::fmt;

use iced::widget::{column, row, text_editor};
use iced::{Element, Fill};
use omgui_jam::graph::{AgentNode, Edge, Graph, Node, NodeKind, ProgramNode};
use omgui_jam::run::Run;
use omgui_ui_kit::style::{self, ButtonKind as B, Tone};
use omgui_ui_kit::theme::{SpaceRole as S, TextRole as T, sp, text_size, tokens};
use omgui_ui_kit::widgets as w;

use super::Action;

#[derive(Clone, Debug)]
pub(crate) enum Edit {
    Select(String), EditEdge(usize), Close, AddNode, AddEdge, DeleteNode, DeleteEdge,
    Kind(Kind), CommandKind(CommandKind), Program(ProgramField, String),
    Node(Field, String), Prompt(text_editor::Action), Edge(Port, String), Apply, Discard,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Field { Id, Agent, Outcomes, ForEach, After, Channel }


#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind { Agent, Program }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CommandKind { Argv, Shell }

#[derive(Clone, Copy, Debug)]
pub(crate) enum ProgramField { Argv, Shell, Exit, Timeout }

impl fmt::Display for Kind {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str(match self { Self::Agent => "Agent", Self::Program => "Program" })
    }
}

impl fmt::Display for CommandKind {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str(match self { Self::Argv => "Argument list", Self::Shell => "Shell command" })
    }
}
#[derive(Clone, Copy, Debug)]
pub(crate) enum Port { From, On, To, MaxVisits }

#[derive(Default)]
pub(crate) struct Editor {
    draft: Option<Graph>,
    selection: Option<Selection>,
    programs: HashMap<usize, ProgramForm>,
    pub(crate) error: Option<String>,
    pub(crate) conflict: bool,
}

enum Selection { Node(NodeForm), Edge(usize) }

struct NodeForm {
    index: usize,
    outcomes: String,
    after: String,
    prompt: text_editor::Content,
}

struct ProgramForm {
    argv: String,
    exit: String,
    timeout: String,
}

impl ProgramForm {
    fn new(program: &ProgramNode) -> Self {
        Self {
            argv: program.argv.as_ref().map_or(String::new(), |argv| serde_json::to_string(argv).unwrap()),
            exit: if program.exit.is_empty() { String::new() } else { serde_json::to_string(&program.exit).unwrap() },
            timeout: program.timeout_ms.map(|n| n.to_string()).unwrap_or_default(),
        }
    }

    fn update(&mut self, program: &mut ProgramNode, field: ProgramField, value: String) {
        match field {
            ProgramField::Argv => {
                self.argv = value;
                if let Ok(argv) = serde_json::from_str(&self.argv) { program.argv = Some(argv); }
            }
            ProgramField::Shell => program.shell = Some(value),
            ProgramField::Exit => {
                self.exit = value;
                if self.exit.trim().is_empty() { program.exit.clear(); }
                else if let Ok(exit) = serde_json::from_str(&self.exit) { program.exit = exit; }
            }
            ProgramField::Timeout => {
                self.timeout = value;
                if self.timeout.trim().is_empty() { program.timeout_ms = None; }
                else if let Ok(timeout) = self.timeout.trim().parse() { program.timeout_ms = Some(timeout); }
            }
        }
    }

    fn error(&self, program: &ProgramNode) -> Option<&'static str> {
        if program.shell.is_none() && serde_json::from_str::<Vec<String>>(&self.argv).is_err() {
            return Some("Arguments must be a JSON list of strings, for example [\"cargo\", \"check\"].");
        }
        if !self.exit.trim().is_empty() && serde_json::from_str::<BTreeMap<String, String>>(&self.exit).is_err() {
            return Some("Exit map must be a JSON object, for example {\"0\":\"pass\",\"*\":\"fail\"}.");
        }
        if !self.timeout.trim().is_empty() && self.timeout.trim().parse::<u64>().is_err() {
            return Some("Timeout must be a whole number of milliseconds.");
        }
        None
    }
}

impl NodeForm {
    fn new(index: usize, node: &Node) -> Self {
        let prompt = match &node.kind { NodeKind::Agent(agent) => &agent.prompt, _ => "" };
        Self { index, outcomes: node.outcomes.join(", "), after: node.after.join(", "), prompt: text_editor::Content::with_text(prompt) }
    }
}

impl Editor {
    pub(crate) fn graph<'a>(&'a self, saved: &'a Graph) -> &'a Graph { self.draft.as_ref().unwrap_or(saved) }
    pub(crate) fn dirty(&self) -> bool { self.draft.is_some() }
    pub(crate) fn program_error(&self, graph: &Graph) -> Option<String> {
        graph.nodes.iter().enumerate().find_map(|(index, node)| {
            let NodeKind::Program(program) = &node.kind else { return None; };
            let error = self.programs.get(&index)?.error(program)?;
            Some(format!("{}: {error}", node.id))
        })
    }
    pub(crate) fn selected(&self) -> Option<usize> {
        match &self.selection { Some(Selection::Node(form)) => Some(form.index), _ => None }
    }

    pub(crate) fn graph_changed(&mut self) {
        if self.dirty() { self.conflict = true; }
        else { self.selection = None; }
    }

    // Report edits that change automatic placement (rather than just a label or form focus).
    pub(crate) fn edit(&mut self, saved: &Graph, edit: Edit) -> bool {
        match edit {
            Edit::Select(id) => {
                if let Some((index, node)) = self.graph(saved).nodes.iter().enumerate().find(|(_, node)| node.id == id) {
                    self.selection = Some(Selection::Node(NodeForm::new(index, node)));
                }
                false
            }
            Edit::EditEdge(index) => {
                if index < self.graph(saved).edges.len() { self.selection = Some(Selection::Edge(index)); }
                false
            }
            Edit::Close => { self.selection = None; false }
            Edit::Discard => { *self = Self::default(); true }
            Edit::Apply => unreachable!(),
            edit => {
                let graph = self.draft.as_ref().unwrap_or(saved);
                let id_error = match (&edit, &self.selection) {
                    (Edit::Node(Field::Id, id), Some(Selection::Node(form))) =>
                        graph.nodes.iter().enumerate().any(|(i, node)| i != form.index && node.id == id.trim()),
                    _ => false,
                };
                let limit = match &edit {
                    Edit::Edge(Port::MaxVisits, value) if !value.trim().is_empty() => match value.trim().parse() {
                        Ok(n) => Some(n),
                        Err(_) => { self.error = Some("Max visits must be a whole number.".into()); return false; }
                    },
                    _ => None,
                };
                if id_error { self.error = Some("Node IDs must be unique.".into()); return false; }
                if let Edit::Prompt(action) = &edit {
                    if !action.is_edit() {
                        if let Some(Selection::Node(form)) = &mut self.selection { form.prompt.perform(action.clone()); }
                        return false;
                    }
                }
                self.error = None;
                let graph = self.draft.get_or_insert_with(|| saved.clone());
                match (edit, &mut self.selection) {
                    (Edit::AddNode, _) => {
                        let index = graph.nodes.len();
                        let node = new_node(graph);
                        self.selection = Some(Selection::Node(NodeForm::new(index, &node)));
                        graph.nodes.push(node);
                        true
                    }
                    (Edit::AddEdge, _) => {
                        let index = graph.edges.len();
                        graph.edges.push(new_edge(graph));
                        self.selection = Some(Selection::Edge(index));
                        true
                    }
                    (Edit::DeleteNode, Some(Selection::Node(form))) => {
                        let id = graph.nodes.remove(form.index).id;
                        graph.edges.retain(|edge| edge.from != id && edge.to != id);
                        for node in &mut graph.nodes {
                            node.after.retain(|dep| dep != &id);
                            if node.for_each.as_deref().and_then(|value| value.strip_suffix(".items")) == Some(&id) { node.for_each = None; }
                        }
                        self.programs = std::mem::take(&mut self.programs).into_iter()
                            .filter_map(|(i, value)| (i != form.index).then(|| (i - usize::from(i > form.index), value))).collect();
                        self.selection = None;
                        true
                    }
                    (Edit::DeleteEdge, Some(Selection::Edge(index))) => {
                        graph.edges.remove(*index);
                        self.selection = None;
                        true
                    }
                    (Edit::Node(Field::Id, value), Some(Selection::Node(form))) => {
                        rename(graph, form.index, value.trim());
                        form.after = graph.nodes[form.index].after.join(", ");
                        true
                    }
                    (Edit::Node(field, value), Some(Selection::Node(form))) => {
                        let node = &mut graph.nodes[form.index];
                        match field {
                            Field::Id => unreachable!(),
                            Field::Agent => if let NodeKind::Agent(agent) = &mut node.kind { agent.agent = optional(value); },
                            Field::Outcomes => { node.outcomes = list(&value); form.outcomes = value; }
                            Field::ForEach => node.for_each = optional(value),
                            Field::After => { node.after = list(&value); form.after = value; return true; }
                            Field::Channel => node.channel = optional(value),
                        }
                        false
                    }
                    (Edit::Kind(kind), Some(Selection::Node(form))) => {
                        let node = &mut graph.nodes[form.index];
                        self.programs.remove(&form.index);
                        node.kind = match kind {
                            Kind::Agent => NodeKind::Agent(default_agent()),
                            Kind::Program => NodeKind::Program(ProgramNode {
                                argv: Some(Vec::new()), shell: None, exit: BTreeMap::new(), timeout_ms: None,
                            }),
                        };
                        *form = NodeForm::new(form.index, node);
                        false
                    }
                    (Edit::CommandKind(kind), Some(Selection::Node(form))) => {
                        if let NodeKind::Program(program) = &mut graph.nodes[form.index].kind {
                            let fields = self.programs.entry(form.index).or_insert_with(|| ProgramForm::new(program));
                            match kind {
                                CommandKind::Argv => {
                                    program.shell = None;
                                    program.argv = Some(serde_json::from_str(&fields.argv).unwrap_or_default());
                                    if fields.argv.is_empty() { fields.argv = "[]".into(); }
                                }
                                CommandKind::Shell => { program.argv = None; program.shell = Some(String::new()); }
                            }
                        }
                        false
                    }
                    (Edit::Program(field, value), Some(Selection::Node(form))) => {
                        if let NodeKind::Program(program) = &mut graph.nodes[form.index].kind {
                            self.programs.entry(form.index).or_insert_with(|| ProgramForm::new(program)).update(program, field, value);
                        }
                        false
                    }
                    (Edit::Prompt(action), Some(Selection::Node(form))) => {
                        form.prompt.perform(action);
                        if let NodeKind::Agent(agent) = &mut graph.nodes[form.index].kind { agent.prompt = form.prompt.text(); }
                        false
                    }
                    (Edit::Edge(port, value), Some(Selection::Edge(index))) => {
                        let edge = &mut graph.edges[*index];
                        match port {
                            Port::From => edge.from = value,
                            Port::On => { edge.on = value; return false; }
                            Port::To => edge.to = value,
                            Port::MaxVisits => edge.max_visits = limit,
                        }
                        true
                    }
                    _ => false,
                }
            }
        }
    }

    pub(crate) fn pane<'a>(&'a self, id: &'a str, graph: &'a Graph, run: &'a Run, editable: bool) -> Option<Element<'a, Action>> {
        let head = |label| row![w::label(label, T::Label, Tone::Normal).width(Fill), button(id, "Close", B::Ghost, Some(Edit::Close))];
        let body = match self.selection.as_ref()? {
            Selection::Node(form) => {
                let node = &graph.nodes[form.index];
                let mut fields = column![head("Node")].spacing(sp(S::Xs));
                if editable {
                    let input = |label, value: &str, field| field_view(label, value, move |v| action(id, Edit::Node(field, v)));
                    fields = fields.push(input("Node ID", &node.id, Field::Id));
                    let kind = match &node.kind { NodeKind::Agent(_) => Some(Kind::Agent), NodeKind::Program(_) => Some(Kind::Program), _ => None };
                    if let Some(kind) = kind {
                        fields = fields.push(w::pick([Kind::Agent, Kind::Program], Some(kind), "Node type", move |kind| action(id, Edit::Kind(kind))));
                    }
                    match &node.kind {
                        NodeKind::Agent(agent) => {
                            let prompt = text_editor(&form.prompt).placeholder("Prompt").on_action(move |v| action(id, Edit::Prompt(v)))
                                .height(sp(S::Xl) * 3.0).style(style::editor).size(text_size(T::Body)).font(tokens().font(T::Body));
                            fields = fields.push(input("Agent (optional)", agent.agent.as_deref().unwrap_or_default(), Field::Agent))
                                .push(w::label("Prompt", T::Caption, Tone::Muted)).push(prompt);
                        }
                        NodeKind::Graph { graph, .. } => { fields = fields.push(w::label(format!("Graph: {graph}"), T::Body, Tone::Normal)); }
                        NodeKind::Program(program) => {
                            let initial;
                            let draft = if let Some(draft) = self.programs.get(&form.index) { draft }
                                else { initial = ProgramForm::new(program); &initial };
                            let (kind, field, label, value) = if let Some(shell) = &program.shell {
                                (CommandKind::Shell, ProgramField::Shell, "Shell command", shell.as_str())
                            } else {
                                (CommandKind::Argv, ProgramField::Argv, "Arguments (JSON list)", draft.argv.as_str())
                            };
                            let input = |label, value: &str, field| field_view(label, value, move |v| action(id, Edit::Program(field, v)));
                            fields = fields.push(w::pick([CommandKind::Argv, CommandKind::Shell], Some(kind), "Command type", move |kind| action(id, Edit::CommandKind(kind))))
                                .push(input(label, value, field))
                                .push(input("Exit map (optional JSON object)", &draft.exit, ProgramField::Exit))
                                .push(input("Timeout (optional ms)", &draft.timeout, ProgramField::Timeout));
                        }
                    }
                    fields = fields.push(input("Outcomes (comma separated)", &form.outcomes, Field::Outcomes))
                        .push(input("For each (node.items)", node.for_each.as_deref().unwrap_or_default(), Field::ForEach))
                        .push(input("After (comma separated)", &form.after, Field::After))
                        .push(input("Channel (optional)", node.channel.as_deref().unwrap_or_default(), Field::Channel))
                        .push(button(id, "Delete node", B::Danger, Some(Edit::DeleteNode)));
                } else { fields = fields.push(w::label(&node.id, T::Body, Tone::Normal)); }
                for worker in run.nodes.iter().rev().filter(|worker| worker.instance.is_empty() && worker.node == node.id ||
                    worker.instance.strip_prefix(&node.id).is_some_and(|rest| rest.starts_with('/') || rest.starts_with('[') || rest.is_empty())) {
                    if let Some(session) = &worker.session {
                        fields = fields.push(w::text_button(format!("Open session · {}", worker.path), B::Secondary, Some(Action::Session(session.clone()))));
                    }
                }
                fields
            }
            Selection::Edge(index) => {
                let edge = &graph.edges[*index];
                let max_visits = edge.max_visits.map(|n| n.to_string()).unwrap_or_default();
                let input = |label, value: &str, port| field_view(label, value, move |v| action(id, Edit::Edge(port, v)));
                column![head("Edge"), input("From", &edge.from, Port::From), input("Outcome", &edge.on, Port::On), input("To", &edge.to, Port::To),
                    input("Max visits (optional)", &max_visits, Port::MaxVisits), button(id, "Delete edge", B::Danger, Some(Edit::DeleteEdge))].spacing(sp(S::Xs))
            }
        };
        Some(w::card(body).width(Fill).into())
    }
}

fn field_view<'a>(label: &'static str, value: &str, edit: impl Fn(String) -> Action + 'a) -> Element<'a, Action> {
    column![w::label(label, T::Caption, Tone::Muted), w::field(label, value, edit)].spacing(sp(S::Xs)).into()
}

pub(crate) fn action(run: &str, edit: Edit) -> Action { Action::Graph(run.to_owned(), edit) }

pub(crate) fn button<'a>(run: &str, label: &'a str, kind: B, edit: Option<Edit>) -> Element<'a, Action> {
    w::text_button(label, kind, edit.map(|edit| action(run, edit))).into()
}

fn optional(value: String) -> Option<String> { (!value.trim().is_empty()).then(|| value.trim().to_owned()) }

fn list(value: &str) -> Vec<String> {
    value.split(',').map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned).collect()
}

pub(crate) fn starter() -> Graph {
    Graph { name: "Session graph".into(), description: String::new(), path: Default::default(), args: Default::default(),
        concurrency: None, interface: None, nodes: Vec::new(), edges: Vec::new() }
}

pub(crate) fn command<'a>(argv: Option<&[String]>, shell: Option<&'a str>) -> Cow<'a, str> {
    match (argv, shell) {
        (_, Some(shell)) => Cow::Borrowed(shell),
        (Some(argv), None) => Cow::Owned(serde_json::to_string(argv).unwrap()),
        (None, None) => Cow::Borrowed(""),
    }
}

fn default_agent() -> AgentNode {
    AgentNode { agent: None, prompt: "Complete this task and report the outcome.".into(), harness: None, model: None, access: None, isolation: None }
}

fn new_node(graph: &Graph) -> Node {
    let id = (1..).map(|n| format!("node-{n}")).find(|id| !graph.nodes.iter().any(|node| &node.id == id)).unwrap();
    Node { id, kind: NodeKind::Agent(default_agent()), outcomes: vec!["done".into()], for_each: None, after: Vec::new(), channel: None }
}

fn new_edge(graph: &Graph) -> Edge {
    let first = &graph.nodes[0];
    let second = graph.nodes.get(1).unwrap_or(first);
    let mut links = graph.nodes.iter().flat_map(|from| {
        graph.nodes.iter().filter(move |to| from.id != to.id).flat_map(move |to| from.outcomes.iter().map(move |on| (from.id.as_str(), on.as_str(), to.id.as_str())))
    });
    let (from, on, to) = links.find(|&(from, on, to)| !graph.edges.iter().any(|edge| edge.from == from && edge.on == on && edge.to == to))
        .unwrap_or((&first.id, first.outcomes.first().map_or("", String::as_str), &second.id));
    Edge { from: from.to_owned(), on: on.to_owned(), to: to.to_owned(), max_visits: (from == to).then_some(1) }
}

fn rename(graph: &mut Graph, index: usize, id: &str) {
    let old = std::mem::replace(&mut graph.nodes[index].id, id.to_owned());
    for edge in &mut graph.edges {
        if edge.from == old { edge.from.clone_from(&graph.nodes[index].id); }
        if edge.to == old { edge.to.clone_from(&graph.nodes[index].id); }
    }
    for node in &mut graph.nodes {
        for dep in &mut node.after { if *dep == old { *dep = id.to_owned(); } }
        if node.for_each.as_deref().and_then(|v| v.strip_suffix(".items")) == Some(&old) { node.for_each = Some(format!("{id}.items")); }
    }
}
