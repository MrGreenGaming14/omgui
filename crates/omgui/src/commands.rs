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
mod tests {
    use super::*;
    use iced::keyboard::{Modifiers, key::Named};
    use iced::keyboard;
    use iced::keyboard::Key as K;
    use iced::keyboard::key::{Code, Physical};
    use omgui_settings::app::Button;

    fn press(key: K, code: Code, modifiers: Modifiers) -> keyboard::Event {
        keyboard::Event::KeyPressed { modified_key: key.clone(), key, physical_key: Physical::Code(code), location: keyboard::Location::Standard, modifiers, text: None, repeat: false }
    }
    fn ch(c: &str, code: Code, m: Modifiers) -> keyboard::Event { press(K::Character(c.into()), code, m) }
    fn button(id: &str, keys: &str) -> Button {
        Button { id: id.to_owned(), label: id.to_owned(), icon: None, tooltip: None, keys: Some(keys.to_owned()), icon_only: false, steps: Vec::new(), script: None, file: None }
    }
    fn id(map: &Keymap, event: &keyboard::Event) -> Option<String> { map.resolve(event).map(|id| id.as_str().to_owned()) }

    #[test]
    fn keymap_resolves_primary_per_platform_and_cmd_stays_logo() {
        let buttons = [button("review", "primary+r"), button("hotkey", "cmd+t")];
        let (linux, reports) = keymap(Platform::Other, &buttons);
        assert!(reports.is_empty(), "{reports:?}");
        assert_eq!(id(&linux, &ch("r", Code::KeyR, Modifiers::CTRL)), Some("button.review".into()));
        assert_eq!(id(&linux, &ch("r", Code::KeyR, Modifiers::LOGO)), None);
        assert_eq!(id(&linux, &ch("t", Code::KeyT, Modifiers::LOGO)), Some("button.hotkey".into()));
        let (mac, _) = keymap(Platform::MacOs, &buttons);
        assert_eq!(id(&mac, &ch("r", Code::KeyR, Modifiers::LOGO)), Some("button.review".into()));
        assert_eq!(id(&mac, &ch("t", Code::KeyT, Modifiers::LOGO)), Some("button.hotkey".into()));
        let buttons = [button("review", "ctrl+shift+r")];
        let (map, reports) = keymap(Platform::Other, &buttons);
        assert!(reports.is_empty(), "{reports:?}");
        assert_eq!(id(&map, &ch("r", Code::KeyR, Modifiers::CTRL | Modifiers::SHIFT)), Some("button.review".into()));
        assert_eq!(id(&map, &ch("r", Code::KeyR, Modifiers::CTRL)), None);
    }

    #[test]
    fn keymap_builtin_wins_and_reports_clashes_and_invalid_shortcuts() {
        let (map, reports) = keymap(Platform::Other, &[button("clash", "ctrl+k")]);
        assert!(reports.iter().any(|r| r.contains("Button `clash`") && r.contains("already Command palette")), "{reports:?}");
        assert_eq!(id(&map, &ch("k", Code::KeyK, Modifiers::CTRL)), Some("palette.toggle".into()));
        let (map, reports) = keymap(Platform::Other, &[button("first", "shift+f1"), button("second", "shift+f1"), button("bad", "bogus")]);
        assert!(reports.iter().any(|r| r.contains("Button `second`") && r.contains("already Button: first")), "{reports:?}");
        assert!(reports.iter().any(|r| r.contains("Button `bad`") && r.contains("not a valid shortcut")), "{reports:?}");
        let event = press(K::Named(Named::F1), Code::F1, Modifiers::SHIFT);
        assert_eq!(id(&map, &event), Some("button.first".into()));
    }

    #[test]
    fn exact_ids_win_over_prefix_commands() {
        for c in all(ALL).filter(|c| !c.id.ends_with('.')) {
            assert_eq!(find(c.id).map(|(found, arg)| (found.id, arg)), Some((c.id, "")), "{}", c.id);
        }
    }
}
