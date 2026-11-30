//! The Tools page: section tabs, the filter and project picker over the Built in, MCP servers, Remote hosts and
//! Peers sections, and its add-server, add-host and host limits forms. Long lists preview their first rows.

use std::collections::BTreeMap;

use iced::widget::{Column, button, checkbox, column, container, pick_list, responsive, row, rule, scrollable, space, text};
use iced::{Alignment, Element, Fill, Font, Padding, Shrink, font};
use loa_contracts::harness::McpTransport;
use loa_mcp::{HttpSpec, ServerSpec, Status, StdioSpec, Transport};
use loa_mcp::import::{App, Outcome};
use loa_remote::{AuditRecord, PromptView};
use loa_settings::app::RemoteHost;

use super::{Limits, Message, Section, Server, ServerAction, State, ToolId, remote};
use crate::area::Ctx;
use crate::kit::icons::{Icon, tinted};
use crate::kit::style::{self, ButtonKind, Surface, Tone};
use crate::kit::theme::{LayoutRole, RadiusRole, SpaceRole as Sp, TextRole as T, pad_x, pad_y, sp, text_size as ts, tokens, width};
use crate::kit::widgets::{Field, Form, form_view, label, list_editor};
use crate::panel::{action, ghost};
use crate::view::panel::{DetailState, ToolInfo};

/// Lists longer than this show only their first `PREVIEW` rows until opened.
const COLLAPSE_AT: usize = 8;
const PREVIEW: usize = 6;
const BOLD: Font = Font { weight: font::Weight::Bold, ..Font::DEFAULT };

type Errors = BTreeMap<&'static str, String>;

const NAME: Field = Field { key: "name", label: "Name", placeholder: "my-server" };
const COMMAND: Field = Field { key: "command", label: "Command", placeholder: "npx -y @scope/server" };
const URL: Field = Field { key: "url", label: "URL", placeholder: "https://host/mcp" };
const HOST_FIELDS: &[Field] = &[
    Field { key: "alias", label: "Alias", placeholder: "build" },
    Field { key: "hostname", label: "Hostname", placeholder: "build.internal" },
    Field { key: "user", label: "User", placeholder: "optional" },
    Field { key: "port", label: "Port", placeholder: "optional" },
];
const EMPTY: &str = "required";
const WHITESPACE: &str = "must not contain spaces";
const BAD_PORT: &str = "port must be a number from 1 to 65535";

/// The add-server (stdio or HTTP) or add-host form: its values and the errors of its last submit.
#[derive(Clone, Debug)]
pub struct Draft {
    server: bool,
    pub(super) http: bool,
    pub(super) values: BTreeMap<&'static str, String>,
    pub(super) errors: Errors,
}

impl Draft {
    pub(super) fn new(server: bool) -> Self { Self { server, http: false, values: BTreeMap::new(), errors: Errors::new() } }

    fn get(&self, key: &str) -> &str { self.values.get(key).map_or("", |v| v.trim()) }

    /// The validated value, or `None` with the errors kept for the form.
    pub(super) fn submit<T>(&mut self, result: Result<T, Errors>) -> Option<T> { result.map_err(|errors| self.errors = errors).ok() }
}

impl Form for Draft {
    fn fields(&self) -> &[Field] {
        match (self.server, self.http) {
            (true, false) => &[NAME, COMMAND],
            (true, true) => &[NAME, URL],
            (false, _) => HOST_FIELDS,
        }
    }

    fn get(&self, key: &str) -> String { self.values.get(key).cloned().unwrap_or_default() }

    fn set(&mut self, key: &str, value: &str) -> Result<(), String> {
        let field = self.fields().iter().find(|f| f.key == key).ok_or_else(|| format!("no field {key}"))?;
        self.values.insert(field.key, value.to_owned());
        Ok(())
    }
}

/// Validates the add-server fields using the same parser as the registry.
pub(super) fn server_spec<'a>(form: &Draft, mut existing: impl Iterator<Item = &'a str>) -> Result<ServerSpec, Errors> {
    let name = form.get("name");
    let name_error = if existing.any(|other| other == name) {
        Some("a server with this name already exists".to_owned())
    } else {
        loa_mcp::validate_name(name).err().map(|e| e.msg)
    };
    let transport = if form.http {
        HttpSpec::new(form.get("url"), []).map(Transport::Http).map_err(|e| ("url", e.msg))
    } else {
        StdioSpec::parse(form.get("command")).map(Transport::Stdio).map_err(|e| ("command", e.msg))
    };
    match (name_error, transport) {
        (None, Ok(transport)) => Ok(ServerSpec { name: name.into(), enabled: true, transport }),
        (name, transport) => Err(name.map(|e| ("name", e)).into_iter().chain(transport.err()).collect()),
    }
}

fn port_number(port: &str) -> Result<u16, &'static str> { port.parse::<u16>().ok().filter(|&p| p != 0).ok_or(BAD_PORT) }

/// The add-host form's alias and host, with the safe default limits: no paths, read only, no commands.
pub(super) fn host(form: &Draft, existing: &BTreeMap<String, RemoteHost>) -> Result<(String, RemoteHost), Errors> {
    let [alias, hostname, user, port] = ["alias", "hostname", "user", "port"].map(|k| form.get(k));
    let word = |v: &str| if v.is_empty() { Some(EMPTY) } else { v.contains(char::is_whitespace).then_some(WHITESPACE) };
    let port = (!port.is_empty()).then(|| port_number(port)).transpose();
    let alias_error = word(alias).or_else(|| existing.contains_key(alias).then_some("a host with this alias already exists"));
    let errors: Errors = [("alias", alias_error), ("hostname", word(hostname)), ("user", word(user).filter(|_| !user.is_empty())), ("port", port.err())]
        .into_iter()
        .filter_map(|(k, e)| Some((k, e?.to_owned())))
        .collect();
    if !errors.is_empty() {
        return Err(errors);
    }
    let user = (!user.is_empty()).then(|| user.to_owned());
    let host = RemoteHost { host: hostname.into(), user, port: port.ok().flatten(), proxy_jump: None, allowed_paths: Vec::new(), read_only: true, commands: false, auto_approve: false };
    Ok((alias.to_owned(), host))
}

/// Moves the typed path into the allowed paths, or records why it can't.
pub(super) fn add_path(limits: &mut Limits) {
    let path = limits.path.trim();
    limits.error = match path {
        "" => Some(EMPTY),
        p if !(p.starts_with('/') || p.starts_with('~')) => Some("path must start with '/' or '~'"),
        p if limits.host.allowed_paths.iter().any(|a| a == p) => Some("path is already allowed"),
        p => {
            limits.host.allowed_paths.push(p.to_owned());
            limits.path.clear();
            None
        }
    };
}

fn app_label(app: App) -> &'static str {
    match app {
        App::Claude => ".claude",
        App::Cursor => ".cursor",
        App::Codex => ".codex",
    }
}

impl State {
    pub(super) fn view<'a>(&'a self, ctx: &'a Ctx) -> Element<'a, Message> {
        responsive(move |size| self.layout(ctx, size.width >= width(LayoutRole::DetachWidth))).into()
    }

    fn hit(&self, text: &str) -> bool {
        let query = self.query.as_bytes();
        query.is_empty() || if text.is_ascii() && self.query.is_ascii() {
            text.as_bytes().windows(query.len()).any(|window| window.eq_ignore_ascii_case(query))
        } else {
            text.to_lowercase().contains(&self.query)
        }
    }

    fn tool_hit(&self, tool: &ToolInfo) -> bool { self.hit(&tool.name) || self.hit(&tool.description) }

    fn filtering(&self) -> bool { !self.query.is_empty() }

    /// The harness's and the app's built in tools: group key, title and the shown tools (or a note).
    fn groups<'a>(&'a self, ctx: &'a Ctx) -> Vec<(&'static str, String, Result<Vec<&'a ToolInfo>, String>)> {
        let harness = State::harness_id(ctx);
        let title = harness.map(|id| format!("Harness tools · {}", ctx.runtime.harnesses().label(id))).unwrap_or_else(|| "Harness tools".into());
        let harness: Result<Vec<&ToolInfo>, String> = match harness {
            None => Err("No harness is available".to_owned()),
            Some(super::OMP) => match &self.omp_tools {
                Some(Ok(tools)) => Ok(tools.iter().filter(|t| self.tool_hit(t)).collect()),
                Some(Err(error)) => Err(format!("Can't read omp's tools: {error}")),
                None if self.omp_loading || State::omp(ctx).is_some() => Err("Reading omp's tools…".to_owned()),
                None => Err("omp isn't installed here".to_owned()),
            },
            Some(id) => Err(format!("{} doesn't report its built in tools to the app", ctx.runtime.harnesses().label(id))),
        };
        let app = Ok(ctx.app_tools.iter().filter(|t| self.tool_hit(t)).collect());
        let groups = [("harness", title, harness), ("app", "App tools".to_owned(), app)];
        groups.into_iter().filter(|(_, _, tools)| !self.filtering() || tools.as_ref().is_ok_and(|tools| !tools.is_empty())).collect()
    }

    /// Servers whose name matches keep all their tools, else only matching tools; servers left empty drop out.
    fn shown_servers(&self) -> Vec<(&Server, Vec<&ToolInfo>)> {
        let servers = self.servers.iter().map(|s| {
            let all = self.hit(&s.name);
            (s, all, s.tools.iter().filter(|t| all || self.tool_hit(t)).collect::<Vec<_>>())
        });
        servers.filter(|(_, all, tools)| *all || !tools.is_empty()).map(|(s, _, tools)| (s, tools)).collect()
    }

    fn shown_hosts(&self) -> Vec<(&String, &RemoteHost)> { self.hosts.iter().filter(|(alias, h)| self.hit(alias) || self.hit(&h.host)).collect() }

    fn layout<'a>(&'a self, ctx: &'a Ctx, wide: bool) -> Element<'a, Message> {
        let (groups, servers, hosts) = (self.groups(ctx), self.shown_servers(), self.shown_hosts());
        let hosts_label = if self.prompts.is_empty() { "Remote hosts".to_owned() } else { format!("Remote hosts ({})", self.prompts.len()) };
        let builtin = groups.iter().map(|(_, _, tools)| tools.as_ref().map_or(0, Vec::len)).sum();
        let sections = [(Section::Builtin, "Built in".to_owned(), builtin), (Section::Servers, "MCP servers".to_owned(), servers.len()), (Section::Hosts, hosts_label, hosts.len()), (Section::Peers, "Peers".to_owned(), self.peers.len())];
        let tabs = row(sections.into_iter().map(|(section, name, count)| {
            let active = section == self.section;
            let tone = if active { Tone::Normal } else if section == Section::Hosts && !self.prompts.is_empty() { Tone::Warn } else { Tone::Muted };
            let count = (count > 0).then(|| label(count.to_string(), T::Caption, Tone::Faint));
            let content = row![label(name, T::Label, tone).wrapping(text::Wrapping::None), count].spacing(sp(Sp::Xs)).align_y(Alignment::Center);
            button(content).padding([sp(Sp::Xs), sp(Sp::S)]).style(style::button(ButtonKind::Tab { active })).on_press(Message::Section(section)).into()
        }));
        let thin = sp(Sp::Xs) / 2.0;
        let tabs = scrollable(tabs.spacing(sp(Sp::L))).direction(scrollable::Direction::Horizontal(scrollable::Scrollbar::new().width(thin).scroller_width(thin))).style(style::scrollbar(false));
        let toggles = matches!(self.section, Section::Builtin | Section::Servers);
        let projects = toggles.then(|| {
            let pick = pick_list(self.projects.as_slice(), self.project.clone(), Message::Project).placeholder("Choose a project");
            pick.text_size(ts(T::Caption)).padding([sp(Sp::Xs), sp(Sp::S)]).width(width(LayoutRole::LabelColumn)).style(style::pick)
        });
        let search = text_input_filter(&self.filter);
        let header = column![tabs, row![search, projects].spacing(sp(Sp::S)).align_y(Alignment::Center)].spacing(sp(Sp::S));
        let body = match self.section {
            Section::Builtin => {
                let groups: Vec<_> = groups.into_iter().map(|g| self.group_view(g)).collect();
                if groups.is_empty() { label("No built in tool matches the filter", T::Label, Tone::Muted).into() } else { grid(groups, wide) }
            }
            Section::Servers => self.servers_view(servers, wide),
            Section::Hosts => self.hosts_view(hosts, wide),
            Section::Peers => self.peers_view(groups.into_iter().filter_map(|(_, _, tools)| tools.ok()).flatten(), servers),
        };
        let w = sp(Sp::Xs);
        let body = scrollable(container(body).padding(Padding::ZERO.top(w).bottom(sp(Sp::M)).right(sp(Sp::S)))).direction(scrollable::Direction::Vertical(scrollable::Scrollbar::new().width(w).scroller_width(w).spacing(w)));
        column![container(header).padding(Padding::ZERO.right(sp(Sp::S))), body.style(style::scrollbar(false)).height(Fill)].spacing(sp(Sp::M)).padding(Padding::ZERO.top(sp(Sp::S)).right(thin).left(sp(Sp::M))).into()
    }

    /// Whether the card under header `key` shows; every card shows while filtering.
    fn block_open(&self, key: &str) -> bool { self.filtering() || self.open_blocks.get(key).copied().unwrap_or(true) }

    /// A header that opens and closes its card (not while filtering), with `trailing` actions.
    fn block_header<'a>(&self, key: &str, title: String, count: usize, trailing: Option<Element<'a, Message>>) -> Element<'a, Message> {
        let (open, filtering) = (self.block_open(key), self.filtering());
        let chevron = (!filtering).then(|| tinted(if open { Icon::ChevronDown } else { Icon::ChevronRight }, T::Caption, Tone::Muted));
        let name = row![chevron, label(title, T::Caption, Tone::Normal).wrapping(text::Wrapping::None), label(count.to_string(), T::Caption, Tone::Faint)].spacing(sp(Sp::Xs)).align_y(Alignment::Center);
        let toggle = button(name).padding([sp(Sp::Xs), 0.0]).style(style::button(ButtonKind::Flat)).on_press_maybe((!filtering).then(|| Message::Block(key.to_owned(), !open)));
        row![toggle, space().width(Fill), trailing].spacing(sp(Sp::S)).align_y(Alignment::Center).into()
    }

    fn group_view<'a>(&'a self, (key, title, tools): (&'static str, String, Result<Vec<&'a ToolInfo>, String>)) -> Element<'a, Message> {
        let header = self.block_header(key, title, tools.as_ref().map_or(0, Vec::len), None);
        if !self.block_open(key) {
            return header;
        }
        let rows = match tools {
            Err(note) => vec![note_row(note)],
            Ok(tools) if tools.is_empty() => vec![note_row("No tools")],
            Ok(tools) => self.tool_rows(key, "", tools),
        };
        column![header, card(rows)].spacing(sp(Sp::Xs)).into()
    }

    /// The rows of list `key` (tools of `server`, empty for built in ones), cut to a preview while long.
    fn tool_rows<'a>(&'a self, key: &str, server: &str, tools: Vec<&'a ToolInfo>) -> Vec<Element<'a, Message>> {
        let (total, all_key) = (tools.len(), format!("{key}:all"));
        let all = self.filtering() || total <= COLLAPSE_AT || self.open_blocks.get(&all_key).copied().unwrap_or(false);
        let mut rows: Vec<_> = tools.into_iter().take(if all { total } else { PREVIEW }).map(|t| self.tool_row((server.to_owned(), t.name.clone()), t)).collect();
        if total > COLLAPSE_AT && !self.filtering() {
            let more = if all { "Show fewer".to_owned() } else { format!("Show all {total}") };
            rows.push(row_button(label(more, T::Caption, Tone::Muted).into(), Some(Message::Block(all_key, !all))));
        }
        rows
    }

    /// Checkbox, name, clipped description and detail dots; a click opens the whole description and details.
    fn tool_row<'a>(&'a self, id: ToolId, info: &'a ToolInfo) -> Element<'a, Message> {
        let expanded = self.expanded.as_ref() == Some(&id);
        let toggle = { let id = id.clone(); move |on| Message::Toggle(vec![id.clone()], on) };
        let dots = (!info.details.is_empty()).then(|| row(info.details.iter().map(|d| status_dot(detail_tone(d.state)))).spacing(sp(Sp::Xs)).align_y(Alignment::Center));
        let line = row![
            checkbox(self.enabled(&id)).size(ts(T::Body)).style(style::check).on_toggle(toggle),
            label(info.name.as_str(), T::Label, Tone::Normal).wrapping(text::Wrapping::None),
            clipped(label(info.description.as_str(), T::Caption, Tone::Muted).wrapping(text::Wrapping::None)),
            dots,
            tinted(if expanded { Icon::ChevronUp } else { Icon::ChevronDown }, T::Caption, Tone::Muted),
        ];
        let details = expanded.then(|| {
            let details = info.details.iter().map(|d| {
                let name = label(d.label.as_str(), T::Caption, Tone::Normal).width(width(LayoutRole::LabelColumn) * 0.7);
                row![status_dot(detail_tone(d.state)), name, label(d.text.as_str(), T::Caption, Tone::Muted)].spacing(sp(Sp::S)).align_y(Alignment::Center).into()
            });
            let content = Column::new().push(label(info.description.as_str(), T::Caption, Tone::Muted)).extend(details).spacing(sp(Sp::Xs));
            container(content).padding(Padding::ZERO.right(sp(Sp::M)).bottom(sp(Sp::M)).left(sp(Sp::Xl) + sp(Sp::S))).width(Fill)
        });
        column![row_button(line.spacing(sp(Sp::S)).align_y(Alignment::Center).into(), Some(Message::Expand(id))), details].into()
    }

    fn servers_view<'a>(&'a self, servers: Vec<(&'a Server, Vec<&'a ToolInfo>)>, wide: bool) -> Element<'a, Message> {
        let actions = row![ghost("Add server", Some(Icon::Plus)).on_press(Message::FormOpen(true)), action("Import", Message::ImportScan)].spacing(sp(Sp::Xs) / 2.0);
        let header = row![label("Servers", T::Caption, Tone::Muted), label(servers.len().to_string(), T::Caption, Tone::Faint), space().width(Fill), actions].spacing(sp(Sp::Xs)).align_y(Alignment::Center);
        let empty = servers.is_empty().then(|| card([note_row(if self.filtering() { "No server matches the filter" } else { "No MCP servers" })]));
        let add = self.server_form.as_ref().map(|f| {
            let kind = |label: &'static str, http: bool| button(text(label).size(ts(T::Caption))).padding([sp(Sp::Xs), sp(Sp::S)]).style(style::button(ButtonKind::Tab { active: f.http == http })).on_press(Message::FormKind(http));
            let kinds = row![kind("stdio", false), kind("HTTP", true)].spacing(sp(Sp::Xs) / 2.0);
            form_card("Add server", Some(kinds.into()), form_view(f, &f.errors, |k, v| Message::FormEdit(true, k, v), None), "Add", Message::FormSubmit(true), Message::FormCancel(true))
        });
        let cards = grid(servers.into_iter().map(|(s, tools)| self.server_view(s, tools)).collect(), wide);
        column![header, add, self.import_view(), empty, cards].spacing(sp(Sp::S)).into()
    }

    /// Name and status (which open and close the tools), transport and controls, then tools.
    fn server_view<'a>(&'a self, s: &'a Server, tools: Vec<&'a ToolInfo>) -> Element<'a, Message> {
        let (name, key) = (s.name.as_str(), format!("server:{}", s.name));
        let (open, filtering) = (self.block_open(&key), self.filtering());
        let (tone, status) = match &s.status {
            Status::Running => (Tone::Ok, "running".to_owned()),
            Status::Starting => (Tone::Muted, "starting".to_owned()),
            Status::Stopped => (Tone::Muted, "stopped".to_owned()),
            Status::Error(e) => (Tone::Danger, format!("error: {e}")),
        };
        let kind = if s.hosted { "app" } else if s.surface { "surface" } else { "" };
        let chevron = (!filtering).then(|| tinted(if open { Icon::ChevronUp } else { Icon::ChevronDown }, T::Caption, Tone::Muted));
        let status = clipped(label(status, T::Caption, tone).wrapping(text::Wrapping::None).width(Fill).align_x(Alignment::End));
        let title = row![status_dot(tone), text(name).size(ts(T::Label)).font(BOLD).wrapping(text::Wrapping::None), label(kind, T::Caption, Tone::Faint), status, label(s.tools.len().to_string(), T::Caption, Tone::Faint), chevron];
        let title = row_button(title.spacing(sp(Sp::S)).align_y(Alignment::Center).into(), (!filtering).then(|| Message::Block(key.clone(), !open)));
        let running = matches!(s.status, Status::Running | Status::Starting);
        let act = |l: &'a str, a: ServerAction, on: bool| ghost(l, None).on_press_maybe(on.then(|| Message::Server(name.to_owned(), a)));
        let all = s.tools.iter().filter(|t| self.settings.mcp_tool_enabled(name, &t.name)).count();
        let state = match all { n if n == s.tools.len() => "on", 0 => "off", _ => "mixed" };
        let toggle = ghost(format!("Tools: {state}"), None).on_press(Message::ServerToggled(name.to_owned()));
        // App hosted servers run with the app; only their tools toggle.
        let controls = (!s.hosted).then(|| row![act("Start", ServerAction::Start, !running), act("Stop", ServerAction::Stop, running), act("Restart", ServerAction::Restart, running), act("Remove", ServerAction::Remove, true).style(style::button(ButtonKind::Danger))]);
        let transport = match &s.transport {
            McpTransport::Stdio { command, args, .. } => std::iter::once(command).chain(args).cloned().collect::<Vec<_>>().join(" "),
            McpTransport::Http { url, .. } => url.clone(),
        };
        let transport = text(transport).size(ts(T::Caption)).style(style::text(Tone::Faint)).font(Font::MONOSPACE).wrapping(text::Wrapping::WordOrGlyph);
        let below = column![transport, row![toggle, controls].spacing(sp(Sp::Xs) / 2.0)].spacing(sp(Sp::Xs) / 2.0);
        let head = column![title, container(below).padding(Padding::ZERO.right(sp(Sp::Xs)).bottom(sp(Sp::Xs)).left(sp(Sp::M))).width(Fill)];
        let rows = match (open, tools.is_empty()) {
            (false, _) => vec![],
            (true, true) => vec![note_row("No tools declared")],
            (true, false) => self.tool_rows(&key, name, tools),
        };
        card(std::iter::once(head.into()).chain(rows))
    }

    fn import_view(&self) -> Option<Element<'_, Message>> {
        let entries = self.imports.as_ref()?;
        let header = row![text("Import from .claude, .cursor, .codex").size(ts(T::Label)).font(BOLD), space().width(Fill), ghost("Close", Some(Icon::X)).on_press(Message::ImportClose)].align_y(Alignment::Center);
        let note = match (self.scanning, entries.is_empty()) {
            (true, _) => Some(note_row("Scanning...")),
            (false, true) => Some(note_row("No server configs found")),
            _ => None,
        };
        let rows = entries.iter().enumerate().map(|(i, e)| {
            let exists = self.servers.iter().any(|s| s.name == e.found.name);
            let status = match &e.outcome {
                None => exists.then(|| label("already registered".to_owned(), T::Caption, Tone::Warn)),
                Some(Outcome::Imported(_)) => Some(label("imported".to_owned(), T::Caption, Tone::Ok)),
                Some(Outcome::Duplicate { existing }) => Some(label(format!("skipped: already registered as {existing}"), T::Caption, Tone::Muted)),
                Some(Outcome::Unsupported { reason }) => Some(label(format!("failed: {reason}"), T::Caption, Tone::Danger)),
            };
            let source = clipped(label(format!("{} {}", app_label(e.found.app), e.found.file.display()), T::Caption, Tone::Faint).wrapping(text::Wrapping::None));
            let line = row![checkbox(e.selected).size(ts(T::Body)).style(style::check).on_toggle(move |on| Message::ImportSelect(i, on)), label(e.found.name.as_str(), T::Label, Tone::Normal).wrapping(text::Wrapping::None), source, status];
            container(line.spacing(sp(Sp::S)).align_y(Alignment::Center)).padding(row_pad()).width(Fill).into()
        });
        let submit = primary("Import selected", entries.iter().any(|e| e.selected).then_some(Message::ImportSubmit));
        let head = container(header).padding(pad_y(Sp::Xs).right(sp(Sp::Xs) / 2.0).left(sp(Sp::M))).into();
        Some(card(std::iter::once(head).chain(note).chain(rows).chain([container(submit).padding(row_pad()).into()])))
    }

    fn hosts_view<'a>(&'a self, hosts: Vec<(&'a String, &'a RemoteHost)>, wide: bool) -> Element<'a, Message> {
        let prompts = (!self.prompts.is_empty()).then(|| {
            let head = row![label("Waiting for you", T::Caption, Tone::Warn), label(self.prompts.len().to_string(), T::Caption, Tone::Faint)].spacing(sp(Sp::Xs));
            Column::new().push(head).extend(self.prompts.iter().map(prompt_card)).spacing(sp(Sp::Xs))
        });
        let add = self.host_form.as_ref().map(|f| form_card("Add host", None, form_view(f, &f.errors, |k, v| Message::FormEdit(false, k, v), None), "Add", Message::FormSubmit(false), Message::FormCancel(false)));
        let actions = row![action("Import from ssh config", Message::ImportSshHosts), ghost("Add host", Some(Icon::Plus)).on_press(Message::FormOpen(false))].spacing(sp(Sp::Xs) / 2.0);
        let header = self.block_header("hosts", "Hosts".to_owned(), hosts.len(), Some(actions.into()));
        let list = self.block_open("hosts").then(|| if hosts.is_empty() { card([note_row("No remote hosts")]) } else { card(hosts.into_iter().map(|(alias, h)| self.host_view(alias, h, wide))) });
        column![prompts, add, header, list].spacing(sp(Sp::S)).into()
    }

    /// Alias and address, the limits in a line and the actions; the limits editor and audit log open under it.
    fn host_view<'a>(&'a self, alias: &'a str, host: &'a RemoteHost, wide: bool) -> Element<'a, Message> {
        let user = host.user.as_ref().map_or(String::new(), |u| format!("{u}@"));
        let target = format!("{user}{}{}{}", host.host, host.port.map_or(String::new(), |p| format!(":{p}")), host.proxy_jump.as_ref().map_or(String::new(), |j| format!(" via {j}")));
        let paths = if host.allowed_paths.is_empty() { "no paths".to_owned() } else { host.allowed_paths.join(", ") };
        let flags = [(host.read_only, "read only", "read write"), (host.commands, "commands allowed", "no commands"), (host.auto_approve, "runs without asking", "asks first")].map(|(on, yes, no)| if on { yes } else { no });
        let summary = clipped(label(format!("{} · {paths}", flags.join(" · ")), T::Caption, Tone::Faint).wrapping(text::Wrapping::None));
        let actions = row![action("Edit limits", Message::EditLimits(alias.into())), action("Terminal", Message::OpenShell(alias.into())), action("Audit log", Message::ShowAudit(alias.into()))];
        let actions = actions.push(action("Remove", Message::RemoveHost(alias.into())).style(style::button(ButtonKind::Danger))).spacing(sp(Sp::Xs) / 2.0);
        let target = clipped(text(target).size(ts(T::Caption)).style(style::text(Tone::Muted)).font(Font::MONOSPACE).wrapping(text::Wrapping::None));
        let name = row![text(alias).size(ts(T::Label)).font(BOLD).wrapping(text::Wrapping::None), target].spacing(sp(Sp::S)).align_y(Alignment::Center);
        let head: Element<'a, Message> = if wide { column![row![name, actions].spacing(sp(Sp::S)).align_y(Alignment::Center), summary].into() } else { column![name, summary, actions].into() };
        let editor = self.limits.as_ref().filter(|l| l.alias == alias).map(|l| {
            let check = |on, s, index| checkbox(on).label(s).size(ts(T::Body)).text_size(ts(T::Caption)).spacing(sp(Sp::S)).style(style::check).on_toggle(move |v| Message::Limit(index, v));
            let paths = list_editor(&l.host.allowed_paths, Clone::clone, Message::RemovePath, None, &l.path, Message::LimitPath, Message::AddPath);
            let flags = row![check(l.host.read_only, "Read only", 0), check(l.host.commands, "Commands allowed", 1)].spacing(sp(Sp::L));
            let error = l.error.map(|e| label(e, T::Caption, Tone::Danger));
            let buttons = row![primary("Save", Some(Message::SaveLimits)), action("Cancel", Message::CancelLimits)].spacing(sp(Sp::S));
            inset(column![flags, check(l.host.auto_approve, "Run writes and commands without asking", 2), label("Allowed paths", T::Caption, Tone::Muted), paths, error, buttons].spacing(sp(Sp::S)))
        });
        let audit = self.audit.as_ref().filter(|(h, _)| h == alias).map(|(_, rows)| inset(audit_log(rows)));
        column![container(head).padding(pad_y(Sp::Xs).right(sp(Sp::Xs)).left(sp(Sp::M))), editor, audit].into()
    }

    /// Which tools each peer's grant allows, over every listed tool (filtered).
    fn peers_view<'a>(&'a self, builtin: impl Iterator<Item = &'a ToolInfo>, servers: Vec<(&'a Server, Vec<&'a ToolInfo>)>) -> Element<'a, Message> {
        let choices: Vec<PeerChoice> = std::iter::once(PeerChoice(None, "All peers".to_owned())).chain(self.peers.iter().map(|p| PeerChoice(Some(p.key.clone()), p.name.clone()))).collect();
        let selected = choices.iter().find(|c| c.0 == self.peer_filter).cloned();
        let pick = pick_list(choices, selected, |c| Message::PeerFilter(c.0)).text_size(ts(T::Caption)).padding([sp(Sp::Xs), sp(Sp::S)]).style(style::pick);
        let header = row![label("Tools each peer's grant allows", T::Caption, Tone::Muted).width(Fill), pick].spacing(sp(Sp::S)).align_y(Alignment::Center);
        let peers: Vec<_> = self.peers.iter().filter(|p| self.peer_filter.as_ref().is_none_or(|k| &p.key == k)).collect();
        if peers.is_empty() {
            return column![header, card([note_row("No peers")])].spacing(sp(Sp::S)).into();
        }
        let builtin = builtin.map(|t| (String::new(), t.name.clone()));
        let mcp = servers.into_iter().flat_map(|(s, tools)| tools.into_iter().map(move |t| (s.name.clone(), t.name.clone())));
        let column_width = width(LayoutRole::LabelColumn) / 2.0;
        let head = row![label("Tool", T::Caption, Tone::Muted).width(Fill)].extend(peers.iter().map(|p| label(p.name.as_str(), T::Caption, Tone::Muted).wrapping(text::Wrapping::None).width(column_width).into()));
        let mut items = vec![container(head.spacing(sp(Sp::S))).padding(row_pad()).width(Fill).into()];
        for tool in builtin.chain(mcp) {
            let allowed: Vec<bool> = peers.iter().map(|p| if tool.0.is_empty() { p.builtin } else { p.tools.contains(&tool) }).collect();
            if self.peer_filter.is_some() && !allowed.contains(&true) {
                continue;
            }
            let name = if tool.0.is_empty() { tool.1 } else { format!("{} / {}", tool.0, tool.1) };
            let cells = allowed.into_iter().map(|a| if a { label("allowed", T::Caption, Tone::Ok) } else { label("no", T::Caption, Tone::Faint) }.width(column_width).into());
            items.push(container(row![clipped(label(name, T::Caption, Tone::Normal).wrapping(text::Wrapping::None))].extend(cells).spacing(sp(Sp::S))).padding(Padding::from([sp(Sp::Xs), sp(Sp::M)])).width(Fill).into());
        }
        if items.len() == 1 {
            items.push(note_row("No tools"));
        }
        column![header, card(items)].spacing(sp(Sp::S)).into()
    }
}

/// The peers picker's entry: a peer key (`None` for all) and its name.
#[derive(Clone, Debug, PartialEq, Eq)]
struct PeerChoice(Option<String>, String);

impl std::fmt::Display for PeerChoice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str(&self.1) }
}

fn text_input_filter(filter: &str) -> iced::widget::TextInput<'_, Message> {
    iced::widget::text_input("Filter tools, servers and hosts", filter).on_input(Message::Filter).size(ts(T::Label)).style(style::input).padding([sp(Sp::Xs), sp(Sp::S)]).width(Fill)
}

/// A host's audit log, newest first, in a scroll area of its own.
fn audit_log(rows: &[AuditRecord]) -> Element<'_, Message> {
    let header = row![label("Audit log", T::Caption, Tone::Muted), label(rows.len().to_string(), T::Caption, Tone::Faint), space().width(Fill), ghost("Close", Some(Icon::X)).on_press(Message::CloseAudit)].spacing(sp(Sp::Xs)).align_y(Alignment::Center);
    if rows.is_empty() {
        return column![header, label("No entries", T::Caption, Tone::Faint)].spacing(sp(Sp::Xs)).into();
    }
    let entries = rows.iter().enumerate().map(|(i, e)| {
        let outcome = if e.detail.is_empty() { e.outcome.as_str().to_owned() } else { format!("{}: {}", e.outcome.as_str(), e.detail) };
        let ok = e.outcome == loa_remote::Outcome::Ok;
        let what = row![label(e.action.as_str(), T::Caption, Tone::Normal), clipped(text(e.target.as_str()).size(ts(T::Caption)).font(Font::MONOSPACE).wrapping(text::Wrapping::None)), label(remote::utc(e.at), T::Caption, Tone::Faint)].spacing(sp(Sp::S));
        let how = row![clipped(label(outcome, T::Caption, if ok { Tone::Ok } else { Tone::Danger }).wrapping(text::Wrapping::None)), label(e.session_id.as_str(), T::Caption, Tone::Faint)].spacing(sp(Sp::S));
        column![(i > 0).then(|| rule::horizontal(1).style(style::rule)), what, how].spacing(sp(Sp::Xs) / 2.0).into()
    });
    let log = scrollable(container(Column::with_children(entries).spacing(sp(Sp::Xs))).padding(Padding::ZERO.right(sp(Sp::S)))).style(style::scrollbar(false)).height(Shrink);
    column![header, container(log).max_height(width(LayoutRole::MinHeight))].spacing(sp(Sp::Xs)).into()
}

/// A host key or approval question with its answers.
fn prompt_card(p: &PromptView) -> Element<'_, Message> {
    let answers = remote::decision_options(&p.prompt).1.iter().map(|value| {
        let danger = matches!(*value, remote::REJECT | loa_core::answer::DENY);
        let shown = match *value {
            loa_core::answer::ALLOW_ONCE => "Allow once",
            loa_core::answer::ALLOW_SESSION => "Allow for session",
            loa_core::answer::DENY => "Deny",
            other => other,
        };
        let answer = action(shown, Message::AnswerPrompt(p.id, *value));
        (if danger { answer.style(style::button(ButtonKind::Danger)) } else { answer }).into()
    });
    let title = row![tinted(Icon::TriangleAlert, T::Caption, Tone::Warn), text(remote::title(&p.prompt)).size(ts(T::Label))].spacing(sp(Sp::S)).align_y(Alignment::Center);
    let body = text(remote::body(&p.prompt)).size(ts(T::Caption)).font(Font::MONOSPACE).style(style::text(Tone::Muted));
    container(column![title, body, row(answers).spacing(sp(Sp::Xs) / 2.0)].spacing(sp(Sp::Xs))).padding(sp(Sp::M)).width(Fill).style(style::container(Surface::Attention)).into()
}

fn detail_tone(state: DetailState) -> Tone { [Tone::Ok, Tone::Muted, Tone::Danger][state as usize] }

fn row_pad() -> Padding { Padding::from([sp(Sp::S), sp(Sp::M)]) }

/// A full-width row button, disabled without `on`.
fn row_button(content: Element<'_, Message>, on: Option<Message>) -> Element<'_, Message> {
    button(content).padding(row_pad()).width(Fill).style(style::button(ButtonKind::Row { selected: false })).on_press_maybe(on).into()
}

/// Rows in a card with a divider between each two.
fn card<'a>(rows: impl IntoIterator<Item = Element<'a, Message>>) -> Element<'a, Message> {
    let mut content = column![];
    for (i, item) in rows.into_iter().enumerate() {
        content = content.push((i > 0).then(|| container(rule::horizontal(1).style(style::rule)).padding(pad_x(Sp::Xs)))).push(item);
    }
    container(content).padding(sp(Sp::Xs)).width(Fill).style(style::container(Surface::Card)).into()
}

/// A form in a card: a bold title, the content, then Submit and Cancel.
fn form_card<'a>(title: &'a str, trailing: Option<Element<'a, Message>>, content: Element<'a, Message>, submit: &'a str, on_submit: Message, on_cancel: Message) -> Element<'a, Message> {
    let head = row![text(title).size(ts(T::Label)).font(BOLD), space().width(Fill), trailing].align_y(Alignment::Center);
    let buttons = row![primary(submit, Some(on_submit)), action("Cancel", on_cancel)].spacing(sp(Sp::S));
    crate::kit::widgets::card(column![head, content, buttons].spacing(sp(Sp::S))).width(Fill).into()
}

/// An editor or log opened under a row.
fn inset<'a>(content: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    container(container(content).padding(sp(Sp::M)).width(Fill).style(style::container(Surface::Well))).padding(Padding::ZERO.bottom(sp(Sp::Xs))).into()
}

/// Cards in two columns when `wide`, else stacked.
fn grid(items: Vec<Element<'_, Message>>, wide: bool) -> Element<'_, Message> {
    if !wide {
        return column(items).spacing(sp(Sp::L)).into();
    }
    let (mut items, mut rows) = (items.into_iter(), column![].spacing(sp(Sp::L)));
    while let Some(first) = items.next() {
        let second = items.next().unwrap_or_else(|| space().width(Fill).into());
        rows = rows.push(row![container(first).width(Fill), container(second).width(Fill)].spacing(sp(Sp::L)).align_y(Alignment::Start));
    }
    rows.into()
}

/// A muted line in a card, for empty states and progress.
fn note_row<'a>(s: impl text::IntoFragment<'a>) -> Element<'a, Message> { container(label(s, T::Label, Tone::Muted)).padding(row_pad()).width(Fill).into() }

/// Content taking the rest of a line, cut at its edge.
fn clipped<'a>(content: impl Into<Element<'a, Message>>) -> Element<'a, Message> { container(content).width(Fill).clip(true).into() }

fn status_dot<'a>(tone: Tone) -> Element<'a, Message> {
    let d = sp(Sp::Xs) * 1.5;
    container(space().width(d).height(d)).style(style::fill(tone.role(), tokens().radius(RadiusRole::Dot))).into()
}

/// A primary caption button.
fn primary(s: &str, on: Option<Message>) -> button::Button<'_, Message> {
    button(text(s).size(ts(T::Caption))).padding([sp(Sp::Xs), sp(Sp::M)]).style(style::button(ButtonKind::Primary)).on_press_maybe(on)
}
