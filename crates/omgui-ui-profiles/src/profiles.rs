use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, Instant};

use iced::Task;
use omgui_settings::app::{Appearance, Button, Config, Profile, ProfileStamp, ProfileStore, valid_slug};

use omgui_ui_core::app::{App, Message};
use omgui_ui_core::shell::sync_config;
use omgui_ui_core::shell::keymap::Platform;
use crate::script;
use omgui_ui_core::commands;

#[doc(hidden)]
pub mod assets;

#[doc(hidden)]
pub const DEBOUNCE: Duration = Duration::from_millis(500);

pub struct State {
    pub slug: String,
    pub store: ProfileStore,
    pub profile: Profile,
    pub rows: Vec<(String, String)>,
    pub discard_target: Option<String>,
    pub dirty: Option<Instant>,
    pub broken: bool,
    pub programs: BTreeMap<String, Result<script::Program, String>>,
    stamp: Option<ProfileStamp>,
    layout_revision: u64,
    configured_slug: String,
    requested_slug: Option<String>,
    assets: assets::State,
}

/// Reaches this feature's state in [`App`](omgui_ui_core::app::App).
pub trait StateAccess {
    fn profiles(&self) -> &State;
    fn profiles_mut(&mut self) -> &mut State;
}

impl StateAccess for omgui_ui_core::app::App {
    fn profiles(&self) -> &State { self.state() }
    fn profiles_mut(&mut self) -> &mut State { self.state_mut() }
}


impl State {
    pub fn load(data: &Path, saved: &Config, new_install: bool) -> (Self, Option<String>) {
        let root = data.join("profiles");
        let store = ProfileStore::new(root.clone());
        let default = store.dir("default");
        let seed_error = (|| {
            if std::fs::symlink_metadata(&default).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) {
                let chat_first = new_install
                    && std::fs::symlink_metadata(&root).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound);
                std::fs::create_dir_all(root).map_err(|e| e.to_string())?;
                match std::fs::create_dir(&default) {
                    Ok(()) => store.save("default", &Profile::new(
                        saved.legacy_theme.clone().unwrap_or_default(),
                        chat_first,
                    )).map_err(|e| e.to_string()),
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
                    Err(e) => Err(e.to_string()),
                }
            } else {
                Ok(())
            }
        })().err().map(|e| format!("Can't seed {}: {e}", store.path("default").display()));
        let slug = saved.profile.clone();
        let stamp = store.profile_stamp(&slug);
        let (profile, warnings, load_error) = match read(&store, &slug) {
            Ok((profile, warnings)) => (profile, warnings, None),
            Err(error) => (Profile::default(), Vec::new(), Some(error)),
        };
        let state = Self {
            configured_slug: slug.clone(),
            slug,
            store,
            profile,
            rows: Vec::new(),
            discard_target: None,
            dirty: None,
            broken: load_error.is_some(),
            programs: BTreeMap::new(),
            stamp,
            layout_revision: 0,
            requested_slug: None,
            assets: assets::State::default(),
        };
        let notices: Vec<_> = seed_error.into_iter().chain(load_error).chain(warnings).collect();
        (state, (!notices.is_empty()).then(|| notices.join("; ")))
    }
}

fn read(store: &ProfileStore, slug: &str) -> Result<(Profile, Vec<String>), String> {
    if !valid_slug(slug) {
        return Err(format!("Invalid profile slug {slug:?}"));
    }
    store.load_with_warnings(slug).map_err(|error| format!("Can't load {}: {error}", store.path(slug).display()))
}

pub fn refresh_rows(app: &mut App) {
    let state = app.profiles_mut();
    state.rows = state.store.list();
    match state.rows.binary_search_by(|(slug, _)| slug.cmp(&state.slug)) {
        Ok(i) => state.rows[i].1.clone_from(&state.profile.name),
        Err(i) if valid_slug(&state.slug) => state.rows.insert(i, (state.slug.clone(), state.profile.name.clone())),
        Err(_) => {}
    }
}

pub fn boot(app: &mut App) -> Task<Message> {
    let profile = std::mem::take(&mut app.profiles_mut().profile);
    apply(app, profile, Vec::new())
}

pub fn apply(app: &mut App, profile: Profile, structural: Vec<String>) -> Task<Message> {
    let mut profile = profile;
    let mut notices = structural;
    notices.extend(profile.validate_controls());
    if profile.buttons != app.profiles().profile.buttons || profile.bars != app.profiles().profile.bars {
        *crate::screens::buttons::StateAccess::buttons_mut(app) = Default::default();
    }
    app.shell.appearance.clone_from(&profile.appearance);
    *crate::screens::appearance::StateAccess::appearance_mut(app) = Default::default();
    app.shell.screen = None;
    let layout = omgui_ui_core::shell::apply_layout(app, &profile.layout);
    let duplicates = app.shell.tiles.take_duplicates();
    if !duplicates.is_empty() { notices.push(format!("Duplicate tiles removed: {}", duplicates.join(", "))); }
    app.profiles_mut().layout_revision = app.shell.tiles.layout_revision();
    app.profiles_mut().dirty = None;
    app.profiles_mut().discard_target = None;
    let (keymap, key_errors) = commands::keymap(commands::table(app), Platform::current(), &profile.buttons);
    app.shell.keymap = keymap;
    notices.extend(key_errors);
    app.profiles_mut().profile = profile;
    script::program_replaced(app, None);
    refresh_rows(app);
    let state = &app.profiles();
    let fonts = assets::refresh(app, state.store.stamps(&state.slug), true, &mut notices);
    // After `assets::refresh` starts its font loads, so the profile's own fonts aren't reported missing.
    notices.extend(theme_errors(app));
    notify(app, &mut notices);
    Task::batch([layout, fonts])
}

fn theme_errors(app: &mut App) -> Vec<String> {
    app.shell.refresh_theme().into_iter().map(|error| format!("Theme: {error}")).collect()
}

fn notify(app: &mut App, notices: &mut Vec<String>) {
    if !notices.is_empty() { app.notify(notices.join("; ")) }
}

pub fn fonts_loaded(app: &mut App, warning: Option<String>) -> Task<Message> {
    omgui_ui_kit::fonts::end_load();
    omgui_ui_kit::fonts::rescan();
    // Parse errors were already reported when the appearance changed.
    app.shell.refresh_theme();
    if let Some(warning) = warning {
        let combined = match app.shell.notice.take() {
            Some(previous) => format!("{previous}; {warning}"),
            None => warning,
        };
        app.notify(combined);
    }
    Task::none()
}

pub fn observe_layout(app: &mut App) {
    let revision = app.shell.tiles.layout_revision();
    if app.profiles().layout_revision != revision {
        app.profiles_mut().layout_revision = revision;
        mark_dirty(app);
    }
}

/// Edits the profile's appearance, refreshes the theme and marks the profile dirty.
pub fn edit_appearance(app: &mut App, change: impl FnOnce(&mut Appearance)) {
    let previous = app.shell.appearance.theme.clone();
    change(&mut app.shell.appearance);
    if app.shell.appearance.theme != previous { crate::screens::appearance::StateAccess::appearance_mut(app).clear_drafts(); }
    let errors = app.shell.refresh_theme();
    if !errors.is_empty() { app.notify(omgui_ui_core::shell::theme_notices(errors)); }
    mark_dirty(app);
}

pub fn mark_dirty(app: &mut App) {
    app.profiles_mut().dirty = Some(Instant::now());
}

fn sync_keymap(app: &mut App) {
    let (keymap, mut notices) = commands::keymap(commands::table(app), Platform::current(), &app.profiles().profile.buttons);
    app.shell.keymap = keymap;
    mark_dirty(app);
    notify(app, &mut notices);
}

/// Adds or replaces a button (`previous` is the id being renamed). Validates before mutating, then recompiles
/// this button, rebuilds the keymap and marks the profile dirty; replacing an existing program drops its approval.
pub fn edit_button(app: &mut App, previous: Option<&str>, button: Button, bars: &[String]) -> Result<(), String> {
    button.validate()?;
    let index = match previous {
        Some(prev) => app.profiles().profile.buttons.iter().position(|existing| existing.id == prev)
            .ok_or_else(|| format!("Button `{prev}` does not exist"))?,
        None => app.profiles().profile.buttons.len(),
    };
    if app.profiles().profile.buttons.iter().enumerate().any(|(i, existing)| i != index && existing.id == button.id) {
        return Err(format!("duplicate button id `{}`", button.id));
    }
    for bar in bars {
        if !app.profiles().profile.bars.iter().any(|existing| &existing.id == bar) {
            return Err(format!("no such bar `{bar}`"));
        }
    }
    if let Some(prev) = previous { script::program_replaced(app, Some(prev)); }
    let state = app.profiles_mut();
    let dir = state.store.dir(&state.slug);
    if let Some(prev) = previous {
        for bar in &mut state.profile.bars {
            for slot in &mut bar.buttons {
                if slot == prev { *slot = button.id.clone(); }
            }
            if prev != button.id.as_str() {
                let mut seen = false;
                bar.buttons.retain(|id| {
                    if id == &button.id && seen { return false; }
                    if id == &button.id { seen = true; }
                    true
                });
            }
        }
        state.profile.buttons[index] = button.clone();
    } else {
        state.profile.buttons.push(button.clone());
    }
    for bar in &mut state.profile.bars {
        if bars.iter().any(|id| id == &bar.id) {
            if !bar.buttons.contains(&button.id) { bar.buttons.push(button.id.clone()); }
        } else {
            bar.buttons.retain(|id| id != &button.id);
        }
    }
    if let Some(prev) = previous {
        if prev != button.id { state.programs.remove(prev); }
    }
    state.programs.insert(button.id.clone(), script::compile(&button, &dir));
    sync_keymap(app);
    Ok(())
}

/// Removes a button from the profile, bars, compiled programs and keymap; a missing id is a no-op and any
/// pending trust approval for it is dropped.
pub fn remove_button(app: &mut App, id: &str) {
    if app.profiles().profile.buttons.iter().all(|button| button.id != id) { return }
    script::program_replaced(app, Some(id));
    let state = app.profiles_mut();
    state.profile.buttons.retain(|button| button.id != id);
    for bar in &mut state.profile.bars {
        bar.buttons.retain(|button| button != id);
    }
    state.programs.remove(id);
    sync_keymap(app);
}
pub fn rename_active(app: &mut App, name: &str) {
    if app.profiles().profile.name == name { return }
    app.profiles_mut().profile.name = name.to_owned();
    refresh_rows(app);
    mark_dirty(app);
}

pub fn snapshot(app: &App) -> Profile {
    let profile = &app.profiles().profile;
    Profile {
        version: profile.version,
        name: profile.name.clone(),
        origin: profile.origin.clone(),
        chat_first: profile.chat_first,
        transcript_style: profile.transcript_style,
        composer_style: profile.composer_style,
        sidebar_style: profile.sidebar_style,
        show_usage_summary: profile.show_usage_summary,
        show_single_tab: profile.show_single_tab,
        activity_bar: profile.activity_bar,
        activity_labels: profile.activity_labels,
        compact_sessions: profile.compact_sessions,
        activity_pins: profile.activity_pins.clone(),
        appearance: app.shell.appearance.clone(),
        layout: app.shell.tiles.to_layout(omgui_ui_core::shell::tiles::is_editor_tab),
        bars: profile.bars.clone(),
        buttons: profile.buttons.clone(),
        tiles: profile.tiles.clone(),
    }
}

// Only the tick consumes config switches; unrelated edits must not retry a failed one.
pub fn configured(app: &mut App, slug: &str) {
    let state = app.profiles_mut();
    if state.configured_slug == slug { return }
    state.configured_slug = slug.to_owned();
    state.requested_slug = (state.slug != slug).then(|| slug.to_owned());
}

pub fn check(app: &mut App) -> Task<Message> {
    observe_layout(app);
    sync_config(app);
    if let Some(slug) = app.profiles_mut().requested_slug.take() { return switch(app, &slug, false); }
    let state = &app.profiles();
    let due = state.dirty.is_some_and(|at| at.elapsed() >= DEBOUNCE);
    let mut flushed = None;
    if due && !state.broken {
        match flush(app) {
            Ok(Some(update)) => return accept(app, update),
            result => flushed = Some(result),
        }
    }
    let mut stamps = app.profiles().store.stamps(&app.profiles().slug);
    let result = match flushed {
        Some(result) => result,
        None => external(app, stamps.profile.take()),
    };
    match result {
        Ok(Some(update)) => accept(app, update),
        result => {
            let mut notices: Vec<_> = result.err().into_iter().collect();
            let task = assets::refresh(app, stamps, false, &mut notices);
            notify(app, &mut notices);
            task
        }
    }
}

struct External {
    profile: Profile,
    recovered: Option<String>,
    warnings: Vec<String>,
}

type Reconcile = Result<Option<External>, String>;

fn external(app: &mut App, stamp: Option<ProfileStamp>) -> Reconcile {
    let state = &app.profiles();
    if stamp == state.stamp { return Ok(None) }
    let (profile, warnings) = match read(&state.store, &state.slug) {
        Ok(profile) => profile,
        Err(error) => {
            app.profiles_mut().stamp = stamp;
            app.profiles_mut().broken = true;
            return Err(error);
        }
    };
    let recovered = if state.dirty.is_some() {
        let copy = state.store.recover(&state.slug, &snapshot(app)).map_err(|error| format!("Can't recover unsaved profile edits: {error}"))?;
        Some(format!("Profile changed on disk. Unsaved edits were recovered to {}", copy.display()))
    } else {
        None
    };
    app.profiles_mut().stamp = stamp;
    app.profiles_mut().broken = false;
    Ok(Some(External { profile, recovered, warnings }))
}

fn accept(app: &mut App, update: External) -> Task<Message> {
    apply_recovered(app, update.profile, update.warnings, update.recovered)
}
fn prepend_notice(app: &mut App, prefix: String) {
    let notice = match app.shell.notice.take() {
        Some(notice) => format!("{prefix}; {notice}"),
        None => prefix,
    };
    app.notify(notice);
}

fn apply_recovered(app: &mut App, profile: Profile, warnings: Vec<String>, recovered: Option<String>) -> Task<Message> {
    if recovered.is_some() { app.shell.notice = None; }
    let task = apply(app, profile, warnings);
    if let Some(notice) = recovered { prepend_notice(app, notice) }
    task
}

fn flush(app: &mut App) -> Reconcile {
    observe_layout(app);
    let state = &app.profiles();
    if state.dirty.is_none() { return Ok(None) }
    let profile = snapshot(app);
    let stamp = state.store.profile_stamp(&state.slug);
    if let Some(update) = external(app, stamp)? { return Ok(Some(update)) }
    let state = app.profiles_mut();
    if state.broken {
        return Err(format!("{} is broken. Repair it, save as a new profile, or discard your edits to switch", state.store.path(&state.slug).display()));
    }
    state.store.save(&state.slug, &profile).map_err(|error| format!("Can't save profile: {error}"))?;
    let stamp = state.store.profile_stamp(&state.slug);
    // Do not acknowledge a different write that landed after ours.
    if stamp.is_some() && state.store.load(&state.slug).is_ok_and(|saved| saved == profile) {
        state.stamp = stamp;
    }
    state.dirty = None;
    state.discard_target = None;
    Ok(None)
}

pub fn switch(app: &mut App, slug: &str, discard: bool) -> Task<Message> {
    if slug == app.profiles().slug { return Task::none() }
    app.profiles_mut().discard_target = None;
    let stamp = app.profiles().store.profile_stamp(slug);
    let (incoming, warnings) = match read(&app.profiles().store, slug) {
        Ok(profile) => profile,
        Err(error) => {
            app.notify(error);
            return Task::none();
        }
    };
    let displaced = if discard {
        None
    } else {
        match flush(app) {
            Ok(update) => update,
            Err(error) => {
                app.notify(error);
                app.profiles_mut().discard_target = Some(slug.to_owned());
                return Task::none();
            }
        }
    };
    if app.edit_config("active profile", |config| config.profile = slug.to_owned()).is_none() {
        let failure = app.shell.notice.take();
        let task = displaced.map_or_else(Task::none, |update| accept(app, update));
        if let Some(failure) = failure { prepend_notice(app, failure) }
        return task;
    }
    let state = app.profiles_mut();
    state.slug = slug.to_owned();
    state.configured_slug.clone_from(&state.slug);
    state.requested_slug = None;
    state.broken = false;
    state.stamp = stamp;
    *crate::screens::buttons::StateAccess::buttons_mut(app) = Default::default();
    script::context_changed(app);
    let recovered = displaced.and_then(|update| update.recovered);
    apply_recovered(app, incoming, warnings, recovered)
}
