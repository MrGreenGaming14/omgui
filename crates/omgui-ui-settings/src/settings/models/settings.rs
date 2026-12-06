use omgui_ui_kit::widgets::{Field, Form, action, card, check, errors, field, form_view, label, labeled, move_item, pick, reorder, scroll, section};
use iced::widget::{Column, Id, column, container, row};
use iced::{Alignment, Element, Fill};
use omgui_settings::models::selector::THINKING_LEVELS;
use omgui_settings::models::settings::{AuthMode, CustomProvider, FieldKind, FieldValue, ModelOverride, ModelSettings, OVERRIDE_FIELDS, OverrideField, RoleChain, ValidationError, is_env_var_name, is_provider_id};
use omgui_ui_kit::style::{ButtonKind, Tone};
use omgui_ui_kit::theme::{SpaceRole, TextRole, sp};
use omgui_ui_kit::text::filter as filter_text;
use std::collections::BTreeMap;
use std::sync::LazyLock;

const HARNESS_DEFAULT: &str = "default";
const EFFORT_DEFAULT: &str = "default";
const COMPLETION_LIMIT: usize = 8;
type Errors = BTreeMap<&'static str, String>;

/// One text input the Tab key completes: an add-model input, an in-place chain entry, or the override input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[doc(hidden)]
pub enum Focus { Chain(usize), Entry(usize, usize), Override }

#[doc(hidden)]
pub fn focus_id(focus: Focus) -> Id {
    match focus {
        Focus::Chain(i) => Id::from(format!("models-chain-input-{i}")),
        Focus::Entry(i, j) => Id::from(format!("models-chain-entry-{i}-{j}")),
        Focus::Override => Id::new("models-override-input"),
    }
}

#[derive(Clone, Debug)]
struct Completion { focus: Focus, applied: String, matches: Vec<String>, index: usize }

/// Splits `provider/model:high` into the model and the thinking level omp knows.
fn split_thinking(entry: &str) -> (&str, Option<&str>) {
    match entry.rsplit_once(':') {
        Some((model, level)) if THINKING_LEVELS.contains(&level) => (model, Some(level)),
        _ => (entry, None),
    }
}

fn entry_thinking(entry: &str) -> Option<&str> {
    let tail = entry.rsplit(',').next().unwrap_or(entry).trim();
    split_thinking(tail).1
}

/// Replaces the last selector of a comma-joined `modelRoles` entry, leaving earlier candidates in order.
fn replace_tail(entry: &str, model: &str, thinking: Option<&str>) -> String {
    let prefix = entry.rfind(',').map_or("", |at| {
        let raw = &entry[at + 1..];
        &entry[..at + 1 + raw.len() - raw.trim_start().len()]
    });
    let suffix = thinking.map_or_else(String::new, |level| format!(":{level}"));
    format!("{prefix}{model}{suffix}")
}

fn with_thinking(entry: &str, level: &str) -> String {
    let tail = entry.rsplit(',').next().unwrap_or(entry).trim();
    let (model, _) = split_thinking(tail);
    replace_tail(entry, model, (level != EFFORT_DEFAULT).then_some(level))
}

static OVERRIDE_FORM: LazyLock<Vec<Field>> = LazyLock::new(|| {
    let placeholder = |k| match k { FieldKind::Count => "whole number", FieldKind::Flag => "true or false", FieldKind::Text => "" };
    OVERRIDE_FIELDS.iter().map(|&(key, k)| Field { key, label: key, placeholder: placeholder(k) }).collect()
});

const PROVIDER_FORM: [Field; 5] = [
    Field { key: "id", label: "Id", placeholder: "my-provider" },
    Field { key: "base_url", label: "Base URL", placeholder: "https://example.com/v1" },
    Field { key: "api", label: "API", placeholder: "openai-completions" },
    Field { key: "api_key_env", label: "API key variable", placeholder: "MY_PROVIDER_API_KEY" },
    Field { key: "models", label: "Models", placeholder: "model-a, model-b" },
];

fn parse(kind: FieldKind, raw: &str) -> Result<Option<FieldValue>, String> {
    let raw = raw.trim();
    if raw.is_empty() { return Ok(None) }
    Ok(Some(match kind {
        FieldKind::Count => FieldValue::Int(raw.parse().ok().filter(|n| *n > 0).ok_or_else(|| format!("\"{raw}\" is not a whole number above zero"))?),
        FieldKind::Flag => FieldValue::Bool(raw.parse().map_err(|_| format!("\"{raw}\" is not true or false"))?),
        FieldKind::Text => FieldValue::Text(raw.to_owned()),
    }))
}

#[derive(Clone, Debug, PartialEq)]
struct Values { fields: &'static [Field], values: Vec<String> }

impl Form for Values {
    fn fields(&self) -> &[Field] { self.fields }
    fn get(&self, key: &str) -> String { self.fields.iter().position(|f| f.key == key).map_or_else(String::new, |i| self.values[i].clone()) }
    fn set(&mut self, key: &str, value: &str) -> Result<(), String> {
        let i = self.fields.iter().position(|f| f.key == key).ok_or_else(|| format!("no field {key}"))?;
        self.values[i] = value.to_owned();
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq)]
struct OverrideDraft { selector: String, form: Values }

impl OverrideDraft {
    fn new(o: &ModelOverride) -> Self {
        let raw = |key: &str| o.fields.iter().find(|f| f.key == key).map_or_else(String::new, |f| match &f.value {
            FieldValue::Text(s) => s.clone(),
            FieldValue::Int(n) => n.to_string(),
            FieldValue::Float(n) => n.to_string(),
            FieldValue::Bool(b) => b.to_string(),
        });
        Self { selector: o.selector.clone(), form: Values { fields: &OVERRIDE_FORM, values: OVERRIDE_FIELDS.iter().map(|(key, _)| raw(key)).collect() } }
    }

    fn parsed(&self) -> (Vec<OverrideField>, Errors) {
        let (mut fields, mut errors) = (Vec::new(), Errors::new());
        for (&(key, k), raw) in OVERRIDE_FIELDS.iter().zip(&self.form.values) {
            match parse(k, raw) {
                Ok(value) => fields.extend(value.map(|value| OverrideField { key: key.to_owned(), value })),
                Err(e) => { errors.insert(key, e); }
            }
        }
        (fields, errors)
    }
}

#[derive(Clone, Debug, PartialEq)]
struct ProviderDraft { form: Values, auth: AuthMode }

impl ProviderDraft {
    fn new(p: &CustomProvider) -> Self { Self { form: Values { fields: &PROVIDER_FORM, values: vec![p.id.clone(), p.base_url.clone(), p.api.clone(), p.api_key_env.clone(), p.models.join(", ")] }, auth: p.auth } }
    fn provider(&self) -> CustomProvider {
        let [id, base_url, api, api_key_env, models] = [0, 1, 2, 3, 4].map(|i| self.form.values[i].trim().to_owned());
        let models = models.split(',').map(str::trim).filter(|m| !m.is_empty()).map(str::to_owned).collect();
        CustomProvider { id, base_url, api, auth: self.auth, api_key_env, models }
    }
}

impl Form for ProviderDraft {
    fn fields(&self) -> &[Field] { self.form.fields() }
    fn get(&self, key: &str) -> String { self.form.get(key) }
    fn set(&mut self, key: &str, value: &str) -> Result<(), String> { self.form.set(key, value) }
}

fn provider_errors(p: &CustomProvider, others: &[CustomProvider]) -> Errors {
    let mut errors = Errors::new();
    let id = p.id.as_str();
    let id_error = if id.is_empty() {
        Some("Provider id is empty".to_owned())
    } else if !is_provider_id(id) || id.chars().any(|c| c.is_ascii_uppercase()) {
        Some("Provider id may only contain a-z, 0-9, -, _ and .".to_owned())
    } else { others.iter().any(|o| o.id == id).then(|| format!("Another custom provider already uses the id \"{id}\"")) };
    errors.extend(id_error.map(|e| ("id", e)));
    if !p.api_key_env.is_empty() && !is_env_var_name(&p.api_key_env) { errors.insert("api_key_env", "API key must be the name of an environment variable (A-Z, 0-9, _), not the key itself".into()); }
    errors
}

#[derive(Clone, Debug, PartialEq)]
struct Draft { base: ModelSettings, overrides: Vec<OverrideDraft>, custom: Vec<ProviderDraft> }

impl Draft {
    fn new(s: &ModelSettings) -> Self {
        let base = ModelSettings { overrides: Vec::new(), custom_providers: Vec::new(), ..s.clone() };
        Self { base, overrides: s.overrides.iter().map(OverrideDraft::new).collect(), custom: s.custom_providers.iter().map(ProviderDraft::new).collect() }
    }

    fn providers(&self) -> Vec<CustomProvider> { self.custom.iter().map(ProviderDraft::provider).collect() }

    fn provider_errors(&self) -> Vec<Errors> {
        let providers = self.providers();
        (0..providers.len()).map(|i| provider_errors(&providers[i], &[&providers[..i], &providers[i + 1..]].concat())).collect()
    }

    fn settings(&self) -> Result<ModelSettings, Vec<String>> {
        let mut problems = Vec::new();
        let roles: Vec<RoleChain> = self.base.roles.iter().map(|r| RoleChain { role: r.role.trim().to_owned(), chain: r.chain.clone() }).collect();
        for (i, role) in roles.iter().enumerate() {
            match role.role.as_str() {
                "" => problems.push(format!("Role {} has no name", i + 1)),
                name if roles[..i].iter().any(|r| r.role == name) => problems.push(format!("Role \"{name}\" is listed twice")),
                _ => {}
            }
        }
        let mut overrides = Vec::with_capacity(self.overrides.len());
        for o in &self.overrides {
            let (fields, errors) = o.parsed();
            problems.extend(errors.into_iter().map(|(key, e)| format!("{}: {key}: {e}", o.selector)));
            overrides.push(ModelOverride { selector: o.selector.clone(), fields });
        }
        let custom_providers = self.providers();
        for (i, (p, errors)) in custom_providers.iter().zip(self.provider_errors()).enumerate() {
            let name = if p.id.is_empty() { format!("Custom provider {}", i + 1) } else { p.id.clone() };
            problems.extend(errors.into_values().map(|e| format!("{name}: {e}")));
        }
        if !problems.is_empty() { return Err(problems) }
        Ok(ModelSettings { roles, overrides, custom_providers, ..self.base.clone() })
    }
}

#[derive(Clone, Debug)]
pub enum Msg {
    NewRole(String), AddRole, RemoveRole(usize), RenameRole(usize, String),
    ChainInput(usize, String), AddChain(usize, Option<String>), RemoveChain(usize, usize), MoveChain(usize, usize, usize),
    ChainModel(usize, usize, String), ChainEffort(usize, usize, String),
    ModelToggled(usize, bool), ProviderToggled(usize, bool), MoveProvider(usize, usize),
    NewOverride(String), AddOverride(Option<String>), RemoveOverride(usize), OverrideEdit(usize, &'static str, String),
    AddProvider, RemoveProvider(usize), ProviderEdit(usize, &'static str, String), ProviderAuth(usize, AuthMode),
    HarnessModel(usize, String), HarnessEffort(usize, String),
    Reload, Save, Revert,
}

#[derive(Clone, Debug)]
pub struct State {
    baseline: Draft, draft: Draft, known: Vec<String>, new_role: String, chain_inputs: Vec<String>, new_override: String,
    pub(super) model_efforts: BTreeMap<String, Vec<String>>,
    local_errors: Vec<String>, app_errors: Vec<ValidationError>,
    completion: Option<Completion>,
    saving: bool,
    /// `config.yml` or `models.yml` changed on disk while this draft had unsaved edits.
    conflict: bool,
}

impl State {
    pub fn new(settings: ModelSettings, known: Vec<String>) -> Self { Self::from_draft(Draft::new(&settings), known) }

    fn from_draft(draft: Draft, known: Vec<String>) -> Self {
        let chain_inputs = vec![String::new(); draft.base.roles.len()];
        Self {
            baseline: draft.clone(), draft, known, new_role: String::new(), chain_inputs, new_override: String::new(),
            local_errors: Vec::new(), app_errors: Vec::new(), completion: None, saving: false, conflict: false,
            model_efforts: BTreeMap::new(),
        }
    }

    pub fn saved(&mut self, settings: ModelSettings) {
        let draft = Draft::new(&settings);
        self.chain_inputs.resize(draft.base.roles.len(), String::new());
        self.draft = draft.clone();
        self.baseline = draft;
        self.app_errors.clear();
        self.completion = None;
        self.saving = false;
    }
    pub fn fail_save(&mut self, errors: Vec<ValidationError>) { self.saving = false; self.app_errors = errors }
    pub fn is_dirty(&self) -> bool { self.draft != self.baseline }
    /// Typed but not yet committed text counts as work a reload must not throw away; it does not enable Save.
    pub fn has_pending(&self) -> bool {
        self.is_dirty() || !self.new_role.trim().is_empty() || !self.new_override.trim().is_empty() || self.chain_inputs.iter().any(|input| !input.trim().is_empty())
    }
    pub fn saving(&self) -> bool { self.saving }
    pub fn conflict(&self) -> bool { self.conflict }
    pub fn set_conflict(&mut self) { self.conflict = true }
    pub fn can_save(&self) -> bool { self.is_dirty() && !self.saving() && !self.conflict }

    pub fn begin_save(&mut self) -> Option<ModelSettings> {
        if self.saving() || self.conflict { return None }
        self.app_errors.clear();
        match self.draft.settings() {
            Ok(settings) => {
                self.local_errors.clear();
                self.saving = true;
                Some(settings)
            }
            Err(problems) => {
                self.local_errors = problems;
                None
            }
        }
    }

    /// Every text input Tab completes, in view order.
    pub fn focuses(&self) -> Vec<Focus> {
        let mut focuses = Vec::new();
        for (i, role) in self.draft.base.roles.iter().enumerate() {
            focuses.push(Focus::Chain(i));
            focuses.extend((0..role.chain.len()).map(|j| Focus::Entry(i, j)));
        }
        focuses.push(Focus::Override);
        focuses
    }

    fn value(&self, focus: Focus) -> String {
        match focus {
            Focus::Chain(i) => self.chain_inputs.get(i).cloned().unwrap_or_default(),
            Focus::Override => self.new_override.clone(),
            Focus::Entry(i, j) => self.draft.base.roles.get(i).and_then(|role| role.chain.get(j)).cloned().unwrap_or_default(),
        }
    }

    fn apply_completion(&mut self, focus: Focus, candidate: &str) -> String {
        let current = self.value(focus);
        let applied = match focus {
            Focus::Entry(..) | Focus::Chain(_) => replace_tail(&current, candidate, entry_thinking(&current)),
            Focus::Override => candidate.to_owned(),
        };
        match focus {
            Focus::Chain(i) => { if let Some(input) = self.chain_inputs.get_mut(i) { *input = applied.clone(); } }
            Focus::Override => self.new_override = applied.clone(),
            Focus::Entry(i, j) => { if let Some(entry) = self.draft.base.roles.get_mut(i).and_then(|role| role.chain.get_mut(j)) { *entry = applied.clone(); } }
        }
        applied
    }

    /// Completes the focused input from the known models, cycling through matches on repeated calls.
    pub fn complete(&mut self, focus: Focus) -> bool {
        if self.saving { return false }
        let current = self.value(focus);
        let repeat = self.completion.as_ref().filter(|completion| completion.focus == focus && completion.applied == current).map(|completion| {
            let index = (completion.index + 1) % completion.matches.len();
            (index, completion.matches[index].clone())
        });
        if let Some((index, candidate)) = repeat {
            let applied = self.apply_completion(focus, &candidate);
            if let Some(completion) = &mut self.completion {
                completion.index = index;
                completion.applied = applied;
            }
            return true;
        }
        let query = match focus {
            Focus::Override => current.trim().to_owned(),
            Focus::Entry(..) | Focus::Chain(_) => split_thinking(current.rsplit(',').next().unwrap_or(&current).trim()).0.to_owned(),
        };
        if query.is_empty() || self.known.iter().any(|model| model == &query) { self.completion = None; return false }
        let matches: Vec<String> = filter_text(&query, self.known.iter().map(String::as_str), COMPLETION_LIMIT).into_iter().map(|i| self.known[i].clone()).collect();
        if matches.is_empty() { self.completion = None; return false }
        let candidate = matches[0].clone();
        let applied = self.apply_completion(focus, &candidate);
        self.completion = Some(Completion { focus, applied, matches, index: 0 });
        true
    }

    pub fn view(&self) -> Element<'_, Msg> {
        let dirty = self.is_dirty();
        let can_save = self.can_save();
        let local = |m| can_save.then_some(m);
        let mut head = row![label("Model settings", TextRole::Body, Tone::Normal), iced::widget::Space::new().width(Fill)];
        head = head.push(match (self.saving(), dirty) {
            (true, _) => Some(label("Saving…", TextRole::Caption, Tone::Muted)),
            (false, true) => Some(label("Unsaved changes", TextRole::Caption, Tone::Muted)),
            (false, false) => None,
        });
        head = if self.conflict {
            head.push(action("Reload from disk", ButtonKind::Secondary, Some(Msg::Reload)))
        } else {
            head.push(action("Revert", ButtonKind::Ghost, (dirty && !self.saving()).then_some(Msg::Revert)))
        };
        let head = head.push(action("Save", ButtonKind::Primary, local(Msg::Save)));
        let conflict = self.conflict.then(|| errors(["omp's config changed on disk. Your edits are kept; reload to discard them and use the file.".to_owned()]));
        let app_errors = (!self.app_errors.is_empty()).then(|| errors(self.app_errors.iter().map(|e| format!("{}: {}", e.location, e.message))));
        let local_errors = (!self.local_errors.is_empty()).then(|| errors(self.local_errors.iter().cloned()));
        let sections = [
            section(None, "Model roles", self.roles()),
            section(None, "Enabled models", self.models()),
            section(None, "Providers (order)", self.providers()),
            section(None, "Model overrides", self.overrides()),
            section(None, "Custom providers", self.custom_providers()),
            section(None, "Other harnesses", self.harnesses()),
        ];
        scroll(column![head.spacing(sp(SpaceRole::S)).align_y(Alignment::Center), conflict, app_errors, local_errors].extend(sections).spacing(sp(SpaceRole::L)))
    }

    fn roles(&self) -> Element<'_, Msg> {
        let roles = self.draft.base.roles.iter().enumerate().map(|(i, role)| {
            let name = row![field("Role name", &role.role, move |n| Msg::RenameRole(i, n)), action("Remove role", ButtonKind::Danger, Some(Msg::RemoveRole(i)))].spacing(sp(SpaceRole::S));
            let chain = self.chain(i, role);
            let add = pick(self.known.as_slice(), None, "Add model", move |s| Msg::AddChain(i, Some(s)));
            let hint = label("The first model is the primary, the rest its fallbacks in order; type provider/model[:thinking] to add one", TextRole::Caption, Tone::Faint);
            boxed(column![name, hint, chain, add])
        });
        let add = row![field("New role name", &self.new_role, |n| Msg::NewRole(n)).on_submit(Msg::AddRole), action("Add role", ButtonKind::Secondary, Some(Msg::AddRole))];
        Column::with_children(roles).push(add.spacing(sp(SpaceRole::S))).spacing(sp(SpaceRole::M)).into()
    }

    fn chain<'a>(&'a self, i: usize, role: &'a RoleChain) -> Element<'a, Msg> {
        let len = role.chain.len();
        let moves = |from, to| Msg::MoveChain(i, from, to);
        let mut rows: Vec<Element<'_, Msg>> = role.chain.iter().enumerate().map(|(j, entry)| {
            let (model_id, thinking) = split_thinking(entry.rsplit(',').next().unwrap_or(entry).trim());
            let thinking = thinking.unwrap_or(EFFORT_DEFAULT).to_owned();
            let levels = effort_options(self.model_efforts.get(model_id).map_or(&[], Vec::as_slice), &thinking);
            let model = field("provider/model", split_thinking(entry).0, move |value| Msg::ChainModel(i, j, value)).id(focus_id(Focus::Entry(i, j))).width(Fill);
            let effort = labeled("Effort", pick(levels, Some(thinking), EFFORT_DEFAULT, move |level| Msg::ChainEffort(i, j, level)));
            row![model, effort, reorder(j, len, &moves), action("Remove", ButtonKind::Danger, Some(Msg::RemoveChain(i, j)))]
                .spacing(sp(SpaceRole::S))
                .align_y(Alignment::Center)
                .into()
        }).collect();
        let input = field("provider/model[:thinking]", self.chain_inputs.get(i).map_or("", String::as_str), move |value| Msg::ChainInput(i, value))
            .id(focus_id(Focus::Chain(i)))
            .on_submit(Msg::AddChain(i, None));
        rows.push(row![input, action("Add", ButtonKind::Secondary, Some(Msg::AddChain(i, None)))].spacing(sp(SpaceRole::S)).align_y(Alignment::Center).into());
        column(rows).spacing(sp(SpaceRole::Xs)).into()
    }

    fn models(&self) -> Element<'_, Msg> {
        let models = &self.draft.base.models;
        if models.is_empty() { return label("No models available", TextRole::Label, Tone::Muted).into() }
        column(models.iter().enumerate().map(|(i, m)| check(m.enabled, m.selector.as_str(), move |on| Msg::ModelToggled(i, on)))).spacing(sp(SpaceRole::Xs)).into()
    }

    fn providers(&self) -> Element<'_, Msg> {
        let providers = &self.draft.base.providers;
        if providers.is_empty() { return label("No providers available", TextRole::Label, Tone::Muted).into() }
        let moves = |from, to| Msg::MoveProvider(from, to);
        column(providers.iter().enumerate().map(|(i, p)| {
            let name = if p.name.is_empty() { p.id.clone() } else { format!("{} ({})", p.name, p.id) };
            row![container(check(p.enabled, name, move |on| Msg::ProviderToggled(i, on))).width(Fill), reorder(i, providers.len(), &moves)].align_y(Alignment::Center).into()
        })).spacing(sp(SpaceRole::Xs)).into()
    }

    fn overrides(&self) -> Element<'_, Msg> {
        let overrides = self.draft.overrides.iter().enumerate().map(|(i, o)| {
            let head = row![label(o.selector.as_str(), TextRole::Mono, Tone::Normal).width(Fill), action("Remove override", ButtonKind::Danger, Some(Msg::RemoveOverride(i)))];
            boxed(column![head.align_y(Alignment::Center), form_view(&o.form, &o.parsed().1, move |k, v| Msg::OverrideEdit(i, k, v), None)])
        });
        let add = row![
            pick(self.known.as_slice(), None, "Override a model", |s| Msg::AddOverride(Some(s))),
            field("or type provider/model", &self.new_override, |s| Msg::NewOverride(s)).id(focus_id(Focus::Override)).on_submit(Msg::AddOverride(None)),
            action("Add", ButtonKind::Secondary, Some(Msg::AddOverride(None))),
        ];
        Column::with_children(overrides).push(add.spacing(sp(SpaceRole::S)).align_y(Alignment::Center)).spacing(sp(SpaceRole::M)).into()
    }

    fn custom_providers(&self) -> Element<'_, Msg> {
        let errors = self.draft.provider_errors();
        let providers = self.draft.custom.iter().zip(errors).enumerate().map(|(i, (p, errors))| {
            let form = form_view(&p.form, &errors, move |k, v| Msg::ProviderEdit(i, k, v), None);
            let auth = labeled("Auth", pick(AuthMode::ALL, Some(p.auth), "", move |a| Msg::ProviderAuth(i, a)));
            boxed(column![form, auth, action("Remove provider", ButtonKind::Danger, Some(Msg::RemoveProvider(i)))])
        });
        Column::with_children(providers).push(action("Add custom provider", ButtonKind::Secondary, Some(Msg::AddProvider))).spacing(sp(SpaceRole::M)).into()
    }

    fn harnesses(&self) -> Element<'_, Msg> {
        let harnesses = &self.draft.base.harnesses;
        if harnesses.is_empty() { return label("No other harness settings found", TextRole::Label, Tone::Muted).into() }
        column(harnesses.iter().enumerate().map(|(i, h)| {
            let efforts: Vec<String> = std::iter::once(HARNESS_DEFAULT.to_owned()).chain(h.efforts.iter().cloned()).collect();
            let effort = if h.effort.is_empty() { HARNESS_DEFAULT.to_owned() } else { h.effort.clone() };
            let name = row![label(h.name.as_str(), TextRole::Body, Tone::Normal), label(h.config_path.as_str(), TextRole::Mono, Tone::Muted)].spacing(sp(SpaceRole::S));
            let model = labeled("Model", field("harness default", &h.model, move |m| Msg::HarnessModel(i, m)));
            boxed(column![name, model, labeled("Effort", pick(efforts, Some(effort), "", move |e| Msg::HarnessEffort(i, e)))])
        })).spacing(sp(SpaceRole::M)).into()
    }

    fn reset(&mut self) { self.replace_draft(self.baseline.clone()); }

    fn replace_draft(&mut self, draft: Draft) {
        let efforts = std::mem::take(&mut self.model_efforts);
        *self = Self::from_draft(draft, std::mem::take(&mut self.known));
        self.model_efforts = efforts;
    }
}

fn effort_options(supported: &[String], current: &str) -> Vec<String> {
    let mut levels = vec![EFFORT_DEFAULT.to_owned()];
    levels.extend(supported.iter().filter(|level| level.as_str() != EFFORT_DEFAULT).cloned());
    if !levels.iter().any(|level| level == current) { levels.push(current.to_owned()); }
    levels
}

fn boxed(c: Column<'_, Msg>) -> Element<'_, Msg> { card(c.spacing(sp(SpaceRole::S))).padding(sp(SpaceRole::S)).width(Fill).into() }

fn remove<T>(items: &mut Vec<T>, i: usize) { if i < items.len() { items.remove(i); } }
fn at<T>(items: &mut [T], i: usize, f: impl FnOnce(&mut T)) { if let Some(item) = items.get_mut(i) { f(item); } }

impl State {
    pub fn update(&mut self, m: Msg) -> Option<ModelSettings> {
        if self.saving { return None }
        match m {
            Msg::NewRole(name) => self.new_role = name,
            Msg::AddRole => {
                let name = self.new_role.trim();
                if !name.is_empty() {
                    self.draft.base.roles.push(RoleChain { role: name.to_owned(), chain: Vec::new() });
                    self.chain_inputs.push(String::new());
                    self.new_role.clear();
                }
            }
            Msg::RemoveRole(i) => { remove(&mut self.draft.base.roles, i); remove(&mut self.chain_inputs, i); }
            Msg::RenameRole(i, name) => at(&mut self.draft.base.roles, i, |r| r.role = name),
            Msg::ChainInput(i, value) => at(&mut self.chain_inputs, i, |input| *input = value),
            Msg::AddChain(i, picked) => {
                let typed = || self.chain_inputs.get_mut(i).map(std::mem::take);
                let selector = picked.or_else(typed).unwrap_or_default();
                let selector = selector.trim();
                if let Some(role) = self.draft.base.roles.get_mut(i).filter(|r| !selector.is_empty() && !r.chain.iter().any(|s| s == selector)) { role.chain.push(selector.to_owned()); }
            }
            Msg::RemoveChain(i, j) => at(&mut self.draft.base.roles, i, |r| remove(&mut r.chain, j)),
            Msg::MoveChain(i, from, to) => at(&mut self.draft.base.roles, i, |r| move_item(&mut r.chain, from, to)),
            Msg::ChainModel(i, j, value) => at(&mut self.draft.base.roles, i, |r| at(&mut r.chain, j, |entry| {
                let (model, typed) = split_thinking(&value);
                *entry = with_thinking(model, typed.or_else(|| entry_thinking(entry)).unwrap_or(EFFORT_DEFAULT));
            })),
            Msg::ChainEffort(i, j, level) => at(&mut self.draft.base.roles, i, |r| at(&mut r.chain, j, |entry| *entry = with_thinking(entry, &level))),
            Msg::ModelToggled(i, on) => at(&mut self.draft.base.models, i, |m| m.enabled = on),
            Msg::ProviderToggled(i, on) => at(&mut self.draft.base.providers, i, |p| p.enabled = on),
            Msg::MoveProvider(from, to) => move_item(&mut self.draft.base.providers, from, to),
            Msg::NewOverride(s) => self.new_override = s,
            Msg::AddOverride(picked) => {
                let selector = picked.unwrap_or_else(|| std::mem::take(&mut self.new_override));
                let selector = selector.trim();
                if !selector.is_empty() && !self.draft.overrides.iter().any(|o| o.selector == selector) {
                    self.draft.overrides.push(OverrideDraft { selector: selector.to_owned(), form: Values { fields: &OVERRIDE_FORM, values: vec![String::new(); OVERRIDE_FIELDS.len()] } });
                }
            }
            Msg::RemoveOverride(i) => remove(&mut self.draft.overrides, i),
            Msg::OverrideEdit(i, key, value) => at(&mut self.draft.overrides, i, |o| { let _ = o.form.set(key, &value); }),
            Msg::AddProvider => self.draft.custom.push(ProviderDraft::new(&CustomProvider::default())),
            Msg::RemoveProvider(i) => remove(&mut self.draft.custom, i),
            Msg::ProviderEdit(i, key, value) => at(&mut self.draft.custom, i, |p| { let _ = p.form.set(key, &value); }),
            Msg::ProviderAuth(i, auth) => at(&mut self.draft.custom, i, |p| p.auth = auth),
            Msg::HarnessModel(i, model) => at(&mut self.draft.base.harnesses, i, |h| h.model = model),
            Msg::HarnessEffort(i, effort) => at(&mut self.draft.base.harnesses, i, |h| h.effort = if effort == HARNESS_DEFAULT { String::new() } else { effort }),
            Msg::Reload => {}
            Msg::Save => return self.begin_save(),
            Msg::Revert => self.reset(),
        }
        None
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    fn chain(chain: &[&str]) -> ModelSettings {
        ModelSettings { roles: vec![RoleChain { role: "default".into(), chain: chain.iter().map(|entry| (*entry).to_owned()).collect() }], ..ModelSettings::default() }
    }

    fn known() -> Vec<String> { ["anthropic/opus", "anthropic/sonnet", "openai/gpt"].map(str::to_owned).to_vec() }

    fn entries(state: &State) -> &[String] { &state.draft.base.roles[0].chain }

    #[test]
    fn tab_completion_cycles_matches_in_rank_order() {
        let mut state = State::new(chain(&["a/b"]), known());
        state.update(Msg::ChainInput(0, "anth".into()));
        assert!(state.complete(Focus::Chain(0)));
        assert_eq!(state.chain_inputs[0], "anthropic/opus");
        assert!(state.complete(Focus::Chain(0)));
        assert_eq!(state.chain_inputs[0], "anthropic/sonnet");
        state.update(Msg::ChainInput(0, "zzz".into()));
        assert!(!state.complete(Focus::Chain(0)));
        assert_eq!(state.chain_inputs[0], "zzz");
    }

    #[test]
    fn tab_completion_leaves_exact_model_unchanged() {
        let model = "anthropic/opus";
        let known = ["anthropic/opus-4", model, "anthropic/opus-5"].map(str::to_owned).to_vec();
        let mut state = State::new(chain(&[model]), known);
        assert!(!state.complete(Focus::Entry(0, 0)));
        assert_eq!(entries(&state), [model]);
    }

    #[test]
    fn effort_choices_follow_the_selected_models_native_levels() {
        assert_eq!(effort_options(&[], EFFORT_DEFAULT), ["default"]);
        assert_eq!(effort_options(&["off".into(), "high".into()], "high"), ["default", "off", "high"]);
    }

    #[test]
    fn in_place_entry_edits_keep_native_order_and_comma_candidates() {
        let mut state = State::new(chain(&["anthropic/opus:high,openai/gpt:low", "openai/gpt"]), known());
        state.update(Msg::ChainModel(0, 1, "anthropic/sonnet".into()));
        state.update(Msg::ChainEffort(0, 1, "low".into()));
        assert_eq!(entries(&state).to_vec(), ["anthropic/opus:high,openai/gpt:low", "anthropic/sonnet:low"]);
        state.update(Msg::ChainEffort(0, 0, EFFORT_DEFAULT.into()));
        assert_eq!(entries(&state)[0], "anthropic/opus:high,openai/gpt");
        state.update(Msg::ChainEffort(0, 0, "max".into()));
        assert_eq!(entries(&state)[0], "anthropic/opus:high,openai/gpt:max");
    }

    #[test]
    fn in_place_entry_completion_preserves_position_and_effort() {
        let mut state = State::new(chain(&["a/b", "anthropic/sonnet:high", "c/d"]), known());
        state.update(Msg::ChainModel(0, 1, "anth".into()));
        assert!(state.complete(Focus::Entry(0, 1)));
        assert_eq!(entries(&state).to_vec(), ["a/b", "anthropic/opus:high", "c/d"]);
        state.update(Msg::ChainEffort(0, 1, "high".into()));
        state.update(Msg::ChainModel(0, 1, "anth:high".into()));
        assert!(state.complete(Focus::Entry(0, 1)));
        assert_eq!(entries(&state).to_vec(), ["a/b", "anthropic/opus:high", "c/d"]);
    }

    #[test]
    fn typed_text_protects_a_reload_without_enabling_save() {
        let mut state = State::new(chain(&["a/b"]), known());
        assert!(!state.is_dirty() && !state.can_save());
        state.update(Msg::NewRole("backup".into()));
        state.update(Msg::ChainInput(0, "openai/".into()));
        state.update(Msg::NewOverride("openai/".into()));
        assert!(!state.is_dirty(), "nothing committed, so Save stays off");
        assert!(state.has_pending(), "unfinished text must survive a disk reload");
    }

    #[test]
    fn editing_during_save_cannot_reintroduce_an_old_draft() {
        let mut state = State::new(chain(&["a/b"]), known());
        state.update(Msg::ChainModel(0, 0, "a/sent".into()));
        state.update(Msg::ChainInput(0, "openai/".into()));
        let sent = state.begin_save().unwrap();
        assert_eq!(sent.roles[0].chain, vec!["a/sent"]);
        state.update(Msg::ChainModel(0, 0, "a/ignored".into()));
        state.saved(chain(&["a/canonical"]));
        assert_eq!(entries(&state).to_vec(), ["a/canonical"]);
        assert_eq!(state.chain_inputs[0], "openai/");
        assert!(!state.is_dirty());
    }

    #[test]
    fn a_clean_save_adopts_the_canonical_values() {
        let mut state = State::new(chain(&["a/b"]), known());
        state.update(Msg::ChainModel(0, 0, "a/sent".into()));
        drop(state.begin_save());
        state.saved(chain(&["a/canonical"]));
        assert_eq!(entries(&state).to_vec(), ["a/canonical"]);
        assert!(!state.is_dirty() && !state.has_pending());
    }

    #[test]
    fn a_conflict_blocks_save_until_the_disk_copy_is_reloaded() {
        let mut state = State::new(chain(&["a/b"]), known());
        state.update(Msg::ChainModel(0, 0, "a/edited".into()));
        state.set_conflict();
        assert!(state.conflict() && state.has_pending());
        assert!(!state.can_save());
        assert!(state.begin_save().is_none());
        state.update(Msg::Revert);
        assert!(!state.conflict() && !state.is_dirty());
    }
}
