use crate::tools::StateAccess as _;
use std::collections::BTreeMap;

use iced::widget::{Column, button, column, container, responsive, row, rule, scrollable::{Direction, Scrollbar}, space, text};
use iced::{Alignment, Element, Fill, Font, Padding, Shrink, font};
use omgui_app::host_prompts;
use omgui_contracts_account::McpTransport;
use omgui_harness::plugins::{self as harness, ActionKind, Capability, ComponentKind, COMPONENT_KINDS, Plugin};
use omgui_mcp::import::Outcome;
use omgui_mcp::{ServerSpec, Status};
use omgui_remote::{AuditRecord, PromptView};
use omgui_sandbox::Availability;
use omgui_settings::app::RemoteHost;

use super::{Limits, Msg, OMP, Section, Server, ServerAction, State, ToolId, ToolInfo, remote};
use omgui_ui_core::app::{App, Message};
use omgui_ui_kit::icons::{Icon, tinted};
use omgui_ui_kit::style::{self, ButtonKind, Surface, Tone};
use omgui_ui_kit::theme::{LayoutRole, SpaceRole as Sp, TextRole as T, pad_x, pad_y, sp, tokens, width};
use omgui_ui_kit::widgets::{Field, Form, checkbox, code, dot, form_view, input, label, list_editor, plain, scrollable, select, spinner, tab_scroll};

const COLLAPSE_AT: usize = 8;
const PREVIEW: usize = 6;
/// The details error that means the bundle is not on this computer yet.
const UNKNOWN: &str = "Unknown until installed";
fn bold() -> iced::Font { Font { weight: font::Weight::Bold, ..tokens().font(T::Label) } }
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
fn m(msg: Msg) -> Message { Message::from(msg) }
#[derive(Clone, Debug)]
pub struct Draft { server: bool, pub http: bool, pub values: BTreeMap<&'static str, String>, pub errors: Errors }

impl Draft {
    pub fn new(server: bool) -> Self { Self { server, http: false, values: BTreeMap::new(), errors: Errors::new() } }
    fn value(&self, key: &str) -> &str { self.values.get(key).map_or("", |v| v.trim()) }
    pub fn submit<V>(&mut self, result: Result<V, Errors>) -> Option<V> { result.map_err(|errors| self.errors = errors).ok() }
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

pub fn server_spec<'a>(form: &Draft, mut existing: impl Iterator<Item = &'a str>) -> Result<ServerSpec, Errors> {
    let name = form.value("name");
    let name_error = if existing.any(|other| other == name) { Some("a server with this name already exists".to_owned()) } else { omgui_mcp::validate_name(name).err().map(|e| e.msg) };
    let transport = if form.http { omgui_mcp::http(form.value("url"), []).map_err(|e| ("url", e.msg)) } else {
        omgui_mcp::parse_command(form.value("command")).map_err(|e| ("command", e.msg))
    };
    match (name_error, transport) {
        (None, Ok(transport)) => Ok(ServerSpec { name: name.into(), enabled: true, transport }),
        (name, transport) => Err(name.map(|e| ("name", e)).into_iter().chain(transport.err()).collect()),
    }
}

pub fn host(form: &Draft, existing: &BTreeMap<String, RemoteHost>) -> Result<(String, RemoteHost), Errors> {
    let [alias, hostname, user, port] = ["alias", "hostname", "user", "port"].map(|k| form.value(k));
    let word = |v: &str| if v.is_empty() { Some(EMPTY) } else { v.contains(char::is_whitespace).then_some(WHITESPACE) };
    let port = (!port.is_empty()).then(|| port.parse::<u16>().ok().filter(|&p| p != 0).ok_or(BAD_PORT)).transpose();
    let alias_error = word(alias).or_else(|| existing.contains_key(alias).then_some("a host with this alias already exists"));
    let errors: Errors = [("alias", alias_error), ("hostname", word(hostname)), ("user", word(user).filter(|_| !user.is_empty())), ("port", port.err())]
        .into_iter().filter_map(|(k, e)| Some((k, e?.to_owned()))).collect();
    if !errors.is_empty() { return Err(errors); }
    let user = (!user.is_empty()).then(|| user.to_owned());
    let host = RemoteHost { host: hostname.into(), user, port: port.ok().flatten(), proxy_jump: None, allowed_paths: Vec::new(), read_only: true, commands: false, auto_approve: false };
    Ok((alias.to_owned(), host))
}

pub fn add_path(limits: &mut Limits) {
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

pub fn view(app: &App) -> Element<'_, Message> { responsive(move |size| layout(app, size.width >= width(LayoutRole::DetachWidth))).into() }

impl State {
    fn hit(&self, text: &str) -> bool {
        let query = self.query.as_bytes();
        query.is_empty() || if text.is_ascii() && self.query.is_ascii() { text.as_bytes().windows(query.len()).any(|w| w.eq_ignore_ascii_case(query)) } else { text.to_lowercase().contains(&self.query) }
    }
    fn tool_hit(&self, tool: &ToolInfo) -> bool { self.hit(&tool.name) || self.hit(&tool.description) }
    fn filtering(&self) -> bool { !self.query.is_empty() }
    fn block_open(&self, key: &str) -> bool { self.filtering() || self.open_blocks.get(key).copied().unwrap_or(true) }
}

fn groups(app: &App) -> Vec<(&'static str, String, Result<Vec<ToolInfo>, String>)> {
    let (t, harnesses) = (&app.tools(), &app.services.harnesses);
    let harness = omgui_ui_session::harness::current(app);
    let title = harness.map_or_else(|| "Harness tools".into(), |id| format!("Harness tools · {}", harnesses.label(id)));
    let harness: Result<Vec<ToolInfo>, String> = match harness {
        None => Err("No harness is available".to_owned()),
        Some(OMP) => match &t.omp_tools {
            Some(Ok(tools)) => Ok(tools.iter().filter(|x| t.tool_hit(x)).cloned().collect()),
            Some(Err(error)) => Err(format!("Can't read omp's tools: {error}")),
            None if t.omp_loading || super::omp(app).is_some() => Err("Reading omp's tools…".to_owned()),
            None => Err("omp isn't installed here".to_owned()),
        },
        Some(id) => Err(format!("{} doesn't report its built in tools to the app", harnesses.label(id))),
    };
    let own = Ok(super::app_tools(app).into_iter().filter(|x| t.tool_hit(x)).collect());
    let groups = [("harness", title, harness), ("app", "App tools".to_owned(), own)];
    groups.into_iter().filter(|(_, _, tools)| !t.filtering() || tools.as_ref().is_ok_and(|tools| !tools.is_empty())).collect()
}

fn shown_servers(t: &State) -> Vec<(&Server, Vec<&ToolInfo>)> {
    let servers = t.servers.iter().map(|s| {
        let all = t.hit(&s.name);
        (s, all, s.tools.iter().filter(|x| all || t.tool_hit(x)).collect::<Vec<_>>())
    });
    servers.filter(|(_, all, tools)| *all || !tools.is_empty()).map(|(s, _, tools)| (s, tools)).collect()
}

fn layout(app: &App, wide: bool) -> Element<'_, Message> {
    let t = &app.tools();
    let (groups, servers) = (groups(app), shown_servers(t));
    let hosts: Vec<_> = t.hosts.iter().filter(|(alias, h)| t.hit(alias) || t.hit(&h.host)).collect();
    let hosts_label = if t.prompts.is_empty() { "Remote hosts".to_owned() } else { format!("Remote hosts ({})", t.prompts.len()) };
    let builtin = groups.iter().map(|(_, _, tools)| tools.as_ref().map_or(0, Vec::len)).sum();
    let sections = [(Section::Builtin, "Built in".to_owned(), builtin), (Section::Plugins, "Plugins".to_owned(), 0), (Section::Servers, "MCP servers".to_owned(), servers.len()), (Section::Hosts, hosts_label, hosts.len()), (Section::Peers, "Peers".to_owned(), t.peers.len())];
    let tabs = row(sections.into_iter().map(|(section, name, count)| {
        let active = section == t.section;
        let tone = if active { Tone::Normal } else if section == Section::Hosts && !t.prompts.is_empty() { Tone::Warn } else { Tone::Muted };
        let count = (count > 0).then(|| label(count.to_string(), T::Caption, Tone::Faint));
        let content = row![label(name, T::Label, tone).wrapping(text::Wrapping::None), count].spacing(sp(Sp::Xs)).align_y(Alignment::Center);
        button(content).padding([sp(Sp::Xs), sp(Sp::S)]).style(style::button(ButtonKind::Tab { active })).on_press(m(Msg::Section(section))).into()
    }));
    let thin = sp(Sp::Xs) / 2.0;
    let tabs = tab_scroll(tabs.spacing(sp(Sp::L)));
    let projects = matches!(t.section, Section::Builtin | Section::Servers).then(|| {
        select(t.projects.as_slice(), t.project.clone(), |p| m(Msg::Project(p)), T::Caption,
            |pick| pick.placeholder("Choose a project").width(width(LayoutRole::LabelColumn)))
    });
    let search = input("Filter tools, plugins, servers and hosts", &t.filter, T::Label, [sp(Sp::Xs), sp(Sp::S)]).on_input(|f| m(Msg::Filter(f))).width(Fill);
    let header = column![tabs, row![search, projects].spacing(sp(Sp::S)).align_y(Alignment::Center)].spacing(sp(Sp::S));
    let body = match t.section {
        Section::Builtin => {
            let groups: Vec<_> = groups.into_iter().map(|g| group_view(t, g)).collect();
            if groups.is_empty() { label("No built in tool matches the filter", T::Label, Tone::Muted).into() } else { grid(groups, wide) }
        }
        Section::Servers => servers_view(t, servers, wide),
        Section::Plugins => plugins_view(app, wide),
        Section::Hosts => hosts_view(t, hosts, wide),
        Section::Peers => peers_view(t, groups.into_iter().filter_map(|(_, _, tools)| tools.ok()).flatten().map(|x| x.name).collect(), servers),
    };
    let w = sp(Sp::Xs);
    let body = scrollable(container(body).padding(Padding::ZERO.top(w).bottom(sp(Sp::M)).right(sp(Sp::S)))).direction(Direction::Vertical(Scrollbar::new().width(w).scroller_width(w).spacing(w)));
    column![container(header).padding(Padding::ZERO.right(sp(Sp::S))), body.height(Fill)].spacing(sp(Sp::M)).padding(Padding::ZERO.top(sp(Sp::S)).right(thin).left(sp(Sp::M))).into()
}

fn block_header<'a>(t: &State, key: &str, title: String, count: usize, trailing: Option<Element<'a, Message>>) -> Element<'a, Message> {
    let (open, filtering) = (t.block_open(key), t.filtering());
    let chevron = (!filtering).then(|| tinted(if open { Icon::ChevronDown } else { Icon::ChevronRight }, T::Caption, Tone::Muted));
    let name = row![chevron, label(title, T::Caption, Tone::Normal).wrapping(text::Wrapping::None), label(count.to_string(), T::Caption, Tone::Faint)].spacing(sp(Sp::Xs)).align_y(Alignment::Center);
    let toggle = button(name).padding([sp(Sp::Xs), 0.0]).style(style::button(ButtonKind::Flat)).on_press_maybe((!filtering).then(|| m(Msg::Block(key.to_owned(), !open))));
    row![toggle, space().width(Fill), trailing].spacing(sp(Sp::S)).align_y(Alignment::Center).into()
}

fn group_view(t: &State, (key, title, tools): (&'static str, String, Result<Vec<ToolInfo>, String>)) -> Element<'static, Message> {
    let header = block_header(t, key, title, tools.as_ref().map_or(0, Vec::len), None);
    if !t.block_open(key) { return header; }
    let rows = match tools {
        Err(note) => vec![note_row(note)],
        Ok(tools) if tools.is_empty() => vec![note_row("No tools")],
        Ok(tools) => tool_rows(t, key, "", tools.iter().collect()),
    };
    column![header, card(rows)].spacing(sp(Sp::Xs)).into()
}

fn tool_rows(t: &State, key: &str, server: &str, tools: Vec<&ToolInfo>) -> Vec<Element<'static, Message>> {
    let (total, all_key) = (tools.len(), format!("{key}:all"));
    let all = t.filtering() || total <= COLLAPSE_AT || t.open_blocks.get(&all_key).copied().unwrap_or(false);
    let mut rows: Vec<_> = tools.into_iter().take(if all { total } else { PREVIEW }).map(|x| tool_row(t, (server.to_owned(), x.name.clone()), x)).collect();
    if total > COLLAPSE_AT && !t.filtering() {
        let more = if all { "Show fewer".to_owned() } else { format!("Show all {total}") };
        rows.push(row_button(label(more, T::Caption, Tone::Muted).into(), Some(m(Msg::Block(all_key, !all)))));
    }
    rows
}

fn tool_row(t: &State, id: ToolId, info: &ToolInfo) -> Element<'static, Message> {
    let expanded = t.expanded.as_ref() == Some(&id);
    let toggle = { let id = id.clone(); move |on| m(Msg::Toggle(vec![id.clone()], on)) };
    let dots = (!info.details.is_empty()).then(|| row(info.details.iter().map(|d| dot(detail_tone(d.availability)))).spacing(sp(Sp::Xs)).align_y(Alignment::Center));
    let line = row![
        checkbox(t.enabled(&id), T::Label).on_toggle(toggle),
        label(info.name.clone(), T::Label, Tone::Normal).wrapping(text::Wrapping::None),
        clipped(label(info.description.clone(), T::Caption, Tone::Muted).wrapping(text::Wrapping::None)),
        dots,
        tinted(if expanded { Icon::ChevronUp } else { Icon::ChevronDown }, T::Caption, Tone::Muted),
    ];
    let details = expanded.then(|| {
        let details = info.details.iter().map(|d| {
            let name = label(omgui_ui_session::tool_info::kind_label(d.kind), T::Caption, Tone::Normal).width(width(LayoutRole::LabelColumn) * 0.7);
            row![dot(detail_tone(d.availability)), name, label(d.detail.clone(), T::Caption, Tone::Muted)].spacing(sp(Sp::S)).align_y(Alignment::Center).into()
        });
        let content = Column::new().push(label(info.description.clone(), T::Caption, Tone::Muted)).extend(details).spacing(sp(Sp::Xs));
        container(content).padding(Padding::ZERO.right(sp(Sp::M)).bottom(sp(Sp::M)).left(sp(Sp::Xl) + sp(Sp::S))).width(Fill)
    });
    column![row_button(line.spacing(sp(Sp::S)).align_y(Alignment::Center).into(), Some(m(Msg::Expand(id)))), details].into()
}

fn servers_view<'a>(t: &'a State, servers: Vec<(&'a Server, Vec<&'a ToolInfo>)>, wide: bool) -> Element<'a, Message> {
    let actions = row![ghost("Add server", Some(Icon::Plus)).on_press(m(Msg::FormOpen(true))), ghost("Import", None).on_press(m(Msg::ImportScan))].spacing(sp(Sp::Xs) / 2.0);
    let header = row![label("Servers", T::Caption, Tone::Muted), label(servers.len().to_string(), T::Caption, Tone::Faint), space().width(Fill), actions].spacing(sp(Sp::Xs)).align_y(Alignment::Center);
    let empty = servers.is_empty().then(|| card([note_row(if t.filtering() { "No server matches the filter" } else { "No MCP servers" })]));
    let add = t.server_form.as_ref().map(|f| {
        let draft = &f.draft;
        let kind = |name: &'static str, http: bool| button(plain(name, T::Caption)).padding([sp(Sp::Xs), sp(Sp::S)])
            .style(style::button(ButtonKind::Tab { active: draft.http == http }))
            .on_press_maybe((!f.connecting).then(|| m(Msg::FormKind(http))));
        let kinds = row![kind("stdio", false), kind("HTTP", true)].spacing(sp(Sp::Xs) / 2.0);
        let content = if f.connecting {
            column(draft.fields().iter().map(|field| label(draft.get(field.key), T::Label, Tone::Muted).into()))
                .push(label("Connecting…", T::Caption, Tone::Muted)).spacing(sp(Sp::S)).into()
        } else {
            column![
                form_view(draft, &draft.errors, |k, v| m(Msg::FormEdit(true, k, v)), None),
                f.error.as_ref().map(|error| label(error, T::Caption, Tone::Danger)),
            ].spacing(sp(Sp::S)).into()
        };
        form_card("Add server", Some(kinds.into()), content, (!t.adding_server).then_some(Msg::FormSubmit(true)),
            if f.connecting { "Close" } else { "Cancel" }, Msg::FormCancel(true))
    });
    let cards = grid(servers.into_iter().map(|(s, tools)| server_view(t, s, tools)).collect(), wide);
    column![header, add, import_view(t), empty, cards].spacing(sp(Sp::S)).into()
}

fn server_view<'a>(t: &'a State, s: &'a Server, tools: Vec<&'a ToolInfo>) -> Element<'a, Message> {
    let (name, key) = (s.name.as_str(), format!("server:{}", s.name));
    let (open, filtering) = (t.block_open(&key), t.filtering());
    let (tone, status) = match &s.status {
        Status::Running => (Tone::Ok, "running".to_owned()),
        Status::Starting => (Tone::Muted, "starting".to_owned()),
        Status::Stopped => (Tone::Muted, "stopped".to_owned()),
        Status::Error(e) => (Tone::Danger, format!("error: {e}")),
    };
    let kind = if s.hosted { "app" } else if s.surface { "surface" } else { "" };
    let chevron = (!filtering).then(|| tinted(if open { Icon::ChevronUp } else { Icon::ChevronDown }, T::Caption, Tone::Muted));
    let status = clipped(label(status, T::Caption, tone).wrapping(text::Wrapping::None).width(Fill).align_x(Alignment::End));
    let title = row![dot(tone), plain(name, T::Label).font(bold()).wrapping(text::Wrapping::None), label(kind, T::Caption, Tone::Faint), status, label(s.tools.len().to_string(), T::Caption, Tone::Faint), chevron];
    let title = row_button(title.spacing(sp(Sp::S)).align_y(Alignment::Center).into(), (!filtering).then(|| m(Msg::Block(key.clone(), !open))));
    let running = matches!(s.status, Status::Running | Status::Starting);
    let act = |l: &'a str, a: ServerAction, on: bool| ghost(l, None).on_press_maybe(on.then(|| m(Msg::Server(name.to_owned(), a))));
    let state = match s.tools.iter().filter(|x| t.settings.mcp_tool_enabled(name, &x.name)).count() { n if n == s.tools.len() => "on", 0 => "off", _ => "mixed" };
    let toggle = ghost(format!("Tools: {state}"), None).on_press(m(Msg::ServerToggled(name.to_owned())));
    let controls = (!s.hosted).then(|| row![act("Start", ServerAction::Start, !running), act("Stop", ServerAction::Stop, running), act("Restart", ServerAction::Restart, running), act("Remove", ServerAction::Remove, true).style(style::button(ButtonKind::Danger))]);
    let transport = match &s.transport {
        McpTransport::Stdio { command, args, .. } => std::iter::once(command).chain(args).cloned().collect::<Vec<_>>().join(" "),
        McpTransport::Http { url, .. } => url.clone(),
    };
    let transport = label(transport, T::Caption, Tone::Faint).font(tokens().font(T::Mono)).wrapping(text::Wrapping::WordOrGlyph);
    let below = column![transport, row![toggle, controls].spacing(sp(Sp::Xs) / 2.0)].spacing(sp(Sp::Xs) / 2.0);
    let head = column![title, container(below).padding(Padding::ZERO.right(sp(Sp::Xs)).bottom(sp(Sp::Xs)).left(sp(Sp::M))).width(Fill)];
    let rows = match (open, tools.is_empty()) {
        (false, _) => vec![],
        (true, true) => vec![note_row("No tools declared")],
        (true, false) => tool_rows(t, &key, name, tools),
    };
    card(std::iter::once(head.into()).chain(rows))
}

fn import_view(t: &State) -> Option<Element<'_, Message>> {
    let entries = t.imports.as_ref()?;
    let header = row![plain("Import from .claude, .cursor, .codex", T::Label).font(bold()), space().width(Fill), ghost("Close", Some(Icon::X)).on_press(m(Msg::ImportClose))].align_y(Alignment::Center);
    let note = match (t.scanning, entries.is_empty()) {
        (true, _) => Some(note_row("Scanning...")),
        (false, true) => Some(note_row("No server configs found")),
        _ => None,
    };
    let rows = entries.iter().enumerate().map(|(i, e)| {
        let exists = t.servers.iter().any(|s| s.name == e.found.name);
        let status = match &e.outcome {
            None => exists.then(|| label("already registered".to_owned(), T::Caption, Tone::Warn)),
            Some(Outcome::Imported(_)) => Some(label("imported".to_owned(), T::Caption, Tone::Ok)),
            Some(Outcome::Duplicate { existing }) => Some(label(format!("skipped: already registered as {existing}"), T::Caption, Tone::Muted)),
            Some(Outcome::Unsupported { reason }) => Some(label(format!("failed: {reason}"), T::Caption, Tone::Danger)),
        };
        let app = match e.found.app { omgui_mcp::import::App::Claude => ".claude", omgui_mcp::import::App::Cursor => ".cursor", omgui_mcp::import::App::Codex => ".codex" };
        let source = clipped(label(format!("{app} {}", e.found.file.display()), T::Caption, Tone::Faint).wrapping(text::Wrapping::None));
        let line = row![checkbox(e.selected, T::Label).on_toggle(move |on| m(Msg::ImportSelect(i, on))), label(e.found.name.as_str(), T::Label, Tone::Normal).wrapping(text::Wrapping::None), source, status];
        container(line.spacing(sp(Sp::S)).align_y(Alignment::Center)).padding(row_pad()).width(Fill).into()
    });
    let submit = primary("Import selected", entries.iter().any(|e| e.selected).then_some(Msg::ImportSubmit));
    let head = container(header).padding(pad_y(Sp::Xs).right(sp(Sp::Xs) / 2.0).left(sp(Sp::M))).into();
    Some(card(std::iter::once(head).chain(note).chain(rows).chain([container(submit).padding(row_pad()).into()])))
}

fn hosts_view<'a>(t: &'a State, hosts: Vec<(&'a String, &'a RemoteHost)>, wide: bool) -> Element<'a, Message> {
    let prompts = (!t.prompts.is_empty()).then(|| {
        let head = row![label("Waiting for you", T::Caption, Tone::Warn), label(t.prompts.len().to_string(), T::Caption, Tone::Faint)].spacing(sp(Sp::Xs));
        Column::new().push(head).extend(t.prompts.iter().map(prompt_card)).spacing(sp(Sp::Xs))
    });
    let add = t.host_form.as_ref().map(|f| form_card("Add host", None, form_view(f, &f.errors, |k, v| m(Msg::FormEdit(false, k, v)), None), Some(Msg::FormSubmit(false)), "Cancel", Msg::FormCancel(false)));
    let actions = row![ghost("Import from ssh config", None).on_press(m(Msg::ImportSshHosts)), ghost("Add host", Some(Icon::Plus)).on_press(m(Msg::FormOpen(false)))].spacing(sp(Sp::Xs) / 2.0);
    let header = block_header(t, "hosts", "Hosts".to_owned(), hosts.len(), Some(actions.into()));
    let list = t.block_open("hosts").then(|| if hosts.is_empty() { card([note_row("No remote hosts")]) } else { card(hosts.into_iter().map(|(alias, h)| host_view(t, alias, h, wide))) });
    column![prompts, add, header, list].spacing(sp(Sp::S)).into()
}

fn host_view<'a>(t: &'a State, alias: &'a str, host: &'a RemoteHost, wide: bool) -> Element<'a, Message> {
    let user = host.user.as_ref().map_or(String::new(), |u| format!("{u}@"));
    let target = format!("{user}{}{}{}", host.host, host.port.map_or(String::new(), |p| format!(":{p}")), host.proxy_jump.as_ref().map_or(String::new(), |j| format!(" via {j}")));
    let paths = if host.allowed_paths.is_empty() { "no paths".to_owned() } else { host.allowed_paths.join(", ") };
    let flags = [(host.read_only, "read only", "read write"), (host.commands, "commands allowed", "no commands"), (host.auto_approve, "runs without asking", "asks first")].map(|(on, yes, no)| if on { yes } else { no });
    let summary = clipped(label(format!("{} · {paths}", flags.join(" · ")), T::Caption, Tone::Faint).wrapping(text::Wrapping::None));
    let actions = row![ghost("Edit limits", None).on_press(m(Msg::EditLimits(alias.into()))), ghost("Terminal", None).on_press(m(Msg::OpenShell(alias.into()))), ghost("Audit log", None).on_press(m(Msg::ShowAudit(alias.into())))];
    let actions = actions.push(ghost("Remove", None).on_press(m(Msg::RemoveHost(alias.into()))).style(style::button(ButtonKind::Danger))).spacing(sp(Sp::Xs) / 2.0);
    let target = clipped(label(target, T::Caption, Tone::Muted).font(tokens().font(T::Mono)).wrapping(text::Wrapping::None));
    let name = row![plain(alias, T::Label).font(bold()).wrapping(text::Wrapping::None), target].spacing(sp(Sp::S)).align_y(Alignment::Center);
    let head: Element<'a, Message> = if wide { column![row![name, actions].spacing(sp(Sp::S)).align_y(Alignment::Center), summary].into() } else { column![name, summary, actions].into() };
    let editor = t.limits.as_ref().filter(|l| l.alias == alias).map(|l| {
        let check = |on, s, index| checkbox(on, T::Caption).label(s).on_toggle(move |v| m(Msg::Limit(index, v)));
        let paths = list_editor(&l.host.allowed_paths, Clone::clone, |i| m(Msg::RemovePath(i)), None, &l.path, |p| m(Msg::LimitPath(p)), m(Msg::AddPath));
        let flags = row![check(l.host.read_only, "Read only", 0), check(l.host.commands, "Commands allowed", 1)].spacing(sp(Sp::L));
        let error = l.error.map(|e| label(e, T::Caption, Tone::Danger));
        let buttons = row![primary("Save", Some(Msg::SaveLimits)), ghost("Cancel", None).on_press(m(Msg::CancelLimits))].spacing(sp(Sp::S));
        inset(column![flags, check(l.host.auto_approve, "Run writes and commands without asking", 2), label("Allowed paths", T::Caption, Tone::Muted), paths, error, buttons].spacing(sp(Sp::S)))
    });
    let audit = t.audit.as_ref().filter(|(h, _)| h == alias).map(|(_, rows)| inset(audit_log(rows)));
    column![container(head).padding(pad_y(Sp::Xs).right(sp(Sp::Xs)).left(sp(Sp::M))), editor, audit].into()
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PeerChoice(Option<String>, String);
impl std::fmt::Display for PeerChoice { fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str(&self.1) } }
fn peers_view<'a>(t: &'a State, builtin: Vec<String>, servers: Vec<(&'a Server, Vec<&'a ToolInfo>)>) -> Element<'a, Message> {
    let choices: Vec<PeerChoice> = std::iter::once(PeerChoice(None, "All peers".to_owned())).chain(t.peers.iter().map(|p| PeerChoice(Some(p.key.clone()), p.name.clone()))).collect();
    let selected = choices.iter().find(|c| c.0 == t.peer_filter).cloned();
    let pick = select(choices, selected, |c| m(Msg::PeerFilter(c.0)), T::Caption, |pick| pick);
    let header = row![label("Tools each peer's grant allows", T::Caption, Tone::Muted).width(Fill), pick].spacing(sp(Sp::S)).align_y(Alignment::Center);
    let peers: Vec<_> = t.peers.iter().filter(|p| t.peer_filter.as_ref().is_none_or(|k| &p.key == k)).collect();
    if peers.is_empty() { return column![header, card([note_row("No peers")])].spacing(sp(Sp::S)).into(); }
    let mcp = servers.into_iter().flat_map(|(s, tools)| tools.into_iter().map(move |x| (s.name.clone(), x.name.clone())));
    let column_width = width(LayoutRole::LabelColumn) / 2.0;
    let head = row![label("Tool", T::Caption, Tone::Muted).width(Fill)].extend(peers.iter().map(|p| label(p.name.as_str(), T::Caption, Tone::Muted).wrapping(text::Wrapping::None).width(column_width).into()));
    let mut items = vec![container(head.spacing(sp(Sp::S))).padding(row_pad()).width(Fill).into()];
    for tool in builtin.into_iter().map(|name| (String::new(), name)).chain(mcp) {
        let allowed: Vec<bool> = peers.iter().map(|p| if tool.0.is_empty() { p.builtin } else { p.tools.contains(&tool) }).collect();
        if t.peer_filter.is_some() && !allowed.contains(&true) { continue; }
        let name = if tool.0.is_empty() { tool.1 } else { format!("{} / {}", tool.0, tool.1) };
        let cells = allowed.into_iter().map(|a| if a { label("allowed", T::Caption, Tone::Ok) } else { label("no", T::Caption, Tone::Faint) }.width(column_width).into());
        items.push(container(row![clipped(label(name, T::Caption, Tone::Normal).wrapping(text::Wrapping::None))].extend(cells).spacing(sp(Sp::S))).padding(Padding::from([sp(Sp::Xs), sp(Sp::M)])).width(Fill).into());
    }
    if items.len() == 1 { items.push(note_row("No tools")); }
    column![header, card(items)].spacing(sp(Sp::S)).into()
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct HarnessChoice(Option<String>, String);
impl std::fmt::Display for HarnessChoice { fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str(&self.1) } }
#[derive(Clone, Debug, PartialEq, Eq)]
struct StateChoice(super::plugins::StateFilter);
impl std::fmt::Display for StateChoice { fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str(self.0.label()) } }
#[derive(Clone, Debug, PartialEq, Eq)]
struct CatalogChoice(Option<String>, String);
impl std::fmt::Display for CatalogChoice { fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str(&self.1) } }
#[derive(Clone, Debug, PartialEq, Eq)]
struct ComponentChoice(Option<ComponentKind>);
impl std::fmt::Display for ComponentChoice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str(self.0.map_or("Any component", ComponentKind::label)) }
}

fn filter_pick<'a, C: Clone + PartialEq + std::fmt::Display + 'static>(options: Vec<C>, selected: Option<C>, on: impl Fn(C) -> Msg + 'a) -> Element<'a, Message> {
    select(options, selected, move |choice| m(on(choice)), T::Caption, |pick| pick)
}

fn plugin_filters(app: &App) -> Element<'_, Message> {
    let t = &app.tools();
    let filters = &t.plugins.filters;
    let harnesses: Vec<HarnessChoice> = std::iter::once(HarnessChoice(None, "All harnesses".to_owned()))
        .chain(super::plugins::HARNESSES.into_iter().map(|id| HarnessChoice(Some(id.to_owned()), app.services.harnesses.label(id).to_owned()))).collect();
    let harness = harnesses.iter().find(|choice| choice.0 == filters.harness).cloned();
    let states: Vec<StateChoice> = [super::plugins::StateFilter::Any, super::plugins::StateFilter::Installed, super::plugins::StateFilter::Missing].into_iter().map(StateChoice).collect();
    let catalogs: Vec<CatalogChoice> = std::iter::once(CatalogChoice(None, "All catalogs".to_owned()))
        .chain(t.plugins.catalog_names().into_iter().map(|name| CatalogChoice(Some(name.clone()), name))).collect();
    let catalog = catalogs.iter().find(|choice| choice.0 == filters.catalog).cloned();
    let components: Vec<ComponentChoice> = std::iter::once(ComponentChoice(None)).chain(COMPONENT_KINDS.into_iter().map(|kind| ComponentChoice(Some(kind)))).collect();
    let component = components.iter().find(|choice| choice.0 == filters.component).cloned();
    row![
        filter_pick(harnesses, harness, |choice: HarnessChoice| Msg::PluginsHarness(choice.0)),
        filter_pick(states, Some(StateChoice(filters.state)), |choice: StateChoice| Msg::PluginsState(choice.0)),
        filter_pick(catalogs, catalog, |choice: CatalogChoice| Msg::PluginsCatalog(choice.0)),
        filter_pick(components, component, |choice: ComponentChoice| Msg::PluginsComponent(choice.0)),
    ].spacing(sp(Sp::Xs)).into()
}

fn plugins_view(app: &App, wide: bool) -> Element<'_, Message> {
    let t = &app.tools();
    let plugins = &t.plugins;
    let cwd = app.shell.workspace.cwd.display().to_string();
    let refresh = ghost("Refresh", None).on_press(m(Msg::PluginsRefresh));
    let header = row![label("Plugins", T::Caption, Tone::Muted), clipped(label(cwd, T::Caption, Tone::Faint).font(tokens().font(T::Mono)).wrapping(text::Wrapping::None)), space().width(Fill), refresh].spacing(sp(Sp::Xs)).align_y(Alignment::Center);
    let narrowing = plugins.narrowing(&t.query);
    let missing = narrowing.then(|| {
        let missing: Vec<String> = super::plugins::HARNESSES.into_iter()
            .filter(|id| *id != super::plugins::AGY && plugins.shown_catalogs(id).is_none() && !plugins.fetching(id))
            .map(|id| app.services.harnesses.label(id).to_owned()).collect();
        (!missing.is_empty()).then(|| note_row(format!("Catalogs not loaded: {}", missing.join(", "))))
    }).flatten();
    let uninspected = (plugins.filters.component.is_some() && narrowing)
        .then(|| label(format!("{} plugins not inspected", plugin_uninspected(t)), T::Caption, Tone::Muted));
    let cards = super::plugins::HARNESSES.into_iter()
        .filter(|id| plugins.filters.harness.as_deref().is_none_or(|harness| harness == *id))
        .map(|id| plugin_harness(app, id)).collect();
    column![header, plugin_filters(app), missing, uninspected, grid(cards, wide), plugin_action(app)].spacing(sp(Sp::S)).into()
}

fn plugin_uninspected(t: &State) -> usize {
    let Some(kind) = t.plugins.filters.component else { return 0 };
    let mut count = 0;
    for id in super::plugins::HARNESSES {
        if t.plugins.filters.harness.as_deref().is_some_and(|harness| harness != id) { continue; }
        let candidate = |plugin: &Plugin, hay: &str| t.plugins.filters.row(plugin) && hay.contains(&t.query) && t.plugins.has_component(id, plugin, kind).is_none();
        if let Some((listing, search)) = t.plugins.installed_search(id) {
            count += listing.rows.iter().zip(search.iter()).filter(|(plugin, hay)| candidate(plugin, hay)).count();
        }
        if let Some(catalogs) = t.plugins.shown_catalogs(id) {
            for group in &catalogs.groups {
                count += group.rows.iter().zip(group.search.iter()).filter(|(plugin, hay)| candidate(plugin, hay)).count();
            }
        }
    }
    count
}

fn plugin_harness<'a>(app: &'a App, id: &'static str) -> Element<'a, Message> {
    let plugins = &app.tools().plugins;
    let slot = plugins.slot(id);
    let name = app.services.harnesses.label(id);
    let status = slot.filter(|slot| slot.loading).map(|_| label("Reading…", T::Caption, Tone::Muted));
    let head = row![label(name, T::Label, Tone::Normal).wrapping(text::Wrapping::None), space().width(Fill), status].spacing(sp(Sp::Xs)).align_y(Alignment::Center);
    let mut body: Vec<Element<'a, Message>> = match slot {
        Some(slot) if slot.loading => vec![note_row("Reading plugins…")],
        Some(slot) => vec![plugin_installed(app, id, slot)],
        None => vec![note_row("Plugins have not been read yet")],
    };
    body.push(plugin_catalogs(app, id));
    body.extend(plugin_marketplace(app, id));
    card(std::iter::once(head.into()).chain(body))
}

fn omp_empty(app: &App) -> Option<&'static str> {
    let catalogs = app.tools().plugins.shown_catalogs("omp")?;
    catalogs.notices.iter().any(|notice| notice == super::plugins::NO_MARKETPLACES)
        .then_some("omp has no central plugin store. Add a marketplace you trust to browse its plugins.")
}

fn plugin_marketplace<'a>(app: &'a App, id: &'static str) -> Option<Element<'a, Message>> {
    let form = &app.tools().plugins.marketplace;
    if form.open == Some(id) {
        let agy = id == super::plugins::AGY;
        let (title, example) = if agy { ("Install by catalog ID", "name@antigravity-plugins-official") }
            else { ("Add marketplace", "owner/repo, git URL, .json URL or local path") };
        let input = input(example, &form.source, T::Label, [sp(Sp::Xs), sp(Sp::S)]).on_input(|source| m(Msg::PluginsMarketplaceSource(source))).width(Fill);
        let mut rows: Vec<Element<'a, Message>> = vec![plain(title, T::Label).into(), input.into()];
        if agy { rows.push(note_row("Use the exact ID from Copy CLI, without the command. Google and partner IDs name different catalogs.")); }
        if let Some(error) = &form.error { rows.push(label(error.as_str(), T::Caption, Tone::Danger).into()); }
        let preview = app.tools().plugins.action.running.is_none().then_some(Msg::PluginsMarketplaceSubmit);
        rows.push(row![primary("Preview", preview), ghost("Cancel", None).on_press(m(Msg::PluginsCancel))].spacing(sp(Sp::S)).into());
        return Some(card(rows));
    }
    if id == "omp" { return omp_empty(app).map(note_row) }
    None
}

fn plugin_installed<'a>(app: &'a App, id: &'static str, slot: &'a super::plugins::Slot) -> Element<'a, Message> {
    let t = &app.tools();
    let Some(listing) = &slot.installed else { return note_row("Plugins have not been read yet") };
    let narrowing = t.plugins.narrowing(&t.query);
    let rows: Vec<Element<'a, Message>> = listing.rows.iter().zip(slot.search.iter())
        .filter(|(plugin, hay)| t.plugins.visible(id, plugin, hay.as_str(), &t.query))
        .map(|(plugin, _)| plugin_row(app, id, plugin)).collect();
    let count = narrowing.then_some(rows.len()).or_else(|| (!listing.rows.is_empty() || listing.notices.is_empty()).then_some(listing.rows.len()));
    let header = header_row("Installed", count);
    let mut items: Vec<Element<'a, Message>> = vec![header];
    items.extend(rows);
    items.extend(listing.notices.iter().map(|notice| note_row(notice.clone())));
    if listing.rows.is_empty() && listing.notices.is_empty() { items.push(note_row("No plugins installed")); }
    card(items)
}

/// Harness-level actions from the harness adapter, shown even before its catalogs load.
fn harness_capabilities<'a>(app: &'a App, id: &'static str) -> Vec<Element<'a, Message>> {
    let enabled = app.tools().plugins.action.running.is_none();
    harness::capabilities(id, None).into_iter().map(|capability| match capability {
        Capability::Native(ActionKind::AddMarketplace) => container(ghost("Add marketplace", Some(Icon::Plus)).on_press_maybe(enabled.then(|| m(Msg::PluginsMarketplaceOpen("omp"))))).padding(row_pad()).width(Fill).into(),
        Capability::Native(kind) => container(label(kind.label(), T::Caption, Tone::Muted)).padding(row_pad()).width(Fill).into(),
        Capability::Handoff(kind, instruction) => container(row![label(format!("{}:", kind.label()), T::Caption, Tone::Faint), label(instruction, T::Caption, Tone::Muted).wrapping(text::Wrapping::WordOrGlyph)].spacing(sp(Sp::Xs))).padding(row_pad()).width(Fill).into(),
        Capability::Unavailable(kind, reason) => container(label(format!("{} unavailable: {reason}", kind.label()), T::Caption, Tone::Faint).wrapping(text::Wrapping::WordOrGlyph)).padding(row_pad()).width(Fill).into(),
    }).collect()
}

fn plugin_catalogs<'a>(app: &'a App, id: &'static str) -> Element<'a, Message> {
    let t = &app.tools();
    let plugins = &t.plugins;
    if id == super::plugins::AGY {
        let enabled = plugins.action.running.is_none() && plugins.agy_ready();
        let controls = row![
            ghost("Open official Marketplace", None).on_press(m(Msg::PluginsAgyCatalog)),
            ghost("Install by catalog ID", Some(Icon::Plus)).on_press_maybe(enabled.then(|| m(Msg::PluginsMarketplaceOpen(id)))),
        ].spacing(sp(Sp::Xs)).wrap();
        return card([plugin_header("Available", None), note_row("Browse Google's and partners' catalogs on the official Marketplace."),
            container(controls).padding(row_pad()).into()]);
    }
    if plugins.fetching(id) {
        let mut rows: Vec<Element<'a, Message>> = vec![plugin_header("Available", None), note_row("Reading catalogs…")];
        rows.extend(harness_capabilities(app, id));
        return card(rows);
    }
    let Some(catalogs) = plugins.shown_catalogs(id) else {
        let action: Element<'a, Message> = container(ghost("Show catalogs", None).on_press(m(Msg::PluginsLoadCatalogs(id)))).padding(row_pad()).width(Fill).into();
        let mut rows: Vec<Element<'a, Message>> = vec![plugin_header("Available", None), note_row("Catalogs load on request."), action];
        rows.extend(harness_capabilities(app, id));
        return card(rows);
    };
    let narrowing = plugins.narrowing(&t.query);
    let mut rows: Vec<Element<'a, Message>> = vec![plugin_header("Available", Some(catalogs.total()))];
    rows.extend(harness_capabilities(app, id));
    for group in &catalogs.groups {
        let matched = if narrowing {
            group.rows.iter().zip(group.search.iter()).filter(|(plugin, hay)| plugins.visible(id, plugin, hay.as_str(), &t.query)).count()
        } else { group.rows.len() };
        if narrowing && matched == 0 { continue }
        let open = narrowing || plugins.shown(id, &group.name).is_some();
        let chevron = tinted(if open { Icon::ChevronDown } else { Icon::ChevronRight }, T::Caption, Tone::Muted);
        let count = match matched { 1 => "1 plugin".to_owned(), count => format!("{count} plugins") };
        let line = row![chevron, plain(group.name.as_str(), T::Label).wrapping(text::Wrapping::None), label(count, T::Caption, Tone::Faint)].spacing(sp(Sp::Xs)).align_y(Alignment::Center);
        rows.push(row_button(line.into(), Some(m(Msg::PluginsToggleCatalog(id, group.name.clone())))));
        if !open { continue }
        let shown = plugins.shown(id, &group.name).unwrap_or(super::plugins::PAGE).min(matched);
        if narrowing {
            let page = group.rows.iter().zip(group.search.iter()).filter(|(plugin, hay)| plugins.visible(id, plugin, hay.as_str(), &t.query)).take(shown);
            rows.extend(page.map(|(plugin, _)| plugin_row(app, id, plugin)));
        } else {
            rows.extend(group.rows[..shown].iter().map(|plugin| plugin_row(app, id, plugin)));
        }
        let left = matched - shown;
        if left > 0 {
            let more = ghost(format!("Show {} more ({left} left)", super::plugins::PAGE.min(left)), None).on_press(m(Msg::PluginsMoreCatalog(id, group.name.clone())));
            rows.push(container(more).padding(row_pad()).width(Fill).into());
        }
    }
    rows.extend(catalogs.notices.iter().map(|notice| note_row(notice.clone())));
    if catalogs.groups.is_empty() && catalogs.notices.is_empty() { rows.push(note_row("No plugins available")); }
    card(rows)
}

fn plugin_header(title: &'static str, count: Option<usize>) -> Element<'static, Message> { header_row(title, count) }

fn header_row(title: &'static str, count: Option<usize>) -> Element<'static, Message> {
    let count = count.map(|count| label(count.to_string(), T::Caption, Tone::Faint));
    container(row![label(title, T::Caption, Tone::Muted), count].spacing(sp(Sp::Xs))).padding(row_pad()).width(Fill).into()
}

fn plugin_row<'a>(app: &'a App, id: &'static str, plugin: &'a Plugin) -> Element<'a, Message> {
    let t = &app.tools();
    let key = t.plugins.detail_key(id, plugin);
    let expanded = t.plugins.opened.as_ref() == Some(&key);
    let facts = [(plugin.catalog.as_deref(), "catalog"), (plugin.version.as_deref(), "version"), (plugin.scope.as_deref(), "scope")]
        .into_iter().filter_map(|(value, key)| value.map(|value| format!("{key} {value}"))).collect::<Vec<_>>().join(" · ");
    let identity = clipped(code(plugin.id.as_str(), T::Caption).wrapping(text::Wrapping::None));
    let chevron = tinted(if expanded { Icon::ChevronUp } else { Icon::ChevronDown }, T::Caption, Tone::Muted);
    let line = row![plain(plugin.name.as_str(), T::Label).wrapping(text::Wrapping::None), identity, space().width(Fill), chevron].spacing(sp(Sp::S)).align_y(Alignment::Center);
    let facts = (!facts.is_empty()).then(|| label(facts, T::Caption, Tone::Faint));
    let toggle = Msg::PluginsDetails(id, plugin.id.clone(), plugin.scope.clone());
    let details = expanded.then(|| plugin_details(app, id, plugin, &key));
    column![row_button(column![line, facts].spacing(sp(Sp::Xs) / 2.0).into(), Some(m(toggle))), details].into()
}

fn plugin_details<'a>(app: &'a App, id: &'static str, plugin: &'a Plugin, key: &super::plugins::DetailKey) -> Element<'a, Message> {
    let content: Element<'a, Message> = match plugin.native_details.as_ref().or_else(|| app.tools().plugins.origin_details(key)) {
        Some(details) => details_body(id, plugin, details, app.tools().plugins.action.running.is_none()),
        None => note_row("Reading details…"),
    };
    container(content).padding(Padding::ZERO.right(sp(Sp::M)).bottom(sp(Sp::Xs)).left(sp(Sp::M))).width(Fill).into()
}

fn detail_row(key: &'static str, value: String) -> Element<'static, Message> {
    row![label(key, T::Caption, Tone::Muted).width(width(LayoutRole::LabelColumn) * 0.5), label(value, T::Caption, Tone::Normal).wrapping(text::Wrapping::WordOrGlyph)].spacing(sp(Sp::S)).into()
}

fn installed_label(plugin: &Plugin) -> String {
    match plugin.installed {
        harness::Installed::No => "no".to_owned(),
        harness::Installed::Yes { enabled: Some(true) } => "installed, enabled".to_owned(),
        harness::Installed::Yes { enabled: Some(false) } => "installed, disabled".to_owned(),
        harness::Installed::Yes { enabled: None } => "installed".to_owned(),
    }
}

fn details_body<'a>(id: &'static str, plugin: &'a Plugin, details: &'a harness::Details, enabled: bool) -> Element<'a, Message> {
    let mut lines: Vec<Element<'a, Message>> = vec![
        detail_row("Plugin", format!("{} · {}", plugin.name, plugin.id)),
        detail_row("Publisher", plugin.publisher.clone().unwrap_or_else(|| "unknown".to_owned())),
        detail_row("Description", plugin.description.clone().unwrap_or_else(|| "no description".to_owned())),
        detail_row("Catalog", plugin.catalog.clone().unwrap_or_else(|| "none".to_owned())),
        detail_row("Source", plugin.source.as_ref().map_or_else(|| "unknown".to_owned(), |source| source.to_string())),
        detail_row("Version", plugin.version.clone().unwrap_or_else(|| "unknown".to_owned())),
        detail_row("Scope", plugin.scope.clone().unwrap_or_else(|| "default".to_owned())),
        detail_row("Installed", installed_label(plugin)),
        detail_row("Homepage", plugin.homepage.clone().unwrap_or_else(|| "none".to_owned())),
    ];
    lines.extend(details.facts.iter().map(|(key, value)| detail_row(*key, value.clone())));
    match &details.components {
        Ok(components) if components.is_empty() => lines.push(note_row("No components found")),
        Ok(components) => {
            for kind in COMPONENT_KINDS {
                let names: Vec<&str> = components.iter().filter(|component| component.kind == kind).map(|component| component.name.as_str()).collect();
                if !names.is_empty() { lines.push(detail_row(kind.label(), names.join(", "))); }
            }
        }
        Err(reason) => lines.push(label(reason.as_str(), T::Caption, Tone::Warn).into()),
    }
    lines.extend(details.warnings.iter().map(|warning| label(warning.as_str(), T::Caption, Tone::Warn).into()));
    for capability in harness::capabilities(id, Some(plugin)) {
        lines.push(match capability {
            Capability::Native(kind) => {
                let action = super::plugins::action_for(id, plugin, kind);
                // Codex has no scopes, so its Install goes straight to the preview.
                let press = if kind == ActionKind::Install && action.scope.is_none() { Msg::PluginsScope(action) } else { Msg::PluginsPreview(action) };
                row![ghost(kind.label(), None).on_press_maybe(enabled.then_some(m(press)))].into()
            }
            Capability::Handoff(kind, instruction) => row![label(format!("{}:", kind.label()), T::Caption, Tone::Faint), label(instruction, T::Caption, Tone::Muted).wrapping(text::Wrapping::WordOrGlyph)].spacing(sp(Sp::Xs)).into(),
            Capability::Unavailable(kind, reason) => label(format!("{} unavailable: {reason}", kind.label()), T::Caption, Tone::Faint).into(),
        });
    }
    column(lines).spacing(sp(Sp::Xs)).into()
}

fn plugin_action(app: &App) -> Option<Element<'_, Message>> {
    let action = &app.tools().plugins.action;
    if let Some(outcome) = &action.outcome { return Some(plugin_result(outcome)) }
    if let Some(command) = &action.running {
        let head = row![spinner(T::Caption), plain("Running…", T::Label)].spacing(sp(Sp::S)).align_y(Alignment::Center);
        return Some(card([head.into(), code(command.as_str(), T::Caption).into()]));
    }
    if app.tools().plugins.pending.is_some() { return plugin_scope(app) }
    if action.preview.is_none() {
        if let Some(error) = &action.error {
            return Some(card([label(error.as_str(), T::Caption, Tone::Danger).into(), ghost("Cancel", None).on_press(m(Msg::PluginsCancel)).into()]));
        }
    }
    let preview = action.preview.as_ref()?;
    let planned = preview.action();
    let effects = preview.effects().iter().map(|effect| label(effect.as_str(), T::Caption, Tone::Muted).into());
    let warnings = preview.warnings().iter().map(|warning| label(warning.as_str(), T::Caption, Tone::Warn).into());
    let buttons = row![primary("Confirm", Some(Msg::PluginsConfirm(action.id))), ghost("Cancel", None).on_press(m(Msg::PluginsCancel))].spacing(sp(Sp::S));
    let rows: Vec<Element<'_, Message>> = vec![
        row![plain("Preview", T::Label).font(bold()), label(app.services.harnesses.label(&planned.harness), T::Caption, Tone::Muted), label(planned.kind.label(), T::Caption, Tone::Faint)].spacing(sp(Sp::S)).into(),
        detail_row("Command", preview.command()),
        detail_row("Workspace", preview.cwd().display().to_string()),
    ];
    let mut rows = rows;
    rows.extend(effects);
    rows.extend(warnings);
    let disclosed = match &action.origin {
        Some(origin) => app.tools().plugins.origin_details(origin),
        None => app.tools().plugins.details_of(planned),
    };
    if let Some(details) = disclosed {
        rows.extend(details.warnings.iter().map(|warning| label(warning.as_str(), T::Caption, Tone::Warn).into()));
        if details.components.as_ref().is_err_and(|reason| reason.starts_with(UNKNOWN)) {
            rows.push(label("Components unknown until installed.", T::Caption, Tone::Warn).into());
        }
    }
    rows.push(buttons.into());
    Some(card(rows))
}

/// The scope choice an Install shows before anything is previewed.
fn plugin_scope(app: &App) -> Option<Element<'_, Message>> {
    let plugins = &app.tools().plugins;
    let pending = plugins.pending.as_ref()?;
    let planned = &pending.action;
    let head = row![
        plain(format!("Install {}", planned.target), T::Label).font(bold()),
        label(app.services.harnesses.label(&planned.harness), T::Caption, Tone::Muted),
    ].spacing(sp(Sp::S)).align_y(Alignment::Center);
    let choices: Vec<Element<'_, Message>> = super::plugins::Scope::ALL.into_iter().map(|scope| {
        let active = pending.scope == scope;
        button(plain(scope.label(), T::Caption)).padding([sp(Sp::Xs), sp(Sp::S)]).style(style::button(ButtonKind::Tab { active })).on_press(m(Msg::PluginsScopePick(scope))).into()
    }).collect();
    let mut rows: Vec<Element<'_, Message>> = vec![head.into(), row(choices).spacing(sp(Sp::Xs) / 2.0).into()];
    if planned.harness == super::plugins::CLAUDE && pending.scope == super::plugins::Scope::Project {
        rows.push(note_row("Claude Code records project plugins in .claude/settings.json, which is usually committed."));
    }
    rows.push(row![primary("Preview", plugins.action.running.is_none().then_some(Msg::PluginsScopeSubmit)), ghost("Cancel", None).on_press(m(Msg::PluginsCancel))].spacing(sp(Sp::S)).into());
    Some(card(rows))
}

fn plugin_result(outcome: &harness::Outcome) -> Element<'_, Message> {
    let (icon, mark, tone) = if outcome.ok { (Icon::Check, "✓", Tone::Ok) } else { (Icon::X, "✗", Tone::Danger) };
    let mut rows: Vec<Element<'_, Message>> = vec![
        row![tinted(icon, T::Caption, tone), label(mark, T::Label, tone), label(outcome.summary.as_str(), T::Label, tone)].spacing(sp(Sp::S)).align_y(Alignment::Center).into(),
    ];
    if let Some(code) = outcome.code { rows.push(label(format!("Exit {code}"), T::Caption, if outcome.ok { Tone::Muted } else { Tone::Danger }).into()); }
    if !outcome.stderr.is_empty() {
        let stderr = scrollable(container(code(outcome.stderr.as_str(), T::Caption)).padding(sp(Sp::Xs))).height(Shrink);
        rows.push(container(stderr).max_height(width(LayoutRole::MinHeight)).width(Fill).into());
    }
    if outcome.ok {
        if let Some(reload) = &outcome.reload {
            let line = row![tinted(Icon::RefreshCw, T::Caption, Tone::Ok), label("Next step:", T::Label, Tone::Ok), label(reload.as_str(), T::Label, Tone::Ok)].spacing(sp(Sp::S)).align_y(Alignment::Center);
            rows.push(line.into());
        }
    }
    rows.push(container(ghost("Done", None).on_press(m(Msg::PluginsDone))).padding(row_pad()).width(Fill).into());
    card(rows)
}

fn audit_log(rows: &[AuditRecord]) -> Element<'_, Message> {
    let header = row![label("Audit log", T::Caption, Tone::Muted), label(rows.len().to_string(), T::Caption, Tone::Faint), space().width(Fill), ghost("Close", Some(Icon::X)).on_press(m(Msg::CloseAudit))].spacing(sp(Sp::Xs)).align_y(Alignment::Center);
    if rows.is_empty() { return column![header, label("No entries", T::Caption, Tone::Faint)].spacing(sp(Sp::Xs)).into(); }
    let entries = rows.iter().enumerate().map(|(i, e)| {
        let outcome = if e.detail.is_empty() { e.outcome.as_str().to_owned() } else { format!("{}: {}", e.outcome.as_str(), e.detail) };
        let ok = e.outcome == omgui_remote::Outcome::Ok;
        let what = row![label(e.action.as_str(), T::Caption, Tone::Normal), clipped(code(e.target.as_str(), T::Caption).wrapping(text::Wrapping::None)), label(remote::utc(e.at_ms), T::Caption, Tone::Faint)].spacing(sp(Sp::S));
        let how = row![clipped(label(outcome, T::Caption, if ok { Tone::Ok } else { Tone::Danger }).wrapping(text::Wrapping::None)), label(e.session_id.as_str(), T::Caption, Tone::Faint)].spacing(sp(Sp::S));
        column![(i > 0).then(|| rule::horizontal(1).style(style::rule)), what, how].spacing(sp(Sp::Xs) / 2.0).into()
    });
    let log = scrollable(container(Column::with_children(entries).spacing(sp(Sp::Xs))).padding(Padding::ZERO.right(sp(Sp::S)))).height(Shrink);
    column![header, container(log).max_height(width(LayoutRole::MinHeight))].spacing(sp(Sp::Xs)).into()
}

fn prompt_card(p: &PromptView) -> Element<'_, Message> {
    let answers = host_prompts::options(&p.prompt).iter().map(|value| {
        let danger = matches!(*value, host_prompts::REJECT | omgui_core::answer::DENY);
        let shown = omgui_session::decision::answer_label(value).unwrap_or(*value);
        let answer = ghost(shown, None).on_press(m(Msg::AnswerPrompt(p.id, *value)));
        (if danger { answer.style(style::button(ButtonKind::Danger)) } else { answer }).into()
    });
    let title = row![tinted(Icon::TriangleAlert, T::Caption, Tone::Warn), plain(host_prompts::title(&p.prompt), T::Label)].spacing(sp(Sp::S)).align_y(Alignment::Center);
    let body = label(host_prompts::body(&p.prompt), T::Caption, Tone::Muted).font(tokens().font(T::Mono));
    container(column![title, body, row(answers).spacing(sp(Sp::Xs) / 2.0)].spacing(sp(Sp::Xs))).padding(sp(Sp::M)).width(Fill).style(style::container(Surface::Attention)).into()
}

fn detail_tone(state: Availability) -> Tone { [Tone::Ok, Tone::Muted, Tone::Danger][state as usize] }
fn row_pad() -> Padding { Padding::from([sp(Sp::S), sp(Sp::M)]) }
fn row_button(content: Element<'_, Message>, on: Option<Message>) -> Element<'_, Message> {
    button(content).padding(row_pad()).width(Fill).style(style::button(ButtonKind::Row { selected: false })).on_press_maybe(on).into()
}

fn card<'a>(rows: impl IntoIterator<Item = Element<'a, Message>>) -> Element<'a, Message> {
    let mut content = column![];
    for (i, item) in rows.into_iter().enumerate() { content = content.push((i > 0).then(|| container(rule::horizontal(1).style(style::rule)).padding(pad_x(Sp::Xs)))).push(item); }
    container(content).padding(sp(Sp::Xs)).width(Fill).style(style::container(Surface::Card)).into()
}

fn form_card<'a>(title: &'a str, trailing: Option<Element<'a, Message>>, content: Element<'a, Message>, on_submit: Option<Msg>, cancel: &'a str, on_cancel: Msg) -> Element<'a, Message> {
    let head = row![plain(title, T::Label).font(bold()), space().width(Fill), trailing].align_y(Alignment::Center);
    let buttons = row![primary("Add", on_submit), ghost(cancel, None).on_press(m(on_cancel))].spacing(sp(Sp::S));
    omgui_ui_kit::widgets::card(column![head, content, buttons].spacing(sp(Sp::S))).width(Fill).into()
}

fn inset<'a>(content: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    container(container(content).padding(sp(Sp::M)).width(Fill).style(style::container(Surface::Well))).padding(Padding::ZERO.bottom(sp(Sp::Xs))).into()
}

fn grid(items: Vec<Element<'_, Message>>, wide: bool) -> Element<'_, Message> {
    if !wide { return column(items).spacing(sp(Sp::L)).into(); }
    let (mut items, mut rows) = (items.into_iter(), column![].spacing(sp(Sp::L)));
    while let Some(first) = items.next() {
        let second = items.next().unwrap_or_else(|| space().width(Fill).into());
        rows = rows.push(row![container(first).width(Fill), container(second).width(Fill)].spacing(sp(Sp::L)).align_y(Alignment::Start));
    }
    rows.into()
}

fn note_row<'a>(s: impl text::IntoFragment<'a>) -> Element<'a, Message> { container(label(s, T::Label, Tone::Muted)).padding(row_pad()).width(Fill).into() }
fn clipped<'a>(content: impl Into<Element<'a, Message>>) -> Element<'a, Message> { container(content).width(Fill).clip(true).into() }

fn primary(s: &str, on: Option<Msg>) -> button::Button<'_, Message> {
    button(plain(s, T::Caption)).padding([sp(Sp::Xs), sp(Sp::M)]).style(style::button(ButtonKind::Primary)).on_press_maybe(on.map(m))
}

fn ghost<'a>(s: impl text::IntoFragment<'a>, icon: Option<Icon>) -> button::Button<'a, Message> {
    let content = row![icon.map(|i| tinted(i, T::Caption, Tone::Normal)), plain(s, T::Caption)].spacing(sp(Sp::Xs)).align_y(Alignment::Center);
    button(content).padding([sp(Sp::Xs), sp(Sp::S)]).style(style::button(ButtonKind::Ghost))
}

