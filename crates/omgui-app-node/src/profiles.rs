//! Profile and custom button management backed by `omgui_settings::app`.
use std::path::{Path, PathBuf};
use std::sync::Arc;

use napi::{Error, Result, Status};
use napi_derive::napi;
use omgui_app::Application;
use omgui_button_script::{Action, Context as ScriptContext, is_nested_button};
use omgui_core::schema::native_attr;
use omgui_core::{ElementKind, Op, Value, attr};
use omgui_projects::FileSettingsStore;
use omgui_settings::app::{
    Axis, Bar, Button, Config, ConfigStore, HiddenStack, Layout, Origin, Place, Profile, ProfileStore, Tile, WindowTab,
    valid_control_id, valid_slug,
};
use omgui_util::error::Errc;
use serde::{Deserialize, Serialize};

use crate::{operation_error, preferences, runtime::Lease};

mod plans;
pub(crate) use plans::ButtonPlans;
use plans::{Plan, PlanSpec, Workspace};

const MAX_INPUT_BYTES: usize = 256 * 1024;
const MAX_PLAN_ID: usize = 32;
const MAX_CONTEXT_PATH_BYTES: usize = 4096;
const MAX_COMMAND_BYTES: usize = 64 * 1024;
const MAX_ACTION_TEXT_BYTES: usize = 16 * 1024;
const MAX_SET_KEY_BYTES: usize = 512;
const MAX_PLAN_BYTES: usize = 256 * 1024;
const MAX_CONTROL_ID: usize = 128;
const MAX_NAME_BYTES: usize = 256;
const MAX_TOOLTIP_BYTES: usize = 512;
const MAX_STEPS: usize = 64;
const MAX_STEP_BYTES: usize = 4096;
const MAX_SCRIPT_BYTES: usize = 64 * 1024;
const MAX_LAYOUT_DEPTH: usize = 64;
const MAX_LAYOUT_TILES: usize = 64;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ProfilesSnapshot {
    active_slug: String,
    profiles: Vec<ProfileRow>,
    active: Option<ActiveProfileView>,
    active_error: Option<String>,
    notices: Vec<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ProfileRow {
    slug: String,
    name: String,
    is_active: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ActiveProfileView {
    slug: String,
    name: String,
    origin: Origin,
    layout: LayoutDto,
    bars: Vec<Bar>,
    buttons: Vec<ButtonDto>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct HiddenStackDto {
    tabs: Vec<String>,
    #[serde(default)]
    active: usize,
    beside: String,
    #[serde(default)]
    beside_end: Option<String>,
    axis: Axis,
    after: bool,
    ratio: f32,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WindowTabDto {
    tab: String,
    width: f32,
    height: f32,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct LayoutDto {
    main: Tile,
    #[serde(default)]
    hidden: Vec<HiddenStackDto>,
    #[serde(default)]
    windows: Vec<WindowTabDto>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ButtonDto {
    id: String,
    label: String,
    icon: Option<String>,
    tooltip: Option<String>,
    keys: Option<String>,
    icon_only: bool,
    steps: Vec<String>,
    script: Option<String>,
    file: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CreateProfileInput {
    name: String,
    source_slug: String,
    chat_first_preview: bool,
    #[serde(default)]
    layout: Option<LayoutDto>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SaveButtonInput {
    previous_id: Option<String>,
    button: ButtonDto,
    bars: Vec<String>,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
enum BarEditInput {
    Add { id: String, place: Place },
    Move { id: String, place: Place },
    Remove { id: String },
}

/// The host's complete view of one prepared run: the opaque plan id, the
/// profile's origin, every action in order, and the shell working directory.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PreparedButton {
    id: String,
    origin: Origin,
    actions: Vec<Action>,
    shell_cwd: Option<String>,
}

fn invalid_arg(message: impl Into<String>) -> Error {
    Error::new(Status::InvalidArg, message.into())
}

fn check_slug(slug: &str) -> Result<()> {
    if slug.len() <= MAX_CONTROL_ID && valid_slug(slug) {
        Ok(())
    } else {
        Err(invalid_arg("Invalid profile slug"))
    }
}

fn check_control_id(id: &str, kind: &str) -> Result<()> {
    if id.len() <= MAX_CONTROL_ID && valid_control_id(id) {
        Ok(())
    } else {
        Err(invalid_arg(format!("Invalid {kind} ID: use lowercase letters, digits, and hyphens")))
    }
}

fn check_text<'a>(value: &'a str, max_bytes: usize, label: &str, allow_newlines: bool) -> Result<&'a str> {
    if value.len() > max_bytes
        || value.contains('\0')
        || value.chars().any(|ch| ch.is_control() && (!allow_newlines || !matches!(ch, '\n' | '\r' | '\t')))
    {
        return Err(invalid_arg(format!("{label} is invalid or exceeds {max_bytes} bytes")));
    }
    Ok(value)
}

fn check_name(name: &str) -> Result<&str> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err(invalid_arg("Enter a non-empty name"));
    }
    check_text(trimmed, MAX_NAME_BYTES, "Name", false)
}

fn decode_json<T: serde::de::DeserializeOwned>(json: &str, what: &str) -> Result<T> {
    if json.len() > MAX_INPUT_BYTES {
        return Err(invalid_arg(format!("{what} exceeds maximum size")));
    }
    serde_json::from_str(json).map_err(|e| invalid_arg(format!("Invalid {what}: {e}")))
}

fn encode_json<T: Serialize>(value: &T, what: &str) -> Result<String> {
    serde_json::to_string(value).map_err(|e| operation_error(what, e))
}

fn slash_display(path: &Path) -> String {
    path.components()
        .map(|component| component.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

impl From<&Button> for ButtonDto {
    fn from(button: &Button) -> Self {
        Self {
            id: button.id.clone(),
            label: button.label.clone(),
            icon: button.icon.clone(),
            tooltip: button.tooltip.clone(),
            keys: button.keys.clone(),
            icon_only: button.icon_only,
            steps: button.steps.clone(),
            script: button.script.clone(),
            file: button.file.as_deref().map(slash_display),
        }
    }
}

impl From<&Layout> for LayoutDto {
    fn from(layout: &Layout) -> Self {
        Self {
            main: layout.main.clone(),
            hidden: layout
                .hidden
                .iter()
                .map(|stack| HiddenStackDto {
                    tabs: stack.tabs.clone(),
                    active: stack.active,
                    beside: stack.beside.clone(),
                    beside_end: stack.beside_end.clone(),
                    axis: stack.axis,
                    after: stack.after,
                    ratio: stack.ratio,
                })
                .collect(),
            windows: layout
                .windows
                .iter()
                .map(|win| WindowTabDto {
                    tab: win.tab.clone(),
                    width: win.width,
                    height: win.height,
                })
                .collect(),
        }
    }
}

fn validate_tile(tile: &Tile, depth: usize, count: &mut usize) -> Result<()> {
    if depth >= MAX_LAYOUT_DEPTH {
        return Err(invalid_arg("Layout is too deeply nested"));
    }
    match tile {
        Tile::Split { ratio, a, b, .. } => {
            if !ratio.is_finite() || !(0.05..=0.95).contains(ratio) {
                return Err(invalid_arg("Invalid layout split ratio"));
            }
            validate_tile(a, depth + 1, count)?;
            validate_tile(b, depth + 1, count)
        }
        Tile::Stack { tabs, active } => {
            if tabs.is_empty() || *active >= tabs.len() {
                return Err(invalid_arg("Invalid layout pane"));
            }
            *count += tabs.len();
            if *count > MAX_LAYOUT_TILES {
                return Err(invalid_arg("Layout has too many tiles"));
            }
            for tab in tabs {
                if tab.trim().is_empty() {
                    return Err(invalid_arg("Invalid layout tab ID"));
                }
                check_text(tab, MAX_NAME_BYTES, "Layout tab ID", false)?;
            }
            Ok(())
        }
    }
}

fn convert_layout(dto: LayoutDto) -> Result<Layout> {
    let mut count = 0usize;
    validate_tile(&dto.main, 0, &mut count)?;
    if dto.hidden.len() > MAX_LAYOUT_TILES || dto.windows.len() > MAX_LAYOUT_TILES {
        return Err(invalid_arg("Layout has too many hidden or detached tiles"));
    }
    let mut hidden = Vec::with_capacity(dto.hidden.len());
    for stack in dto.hidden {
        if stack.tabs.is_empty() || stack.active >= stack.tabs.len() {
            return Err(invalid_arg("Invalid hidden layout stack"));
        }
        count += stack.tabs.len();
        if count > MAX_LAYOUT_TILES {
            return Err(invalid_arg("Layout has too many tiles"));
        }
        for tab in &stack.tabs {
            check_text(tab, MAX_NAME_BYTES, "Layout tab ID", false)?;
        }
        check_text(&stack.beside, MAX_NAME_BYTES, "Hidden anchor tab ID", false)?;
        if let Some(end) = &stack.beside_end {
            check_text(end, MAX_NAME_BYTES, "Hidden anchor end tab ID", false)?;
        }
        if !stack.ratio.is_finite() || !(0.05..=0.95).contains(&stack.ratio) {
            return Err(invalid_arg("Invalid hidden layout ratio"));
        }
        hidden.push(HiddenStack {
            tabs: stack.tabs,
            active: stack.active,
            beside: stack.beside,
            beside_end: stack.beside_end,
            axis: stack.axis,
            after: stack.after,
            ratio: stack.ratio,
        });
    }
    let mut windows = Vec::with_capacity(dto.windows.len());
    for win in dto.windows {
        check_text(&win.tab, MAX_NAME_BYTES, "Window tab ID", false)?;
        if !win.width.is_finite() || !win.height.is_finite() || win.width <= 0.0 || win.height <= 0.0 {
            return Err(invalid_arg("Invalid window dimensions"));
        }
        windows.push(WindowTab { tab: win.tab, width: win.width, height: win.height });
    }
    Ok(Layout { main: dto.main, hidden, windows })
}

fn load_config(data_dir: &Path) -> Result<Config> {
    ConfigStore::in_dir(data_dir).load().map_err(|e| operation_error("Read app config", e))
}

fn default_seed(data_dir: &Path, config: &Config) -> Profile {
    let fresh = !data_dir.join("profiles").exists();
    Profile::new(config.legacy_theme.clone().unwrap_or_default(), fresh)
}

fn load_profile_or_seed(store: &ProfileStore, data_dir: &Path, config: &Config, slug: &str) -> Result<(Profile, Vec<String>, bool)> {
    check_slug(slug)?;
    match store.load_with_warnings(slug) {
        Ok((profile, warnings)) => Ok((profile, warnings, true)),
        Err(err) if err.code == Errc::NotFound && slug == "default" => Ok((default_seed(data_dir, config), Vec::new(), false)),
        Err(err) => Err(operation_error("Load profile", err)),
    }
}

fn ensure_profile_for_edit(store: &ProfileStore, data_dir: &Path, config: &Config, slug: &str) -> Result<(Profile, Vec<String>)> {
    let (profile, warnings, exists) = load_profile_or_seed(store, data_dir, config, slug)?;
    if !exists {
        store.save(slug, &profile).map_err(|e| operation_error("Seed default profile", e))?;
    }
    Ok((profile, warnings))
}

fn snapshot_locked(data_dir: &Path) -> Result<ProfilesSnapshot> {
    let config = load_config(data_dir)?;
    let active_slug = config.profile.clone();
    check_slug(&active_slug)?;
    let store = ProfileStore::new(data_dir.join("profiles"));
    let mut rows = store.list();

    let mut notices = Vec::new();
    let (active, active_error) = match load_profile_or_seed(&store, data_dir, &config, &active_slug) {
        Ok((profile, warnings, exists)) => {
            if !exists && !rows.iter().any(|(slug, _)| slug == &active_slug) {
                rows.push((active_slug.clone(), profile.name.clone()));
                rows.sort_by(|a, b| a.0.cmp(&b.0));
            }
            notices.extend(warnings);
            let mut validated = profile.clone();
            notices.extend(validated.validate_controls());
            let view = ActiveProfileView {
                slug: active_slug.clone(),
                name: validated.name,
                origin: validated.origin,
                layout: LayoutDto::from(&validated.layout),
                bars: validated.bars,
                buttons: validated.buttons.iter().map(ButtonDto::from).collect(),
            };
            (Some(view), None)
        }
        Err(err) => {
            if !rows.iter().any(|(slug, _)| slug == &active_slug) {
                rows.push((active_slug.clone(), active_slug.clone()));
                rows.sort_by(|a, b| a.0.cmp(&b.0));
            }
            (None, Some(err.reason))
        }
    };

    let profiles = rows
        .into_iter()
        .map(|(slug, name)| ProfileRow {
            is_active: slug == active_slug,
            slug,
            name,
        })
        .collect();

    Ok(ProfilesSnapshot { active_slug, profiles, active, active_error, notices })
}

#[napi]
pub(crate) async fn profiles_snapshot(data_dir: String) -> Result<String> {
    Lease::acquire(data_dir).await?.user_tiles(move |lease, _| {
        encode_json(&snapshot_locked(lease.data_dir())?, "Serialize profiles")
    }).await
}

#[napi]
pub(crate) async fn profiles_switch(data_dir: String, slug: String) -> Result<String> {
    check_slug(&slug)?;
    Lease::acquire(data_dir).await?.user_tiles(move |lease, _| {
        let data_dir = lease.data_dir();
        let config = load_config(data_dir)?;
        let store = ProfileStore::new(data_dir.join("profiles"));
        load_profile_or_seed(&store, data_dir, &config, &slug)?;
        preferences::set_active_profile(data_dir, &slug)?;
        encode_json(&snapshot_locked(data_dir)?, "Serialize profiles")
    }).await
}

#[napi]
pub(crate) async fn profiles_create(data_dir: String, input: String) -> Result<String> {
    let input: CreateProfileInput = decode_json(&input, "create profile request")?;
    let name = check_name(&input.name)?.to_owned();
    check_slug(&input.source_slug)?;
    let requested_layout = input.layout.map(convert_layout).transpose()?;
    Lease::acquire(data_dir).await?.user_tiles(move |lease, _| {
        let data_dir = lease.data_dir();
        let config = load_config(data_dir)?;
        let store = ProfileStore::new(data_dir.join("profiles"));
        let (mut source, _) = ensure_profile_for_edit(&store, data_dir, &config, &input.source_slug)?;
        if input.chat_first_preview {
            source.chat_first = true;
            source.layout = Layout {
                windows: std::mem::take(&mut source.layout.windows),
                ..Layout::chat_first()
            };
        } else if let Some(layout) = requested_layout {
            source.layout = layout;
        }
        let created_slug = store
            .create_from(&name, &source, &input.source_slug)
            .map_err(|e| operation_error("Create profile", e))?;
        let snapshot = snapshot_locked(data_dir)?;
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct CreatedResponse {
            created_slug: String,
            snapshot: ProfilesSnapshot,
        }
        encode_json(&CreatedResponse { created_slug, snapshot }, "Serialize created profile")
    }).await
}

#[napi]
pub(crate) async fn profiles_rename(data_dir: String, slug: String, name: String) -> Result<String> {
    check_slug(&slug)?;
    let name = check_name(&name)?.to_owned();
    Lease::acquire(data_dir).await?.user_tiles(move |lease, _| {
        let data_dir = lease.data_dir();
        let config = load_config(data_dir)?;
        let store = ProfileStore::new(data_dir.join("profiles"));
        ensure_profile_for_edit(&store, data_dir, &config, &slug)?;
        store.rename(&slug, &name).map_err(|e| operation_error("Rename profile", e))?;
        encode_json(&snapshot_locked(data_dir)?, "Serialize profiles")
    }).await
}

#[napi]
pub(crate) async fn profiles_delete(data_dir: String, slug: String) -> Result<String> {
    check_slug(&slug)?;
    Lease::acquire(data_dir).await?.user_tiles(move |lease, _| {
        let data_dir = lease.data_dir();
        let config = load_config(data_dir)?;
        let store = ProfileStore::new(data_dir.join("profiles"));
        store.delete(&slug, &config.profile).map_err(|e| operation_error("Delete profile", e))?;
        encode_json(&snapshot_locked(data_dir)?, "Serialize profiles")
    }).await
}

/// Replaces the active profile's layout with the Electron layout the renderer converted.
#[napi]
pub(crate) async fn profiles_save_layout(data_dir: String, layout: String) -> Result<String> {
    let layout = convert_layout(decode_json(&layout, "profile layout")?)?;
    Lease::acquire(data_dir).await?.user_tiles(move |lease, _| {
        let data_dir = lease.data_dir();
        let config = load_config(data_dir)?;
        let store = ProfileStore::new(data_dir.join("profiles"));
        let (mut profile, _) = ensure_profile_for_edit(&store, data_dir, &config, &config.profile)?;
        profile.layout = layout;
        store.save(&config.profile, &profile).map_err(|e| operation_error("Save profile layout", e))?;
        encode_json(&snapshot_locked(data_dir)?, "Serialize profiles")
    }).await
}

#[napi]
pub(crate) async fn profiles_export(data_dir: String, slug: String, dest_path: String) -> Result<String> {
    check_slug(&slug)?;
    let dest = PathBuf::from(&dest_path);
    if dest_path.is_empty() || !dest.is_absolute() {
        return Err(invalid_arg("Choose an absolute destination path"));
    }
    Lease::acquire(data_dir).await?.user_tiles(move |lease, _| {
        let data_dir = lease.data_dir();
        let config = load_config(data_dir)?;
        let store = ProfileStore::new(data_dir.join("profiles"));
        ensure_profile_for_edit(&store, data_dir, &config, &slug)?;
        let warnings = store.export(&slug, &dest).map_err(|e| operation_error("Export profile", e))?;
        #[derive(Serialize)]
        struct ExportResult {
            path: String,
            warnings: Vec<String>,
        }
        encode_json(&ExportResult { path: dest_path, warnings }, "Serialize profile export")
    }).await
}

#[napi]
pub(crate) async fn profiles_import(data_dir: String, src_path: String) -> Result<String> {
    let src = PathBuf::from(&src_path);
    if src_path.is_empty() || !src.is_absolute() {
        return Err(invalid_arg("Choose an absolute profile archive path"));
    }
    Lease::acquire(data_dir).await?.user_tiles(move |lease, _| {
        let data_dir = lease.data_dir();
        let store = ProfileStore::new(data_dir.join("profiles"));
        let (slug, warnings) = store.import(&src).map_err(|e| operation_error("Import profile", e))?;
        let snapshot = snapshot_locked(data_dir)?;
        #[derive(Serialize)]
        struct ImportResult {
            slug: String,
            warnings: Vec<String>,
            snapshot: ProfilesSnapshot,
        }
        encode_json(&ImportResult { slug, warnings, snapshot }, "Serialize profile import")
    }).await
}

#[napi]
pub(crate) async fn profiles_active_folder(data_dir: String) -> Result<String> {
    Lease::acquire(data_dir).await?.user_tiles(move |lease, _| {
        let data_dir = lease.data_dir();
        let config = load_config(data_dir)?;
        let store = ProfileStore::new(data_dir.join("profiles"));
        ensure_profile_for_edit(&store, data_dir, &config, &config.profile)?;
        let dir = store.dir(&config.profile);
        let meta = std::fs::symlink_metadata(&dir).map_err(|e| operation_error("Locate profile folder", e))?;
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Err(Error::from_reason("Active profile folder is unsafe or missing"));
        }
        dir.into_os_string()
            .into_string()
            .map_err(|_| Error::from_reason("Profile folder path is not valid UTF-8"))
    }).await
}

fn validate_button_input(dto: ButtonDto) -> Result<Button> {
    check_control_id(&dto.id, "button")?;
    let label = check_name(&dto.label)?.to_owned();
    let icon = dto
        .icon
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .map(|s| check_text(&s, MAX_CONTROL_ID, "Icon", false).map(str::to_owned))
        .transpose()?;
    let tooltip = dto
        .tooltip
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .map(|s| check_text(&s, MAX_TOOLTIP_BYTES, "Tooltip", false).map(str::to_owned))
        .transpose()?;
    let keys = dto
        .keys
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .map(|s| check_text(&s, MAX_CONTROL_ID, "Shortcut keys", false).map(str::to_owned))
        .transpose()?;
    if dto.steps.len() > MAX_STEPS {
        return Err(invalid_arg(format!("A button may have at most {MAX_STEPS} steps")));
    }
    let mut steps = Vec::with_capacity(dto.steps.len());
    for step in dto.steps {
        let trimmed = step.trim();
        if trimmed.is_empty() {
            return Err(invalid_arg("Button steps must not be empty"));
        }
        check_text(trimmed, MAX_STEP_BYTES, "Button step", false)?;
        steps.push(trimmed.to_owned());
    }
    let script = dto
        .script
        .filter(|s| !s.trim().is_empty())
        .map(|s| check_text(&s, MAX_SCRIPT_BYTES, "Button script", true).map(str::to_owned))
        .transpose()?;
    let file = dto
        .file
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .map(|s| check_text(&s, MAX_TOOLTIP_BYTES, "Button script file", false).map(PathBuf::from))
        .transpose()?;
    let button = Button {
        id: dto.id,
        label,
        icon,
        tooltip,
        keys,
        icon_only: dto.icon_only,
        steps,
        script,
        file,
    };
    button.validate().map_err(invalid_arg)?;
    Ok(button)
}

/// Loads (or seeds) the active profile, applies `change` and saves it.
fn edit_active(data_dir: &Path, what: &str, change: impl FnOnce(&mut Profile) -> Result<()>) -> Result<ProfilesSnapshot> {
    let config = load_config(data_dir)?;
    let store = ProfileStore::new(data_dir.join("profiles"));
    let (mut profile, _) = ensure_profile_for_edit(&store, data_dir, &config, &config.profile)?;
    change(&mut profile)?;
    store.save(&config.profile, &profile).map_err(|e| operation_error(what, e))?;
    snapshot_locked(data_dir)
}

/// Adds `button`, or replaces `previous`, and makes `bars` exactly the bars that hold it.
/// A renamed button keeps its slots in every bar.
fn apply_button(profile: &mut Profile, previous: Option<&str>, button: Button, bars: &[String]) -> Result<()> {
    let index = match previous {
        Some(prev) => profile.buttons.iter().position(|existing| existing.id == prev)
            .ok_or_else(|| Error::from_reason(format!("Button `{prev}` does not exist")))?,
        None => profile.buttons.len(),
    };
    if profile.buttons.iter().enumerate().any(|(i, existing)| i != index && existing.id == button.id) {
        return Err(invalid_arg(format!("Duplicate button ID `{}`", button.id)));
    }
    if let Some(missing) = bars.iter().find(|id| !profile.bars.iter().any(|bar| &bar.id == *id)) {
        return Err(invalid_arg(format!("Unknown button bar `{missing}`")));
    }
    for bar in &mut profile.bars {
        if let Some(prev) = previous {
            for slot in bar.buttons.iter_mut().filter(|slot| *slot == prev) {
                slot.clone_from(&button.id);
            }
        }
        let mut seen = false;
        bar.buttons.retain(|id| id != &button.id || !std::mem::replace(&mut seen, true));
        if bars.contains(&bar.id) {
            if !seen {
                bar.buttons.push(button.id.clone());
            }
        } else {
            bar.buttons.retain(|id| id != &button.id);
        }
    }
    if index == profile.buttons.len() {
        profile.buttons.push(button);
    } else {
        profile.buttons[index] = button;
    }
    Ok(())
}

fn remove_button(profile: &mut Profile, id: &str) {
    profile.buttons.retain(|button| button.id != id);
    for bar in &mut profile.bars {
        bar.buttons.retain(|button| button != id);
    }
}

fn apply_bar_edit(profile: &mut Profile, edit: BarEditInput) -> Result<()> {
    let find = |profile: &mut Profile, id: &str| profile.bars.iter().position(|bar| bar.id == id)
        .ok_or_else(|| Error::from_reason(format!("Button bar `{id}` does not exist")));
    match edit {
        BarEditInput::Add { id, place } => {
            if profile.bars.iter().any(|bar| bar.id == id) {
                return Err(invalid_arg(format!("A bar with ID `{id}` already exists")));
            }
            profile.bars.push(Bar { id, place, buttons: Vec::new() });
        }
        BarEditInput::Move { id, place } => {
            let index = find(profile, &id)?;
            profile.bars[index].place = place;
        }
        BarEditInput::Remove { id } => {
            let index = find(profile, &id)?;
            profile.bars.remove(index);
        }
    }
    Ok(())
}

#[napi]
pub(crate) async fn profiles_save_button(data_dir: String, input: String) -> Result<String> {
    let input: SaveButtonInput = decode_json(&input, "button edit")?;
    if let Some(prev) = &input.previous_id {
        check_control_id(prev, "button")?;
    }
    let button = validate_button_input(input.button)?;
    for bar in &input.bars {
        check_control_id(bar, "bar")?;
    }
    Lease::acquire(data_dir).await?.user_tiles(move |lease, _| {
        let snapshot = edit_active(lease.data_dir(), "Save profile button", |profile| {
            apply_button(profile, input.previous_id.as_deref(), button, &input.bars)
        })?;
        encode_json(&snapshot, "Serialize profiles")
    }).await
}

#[napi]
pub(crate) async fn profiles_delete_button(data_dir: String, id: String) -> Result<String> {
    check_control_id(&id, "button")?;
    Lease::acquire(data_dir).await?.user_tiles(move |lease, _| {
        let snapshot = edit_active(lease.data_dir(), "Delete profile button", |profile| {
            remove_button(profile, &id);
            Ok(())
        })?;
        encode_json(&snapshot, "Serialize profiles")
    }).await
}

#[napi]
pub(crate) async fn profiles_save_bar(data_dir: String, input: String) -> Result<String> {
    let input: BarEditInput = decode_json(&input, "button bar edit")?;
    match &input {
        BarEditInput::Add { id, .. } | BarEditInput::Move { id, .. } | BarEditInput::Remove { id } => check_control_id(id, "bar")?,
    }
    Lease::acquire(data_dir).await?.user_tiles(move |lease, _| {
        let snapshot = edit_active(lease.data_dir(), "Save profile button bar", |profile| apply_bar_edit(profile, input))?;
        encode_json(&snapshot, "Serialize profiles")
    }).await
}

fn check_plan_id(plan: &str) -> Result<()> {
    if plan.len() == MAX_PLAN_ID && plan.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        Ok(())
    } else {
        Err(invalid_arg("Invalid button run"))
    }
}

fn check_script_context(context: &ScriptContext) -> Result<()> {
    if let Some(session) = &context.session {
        crate::validate_session_id(session)?;
    }
    if let Some(project) = &context.project
        && !crate::notes::valid_project(project)
    {
        return Err(invalid_arg("Invalid project name"));
    }
    check_text(&context.cwd, MAX_CONTEXT_PATH_BYTES, "Working directory", true)?;
    check_text(&context.profile, MAX_CONTROL_ID, "Profile slug", false)?;
    check_text(&context.theme, MAX_NAME_BYTES, "Theme", false)?;
    if context.tiles.len() > MAX_LAYOUT_TILES {
        return Err(invalid_arg("Too many visible tiles"));
    }
    for tile in &context.tiles {
        check_text(tile, MAX_NAME_BYTES, "Tile ID", false)?;
    }
    check_text(&context.draft, MAX_INPUT_BYTES, "Composer draft", true)?;
    Ok(())
}

/// The only paths a shell may run in: an absolute, canonical, existing folder.
/// `cmd` silently replaces a UNC working directory, so those stay unavailable.
fn canonical_workspace(path: &Path) -> Option<PathBuf> {
    if !path.is_absolute() || is_unc(path) {
        return None;
    }
    let cwd = omgui_util::fs::canonicalize(path).ok()?;
    if is_unc(&cwd) {
        return None;
    }
    cwd.is_dir().then_some(cwd)
}

fn is_unc(path: &Path) -> bool {
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        let text = path.as_os_str().to_string_lossy();
        if text.starts_with('/') || text.starts_with('\\') {
            return true;
        }
        path.components().any(|component| match component {
            Component::Prefix(prefix) => matches!(prefix.kind(), Prefix::UNC(..) | Prefix::VerbatimUNC(..)),
            _ => false,
        })
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        false
    }
}

/// Exact native path text for the host and script context.
fn native_display(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

struct TrustedWorkspace {
    cwd: PathBuf,
    source: Workspace,
    project: Option<String>,
}

#[derive(Default)]
struct TrustedContext {
    workspace: Option<TrustedWorkspace>,
    project: Option<String>,
}

/// The local node the journals of this workspace are stamped with. A history
/// reader opens the library without an identity, so load the real one.
fn local_node(app: &Application, data_dir: &Path) -> Option<String> {
    if !app.node().is_empty() {
        return Some(app.node().to_owned());
    }
    let (identity, _) = omgui_trust::load_app_identity(data_dir).ok()?;
    Some(identity.public_key().to_string())
}

/// A locally created journal starts with this session inserted under the
/// local node. An imported journal is re-homed afterwards, so its first patch
/// carries another id; unreadable history stays untrusted.
fn locally_created(app: &Application, session: &str, local_node: &str) -> bool {
    let journal = match app.library().live(session) {
        Some(live) => live.journal,
        None => match app.library().store().open(session) {
            Ok(journal) => std::sync::Arc::new(journal),
            Err(_) => return false,
        },
    };
    let Ok(mut patches) = journal.patches(1) else {
        return false;
    };
    let Some(Ok(patch)) = patches.next() else {
        return false;
    };
    if patch.seq != 1 {
        return false;
    }
    let Op::Insert { kind: ElementKind::Session, attrs, .. } = patch.op else {
        return false;
    };
    let field = |name: &str| attrs.get(name).and_then(Value::as_str);
    field(attr::ID) == Some(session) && field(attr::NODE) == Some(local_node)
}

/// A saved local session owns its cwd and project. Imported, delegated or
/// remote sessions never authorize a local shell.
fn session_workspace(data_dir: &Path, app: Option<&Application>, session: &str) -> Option<TrustedWorkspace> {
    let app = app?;
    let local_node = local_node(app, data_dir)?;
    let dom = app.library().load(session).ok()?;
    let root = dom.root()?;
    if root.str_attr(attr::ID) != Some(session) || root.str_attr(attr::NODE) != Some(local_node.as_str()) {
        return None;
    }
    for lifecycle in [attr::PARENT_SESSION, attr::PARENT_CALL, attr::DELEGATED_ACCESS, attr::DELEGATION_DETACHED] {
        if root.attr(lifecycle).is_some() {
            return None;
        }
    }
    if root.attr(native_attr::OMP_ENTRY).is_some() || !locally_created(app, session, &local_node) {
        return None;
    }
    let cwd = canonical_workspace(Path::new(root.str_attr(attr::CWD)?))?;
    let project = root.str_attr(attr::PROJECT)
        .filter(|project| !project.trim().is_empty())
        .map(str::to_owned);
    Some(TrustedWorkspace { cwd, source: Workspace::Session { id: session.to_owned() }, project })
}

/// Resolves the shell folder and project from native metadata only. A supplied
/// session id is never replaced by a renderer path or another project.
fn trusted_context(
    data_dir: &Path,
    app: Option<&Application>,
    context: &ScriptContext,
) -> Result<TrustedContext> {
    if let Some(session) = context.session.as_deref() {
        let workspace = session_workspace(data_dir, app, session);
        let project = workspace.as_ref().and_then(|workspace| workspace.project.clone());
        return Ok(TrustedContext { workspace, project });
    }
    let Some(project) = context.project.as_deref() else {
        return Ok(TrustedContext::default());
    };
    let store = FileSettingsStore::in_data_dir(data_dir);
    if !store.has_project(project).map_err(|error| operation_error("Find project", error))? {
        return Ok(TrustedContext::default());
    }
    let settings = store.load(project).map_err(|error| operation_error("Read project", error))?;
    let workspace = settings.folder
        .and_then(|folder| canonical_workspace(&folder))
        .map(|cwd| TrustedWorkspace {
            cwd,
            source: Workspace::Project { name: project.to_owned() },
            project: Some(project.to_owned()),
        });
    Ok(TrustedContext { workspace, project: Some(project.to_owned()) })
}

/// Loads the active saved profile and the folder file scripts resolve from.
fn profile_for_plan(data_dir: &Path, slug: &str) -> Result<(Profile, PathBuf)> {
    let config = load_config(data_dir)?;
    if config.profile != slug {
        return Err(Error::from_reason(format!("Profile `{slug}` is not active")));
    }
    let store = ProfileStore::new(data_dir.join("profiles"));
    let (profile, _, _) = load_profile_or_seed(&store, data_dir, &config, slug)?;
    Ok((profile, store.dir(slug)))
}

fn check_action_text(value: &str, max: usize, label: &str, allow_newlines: bool) -> Result<usize> {
    check_text(value, max, label, allow_newlines)?;
    Ok(value.len())
}

/// Preflights the collected actions, keeping only shell text for native execution.
fn prepared_commands(actions: &[Action]) -> Result<Vec<Option<String>>> {
    let mut commands = vec![None; actions.len()];
    let mut total = 0usize;
    for (index, action) in actions.iter().enumerate() {
        match action {
            Action::Command(command) => {
                if is_nested_button(command) {
                    return Err(invalid_arg("Nested button commands are not allowed"));
                }
                if command.trim().is_empty() {
                    return Err(invalid_arg("A button step has an empty command"));
                }
                total += check_action_text(command, MAX_ACTION_TEXT_BYTES, "Command", false)?;
            }
            Action::Shell(command) => {
                total += check_action_text(command, MAX_COMMAND_BYTES, "Shell command", true)?;
                commands[index] = Some(command.clone());
            }
            Action::Prompt(text) | Action::Insert(text) | Action::Notify(text) | Action::Copy(text) => {
                total += check_action_text(text, MAX_ACTION_TEXT_BYTES, "Button text", true)?;
            }
            Action::Open(tile) | Action::Close(tile) | Action::Focus(tile) => {
                total += check_action_text(tile, MAX_NAME_BYTES, "Tile ID", false)?;
            }
            Action::Theme(theme) => {
                total += check_action_text(theme, MAX_NAME_BYTES, "Theme", false)?;
            }
            Action::Profile(slug) => {
                check_slug(slug)?;
                total += slug.len();
            }
            Action::Set(key, value) => {
                total += check_action_text(key, MAX_SET_KEY_BYTES, "Theme override key", false)?;
                total += check_action_text(value, MAX_ACTION_TEXT_BYTES, "Theme override value", true)?;
            }
        }
        if total > MAX_PLAN_BYTES {
            return Err(invalid_arg("The button's actions are too large to run"));
        }
    }
    Ok(commands)
}

fn prepare_button(
    data_dir: &Path,
    app: Option<&Application>,
    plans: &ButtonPlans,
    slug: &str,
    id: &str,
    context: &ScriptContext,
) -> Result<PreparedButton> {
    let (profile, dir) = profile_for_plan(data_dir, slug)?;
    let trusted = trusted_context(data_dir, app, context)?;
    // Scripts see the native folder and profile, never a renderer path.
    let mut evaluation = context.clone();
    evaluation.profile = slug.to_owned();
    evaluation.cwd = trusted.workspace.as_ref()
        .map_or_else(String::new, |workspace| native_display(&workspace.cwd));
    evaluation.project = trusted.project.clone();
    evaluation.session = trusted.workspace.as_ref().and_then(|workspace| match &workspace.source {
        Workspace::Session { id } => Some(id.clone()),
        Workspace::Project { .. } => None,
    });
    let button = profile.buttons.iter().find(|button| button.id == id)
        .ok_or_else(|| Error::from_reason(format!("Button `{id}` does not exist")))?;
    let program = omgui_button_script::compile(button, &dir)
        .map_err(|error| invalid_arg(format!("Button `{}`: {error}", button.label)))?;
    let actions = program.actions(evaluation)
        .map_err(|error| invalid_arg(format!("Button `{}`: {error}", button.label)))?;
    let commands = prepared_commands(&actions)?;
    let workspace = trusted.workspace;
    if commands.iter().any(Option::is_some) && workspace.is_none() {
        return Err(Error::from_reason(
            "Running a button shell needs an active local session or a project folder",
        ));
    }
    let shell_cwd = workspace.as_ref().map(|workspace| native_display(&workspace.cwd));
    let origin = profile.origin;
    let (plan_id, _) = plans.insert(PlanSpec {
        profile: slug.to_owned(),
        button: button.id.clone(),
        digest: program.digest().to_owned(),
        origin: origin.clone(),
        cwd: workspace.as_ref().map(|workspace| workspace.cwd.clone()),
        workspace: workspace.map(|workspace| workspace.source),
        commands,
        ttl: plans::PLAN_TTL,
    }).map_err(Error::from_reason)?;
    Ok(PreparedButton { id: plan_id, origin, actions, shell_cwd })
}

fn validate_plan(data_dir: &Path, app: Option<&Application>, plan: &Plan) -> Result<PathBuf> {
    let revoked = || Error::from_reason("This button run is no longer current; run the button again");
    let config = load_config(data_dir)?;
    if config.profile != plan.profile {
        return Err(revoked());
    }
    let store = ProfileStore::new(data_dir.join("profiles"));
    let (profile, _, _) = load_profile_or_seed(&store, data_dir, &config, &plan.profile)
        .map_err(|_| revoked())?;
    if profile.origin != plan.origin {
        return Err(revoked());
    }
    let button = profile.buttons.iter().find(|button| button.id == plan.button)
        .ok_or_else(revoked)?;
    let program = omgui_button_script::compile(button, &store.dir(&plan.profile))
        .map_err(|_| revoked())?;
    if program.digest() != plan.digest {
        return Err(revoked());
    }
    let Some(expected) = &plan.cwd else {
        return Err(revoked());
    };
    let cwd = match &plan.workspace {
        Some(Workspace::Session { id }) => {
            session_workspace(data_dir, app, id).ok_or_else(revoked)?.cwd
        }
        Some(Workspace::Project { name }) => {
            let store = FileSettingsStore::in_data_dir(data_dir);
            let folder = store.load(name).map_err(|_| revoked())?.folder.ok_or_else(revoked)?;
            canonical_workspace(&folder).ok_or_else(revoked)?
        }
        None => return Err(revoked()),
    };
    if &cwd != expected {
        return Err(revoked());
    }
    Ok(cwd)
}

/// Compiles a button and retains its exact shell actions for one approved run.
#[napi]
pub(crate) async fn profiles_prepare_button(
    data_dir: String,
    slug: String,
    id: String,
    context_json: String,
) -> Result<String> {
    check_slug(&slug)?;
    check_control_id(&id, "button")?;
    let context: ScriptContext = decode_json(&context_json, "button context")?;
    check_script_context(&context)?;
    let lease = Lease::acquire(data_dir).await?;
    let plans = lease.button_plans();
    let dir = lease.data_dir().to_owned();
    lease.history(move |app| {
        let prepared = prepare_button(&dir, app, &plans, &slug, &id, &context)?;
        encode_json(&prepared, "Serialize button run")
    }).await
}

/// Runs one prepared shell action; the renderer supplies only the plan id and
/// action index, never a command or working directory.
#[napi]
pub(crate) async fn profiles_run_button_shell(
    data_dir: String,
    plan_id: String,
    index: u32,
) -> Result<Option<String>> {
    check_plan_id(&plan_id)?;
    let lease = Lease::acquire(data_dir).await?;
    let plans = lease.button_plans();
    let plan = plans.get(&plan_id).map_err(Error::from_reason)?;
    if plan.is_cancelled() {
        plans.finish(&plan_id);
        return Err(Error::from_reason("This button run has stopped; run the button again"));
    }
    let command = plan.claim(index as usize).map_err(Error::from_reason)?;
    let dir = lease.data_dir().to_owned();
    let checked = Arc::clone(&plan);
    let cwd = match lease.history(move |app| validate_plan(&dir, app, &checked)).await {
        Ok(cwd) => cwd,
        Err(error) => {
            plan.fail();
            plans.finish(&plan_id);
            return Err(error);
        }
    };
    if plan.is_cancelled() {
        plan.release();
        plans.finish(&plan_id);
        return Err(Error::from_reason("This button run has stopped; run the button again"));
    }
    match omgui_button_script::run_cancellable(cwd, command, plan.cancel_receiver()).await {
        Ok(line) => {
            plan.release();
            Ok(line)
        }
        Err(error) => {
            plan.fail();
            plans.finish(&plan_id);
            Err(Error::from_reason(error))
        }
    }
}

/// Frees a prepared run and stops any shell it still has in flight.
#[napi]
pub(crate) async fn profiles_finish_button(data_dir: String, plan_id: String) -> Result<()> {
    check_plan_id(&plan_id)?;
    let lease = Lease::acquire(data_dir).await?;
    lease.button_plans().finish(&plan_id);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    use omgui_core::IntoAttrs;
    use serde_json::json;

    use crate::runtime::test_host::{install_local, response, with_workspace};

    struct Allow;
    impl omgui_bus::Authorize for Allow {
        fn authorize(
            &self,
            _: &omgui_bus::SessionId,
            _: &omgui_bus::NodeKey,
            _: &omgui_core::Draft,
            _: &omgui_core::Dom,
        ) -> omgui_util::error::Result<()> {
            Ok(())
        }
    }

    fn workspace() -> (tempfile::TempDir, Application) {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().to_owned();
        let store = omgui_bus::Store::new(data.join("sessions"), omgui_bus::JournalOptions::default()).unwrap();
        let library = Arc::new(omgui_session::library::Library::new(store, omgui_bus::NodeKey([1; 32]), Arc::new(Allow)));
        (dir, Application::new(library, data, "local-node".to_owned()))
    }

    fn root_attrs(id: &str, node: &str, cwd: &Path) -> omgui_core::Attrs {
        let attrs: [(&str, Value); 5] = [
            (attr::ID, id.into()),
            (attr::HARNESS, "omp".into()),
            (attr::NODE, node.into()),
            (attr::CREATED, 1i64.into()),
            (attr::CWD, cwd.to_string_lossy().into_owned().into()),
        ];
        attrs.into_attrs()
    }

    fn insert_session(app: &Application, id: &str, attrs: omgui_core::Attrs) {
        let writer = app.library().create(id).unwrap().writer;
        writer
            .commit_if_revision(0, omgui_core::Draft::insert(omgui_core::NodeId::DOCUMENT, ElementKind::Session, attrs, ""))
            .unwrap();
    }

    #[test]
    fn only_locally_created_sessions_authorize_a_shell() {
        let (dir, app) = workspace();
        let cwd = dir.path().join("work");
        fs::create_dir(&cwd).unwrap();
        let canonical = canonical_workspace(&cwd).unwrap();

        insert_session(&app, "local", root_attrs("local", "local-node", &cwd));
        let trusted = session_workspace(dir.path(), Some(&app), "local").expect("a local session is trusted");
        assert_eq!(trusted.cwd, canonical);

        // An imported journal is re-homed onto the local node afterwards; the
        // first patch still carries the native id and empty node.
        let writer = app.library().create("imported").unwrap().writer;
        writer
            .commit_if_revision(0, omgui_core::Draft::insert(
                omgui_core::NodeId::DOCUMENT,
                ElementKind::Session,
                root_attrs("native-id", "", &cwd),
                "",
            ))
            .unwrap();
        let root = writer.with_dom(|dom| dom.root().unwrap().id);
        writer.commit_if_revision(1, omgui_core::Draft::set(root, attr::ID, "imported")).unwrap();
        writer.commit_if_revision(2, omgui_core::Draft::set(root, attr::NODE, "local-node")).unwrap();
        assert!(session_workspace(dir.path(), Some(&app), "imported").is_none());

        let mut delegated = root_attrs("delegated", "local-node", &cwd);
        delegated.insert(attr::DELEGATED_ACCESS.into(), "read".into());
        insert_session(&app, "delegated", delegated);
        assert!(session_workspace(dir.path(), Some(&app), "delegated").is_none());

        assert!(session_workspace(dir.path(), Some(&app), "missing").is_none());
    }

    #[cfg(windows)]
    #[test]
    fn unc_workspace_paths_are_rejected() {
        assert!(canonical_workspace(Path::new(r"\\server\share")).is_none());
        assert!(canonical_workspace(Path::new(r"\\?\C:\Windows")).is_none());
    }

    fn steps_button(id: &str) -> Button {
        Button {
            id: id.to_owned(), label: id.to_owned(), icon: None, tooltip: None, keys: None,
            icon_only: false, steps: vec!["open: files".to_owned()], script: None, file: None,
        }
    }

    fn bar(id: &str, buttons: &[&str]) -> Bar {
        Bar { id: id.to_owned(), place: Place::Topbar, buttons: buttons.iter().map(|s| (*s).to_owned()).collect() }
    }

    #[test]
    fn renaming_a_button_keeps_its_bar_slots_and_sets_membership() {
        let mut profile = Profile::default();
        profile.buttons = vec![steps_button("a"), steps_button("b")];
        profile.bars = vec![bar("top", &["a", "b"]), bar("side", &["a"]), bar("empty", &[])];

        apply_button(&mut profile, Some("a"), steps_button("c"), &["top".to_owned(), "empty".to_owned()]).unwrap();

        let ids: Vec<_> = profile.buttons.iter().map(|b| b.id.as_str()).collect();
        assert_eq!(ids, ["c", "b"]);
        assert_eq!(profile.bars[0].buttons, ["c", "b"], "the slot keeps its position");
        assert!(profile.bars[1].buttons.is_empty(), "unchecked bars drop the button");
        assert_eq!(profile.bars[2].buttons, ["c"]);
    }

    #[test]
    fn button_edits_reject_duplicates_and_unknown_bars_without_changes() {
        let mut profile = Profile::default();
        profile.buttons = vec![steps_button("a"), steps_button("b")];
        profile.bars = vec![bar("top", &["a"])];
        let before = profile.clone();

        assert!(apply_button(&mut profile, None, steps_button("a"), &[]).is_err());
        assert!(apply_button(&mut profile, Some("b"), steps_button("a"), &[]).is_err());
        assert!(apply_button(&mut profile, None, steps_button("c"), &["missing".to_owned()]).is_err());
        assert!(apply_button(&mut profile, Some("gone"), steps_button("c"), &[]).is_err());
        assert_eq!(profile, before);
    }

    #[test]
    fn removing_a_button_clears_it_from_every_bar() {
        let mut profile = Profile::default();
        profile.buttons = vec![steps_button("a"), steps_button("b")];
        profile.bars = vec![bar("top", &["a", "b", "a"]), bar("side", &["a"])];
        remove_button(&mut profile, "a");
        assert_eq!(profile.buttons, [steps_button("b")]);
        assert_eq!(profile.bars[0].buttons, ["b"]);
        assert!(profile.bars[1].buttons.is_empty());
    }

    #[tokio::test]
    async fn editing_a_bar_preserves_its_buttons_until_they_are_deleted() {
        with_workspace(async |dir| {
            let add = json!({"kind": "add", "id": "pinned", "place": "composer"});
            profiles_save_bar(dir.into(), add.to_string()).await.unwrap();
            let duplicate = profiles_save_bar(dir.into(), add.to_string()).await.unwrap_err();
            assert!(duplicate.reason.contains("already exists"));

            let mut edit = json!({
                "button": {"id": "browse", "label": " Files ", "iconOnly": false, "steps": [" open: files "]},
                "bars": ["pinned"]
            });
            let saved = response(profiles_save_button(dir.into(), edit.to_string()).await);
            assert_eq!(saved["active"]["buttons"][0]["label"], "Files");
            assert_eq!(saved["active"]["bars"][0]["buttons"], json!(["browse"]));
            edit["previousId"] = json!("browse");
            edit["button"]["id"] = json!("explore");
            profiles_save_button(dir.into(), edit.to_string()).await.unwrap();
            let move_bar = json!({"kind": "move", "id": "pinned", "place": "tile"});
            let moved = response(profiles_save_bar(dir.into(), move_bar.to_string()).await);
            assert_eq!(moved["active"]["bars"], json!([{"id": "pinned", "place": "tile", "buttons": ["explore"]}]));

            let deleted = response(profiles_delete_button(dir.into(), "explore".into()).await);
            assert_eq!(deleted["active"]["buttons"], json!([]));
            assert_eq!(deleted["active"]["bars"][0]["buttons"], json!([]));
            let remove = json!({"kind": "remove", "id": "pinned"});
            let removed = response(profiles_save_bar(dir.into(), remove.to_string()).await);
            assert_eq!(removed["active"]["bars"], json!([]));
            assert!(profiles_save_bar(dir.into(), remove.to_string()).await.unwrap_err().reason.contains("does not exist"));
        }).await;
    }

    #[test]
    fn button_input_needs_exactly_one_portable_action() {
        let dto = |steps: Vec<&str>, script: Option<&str>, file: Option<&str>| ButtonDto {
            id: "run".into(), label: " Run ".into(), icon: Some(" ".into()), tooltip: None, keys: None, icon_only: false,
            steps: steps.into_iter().map(str::to_owned).collect(), script: script.map(str::to_owned), file: file.map(str::to_owned),
        };
        let button = validate_button_input(dto(vec![" open: files "], None, None)).unwrap();
        assert_eq!((button.label.as_str(), button.icon, button.steps), ("Run", None, vec!["open: files".to_owned()]));
        assert!(validate_button_input(dto(vec![], None, None)).is_err());
        assert!(validate_button_input(dto(vec!["open: files"], Some("prompt(\"x\")"), None)).is_err());
        assert!(validate_button_input(dto(vec![], None, Some("../escape.rhai"))).is_err());
        assert!(validate_button_input(dto(vec![], None, Some("ok.rhai"))).is_ok());
    }

    #[test]
    fn layouts_from_the_renderer_are_bounded() {
        let stack = |tabs: &[&str]| Tile::Stack { tabs: tabs.iter().map(|s| (*s).to_owned()).collect(), active: 0 };
        let layout = |main: Tile| LayoutDto { main, hidden: Vec::new(), windows: Vec::new() };
        assert!(convert_layout(layout(stack(&["chat"]))).is_ok());
        assert!(convert_layout(layout(stack(&[]))).is_err(), "empty pane");
        let split = Tile::Split { split: Axis::Row, ratio: 0.99, a: Box::new(stack(&["a"])), b: Box::new(stack(&["b"])) };
        assert!(convert_layout(layout(split)).is_err(), "ratio past the Electron limit");
        let many: Vec<String> = (0..=MAX_LAYOUT_TILES).map(|n| format!("t{n}")).collect();
        let crowded = Tile::Stack { tabs: many, active: 0 };
        assert!(convert_layout(layout(crowded)).is_err(), "too many tabs");
    }

    #[tokio::test]
    async fn profile_edits_survive_an_archive_round_trip_without_replacing_the_active_profile() {
        with_workspace(async |dir| {
            let initial = response(profiles_snapshot(dir.into()).await);
            assert_eq!(initial["active"]["slug"], "default");
            assert!(!Path::new(dir).join("profiles").exists(), "reading never writes");
            let create = json!({"name": "Desk", "sourceSlug": "default", "chatFirstPreview": false});
            let created = response(profiles_create(dir.into(), create.to_string()).await);
            assert_eq!(created["createdSlug"], "desk");
            assert_eq!(created["snapshot"]["activeSlug"], "default");
            profiles_switch(dir.into(), "desk".into()).await.unwrap();
            let renamed = response(profiles_rename(dir.into(), "desk".into(), "  Work Desk  ".into()).await);
            assert_eq!(renamed["active"]["name"], "Work Desk");
            let folder = PathBuf::from(profiles_active_folder(dir.into()).await.unwrap());
            assert_eq!(folder, Path::new(dir).join("profiles").join("desk"));
            assert!(folder.join("profile.toml").is_file());
            assert!(profiles_delete(dir.into(), "desk".into()).await.unwrap_err().reason.contains("is active"));

            let layout = json!({
                "main": {"split": "row", "ratio": 0.5, "a": {"tabs": ["chat"]}, "b": {"tabs": ["files"]}},
                "hidden": [{"tabs": ["diff"], "beside": "chat", "besideEnd": "files", "axis": "column", "after": true, "ratio": 0.25}],
                "windows": [{"tab": "terminal", "width": 800, "height": 600}]
            });
            let saved = response(profiles_save_layout(dir.into(), layout.to_string()).await);
            assert_eq!(saved["active"]["layout"]["hidden"][0]["besideEnd"], "files");
            assert_eq!(saved["active"]["layout"]["windows"][0]["tab"], "terminal");
            let mut invalid = layout;
            invalid["windows"][0]["width"] = json!(0);
            assert_eq!(profiles_save_layout(dir.into(), invalid.to_string()).await.unwrap_err().status, Status::InvalidArg);

            let path = Path::new(dir).join("desk.omgui-profile");
            let exported = response(profiles_export(dir.into(), "desk".into(), native_display(&path)).await);
            let imported = response(profiles_import(dir.into(), exported["path"].as_str().unwrap().into()).await);
            assert_eq!(imported["snapshot"]["activeSlug"], "desk");
            assert_eq!(imported["snapshot"]["active"]["origin"], "local");
            let slug = imported["slug"].as_str().unwrap();
            let switched = response(profiles_switch(dir.into(), slug.into()).await);
            assert_eq!(switched["active"]["origin"], "imported");
            assert_eq!(switched["active"]["name"], "Work Desk");
            assert_eq!(switched["active"]["layout"], saved["active"]["layout"]);
            let deleted = response(profiles_delete(dir.into(), "desk".into()).await);
            assert!(!folder.exists());
            assert_eq!(deleted["profiles"].as_array().unwrap().iter().filter(|row| row["isActive"] == true).count(), 1);
            let original = response(profiles_switch(dir.into(), "default".into()).await);
            assert_eq!(original["active"], initial["active"]);
        }).await;
    }

    #[tokio::test]
    async fn button_approval_uses_native_context_and_expires_on_edit_or_finish() {
        with_workspace(async |dir| {
            let app = install_local(dir, &omgui_trust::NodeIdentity::generate().unwrap()).await;
            let cwd = omgui_util::fs::canonicalize(dir).unwrap().join("work");
            fs::create_dir(&cwd).unwrap();
            insert_session(&app, "local", root_attrs("local", app.node(), &cwd));
            let mut edit = json!({
                "button": {"id": "inspect", "label": "Inspect", "iconOnly": false, "steps": [],
                           "script": r#"notify(ctx.profile); copy(ctx.cwd); shell("echo approved");"#},
                "bars": []
            });
            profiles_save_button(dir.into(), edit.to_string()).await.unwrap();
            let prepare = |session: &str| {
                let context = json!({"session": session, "busy": false, "cwd": dir, "profile": "fake",
                                     "theme": "dark", "tiles": ["chat"], "draft": ""});
                profiles_prepare_button(dir.into(), "default".into(), "inspect".into(), context.to_string())
            };
            let missing = prepare("missing").await.unwrap_err();
            assert!(missing.reason.contains("needs an active local session"), "renderer cwd cannot authorize a shell");
            let prepared = response(prepare("local").await);
            assert_eq!(prepared["shellCwd"], native_display(&cwd));
            assert_eq!(prepared["actions"], json!([
                {"kind": "notify", "value": "default"}, {"kind": "copy", "value": cwd},
                {"kind": "shell", "value": "echo approved"}
            ]));
            let id = prepared["id"].as_str().unwrap();
            assert!(prepare("local").await.unwrap_err().reason.contains("already running"));
            let wrong_kind = profiles_run_button_shell(dir.into(), id.into(), 0).await.unwrap_err();
            assert!(wrong_kind.reason.contains("not a prepared shell command"));
            profiles_finish_button(dir.into(), id.into()).await.unwrap();
            assert!(profiles_run_button_shell(dir.into(), id.into(), 2).await.unwrap_err().reason.contains("no longer waiting"));

            let pending = response(prepare("local").await);
            let pending_id = pending["id"].as_str().unwrap();
            edit["previousId"] = json!("inspect");
            edit["button"]["script"] = json!(r#"notify("changed");"#);
            profiles_save_button(dir.into(), edit.to_string()).await.unwrap();
            let revoked = profiles_run_button_shell(dir.into(), pending_id.into(), 2).await.unwrap_err();
            assert!(revoked.reason.contains("no longer current"));
            let updated = response(prepare("local").await);
            assert_eq!(updated["actions"], json!([{"kind": "notify", "value": "changed"}]));
        }).await;
    }
}
