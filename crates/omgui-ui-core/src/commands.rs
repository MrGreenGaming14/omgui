use std::collections::{BTreeSet, HashMap, HashSet};

use iced::Task;
use iced::keyboard::{Modifiers, key::Named};

use omgui_settings::app::Button;
use crate::app::{App, Message};
use crate::hooks::Hooks;
use crate::shell::keymap::{Chord, ChordKey, Key, Keymap, PRIMARY, Platform, parse_key_with};
use crate::shell::palette::{self, CommandId};

pub type Section = &'static str;

/// A command table: one slice per module that defines commands; the first is the root's own.
pub type Table = &'static [&'static [Command]];

#[derive(Clone, Copy)]
pub struct Command {
    pub id: &'static str,
    pub title: &'static str,
    pub section: Section,
    pub keys: &'static [Key],
    pub slash: Option<(&'static str, &'static str)>,
    /// Only offered and dispatched while this holds; it then runs mid-turn instead of queueing.
    pub when: Option<fn(&App) -> bool>,
    pub shown: fn(&App) -> bool,
    /// A `/`-only row: never in the palette, always in the slash list.
    pub slash_only: bool,
    /// Prefer omp's own `/` command over this wrapper when a session advertises it.
    pub native: bool,
    pub each: Option<fn(&App) -> Vec<(String, String)>>,
    pub run: fn(&mut App, &str) -> Task<Message>,
}

impl Command {
    pub const fn new(id: &'static str, title: &'static str, section: Section, run: fn(&mut App, &str) -> Task<Message>) -> Self {
        Self { id, title, section, keys: &[], slash: None, when: None, shown: |_| true, slash_only: false, native: false, each: None, run }
    }
    pub const fn keys(self, keys: &'static [Key]) -> Self { Self { keys, ..self } }
    pub const fn slash(self, name: &'static str, description: &'static str) -> Self { Self { slash: Some((name, description)), ..self } }
    pub const fn when(self, when: fn(&App) -> bool) -> Self { Self { when: Some(when), ..self } }
    pub const fn shown(self, shown: fn(&App) -> bool) -> Self { Self { shown, ..self } }
    pub const fn hidden(self) -> Self { Self { shown: |_| false, ..self } }
    pub const fn slash_only(self) -> Self { Self { shown: |_| false, slash_only: true, ..self } }
    pub const fn native(self) -> Self { Self { native: true, ..self } }
    pub const fn each(self, each: fn(&App) -> Vec<(String, String)>) -> Self { Self { each: Some(each), ..self } }

    fn matches<'a>(&self, id: &'a str) -> Option<&'a str> {
        if self.id.ends_with('.') { id.strip_prefix(self.id) } else { (id == self.id).then_some("") }
    }
}

/// Every command in `table`, in table order.
pub fn all(table: Table) -> impl Iterator<Item = &'static Command> { table.iter().flat_map(|commands| commands.iter()) }

/// The command table the root registered in [`Hooks`].
pub fn table(app: &App) -> Table { app.state::<Hooks>().commands }

pub fn find(table: Table, id: &str) -> Option<(&'static Command, &str)> {
    all(table).find(|c| c.id == id).map(|c| (c, "")).or_else(|| all(table).find_map(|c| c.matches(id).map(|arg| (c, arg))))
}

pub fn find_slash_where(table: Table, text: &str, available: impl Fn(&Command) -> bool) -> Option<(&'static Command, &str)> {
    let rest = text.trim().strip_prefix('/')?;
    let (name, args) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
    all(table).find(|c| c.slash.is_some_and(|(slash, _)| slash == name) && available(c)).map(|c| (c, args.trim()))
}

/// Whether a `/` name is offered for this app state: `/`-only rows always are, the rest follow `shown`.
fn slash_offered(app: &App, c: &Command) -> bool { c.slash.is_some() && (c.slash_only || (c.shown)(app)) }

pub fn find_slash<'a>(app: &App, text: &'a str) -> Option<(&'static Command, &'a str)> {
    find_slash_where(table(app), text, |c| slash_offered(app, c) && c.when.is_none_or(|when| when(app)))
}

pub fn is_slash(table: Table, text: &str) -> bool { find_slash_where(table, text, |c| c.slash.is_some()).is_some() }

pub fn run(app: &mut App, id: &str) -> Task<Message> {
    match find(table(app), id) {
        Some((command, arg)) => (command.run)(app, arg),
        None => unknown(app, id, ""),
    }
}

pub fn unknown(app: &mut App, prefix: &str, arg: &str) -> Task<Message> {
    app.notify(format!("Unknown command {prefix}{arg}"));
    Task::none()
}

pub fn slash_rows(app: &App) -> impl Iterator<Item = (&'static Command, &'static str, &'static str)> + '_ {
    let mut seen = BTreeSet::new();
    all(table(app)).filter(move |c| slash_offered(app, c) && c.when.is_none_or(|when| when(app)))
        .filter_map(move |c| c.slash.filter(|(name, _)| seen.insert(*name)).map(|(name, about)| (c, name, about)))
}

pub const KEYS_SECTION: &str = "Keyboard shortcuts";

pub fn palette(app: &App) -> Vec<palette::Command> {
    let keymap = &app.shell.keymap;
    let mut seen = HashSet::new();
    let mut rows: Vec<palette::Command> = Vec::new();
    let table = table(app);
    for c in all(table) {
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
    let at = rows.iter().position(|row| !table.first().is_some_and(|own| own.iter().any(|own| row.id.as_str().starts_with(own.id)))).unwrap_or(rows.len());
    rows.splice(at..at, reference_keys(keymap));
    rows
}

pub fn reference_keys(keymap: &Keymap) -> Vec<palette::Command> {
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
pub fn keymap(table: Table, platform: Platform, buttons: &[Button]) -> (Keymap, Vec<String>) {
    let mut map = Keymap::new(platform, base_bindings(table));
    let mut titles: HashMap<Chord, String> = map.bindings().map(|(chord, id)| (*chord, command_title(table, id))).collect();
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

pub fn base_bindings(table: Table) -> impl Iterator<Item = (CommandId, Key)> {
    let rows = all(table).flat_map(|c| c.keys.iter().map(|key| (CommandId::from_static(c.id), *key)));
    let digits = (1..=9u8).flat_map(|n| {
        let digit = ChordKey::Char(char::from(b'0' + n));
        [
            (CommandId::new(format!("session.goto.{n}")), (digit, PRIMARY)),
            (CommandId::new(format!("panel.tab.{n}")), (digit, PRIMARY | Modifiers::ALT)),
        ]
    });
    rows.chain(digits)
}

pub fn command_title(table: Table, id: &CommandId) -> String {
    find(table, id.as_str()).map_or_else(|| id.as_str().to_owned(), |(command, _)| command.title.to_owned())
}
