//! Workflows: omp model roles with their `RULES.md` sections, edited on the models screen's Workflows page,
//! offered in the composer and passed to omp sessions as instructions.

use iced::widget::{column, container, radio, row, scrollable, text_editor, tooltip};
use iced::{Alignment, Element, Fill, Task};
use loa_contracts::harness::SessionConfig;
use loa_models::service::Backend;
use loa_settings::models::agents;
use loa_settings::models::selector::Selector;
use loa_settings::models::workflows::{self, ManagedFields, RoutingNote, RuleBlock, Rules, Workflow, WorkflowSnapshot};
use loa_util::error::{Errc, Error, Result};
use crate::area::{Area, AreaCommand, Ctx, Listed, Request, Target};
use crate::kit::style::{self, ButtonKind, Surface, Tone};
use crate::kit::theme::{LayoutRole, SpaceRole, TextRole, sp, text_size, width};
use crate::kit::widgets::{label, two_line_row};
use crate::runtime::session::SessionEvent;
use crate::session::composer::{WorkflowKind, WorkflowOption};
use crate::settings::models::{self as models, Page};
use crate::settings::{action, errors, field};

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access { Allow, Disallow, Unspecified }

impl Access {
    fn label(self) -> &'static str { ["Allow", "Disallow", "Not set"][self as usize] }
}

#[derive(Clone, Debug)]
pub enum Message {
    Open, New, Edit(String), Page(Page), Close, Reload,
    /// Use the workflow's role for the session.
    Pick(String),
    Loaded { load: Load, result: Result<Data> },
    Saved { role: Option<String>, result: Result<()> },
    Select(String), Role(String), Name(String), Models(String), Access(String, Access), Description(String), Routing(String, String),
    /// `SwapStep(i)` swaps step `i` with the next one.
    AddStep, Step(usize, String), RemoveStep(usize), SwapStep(usize),
    AddBlock, BlockHeading(usize, String), BlockText(usize, text_editor::Action), RemoveBlock(usize),
    CopyFrom(String), Text(text_editor::Action), Save, Delete, ConfirmDelete, CancelDelete,
}

#[derive(Clone, Debug)]
pub enum Load { Refresh, Open, New, Edit(String) }

/// The workflows, the snapshot they were read with, and each agent's name and whether it is enabled.
#[derive(Clone, Debug)]
pub struct Data { workflows: Vec<Workflow>, snapshot: WorkflowSnapshot, agents: Vec<(String, bool)> }

/// The workflows and the form: `previous_role` is the role being edited (`None` for a new one), `models` comma
/// separated selectors, `text` the notes of a managed section or the whole text of another, and each editor whether it was edited.
pub struct State {
    backend: Backend, workflows: Vec<Workflow>, snapshot: Option<WorkflowSnapshot>, agents: Vec<(String, bool)>, busy: Option<&'static str>,
    previous_role: Option<String>, role: String, models: String, rules: Rules,
    text: (text_editor::Content, bool), blocks: Vec<(text_editor::Content, bool)>, error: Option<Error>, confirming_delete: bool,
}

fn blank() -> Rules { Rules::Managed { name: String::new(), allowed: Vec::new(), disallowed: Vec::new(), notes: String::new(), fields: ManagedFields::default() } }
fn joined(models: &[Selector]) -> String { models.iter().map(ToString::to_string).collect::<Vec<_>>().join(", ") }

impl State {
    fn read(&self, ctx: &Ctx, load: Load) -> Task<Message> {
        let backend = self.backend.clone();
        let project = ctx.runtime.cwd().to_path_buf();
        let read = async move {
            let files = backend.files().await?;
            let (workflows, snapshot) = backend.load_workflows().await?;
            let agents = agents::list(&files.agent_dir, Some(&project)).0.into_iter().map(|file| (file.definition.name().to_owned(), file.enabled)).collect();
            Ok::<_, Error>(Data { workflows, snapshot, agents })
        };
        Task::perform(read, move |result| Message::Loaded { load: load.clone(), result })
    }

    fn open(&mut self, load: Load, ctx: &mut Ctx) -> Task<Message> {
        ctx.show_screen(Self::ID);
        if self.busy.is_some() { return Task::none(); }
        self.reload(ctx, load)
    }

    fn reload(&mut self, ctx: &Ctx, load: Load) -> Task<Message> {
        let load = match (load, &self.previous_role) { (Load::Open, Some(role)) => Load::Edit(role.clone()), (load, _) => load, };
        self.busy = Some("Reading workflows…");
        self.read(ctx, load)
    }

    fn harness(ctx: &Ctx) -> Option<&str> { ctx.runtime.sessions().active().and_then(|s| s.harness_id()).or(ctx.runtime.sessions().harness.as_deref()) }

    /// Offers the workflows in the composer, marking the session's role.
    pub(crate) fn sync(&self, ctx: &mut Ctx) {
        let omp = Self::harness(ctx) == Some("omp");
        let current = match ctx.runtime.sessions().active() {
            Some(session) => session.dom().root().and_then(|root| root.str_attr(loa_core::attr::MODEL_ROLE)),
            None => ctx.composer.models().1.and_then(|model| model.role.as_deref()),
        }.map(str::to_owned);
        let options = self.workflows.iter().map(|workflow| {
                let (label, kind) = match &workflow.rules {
                    Rules::Managed { name, .. } => (name.clone(), WorkflowKind::Managed),
                    Rules::HandWritten { .. } | Rules::External { .. } => (workflow.role.clone(), WorkflowKind::HandWritten),
                    Rules::None => (workflow.role.clone(), WorkflowKind::None),
                };
                WorkflowOption { role: workflow.role.clone(), label, kind, current: current.as_deref() == Some(workflow.role.as_str()) }
            }).collect();
        ctx.composer.set_workflows(options, omp);
    }

    fn pick(&self, role: &str, ctx: &mut Ctx) {
        if Self::harness(ctx) != Some("omp") { return ctx.notify("Available with OMP sessions"); }
        ctx.request(Request::Forward(Box::new(crate::app::Message::area(crate::areas::models::Message::PickRole(role.to_owned())))));
    }

    fn new_workflow(&mut self) {
        self.previous_role = None;
        self.role.clear();
        self.models.clear();
        self.set_rules(blank());
        self.error = None;
        self.confirming_delete = false;
    }

    fn edit(&mut self, role: &str) -> bool {
        let Some(workflow) = self.workflows.iter().find(|workflow| workflow.role == role).cloned() else { return false };
        self.new_workflow();
        self.previous_role = Some(workflow.role.clone());
        self.role = workflow.role;
        self.models = joined(&workflow.models);
        self.set_rules(workflow.rules);
        true
    }

    fn set_rules(&mut self, rules: Rules) {
        let text = match &rules { Rules::Managed { notes: text, .. } | Rules::HandWritten { text } | Rules::External { text } => text.as_str(), Rules::None => "" };
        self.text = (text_editor::Content::with_text(text), false);
        self.blocks = match &rules {
            Rules::Managed { fields, .. } => fields.blocks.iter().map(|block| (text_editor::Content::with_text(&block.text), false)).collect(),
            _ => Vec::new(),
        };
        self.rules = rules;
    }

    /// The workflow the form describes.
    fn draft(&self) -> Result<Workflow> {
        let mut rules = self.rules.clone();
        if let (Rules::Managed { notes: text, .. } | Rules::HandWritten { text } | Rules::External { text }, true) = (&mut rules, self.text.1) { *text = self.text.0.text(); }
        let mut role = self.role.trim().to_owned();
        if let Rules::Managed { name, fields, .. } = &mut rules {
            for (block, (editor, dirty)) in fields.blocks.iter_mut().zip(&self.blocks) { if *dirty { block.text = editor.text(); } }
            if self.previous_role.is_none() && role.is_empty() { role = workflows::role_for(name)?; }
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

    fn save(&mut self) -> Task<Message> {
        let Some(snapshot) = self.snapshot.clone() else { return Task::none() };
        let workflow = match self.draft() { Ok(workflow) => workflow, Err(error) => return { self.error = Some(error); Task::none() }, };
        let (backend, previous, role) = (self.backend.clone(), self.previous_role.clone(), workflow.role.clone());
        self.busy = Some("Saving workflow…");
        Task::perform(async move { backend.save_workflow(&workflow, previous.as_deref(), &snapshot).await }, move |result| Message::Saved { role: Some(role.clone()), result })
    }

    fn delete(&mut self) -> Task<Message> {
        let (Some(snapshot), Some(role)) = (self.snapshot.clone(), self.previous_role.clone()) else { return Task::none() };
        let backend = self.backend.clone();
        self.busy = Some("Deleting workflow…");
        Task::perform(async move { backend.delete_workflow(&role, &snapshot).await }, |result| Message::Saved { role: None, result })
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

    /// Applies a form edit.
    fn edit_form(&mut self, message: Message) {
        let external = matches!(self.rules, Rules::External { .. });
        let managed = match &mut self.rules {
            Rules::Managed { name, allowed, disallowed, fields, .. } => Some((name, allowed, disallowed, fields)),
            _ => None,
        };
        match (message, managed) {
            (Message::Role(role), _) if !external => self.role = role,
            (Message::Models(models), _) => self.models = models,
            (Message::Name(value), Some((name, ..))) => *name = value,
            (Message::Access(agent, access), Some((_, allowed, disallowed, fields))) => {
                allowed.retain(|s| *s != agent);
                disallowed.retain(|s| *s != agent);
                if access != Access::Allow { fields.routing.retain(|note| note.agent != agent); }
                match access {
                    Access::Allow => allowed.push(agent),
                    Access::Disallow => disallowed.push(agent),
                    Access::Unspecified => {}
                }
            }
            (Message::Description(value), Some((.., fields))) => fields.description = value,
            (Message::Routing(agent, value), Some((_, allowed, _, fields))) if allowed.contains(&agent) => {
                fields.routing.retain(|note| note.agent != agent || !value.trim().is_empty());
                match fields.routing.iter_mut().find(|note| note.agent == agent) {
                    Some(note) => note.note = value,
                    None if !value.trim().is_empty() => fields.routing.push(RoutingNote { agent, note: value }),
                    None => {}
                }
            }
            (Message::AddStep, Some((.., fields))) => fields.steps.push(String::new()),
            (Message::Step(i, value), Some((.., fields))) => { if let Some(step) = fields.steps.get_mut(i) { *step = value; } }
            (Message::RemoveStep(i), Some((.., fields))) if i < fields.steps.len() => _ = fields.steps.remove(i),
            (Message::SwapStep(i), Some((.., fields))) if i + 1 < fields.steps.len() => fields.steps.swap(i, i + 1),
            (Message::AddBlock, Some((.., fields))) => {
                fields.blocks.push(RuleBlock::default());
                self.blocks.push((text_editor::Content::new(), false));
            }
            (Message::BlockHeading(i, value), Some((.., fields))) => { if let Some(block) = fields.blocks.get_mut(i) { block.heading = value; } }
            (Message::RemoveBlock(i), Some((.., fields))) if i < fields.blocks.len() => { fields.blocks.remove(i); self.blocks.remove(i); }
            (Message::BlockText(i, action), _) => { if let Some((editor, dirty)) = self.blocks.get_mut(i) { *dirty |= action.is_edit(); editor.perform(action); } }
            (Message::Text(action), _) => { self.text.1 |= action.is_edit(); self.text.0.perform(action); }
            (Message::Delete, _) => self.confirming_delete = self.previous_role.is_some(),
            (Message::CancelDelete, _) => self.confirming_delete = false,
            _ => {}
        }
    }

    fn body(&self) -> Element<'_, Message> {
        let mut list = column![action("New workflow", ButtonKind::Secondary, Some(Message::New))].spacing(sp(SpaceRole::Xs));
        for workflow in &self.workflows {
            // Sections run long: the row shows their first line.
            let first = |text: &str| text.lines().find(|line| !line.trim().is_empty()).unwrap_or_default().trim().to_owned();
            let preview = match &workflow.rules {
                Rules::None => "No rules in RULES.md for this role".to_owned(),
                Rules::HandWritten { text } | Rules::External { text } => first(text),
                Rules::Managed { name, allowed, disallowed, notes, .. } => format!("{name} · Allow: {} · Disallow: {} · {}", allowed.join(", "), disallowed.join(", "), first(notes)),
            };
            let models = joined(&workflow.models);
            let selected = self.previous_role.as_deref() == Some(workflow.role.as_str());
            list = list.push(two_line_row(workflow.role.as_str(), format!("{models} · {preview}"), selected, Message::Select(workflow.role.clone())));
            if !matches!(workflow.rules, Rules::None) { list = list.push(action(format!("Copy from {}…", workflow.role), ButtonKind::Ghost, Some(Message::CopyFrom(workflow.role.clone())))); }
        }
        let list = container(scrollable(list).height(Fill)).width(width(LayoutRole::ListWidth));
        let form = scrollable(container(self.form()).padding(sp(SpaceRole::M))).style(style::scrollbar(false)).width(Fill).height(Fill);
        row![list, form].spacing(sp(SpaceRole::L)).height(Fill).into()
    }

    fn form(&self) -> Element<'_, Message> {
        let caption = |s: &'static str| label(s, TextRole::Label, Tone::Muted);
        let mut form = column![].spacing(sp(SpaceRole::M)).max_width(width(LayoutRole::ContentWidth));
        if let Some(error) = &self.error {
            let changed = error.code == Errc::Conflict;
            form = form.push(errors([if changed { "Changed outside Loa — reload before saving".to_owned() } else { error.msg.clone() }]));
            form = form.push(changed.then(|| action("Reload", ButtonKind::Secondary, Some(Message::Reload))));
        }
        form = form.push(caption("Role"));
        form = match self.rules {
            Rules::External { .. } => form.push(label(self.role.as_str(), TextRole::Body, Tone::Normal)).push(caption("Edited outside Loa — edit the raw Markdown below; this workflow cannot be renamed here.")),
            _ => form.push(field("ROLE", &self.role, Message::Role)),
        };
        form = form.push(caption("Models (comma separated)")).push(field("provider/model", &self.models, Message::Models));
        if let Rules::Managed { name, allowed, disallowed, fields, .. } = &self.rules {
            form = form.push(caption("Name")).push(field("Research", name, Message::Name));
            form = form.push(caption("Description")).push(field("Short description", &fields.description, Message::Description));
            let mut agents = self.agents.clone();
            for name in allowed.iter().chain(disallowed).filter(|name| !self.agents.iter().any(|(agent, _)| agent == *name)) { agents.push((name.clone(), false)); }
            form = form.push(caption("Agents"));
            for (agent, enabled) in agents {
                let shown = if enabled { agent.clone() } else { format!("{agent} (disabled)") };
                let mut choices = row![label(shown, TextRole::Body, Tone::Normal)].spacing(sp(SpaceRole::S)).align_y(Alignment::Center);
                for access in [Access::Allow, Access::Disallow, Access::Unspecified] {
                    let name = agent.clone();
                    let control = radio(access.label(), access, Some(self.access(&agent)), move |choice| Message::Access(name.clone(), choice)).text_size(text_size(TextRole::Label));
                    let tip = container(label(format!("{} {agent}", access.label()), TextRole::Caption, Tone::Normal)).padding(sp(SpaceRole::Xs)).style(style::container(Surface::Popup));
                    choices = choices.push(tooltip(control, tip, tooltip::Position::Top));
                }
                form = form.push(choices);
                if allowed.contains(&agent) {
                    let note = fields.routing.iter().find(|note| note.agent == agent).map_or("", |note| note.note.as_str());
                    form = form.push(caption("Routing note")).push(field("When to use this agent", note, move |s| Message::Routing(agent.clone(), s)));
                }
            }
            form = form.push(caption("Steps"));
            for (i, step) in fields.steps.iter().enumerate() {
                let controls = row![
                    field("Step", step, move |s| Message::Step(i, s)),
                    action("Up", ButtonKind::Secondary, (i > 0).then(|| Message::SwapStep(i - 1))),
                    action("Down", ButtonKind::Secondary, (i + 1 < fields.steps.len()).then_some(Message::SwapStep(i))),
                    action("Remove", ButtonKind::Danger, Some(Message::RemoveStep(i)))
                ];
                form = form.push(label(format!("Step {}", i + 1), TextRole::Label, Tone::Muted)).push(controls.spacing(sp(SpaceRole::S)));
            }
            form = form.push(action("Add step", ButtonKind::Secondary, Some(Message::AddStep))).push(caption("Rule blocks"));
            for (i, block) in fields.blocks.iter().enumerate() {
                form = form.push(caption("Heading")).push(field("Rule block heading", &block.heading, move |s| Message::BlockHeading(i, s)))
                    .push(caption("Markdown")).push(editor(&self.blocks[i].0, move |a| Message::BlockText(i, a))).push(action("Remove block", ButtonKind::Danger, Some(Message::RemoveBlock(i))));
            }
            form = form.push(action("Add block", ButtonKind::Secondary, Some(Message::AddBlock)));
        }
        form = match self.rules {
            Rules::None => form.push(caption("No rules in RULES.md for this role")),
            Rules::Managed { .. } => form.push(caption("Notes")).push(editor(&self.text.0, Message::Text)),
            _ => form.push(caption("Rules markdown")).push(editor(&self.text.0, Message::Text)),
        };
        let mut actions = row![action("Save", ButtonKind::Primary, Some(Message::Save))].spacing(sp(SpaceRole::S));
        if self.previous_role.is_some() {
            actions = if self.confirming_delete {
                actions.push(action("Confirm delete", ButtonKind::Danger, Some(Message::ConfirmDelete))).push(action("Cancel", ButtonKind::Secondary, Some(Message::CancelDelete)))
            } else { actions.push(action("Delete", ButtonKind::Danger, Some(Message::Delete))) };
        }
        form.push(actions).into()
    }
}

fn editor<'a>(content: &'a text_editor::Content, on: impl Fn(text_editor::Action) -> Message + 'a) -> Element<'a, Message> {
    text_editor(content).on_action(on).size(text_size(TextRole::Body)).padding(sp(SpaceRole::S)).height(width(LayoutRole::ListWidth)).style(style::editor).into()
}

impl Area for State {
    const ID: &'static str = "workflows";
    const COMMANDS: &'static [AreaCommand<Self>] = &[
        AreaCommand::<Self>::new("workflows.new", "New workflow", "Workflows", |s, _, ctx| s.open(Load::New, ctx)),
        AreaCommand::<Self>::new("workflows.edit.", "", "Workflows", |s, role, ctx| s.open(Load::Edit(role.to_owned()), ctx))
            .listed(Listed::Each(|s, _| s.workflows.iter().map(|w| (w.role.clone(), format!("Edit workflow: {}", w.role))).collect())),
        AreaCommand::<Self>::new("workflows.use.", "", "Workflows", |s, role, ctx| {
            s.pick(role, ctx);
            Task::none()
        }).listed(Listed::Each(|s, _| s.workflows.iter().map(|w| (w.role.clone(), format!("Use workflow: {}", w.role))).collect())),
    ];
    type Message = Message;

    fn new(ctx: &mut Ctx) -> (Self, Task<Message>) {
        let (backend, text) = (ctx.backends.models.clone(), (text_editor::Content::new(), false));
        let state = Self { backend, workflows: Vec::new(), snapshot: None, agents: Vec::new(), busy: None, previous_role: None, role: String::new(), models: String::new(), rules: blank(), text, blocks: Vec::new(), error: None, confirming_delete: false };
        state.sync(ctx);
        let task = state.read(ctx, Load::Refresh);
        (state, task)
    }

    /// Runs after the models area's pending selection has contributed.
    fn contribute(&self, config: &mut SessionConfig, target: &Target<'_>, ctx: &Ctx) {
        if target.harness != "omp" { return; }
        // A resumed session keeps the role its `<session>` records.
        let recorded = || ctx.runtime.sessions().get(&config.session_id)?.dom().root()?.str_attr(loa_core::attr::MODEL_ROLE).map(str::to_owned);
        if let Some(role) = config.model_role.clone().or_else(|| if target.resume { recorded() } else { None }) {
            config.instructions = Some(format!("The active model role is `{role}`. Follow the RULES.md section for that role."));
        }
    }

    fn update(&mut self, message: Message, ctx: &mut Ctx) -> Task<Message> {
        match message {
            Message::Open => self.open(Load::Open, ctx),
            Message::New => match self.busy {
                // The palette's New and the form's New button.
                None if ctx.screen() == Some(Self::ID) => { self.new_workflow(); Task::none() }
                _ => self.open(Load::New, ctx),
            },
            Message::Edit(role) => self.open(Load::Edit(role), ctx),
            Message::Pick(role) => { self.pick(&role, ctx); Task::none() }
            Message::Page(Page::Workflows) => Task::none(),
            Message::Page(page) => {
                ctx.request(Request::Forward(Box::new(crate::app::Message::area(crate::areas::models::Message::Show(page)))));
                Task::none()
            }
            Message::Close => { ctx.close_screen(); Task::none() }
            Message::Loaded { load: Load::Refresh, .. } if self.snapshot.is_some() || self.busy.is_some() => Task::none(), // The startup read must not replace a newer snapshot.
            Message::Loaded { load, result } => {
                self.busy = None;
                match result {
                    Ok(data) => {
                        (self.workflows, self.snapshot, self.agents, self.error) = (data.workflows, Some(data.snapshot), data.agents, None);
                        match load {
                            Load::New => self.new_workflow(),
                            Load::Edit(role) if !self.edit(&role) => { self.new_workflow(); ctx.notify(format!("No workflow {role}")); }
                            _ => {}
                        }
                        self.sync(ctx);
                    }
                    Err(error) if !matches!(load, Load::Refresh) => self.error = Some(error),
                    Err(_) => {}
                }
                Task::none()
            }
            Message::Saved { role, result } => match result {
                Ok(()) => {
                    ctx.notify(if role.is_some() { "Workflow saved" } else { "Workflow deleted" });
                    self.reload(ctx, role.map_or(Load::New, Load::Edit))
                }
                Err(error) => { (self.busy, self.error) = (None, Some(error)); Task::none() }
            },
            _ if self.busy.is_some() => Task::none(),
            // The form goes back to what is on disk: a Save then can't overwrite the change it missed.
            Message::Reload if self.error.as_ref().is_some_and(|error| error.code == Errc::Conflict) => self.reload(ctx, Load::Open),
            Message::Select(role) => { self.edit(&role); Task::none() }
            Message::CopyFrom(role) => { self.copy_from(&role); Task::none() }
            Message::Save => self.save(),
            Message::ConfirmDelete if self.confirming_delete => { self.confirming_delete = false; self.delete() }
            message => { self.edit_form(message); Task::none() }
        }
    }

    fn view_screen<'a>(&'a self, _: &'a Ctx) -> Option<Element<'a, Message>> {
        let body = self.busy.map_or_else(|| self.body(), models::status);
        Some(models::frame(Page::Workflows, body, Message::Page, Message::Close))
    }

    fn on_session_event(&mut self, _: &SessionEvent, ctx: &mut Ctx) -> Task<Message> {
        self.sync(ctx);
        Task::none()
    }
}
