//! Public contracts and the Rhai action-collection engine (#488).

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;

use serde::Serialize;
use serde::ser::{SerializeStruct, Serializer};
use sha2::{Digest as Sha256Digest, Sha256};

use omgui_settings::app::{Button, TileDef};
use rhai::{Array, Dynamic, Engine, EvalAltResult, Position, Scope};

use crate::steps::{is_nested_button, parse_step, resolve_script_file};

/// The maximum number of actions a single run may collect (#488).
pub const MAX_ACTIONS: usize = 64;

/// A single collected action, in the order it was produced.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// Run a palette command, e.g. `session.new`.
    Command(String),
    Prompt(String),
    Insert(String),
    Shell(String),
    Open(String),
    Close(String),
    Focus(String),
    Theme(String),
    Profile(String),
    Set(String, String),
    Notify(String),
    Copy(String),
}

impl Action {
    /// The wire kind for the Electron host (`lowerCamelCase`).
    pub fn kind(&self) -> &'static str {
        match self {
            Action::Command(_) => "command",
            Action::Prompt(_) => "prompt",
            Action::Insert(_) => "insert",
            Action::Shell(_) => "shell",
            Action::Open(_) => "open",
            Action::Close(_) => "close",
            Action::Focus(_) => "focus",
            Action::Theme(_) => "theme",
            Action::Profile(_) => "profile",
            Action::Set(..) => "set",
            Action::Notify(_) => "notify",
            Action::Copy(_) => "copy",
        }
    }
}

impl Serialize for Action {
    /// `{kind, value}` for unary actions and commands, `{kind: "set", key, value}`
    /// otherwise. This is the shared button-action tuple both frontends consume.
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if let Action::Set(key, value) = self {
            let mut action = serializer.serialize_struct("ButtonAction", 3)?;
            action.serialize_field("kind", "set")?;
            action.serialize_field("key", key)?;
            action.serialize_field("value", value)?;
            return action.end();
        }
        let value = match self {
            Action::Command(value)
            | Action::Prompt(value)
            | Action::Insert(value)
            | Action::Shell(value)
            | Action::Open(value)
            | Action::Close(value)
            | Action::Focus(value)
            | Action::Theme(value)
            | Action::Profile(value)
            | Action::Notify(value)
            | Action::Copy(value) => value,
            Action::Set(..) => unreachable!("handled above"),
        };
        let mut action = serializer.serialize_struct("ButtonAction", 2)?;
        action.serialize_field("kind", self.kind())?;
        action.serialize_field("value", value)?;
        action.end()
    }
}

/// Rhai functions and step prefixes that map to a single-text action.
pub const UNARY_ACTIONS: &[(&str, fn(String) -> Action)] = &[
    ("prompt", Action::Prompt),
    ("insert", Action::Insert),
    ("shell", Action::Shell),
    ("open", Action::Open),
    ("close", Action::Close),
    ("focus", Action::Focus),
    ("theme", Action::Theme),
    ("profile", Action::Profile),
    ("notify", Action::Notify),
    ("copy", Action::Copy),
];

/// A compiled button program: pre-parsed steps or a Rhai script with its approval digest (#490).
#[derive(Clone, Debug)]
pub enum Program {
    Steps { actions: Vec<Action>, digest: String },
    Script { ast: rhai::AST, digest: String },
}

/// The read-only execution context exposed to scripts as the `ctx` object.
#[derive(Clone, Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Context {
    /// The active session id, or none.
    #[serde(default)]
    pub session: Option<String>,
    /// Whether the active session is busy.
    pub busy: bool,
    /// The active project id, or none.
    #[serde(default)]
    pub project: Option<String>,
    pub cwd: String,
    pub profile: String,
    pub theme: String,
    /// The ids of the tiles shown in the layout.
    pub tiles: Vec<String>,
    /// The composer text.
    pub draft: String,
}

/// Compiles one of `steps`/`script`/`file` (regular file under `profile_dir/scripts/`, no symlinks) into a [`Program`] (#488, #490).
pub fn compile(button: &Button, profile_dir: &Path) -> Result<Program, String> {
    let has_steps = !button.steps.is_empty();
    let script = button.script.as_deref().unwrap_or("");
    let has_script = !script.trim().is_empty();
    let has_file = button.file.is_some();

    match (has_steps, has_script, has_file) {
        (false, false, false) => Err("exactly one of steps, script, or file must be set".into()),
        (true, true, _) | (true, _, true) | (_, true, true) => {
            Err("only one of steps, script, or file may be set".into())
        }
        (true, false, false) => {
            check_action_limit(button.steps.len())?;
            let mut actions = Vec::with_capacity(button.steps.len());
            for step in &button.steps {
                actions.push(parse_step(step)?);
            }
            Ok(Program::Steps { actions, digest: digest(DigestMode::Steps, &button.id, button.steps.iter().map(String::as_bytes)) })
        }
        (false, true, false) => {
            let ast = compile_script(script)?;
            Ok(Program::Script { ast, digest: digest(DigestMode::Inline, &button.id, std::iter::once(script.as_bytes())) })
        }
        (false, false, true) => {
            let path = resolve_script_file(button.file.as_ref().expect("file present"), profile_dir)?;
            let src = std::fs::read_to_string(&path)
                .map_err(|e| format!("cannot read script file {}: {e}", path.display()))?;
            let ast = compile_script(&src)?;
            Ok(Program::Script { ast, digest: digest(DigestMode::File, &button.id, std::iter::once(src.as_bytes())) })
        }
    }
}

impl Program {
    /// The canonical SHA-256 hex digest of the exact source this program was
    /// compiled from (#490): the format/version tag, mode, button id, and
    /// source parts in order.
    pub fn digest(&self) -> &str {
        match self {
            Program::Steps { digest, .. } | Program::Script { digest, .. } => digest,
        }
    }

    /// Collects the actions for one run against `ctx`.
    ///
    /// A run is all-or-nothing: if a script is rejected (nested button
    /// reference, action-cap overflow, ctx access violation, any error),
    /// no actions are returned and the error is `Err`.
    pub fn actions(&self, ctx: Context) -> Result<Vec<Action>, String> {
        match self {
            Program::Steps { actions, .. } => {
                check_action_limit(actions.len())?;
                Ok(actions.clone())
            }
            Program::Script { ast, .. } => {
                let collector = Collector::new();
                let engine = base_engine(collector.clone());
                let mut scope = Scope::new();
                scope.push_constant("ctx", ctx);
                engine.run_ast_with_scope(&mut scope, ast).map_err(|mut e| fmt_eval(&mut e))?;
                collector.finish()
            }
        }
    }
}
/// Format/version tag for the canonical approval-digest encoding (#490).
const DIGEST_DOMAIN: &[u8] = b"omp-gui:script:v1";

// Stable on-disk approval encoding; do not change discriminants.
#[repr(u8)]
enum DigestMode { Steps = 0, Inline = 1, File = 2, Tile = 3 }

/// Canonical SHA-256 hex digest of a tile: its definition (as TOML) and script source,
/// so approvals lapse when either the script or its declared capabilities change.
pub fn tile_digest(def: &TileDef, source: &[u8]) -> String {
    // Validated defs always encode; Debug is a deterministic fallback for anything else.
    let canonical = toml::to_string(def).unwrap_or_else(|_| format!("{def:?}"));
    digest(DigestMode::Tile, &def.id, [canonical.as_bytes(), source].into_iter())
}

/// Canonical SHA-256 hex digest of a button's compiled source (#490).
fn digest<'a>(mode: DigestMode, id: &str, parts: impl ExactSizeIterator<Item = &'a [u8]>) -> String {
    let mut hasher = Sha256::new();
    hasher.update(DIGEST_DOMAIN);
    hasher.update([mode as u8]);
    hasher.update((id.len() as u64).to_le_bytes());
    hasher.update(id.as_bytes());
    hasher.update((parts.len() as u64).to_le_bytes());
    for part in parts {
        hasher.update((part.len() as u64).to_le_bytes());
        hasher.update(part);
    }
    use std::fmt::Write;
    let mut hex = String::with_capacity(64);
    for b in hasher.finalize() {
        write!(hex, "{b:02x}").expect("writing to a String cannot fail");
    }
    hex
}

fn check_action_limit(count: usize) -> Result<(), String> {
    if count > MAX_ACTIONS {
        return Err("too many actions".into());
    }
    Ok(())
}

fn compile_script(src: &str) -> Result<rhai::AST, String> {
    let engine = base_engine(Collector::new());
    engine.compile(src).map_err(fmt_parse)
}

/// Formats a Rhai runtime error, appending the line when available.
fn fmt_eval(e: &mut EvalAltResult) -> String {
    let position = e.take_position();
    with_line(e, position)
}

/// Formats a Rhai parse error, appending the line when available.
fn fmt_parse(e: rhai::ParseError) -> String {
    with_line(e.err_type(), e.position())
}

fn with_line(message: impl std::fmt::Display, position: Position) -> String {
    match position.line() {
        Some(line) => format!("{message} (line {line})"),
        None => message.to_string(),
    }
}

/// Rejections survive a Rhai `catch`, including overflow in `print`.
#[derive(Clone)]
struct Collector(Rc<RefCell<Result<Vec<Action>, &'static str>>>);

impl Collector {
    fn new() -> Self {
        Self(Rc::new(RefCell::new(Ok(Vec::new()))))
    }

    fn finish(&self) -> Result<Vec<Action>, String> {
        self.0.borrow_mut().as_mut().map(std::mem::take).map_err(|e| e.to_string())
    }

    fn push(&self, make: impl FnOnce() -> Action) -> Result<(), Box<EvalAltResult>> {
        let mut state = self.0.borrow_mut();
        match &mut *state {
            Ok(actions) if actions.len() < MAX_ACTIONS => actions.push(make()),
            Ok(_) => {
                *state = Err("too many actions");
                return Err(runtime_error("too many actions"));
            }
            Err(reason) => return Err(runtime_error(reason)),
        }
        Ok(())
    }

    fn push_run(&self, id: &str) -> Result<(), Box<EvalAltResult>> {
        if is_nested_button(id) {
            let reason = "nested button reference is not allowed";
            *self.0.borrow_mut() = Err(reason);
            return Err(runtime_error(reason));
        }
        self.push(|| Action::Command(id.to_string()))
    }
}

fn runtime_error(reason: &str) -> Box<EvalAltResult> {
    EvalAltResult::ErrorRuntime(reason.into(), Position::NONE).into()
}

fn register_context(engine: &mut Engine) {
    // A constant Rhai map still permits inserting missing keys.
    engine.register_type::<Context>();
    engine.register_get("session", |c: &mut Context| c.session.clone().map_or(Dynamic::UNIT, Dynamic::from));
    engine.register_get("project", |c: &mut Context| c.project.clone().map_or(Dynamic::UNIT, Dynamic::from));
    engine.register_get("busy", |c: &mut Context| c.busy);
    engine.register_get("cwd", |c: &mut Context| c.cwd.clone());
    engine.register_get("profile", |c: &mut Context| c.profile.clone());
    engine.register_get("theme", |c: &mut Context| c.theme.clone());
    engine.register_get("tiles", |c: &mut Context| -> Array {
        c.tiles.iter().cloned().map(Dynamic::from).collect()
    });
    engine.register_get("draft", |c: &mut Context| c.draft.clone());
}

/// Builds a configured engine with the typed action API registered (#488).
fn base_engine(collector: Collector) -> Engine {
    let mut engine = Engine::new();
    engine.set_max_operations(200_000);
    engine.set_max_call_levels(32);
    engine.set_max_string_size(1 << 20);
    engine.set_max_array_size(10_000);
    engine.set_max_map_size(10_000);

    register_context(&mut engine);

    let c = collector.clone();
    engine.register_fn("run", move |id: &str| c.push_run(id));

    for &(name, make) in UNARY_ACTIONS {
        let c = collector.clone();
        engine.register_fn(name, move |t: &str| c.push(|| make(t.to_string())));
    }

    let c = collector.clone();
    engine.register_fn("set", move |key: &str, value: &str| {
        c.push(|| Action::Set(key.to_string(), value.to_string()))
    });

    // `print` maps to `notify`; `debug` is silenced (no direct I/O).
    engine.on_print(move |s: &str| {
        let _ = collector.push(|| Action::Notify(s.to_string()));
    });
    engine.on_debug(|_, _, _| {});

    engine
}
