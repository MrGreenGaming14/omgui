use iced::widget::{column, row, rule, text_input};
use iced::{Alignment, Element, Fill, Task};
use omgui_settings::app::{InteropSettings, SessionHook};
use omgui_ui_core::app::{App, FeatureMsg, Message};
use omgui_ui_core::shell::{self, windows::{InteropLimit, Msg, Overlay, SettingsTab, parse_limit}};
use omgui_ui_kit::style::{self, ButtonKind, Tone};
use omgui_ui_kit::theme::{SpaceRole, TextRole, sp, tokens};
use omgui_ui_kit::widgets::{confirm, label, scrollable, text_button};

use super::jams;

fn own(msg: Msg) -> Message { Message::Shell(shell::Msg::Window(msg)) }

pub fn open_interop(app: &mut App) -> Task<Message> {
    app.shell.windows.interop_limits = Default::default();
    app.shell.windows.interop_inject_pending = None;
    app.shell.windows.interop_caller_pending = false;
    app.shell.windows.interop_hook_pending = None;
    Task::none()
}

pub fn interop_enabled(app: &mut App, enabled: bool) -> Task<Message> {
    if !enabled {
        app.shell.windows.interop_inject_pending = None;
        app.shell.windows.interop_caller_pending = false;
    }
    app.edit_config("interop settings", |config| config.interop.enabled = enabled);
    Task::none()
}

fn interop_restriction(app: &App, id: &str) -> Option<&'static str> {
    app.services.harnesses.list.iter().find(|harness| harness.id == id)?.adapter.interop_restriction()
}

pub fn interop_harness(app: &mut App, harness: String, injection: bool, enabled: bool) -> Task<Message> {
    if enabled && interop_restriction(app, &harness).is_some() { return Task::none(); }
    if injection && enabled && warns_before_inject(&harness) {
        app.shell.windows.interop_inject_pending = Some(harness);
    } else {
        if app.shell.windows.interop_inject_pending.as_deref() == Some(harness.as_str()) {
            app.shell.windows.interop_inject_pending = None;
        }
        app.edit_config("interop settings", |config| config.interop.allow(&harness, injection, enabled));
    }
    Task::none()
}

pub fn interop_inject_answer(app: &mut App, harness: String, confirmed: bool) -> Task<Message> {
    let pending = app.shell.windows.interop_inject_pending.take();
    if confirmed && pending.as_deref() == Some(harness.as_str()) && interop_restriction(app, &harness).is_none() {
        app.edit_config("interop settings", |config| config.interop.allow(&harness, true, true));
    }
    Task::none()
}

pub fn interop_caller_mode(app: &mut App, enabled: bool) -> Task<Message> {
    if enabled && interop_restriction(app, "antigravity").is_some() { return Task::none(); }
    app.shell.windows.interop_caller_pending = enabled;
    if !enabled {
        app.edit_config("interop settings", |config| config.interop.follow_caller_mode("antigravity", false));
    }
    Task::none()
}

pub fn interop_caller_answer(app: &mut App, confirmed: bool) -> Task<Message> {
    if std::mem::take(&mut app.shell.windows.interop_caller_pending) && confirmed
        && interop_restriction(app, "antigravity").is_none()
    {
        app.edit_config("interop settings", |config| config.interop.follow_caller_mode("antigravity", true));
    }
    Task::none()
}

pub fn interop_hook(app: &mut App, harness: String, hook: SessionHook, enabled: bool) -> Task<Message> {
    if harness == "antigravity" {
        app.shell.windows.interop_hook_pending = enabled.then_some(hook);
        if enabled { return Task::none() }
    }
    if app.edit_config("session hook settings", |config| config.set_session_hook(&harness, hook, enabled)).is_some() && !enabled {
        app.services.application.reset_turn_hooks(&harness, hook);
    }
    Task::none()
}

pub fn interop_hook_answer(app: &mut App, hook: SessionHook, confirmed: bool) -> Task<Message> {
    let windows = &mut app.shell.windows;
    if windows.overlay == Some(Overlay::Settings(SettingsTab::Interop)) && windows.interop_hook_pending == Some(hook) {
        windows.interop_hook_pending = None;
        if confirmed {
            app.edit_config("session hook settings", |config| config.set_session_hook("antigravity", hook, true));
        }
    }
    Task::none()
}

pub fn edit_interop_limit(app: &mut App, limit: InteropLimit, value: String) -> Task<Message> {
    app.shell.windows.interop_limits[limit as usize] = Some(value);
    Task::none()
}

pub fn save_interop_limits(app: &mut App) -> Task<Message> {
    let drafts = &app.shell.windows.interop_limits;
    let updates: Option<Vec<_>> = InteropLimit::ALL.into_iter().filter_map(|limit| {
        drafts[limit as usize].as_deref().map(|value| parse_limit(value).map(|value| (limit, value)))
    }).collect();
    if let Some(updates) = updates.filter(|values| !values.is_empty())
        && app.edit_config("interop limits", |config| {
            for (limit, value) in updates { limit.set(&mut config.interop, value); }
        }).is_some()
    {
        app.shell.windows.interop_limits = Default::default();
    }
    Task::none()
}

#[derive(Debug, Clone)]
enum JamSettingsMsg { Edit(jams::Edit), Save, Revert }

impl FeatureMsg for JamSettingsMsg {
    fn update(self, app: &mut App) -> Task<Message> {
        match self {
            Self::Edit(edit) => {
                if matches!(edit, jams::Edit::Field(..) | jams::Edit::InheritGraphDirs(_)) {
                    app.state_mut::<jams::Draft>().edit(edit, &[]);
                } else if let Some(config) = app.read_config("Jam settings") {
                    app.state_mut::<jams::Draft>().edit(edit, &config.jam.graph_dirs);
                }
            }
            Self::Save if app.state::<jams::Draft>().is_dirty() => {
                let draft = std::mem::take(app.state_mut::<jams::Draft>());
                match app.edit_config("Jam settings", |config| draft.apply_app(&mut config.jam)) {
                    Some(Ok(())) => {}
                    result => {
                        if let Some(Err(error)) = result { app.notify(error); }
                        *app.state_mut::<jams::Draft>() = draft;
                    }
                }
            }
            Self::Save => {}
            Self::Revert => *app.state_mut::<jams::Draft>() = Default::default(),
        }
        Task::none()
    }
}

/// Harnesses that stay out of interop until the user turns them on and run on the
/// user's own external plan: enabling their session tools shows [`INJECT_WARNING`] first.
const INJECT_CONSENT: &[&str] = &["antigravity"];

/// What turning on session tools for a harness in [`INJECT_CONSENT`] gives away.
pub const INJECT_WARNING: &str = "Turning this on gives Antigravity sessions this app's interop tools, including delegation and its session tools. agy runs them under its own permission settings and this app's approval cards. Use counts against your Antigravity plan. See the Antigravity terms, §6: https://antigravity.[redacted]";

pub const CALLER_WARNING: &str = "Antigravity can start omp sessions with up to Full access. At Full, omp can edit files and run allowed commands without asking, with your OS permissions and its own provider account.";

fn warns_before_inject(harness: &str) -> bool { INJECT_CONSENT.contains(&harness) }

pub const HOOK_WARNING: &str = "These hooks can send app instructions to Antigravity. The Advisor also sends turn content to your @smol provider. Review the Antigravity terms, §6: https://antigravity.google/terms";
const SESSION_HOOKS: [(SessionHook, &str); 2] = [(SessionHook::Rules, "App rules"), (SessionHook::Advisor, "Advisor")];

fn interop_hooks<'a>(app: &'a App, settings: &InteropSettings) -> iced::widget::Column<'a, Message> {
    let rows = app.services.harnesses.list.iter().filter(|h| !h.adapter.capabilities().has(omgui_contracts_harness::Feature::AdvisorRules)).map(|harness| {
        let toggles = SESSION_HOOKS.into_iter().map(|(hook, title)| {
            let id = harness.id.clone();
            iced::widget::checkbox(settings.hook(&id, hook)).label(title).font(tokens().font(TextRole::Body))
                .on_toggle(move |enabled| own(Msg::InteropHook { harness: id.clone(), hook, enabled })).into()
        });
        let row = row![label(harness.label.clone(), TextRole::Body, Tone::Normal).width(Fill)]
            .extend(toggles).spacing(sp(SpaceRole::M)).align_y(Alignment::Center);
        let mut section = column![row].spacing(sp(SpaceRole::Xs));
        if harness.id == "antigravity" {
            section = section.push(label("Antigravity reads AGENTS.md, GEMINI.md, and .agents/rules/ natively.", TextRole::Caption, Tone::Muted));
            if let Some((hook, title)) = SESSION_HOOKS.into_iter().find(|(hook, _)| app.shell.windows.interop_hook_pending == Some(*hook)) {
                let answer = |confirmed| own(Msg::InteropHookAnswer { hook, confirmed });
                section = section.push(label(HOOK_WARNING, TextRole::Caption, Tone::Warn))
                    .push(confirm(format!("Turn on {title} for Antigravity?"), "Turn on", "Cancel", Some(answer(true)), answer(false)));
            }
        }
        section.into()
    });
    column![].extend(rows).spacing(sp(SpaceRole::M))
}

pub fn view_interop(app: &App) -> Element<'_, Message> {
    let Ok(config) = app.services.config.load() else {
        return label("Interop settings could not be read.", TextRole::Body, Tone::Muted).into();
    };
    let enabled = config.interop.enabled;
    let pending = app.shell.windows.interop_inject_pending.as_deref().filter(|_| enabled);
    let mut controls = column![
        iced::widget::checkbox(enabled).label("Enable interop").font(tokens().font(TextRole::Body)).on_toggle(|value| own(Msg::InteropEnabled(value))),
        label("Tool availability is applied when a session starts. Turning off injection disables calls from existing sessions.", TextRole::Caption, Tone::Muted),
    ].spacing(sp(SpaceRole::M));
    for harness in &app.services.harnesses.list {
        if let Some(reason) = harness.adapter.interop_restriction() {
            controls = controls.push(column![
                label(harness.label.clone(), TextRole::Body, Tone::Normal),
                label(reason, TextRole::Caption, Tone::Muted),
            ].spacing(sp(SpaceRole::Xs)));
            continue;
        }
        let allows = |injection| config.interop.allows(&harness.id, injection);
        let caps = harness.adapter.capabilities();
        let control = |title, checked, injection| {
            let id = harness.id.clone();
            let supported = if injection { caps.host_tools || caps.mcp_servers } else { harness.adapter.can_be_delegation_target() };
            iced::widget::checkbox(checked && supported).label(title).font(tokens().font(TextRole::Body)).on_toggle_maybe((enabled && supported).then_some(move |enabled| {
                own(Msg::InteropHarness { harness: id.clone(), injection, enabled })
            }))
        };
        controls = controls.push(row![
            label(harness.label.clone(), TextRole::Body, Tone::Normal).width(Fill),
            control("Inject session tools", allows(true), true),
            control("Allow delegation target", allows(false), false),
        ].spacing(sp(SpaceRole::M)).align_y(Alignment::Center));
        if harness.id == "antigravity" {
            controls = controls
                .push(label("Delegation to Antigravity uses your Antigravity plan. Repository hooks and MCP servers are shown before a task starts.", TextRole::Caption, Tone::Muted))
                .push(label("Read-only Antigravity allows safe workspace reads and refuses edits, commands, MCP calls and repositories with startup files.", TextRole::Caption, Tone::Muted))
                .push(iced::widget::checkbox(config.interop.follows_caller_mode(&harness.id)).label("Let Antigravity delegate at its approval level")
                    .font(tokens().font(TextRole::Body)).on_toggle_maybe(enabled.then_some(|value| own(Msg::InteropCallerMode(value)))));
            if enabled && app.shell.windows.interop_caller_pending {
                let answer = |confirmed| own(Msg::InteropCallerAnswer(confirmed));
                controls = controls.push(column![
                    label(CALLER_WARNING, TextRole::Caption, Tone::Warn),
                    confirm("Use Antigravity's approval level for delegation?", "Turn on", "Cancel", Some(answer(true)), answer(false)),
                ].spacing(sp(SpaceRole::Xs)));
            }
        }
        if pending == Some(harness.id.as_str()) {
            let answer = |confirmed| own(Msg::InteropInjectAnswer { harness: harness.id.clone(), confirmed });
            controls = controls.push(column![
                label(INJECT_WARNING, TextRole::Caption, Tone::Warn),
                confirm("Turn on session tools for Antigravity?", "Turn on", "Cancel", Some(answer(true)), answer(false)),
            ].spacing(sp(SpaceRole::Xs)));
        }
    }
    let drafts = &app.shell.windows.interop_limits;
    let invalid = drafts.iter().flatten().any(|value| parse_limit(value).is_none());
    let save = (enabled && !invalid && drafts.iter().any(Option::is_some)).then(|| own(Msg::SaveInteropLimits));
    let limits = InteropLimit::ALL.into_iter().map(|limit| {
        let current = limit.value(&config.interop).to_string();
        let value = drafts[limit as usize].as_deref().unwrap_or(&current);
        let input = text_input("0", value)
            .on_input_maybe(enabled.then_some(move |value| own(Msg::EditInteropLimit(limit, value))))
            .on_submit_maybe(save.clone()).style(style::input)
            .padding(sp(SpaceRole::S)).width(sp(SpaceRole::Xl) * 4.0);
        row![label(limit.name(), TextRole::Body, Tone::Normal).width(Fill), input]
            .spacing(sp(SpaceRole::M)).align_y(Alignment::Center).into()
    });
    controls = controls.push(rule::horizontal(1).style(style::rule))
        .push(label("Delegation limits", TextRole::Heading, Tone::Normal))
        .push(label("Applies to app-owned delegation, not native omp task workers. Zero blocks new work at that limit.", TextRole::Caption, Tone::Muted))
        .extend(limits)
        .push(invalid.then(|| label("Enter a non-negative whole number for each limit.", TextRole::Caption, Tone::Danger)))
        .push(text_button("Save limits", ButtonKind::Secondary, save.clone()));
    controls = controls.push(rule::horizontal(1).style(style::rule))
        .push(label("App rules and Advisor", TextRole::Heading, Tone::Normal))
        .push(label("App rules add project instructions. The Advisor reviews finished turns using @smol and can send a note with the next message.", TextRole::Caption, Tone::Muted))
        .push(interop_hooks(app, &config.interop));
    scrollable(controls).into()
}

pub fn view_jams(app: &App) -> Element<'_, Message> {
    let Ok(config) = app.services.config.load() else {
        return label("Jam settings could not be read.", TextRole::Body, Tone::Muted).into();
    };
    let draft = app.state::<jams::Draft>();
    let fields = jams::view_app(draft, &config.jam, |edit| JamSettingsMsg::Edit(edit).into());
    let error = draft.error();
    let help = label("Defaults for new runs. Projects and sessions can override these settings.", TextRole::Caption, Tone::Muted);
    let actions = row![
        text_button("Revert", ButtonKind::Ghost, draft.is_dirty().then(|| JamSettingsMsg::Revert.into())),
        text_button("Save", ButtonKind::Primary, (draft.is_dirty() && error.is_none()).then(|| JamSettingsMsg::Save.into())),
    ].spacing(sp(SpaceRole::S)).align_y(Alignment::Center);
    let error = error.map(|error| label(error, TextRole::Caption, Tone::Danger));
    column![help, scrollable(fields).height(Fill), error, actions].spacing(sp(SpaceRole::M)).into()
}
