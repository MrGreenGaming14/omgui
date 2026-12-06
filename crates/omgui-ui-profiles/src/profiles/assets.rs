use crate::profiles::StateAccess as _;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use iced::Task;
use omgui_settings::app::{ProfileStamps, Stamp};

use omgui_ui_core::app::{App, Message};
use crate::script;
use omgui_ui_core::shell;

#[derive(Default)]
pub(super) struct State {
    scripts: BTreeMap<PathBuf, Stamp>,
    fonts: BTreeMap<String, BTreeMap<PathBuf, Stamp>>,
}

pub(super) fn refresh(app: &mut App, stamps: ProfileStamps, all_buttons: bool, notices: &mut Vec<String>) -> Task<Message> {
    let mut replaced = Vec::new();
    let mut tiles = Vec::new();
    {
        let state = app.profiles_mut();
        if all_buttons { state.programs.clear(); }
        if all_buttons || stamps.scripts != state.assets.scripts {
            let dir = state.store.dir(&state.slug);
            for (index, button) in state.profile.buttons.iter().enumerate() {
                if !all_buttons && !button.file.as_ref().is_some_and(|file| {
                    script_stamp(&stamps.scripts, file) != script_stamp(&state.assets.scripts, file)
                }) { continue; }
                if state.profile.buttons[..index].iter().any(|first| first.id == button.id) { continue; }
                let program = script::compile(button, &dir);
                if let Err(error) = &program { notices.push(format!("Button `{}`: {error}", button.label)); }
                state.programs.insert(button.id.clone(), program);
                if !all_buttons { replaced.push(button.id.clone()); }
            }
        }
        if !all_buttons {
            tiles = state.profile.tiles.iter()
                .filter(|def| script_stamp(&stamps.scripts, &def.file) != script_stamp(&state.assets.scripts, &def.file))
                .map(|def| def.id.clone()).collect();
        }
        state.assets.scripts = stamps.scripts;
    }
    // A replaced script file invalidates any pending trust approval for its button.
    for id in replaced { script::program_replaced(app, Some(id.as_str())); }
    if all_buttons || !tiles.is_empty() { crate::tiles::recompile(app, all_buttons, &tiles, notices); }
    let state = app.profiles_mut();
    let previous = state.assets.fonts.get(&state.slug);
    let dir = state.store.dir(&state.slug).join("fonts");
    let mut loads = Vec::new();
    for (file, stamp) in &stamps.fonts {
        if !is_font(file) || previous.and_then(|old| old.get(file)) == Some(stamp) { continue }
        let path = dir.join(file);
        match std::fs::read(&path) {
            Ok(bytes) => loads.push(iced::font::load(bytes).map(move |result| {
                result.err().map(|error| format!("Can't load font {}: {error:?}", path.display()))
            })),
            Err(error) => notices.push(format!("Can't read font {}: {error}", path.display())),
        }
    }
    let removed = previous.is_some_and(|old| old.keys().any(|path| is_font(path) && !stamps.fonts.contains_key(path)));
    *state.assets.fonts.entry(state.slug.clone()).or_default() = stamps.fonts;
    // The font registry is additive: removals need no load, just a theme refresh.
    if loads.is_empty() {
        return if removed {
            // `fonts_loaded` ends a load batch, so this refresh counts as one.
            omgui_ui_kit::fonts::begin_load();
            Task::done(Message::Shell(shell::Msg::ProfileFontsLoaded(None)))
        } else {
            Task::none()
        };
    }
    omgui_ui_kit::fonts::begin_load();
    Task::batch(loads).collect().map(|results| {
        let errors: Vec<_> = results.into_iter().flatten().collect();
        Message::Shell(shell::Msg::ProfileFontsLoaded((!errors.is_empty()).then(|| errors.join("; "))))
    })
}

/// Look up a script stamp by relative path; on Windows, fall back to a case-insensitive match.
#[doc(hidden)]
pub fn script_stamp<'a>(scripts: &'a BTreeMap<PathBuf, Stamp>, file: &Path) -> Option<&'a Stamp> {
    if let Some(stamp) = scripts.get(file) {
        return Some(stamp);
    }
    #[cfg(windows)]
    {
        let needle = file.to_string_lossy();
        scripts.iter()
            .find(|(path, _)| path.to_string_lossy().eq_ignore_ascii_case(&needle))
            .map(|(_, stamp)| stamp)
    }
    #[cfg(not(windows))]
    None
}

fn is_font(path: &Path) -> bool {
    matches!(path.extension().and_then(|ext| ext.to_str()).map(str::to_ascii_lowercase).as_deref(), Some("ttf" | "otf" | "ttc"))
}
