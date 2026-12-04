use crate::sessions::StateAccess as _;
use iced::widget::{button, column, container, radio, row, scrollable, text_editor, tooltip};
use iced::{Alignment, Element, Fill, Task};
use omgui_contracts::harness::SessionConfig;
use omgui_settings::models::selector::Selector;
use omgui_settings::models::workflows::{self, ManagedFields, RoutingNote, RuleBlock, Rules, Workflow, WorkflowSnapshot};
use omgui_util::error::{Errc, Error, Result};

use super::models::{self, Page, frame};
use crate::kit::widgets::{action, confirm, editor, errors, field, label, move_item, plain, reorder, status, tip, two_line_row};
use crate::app::{App, Message};
use crate::commands::Command;
use crate::kit::icons::Icon;
use crate::kit::style::{self, ButtonKind, Tone};
use crate::kit::theme::{LayoutRole, SpaceRole, TextRole, sp, text_size, width};
use crate::sessions::Target;
use crate::shell::picker::{Choice, picker};
use super::harness::{OMP_ONLY, is_omp};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access { Allow, Disallow, Unspecified }

impl Access {
    fn label(self) -> &'static str { ["Allow", "Disallow", "Not set"][self as usize] }
}

#[derive(Clone, Debug)]
pub enum Msg {
    Open, New, Reload,
    Loaded { load: Load, result: Result<Data> },
    Saved { role: Option<String>, result: Result<()> },
    Select(String), Role(String), Name(String), Models(String), Access(String, Access), Description(String), Routing(String, String),
    AddStep, Step(usize, String), RemoveStep(usize), MoveStep(usize, usize),
    AddBlock, BlockHeading(usize, String), BlockText(usize, text_editor::Action), RemoveBlock(usize),
    CopyFrom(String), Text(text_editor::Action), Save, Delete, ConfirmDelete, CancelDelete,
}

impl crate::app::FeatureMsg for Msg {
    fn update(self, app: &mut crate::app::App) -> iced::Task<crate::app::Message> { update(app, self) }
}


fn own(msg: Msg) -> Message { Message::from(msg) }

#[derive(Clone, Debug)]
pub enum Load { Refresh, Open, New, Edit(String) }

#[derive(Clone, Debug)]
pub struct Data { workflows: Vec<Workflow>, snapshot: WorkflowSnapshot }

pub struct State {
    workflows: Vec<Workflow>, snapshot: Option<WorkflowSnapshot>, busy: Option<&'static str>,
    previous_role: Option<String>, role: String, models: String, rules: Rules,
    text: (text_editor::Content, bool), blocks: Vec<(text_editor::Content, bool)>, error: Option<Error>, confirming_delete: bool,
}

/// Reaches this feature's state in [`App`](crate::app::App).
pub trait StateAccess {
    fn workflows(&self) -> &State;
    fn workflows_mut(&mut self) -> &mut State;
}

impl StateAccess for crate::app::App {
    fn workflows(&self) -> &State { self.state() }
    fn workflows_mut(&mut self) -> &mut State { self.state_mut() }
}


impl Default for State {
    fn default() -> Self {
        let text = (text_editor::Content::new(), false);
        Self { workflows: Vec::new(), snapshot: None, busy: None, previous_role: None, role: String::new(), models: String::new(), rules: blank(), text, blocks: Vec::new(), error: None, confirming_delete: false }
    }
}

fn blank() -> Rules { Rules::Managed { name: String::new(), allowed: Vec::new(), disallowed: Vec::new(), notes: String::new(), fields: ManagedFields::default() } }
fn joined(models: &[Selector]) -> String { models.iter().map(ToString::to_string).collect::<Vec<_>>().join(", ") }

pub const COMMANDS: &[Command] = &[
    Command::new("workflows.new", "New workflow", "Workflows", |app, _| open_for(app, Load::New)),
    Command::new("workflows.edit.", "", "Workflows", |app, role| open_for(app, Load::Edit(role.to_owned())))
        .each(|app| app.workflows().workflows.iter().map(|w| (w.role.clone(), format!("Edit workflow: {}", w.role))).collect()),
    Command::new("workflows.use.", "", "Workflows", |app, role| pick(app, role.to_owned()))
        .each(|app| app.workflows().workflows.iter().map(|w| (w.role.clone(), format!("Use workflow: {}", w.role))).collect()),
];

pub fn boot(app: &mut App) -> Task<Message> { read(app, Load::Refresh) }

fn read(app: &App, load: Load) -> Task<Message> {
    let backend = app.services.models.clone();
    let agents = if matches!(load, Load::Refresh) { Task::none() } else { crate::settings::agents::refresh(app) };
    let read = async move {
        let (workflows, snapshot) = backend.load_workflows().await?;
        Ok::<_, Error>(Data { workflows, snapshot })
    };
    Task::batch([Task::perform(read, move |result| own(Msg::Loaded { load: load.clone(), result })), agents])
}

pub fn open(app: &mut App) -> Task<Message> { open_for(app, Load::Open) }

fn open_for(app: &mut App, load: Load) -> Task<Message> {
    let screen = crate::shell::show_screen(app, "workflows");
    if app.workflows().busy.is_some() {
        return screen;
    }
    Task::batch([screen, reload(app, load)])
}

fn reload(app: &mut App, load: Load) -> Task<Message> {
    let load = match (load, &app.workflows().previous_role) {
        (Load::Open, Some(role)) => Load::Edit(role.clone()),
        (load, _) => load,
    };
    app.workflows_mut().busy = Some("Reading workflows…");
    read(app, load)
}

fn pick(app: &mut App, role: String) -> Task<Message> {
    if !is_omp(app) {
        app.notify(OMP_ONLY);
        return Task::none();
    }
    models::pick_role(app, role)
}

pub fn chip(app: &App) -> Option<Element<'_, Message>> {
    let current = models::current(app).role;
    let shown = app.workflows().workflows.iter().find(|w| current.as_deref() == Some(w.role.as_str())).map_or_else(|| "Default".to_owned(), |w| workflow_label(w).to_owned());
    if !is_omp(app) {
        let content = row![crate::kit::icons::muted(Icon::GitFork, text_size(TextRole::Body)), plain(shown, TextRole::Label)].spacing(sp(SpaceRole::S)).align_y(Alignment::Center);
        return Some(tip(button(content).padding([sp(SpaceRole::Xs), sp(SpaceRole::S)]).style(style::button(ButtonKind::Ghost)), OMP_ONLY, tooltip::Position::Top));
    }
    let choices = app.workflows().workflows.iter().map(|w| Choice { label: workflow_label(w).to_owned(), detail: None, current: current.as_deref() == Some(w.role.as_str()), on: Some(Message::Run(format!("workflows.use.{}", w.role))) });
    let edit = Choice { label: "Edit workflows…".to_owned(), detail: None, current: false, on: Some(own(Msg::Open)) };
    Some(picker(app, "workflow", Icon::GitFork, shown, false, false, choices.chain([edit]).collect()))
}

fn workflow_label(w: &Workflow) -> &str {
    match &w.rules {
        Rules::Managed { name, .. } => name,
        _ => &w.role,
    }
}

pub fn rules(app: &App) -> Option<Element<'_, Message>> {
    let enabled = is_omp(app);
    let rules = action("Rules", ButtonKind::Ghost, enabled.then(|| own(Msg::Open)));
    Some(if enabled { rules.into() } else { tip(rules, OMP_ONLY, tooltip::Position::Top) })
}

pub fn contribute(app: &App, config: &mut SessionConfig, target: &Target<'_>) {
    if target.harness != omgui_harness::omp::HARNESS {
        return;
    }
    let recorded = || models::recorded(&app.sessions().get(&config.session_id)?.dom).and_then(|(_, current)| current.role);
    if let Some(role) = config.model_role.clone().or_else(|| if target.resume { recorded() } else { None }) {
        config.instructions = Some(format!("The active model role is `{role}`. Follow the RULES.md section for that role."));
    }
}

pub fn update(app: &mut App, msg: Msg) -> Task<Message> {
    let new_screen = matches!(&msg, Msg::New) && crate::shell::screen_is(app, "workflows");
    let s = app.workflows_mut();
    match msg {
        Msg::Open => open_for(app, Load::Open),
        Msg::New if s.busy.is_none() && new_screen => {
            s.new_workflow();
            Task::none()
        }
        Msg::New => open_for(app, Load::New),
        Msg::Loaded { load: Load::Refresh, .. } if s.snapshot.is_some() || s.busy.is_some() => Task::none(),
        Msg::Loaded { load, result } => {
            s.busy = None;
            match result {
                Ok(data) => {
                    (s.workflows, s.snapshot, s.error) = (data.workflows, Some(data.snapshot), None);
                    match load {
                        Load::New => s.new_workflow(),
                        Load::Edit(role) if !s.edit(&role) => {
                            s.new_workflow();
                            app.notify(format!("No workflow {role}"));
                        }
                        _ => {}
                    }
                }
                Err(error) if !matches!(load, Load::Refresh) => s.error = Some(error),
                Err(_) => {}
            }
            Task::none()
        }
        Msg::Saved { role, result } => match result {
            Ok(()) => {
                app.notify(if role.is_some() { "Workflow saved" } else { "Workflow deleted" });
                reload(app, role.map_or(Load::New, Load::Edit))
            }
            Err(error) => {
                (s.busy, s.error) = (None, Some(error));
                Task::none()
            }
        },
        _ if s.busy.is_some() => Task::none(),
        Msg::Reload if s.error.as_ref().is_some_and(|error| error.code == Errc::Conflict) => reload(app, Load::Open),
        Msg::Save => save(app),
        Msg::ConfirmDelete if s.confirming_delete => {
            s.confirming_delete = false;
            delete(app)
        }
        msg => {
            s.edit_form(msg);
            Task::none()
        }
    }
}

fn save(app: &mut App) -> Task<Message> {
    let (s, services) = app.state_with_services::<State>();
    let Some(snapshot) = s.snapshot.clone() else { return Task::none() };
    let workflow = match s.draft() {
        Ok(workflow) => workflow,
        Err(error) => {
            s.error = Some(error);
            return Task::none();
        }
    };
    let (backend, previous, role) = (services.models.clone(), s.previous_role.clone(), workflow.role.clone());
    s.busy = Some("Saving workflow…");
    Task::perform(async move { backend.save_workflow(&workflow, previous.as_deref(), &snapshot).await }, move |result| own(Msg::Saved { role: Some(role.clone()), result }))
}

fn delete(app: &mut App) -> Task<Message> {
    let (s, services) = app.state_with_services::<State>();
    let (Some(snapshot), Some(role)) = (s.snapshot.clone(), s.previous_role.clone()) else { return Task::none() };
    let backend = services.models.clone();
    s.busy = Some("Deleting workflow…");
    Task::perform(async move { backend.delete_workflow(&role, &snapshot).await }, |result| own(Msg::Saved { role: None, result }))
}

impl State {
    fn new_workflow(&mut self) {
        (self.previous_role, self.error, self.confirming_delete) = (None, None, false);
        self.role.clear();
        self.models.clear();
        self.set_rules(blank());
    }

    fn edit(&mut self, role: &str) -> bool {
        let Some(workflow) = self.workflows.iter().find(|workflow| workflow.role == role).cloned() else { return false };
        self.new_workflow();
        self.previous_role = Some(workflow.role.clone());
        (self.role, self.models) = (workflow.role, joined(&workflow.models));
        self.set_rules(workflow.rules);
        true
    }

    fn set_rules(&mut self, rules: Rules) {
        let text = match &rules {
            Rules::Managed { notes: text, .. } | Rules::HandWritten { text } | Rules::External { text } => text.as_str(),
            Rules::None => "",
        };
        self.text = (text_editor::Content::with_text(text), false);
        self.blocks = match &rules {
            Rules::Managed { fields, .. } => fields.blocks.iter().map(|block| (text_editor::Content::with_text(&block.text), false)).collect(),
            _ => Vec::new(),
        };
        self.rules = rules;
    }

    fn draft(&self) -> Result<Workflow> {
        let mut rules = self.rules.clone();
        if let (Rules::Managed { notes: text, .. } | Rules::HandWritten { text } | Rules::External { text }, true) = (&mut rules, self.text.1) {
            *text = self.text.0.text();
        }
        let mut role = self.role.trim().to_owned();
        if let Rules::Managed { name, fields, .. } = &mut rules {
            for (block, (editor, dirty)) in fields.blocks.iter_mut().zip(&self.blocks) {
                if *dirty {
                    block.text = editor.text();
                }
            }
            if self.previous_role.is_none() && role.is_empty() {
                role = workflows::role_for(name)?;
            }
        }
        let models = self.models.split(',').map(str::trim).filter(|s| !s.is_empty()).map(Selector::parse).collect::<Result<_>>()?;
        Ok(Workflow { role, models, rules })
    }

    fn access(&self, agent: &str) -> Access {
        match &self.rules {
            Rules::Managed { allowed, .. } if allowed.iter().any(|s| s == agent) => Access::Allow,
            Rules::Managed { disallowed, .. } if disallowed.iter().any(|s| s == agent) => Access::Disallow,
            _ => Access::Unspecified,
        }
    }

    fn copy_from(&mut self, role: &str) {
        let Some(workflow) = self.workflows.iter().find(|workflow| workflow.role == role).cloned() else { return };
        let rules = match workflow.rules {
            Rules::Managed { name, allowed, disallowed, notes, fields } => Rules::Managed { name: format!("{name} copy"), allowed, disallowed, notes, fields },
            Rules::External { text } | Rules::HandWritten { text } => Rules::Managed { name: format!("{role} copy"), allowed: Vec::new(), disallowed: Vec::new(), notes: text, fields: ManagedFields::default() },
            Rules::None => return,
        };
        self.new_workflow();
        self.models = joined(&workflow.models);
        self.set_rules(rules);
    }

    fn edit_form(&mut self, message: Msg) {
        let external = matches!(self.rules, Rules::External { .. });
        let managed = match &mut self.rules {
            Rules::Managed { name, allowed, disallowed, fields, .. } => Some((name, allowed, disallowed, fields)),
            _ => None,
        };
        match (message, managed) {
            (Msg::Select(role), _) => drop(self.edit(&role)),
            (Msg::CopyFrom(role), _) => self.copy_from(&role),
            (Msg::Role(role), _) if !external => self.role = role,
            (Msg::Models(models), _) => self.models = models,
            (Msg::Name(value), Some((name, ..))) => *name = value,
            (Msg::Access(agent, access), Some((_, allowed, disallowed, fields))) => {
                allowed.retain(|s| *s != agent);
                disallowed.retain(|s| *s != agent);
                if access != Access::Allow {
                    fields.routing.retain(|note| note.agent != agent);
                }
                match access {
                    Access::Allow => allowed.push(agent),
                    Access::Disallow => disallowed.push(agent),
                    Access::Unspecified => {}
                }
            }
            (Msg::Description(value), Some((.., fields))) => fields.description = value,
            (Msg::Routing(agent, value), Some((_, allowed, _, fields))) if allowed.contains(&agent) => {
                fields.routing.retain(|note| note.agent != agent || !value.trim().is_empty());
                match fields.routing.iter_mut().find(|note| note.agent == agent) {
                    Some(note) => note.note = value,
                    None if !value.trim().is_empty() => fields.routing.push(RoutingNote { agent, note: value }),
                    None => {}
                }
            }
            (Msg::AddStep, Some((.., fields))) => fields.steps.push(String::new()),
            (Msg::Step(i, value), Some((.., fields))) => {
                if let Some(step) = fields.steps.get_mut(i) {
                    *step = value;
                }
            }
            (Msg::RemoveStep(i), Some((.., fields))) if i < fields.steps.len() => drop(fields.steps.remove(i)),
            (Msg::MoveStep(from, to), Some((.., fields))) => move_item(&mut fields.steps, from, to),
            (Msg::AddBlock, Some((.., fields))) => {
                fields.blocks.push(RuleBlock::default());
                self.blocks.push((text_editor::Content::new(), false));
            }
            (Msg::BlockHeading(i, value), Some((.., fields))) => {
                if let Some(block) = fields.blocks.get_mut(i) {
                    block.heading = value;
                }
            }
            (Msg::RemoveBlock(i), Some((.., fields))) if i < fields.blocks.len() => {
                fields.blocks.remove(i);
                self.blocks.remove(i);
            }
            (Msg::BlockText(i, action), _) => {
                if let Some((editor, dirty)) = self.blocks.get_mut(i) {
                    *dirty |= action.is_edit();
                    editor.perform(action);
                }
            }
            (Msg::Text(action), _) => {
                self.text.1 |= action.is_edit();
                self.text.0.perform(action);
            }
            (Msg::Delete, _) => self.confirming_delete = self.previous_role.is_some(),
            (Msg::CancelDelete, _) => self.confirming_delete = false,
            _ => {}
        }
    }

    fn body(&self, agents: &[(&str, bool)]) -> Element<'_, Message> {
        let mut list = column![action("New workflow", ButtonKind::Secondary, Some(own(Msg::New)))].spacing(sp(SpaceRole::Xs));
        for workflow in &self.workflows {
            let first = |text: &str| text.lines().find(|line| !line.trim().is_empty()).unwrap_or_default().trim().to_owned();
            let preview = match &workflow.rules {
                Rules::None => "No rules in RULES.md for this role".to_owned(),
                Rules::HandWritten { text } | Rules::External { text } => first(text),
                Rules::Managed { name, allowed, disallowed, notes, .. } => format!("{name} · Allow: {} · Disallow: {} · {}", allowed.join(", "), disallowed.join(", "), first(notes)),
            };
            let selected = self.previous_role.as_deref() == Some(workflow.role.as_str());
            list = list.push(two_line_row(workflow.role.as_str(), format!("{} · {preview}", joined(&workflow.models)), selected, own(Msg::Select(workflow.role.clone()))));
            if !matches!(workflow.rules, Rules::None) {
                list = list.push(action(format!("Copy from {}…", workflow.role), ButtonKind::Ghost, Some(own(Msg::CopyFrom(workflow.role.clone())))));
            }
        }
        let list = container(scrollable(list).height(Fill)).width(width(LayoutRole::ListWidth));
        let form = scrollable(container(self.form(agents)).padding(sp(SpaceRole::M))).style(style::scrollbar).width(Fill).height(Fill);
        row![list, form].spacing(sp(SpaceRole::L)).height(Fill).into()
    }

    fn form(&self, listed: &[(&str, bool)]) -> Element<'_, Message> {
        let caption = |s: &'static str| label(s, TextRole::Label, Tone::Muted);
        let mut form = column![].spacing(sp(SpaceRole::M)).max_width(width(LayoutRole::ContentWidth));
        if let Some(error) = &self.error {
            let changed = error.code == Errc::Conflict;
            form = form.push(errors([if changed { "Changed outside Oh My GUI — reload before saving".to_owned() } else { error.msg.clone() }]));
            form = form.push(changed.then(|| action("Reload", ButtonKind::Secondary, Some(own(Msg::Reload)))));
        }
        form = form.push(caption("Role"));
        form = match self.rules {
            Rules::External { .. } => form.push(label(self.role.as_str(), TextRole::Body, Tone::Normal)).push(caption("Edited outside Oh My GUI — edit the raw Markdown below; this workflow cannot be renamed here.")),
            _ => form.push(field("ROLE", &self.role, |s| own(Msg::Role(s)))),
        };
        form = form.push(caption("Models (comma separated)")).push(field("provider/model", &self.models, |s| own(Msg::Models(s))));
        if let Rules::Managed { name, allowed, disallowed, fields, .. } = &self.rules {
            form = form.push(caption("Name")).push(field("Research", name, |s| own(Msg::Name(s))));
            form = form.push(caption("Description")).push(field("Short description", &fields.description, |s| own(Msg::Description(s))));
            let mut agents: Vec<(String, bool)> = listed.iter().map(|(name, enabled)| ((*name).to_owned(), *enabled)).collect();
            for name in allowed.iter().chain(disallowed).filter(|name| !listed.iter().any(|(agent, _)| *agent == name.as_str())) {
                agents.push((name.clone(), false));
            }
            form = form.push(caption("Agents"));
            for (agent, enabled) in agents {
                let shown = if enabled { agent.clone() } else { format!("{agent} (disabled)") };
                let mut choices = row![label(shown, TextRole::Body, Tone::Normal)].spacing(sp(SpaceRole::S)).align_y(Alignment::Center);
                for access in [Access::Allow, Access::Disallow, Access::Unspecified] {
                    let name = agent.clone();
                    let control = radio(access.label(), access, Some(self.access(&agent)), move |choice| own(Msg::Access(name.clone(), choice))).text_size(text_size(TextRole::Label));
                    choices = choices.push(tip(control, format!("{} {agent}", access.label()), tooltip::Position::Top));
                }
                form = form.push(choices);
                if allowed.contains(&agent) {
                    let note = fields.routing.iter().find(|note| note.agent == agent).map_or("", |note| note.note.as_str());
                    form = form.push(caption("Routing note")).push(field("When to use this agent", note, move |s| own(Msg::Routing(agent.clone(), s))));
                }
            }
            form = form.push(caption("Steps"));
            for (i, step) in fields.steps.iter().enumerate() {
                let controls = row![
                    field("Step", step, move |s| own(Msg::Step(i, s))),
                    reorder(i, fields.steps.len(), &|from, to| own(Msg::MoveStep(from, to))),
                    action("Remove", ButtonKind::Danger, Some(own(Msg::RemoveStep(i))))
                ];
                form = form.push(label(format!("Step {}", i + 1), TextRole::Label, Tone::Muted)).push(controls.spacing(sp(SpaceRole::S)));
            }
            form = form.push(action("Add step", ButtonKind::Secondary, Some(own(Msg::AddStep)))).push(caption("Rule blocks"));
            for (i, block) in fields.blocks.iter().enumerate() {
                form = form
                    .push(caption("Heading"))
                    .push(field("Rule block heading", &block.heading, move |s| own(Msg::BlockHeading(i, s))))
                    .push(caption("Markdown"))
                    .push(editor(&self.blocks[i].0, "", Some(move |a| own(Msg::BlockText(i, a)))))
                    .push(action("Remove block", ButtonKind::Danger, Some(own(Msg::RemoveBlock(i)))));
            }
            form = form.push(action("Add block", ButtonKind::Secondary, Some(own(Msg::AddBlock))));
        }
        form = match self.rules {
            Rules::None => form.push(caption("No rules in RULES.md for this role")),
            Rules::Managed { .. } => form.push(caption("Notes")).push(editor(&self.text.0, "", Some(|a| own(Msg::Text(a))))),
            _ => form.push(caption("Rules markdown")).push(editor(&self.text.0, "", Some(|a| own(Msg::Text(a))))),
        };
        let mut actions = row![action("Save", ButtonKind::Primary, Some(own(Msg::Save)))].spacing(sp(SpaceRole::S));
        if self.previous_role.is_some() && !self.confirming_delete {
            actions = actions.push(action("Delete", ButtonKind::Danger, Some(own(Msg::Delete))));
        }
        form = form.push(actions);
        if self.previous_role.is_some() && self.confirming_delete {
            form = form.push(confirm("Delete this workflow?", "Delete", "Cancel", Some(own(Msg::ConfirmDelete)), own(Msg::CancelDelete)));
        }
        form.into()
    }
}

pub fn view_screen(app: &App) -> Element<'_, Message> {
    let s = &app.workflows();
    let agents: Vec<(&str, bool)> = crate::settings::agents::listed(app).collect();
    frame(Page::Workflows, s.busy.map_or_else(|| s.body(&agents), status))
}

#[cfg(test)]
mod tests {
    use super::*;
    use omgui_bus::SessionId;
    use omgui_contracts::harness::Capabilities;

    #[test]
    fn omp_sessions_follow_their_role() {
        let test = crate::app::tests::TestApp::test("omp");
        let session = SessionId::from("s".to_owned());
        let cases = [("omp", Some("DEEP"), Some("The active model role is `DEEP`. Follow the RULES.md section for that role.")), ("omp", None, None), ("codex", Some("DEEP"), None)];
        for (harness, role, want) in cases {
            let mut config = SessionConfig { model_role: role.map(str::to_owned), ..SessionConfig::default() };
            contribute(&test.app, &mut config, &Target { session: &session, harness, capabilities: Capabilities::default(), resume: false });
            assert_eq!(config.instructions.as_deref(), want, "{harness} {role:?}");
        }
    }
}
