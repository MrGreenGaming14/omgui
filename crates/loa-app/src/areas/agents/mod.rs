//! Agents: the omp agent definitions on disk and the form that builds, edits, disables or deletes one.
//! Configs › Agents draws it; the palette's New agent and Edit agent commands open it while the harness is omp.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use iced::widget::{Space, column, container, row, scrollable, text_editor};
use iced::{Alignment, Element, Fill, Task};
use loa_mcp::bridge::{self, OmpBridgeConfig};
use loa_models::service::Backend;
use loa_settings::models::agents::{self, AgentDefinition, AgentFile, AgentSource, FieldError, ModelSpec, Overwrite};
use loa_settings::models::selector::THINKING_LEVELS;
use loa_util::error::{Errc, Error, Result};
use crate::area::{Area, AreaCommand, Ctx, Listed};
use crate::kit::style::{self, ButtonKind, Tone};
use crate::kit::theme::{LayoutRole, SpaceRole, TextRole, sp, text_size, width};
use crate::kit::widgets::{label, section_header, two_line_row};
use crate::settings::{action, check, errors, field, pick};

#[cfg(test)]
mod tests;

const OMP: &str = "omp";
const NEW_TITLE: &str = "New agent";
/// Shown when the harness isn't omp.
const OMP_ONLY: &str = "Available with OMP sessions";
/// The model choice that leaves `model` out: omp picks its default.
const MODEL_DEFAULT: &str = "(omp default)";
/// The thinking level choice that leaves `thinkingLevel` out.
const THINKING_DEFAULT: &str = "(default)";

#[derive(Clone, Debug)]
pub enum Message {
    /// Opens the screen on a blank form, or on the agent with this name.
    Open, Edit(String),
    Loaded { load: Load, result: Result<Data, String> },
    /// `Pick` fills the form from a listed agent.
    Template(String), Pick(usize), New,
    Name(String), Description(String), Model(String), Thinking(String), Tool(String, bool), Spawn(String, bool), Body(text_editor::Action),
    /// `Toggle` enables or disables the agent being edited; `Confirm` answers the pending question with yes.
    Save, Toggle, Delete, Confirm, Cancel, Close,
}

/// What a read is for; `Refresh` only lists the agents, for the palette.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Load { Refresh, New, Edit(String) }

/// What a read found; `choices` is not read for [`Load::Refresh`].
#[derive(Clone, Debug)]
pub struct Data { agent_dir: PathBuf, files: Vec<AgentFile>, broken: Vec<String>, choices: Option<Choices> }

/// What the form offers, and where the tool list comes from when it isn't omp's own.
#[derive(Clone, Debug, Default)]
struct Choices { models: Vec<String>, thinking_levels: Vec<String>, tools: Vec<String>, tools_note: Option<String> }

/// A question waiting for the user's answer.
#[derive(Clone, Debug)]
enum Pending { Replace(PathBuf), Delete(PathBuf) }

/// The agents on disk and the form. `template` is the listed agent the form copies; `base` is the listed file the form was filled from (keys the form has no field
/// for stay in it), `editing` the file it edits (`None` for a new agent or a copy); after the first Save
/// (`show_errors`) the errors follow the edits. `fixed_tools` replaces asking omp, for tests.
#[derive(Default)]
pub struct State {
    agent_dir: Option<PathBuf>, files: Vec<AgentFile>, choices: Choices, ready: bool,
    base: Option<PathBuf>, editing: Option<PathBuf>, template: Option<usize>,
    name: String, description: String, model: Option<ModelSpec>, thinking: Option<String>, tools_on: Vec<String>, spawns_on: Vec<String>, body: text_editor::Content,
    errors: Vec<FieldError>, pending: Option<Pending>, show_errors: bool, fixed_tools: Option<Vec<String>>,
}

impl State {
    #[cfg(test)]
    pub(crate) fn use_tools(&mut self, tools: Vec<String>) { self.fixed_tools = Some(tools) }
    fn omp_active(ctx: &Ctx) -> bool { ctx.composer.harness().is_some_and(|harness| harness.id == OMP) }
    /// The form, for Configs › Agents: only with omp, once it has loaded.
    pub fn configs_body<'a>(&'a self, ctx: &'a Ctx) -> Option<Element<'a, Message>> { (Self::omp_active(ctx) && self.ready).then(|| self.body()) }

    fn read(&self, ctx: &Ctx, load: Load) -> Task<Message> {
        let tools = self.fixed_tools.clone().ok_or_else(|| {
            let mut config = OmpBridgeConfig::new(ctx.runtime.cwd().to_path_buf(), ctx.services.storage.dirs.data.join("omp-bridge").join("tools"));
            config.program = ctx.runtime.harnesses().get(OMP).and_then(|harness| harness.executable.clone()).unwrap_or_else(|| PathBuf::from(OMP));
            config
        });
        let full = load != Load::Refresh;
        Task::perform(read(ctx.backends.models.clone(), ctx.runtime.cwd().to_path_buf(), tools, full), move |result| Message::Loaded { load: load.clone(), result })
    }

    /// Shows the screen and reads for `load`, unless the harness isn't omp.
    fn open(&mut self, load: Load, ctx: &mut Ctx) -> Task<Message> {
        if !Self::omp_active(ctx) { ctx.notify(OMP_ONLY); return Task::none(); }
        ctx.show_screen(Self::ID);
        self.read(ctx, load)
    }

    fn loaded(&mut self, load: Load, data: Data, ctx: &mut Ctx) {
        self.agent_dir = Some(data.agent_dir);
        self.set_files(data.files);
        if let Some(choices) = data.choices { self.choices = choices; self.ready = true; }
        match &load {
            Load::Refresh => return,
            Load::Edit(name) => match self.files.iter().position(|file| file.definition.name() == name.as_str()) {
                Some(index) => self.edit(index),
                None => {
                    ctx.notify(format!("No agent named {name}"));
                    if ctx.screen() == Some(Self::ID) { ctx.close_screen(); }
                    return;
                }
            },
            Load::New => self.fill(None, false),
        }
        if !data.broken.is_empty() { ctx.notify(format!("Some agent files can't be read: {}", data.broken.join("; "))); }
    }

    fn set_files(&mut self, files: Vec<AgentFile>) {
        self.files = files;
        self.template = self.template.filter(|index| *index < self.files.len());
    }

    /// Fills the form from the listed agent at `base` (blank for `None`), as a `-copy` of it with `copy`.
    fn fill(&mut self, base: Option<usize>, copy: bool) {
        let file = base.and_then(|index| self.files.get(index));
        let def = file.map(|file| &file.definition);
        self.base = file.map(|file| file.path.clone());
        self.template = base.filter(|_| copy);
        self.name = def.map_or_else(String::new, |def| if copy { format!("{}-copy", def.name()) } else { def.name().to_owned() });
        self.description = def.map_or_else(String::new, |def| def.description().to_owned());
        self.model = def.and_then(AgentDefinition::model);
        self.thinking = def.and_then(|def| def.thinking_level().map(str::to_owned));
        self.tools_on = def.and_then(AgentDefinition::tools).unwrap_or_default();
        self.spawns_on = def.and_then(AgentDefinition::spawns).unwrap_or_default();
        self.body = text_editor::Content::with_text(def.map_or("", AgentDefinition::body));
        self.errors.clear();
        self.show_errors = false;
        self.editing = None;
        self.pending = None;
    }

    /// Fills the form from the listed agent at `index`, unchanged.
    fn edit(&mut self, index: usize) { if index < self.files.len() { self.fill(Some(index), false); self.editing = Some(self.files[index].path.clone()); } }
    fn edit_path(&mut self, path: &Path) { if let Some(index) = self.files.iter().position(|file| file.path == path) { self.edit(index); } }

    /// The other known agents, deduplicated, in list order.
    fn other_agents(&self) -> Vec<String> {
        let mut names: Vec<String> = Vec::new();
        for name in self.files.iter().map(|file| file.definition.name()) { if name != self.name.trim() && !names.iter().any(|n| n == name) { names.push(name.to_owned()); } }
        names
    }

    /// The form's fields over the listed file it started from; only keys that differ are rewritten, so an unedited definition keeps its text.
    fn definition(&self) -> Result<AgentDefinition> {
        let mut def = match self.base.as_ref().and_then(|base| self.files.iter().find(|file| file.path == *base)) {
            Some(file) => file.definition.clone(),
            None => AgentDefinition::new("", "")?,
        };
        let (name, description, body) = (self.name.trim(), self.description.trim(), self.body.text());
        let (tools, spawns) = (ordered(&self.tools_on, &self.choices.tools), ordered(&self.spawns_on, &self.other_agents()));
        if name != def.name() { def.set_name(name)?; }
        if description != def.description() { def.set_description(description)?; }
        if self.model != def.model() { def.set_model(self.model.clone())?; }
        if self.thinking.as_deref() != def.thinking_level() { def.set_thinking_level(self.thinking.as_deref())?; }
        if tools != def.tools() { def.set_tools(tools)?; }
        if spawns != def.spawns() { def.set_spawns(spawns)?; }
        if body != def.body() { def.set_body(body); }
        Ok(def)
    }

    /// The app's checks over the form; the definition when it has no problems.
    fn check(&mut self) -> Option<AgentDefinition> {
        let known: Vec<String> = self.files.iter().map(|file| file.definition.name().to_owned()).collect();
        match self.definition() {
            Ok(def) => { self.errors = agents::validate(&def, &self.choices.tools, &known); self.errors.is_empty().then_some(def) }
            Err(error) => { self.errors = vec![FieldError { field: "form", message: error.to_string() }]; None }
        }
    }

    /// Writes the form: back to the file it edits, or to a new file in the user agents directory. An agent of the same name elsewhere is replaced only after asking.
    fn save(&mut self, ctx: &mut Ctx) {
        let Some(definition) = self.check() else { return };
        if self.agent_dir.is_none() { return self.set_error("form", "omp's agent directory isn't known yet".to_owned()); }
        let clash = self.files.iter().find(|file| file.definition.name() == definition.name() && Some(&file.path) != self.editing.as_ref()).map(|file| file.path.clone());
        match (clash, self.editing.clone()) {
            (Some(path), _) => self.pending = Some(Pending::Replace(path)),
            (None, Some(path)) => self.replace_file(&definition, &path, ctx),
            (None, None) => { let result = agents::write(&self.user_agents(), &definition, Overwrite::No); self.saved(&definition, result, ctx); }
        }
    }

    /// The user confirmed replacing the file at `path` with the form.
    fn replace(&mut self, path: &Path, ctx: &mut Ctx) {
        let old = self.editing.clone();
        match self.definition() { Ok(definition) => self.replace_file(&definition, path, ctx), Err(error) => return self.show_error(error), }
        // Renaming an agent onto another one: the old file goes with the rename.
        if let Some(old) = old.filter(|old| old != path && old.exists())
            && self.editing.as_deref() == Some(path)
            && let Err(error) = agents::delete(&old)
        { self.set_error("form", error.to_string()); }
    }

    fn user_agents(&self) -> PathBuf { self.agent_dir.clone().unwrap_or_default().join("agents") }

    /// Writes `definition` over the file at `path`, into the same directory and disabled again if it was.
    fn replace_file(&mut self, definition: &AgentDefinition, path: &Path, ctx: &mut Ctx) {
        let result = self.overwrite(definition, path);
        self.saved(definition, result, ctx);
    }

    fn overwrite(&self, definition: &AgentDefinition, path: &Path) -> Result<PathBuf> {
        let dir = path.parent().map(Path::to_path_buf).unwrap_or_else(|| self.user_agents());
        let enabled = self.files.iter().find(|file| file.path == path).is_none_or(|file| file.enabled);
        let written = agents::write(&dir, definition, Overwrite::Yes)?;
        if path != written && path.exists() { agents::delete(path)?; }
        if enabled { Ok(written) } else { agents::set_enabled(&written, false) }
    }

    fn saved(&mut self, definition: &AgentDefinition, result: Result<PathBuf>, ctx: &mut Ctx) {
        match result {
            Ok(path) => {
                ctx.notify(format!("Saved {}. omp sessions started from now on can use it; sessions already running won't.", definition.name()));
                self.relist(ctx);
                self.edit_path(&path);
            }
            Err(error) => self.show_error(error),
        }
    }

    /// Keeps the form open with the reason next to the field it concerns.
    fn show_error(&mut self, error: Error) {
        let name = error.code == Errc::AlreadyExists || (error.code == Errc::InvalidArgument && error.msg.starts_with("invalid value for name"));
        self.set_error(if name { "name" } else { "form" }, error.to_string());
    }

    fn set_error(&mut self, field: &'static str, message: String) {
        self.pending = None;
        self.errors.retain(|error| error.field != field);
        self.errors.push(FieldError { field, message });
    }

    fn toggle(&mut self, ctx: &mut Ctx) {
        let Some(path) = self.editing.clone() else { return };
        let Some(enabled) = self.files.iter().find(|file| file.path == path).map(|file| file.enabled) else { return };
        match agents::set_enabled(&path, !enabled) {
            Ok(path) => {
                let verb = if enabled { "Disabled" } else { "Enabled" };
                ctx.notify(format!("{verb} {}. omp sessions started from now on pick up the change; sessions already running won't.", self.name));
                self.relist(ctx);
                self.edit_path(&path);
            }
            Err(error) => self.show_error(error),
        }
    }

    fn delete(&mut self, path: &Path, ctx: &mut Ctx) {
        match agents::delete(path) {
            Ok(()) => {
                ctx.notify(format!("Deleted {}. omp sessions started from now on won't have it; sessions already running keep it.", self.name));
                self.relist(ctx);
                self.fill(None, false);
            }
            Err(error) => self.show_error(error),
        }
    }

    /// Lists the agents again, for the screen and the palette.
    fn relist(&mut self, ctx: &Ctx) {
        let Some(agent_dir) = &self.agent_dir else { return };
        let (files, _) = agents::list(agent_dir, Some(ctx.runtime.cwd()));
        self.set_files(files);
    }

    fn pending_question(&self) -> Option<(String, &'static str)> {
        Some(match self.pending.as_ref()? {
            Pending::Replace(_) => (format!("Replace {}?", self.name.trim()), "Replace"),
            Pending::Delete(_) => (format!("Delete {}?", self.name), "Delete"),
        })
    }

    /// The agent list and the form, for a frame that has its own title.
    pub fn body(&self) -> Element<'_, Message> {
        let mut list = column![action("New agent", ButtonKind::Secondary, Some(Message::New))].spacing(sp(SpaceRole::Xs));
        if self.files.is_empty() { list = list.push(label("No agents yet", TextRole::Label, Tone::Muted)); }
        for (index, file) in self.files.iter().enumerate() {
            let source = if file.source == AgentSource::User { "User" } else { "Project" };
            let detail = if file.enabled { source.to_owned() } else { format!("{source}  ·  disabled") };
            list = list.push(two_line_row(file.definition.name(), detail, self.editing.as_ref() == Some(&file.path), Message::Pick(index)));
        }
        let list = container(scrollable(list).height(Fill)).width(width(LayoutRole::NavWidth));
        let form = scrollable(container(self.form()).padding([0.0, sp(SpaceRole::M)])).style(style::scrollbar(false)).width(Fill).height(Fill);
        row![list, form].spacing(sp(SpaceRole::L)).height(Fill).into()
    }

    /// A labelled field with its errors below.
    fn field<'a>(&'a self, name: &'static str, key: &str, input: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
        let errors = self.errors.iter().filter(|error| error.field == key).map(|error| label(error.message.as_str(), TextRole::Caption, Tone::Danger).into());
        column![label(name, TextRole::Label, Tone::Muted), input.into()].extend(errors).spacing(sp(SpaceRole::Xs)).into()
    }

    fn form(&self) -> Element<'_, Message> {
        let mut form = column![].spacing(sp(SpaceRole::M)).max_width(width(LayoutRole::ContentWidth));
        if let Some((question, yes)) = self.pending_question() {
            let (yes, no) = (action(yes, ButtonKind::Danger, Some(Message::Confirm)), action("Cancel", ButtonKind::Secondary, Some(Message::Cancel)));
            form = form.push(row![label(question, TextRole::Body, Tone::Normal), yes, no].spacing(sp(SpaceRole::S)).align_y(Alignment::Center));
        }
        if let Some(path) = &self.editing {
            let enabled = self.files.iter().find(|file| file.path == *path).is_none_or(|file| file.enabled);
            let toggle = action(if enabled { "Disable" } else { "Enable" }, ButtonKind::Secondary, Some(Message::Toggle));
            form = form.push(row![toggle, action("Delete", ButtonKind::Danger, Some(Message::Delete))].spacing(sp(SpaceRole::S)));
        }
        let form_errors: Vec<String> = self.errors.iter().filter(|error| error.field == "form").map(|error| error.message.clone()).collect();
        if !form_errors.is_empty() { form = form.push(errors(form_errors)); }
        let templates = self.templates();
        let template = templates[self.template.map_or(0, |index| index + 1)].clone();
        let mut models = vec![MODEL_DEFAULT.to_owned()];
        models.extend(self.choices.models.iter().cloned());
        let model = self.model.as_ref().map_or_else(|| MODEL_DEFAULT.to_owned(), |spec| spec.entries().join(", "));
        if !models.contains(&model) { models.push(model.clone()); }
        let levels: Vec<String> = std::iter::once(THINKING_DEFAULT.to_owned()).chain(self.choices.thinking_levels.iter().cloned()).collect();
        let thinking = self.thinking.clone().unwrap_or_else(|| THINKING_DEFAULT.to_owned());
        form = form.push(self.field("Template", "template", pick(templates, Some(template), "Blank", Message::Template)))
            .push(self.field("Name", "name", field("my-agent", &self.name, Message::Name)))
            .push(self.field("Description", "description", field("What the agent is for", &self.description, Message::Description)))
            .push(self.field("Model", "model", pick(models, Some(model), MODEL_DEFAULT, Message::Model)))
            .push(self.field("Thinking level", "thinkingLevel", pick(levels, Some(thinking), THINKING_DEFAULT, Message::Thinking)));
        let tools = column![checks(&self.choices.tools, &self.tools_on, Message::Tool)].push(self.choices.tools_note.as_ref().map(|note| label(note.as_str(), TextRole::Caption, Tone::Muted)))
            .push(self.tools_on.is_empty().then(|| label("None ticked: the agent gets omp's default tools", TextRole::Caption, Tone::Muted))).spacing(sp(SpaceRole::Xs));
        let others = self.other_agents();
        let spawns = if others.is_empty() && self.spawns_on.is_empty() { label("No other agents to spawn", TextRole::Caption, Tone::Muted).into() } else { checks(&others, &self.spawns_on, Message::Spawn) };
        let editor = text_editor(&self.body).placeholder("The agent's system prompt").on_action(Message::Body);
        let editor = editor.size(text_size(TextRole::Body)).padding(sp(SpaceRole::S)).height(width(LayoutRole::ListWidth)).style(style::editor);
        let save = row![action("Save", ButtonKind::Primary, Some(Message::Save)), Space::new().width(Fill)].align_y(Alignment::Center);
        form.push(self.field("Tools", "tools", tools)).push(self.field("May spawn", "spawns", spawns)).push(self.field("Prompt", "body", editor)).push(save).into()
    }

    /// "Blank", then a copy of each listed agent.
    fn templates(&self) -> Vec<String> { std::iter::once("Blank".to_owned()).chain(self.files.iter().map(|file| format!("Copy of {}", file.definition.name()))).collect() }

    /// The model a picked label stands for.
    fn model_choice(&self, label: &str) -> Option<ModelSpec> {
        match &self.model {
            _ if label == MODEL_DEFAULT => None,
            Some(current) if current.entries().join(", ") == label => Some(current.clone()),
            _ => Some(ModelSpec::One(label.to_owned())),
        }
    }
}

fn checks<'a>(names: &[String], selected: &[String], message: fn(String, bool) -> Message) -> Element<'a, Message> {
    let extras = selected.iter().filter(|item| !names.contains(item));
    column(names.iter().chain(extras).map(|name| {
        let item = name.clone();
        check(selected.contains(name), name.clone(), move |on| message(item.clone(), on))
    })).spacing(sp(SpaceRole::Xs)).into()
}

/// `selected` in the order of `known`, unknown entries last; `None` when nothing is selected.
fn ordered(selected: &[String], known: &[String]) -> Option<Vec<String>> {
    let mut out: Vec<String> = known.iter().filter(|item| selected.contains(item)).cloned().collect();
    out.extend(selected.iter().filter(|item| !known.contains(item)).cloned());
    (!out.is_empty()).then_some(out)
}

fn toggle(list: &mut Vec<String>, item: String, on: bool) {
    list.retain(|entry| *entry != item);
    if on { list.push(item); }
}

/// Resolves omp's agent directory, lists the agents and, when `full`, reads the models and tools the form offers (`tools` fixed, or listed by omp through the bridge).
async fn read(backend: Backend, project: PathBuf, tools: std::result::Result<Vec<String>, OmpBridgeConfig>, full: bool) -> Result<Data, String> {
    let agent_dir = backend.files().await.map_err(|error| format!("Can't find omp's agent directory: {error}"))?.agent_dir;
    let (files, broken) = agents::list(&agent_dir, Some(&project));
    let broken = broken.into_iter().map(|(path, error)| format!("{}: {error}", path.display())).collect();
    if !full { return Ok(Data { agent_dir, files, broken, choices: None }); }
    let defaults = |reason: String| (bridge::DEFAULT_TOOLS.iter().map(|tool| (*tool).to_owned()).collect(), Some(format!("Showing omp's default tools: {reason}")));
    let (tools, tools_note) = match tools {
        Ok(tools) => (tools, None),
        Err(bridge) => match bridge::list_omp_tools(&bridge).await {
            Ok(listed) if !listed.is_empty() => (listed.into_iter().map(|(name, _)| name).collect(), None),
            Ok(_) => defaults("omp reported no tools".to_owned()),
            Err(error) => defaults(error.to_string()),
        },
    };
    // omp's role aliases (`@default`), then its `provider/model` ids; empty when the catalog can't be read.
    let mut models = Vec::new();
    if let Ok(catalog) = backend.catalog().await {
        let mut roles: Vec<String> = catalog.roles.iter().map(|assignment| format!("@{}", assignment.role)).collect();
        let mut ids: Vec<String> = catalog.models.iter().map(|info| info.model.selector()).collect();
        for list in [&mut roles, &mut ids] { list.sort(); list.dedup(); }
        models = roles.into_iter().chain(ids).collect();
    }
    let thinking_levels = THINKING_LEVELS.map(str::to_owned).to_vec();
    Ok(Data { agent_dir, files, broken, choices: Some(Choices { models, thinking_levels, tools, tools_note }) })
}

impl Area for State {
    const ID: &'static str = "agents";
    const COMMANDS: &'static [AreaCommand<Self>] = &[
        AreaCommand::<Self>::new("agents.new", NEW_TITLE, "Agents", |state, _, ctx| state.open(Load::New, ctx)).listed(Listed::When(|_, ctx| State::omp_active(ctx).then_some(NEW_TITLE))),
        AreaCommand::<Self>::new("agents.edit.", "", "Agents", |state, name, ctx| state.open(Load::Edit(name.to_owned()), ctx)).listed(Listed::Each(|state, ctx| {
            if !State::omp_active(ctx) { return Vec::new(); }
            let mut seen = HashSet::new();
            state.files.iter().map(|file| file.definition.name()).filter(|name| seen.insert(*name)).map(|name| (name.to_owned(), format!("Edit agent: {name}"))).collect()
        })),
    ];

    type Message = Message;

    fn new(ctx: &mut Ctx) -> (Self, Task<Message>) {
        let state = Self::default();
        // The palette lists the agents it can edit.
        let task = if ctx.runtime.harnesses().runnable(OMP).is_some() { state.read(ctx, Load::Refresh) } else { Task::none() };
        (state, task)
    }

    fn update(&mut self, message: Message, ctx: &mut Ctx) -> Task<Message> {
        let is_edit = matches!(message, Message::Name(_) | Message::Description(_) | Message::Model(_) | Message::Thinking(_) | Message::Tool(..) | Message::Spawn(..) | Message::Body(_));
        match message {
            Message::Open => return self.open(Load::New, ctx),
            Message::Edit(name) => return self.open(Load::Edit(name), ctx),
            Message::Loaded { load, result: Ok(data) } => self.loaded(load, data, ctx),
            Message::Loaded { load, result: Err(error) } if load != Load::Refresh => ctx.notify(error),
            Message::Loaded { .. } => {}
            Message::Close => ctx.close_screen(),
            Message::Save => {
                self.pending = None;
                self.show_errors = true;
                self.save(ctx);
            }
            Message::Toggle => self.toggle(ctx),
            Message::Delete => self.pending = self.editing.clone().map(Pending::Delete),
            Message::Cancel => self.pending = None,
            Message::Confirm => match self.pending.take() {
                Some(Pending::Replace(path)) => self.replace(&path, ctx),
                Some(Pending::Delete(path)) => self.delete(&path, ctx),
                None => {}
            },
            Message::Template(label) => {
                let copied = self.templates().iter().position(|template| *template == label).and_then(|index| index.checked_sub(1));
                self.fill(copied, true);
            }
            Message::New => self.fill(None, false),
            Message::Pick(index) => self.edit(index),
            Message::Name(name) => self.name = name,
            Message::Description(description) => self.description = description,
            Message::Model(choice) => self.model = self.model_choice(&choice),
            Message::Thinking(choice) => self.thinking = (choice != THINKING_DEFAULT).then_some(choice),
            Message::Tool(tool, on) => toggle(&mut self.tools_on, tool, on),
            Message::Spawn(agent, on) => toggle(&mut self.spawns_on, agent, on),
            Message::Body(action) => self.body.perform(action),
        }
        // Once Save showed errors, every edit checks again.
        if self.show_errors && is_edit { self.check(); }
        Task::none()
    }

    fn view_screen<'a>(&'a self, _: &'a Ctx) -> Option<Element<'a, Message>> {
        let close = action("Close", ButtonKind::Ghost, Some(Message::Close)).into();
        Some(column![section_header("Agents", [close]), self.body()].spacing(sp(SpaceRole::M)).padding(sp(SpaceRole::M)).into())
    }
}
