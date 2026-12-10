use omgui_ui_decisions::decisions::StateAccess as _;
#[cfg(test)]
use omgui_ui_session::sessions::StateAccess as _;
use omgui_ui_session::harness::StateAccess as _;
use iced::{Element, Subscription, Task, Theme, window};

use omgui_ui_core::hooks::Hooks;
use omgui_ui_core::app::{App, Message, Routed};
use omgui_ui_core::services::Services;
use omgui_ui_shell::shell::{self, tiles};
use omgui_ui_workloads as process_manager;
use omgui_ui_core::shell::Shell;
use omgui_ui_chat::chat;
use omgui_ui_decisions::decisions;
use omgui_ui_panels::panels;
use omgui_ui_profiles::profiles;
use omgui_ui_sandbox::sandbox;
use omgui_ui_profiles::script;
use omgui_ui_profiles::tiles as profile_tiles;
use omgui_ui_session::sessions;
use omgui_ui_profiles::screens;
use omgui_ui_settings::settings;
use omgui_ui_surfaces::surfaces;
use omgui_ui_terminal::terminal;
use omgui_ui_tools::tools;
use omgui_ui_usage::usage;

use omgui_ui_session::hooks as session_hooks;

pub fn sync_config(app: &mut App) {
    let stamp = app.services.config.stamp();
    if stamp == app.config_stamp { return }
    app.config_stamp = stamp;
    let Some(config) = app.read_config("settings") else { return };
    app.shell.apply_config(&config);
    shell::sidebar::reorder(app);
    profiles::configured(app, &config.profile);
    apply_feature_config(app, config);
}

fn apply_feature_config(app: &mut App, config: omgui_settings::app::Config) {
    app.harness_mut().access = config.harness.approval_modes;
    app.decisions_mut().policy = config.unattended;
    chat::set_line_length(app, config.chat_line_length);
    chat::set_expand_activity(app, config.expand_chat_activity);
    chat::set_prompt_predictions(app, config.prompt_predictions, config.prediction_alternatives);
}

pub fn boot(dirs: omgui_ui_core::services::Dirs, warnings: Vec<String>) -> (App, Task<Message>) {
    let (services, warnings) = Services::load(dirs, warnings).unwrap_or_else(|error| panic!("{error}"));
    let (mut app, task) = build(services);
    if !warnings.is_empty() {
        let mut notices = warnings;
        notices.extend(app.shell.notice.take());
        app.notify(notices.join("; "));
    }
    let open = shell::windows::open_main(&mut app);
    // Iced processes font loads only once the window compositor exists.
    (app, open.chain(task))
}

fn core_hooks() -> Hooks {
    Hooks {
        sync_config,
        commands: crate::commands::ALL,
        reorder: shell::sidebar::reorder,
        set_folder: shell::workspace::set_folder,
        folder_chip: shell::workspace::chip,
        open_tab: shell::open_tab,
        reveal_tab: shell::reveal_tab,
        close_tab: tiles::close_tab,
        focus_tab: tiles::focus_tab,
        tile_title: tiles::title,
        apply_layout: shell::windows::apply_layout,
        detach_transcript: shell::windows::detach_transcript,
        show_screen: shell::show_screen,
        close_screen: shell::close_screen,
        picker: shell::picker::picker,
        picker_with: shell::picker::picker_with,
        check_profile: shell::check_profile,
        open_session: shell::sidebar::open_session,
        activate_project: shell::workspace::activate_project,
        clear_project: shell::workspace::clear_project,
        forget_project: shell::workspace::forget_project,
        rename_project: shell::workspace::rename_project,
        button_controls: |app, place| shell::button_bars::controls(app, place).collect(),
        pinned_composer: |app| shell::button_bars::pinned_composer(app).collect(),
        more_composer: shell::button_bars::more_composer,
        has_more_composer: shell::button_bars::has_more_composer,
        composer_visible: shell::chat_first::composer_visible,
        activity_kinds: |app| {
            shell::workbench::ACTIONS.iter().map(|&(id, title, icon)| (std::borrow::Cow::Borrowed(id), title, Some(icon)))
                .chain(tiles::kinds(app)).collect()
        },
        open_remote: terminal::open_remote,
        close_overlay: script::close_overlay,
    }
}

// The session feature's capabilities, each registered on its own in `build`.

static JAM: session_hooks::Jam = session_hooks::Jam {
    root: tools::jam::root_of,
    control: tools::jam::runner::user_control,
    graph_apply: |app, root, run, toml, paused, reviewed| tools::jam::runner::apply_graph(app, root, run, toml, paused, reviewed).map(|(_, task)| task),
    graph_validate: tools::jam::runner::validate_graph,
    program_status: tools::jam::exec::status,
    start_config: tools::jam::runner::start_config,
    start_source: tools::jam::runner::start_source,
    configs: tools::jam::runner::configs,
    list: tools::jam::runner::list_for,
    open: tools::jam::open,
    preview: tools::jam::runner::preview,
    save_config: tools::jam::runner::save_config,
    import: tools::jam::runner::import_config,
    approve: tools::jam::exec::approve,
    permissions: tools::jam::set_permissions,
    chip: omgui_ui_jam::chip,
};

/// The order the features saw session changes in before the split; the lifecycle's `react` runs them by name.
static OBSERVERS: session_hooks::Observers = session_hooks::Observers {
    chat: chat::changed,
    appended: panels::subagents::changed,
    panels: &[panels::agents::changed, panels::subagents::changed, panels::tree::changed],
    decisions: decisions::changed,
    features: &[settings::projects::changed, tools::changed, surfaces::changed, settings::models::changed, settings::peers::changed, settings::updates::changed, sandbox::changed],
};

static CONTRIBUTIONS: session_hooks::Contributions = session_hooks::Contributions {
    config: &[tools::contribute, surfaces::contribute, settings::models::contribute, settings::projects::contribute, settings::workflows::contribute],
    host_tools: &[tools::host_tools, surfaces::host_tools, settings::projects::host_tools, sandbox::host_tools],
    before_send: &[tools::jam::before_send, settings::updates::before_send],
};

static DELEGATION: session_hooks::Delegation = session_hooks::Delegation {
    contribute: tools::contribute_delegated,
    finish: tools::finish_delegation,
    release_results: tools::release_delegation_results,
    forget_session: tools::forget_session,
    cancel: tools::cancel_delegation,
    detach: tools::detach_delegation,
    close_all: tools::close_delegations,
    reserve_turn: tools::reserve_delegated_turn,
    starting: tools::starting_delegation,
    is_active_child: tools::is_active_child,
    answer_card: tools::answer_card,
    answer_question: tools::answer_delegated_question,
    begin_send: tools::begin_delegated_send,
    opens_current_turn: tools::opens_current_turn,
    models: settings::models::delegation_models,
    model_roles: tools::jam::runner::configured_model_roles,
};

static TOOLS: session_hooks::Tools = session_hooks::Tools {
    hosts: |app| tools::hosts(app).cloned().collect(),
    surface_specs: surfaces::tool_specs,
    sandbox: sandbox::tool_info,
    remote_service: |app| tools::StateAccess::tools(app).remote_service(),
    omp_tool_names: tools::omp_tool_names,
    relist_omp_tools: tools::relist_omp_tools,
};

static SCRIPT: session_hooks::Script = session_hooks::Script {
    transition_failed: script::transition_failed,
    in_transition: script::in_transition,
    session_starting: script::session_starting,
    current_session_attempt: script::current_session_attempt,
    session_started: |app, id, commit| {
        let started = id.clone();
        script::session_started(app, id, move |app| {
            let (task, result) = commit(app);
            (Task::batch([task, tools::jam::runner::launch_settled(app, &started, result.is_ok())]), result)
        })
    },
    session_cancelled: script::session_cancelled,
    context_changed: script::context_changed,
};

static CONFIGURATION: session_hooks::Configuration = session_hooks::Configuration {
    installation: settings::updates::installation,
    set_model: settings::models::set_model,
    model_completions: settings::models::completions,
    model_chip: settings::models::model_chip,
    model_choices: settings::models::model_choices,
    has_model_choices: settings::models::has_model_choices,
    read_model_catalog: settings::models::read_catalog_if_missing,
    effort_chip: settings::models::effort_chip,
    effort_dropdown: settings::models::effort_dropdown,
    workflow_chip: settings::workflows::chip,
    workflow_choices: settings::workflows::workflow_choices,
    open_workflows: settings::workflows::open_message,
    workflow_rules: settings::workflows::rules,
    project_chip: settings::projects::chip,
    fork_remote: |app, peer, session| settings::peers::update(app, settings::peers::Msg::ForkRemote { peer, session }),
};

static WORKBENCH: session_hooks::Workbench = session_hooks::Workbench {
    btw_ask: panels::btw::ask,
    files_paths: panels::files::paths,
    files_refresh: panels::files::refresh,
    diff_refresh: panels::diff::refresh,
    tree_refresh: panels::tree::refresh,
    tree_turns_read: panels::tree::turns_read,
    subagents_send: panels::subagents::send,
    subagents_can_send: panels::subagents::can_send,
    open_mcp_app: |app, session, node| surfaces::update(app, surfaces::Msg::McpApp(surfaces::mcp_app::Msg::Open(session, node))),
    open_ref: omgui_ui_surfaces::editor::open_ref,
    follow: terminal::follow,
};

static DECISIONS: session_hooks::Decisions = session_hooks::Decisions {
    answer: decisions::answer,
    answered: |message| match message.feature::<decisions::Msg>() { Some(decisions::Msg::Answered { result, .. }) => Some(result), _ => None },
    is_open: decisions::is_open,
    answer_failed: decisions::answer_failed,
    card: decisions::card,
};

static CHAT: session_hooks::Chat = session_hooks::Chat {
    unsent_prompt: chat::unsent_prompt,
    unsent: chat::unsent,
    release: chat::release,
    starting: chat::starting,
    started: chat::started,
    succeeded: chat::succeeded,
    start_failed: chat::start_failed,
    audio_start_failed: chat::audio_start_failed,
    pending_center_send: chat::pending_center_send,
    finish_image_delivery: chat::finish_image_delivery,
    has_editor_history: chat::has_editor_history,
    recovered_editor: chat::recovered_editor,
    replace_recovered_draft: chat::replace_recovered_draft,
    rewind_draft: chat::rewind_draft,
    script_prompt: chat::composer::script_prompt,
    script_insert: chat::composer::script_insert,
    draft_text: chat::draft_text,
    dictation_closing: chat::audio::dictation_closing,
    audio_owns: chat::audio::owns,
    audio_released: chat::audio::released,
    view: chat::view,
};

#[cfg(windows)]
static NOTIFICATIONS: session_hooks::Notifications = session_hooks::Notifications {
    open: |app, session| {
        let restored = shell::tray::restore(app);
        let opened = shell::sidebar::open_session(app, session.to_string());
        Task::batch([restored, opened])
    },
};

/// Registers the session feature's capabilities, each as its own `&'static` table.
fn insert_session_capabilities(app: &mut App) {
    app.insert_state(&omgui_ui_lifecycle::sessions::LIFECYCLE);
    app.insert_state(&OBSERVERS);
    app.insert_state(&CONTRIBUTIONS);
    app.insert_state(&CHAT);
    app.insert_state(&DECISIONS);
    app.insert_state(&DELEGATION);
    app.insert_state(&JAM);
    app.insert_state(&TOOLS);
    app.insert_state(&SCRIPT);
    app.insert_state(&CONFIGURATION);
    app.insert_state(&WORKBENCH);
    #[cfg(windows)]
    app.insert_state(&NOTIFICATIONS);
}

pub fn build(services: Services) -> (App, Task<Message>) {
    omgui_ui_kit::fonts::load_builtin();
    let config_stamp = services.config.stamp();
    let (saved, config_error) = match services.config.load() {
        Ok(config) => (config, None),
        Err(error) => (Default::default(), Some(error)),
    };
    let themes = services.dirs.data.join("themes");
    let mut theme_notices = omgui_ui_kit::theme::scan_themes(&themes);
    let active = saved.active_project.clone().filter(|active| active.cwd.is_dir());
    let (project, cwd) = active.map_or_else(|| (None, services.workspace.clone()), |active| (Some(active.name), active.cwd));
    let (profiles, profile_notice) = profiles::State::load(&services.dirs.data, &saved, config_stamp.is_none());
    let (mut shell, setup) = Shell::new(&saved, crate::commands::ALL);
    shell.themes_stamp = omgui_ui_kit::theme::themes_stamp(&themes);
    (shell.workspace.project, shell.workspace.cwd) = (project, cwd);
    let harness = omgui_ui_session::harness::State::new(services.harnesses.default_id());
    let mut app = App::new(services, shell, config_stamp);
    app.insert_state(core_hooks());
    insert_session_capabilities(&mut app);
    app.insert_state(crate::tiles::CATALOG);
    app.insert_state(shell::Hooks {
        redispatch: update,
        quit: crate::quit::quit,
        #[cfg(windows)]
        tray_icon: include_bytes!("../icons/omp.ico"),
    });
    omgui_ui_shell::ground::install(&mut app);
    app.insert_state(profiles);
    app.insert_state(screens::profiles::State::default());
    app.insert_state(screens::buttons::State::default());
    app.insert_state(script::State::default());
    app.insert_state(profile_tiles::State::default());
    app.insert_state(sessions::State::default());
    app.insert_state(chat::State::default());
    app.insert_state(panels::agents::State::default());
    app.insert_state(panels::subagents::State::default());
    app.insert_state(panels::tree::State::default());
    app.insert_state(decisions::State::default());
    app.insert_state(omgui_ui_jam::State::default());
    app.insert_state(harness);
    app.insert_state(settings::models::State::default());
    app.insert_state(settings::agents::State::default());
    app.insert_state(settings::workflows::State::default());
    app.insert_state(settings::projects::State::default());
    app.insert_state(settings::peers::State::default());
    app.insert_state(settings::updates::State::default());
    app.insert_state(tools::State::default());
    app.insert_state(sandbox::State::default());
    app.insert_state(surfaces::State::default());
    app.insert_state(terminal::State::default());
    app.insert_state(panels::files::State::default());
    app.insert_state(omgui_ui_surfaces::editor::State::default());
    app.insert_state(panels::diff::State::default());
    app.insert_state(usage::State::default());
    app.insert_state(process_manager::State::default());
    app.insert_state(screens::appearance::State::default());
    apply_feature_config(&mut app, saved);
    if let Some(error) = config_error { app.notify(format!("Can't read the settings: {error}")) }
    chat::boot(&mut app);
    let boots = [
        settings::updates::boot(&mut app),
        omgui_ui_lifecycle::harness::boot(&mut app),
        omgui_ui_lifecycle::sessions::boot(&mut app),
        panels::agents::boot(&mut app),
        tools::boot(&mut app),
        tools::jam::runner::boot(&mut app),
        surfaces::boot(&mut app),
        settings::models::boot(&mut app),
        settings::projects::boot(&mut app),
        settings::peers::boot(&mut app),
        sandbox::boot(&mut app),
        settings::agents::boot(&mut app),
        settings::workflows::boot(&mut app),
        terminal::boot(&mut app),
        panels::files::boot(&mut app),
        usage::boot(&mut app),
        process_manager::boot(),
        // Before the profile boots so its theme refresh sees the theme fonts as loading.
        omgui_ui_core::shell::load_theme_fonts(&mut app, &mut theme_notices),
        profiles::boot(&mut app),
    ];
    shell::boot(&mut app);
    shell::sidebar::reorder(&mut app);
    theme_notices.extend(app.shell.notice.take());
    theme_notices.extend(profile_notice);
    if !theme_notices.is_empty() { app.notify(theme_notices.join("; ")); }
    (app, Task::batch(boots.into_iter().chain([setup])))
}

pub fn update(app: &mut App, message: Message) -> Task<Message> {
    let was_hidden = shell::chat_hidden(app);
    let task = match message {
        Message::Shell(msg) => shell::update(app, msg),
        Message::Feature(Routed { payload, route, .. }) => route(payload, app),
        Message::Key(event) => shell::key(app, event),
        Message::Window(id, event) => shell::windows::event(app, id, event),
        Message::Tick => Task::none(),
        Message::Run(id) => omgui_ui_core::commands::run(app, &id),
        Message::Notice(notice) => {
            app.notify(notice);
            Task::none()
        }
    };
    profiles::observe_layout(app);
    let task = Task::batch([task, profile_tiles::observe(app)]);
    if was_hidden && !shell::chat_hidden(app) { Task::batch([task, chat::restore_scroll(app)]) } else { task }
}

pub fn view_window(app: &App, id: window::Id) -> Element<'_, Message> { shell::windows::view(app, id) }

pub fn title(app: &App, id: window::Id) -> String { shell::windows::title(app, id) }

pub fn theme(app: &App) -> Theme { app.shell.theme.clone() }

pub fn subscription(app: &App) -> Subscription<Message> {
    Subscription::batch([
        shell::subscription(app),
        omgui_ui_lifecycle::sessions::subscription(app),
        chat::subscription(app),
        panels::agents::subscription(app),
        panels::subagents::subscription(app),
        decisions::subscription(app),
        omgui_ui_jam::subscription(app),
        settings::models::subscription(app),
        settings::peers::subscription(app),
        settings::updates::subscription(app),
        settings::projects::subscription(app),
        tools::subscription(app),
        sandbox::subscription(app),
        surfaces::subscription(app),
        usage::subscription(app),
        process_manager::subscription(),
        profile_tiles::subscription(app),
    ])
}

/// The iced entry points on [`App`], so `app.update(message)` and friends read as before.
pub trait Lifecycle {
    fn update(&mut self, message: Message) -> Task<Message>;
    fn view_window(&self, id: window::Id) -> Element<'_, Message>;
    fn title(&self, id: window::Id) -> String;
    fn theme(&self) -> Theme;
    fn subscription(&self) -> Subscription<Message>;
}

impl Lifecycle for App {
    fn update(&mut self, message: Message) -> Task<Message> { update(self, message) }
    fn view_window(&self, id: window::Id) -> Element<'_, Message> { view_window(self, id) }
    fn title(&self, id: window::Id) -> String { title(self, id) }
    fn theme(&self) -> Theme { theme(self) }
    fn subscription(&self) -> Subscription<Message> { subscription(self) }
}

#[cfg(test)]
pub(crate) mod tests;
