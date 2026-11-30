//! One table of commands that run on [`App`]: the palette, the composer's `/` list and the keymap read it.

use iced::Task;
use iced::keyboard::Modifiers;

use crate::app::{App, Message};
use crate::shell::palette::{self, CommandId, Key, Keymap, Platform};

/// The palette section a command is listed under.
pub type Section = &'static str;

pub struct Command {
    /// An id ending in `.` takes the rest of a run id as its argument.
    pub id: &'static str,
    pub title: &'static str,
    pub section: Section,
    /// Default key bindings; [`palette::PRIMARY`] stands for Cmd on macOS and Ctrl elsewhere.
    pub keys: &'static [Key],
    /// The `/` name and its description in the composer's list.
    pub slash: Option<(&'static str, &'static str)>,
    /// Whether the palette lists the fixed row.
    pub shown: fn(&App) -> bool,
    /// Dynamic rows instead of the fixed one: id suffix and title.
    pub each: Option<fn(&App) -> Vec<(String, String)>>,
    pub run: fn(&mut App, &str) -> Task<Message>,
}

impl Command {
    pub const fn new(id: &'static str, title: &'static str, section: Section, run: fn(&mut App, &str) -> Task<Message>) -> Self {
        Self { id, title, section, keys: &[], slash: None, shown: |_| true, each: None, run }
    }
    pub const fn keys(self, keys: &'static [Key]) -> Self { Self { keys, ..self } }
    pub const fn slash(self, name: &'static str, description: &'static str) -> Self { Self { slash: Some((name, description)), ..self } }
    pub const fn shown(self, shown: fn(&App) -> bool) -> Self { Self { shown, ..self } }
    /// Run by id, key or `/` name only.
    pub const fn hidden(self) -> Self { Self { shown: |_| false, ..self } }
    /// Listed while a session is active.
    pub const fn session(self) -> Self { Self { shown: |app| app.live.active.is_some(), ..self } }
    pub const fn each(self, each: fn(&App) -> Vec<(String, String)>) -> Self { Self { each: Some(each), ..self } }

    /// The argument when `id` names this command.
    fn matches<'a>(&self, id: &'a str) -> Option<&'a str> {
        if self.id.ends_with('.') { id.strip_prefix(self.id) } else { (id == self.id).then_some("") }
    }
}

/// Every command, in palette order.
pub const ALL: &[&[Command]] = &[
    crate::app::COMMANDS,
    crate::sessions::COMMANDS,
    crate::sessions::branch::COMMANDS,
    crate::sessions::plan::COMMANDS,
    crate::sessions::transfer::COMMANDS,
    crate::sessions::agents::COMMANDS,
    crate::sessions::subagents::COMMANDS,
    crate::sessions::tree::COMMANDS,
    crate::decisions::COMMANDS,
    crate::settings::harness::COMMANDS,
    crate::settings::models::COMMANDS,
    crate::settings::agents::COMMANDS,
    crate::settings::workflows::COMMANDS,
    crate::settings::projects::COMMANDS,
    crate::settings::peers::COMMANDS,
    crate::settings::updates::COMMANDS,
    crate::tools::COMMANDS,
    crate::sandbox::COMMANDS,
    crate::surfaces::COMMANDS,
    crate::terminal::COMMANDS,
    crate::panels::files::COMMANDS,
    crate::panels::diff::COMMANDS,
    crate::usage::COMMANDS,
];

fn all() -> impl Iterator<Item = &'static Command> { ALL.iter().flat_map(|commands| commands.iter()) }

/// The command `id` names, with its argument: the exact id first, else the first prefix.
pub fn find(id: &str) -> Option<(&'static Command, &str)> {
    all().find(|c| c.id == id).map(|c| (c, "")).or_else(|| all().find_map(|c| c.matches(id).map(|arg| (c, arg))))
}

/// The command whose `/` name `text` types, with its trimmed arguments.
pub fn find_slash(text: &str) -> Option<(&'static Command, &str)> {
    let rest = text.trim().strip_prefix('/')?;
    let (name, args) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
    all().find(|c| c.slash.is_some_and(|(slash, _)| slash == name)).map(|c| (c, args.trim()))
}

/// Runs command `id`; an unknown one says so.
pub fn run(app: &mut App, id: &str) -> Task<Message> {
    match find(id) {
        Some((command, arg)) => (command.run)(app, arg),
        None => {
            app.notify(format!("Unknown command {id}"));
            Task::none()
        }
    }
}

/// The `/` rows the composer lists: name and description, each name once.
pub fn slash_rows() -> impl Iterator<Item = (&'static str, &'static str)> {
    let mut seen = Vec::new();
    all().filter_map(|c| c.slash).filter(move |(name, _)| (!seen.contains(name)).then(|| seen.push(*name)).is_some())
}

/// The palette's rows, each id once.
pub fn palette(app: &App) -> Vec<palette::Command> {
    let mut rows: Vec<palette::Command> = Vec::new();
    for c in all() {
        let listed: Vec<(CommandId, String)> = match c.each {
            Some(each) => each(app).into_iter().map(|(arg, title)| (CommandId::new(format!("{}{arg}", c.id)), title)).collect(),
            None if (c.shown)(app) => vec![(CommandId::from_static(c.id), c.title.to_owned())],
            None => Vec::new(),
        };
        for (id, title) in listed {
            if !rows.iter().any(|row| row.id == id) {
                rows.push(palette::Command::new(id, title, c.section));
            }
        }
    }
    rows
}

/// The keymap of every command's keys on `platform`, with Ctrl/Cmd+1…9 for `session.goto.<n>` and Ctrl/Cmd+Alt+1…9 for `panel.tab.<n>`.
pub fn keymap(platform: Platform) -> Keymap {
    let rows = all().flat_map(|c| c.keys.iter().map(|key| (CommandId::from_static(c.id), *key)));
    let digits = (1..=9u8).flat_map(|n| {
        let digit = palette::ChordKey::Char(char::from(b'0' + n));
        [
            (CommandId::new(format!("session.goto.{n}")), (digit, palette::PRIMARY)),
            (CommandId::new(format!("panel.tab.{n}")), (digit, palette::PRIMARY | Modifiers::ALT)),
        ]
    });
    Keymap::new(platform, rows.chain(digits))
}
