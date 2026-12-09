//! The root command table; the command machinery lives in `omgui_ui_core::commands`.

use omgui_ui_core::commands::{Command, Table};
use omgui_ui_profiles::screens::appearance;
use omgui_ui_shell::shell::commands as shell;
#[cfg(test)]
use omgui_ui_core::commands::all;
#[cfg(test)]
use omgui_settings::app::Button;
#[cfg(test)]
use omgui_ui_core::shell::keymap::{Keymap, Platform};

// The palette inserts its keyboard reference after the first command group.
// Compose that group in product order without allocating at startup.
const RESTART: Command = Command::new(
    omgui_ui_settings::settings::updates::RESTART_COMMAND, "", "Commands",
    |app, _| crate::quit::restart(app),
);
const DESKTOP: &[Command] = &{
    let groups: &[&[Command]] = &[shell::COMMANDS, &[RESTART], appearance::COMMANDS, shell::NAVIGATION_COMMANDS];
    let mut rows = [RESTART; shell::COMMANDS.len() + 1 + appearance::COMMANDS.len() + shell::NAVIGATION_COMMANDS.len()];
    let (mut group, mut offset) = (0, 0);
    while group < groups.len() {
        let commands = groups[group];
        rows.split_at_mut(offset).1.split_at_mut(commands.len()).0.copy_from_slice(commands);
        offset += commands.len();
        group += 1;
    }
    rows
};

pub const ALL: Table = &[
    DESKTOP,
    omgui_ui_chat::chat::COMMANDS,
    omgui_ui_lifecycle::sessions::COMMANDS,
    omgui_ui_lifecycle::sessions::branch::COMMANDS,
    omgui_ui_lifecycle::sessions::plan::COMMANDS,
    omgui_ui_lifecycle::sessions::transfer::COMMANDS,
    omgui_ui_decisions::decisions::COMMANDS,
    omgui_ui_jam::COMMANDS,
    omgui_ui_lifecycle::harness::COMMANDS,
    omgui_ui_settings::settings::models::COMMANDS,
    omgui_ui_settings::settings::agents::COMMANDS,
    omgui_ui_settings::settings::workflows::COMMANDS,
    omgui_ui_settings::settings::projects::COMMANDS,
    omgui_ui_settings::settings::peers::COMMANDS,
    omgui_ui_profiles::screens::profiles::COMMANDS,
    omgui_ui_settings::settings::updates::COMMANDS,
    omgui_ui_tools::tools::COMMANDS,
    omgui_ui_sandbox::sandbox::COMMANDS,
    omgui_ui_surfaces::surfaces::COMMANDS,
];

#[cfg(test)]
pub fn find(id: &str) -> Option<(&'static Command, &str)> { omgui_ui_core::commands::find(ALL, id) }

#[cfg(test)]
/// The built-in keymap plus per-profile button bindings (#489); see [`omgui_ui_core::commands::keymap`].
pub fn keymap(platform: Platform, buttons: &[Button]) -> (Keymap, Vec<String>) { omgui_ui_core::commands::keymap(ALL, platform, buttons) }

#[cfg(test)]
mod tests;
