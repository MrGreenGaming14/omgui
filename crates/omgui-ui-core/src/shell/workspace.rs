use std::path::{Path, PathBuf};

use omgui_ui_kit::text::{EllipsisMode, ellipsize_text, measure_text_width};
use omgui_ui_kit::theme::{SpaceRole as Sp, TextRole as T, sp, text_size as ts};

pub const CHIP_ID: &str = "omgui-composer-workspace";

pub const PROJECT_TABS_ID: &str = "omgui-project-tabs";

pub const PROJECT_TABS_HEIGHT: f32 = 34.0;

#[derive(Default)]
pub struct Workspace {
    pub project: Option<String>,
    pub cwd: PathBuf,
    pub recent: Vec<PathBuf>,
    pub project_tabs: bool,
    pub open_projects: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Chip {
    pub path: String,
    pub full: String,
    pub branch: Option<String>,
}

pub fn describe(cwd: &Path) -> Chip {
    let full = cwd.display().to_string();
    let path = match omgui_util::fs::home().and_then(|home| cwd.strip_prefix(home).ok().map(Path::to_owned)) {
        Some(rest) if rest.as_os_str().is_empty() => "~".to_owned(),
        Some(rest) => format!("~/{}", rest.display()),
        None => full.clone(),
    };
    Chip { path, full, branch: git_branch(cwd) }
}

pub fn fit_folder_parts(chip: &Chip, available: f32, size: f32, font: iced::Font) -> (String, Option<String>) {
    let budget = (available - 2.0 * sp(Sp::S) - sp(Sp::S) - ts(T::Caption) - ts(T::Body) - sp(Sp::S) - if chip.branch.is_some() { 2.0 * sp(Sp::S) + size } else { 0.0 }).max(0.0);
    let path_w = measure_text_width(&chip.path, size, font);
    let branch_w = chip.branch.as_deref().map_or(0.0, |b| measure_text_width(b, size, font));
    if path_w + branch_w <= budget {
        return (chip.path.clone(), chip.branch.clone());
    }
    match chip.branch.as_deref() {
        None => (ellipsize_text(&chip.path, budget, size, font, EllipsisMode::Path), None),
        Some(branch) => {
            let path_budget = (budget - branch_w.min(budget * 0.35)).min(path_w).max(0.0);
            let path = ellipsize_text(&chip.path, path_budget, size, font, EllipsisMode::Path);
            let rest = (budget - measure_text_width(&path, size, font)).max(0.0);
            (path, Some(ellipsize_text(branch, rest, size, font, EllipsisMode::End)))
        }
    }
}

pub fn git_branch(dir: &Path) -> Option<String> {
    let git = dir.ancestors().map(|dir| dir.join(".git")).find(|git| git.exists())?;
    let git_dir = if git.is_file() {
        let target = PathBuf::from(std::fs::read_to_string(&git).ok()?.strip_prefix("gitdir:")?.trim());
        if target.is_absolute() { target } else { git.parent()?.join(target) }
    } else {
        git
    };
    let head = std::fs::read_to_string(git_dir.join("HEAD")).ok()?;
    match head.trim().strip_prefix("ref: refs/heads/") {
        Some(branch) => Some(branch.to_owned()),
        None => head.trim().get(..7).map(str::to_owned),
    }
}

pub fn add_project_tab(app: &mut crate::app::App, project: &str) {
    let open = &mut app.shell.workspace.open_projects;
    if !open.iter().any(|open| open == project) {
        open.push(project.to_owned());
    }
}

/// Moves the workspace to a folder (root-implemented, see [`crate::hooks::Hooks::set_folder`]).
pub fn set_folder(app: &mut crate::app::App, path: PathBuf) -> iced::Task<crate::app::Message> { let set = crate::hooks::hooks(app).set_folder; set(app, path) }

/// The workspace folder chip (root-implemented, see [`crate::hooks::Hooks::folder_chip`]).
pub fn chip(app: &crate::app::App) -> iced::Element<'_, crate::app::Message> { (crate::hooks::hooks(app).folder_chip)(app) }
