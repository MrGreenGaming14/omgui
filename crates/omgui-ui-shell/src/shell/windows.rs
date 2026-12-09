use omgui_ui_core::shell::windows::*;
use omgui_ui_chat::chat::preferences as chat_preferences;
use omgui_ui_session::sessions::StateAccess as _;
use std::collections::HashMap;

use iced::widget::{column, container, opaque, row, rule, scrollable::{Direction, Scrollbar}, space, text};
use iced::{Alignment, Element, Fill, FillPortion, Length, Padding, Size, Task, window};
use omgui_bus::SessionId;
use omgui_settings::app::{Layout, ThemeRef, WindowTab};

use omgui_ui_core::app::{App, Message};
use omgui_ui_kit::icons::{Icon, tinted};
use omgui_ui_kit::style::{self, ButtonKind, Surface, Tone};
use omgui_ui_kit::theme::{LayoutRole, SpaceRole, TextRole, sp, width};
use omgui_ui_kit::widgets::{card, icon_button, label, mono_block, scrollable, section_header, side_nav, text_button, two_line_row, width_responsive};
use omgui_ui_core::shell::tiles::Tiles;
use omgui_ui_profiles::script;
use omgui_ui_profiles::screens;
use omgui_ui_settings::settings;
use omgui_ui_tools::tools;
use omgui_ui_usage::usage;

#[cfg(windows)]
mod effects;

/// Applies the active theme's window effects to the main and every detached
/// window whose last applied state differs. Idempotent; cheap when nothing
/// changed. When the theme asks for an effect this build cannot show, one notice
/// is added (joining whatever occupies the slot instead of overwriting it, so an
/// async startup error does not swallow it); if a newer notice evicts it, it is
/// brought back until the user dismisses the slot.
pub fn sync_effects(app: &mut App) -> Task<Message> {
    let tokens = omgui_ui_kit::theme::tokens();
    let desired = desired_effects(&tokens);
    if let Some(notice) = unsupported_notice(&tokens, cfg!(windows)) {
        let add = {
            let effects = &mut app.shell.windows.effects;
            match effects.notice {
                EffectsNotice::Waiting => {
                    effects.notice = EffectsNotice::Shown;
                    true
                }
                EffectsNotice::Shown => match app.shell.notice.as_deref() {
                    // The slot emptied after our notice was in it: dismissed, never re-show.
                    None => {
                        effects.notice = EffectsNotice::Dismissed;
                        false
                    }
                    // A newer notice evicted ours before it was read; bring it back alongside.
                    Some(current) if !current.contains(notice) => true,
                    _ => false,
                },
                EffectsNotice::Dismissed => false,
            }
        };
        if add { app.add_notice(notice); }
    }
    let windows = &mut app.shell.windows;
    let ids = windows.main.into_iter().chain(windows.detached.iter().map(|(id, _)| *id)).collect::<Vec<_>>();
    Task::batch(windows.effects.pending(ids, desired).into_iter().map(|id| effects_task(id, desired)))
}

/// A task that applies `desired` to the native window `id`.
fn effects_task(id: window::Id, desired: AppliedEffects) -> Task<Message> {
    #[cfg(windows)]
    {
        window::run(id, move |window| effects::apply(window, &desired)).discard()
    }
    #[cfg(not(windows))]
    {
        let _ = (id, desired);
        Task::none()
    }
}

/// Like `effects_task`, but skips the native calls for a window that opens with the system defaults.
fn open_effects(id: window::Id, desired: AppliedEffects) -> Task<Message> {
    if desired == AppliedEffects::default() { Task::none() } else { effects_task(id, desired) }
}

fn settings_for(_app: &App, size: Size) -> window::Settings {
    window::Settings {
        size,
        min_size: Some(Size::new(width(LayoutRole::MinWidth), width(LayoutRole::MinHeight))),
        #[cfg(windows)]
        icon: Some(window_icon(super::hooks(_app).tray_icon)),
        ..window::Settings::default()
    }
}

#[cfg(windows)]
pub(super) fn icon_rgba(bytes: &[u8]) -> (Vec<u8>, u32, u32) {
    let image = image::load_from_memory_with_format(bytes, image::ImageFormat::Ico)
        .expect("bundled OMP icon should decode")
        .into_rgba8();
    let (width, height) = image.dimensions();
    (image.into_raw(), width, height)
}

#[cfg(windows)]
fn window_icon(bytes: &[u8]) -> window::Icon {
    let (rgba, width, height) = icon_rgba(bytes);
    window::icon::from_rgba(rgba, width, height)
        .expect("bundled OMP icon should have valid RGBA dimensions")
}

fn own(msg: Msg) -> Message { Message::Shell(omgui_ui_core::shell::Msg::Window(msg)) }

pub fn open_main(app: &mut App) -> Task<Message> {
    let settings = settings_for(app, Size::new(width(LayoutRole::MainWidth), width(LayoutRole::MainHeight)));
    #[cfg(windows)]
    let settings = window::Settings { exit_on_close_request: false, ..settings };
    let (id, open) = window::open(settings);
    (app.shell.windows.main, app.shell.windows.focused) = (Some(id), Some(id));
    let desired = desired_effects(&omgui_ui_kit::theme::tokens());
    app.shell.windows.effects.applied.insert(id, desired);
    #[cfg(windows)]
    if close_to_tray(app) {
        let bytes = super::hooks(app).tray_icon;
        return open.then(move |opened| Task::batch([open_effects(opened, desired), super::tray::show_at_start(opened, bytes)]));
    }
    open.then(move |opened| open_effects(opened, desired))
}


fn replace_overlay(app: &mut App, overlay: Overlay) {
    omgui_ui_profiles::script::close_overlay(app);
    app.shell.windows.overlay = Some(overlay);
}

fn can_reattach(app: &App, what: &Detached) -> bool {
    !app.shell.layout_locked || matches!(what, Detached::Transcript(_))
        && (app.shell.tiles.find("agents").is_some() || app.shell.windows.is_detached("agents"))
}

pub fn update(app: &mut App, msg: Msg) -> Task<Message> {
    chat_preferences::sync(app);
    match msg {
        #[cfg(windows)]
        Msg::TrayPoll => super::tray::poll(app),
        #[cfg(windows)]
        Msg::TrayShown(result) => {
            if let Err(error) = result { app.notify(format!("Can't show the system tray icon: {error}")) }
            Task::none()
        }
        #[cfg(windows)]
        Msg::TrayReady(id, result) => {
            if app.shell.windows.main != Some(id) { return Task::none() }
            if let Err(error) = result {
                app.notify(format!("Can't open the system tray icon: {error}"));
                return if app.shell.windows.tray { super::tray::restore(app) } else { Task::none() };
            }
            let first = !app.shell.windows.tray
                && app.services.config.load().map_or(true, |config| !config.tray_hint_seen);
            app.shell.windows.tray = true;
            app.shell.windows.focused = None;
            let mut tasks: Vec<Task<Message>> = app.shell.windows.detached.iter()
                .map(|(detached, _)| window::set_mode(*detached, window::Mode::Hidden))
                .collect();
            tasks.push(window::set_mode(id, window::Mode::Hidden));
            if first { tasks.push(super::tray::first_close()) }
            Task::batch(tasks)
        }
        #[cfg(windows)]
        Msg::TrayHint(shown) => {
            if shown {
                app.edit_config("system tray settings", |config| config.tray_hint_seen = true);
            }
            Task::none()
        }
        #[cfg(windows)]
        Msg::SetCloseToTray(keep) => {
            app.edit_config("window close settings", |config| config.close_to_tray = Some(keep));
            Task::none()
        }
        #[cfg(windows)]
        Msg::TrayQuit => {
            if super::tray::active_work(app) == (0, 0) { return (super::hooks(app).quit)(app) }
            replace_overlay(app, Overlay::ConfirmQuit);
            super::tray::restore(app)
        }
        #[cfg(windows)]
        Msg::QuitConfirmed => (super::hooks(app).quit)(app),
        Msg::ChatLineTyped(text) => chat_preferences::line_typed(app, text),
        Msg::ChatLineApply => chat_preferences::line_apply(app),
        Msg::ChatLineReset => chat_preferences::line_reset(app),
        Msg::SetPredictions(on, alternatives) => chat_preferences::set_predictions(app, on, alternatives),
        Msg::OpenUsage => {
            replace_overlay(app, Overlay::Usage);
            usage::refresh(app)
        }
        Msg::OpenConfigs(tab) => {
            replace_overlay(app, Overlay::Configs(tab));
            app.shell.windows.docs = Docs { files: scan(tab, &app.shell.workspace.cwd, omgui_util::fs::home().as_deref()), selected: 0, full: false };
            let load = match tab {
                ConfigsTab::Models => settings::models::open_configs(app),
                ConfigsTab::Agents => settings::agents::open_configs(app),
                _ => Task::none(),
            };
            app.shell.screen = None;
            load
        }
        Msg::PickDoc(index) => {
            let docs = &mut app.shell.windows.docs;
            docs.selected = index.min(docs.files.len().saturating_sub(1));
            Task::none()
        }
        Msg::ToggleDocFull => {
            app.shell.windows.docs.full = !app.shell.windows.docs.full;
            Task::none()
        }
        Msg::OpenSettings(tab) => {
            replace_overlay(app, Overlay::Settings(tab));
            let load = match tab {
                SettingsTab::Harnesses => settings::models::open_signin(app),
                SettingsTab::Updates => {
                    settings::updates::refresh(app);
                    Task::none()
                }
                SettingsTab::Peers => settings::peers::refresh(app),
                SettingsTab::Interop => settings::desktop::open_interop(app),
                SettingsTab::Appearance => chat_preferences::open_appearance(app),
                SettingsTab::General | SettingsTab::Workspace | SettingsTab::Profiles | SettingsTab::Buttons | SettingsTab::Jams => Task::none(),
            };
            app.shell.screen = None;
            load
        }
        Msg::InteropEnabled(enabled) => settings::desktop::interop_enabled(app, enabled),
        Msg::InteropHarness { harness, injection, enabled } => settings::desktop::interop_harness(app, harness, injection, enabled),
        Msg::InteropInjectAnswer { harness, confirmed } => settings::desktop::interop_inject_answer(app, harness, confirmed),
        Msg::InteropCallerMode(enabled) => settings::desktop::interop_caller_mode(app, enabled),
        Msg::InteropCallerAnswer(confirmed) => settings::desktop::interop_caller_answer(app, confirmed),
        Msg::InteropHook { harness, hook, enabled } => settings::desktop::interop_hook(app, harness, hook, enabled),
        Msg::InteropHookAnswer { hook, confirmed } => settings::desktop::interop_hook_answer(app, hook, confirmed),
        Msg::EditInteropLimit(limit, value) => settings::desktop::edit_interop_limit(app, limit, value),
        Msg::SaveInteropLimits => settings::desktop::save_interop_limits(app),
        Msg::EditJam(edit) => settings::desktop::edit_jam(app, edit),
        Msg::SaveJams => settings::desktop::save_jams(app),
        Msg::RevertJams => settings::desktop::revert_jams(app),
        Msg::CloseOverlay => {
            omgui_ui_profiles::script::close_overlay(app);
            Task::none()
        }
        Msg::Detach(tab) => {
            if app.shell.layout_locked { return Task::none() }
            detach(app, Detached::Tab(tab))
        }
        Msg::Show(tab) => app.shell.windows.find(&Detached::Tab(tab)).map_or_else(Task::none, |id| {
            // Restore a locked detached tile that was minimized by a native close request.
            window::minimize(id, false).chain(window::gain_focus(id))
        }),
        Msg::Dismiss(tab) => {
            if app.shell.layout_locked { return Task::none() }
            match app.shell.windows.find(&Detached::Tab(tab)) {
                Some(id) => {
                    let (_, closed) = forget(app, id);
                    Task::batch([closed, window::close(id)])
                }
                None => Task::none(),
            }
        }
        Msg::Remove(tab) => {
            if app.shell.layout_locked { return Task::none() }
            // The last remaining tile cannot be closed; keep its window too.
            let found = app.shell.tiles.find(&tab);
            if found.is_some_and(|(pane, _)| !app.shell.tiles.can_close(pane)) || omgui_ui_surfaces::editor::close_blocked(app, &tab) {
                return Task::none();
            }
            if let Some((pane, index)) = found {
                app.shell.tiles.close(pane, index);
            }
            app.shell.tiles.remove_hidden_tab(&tab);
            update(app, Msg::Dismiss(tab))
        }
        Msg::ReattachTab(tab) => {
            if app.shell.layout_locked { return Task::none() }
            match app.shell.windows.find(&Detached::Tab(tab)) {
                Some(id) => update(app, Msg::Reattach(id)),
                None => Task::none(),
            }
        }
        Msg::Reattach(id) => {
            if app.shell.windows.detached.iter().any(|(window, what)| *window == id && !can_reattach(app, what)) {
                return Task::none();
            }
            let (what, closed) = forget(app, id);
            let Some(what) = what else { return Task::none() };
            let task = match what {
                Detached::Tab(tab) => {
                    app.shell.tiles.reattach(&tab);
                    Task::none()
                }
                Detached::Transcript(_) => crate::shell::open_tab(app, "agents"),
            };
            Task::batch([task, closed, window::close(id)])
        }
    }
}

pub fn event(app: &mut App, id: window::Id, event: window::Event) -> Task<Message> {
    match event {
        #[cfg(windows)]
        window::Event::CloseRequested if app.shell.windows.main == Some(id) => {
            if close_to_tray(app) { super::tray::prepare(app, id) } else { (super::hooks(app).quit)(app) }
        }
        window::Event::CloseRequested => {
            if !app.shell.windows.detached.iter().any(|(window, what)| *window == id && matches!(what, Detached::Tab(_))) {
                return Task::none();
            }
            if app.shell.layout_locked { window::minimize(id, true) } else { window::close(id) }
        }
        window::Event::Closed if app.shell.windows.main == Some(id) => (super::hooks(app).quit)(app),
        window::Event::Closed => {
            app.shell.windows.scales.remove(&id);
            let (what, closed) = forget(app, id);
            let closed = match what {
                Some(Detached::Tab(tab)) if !app.shell.tiles.contains(&tab) => {
                    app.shell.tiles.reattach(&tab);
                    closed
                }
                _ => closed,
            };
            // A tab back from its own window draws at the main window's scale.
            Task::batch([closed, omgui_ui_surfaces::surfaces::rescaled(app)])
        }
        window::Event::Opened { .. } => window::scale_factor(id).map(move |factor| Message::Window(id, window::Event::Rescaled(factor))),
        window::Event::Rescaled(factor) => {
            app.shell.windows.scales.insert(id, factor);
            omgui_ui_surfaces::surfaces::rescaled(app)
        }
        window::Event::Resized(size) => {
            resized(app, id, size);
            Task::none()
        }
        window::Event::FileDropped(path) => {
            if path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("omgui-profile")) {
                screens::profiles::import_path(app, path)
            } else {
                omgui_ui_chat::chat::file_dropped(app, path)
            }
        }
        window::Event::Focused => {
            app.shell.windows.focused = Some(id);
            omgui_ui_kit::motion::refresh_system();
            Task::none()
        }
        window::Event::Unfocused => {
            if app.shell.windows.focused == Some(id) {
                app.shell.windows.focused = None;
            }
            Task::none()
        }
        _ => Task::none(),
    }
}

/// Opens an OS window for `what` at `size` without touching the tile layout's
/// window rows (`apply_layout` manages those itself).
fn spawn_at(app: &mut App, what: Detached, size: Size) -> Task<Message> {
    if let Some(id) = app.shell.windows.find(&what) {
        return window::gain_focus(id);
    }
    let (id, open) = window::open(detached_settings(app, &what, size));
    app.shell.windows.detached.push((id, what));
    let desired = desired_effects(&omgui_ui_kit::theme::tokens());
    app.shell.windows.effects.applied.insert(id, desired);
    let open: Task<Message> = open.then(move |opened| open_effects(opened, desired));
    if app.shell.windows.tray { open.chain(window::set_mode(id, window::Mode::Hidden)) } else { open }
}

// Detached tile windows intercept close requests so the layout lock can keep a
// minimized window instead of letting the native close change tile placement.
// Transcript windows keep the runtime default (close exits the window directly).
fn detached_settings(app: &App, what: &Detached, size: Size) -> window::Settings {
    let settings = settings_for(app, size);
    match what {
        Detached::Tab(_) => window::Settings { exit_on_close_request: false, ..settings },
        Detached::Transcript(_) => settings,
    }
}

pub fn detach(app: &mut App, what: Detached) -> Task<Message> {
    let size = match &what {
        Detached::Tab(tab) if tab.starts_with("surface") => Size::new(width(LayoutRole::PopupWidth), width(LayoutRole::TallHeight)),
        Detached::Tab(_) => Size::new(width(LayoutRole::DetachWidth), width(LayoutRole::DetachHeight)),
        _ => Size::new(width(LayoutRole::PopupWidth), width(LayoutRole::TallHeight)),
    };
    if app.shell.windows.find(&what).is_none() && let Detached::Tab(tab) = &what {
        app.shell.tiles.windows.push(WindowTab { tab: tab.clone(), width: size.width, height: size.height });
        app.shell.tiles.touch();
    }
    spawn_at(app, what, size)
}

fn forget(app: &mut App, id: window::Id) -> (Option<Detached>, Task<Message>) {
    let windows = &mut app.shell.windows;
    let Some(index) = windows.detached.iter().position(|(window, _)| *window == id) else { return (None, Task::none()) };
    let (_, what) = windows.detached.remove(index);
    windows.effects.applied.remove(&id);
    if let Detached::Tab(tab) = &what {
        app.shell.tiles.windows.retain(|w| w.tab != *tab);
        app.shell.tiles.touch();
    }
    let closed = match &what {
        Detached::Transcript(key) if !app.sessions().is_active(key.as_str()) && app.sessions().get(key.as_str()).is_some_and(|s| matches!(s.source, omgui_ui_session::sessions::Source::Copy { .. })) => omgui_ui_session::sessions::close(app, key.as_str(), false),
        _ => Task::none(),
    };
    (Some(what), closed)
}

fn resized(app: &mut App, id: window::Id, size: Size) {
    let Some((_, what)) = app.shell.windows.detached.iter().find(|(window, _)| *window == id) else { return };
    let Detached::Tab(tab) = what else { return };
    if let Some(win) = app.shell.tiles.windows.iter_mut().find(|w| w.tab == *tab) && ((win.width - size.width).abs() > 0.5 || (win.height - size.height).abs() > 0.5) {
        (win.width, win.height) = (size.width, size.height);
        app.shell.tiles.touch();
    }
}

pub fn detach_transcript(app: &mut App, id: SessionId) -> Task<Message> { detach(app, Detached::Transcript(id)) }
/// Replaces the tile layout with `layout` and reconciles open windows.
pub fn apply_layout(app: &mut App, layout: &Layout) -> Task<Message> {
    let old_sizes: HashMap<String, (f32, f32)> = app.shell.tiles.windows.iter()
        .map(|w| (w.tab.clone(), (w.width, w.height)))
        .collect();
    app.shell.tiles = Tiles::from_layout(layout);
    let wanted: HashMap<&str, ()> = app.shell.tiles.windows.iter()
        .map(|w| (w.tab.as_str(), ()))
        .collect();
    let mut tasks = Vec::new();
    let mut kept = Vec::with_capacity(app.shell.windows.detached.len());
    for (id, what) in std::mem::take(&mut app.shell.windows.detached) {
        match &what {
            Detached::Transcript(_) => kept.push((id, what)),
            Detached::Tab(tab) if wanted.contains_key(tab.as_str()) => kept.push((id, what)),
            Detached::Tab(_) => tasks.push(window::close(id)),
        }
    }
    app.shell.windows.detached = kept;
    let rows = app.shell.tiles.windows.clone();
    for win in &rows {
        let size = Size::new(win.width, win.height);
        if let Some(id) = app.shell.windows.find(&Detached::Tab(win.tab.clone())) {
            let moved = old_sizes.get(&win.tab).is_some_and(|&(w, h)| {
                (w - size.width).abs() > 0.5 || (h - size.height).abs() > 0.5
            });
            if moved {
                tasks.push(window::resize(id, size));
            }
        } else {
            tasks.push(spawn_at(app, Detached::Tab(win.tab.clone()), size));
        }
    }
    Task::batch(tasks)
}

fn detached_title(app: &App, what: &Detached) -> String {
    match what {
        Detached::Tab(tab) => crate::shell::tiles::title(app, tab).map(|title| title.to_owned()).unwrap_or_else(|| tab.clone()),
        Detached::Transcript(key) => {
            let session = app.sessions().get(key.as_str());
            let named = session.and_then(|s| if let omgui_ui_session::sessions::Source::Copy { title: Some(title) } = &s.source { Some(title) } else { None });
            named.cloned().or_else(|| session.and_then(|s| Some(s.summary()?.title.clone()))).unwrap_or_else(|| "Subagent transcript".to_owned())
        }
    }
}

pub fn title(app: &App, id: window::Id) -> String {
    match app.shell.windows.detached.iter().find(|(window, _)| *window == id) {
        Some((_, what)) => format!("{} — Oh My GUI", detached_title(app, what)),
        None => "Oh My GUI".to_owned(),
    }
}

pub fn view(app: &App, id: window::Id) -> Element<'_, Message> {
    let Some((_, what)) = app.shell.windows.detached.iter().find(|(window, _)| *window == id) else { return crate::shell::view(app) };
    let body = match what {
        Detached::Tab(tab) if crate::shell::tiles::title(app, tab).is_none() => {
            let on_remove = match app.shell.tiles.find(tab) {
                Some((pane, _)) if !app.shell.tiles.can_close(pane) => None,
                _ => Some(own(Msg::Remove(tab.clone()))),
            };
            crate::shell::tiles::unknown_kind(tab, on_remove, app.shell.layout_locked)
        }
        Detached::Tab(tab) => crate::shell::tiles::view_kind(app, tab),
        Detached::Transcript(key) if app.sessions().get(key.as_str()).is_some() => omgui_ui_chat::chat::view(app, Some(key)),
        Detached::Transcript(_) => container(label("This transcript is no longer open", TextRole::Body, Tone::Muted)).center(Fill).into(),
    };
    let mut header = row![tinted(Icon::ExternalLink, TextRole::Body, Tone::Muted), label(detached_title(app, what), TextRole::Body, Tone::Normal).width(Fill)];
    if can_reattach(app, what) {
        header = header.push(text_button("Reattach", ButtonKind::Ghost, Some(own(Msg::Reattach(id)))));
    }
    let header = header.spacing(sp(SpaceRole::S)).align_y(Alignment::Center);
    let header = container(header).padding([sp(SpaceRole::Xs), sp(SpaceRole::M)]).style(style::container(Surface::Side));
    let content = container(column![header, rule::horizontal(1).style(style::rule), screens::profiles::import_notice(app), container(body).width(Fill).height(Fill)]).style(style::container(Surface::Ground)).width(Fill).height(Fill);
    crate::ground::detached(app, content)
}

/// The Usage, Configs and Settings pages take this share of the main window's width and of its
/// height, as page portions against [`PAGE_MARGIN`] on each side: 34 / (34 + 2 × 3) = 85%.
const PAGE: u16 = 34;
const PAGE_MARGIN: u16 = 3;

/// A page centered in the window at a fixed share of its size. Only the page is opaque, so a
/// press on the margin reaches the scrim and closes it.
fn page_frame<'a>(content: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    let page = container(content).style(style::container(Surface::Popup)).width(Fill).height(Fill).clip(true);
    let tall = column![space().height(FillPortion(PAGE_MARGIN)), container(opaque(page)).height(FillPortion(PAGE)), space().height(FillPortion(PAGE_MARGIN))];
    row![space().width(FillPortion(PAGE_MARGIN)), tall.width(FillPortion(PAGE)), space().width(FillPortion(PAGE_MARGIN))].height(Fill).into()
}

/// The overlay layer for `overlay`, placed over the main window above its scrim.
pub fn overlay_view(app: &App, overlay: Overlay) -> Element<'_, Message> {
    match overlay {
        Overlay::Usage => page_frame(container(usage::page(app)).padding(sp(SpaceRole::L))),
        Overlay::Configs(tab) => page_frame(configs_view(app, tab)),
        Overlay::Settings(tab) => page_frame(settings_view(app, tab)),
        Overlay::ConfirmScript { run } => confirm_script_view(app, run),
        #[cfg(windows)]
        Overlay::ConfirmQuit => {
            let (turns, agents) = super::tray::active_work(app);
            let noun = if agents == 1 { "agent is" } else { "agents are" };
            let detail = if agents > 0 { format!("{agents} {noun} still running. Quit anyway?") }
                else if turns == 1 { "A session is still running. Quit anyway?".into() }
                else { format!("{turns} sessions are still running. Quit anyway?") };
            dialog_frame(omgui_ui_kit::widgets::confirm(detail, "Quit OMGUI", "Keep running",
                Some(own(Msg::QuitConfirmed)), own(Msg::CloseOverlay)))
        }
    }
}

fn confirm_script_view(app: &App, run: u64) -> Element<'_, Message> {
    let cancel = text_button("Cancel", ButtonKind::Ghost, Some(own(Msg::CloseOverlay)));
    let Some((name, actions)) = script::pending(app, run) else {
        return dialog_frame(column![
            label("This script run is no longer pending.", TextRole::Body, Tone::Muted),
            cancel,
        ].spacing(sp(SpaceRole::M)));
    };
    let listing = column(actions.iter().filter_map(|action| {
        let (kind, payload) = match action {
            script::Action::Shell(payload) => ("Shell command", payload),
            script::Action::Prompt(payload) => ("Prompt", payload),
            _ => return None,
        };
        let code = label(payload.as_str(), TextRole::Mono, Tone::Normal).wrapping(text::Wrapping::None);
        Some(column![label(kind, TextRole::Label, Tone::Muted), code].spacing(sp(SpaceRole::Xs)).into())
    })).spacing(sp(SpaceRole::M));
    let listing = scrollable(listing).height(Fill)
        .direction(Direction::Both { vertical: Default::default(), horizontal: Default::default() });
    let confirm = |trust| Some(Message::from(script::Msg::Confirm { run, trust }));
    let choices = row![
        text_button("Run once", ButtonKind::Primary, confirm(false)),
        text_button("Trust this code", ButtonKind::Secondary, confirm(true)),
        cancel,
    ].spacing(sp(SpaceRole::S)).wrap();
    dialog_frame(column![
        label("Approve imported script", TextRole::Heading, Tone::Normal),
        label(format!("{name} wants to run the following:"), TextRole::Body, Tone::Normal),
        listing,
        label("Trusting this code lets it run shell commands and send prompts without asking again, including different commands or prompts it generates in future runs.", TextRole::Label, Tone::Warn),
        choices,
    ].spacing(sp(SpaceRole::M)))
}

fn dialog_frame<'a>(content: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    let dialog = container(content).width(width(LayoutRole::PopupWidth)).height(width(LayoutRole::WindowHeight))
        .padding(sp(SpaceRole::L)).style(style::container(Surface::Popup)).clip(true);
    let top = Padding::from(sp(SpaceRole::Xl)).top(width(LayoutRole::NavWidth) / 4.0);
    container(opaque(dialog)).center_x(Fill).padding(top).into()
}

fn preferences<'a, P: Copy + PartialEq + 'a, const N: usize>(
    title: &'static str,
    pages: [(P, &'static str, Option<&'static str>); N],
    selected: P,
    open: fn(P) -> Msg,
    body: impl Fn() -> Element<'a, Message> + Clone + 'a,
) -> Element<'a, Message> {
    width_responsive(move |available| {
        if available >= width(LayoutRole::NavWidth) * 2.5 {
            return side_nav(Some(title), pages, selected, move |page| own(open(page)), body.clone());
        }
        let current = pages.iter().find(|row| row.0 == selected).map(|row| row.1);
        let picker = omgui_ui_kit::widgets::pick(pages.map(|(_, name, _)| name), current, title,
            move |name| own(open(pages.iter().find(|row| row.1 == name).expect("page option comes from this list").0)));
        let nav = row![label(title, TextRole::Heading, Tone::Normal), picker].spacing(sp(SpaceRole::M)).align_y(Alignment::Center);
        container(column![nav, rule::horizontal(1).style(style::rule), body()].spacing(sp(SpaceRole::M)))
            .padding(sp(SpaceRole::S)).width(Fill).height(Fill).into()
    })
}

fn configs_view(app: &App, tab: ConfigsTab) -> Element<'_, Message> {
    let documents = matches!(tab, ConfigsTab::Agents | ConfigsTab::Skills | ConfigsTab::Rules);
    if app.shell.windows.docs.full && documents {
        return docs_view(app, tab);
    }
    let nav = CONFIGS.map(|(tab, label, group, _)| (tab, label, group));
    preferences("Configs", nav, tab, Msg::OpenConfigs, move || {
        let content = match tab {
            ConfigsTab::Models => settings::models::view_configs(app),
            ConfigsTab::Tools => tools::view_tab(app, "tools").unwrap_or_else(|| space().into()),
            ConfigsTab::Agents => settings::agents::view_configs(app).unwrap_or_else(|| docs_view(app, tab)),
            _ => docs_view(app, tab),
        };
        let close = icon_button(Icon::X, "Close", Some(own(Msg::CloseOverlay)));
        let &(_, title, _, blurb) = CONFIGS.iter().find(|row| row.0 == tab).expect("every tab has a row");
        column![section_header(title, [close]), label(blurb, TextRole::Label, Tone::Muted), container(content).height(Fill)].spacing(sp(SpaceRole::M)).into()
    })
}

fn docs_view(app: &App, tab: ConfigsTab) -> Element<'_, Message> {
    let docs = &app.shell.windows.docs;
    let Some(file) = docs.files.get(docs.selected) else {
        return card(label(format!("Nothing yet. omp reads these from {}.", tab.places()), TextRole::Body, Tone::Muted)).width(Fill).into();
    };
    let rows = docs.files.iter().enumerate().map(|(index, file)| two_line_row(file.name.as_str(), file.scope, index == docs.selected, own(Msg::PickDoc(index))));
    let list = column(rows).spacing(sp(SpaceRole::Xs)).width(width(LayoutRole::NavWidth));
    let full = if docs.full { "Exit full screen" } else { "Full screen" };
    let toolbar = row![label(file.path.display().to_string(), TextRole::Caption, Tone::Muted).width(Fill), label(format!("{} lines", file.text.lines().count()), TextRole::Caption, Tone::Faint)]
        .push(text_button(full, ButtonKind::Ghost, Some(own(Msg::ToggleDocFull))))
        .spacing(sp(SpaceRole::M))
        .align_y(Alignment::Center);
    let content = scrollable(mono_block(file.text.as_str())).direction(Direction::Both { vertical: Default::default(), horizontal: Default::default() });
    let viewer = column![toolbar, content.height(if docs.full { Length::Fill } else { Length::Fixed(width(LayoutRole::ListWidth)) })].spacing(sp(SpaceRole::S)).width(Fill);
    if docs.full {
        return container(viewer).padding(sp(SpaceRole::Xl)).style(style::container(Surface::Ground)).width(Fill).height(Fill).into();
    }
    row![list, viewer].spacing(sp(SpaceRole::L)).into()
}

fn settings_view(app: &App, tab: SettingsTab) -> Element<'_, Message> {
    preferences("Settings", SETTINGS, tab, Msg::OpenSettings, move || {
        let content = match tab {
            SettingsTab::General => general_settings(app),
            SettingsTab::Workspace => screens::profiles::activity_pins_view(app),
            SettingsTab::Appearance => appearance_settings(app),
            SettingsTab::Profiles => screens::profiles::view(app),
            SettingsTab::Buttons => screens::buttons::view(app),
            SettingsTab::Peers => settings::peers::view_tab(app, "peers").unwrap_or_else(|| space().into()),
            SettingsTab::Harnesses => settings::models::view_signin(app),
            SettingsTab::Updates => settings::updates::view_screen(app),
            SettingsTab::Interop => settings::desktop::view_interop(app),
            SettingsTab::Jams => settings::desktop::view_jams(app),
        };
        let close = icon_button(Icon::X, "Close", Some(own(Msg::CloseOverlay)));
        let title = SETTINGS.iter().find(|row| row.0 == tab).map_or("", |row| row.1);
        column![section_header(title, [close]), container(content).height(Fill)].spacing(sp(SpaceRole::M)).into()
    })
}

fn general_settings(app: &App) -> Element<'_, Message> {
    // Leave room for a readable description next to the longest group of controls.
    scrollable(width_responsive(move |available| general_settings_rows(app, available < 520.0)))
        .direction(Direction::Vertical(Scrollbar::new().spacing(sp(SpaceRole::Xs))))
        .height(Fill).into()
}

fn setting_row<'a>(stacked: bool, description: impl Into<Element<'a, Message>>, controls: iced::widget::Row<'a, Message>, gap: SpaceRole) -> Element<'a, Message> {
    let description = description.into();
    let controls = controls.align_y(Alignment::Center);
    if stacked {
        column![description, controls.wrap()].spacing(sp(SpaceRole::Xs)).into()
    } else {
        row![description, controls].spacing(sp(gap)).align_y(Alignment::Center).into()
    }
}

fn general_settings_rows(app: &App, stacked: bool) -> Element<'_, Message> {
    let current = app.shell.appearance.theme.as_str();
    let choices = omgui_ui_kit::theme::theme_choices().into_iter().map(|(id, name)| {
        let kind = if id == current { ButtonKind::Primary } else { ButtonKind::Secondary };
        text_button(name, kind, Some(Message::Shell(omgui_ui_core::shell::Msg::SetTheme(ThemeRef(id)))))
    });
    let help = column![label("Theme", TextRole::Body, Tone::Normal), label("Follows your system unless set", TextRole::Label, Tone::Faint)].width(Fill);
    let setting = setting_row(stacked, help, row(choices).spacing(sp(SpaceRole::Xs)), SpaceRole::L);
    let appearance = setting_row(stacked, label("Appearance", TextRole::Body, Tone::Normal),
        row![text_button("Appearance…", ButtonKind::Secondary, Some(own(Msg::OpenSettings(SettingsTab::Appearance))))], SpaceRole::L);
    let profiles = setting_row(stacked, label("Profiles", TextRole::Body, Tone::Normal),
        row![text_button("Profiles…", ButtonKind::Secondary, Some(own(Msg::OpenSettings(SettingsTab::Profiles))))], SpaceRole::L);
    let predictions = chat_preferences::view_predictions(app, stacked);
    let settings = column![setting, appearance, profiles, predictions];
    #[cfg(windows)]
    let settings = settings.push({
        let keep = close_to_tray(app);
        let option = |label, value| text_button(label, if keep == value { ButtonKind::Primary } else { ButtonKind::Secondary },
            Some(own(Msg::SetCloseToTray(value))));
        let controls = row![option("Keep running in the tray", true), option("Quit OMGUI", false)].spacing(sp(SpaceRole::S));
        setting_row(stacked, label("When I close the window", TextRole::Body, Tone::Normal).width(Fill), controls, SpaceRole::S)
    });
    settings.push(rule::horizontal(1).style(style::rule)).spacing(sp(SpaceRole::M)).into()
}

/// Composes profile appearance with the chat transcript preferences for both hosts.
pub fn appearance_settings(app: &App) -> Element<'_, Message> {
    screens::appearance::view(app, chat_preferences::view_section(app))
}

#[cfg(windows)]
fn close_to_tray(app: &App) -> bool {
    app.services.config.load().ok().and_then(|config| config.close_to_tray).unwrap_or(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    mod effect_state {
        use super::*;
        use omgui_ui_kit::theme::{Paint, TokenSet, Variant, builtin_tokens};
        use omgui_ui_kit::theme::{Backdrop, ChromePaint};
        use iced::Color;

        fn dark() -> TokenSet { (*builtin_tokens(Variant::Dark)).clone() }

        #[test]
        fn a_theme_without_window_keys_wants_the_system_defaults() {
            assert_eq!(desired_effects(&dark()), AppliedEffects::default());
            assert_eq!(desired_effects(&(*builtin_tokens(Variant::Light)).clone()), AppliedEffects::default());
        }

        #[test]
        fn chrome_colours_become_colorrefs_and_opt_dark_themes_into_the_caption_toggle() {
            let mut tokens = dark();
            tokens.window.caption_bg = ChromePaint::Paint(Paint::Literal(Color::from_rgb8(0x10, 0x20, 0x30))); // lint:allow
            let wanted = desired_effects(&tokens);
            assert_eq!(wanted.caption_bg, Some(0x0030_2010));
            assert_eq!((wanted.caption_fg, wanted.border), (None, None));
            assert!(wanted.dark_mode);
            tokens.window.caption_bg = ChromePaint::System;
            assert!(!desired_effects(&tokens).dark_mode, "dark mode follows an opted-in theme only");
        }

        #[test]
        fn opacity_maps_to_a_byte_and_plain_windows_ignore_it() {
            assert_eq!((opacity_alpha(1.0), opacity_alpha(0.85), opacity_alpha(0.4)), (255, 217, 102));
            let mut tokens = dark();
            tokens.window.opacity = 0.85;
            assert!((desired_effects(&tokens).opacity - 0.85).abs() < 1e-6);
            tokens.window.plain = true;
            assert_eq!(desired_effects(&tokens).opacity, 1.0);
        }

        #[test]
        fn pending_reports_each_window_once_until_the_state_changes() {
            let mut effects = Effects::default();
            let (a, b) = (window::Id::unique(), window::Id::unique());
            let base = AppliedEffects::default();
            let faded = AppliedEffects { opacity: 0.85, ..base };
            assert!(effects.pending([a, b], base).len() == 2, "an unseen window is applied");
            assert!(effects.pending([a, b], base).is_empty(), "same state is a no-op");
            assert_eq!(effects.pending([a, b], faded), vec![a, b]);
            assert!(effects.pending([a, b], faded).is_empty());
            let c = window::Id::unique();
            assert_eq!(effects.pending([a, b, c], faded), vec![c], "only the new window is applied");
            assert_eq!(effects.pending([a], base), vec![a], "reverting to defaults applies again");
        }

        #[test]
        fn a_requested_backdrop_gets_one_notice_and_stays_opaque() {
            let mut tokens = dark();
            tokens.window.backdrop = Backdrop::Mica;
            assert!(unsupported_notice(&tokens, true).is_some_and(|n| n.contains("renderer")));
            assert_eq!(desired_effects(&tokens).backdrop, Backdrop::None);
            assert!(unsupported_notice(&tokens, false).is_some_and(|n| n.contains("platform")));
            tokens.window.backdrop = Backdrop::None;
            assert!(unsupported_notice(&tokens, true).is_none());
            tokens.window.opacity = 0.9;
            assert!(unsupported_notice(&tokens, true).is_none(), "opacity works on Windows");
            assert!(unsupported_notice(&tokens, false).is_some());
        }
    }
}
