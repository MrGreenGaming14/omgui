//! Model settings: roles with their fallback chains, enabled models, provider order, per model
//! overrides over [`OVERRIDE_FIELDS`], custom providers and the other harnesses' default models.

use crate::settings::{action, check, errors, field, labeled, pick, section};
use iced::widget::{Column, column, container, row};
use iced::{Alignment, Element, Fill};
use loa_settings::models::settings::{AuthMode, CustomProvider, FieldKind, FieldValue, ModelOverride, ModelSettings, OVERRIDE_FIELDS, OverrideField, RoleChain, ValidationError, is_env_var_name, is_provider_id};
use crate::kit::style::{self, ButtonKind, Surface, Tone};
use crate::kit::theme::{SpaceRole, TextRole, sp};
use crate::kit::widgets::{Field, Form, form_view, label, list_editor, reorder};
use std::collections::BTreeMap;
use std::sync::LazyLock;

/// The effort list's entry for "no effort set".
const HARNESS_DEFAULT: &str = "default";
type Errors = BTreeMap<&'static str, String>;

/// One kit field per editable override.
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

/// `raw` as the value of override `key`; empty leaves it unset.
fn parse(kind: FieldKind, raw: &str) -> Result<Option<FieldValue>, String> {
    let raw = raw.trim();
    if raw.is_empty() { return Ok(None) }
    Ok(Some(match kind {
        FieldKind::Count => FieldValue::Int(raw.parse().ok().filter(|n| *n > 0).ok_or_else(|| format!("\"{raw}\" is not a whole number above zero"))?),
        FieldKind::Flag => FieldValue::Bool(raw.parse().map_err(|_| format!("\"{raw}\" is not true or false"))?),
        FieldKind::Text => FieldValue::Text(raw.to_owned()),
    }))
}

/// Typed values, parallel to `fields`.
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

/// An override's values as typed, parallel to [`OVERRIDE_FIELDS`].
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

    /// The typed values as override fields, and the ones that don't parse.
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

/// A custom provider as typed, parallel to [`PROVIDER_FORM`]; models are comma separated.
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

/// Form problems of a custom provider among `others` that omp's own validation would only
/// report less clearly. An API key pasted as its variable is refused, so it never reaches a file.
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

/// The editable form of [`ModelSettings`]: `base` holds roles, toggles and harnesses; overrides and custom providers stay as typed text.
#[derive(Clone, Debug, PartialEq)]
struct Draft { base: ModelSettings, overrides: Vec<OverrideDraft>, custom: Vec<ProviderDraft> }

impl Draft {
    fn new(s: &ModelSettings) -> Self {
        let base = ModelSettings { overrides: Vec::new(), custom_providers: Vec::new(), ..s.clone() };
        Self { base, overrides: s.overrides.iter().map(OverrideDraft::new).collect(), custom: s.custom_providers.iter().map(ProviderDraft::new).collect() }
    }

    fn providers(&self) -> Vec<CustomProvider> { self.custom.iter().map(ProviderDraft::provider).collect() }

    /// Each provider's form errors.
    fn provider_errors(&self) -> Vec<Errors> {
        let providers = self.providers();
        (0..providers.len()).map(|i| provider_errors(&providers[i], &[&providers[..i], &providers[i + 1..]].concat())).collect()
    }

    /// The settings, or every problem keeping them from being saved.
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
pub enum Message {
    NewRole(String), AddRole, RemoveRole(usize), RenameRole(usize, String),
    /// Chain edits: the typed input, a picked selector or the typed one (`None`), removal, and move (role, from, to).
    ChainInput(usize, String), AddChain(usize, Option<String>), RemoveChain(usize, usize), MoveChain(usize, usize, usize),
    ModelToggled(usize, bool), ProviderToggled(usize, bool), MoveProvider(usize, usize),
    /// `AddOverride(None)` overrides the typed model.
    NewOverride(String), AddOverride(Option<String>), RemoveOverride(usize), OverrideEdit(usize, &'static str, String),
    AddProvider, RemoveProvider(usize), ProviderEdit(usize, &'static str, String), ProviderAuth(usize, AuthMode),
    /// [`HARNESS_DEFAULT`] clears the effort.
    HarnessModel(usize, String), HarnessEffort(usize, String),
    Save, Revert,
}

/// The draft and its baseline, the known selectors, the role, chain and override inputs, the problems the
/// last Save found and the ones the app reported for the last write.
#[derive(Clone, Debug)]
pub struct State { baseline: Draft, draft: Draft, known: Vec<String>, new_role: String, chain_inputs: Vec<String>, new_override: String, local_errors: Vec<String>, app_errors: Vec<ValidationError> }

impl State {
    pub fn new(settings: ModelSettings, known: Vec<String>) -> Self { Self::from_draft(Draft::new(&settings), known) }

    /// `draft` as both baseline and draft, every input and error cleared.
    fn from_draft(draft: Draft, known: Vec<String>) -> Self {
        let chain_inputs = vec![String::new(); draft.base.roles.len()];
        Self { baseline: draft.clone(), draft, known, new_role: String::new(), chain_inputs, new_override: String::new(), local_errors: Vec::new(), app_errors: Vec::new() }
    }

    /// The app wrote `settings`: they become the baseline and the draft.
    pub fn saved(&mut self, settings: ModelSettings) { *self = Self::from_draft(Draft::new(&settings), std::mem::take(&mut self.known)) }
    /// Shows what the app (or omp) reported for the last write.
    pub fn set_errors(&mut self, errors: Vec<ValidationError>) { self.app_errors = errors }
    pub fn is_dirty(&self) -> bool { self.draft != self.baseline }

    pub fn view(&self) -> Element<'_, Message> {
        let dirty = self.is_dirty();
        let local = |m| dirty.then_some(m);
        let head = row![label("Model settings", TextRole::Body, Tone::Normal), iced::widget::Space::new().width(Fill)].push(dirty.then(|| label("Unsaved changes", TextRole::Caption, Tone::Muted)));
        let head = head.push(action("Revert", ButtonKind::Ghost, local(Message::Revert))).push(action("Save", ButtonKind::Primary, local(Message::Save)));
        let app_errors = (!self.app_errors.is_empty()).then(|| errors(self.app_errors.iter().map(|e| format!("{}: {}", e.location, e.message))));
        let local_errors = (!self.local_errors.is_empty()).then(|| errors(self.local_errors.iter().cloned()));
        let sections = [
            section("Model roles", self.roles()),
            section("Enabled models", self.models()),
            section("Providers (order)", self.providers()),
            section("Model overrides", self.overrides()),
            section("Custom providers", self.custom_providers()),
            section("Other harnesses", self.harnesses()),
        ];
        crate::settings::scroll(column![head.spacing(sp(SpaceRole::S)).align_y(Alignment::Center), app_errors, local_errors].extend(sections).spacing(sp(SpaceRole::L)))
    }

    fn roles(&self) -> Element<'_, Message> {
        let roles = self.draft.base.roles.iter().enumerate().map(|(i, role)| {
            let name = row![field("Role name", &role.role, move |n| Message::RenameRole(i, n)), action("Remove role", ButtonKind::Danger, Some(Message::RemoveRole(i)))].spacing(sp(SpaceRole::S));
            let moves = move |from, to| Message::MoveChain(i, from, to);
            let chain = list_editor(&role.chain, Clone::clone, move |j| Message::RemoveChain(i, j), Some(&moves), self.chain_inputs.get(i).map_or("", String::as_str), move |v| Message::ChainInput(i, v), Message::AddChain(i, None));
            let add = pick(self.known.as_slice(), None, "Add model", move |s| Message::AddChain(i, Some(s)));
            let hint = label("The first model is the primary, the rest its fallbacks in order; type provider/model[:thinking] to add one", TextRole::Caption, Tone::Faint);
            card(column![name, hint, chain, add])
        });
        let add = row![field("New role name", &self.new_role, |n| Message::NewRole(n)).on_submit(Message::AddRole), action("Add role", ButtonKind::Secondary, Some(Message::AddRole))];
        Column::with_children(roles).push(add.spacing(sp(SpaceRole::S))).spacing(sp(SpaceRole::M)).into()
    }

    fn models(&self) -> Element<'_, Message> {
        let models = &self.draft.base.models;
        if models.is_empty() { return label("No models available", TextRole::Label, Tone::Muted).into() }
        column(models.iter().enumerate().map(|(i, m)| check(m.enabled, m.selector.as_str(), move |on| Message::ModelToggled(i, on)))).spacing(sp(SpaceRole::Xs)).into()
    }

    fn providers(&self) -> Element<'_, Message> {
        let providers = &self.draft.base.providers;
        if providers.is_empty() { return label("No providers available", TextRole::Label, Tone::Muted).into() }
        let moves = |from, to| Message::MoveProvider(from, to);
        column(providers.iter().enumerate().map(|(i, p)| {
            let name = if p.name.is_empty() { p.id.clone() } else { format!("{} ({})", p.name, p.id) };
            row![container(check(p.enabled, name, move |on| Message::ProviderToggled(i, on))).width(Fill), reorder(i, providers.len(), &moves)].align_y(Alignment::Center).into()
        })).spacing(sp(SpaceRole::Xs)).into()
    }

    fn overrides(&self) -> Element<'_, Message> {
        let overrides = self.draft.overrides.iter().enumerate().map(|(i, o)| {
            let head = row![label(o.selector.as_str(), TextRole::Mono, Tone::Normal).width(Fill), action("Remove override", ButtonKind::Danger, Some(Message::RemoveOverride(i)))];
            card(column![head.align_y(Alignment::Center), form_view(&o.form, &o.parsed().1, move |k, v| Message::OverrideEdit(i, k, v), None)])
        });
        let add = row![
            pick(self.known.as_slice(), None, "Override a model", |s| Message::AddOverride(Some(s))),
            field("or type provider/model", &self.new_override, |s| Message::NewOverride(s)).on_submit(Message::AddOverride(None)),
            action("Add", ButtonKind::Secondary, Some(Message::AddOverride(None))),
        ];
        Column::with_children(overrides).push(add.spacing(sp(SpaceRole::S)).align_y(Alignment::Center)).spacing(sp(SpaceRole::M)).into()
    }

    fn custom_providers(&self) -> Element<'_, Message> {
        let errors = self.draft.provider_errors();
        let providers = self.draft.custom.iter().zip(errors).enumerate().map(|(i, (p, errors))| {
            let form = form_view(&p.form, &errors, move |k, v| Message::ProviderEdit(i, k, v), None);
            let auth = labeled("Auth", pick(AuthMode::ALL, Some(p.auth), "", move |a| Message::ProviderAuth(i, a)));
            card(column![form, auth, action("Remove provider", ButtonKind::Danger, Some(Message::RemoveProvider(i)))])
        });
        Column::with_children(providers).push(action("Add custom provider", ButtonKind::Secondary, Some(Message::AddProvider))).spacing(sp(SpaceRole::M)).into()
    }

    fn harnesses(&self) -> Element<'_, Message> {
        let harnesses = &self.draft.base.harnesses;
        if harnesses.is_empty() { return label("No other harness settings found", TextRole::Label, Tone::Muted).into() }
        column(harnesses.iter().enumerate().map(|(i, h)| {
            let efforts: Vec<String> = std::iter::once(HARNESS_DEFAULT.to_owned()).chain(h.efforts.iter().cloned()).collect();
            let effort = if h.effort.is_empty() { HARNESS_DEFAULT.to_owned() } else { h.effort.clone() };
            let name = row![label(h.name.as_str(), TextRole::Body, Tone::Normal), label(h.config_path.as_str(), TextRole::Mono, Tone::Muted)].spacing(sp(SpaceRole::S));
            let model = labeled("Model", field("harness default", &h.model, move |m| Message::HarnessModel(i, m)));
            card(column![name, model, labeled("Effort", pick(efforts, Some(effort), "", move |e| Message::HarnessEffort(i, e)))])
        })).spacing(sp(SpaceRole::M)).into()
    }

    /// Back to the baseline, every input and error cleared.
    fn reset(&mut self) { *self = Self::from_draft(self.baseline.clone(), std::mem::take(&mut self.known)) }
}

fn card<'a>(content: Column<'a, Message>) -> Element<'a, Message> { container(content.spacing(sp(SpaceRole::S))).padding(sp(SpaceRole::S)).width(Fill).style(style::container(Surface::Card)).into() }
/// Moves `items[from]` to `to`; out of range moves nothing.
fn move_item<T>(items: &mut Vec<T>, from: usize, to: usize) { if from < items.len() && to < items.len() { let item = items.remove(from); items.insert(to, item); } }
fn remove<T>(items: &mut Vec<T>, i: usize) { if i < items.len() { items.remove(i); } }
/// Applies `f` to `items[i]` when it exists.
fn at<T>(items: &mut [T], i: usize, f: impl FnOnce(&mut T)) { if let Some(item) = items.get_mut(i) { f(item); } }

impl State {
    /// Applies an edit; Save returns the settings to write once the draft has no problems.
    pub fn update(&mut self, m: Message) -> Option<ModelSettings> {
        let d = &mut self.draft;
        match m {
            Message::NewRole(name) => self.new_role = name,
            Message::AddRole => {
                let name = self.new_role.trim();
                if !name.is_empty() {
                    d.base.roles.push(RoleChain { role: name.to_owned(), chain: Vec::new() });
                    self.chain_inputs.push(String::new());
                    self.new_role.clear();
                }
            }
            Message::RemoveRole(i) => { remove(&mut d.base.roles, i); remove(&mut self.chain_inputs, i); }
            Message::RenameRole(i, name) => at(&mut d.base.roles, i, |r| r.role = name),
            Message::ChainInput(i, value) => at(&mut self.chain_inputs, i, |input| *input = value),
            Message::AddChain(i, picked) => {
                let typed = || self.chain_inputs.get_mut(i).map(std::mem::take);
                let selector = picked.or_else(typed).unwrap_or_default();
                let selector = selector.trim();
                if let Some(role) = d.base.roles.get_mut(i).filter(|r| !selector.is_empty() && !r.chain.iter().any(|s| s == selector)) { role.chain.push(selector.to_owned()); }
            }
            Message::RemoveChain(i, j) => at(&mut d.base.roles, i, |r| remove(&mut r.chain, j)),
            Message::MoveChain(i, from, to) => at(&mut d.base.roles, i, |r| move_item(&mut r.chain, from, to)),
            Message::ModelToggled(i, on) => at(&mut d.base.models, i, |m| m.enabled = on),
            Message::ProviderToggled(i, on) => at(&mut d.base.providers, i, |p| p.enabled = on),
            Message::MoveProvider(from, to) => move_item(&mut d.base.providers, from, to),
            Message::NewOverride(s) => self.new_override = s,
            Message::AddOverride(picked) => {
                let selector = picked.unwrap_or_else(|| std::mem::take(&mut self.new_override));
                let selector = selector.trim();
                if !selector.is_empty() && !d.overrides.iter().any(|o| o.selector == selector) {
                    d.overrides.push(OverrideDraft { selector: selector.to_owned(), form: Values { fields: &OVERRIDE_FORM, values: vec![String::new(); OVERRIDE_FIELDS.len()] } });
                }
            }
            Message::RemoveOverride(i) => remove(&mut d.overrides, i),
            Message::OverrideEdit(i, key, value) => at(&mut d.overrides, i, |o| { let _ = o.form.set(key, &value); }),
            Message::AddProvider => d.custom.push(ProviderDraft::new(&CustomProvider::default())),
            Message::RemoveProvider(i) => remove(&mut d.custom, i),
            Message::ProviderEdit(i, key, value) => at(&mut d.custom, i, |p| { let _ = p.form.set(key, &value); }),
            Message::ProviderAuth(i, auth) => at(&mut d.custom, i, |p| p.auth = auth),
            Message::HarnessModel(i, model) => at(&mut d.base.harnesses, i, |h| h.model = model),
            Message::HarnessEffort(i, effort) => at(&mut d.base.harnesses, i, |h| h.effort = if effort == HARNESS_DEFAULT { String::new() } else { effort }),
            Message::Save => {
                self.app_errors.clear();
                match d.settings() {
                    Ok(settings) => { self.local_errors.clear(); return Some(settings); }
                    Err(problems) => self.local_errors = problems,
                }
            }
            Message::Revert => self.reset(),
        }
        None
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    use loa_settings::models::settings::{HarnessModel, ModelToggle, ProviderToggle};

    fn settings() -> ModelSettings {
        let provider = |id: &str, enabled| ProviderToggle { id: id.into(), name: String::new(), enabled };
        ModelSettings {
            roles: vec![RoleChain { role: "default".into(), chain: vec!["a/x:high".into(), "b/y".into(), "c/z".into()] }],
            models: vec![ModelToggle { selector: "b/y".into(), enabled: true }],
            providers: vec![provider("a", true), provider("b", true), provider("c", false)],
            overrides: vec![ModelOverride { selector: "b/y".into(), fields: vec![OverrideField { key: "contextWindow".into(), value: FieldValue::Int(400_000) }] }],
            custom_providers: Vec::new(),
            harnesses: vec![HarnessModel { harness: "codex".into(), name: "Codex".into(), config_path: String::new(), model: String::new(), effort: String::new(), efforts: vec!["high".into()] }],
        }
    }

    fn saved(f: fn(&mut ModelSettings)) -> Option<ModelSettings> {
        let mut s = settings();
        f(&mut s);
        Some(s)
    }

    #[test]
    fn edits_save_as_settings_or_report_problems() {
        use Message::*;
        let edit = |key, v: &str| ProviderEdit(0, key, v.into());
        let cases: Vec<(Vec<Message>, Option<ModelSettings>)> = vec![
            (vec![MoveChain(0, 2, 0), Save], saved(|s| s.roles[0].chain.rotate_right(1))),
            (vec![ChainInput(0, " d/w ".into()), AddChain(0, None), AddChain(0, Some("b/y".into())), RemoveChain(0, 1), Save], saved(|s| s.roles[0].chain = vec!["a/x:high".into(), "c/z".into(), "d/w".into()])),
            (vec![MoveProvider(2, 0), MoveProvider(5, 0), Save], saved(|s| s.providers.rotate_right(1))),
            (vec![OverrideEdit(0, "contextWindow", "12x".into()), Save], None),
            (vec![OverrideEdit(0, "contextWindow", "".into()), OverrideEdit(0, "reasoning", "true".into()), Save], saved(|s| s.overrides[0].fields = vec![OverrideField { key: "reasoning".into(), value: FieldValue::Bool(true) }])),
            (vec![NewRole("plan".into()), AddRole, RenameRole(1, "default".into()), Save], None),
            (vec![AddProvider, edit("id", "local"), edit("api_key_env", "sk-ant-api03"), Save], None),
            (vec![AddProvider, edit("id", "local"), edit("api_key_env", "LOCAL_KEY"), edit("models", " q ,, l "), Save],
                saved(|s| s.custom_providers = vec![CustomProvider { id: "local".into(), api_key_env: "LOCAL_KEY".into(), models: vec!["q".into(), "l".into()], ..CustomProvider::default() }])),
            (vec![HarnessEffort(0, "high".into()), HarnessEffort(0, HARNESS_DEFAULT.into()), HarnessModel(0, "o3".into()), Save], saved(|s| s.harnesses[0].model = "o3".into())),
            (vec![ModelToggled(0, false), Revert, Save], saved(|_| {})),
        ];
        for (i, (messages, want)) in cases.into_iter().enumerate() {
            let mut s = State::new(settings(), Vec::new());
            assert_eq!(messages.into_iter().map(|m| s.update(m)).last().flatten(), want, "case {i}: {:?}", s.local_errors);
        }
    }
}
