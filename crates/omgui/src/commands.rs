use crate::sessions::StateAccess as _;
use std::collections::{BTreeSet, HashMap, HashSet};

use iced::Task;
use iced::keyboard::{Modifiers, key::Named};

use omgui_settings::app::Button;
use crate::app::{App, Message};
use crate::shell::keymap::{Chord, ChordKey, Key, Keymap, PRIMARY, Platform, parse_key_with};
use crate::shell::palette::{self, CommandId};


pub type Section = &'static str;

pub struct Command {
    pub id: &'static str,
    pub title: &'static str,
    pub section: Section,
    pub keys: &'static [Key],
    pub slash: Option<(&'static str, &'static str)>,
    /// Only offered and dispatched while this holds; it then runs mid-turn instead of queueing.
    pub when: Option<fn(&App) -> bool>,
    pub shown: fn(&App) -> bool,
    pub each: Option<fn(&App) -> Vec<(String, String)>>,
    pub run: fn(&mut App, &str) -> Task<Message>,
}

impl Command {
    pub const fn new(id: &'static str, title: &'static str, section: Section, run: fn(&mut App, &str) -> Task<Message>) -> Self {
        Self { id, title, section, keys: &[], slash: None, when: None, shown: |_| true, each: None, run }
    }
    pub const fn keys(self, keys: &'static [Key]) -> Self { Self { keys, ..self } }
    pub const fn slash(self, name: &'static str, description: &'static str) -> Self { Self { slash: Some((name, description)), ..self } }
    pub const fn when(self, when: fn(&App) -> bool) -> Self { Self { when: Some(when), ..self } }
    pub const fn shown(self, shown: fn(&App) -> bool) -> Self { Self { shown, ..self } }
    pub const fn hidden(self) -> Self { Self { shown: |_| false, ..self } }
    pub const fn session(self) -> Self { Self { shown: |app| app.sessions().active.is_some(), ..self } }
    pub const fn each(self, each: fn(&App) -> Vec<(String, String)>) -> Self { Self { each: Some(each), ..self } }

    fn matches<'a>(&self, id: &'a str) -> Option<&'a str> {
        if self.id.ends_with('.') { id.strip_prefix(self.id) } else { (id == self.id).then_some("") }
    }
}

pub const ALL: &[&[Command]] = &[
    crate::app::COMMANDS,
    crate::chat::COMMANDS,
    crate::sessions::COMMANDS,
    crate::sessions::branch::COMMANDS,
    crate::sessions::plan::COMMANDS,
    crate::sessions::transfer::COMMANDS,
    crate::decisions::COMMANDS,
    crate::settings::harness::COMMANDS,
    crate::settings::models::COMMANDS,
    crate::settings::agents::COMMANDS,
    crate::settings::workflows::COMMANDS,
    crate::settings::projects::COMMANDS,
    crate::settings::peers::COMMANDS,
    crate::settings::profiles::COMMANDS,
    crate::settings::updates::COMMANDS,
    crate::tools::COMMANDS,
    crate::sandbox::COMMANDS,
    crate::surfaces::COMMANDS,
];

fn all() -> impl Iterator<Item = &'static Command> { ALL.iter().flat_map(|commands| commands.iter()) }

pub fn find(id: &str) -> Option<(&'static Command, &str)> {
    all().find(|c| c.id == id).map(|c| (c, "")).or_else(|| all().find_map(|c| c.matches(id).map(|arg| (c, arg))))
}

fn find_slash_where(text: &str, available: impl Fn(&Command) -> bool) -> Option<(&'static Command, &str)> {
    let rest = text.trim().strip_prefix('/')?;
    let (name, args) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
    all().find(|c| c.slash.is_some_and(|(slash, _)| slash == name) && available(c)).map(|c| (c, args.trim()))
}

pub fn find_slash<'a>(app: &App, text: &'a str) -> Option<(&'static Command, &'a str)> {
    find_slash_where(text, |c| c.when.is_none_or(|when| when(app)))
}

pub fn is_slash(text: &str) -> bool { find_slash_where(text, |_| true).is_some() }

pub fn run(app: &mut App, id: &str) -> Task<Message> {
    match find(id) {
        Some((command, arg)) => (command.run)(app, arg),
        None => unknown(app, id, ""),
    }
}

pub fn unknown(app: &mut App, prefix: &str, arg: &str) -> Task<Message> {
    app.notify(format!("Unknown command {prefix}{arg}"));
    Task::none()
}

pub fn slash_rows(app: &App) -> impl Iterator<Item = (&'static str, &'static str)> + '_ {
    let mut seen = BTreeSet::new();
    all().filter(|c| c.when.is_none_or(|when| when(app))).filter_map(move |c| c.slash.filter(|(name, _)| seen.insert(*name)))
}

const KEYS_SECTION: &str = "Keyboard shortcuts";

pub fn palette(app: &App) -> Vec<palette::Command> {
    let keymap = &app.shell.keymap;
    let mut seen = HashSet::new();
    let mut rows: Vec<palette::Command> = Vec::new();
    for c in all() {
        let listed: Vec<(CommandId, String)> = match c.each {
            Some(each) => each(app).into_iter().map(|(arg, title)| (CommandId::new(format!("{}{arg}", c.id)), title)).collect(),
            None if (c.shown)(app) => vec![(CommandId::from_static(c.id), c.title.to_owned())],
            None => Vec::new(),
        };
        for (id, title) in listed {
            if seen.insert(id.clone()) {
                rows.push(palette::Command::new(id, title, c.section));
            }
        }
    }
    for row in &mut rows {
        let bound = match row.id.as_str().strip_prefix(crate::shell::TAB_COMMAND) {
            Some(tab) => app.shell.tiles.dock_tabs().iter().position(|shown| shown == tab).map(|i| CommandId::new(format!("panel.tab.{}", i + 1))),
            None => Some(row.id.clone()),
        };
        row.keys = bound.and_then(|id| keymap.chord_for(&id)).map(|chord| chord.label(keymap.platform()));
    }
    let at = rows.iter().position(|row| !crate::app::COMMANDS.iter().any(|own| row.id.as_str().starts_with(own.id))).unwrap_or(rows.len());
    rows.splice(at..at, reference_keys(keymap));
    rows
}

fn reference_keys(keymap: &Keymap) -> Vec<palette::Command> {
    let platform = keymap.platform();
    let primary = platform.primary();
    let none = Modifiers::empty();
    let label = |key: Named, modifiers| Chord::named(key, modifiers).label(platform);
    let (escape, enter, tab) = (label(Named::Escape, none), label(Named::Enter, none), label(Named::Tab, none));
    let (up, down) = (label(Named::ArrowUp, none), label(Named::ArrowDown, none));
    let range = |modifiers| format!("{}–9", Chord::char('1', modifiers).label(platform));
    let undo = format!("{} {}", Chord::char('z', primary).label(platform), Chord::char('z', primary | Modifiers::SHIFT).label(platform));
    let rows = [
        ("close", "Close the palette or a screen, dismiss the focused prompt", escape.clone()),
        ("prompt.pick", "Prompt card: pick option 1 to 9", "1–9".to_owned()),
        ("prompt.confirm", "Prompt card: confirm the pick", enter.clone()),
        ("composer.send", "Composer: send", enter.clone()),
        ("composer.newline", "Composer: new line", label(Named::Enter, Modifiers::SHIFT)),
        ("composer.undo", "Composer: undo, redo", undo),
        ("composer.popup", "Composer: move in the / and @ lists, accept", format!("{up} {down} {tab}")),
        ("palette", "Palette: move, run, close", format!("{up} {down} {enter} {escape}")),
        ("session.goto", "Go to session 1 to 9 in the sidebar", range(primary)),
        ("panel.tab", "Show dock tab 1 to 9", range(primary | Modifiers::ALT)),
    ];
    rows.into_iter().map(|(id, title, keys)| palette::Command::new(CommandId::new(format!("keys.{id}")), title, KEYS_SECTION).keys(keys).enabled(false)).collect()
}

/// The built-in keymap plus per-profile button bindings (#489). Built-ins win
/// over buttons; among buttons the first duplicate wins. Returns the keymap
/// and notices for invalid shortcuts and clashes.
pub fn keymap(platform: Platform, buttons: &[Button]) -> (Keymap, Vec<String>) {
    let mut map = Keymap::new(platform, base_bindings());
    let mut titles: HashMap<Chord, String> = map.bindings().map(|(chord, id)| (*chord, command_title(id))).collect();
    let mut reports = Vec::new();
    for button in buttons {
        let Some(keys) = button.keys.as_deref() else { continue };
        let Some(key) = parse_key_with(keys, platform.primary()) else {
            reports.push(format!("Button `{}`: {keys} is not a valid shortcut", button.id));
            continue;
        };
        let chord = Chord::new(key.0, key.1);
        if let Some(title) = titles.get(&chord) {
            reports.push(format!("Button `{}`: {keys} is already {title}", button.id));
            continue;
        }
        let id = CommandId::new(format!("button.{}", button.id));
        titles.insert(chord, format!("Button: {}", button.label));
        map.bind_raw(chord, id);
    }
    (map, reports)
}

fn base_bindings() -> impl Iterator<Item = (CommandId, Key)> {
    let rows = all().flat_map(|c| c.keys.iter().map(|key| (CommandId::from_static(c.id), *key)));
    let digits = (1..=9u8).flat_map(|n| {
        let digit = ChordKey::Char(char::from(b'0' + n));
        [
            (CommandId::new(format!("session.goto.{n}")), (digit, PRIMARY)),
            (CommandId::new(format!("panel.tab.{n}")), (digit, PRIMARY | Modifiers::ALT)),
        ]
    });
    rows.chain(digits)
}

fn command_title(id: &CommandId) -> String {
    find(id.as_str()).map_or_else(|| id.as_str().to_owned(), |(command, _)| command.title.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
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
        for c in all().filter(|c| !c.id.ends_with('.')) {
            assert_eq!(find(c.id).map(|(found, arg)| (found.id, arg)), Some((c.id, "")), "{}", c.id);
        }
    }
}
