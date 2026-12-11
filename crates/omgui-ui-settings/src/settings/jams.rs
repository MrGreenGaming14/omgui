use std::borrow::Cow;
use std::path::PathBuf;

use iced::widget::{Column, checkbox, column, row, text_input};
use iced::{Alignment, Element, Fill, FillPortion};
use omgui_settings::app::{JamOverrides, JamSettings};
use omgui_ui_kit::style::{self, ButtonKind, Tone};
use omgui_ui_kit::theme::{SpaceRole, TextRole, sp, tokens};
use omgui_ui_kit::widgets::{icon_button, label, text_button};
use omgui_ui_kit::icons::Icon;

use omgui_ui_core::app::Message;

#[derive(Debug, Clone, Copy)]
pub enum Field {
    ProjectDir, Model, Effort, ProgramTimeout, Concurrency, MaxLive, MaxDepth, DigestItems, DigestInterval, FirstPromptTitles,
}

impl Field {
    const ALL: [Self; 10] = [Self::ProjectDir, Self::Model, Self::Effort, Self::ProgramTimeout, Self::Concurrency, Self::MaxLive, Self::MaxDepth, Self::DigestItems, Self::DigestInterval, Self::FirstPromptTitles];

    pub fn id(self) -> &'static str {
        match self {
            Self::ProjectDir => "omgui-jam-project-dir",
            Self::Model => "omgui-jam-model",
            Self::Effort => "omgui-jam-effort",
            Self::ProgramTimeout => "omgui-jam-program-timeout",
            Self::Concurrency => "omgui-jam-concurrency",
            Self::MaxLive => "omgui-jam-max-live",
            Self::MaxDepth => "omgui-jam-max-depth",
            Self::DigestItems => "omgui-jam-digest-items",
            Self::DigestInterval => "omgui-jam-digest-interval",
            Self::FirstPromptTitles => "omgui-jam-first-prompt-titles",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::ProjectDir => "Project graph folder",
            Self::Model => "Default model",
            Self::Effort => "Default thinking level",
            Self::ProgramTimeout => "Program timeout (seconds)",
            Self::Concurrency => "Default concurrency",
            Self::MaxLive => "Per-run live node cap",
            Self::MaxDepth => "Graph nesting depth",
            Self::DigestItems => "Unread items per notice",
            Self::DigestInterval => "Lead digest interval (seconds)",
            Self::FirstPromptTitles => "Board titles in first prompt",
        }
    }

    fn help(self) -> &'static str {
        match self {
            Self::ProjectDir => "Relative to the lead session's working directory, without `..`.",
            Self::Model => "For agents without a selected model. Accepts @role, provider/id, or :level.",
            Self::Effort => "For agents without a selected thinking level.",
            Self::ProgramTimeout => "Used when a program node doesn't set a timeout.",
            Self::Concurrency => "Used when the graph doesn't set its own concurrency.",
            Self::MaxLive => "Always capped by the app's global Interop live limit.",
            Self::MaxDepth => "Maximum depth for nested graphs (1–8).",
            Self::DigestItems => "Items listed before the notice shows a remaining count (1–50).",
            Self::DigestInterval => "Time between full unread digests for the lead (1–86400).",
            Self::FirstPromptTitles => "Titles sent to an agent when it starts (0–100).",
        }
    }

    fn app_placeholder(self, defaults: &JamSettings) -> Cow<'_, str> {
        match self {
            Self::Model | Self::Effort => Cow::Borrowed("OMP default"),
            Self::Concurrency => Cow::Borrowed("No default limit"),
            Self::MaxLive => Cow::Borrowed("Use Interop limit"),
            _ => Current::App(defaults).value(self),
        }
    }
}

#[derive(Debug, Clone)]
pub enum Edit {
    Field(Field, String),
    InheritGraphDirs(bool),
    AddGraphDir,
    GraphDir(usize, String),
    RemoveGraphDir(usize),
}

/// Sparse edits are rebased on the current settings so reloads don't revert untouched values.
#[derive(Debug, Default)]
pub struct Draft {
    text: [Option<String>; Field::ALL.len()],
    // Outer None is untouched; inner None is inheritance.
    graph_dirs: Option<Option<Vec<PathBuf>>>,
}

impl Draft {
    pub fn is_dirty(&self) -> bool { self.graph_dirs.is_some() || self.text.iter().any(Option::is_some) }

    pub fn error(&self) -> Option<String> {
        self.parse().and_then(|changes| changes.validate().map_err(|error| error.to_string())).err()
    }

    fn graph_dirs_mut(&mut self, current: &[PathBuf]) -> &mut Vec<PathBuf> {
        self.graph_dirs.get_or_insert_with(|| Some(current.to_vec())).get_or_insert_with(Vec::new)
    }

    pub fn edit(&mut self, edit: Edit, current_dirs: &[PathBuf]) {
        match edit {
            Edit::Field(field, text) => self.text[field as usize] = Some(text),
            Edit::InheritGraphDirs(true) => self.graph_dirs = Some(None),
            Edit::InheritGraphDirs(false) => self.graph_dirs = Some(Some(Vec::new())),
            Edit::AddGraphDir => self.graph_dirs_mut(current_dirs).push(PathBuf::new()),
            Edit::GraphDir(index, value) => if let Some(path) = self.graph_dirs_mut(current_dirs).get_mut(index) { *path = PathBuf::from(value); },
            Edit::RemoveGraphDir(index) => {
                let dirs = self.graph_dirs_mut(current_dirs);
                if index < dirs.len() { dirs.remove(index); }
            }
        }
    }

    fn parse(&self) -> Result<JamOverrides, String> {
        let input = |field: Field| self.text[field as usize].as_deref().map(str::trim).filter(|s| !s.is_empty());
        fn number<T: std::str::FromStr>(field: Field, value: Option<&str>) -> Result<Option<T>, String> {
            value.map(|s| s.parse().map_err(|_| format!("{} must be a non-negative whole number.", field.label()))).transpose()
        }
        use Field::*;
        Ok(JamOverrides {
            project_dir: input(ProjectDir).map(PathBuf::from),
            graph_dirs: self.graph_dirs.clone().flatten(),
            model: input(Model).map(str::to_owned),
            effort: input(Effort).map(str::to_owned),
            program_timeout_secs: number(ProgramTimeout, input(ProgramTimeout))?,
            concurrency: number(Concurrency, input(Concurrency))?,
            max_live: number(MaxLive, input(MaxLive))?,
            max_depth: number(MaxDepth, input(MaxDepth))?,
            digest_items: number(DigestItems, input(DigestItems))?,
            digest_interval_secs: number(DigestInterval, input(DigestInterval))?,
            first_prompt_titles: number(FirstPromptTitles, input(FirstPromptTitles))?,
        })
    }

    pub fn overrides(&self, current: &JamOverrides) -> Result<JamOverrides, String> {
        let mut changes = self.parse()?;
        macro_rules! keep {
            ($($key:ident: $field:ident),* $(,)?) => {$(
                if self.text[Field::$field as usize].is_none() { changes.$key.clone_from(&current.$key); }
            )*};
        }
        keep!(project_dir: ProjectDir, model: Model, effort: Effort, program_timeout_secs: ProgramTimeout,
            concurrency: Concurrency, max_live: MaxLive, max_depth: MaxDepth, digest_items: DigestItems,
            digest_interval_secs: DigestInterval, first_prompt_titles: FirstPromptTitles);
        if self.graph_dirs.is_none() { changes.graph_dirs.clone_from(&current.graph_dirs); }
        changes.validate().map_err(|error| error.to_string())?;
        Ok(changes)
    }

    /// Apply only changed values, keeping permissions and any newer edits to untouched fields.
    pub fn apply_app(&self, current: &mut JamSettings) -> Result<(), String> {
        let changes = self.parse()?;
        changes.validate().map_err(|error| error.to_string())?;
        let defaults = JamSettings::default();
        macro_rules! set {
            ($($key:ident: $field:ident $(=> $fallback:expr)?),* $(,)?) => {$(
                if self.text[Field::$field as usize].is_some() { current.$key = changes.$key $(.unwrap_or($fallback))?; }
            )*};
        }
        set!(project_dir: ProjectDir => defaults.project_dir, model: Model, effort: Effort,
            program_timeout_secs: ProgramTimeout => defaults.program_timeout_secs,
            concurrency: Concurrency, max_live: MaxLive, max_depth: MaxDepth => defaults.max_depth,
            digest_items: DigestItems => defaults.digest_items, digest_interval_secs: DigestInterval => defaults.digest_interval_secs,
            first_prompt_titles: FirstPromptTitles => defaults.first_prompt_titles);
        if self.graph_dirs.is_some() { current.graph_dirs = changes.graph_dirs.unwrap_or_default(); }
        Ok(())
    }
}

enum Current<'a> { App(&'a JamSettings), Overrides(&'a JamOverrides) }

impl<'a> Current<'a> {
    fn graph_dirs(&self) -> Option<&'a [PathBuf]> {
        match self { Self::App(s) => Some(&s.graph_dirs), Self::Overrides(s) => s.graph_dirs.as_deref() }
    }

    fn value(&self, field: Field) -> Cow<'a, str> {
        macro_rules! optional {
            ($key:ident) => { match self { Self::App(s) => s.$key.as_ref(), Self::Overrides(s) => s.$key.as_ref() } };
        }
        macro_rules! required {
            ($key:ident) => { match self { Self::App(s) => Some(&s.$key), Self::Overrides(s) => s.$key.as_ref() } };
        }
        fn number(n: Option<&impl ToString>) -> Cow<'static, str> {
            n.map_or(Cow::Borrowed(""), |value| Cow::Owned(value.to_string()))
        }
        match field {
            Field::ProjectDir => required!(project_dir).map_or(Cow::Borrowed(""), |path| path.to_string_lossy()),
            Field::Model => Cow::Borrowed(optional!(model).map_or("", String::as_str)),
            Field::Effort => Cow::Borrowed(optional!(effort).map_or("", String::as_str)),
            Field::ProgramTimeout => number(required!(program_timeout_secs)),
            Field::Concurrency => number(optional!(concurrency)),
            Field::MaxLive => number(optional!(max_live)),
            Field::MaxDepth => number(required!(max_depth)),
            Field::DigestItems => number(required!(digest_items)),
            Field::DigestInterval => number(required!(digest_interval_secs)),
            Field::FirstPromptTitles => number(required!(first_prompt_titles)),
        }
    }
}

pub fn view_app<'a>(draft: &Draft, current: &JamSettings, edit: impl Fn(Edit) -> Message + Copy + 'a) -> Column<'a, Message> {
    view(draft, Current::App(current), None, true, edit)
}

pub fn view_overrides<'a>(draft: &Draft, current: &JamOverrides, inherit: &'static str, enabled: bool, edit: impl Fn(Edit) -> Message + Copy + 'a) -> (Element<'a, Message>, bool) {
    let error = draft.error();
    let valid = error.is_none();
    (view(draft, Current::Overrides(current), Some(inherit), enabled, edit)
        .push(error.map(|error| label(error, TextRole::Caption, Tone::Danger))).into(), valid)
}

fn view<'a>(draft: &Draft, current: Current<'_>, inherit: Option<&'static str>, enabled: bool, edit: impl Fn(Edit) -> Message + Copy + 'a) -> Column<'a, Message> {
    let help = |title, description| column![label(title, TextRole::Body, Tone::Normal), label(description, TextRole::Caption, Tone::Muted)];
    let defaults = JamSettings::default();
    let fields = Field::ALL.into_iter().map(|field| {
        let value = draft.text[field as usize].as_deref().map_or_else(|| current.value(field), Cow::Borrowed);
        let placeholder = inherit.map_or_else(|| field.app_placeholder(&defaults), Cow::Borrowed);
        let input = text_input(&placeholder, &value)
            .id(field.id())
            .on_input_maybe(enabled.then_some(move |value| edit(Edit::Field(field, value))))
            .padding(sp(SpaceRole::S)).width(FillPortion(2)).font(tokens().font(TextRole::Body)).style(style::input);
        row![help(field.label(), field.help()).width(FillPortion(3)), input].spacing(sp(SpaceRole::M)).align_y(Alignment::Center).into()
    });
    let paths = draft.graph_dirs.as_ref().map_or_else(|| current.graph_dirs(), |paths| paths.as_deref());
    let graph_heading = row![help("Extra graph folders", "Searched in this order, after the project folder. Use absolute paths or ~/ paths.").width(Fill),
        inherit.map(|inherit| checkbox(paths.is_none()).label(inherit).font(tokens().font(TextRole::Body)).style(style::check)
            .on_toggle_maybe(enabled.then_some(move |value| edit(Edit::InheritGraphDirs(value)))))
    ].spacing(sp(SpaceRole::M)).align_y(Alignment::Center);
    let graph = paths.map(|paths| column(paths.iter().enumerate().map(|(index, path)| {
        let input = text_input("Absolute folder path", &path.to_string_lossy())
            .on_input_maybe(enabled.then_some(move |value| edit(Edit::GraphDir(index, value))))
            .padding(sp(SpaceRole::S)).width(Fill).font(tokens().font(TextRole::Body)).style(style::input);
        row![input, icon_button(Icon::X, "Remove graph folder", enabled.then(|| edit(Edit::RemoveGraphDir(index))))]
            .spacing(sp(SpaceRole::S)).align_y(Alignment::Center).into()
    })).push(text_button("Add graph folder", ButtonKind::Secondary, enabled.then(|| edit(Edit::AddGraphDir)))).spacing(sp(SpaceRole::S)));
    column(fields).push(graph_heading).push(graph).spacing(sp(SpaceRole::M))
}
