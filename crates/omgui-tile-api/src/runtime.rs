//! The Rhai binding: a compiled tile script and its four entry points.

use std::collections::{BTreeSet, HashSet};
use std::rc::Rc;

use rhai::{Array, CallFnOptions, Dynamic, Engine, EvalAltResult, ImmutableString, Map as RMap, Position, Scope, AST};
use serde_json::{Map, Number, Value};

use crate::catalog::{self, cap_name, check, short, CallSpec, Helper, EFFECTS, NODES, SUBS};
use crate::contract::{Capability, Ctx, Effect, Event, Limits, Node, Sub, Update};

/// A compiled tile script; cheap to clone.
#[derive(Clone)]
pub struct Tile {
    api: u32,
    limits: &'static Limits,
    caps: BTreeSet<Capability>,
    inner: Rc<(Engine, AST)>,
}

impl std::fmt::Debug for Tile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Tile").field("api", &self.api).field("caps", &self.caps).finish_non_exhaustive()
    }
}

const ENTRY: &[(&str, usize, bool)] = &[("init", 2, true), ("view", 2, true), ("update", 3, true), ("subscriptions", 2, false)];

impl Tile {
    pub fn compile(api: u32, source: &str, caps: &BTreeSet<Capability>) -> Result<Tile, String> {
        let limits = catalog::limits(api).ok_or_else(|| format!("unsupported tile api {api}"))?;
        let engine = engine(limits);
        let ast = engine.compile(source).map_err(|e| with_line(e.err_type(), e.position()))?;
        for (name, arity, needed) in ENTRY {
            let found = ast.iter_functions().find(|f| f.name == *name);
            match found {
                Some(f) if f.params.len() != *arity => {
                    return Err(format!("{name} must take {arity} parameters, got {}", f.params.len()))
                }
                None if *needed => return Err(format!("missing fn {name}")),
                _ => {}
            }
        }
        Ok(Tile { api, limits, caps: caps.clone(), inner: Rc::new((engine, ast)) })
    }

    pub fn api(&self) -> u32 {
        self.api
    }

    pub fn init(&self, params: &Value, saved: Option<&Value>) -> Result<Value, String> {
        let saved = saved.map_or(Dynamic::UNIT, to_dynamic);
        let state = self.call("init", (to_dynamic(params), saved))?;
        self.check_state(state).map_err(|e| format!("init: {e}"))
    }

    pub fn view(&self, state: &Value, ctx: &Ctx) -> Result<Node, String> {
        let value = self.call("view", (to_dynamic(state), ctx_dynamic(ctx)))?;
        let node = to_node(&value).map_err(|e| format!("view: {e}"))?;
        catalog::validate_node(self.api, &node).map_err(|e| format!("view: {e}"))?;
        Ok(node)
    }

    pub fn update(&self, state: &Value, event: &Event, ctx: &Ctx) -> Result<Update, String> {
        let event = serde_json::to_value(event).map_err(|e| e.to_string())?;
        let out = self.call("update", (to_dynamic(state), to_dynamic(&event), ctx_dynamic(ctx)))?;
        let (state, effects) = match out {
            Value::Object(mut map) if map.len() == 2 && map.contains_key("state") && map.contains_key("effects") => {
                (map.remove("state").unwrap_or_default(), map.remove("effects").unwrap_or_default())
            }
            state => (state, Value::Array(Vec::new())),
        };
        let effects = self.effects(effects).map_err(|e| format!("update: {e}"))?;
        let state = self.check_state(state).map_err(|e| format!("update: {e}"))?;
        Ok(Update { state, effects })
    }

    pub fn subscriptions(&self, state: &Value, ctx: &Ctx) -> Result<Vec<Sub>, String> {
        if !self.inner.1.iter_functions().any(|f| f.name == "subscriptions") {
            return Ok(Vec::new());
        }
        let out = self.call("subscriptions", (to_dynamic(state), ctx_dynamic(ctx)))?;
        self.subs(out).map_err(|e| format!("subscriptions: {e}"))
    }

    fn call(&self, name: &str, args: impl rhai::FuncArgs) -> Result<Value, String> {
        let (engine, ast) = &*self.inner;
        let options = CallFnOptions::new().eval_ast(false).rewind_scope(true);
        let out: Dynamic = engine
            .call_fn_with_options(options, &mut Scope::new(), ast, name, args)
            .map_err(|mut e| format!("{name}: {}", fmt_eval(&mut e)))?;
        // Leave room for the host's enclosing JSON record.
        to_value(&out, self.limits.expr_depth - 1).map_err(|e| format!("{name}: returned {e}"))
    }

    fn check_state(&self, state: Value) -> Result<Value, String> {
        let bytes = serde_json::to_vec(&state).map_err(|e| e.to_string())?.len();
        if bytes > self.limits.state_bytes {
            return Err(format!("state is {bytes} bytes, limit {}", self.limits.state_bytes));
        }
        Ok(state)
    }

    fn effects(&self, value: Value) -> Result<Vec<Effect>, String> {
        let Value::Array(items) = value else { return Err(format!("effects must be an array, got {}", short(&value))) };
        if items.len() > self.limits.effects {
            return Err(format!("{} effects, limit {}", items.len(), self.limits.effects));
        }
        items
            .into_iter()
            .enumerate()
            .map(|(i, item)| {
                let spec = self.call_spec(EFFECTS, "effect", &item).map_err(|e| format!("effects[{i}]: {e}"))?;
                if spec.name == "read_file" {
                    check_path(item["path"].as_str().unwrap_or_default()).map_err(|e| format!("effects[{i}]: {e}"))?;
                }
                serde_json::from_value(item).map_err(|e| format!("effects[{i}]: {e}"))
            })
            .collect()
    }

    fn subs(&self, value: Value) -> Result<Vec<Sub>, String> {
        let Value::Array(items) = value else { return Err(format!("must return an array, got {}", short(&value))) };
        if items.len() > self.limits.subscriptions {
            return Err(format!("{} subscriptions, limit {}", items.len(), self.limits.subscriptions));
        }
        let mut ids = HashSet::new();
        items
            .into_iter()
            .enumerate()
            .map(|(i, item)| {
                let at = |e: String| format!("[{i}]: {e}");
                let spec = self.call_spec(SUBS, "sub", &item).map_err(at)?;
                if !ids.insert(item["id"].as_str().unwrap_or_default().to_string()) {
                    return Err(at(format!("duplicate id {:?}", item["id"])));
                }
                match spec.name {
                    "timer" if item["ms"].as_u64().unwrap_or(0) < self.limits.timer_min_ms => {
                        return Err(at(format!("timer below {} ms", self.limits.timer_min_ms)))
                    }
                    "watch" => check_path(item["path"].as_str().unwrap_or_default()).map_err(at)?,
                    _ => {}
                }
                serde_json::from_value(item).map_err(|e| at(e.to_string()))
            })
            .collect()
    }

    /// Finds the spec named by `item[tag]`, checks its fields exactly and the
    /// tile's capabilities.
    fn call_spec(&self, specs: &'static [CallSpec], tag: &str, item: &Value) -> Result<&'static CallSpec, String> {
        let map = item.as_object().ok_or_else(|| format!("expected object, got {}", short(item)))?;
        let name = map.get(tag).and_then(Value::as_str).ok_or_else(|| format!("missing {tag:?}"))?;
        let spec = specs.iter().find(|s| s.name == name).ok_or_else(|| format!("unknown {tag} {name:?}"))?;
        for (key, value) in map.iter().filter(|(k, _)| *k != tag) {
            let (_, ty) =
                spec.fields.iter().find(|(f, _)| f == key).ok_or_else(|| format!("{name}: unknown field {key:?}"))?;
            check(*ty, value).map_err(|e| format!("{name}: {key}: {e}"))?;
        }
        if let Some((field, _)) = spec.fields.iter().find(|(f, _)| !map.contains_key(*f)) {
            return Err(format!("{name}: missing {field:?}"));
        }
        match spec.cap {
            Some(cap) if !self.caps.contains(&cap) => Err(format!("{name}: capability {:?} not declared", cap_name(cap))),
            _ => Ok(spec),
        }
    }
}

/// Paths are relative to the project root, or to the profile dir with a
/// `profile:` prefix; never absolute and never through `..`.
fn check_path(path: &str) -> Result<(), String> {
    let rel = path.strip_prefix("profile:").unwrap_or(path);
    let bad = rel.is_empty()
        || rel.starts_with('/')
        || rel.starts_with('\\')
        || rel.contains(':')
        || rel.split(['/', '\\']).any(|part| part == "..");
    if bad {
        return Err(format!("path {path:?} must be relative without \"..\""));
    }
    Ok(())
}

fn engine(limits: &Limits) -> Engine {
    let mut engine = Engine::new();
    engine
        .set_max_operations(limits.operations)
        .set_max_call_levels(limits.call_levels)
        .set_max_expr_depths(limits.expr_depth, limits.fn_expr_depth)
        .set_max_string_size(limits.string_bytes)
        .set_max_array_size(limits.collection_items)
        .set_max_map_size(limits.collection_items)
        .disable_symbol("eval")
        .on_print(|_| {})
        .on_debug(|_, _, _| {});
    engine.register_type_with_name::<Ui>("ui").register_type_with_name::<Fx>("fx").register_type_with_name::<SubH>("sub");
    // Helper objects resolve everywhere, including inside fns, and cannot be shadowed.
    // `on_var` is flagged volatile, not deprecated.
    #[allow(deprecated)]
    engine.on_var(|name, _, _| {
        Ok(match name {
            "ui" => Some(Dynamic::from(Ui)),
            "fx" => Some(Dynamic::from(Fx)),
            "sub" => Some(Dynamic::from(SubH)),
            _ => None,
        })
    });
    // Calls run on the UI thread; `sleep` would freeze the app and is not part of v1.
    let no_sleep = |_: Dynamic| -> Result<(), Box<EvalAltResult>> { Err("sleep is not available in tiles".into()) };
    engine.register_fn("sleep", move |s: i64| no_sleep(s.into())).register_fn("sleep", move |s: f64| no_sleep(s.into()));
    register_ui(&mut engine);
    register_calls::<Fx>(&mut engine, EFFECTS, "effect");
    register_calls::<SubH>(&mut engine, SUBS, "sub");
    engine
}

#[derive(Clone)]
struct Ui;
#[derive(Clone)]
struct Fx;
#[derive(Clone)]
struct SubH;

fn node(kind: &str, id: Option<Dynamic>, props: RMap, children: Option<Array>) -> RMap {
    let mut map = RMap::new();
    map.insert("type".into(), kind.into());
    if let Some(id) = id.filter(|id| !id.is_unit()) {
        map.insert("id".into(), id);
    }
    map.insert("props".into(), props.into());
    if let Some(children) = children {
        map.insert("children".into(), children.into());
    }
    map
}

fn with(mut props: RMap, key: &str, value: Dynamic) -> RMap {
    props.insert(key.into(), value);
    props
}

fn register_ui(engine: &mut Engine) {
    for spec in NODES {
        let k = spec.kind;
        match spec.helper {
            Helper::Container => {
                engine.register_fn(k, move |_: Ui, c: Array| node(k, None, RMap::new(), Some(c)));
                engine.register_fn(k, move |_: Ui, p: RMap, c: Array| node(k, None, p, Some(c)));
            }
            Helper::Single => {
                engine.register_fn(k, move |_: Ui, c: Dynamic| node(k, None, RMap::new(), Some(vec![c])));
                engine.register_fn(k, move |_: Ui, p: RMap, c: Dynamic| node(k, None, p, Some(vec![c])));
            }
            Helper::Bare => {
                engine.register_fn(k, move |_: Ui| node(k, None, RMap::new(), None));
                engine.register_fn(k, move |_: Ui, p: RMap| node(k, None, p, None));
            }
            Helper::Primary(prop) => {
                engine.register_fn(k, move |_: Ui, v: Dynamic| node(k, None, with(RMap::new(), prop, v), None));
                engine.register_fn(k, move |_: Ui, v: Dynamic, p: RMap| node(k, None, with(p, prop, v), None));
            }
            Helper::Labeled(prop) => {
                engine.register_fn(k, move |_: Ui, id: Dynamic, v: Dynamic| {
                    node(k, Some(id), with(RMap::new(), prop, v), None)
                });
                engine.register_fn(k, move |_: Ui, id: Dynamic, v: Dynamic, p: RMap| {
                    node(k, Some(id), with(p, prop, v), None)
                });
            }
            Helper::Section => {
                engine.register_fn(k, move |_: Ui, id: Dynamic, t: Dynamic, c: Array| {
                    node(k, Some(id), with(RMap::new(), "title", t), Some(c))
                });
                engine.register_fn(k, move |_: Ui, id: Dynamic, t: Dynamic, p: RMap, c: Array| {
                    node(k, Some(id), with(p, "title", t), Some(c))
                });
            }
        }
    }
    engine.register_fn("node", |_: Ui, kind: ImmutableString, id: Dynamic, p: RMap, c: Array| {
        node(&kind, Some(id), p, Some(c))
    });
}

fn register_calls<T: Clone + 'static>(engine: &mut Engine, specs: &'static [CallSpec], tag: &'static str) {
    for spec in specs {
        let name = spec.name;
        let base = move || with(RMap::new(), tag, name.into());
        match spec.fields {
            [(a, _)] => {
                engine.register_fn(name, move |_: T, x: Dynamic| with(base(), a, x));
            }
            [(a, _), (b, _)] => {
                engine.register_fn(name, move |_: T, x: Dynamic, y: Dynamic| with(with(base(), a, x), b, y));
            }
            _ => unreachable!("catalog calls take one or two fields"),
        }
    }
}

fn ctx_dynamic(ctx: &Ctx) -> Dynamic {
    serde_json::to_value(ctx).map_or(Dynamic::UNIT, |v| to_dynamic(&v))
}

fn to_dynamic(value: &Value) -> Dynamic {
    match value {
        Value::Null => Dynamic::UNIT,
        Value::Bool(b) => (*b).into(),
        Value::Number(n) => match n.as_i64() {
            Some(i) => i.into(),
            None => n.as_f64().unwrap_or_default().into(),
        },
        Value::String(s) => s.as_str().into(),
        Value::Array(items) => items.iter().map(to_dynamic).collect::<Array>().into(),
        Value::Object(map) => map.iter().map(|(k, v)| (k.as_str().into(), to_dynamic(v))).collect::<RMap>().into(),
    }
}

fn to_value(value: &Dynamic, remaining_depth: usize) -> Result<Value, String> {
    // Runtime-built collections are not bounded by the parser's expression depth.
    if remaining_depth == 0 {
        return Err("value nesting exceeds the API limit".into());
    }
    if value.is_unit() {
        return Ok(Value::Null);
    }
    if let Some(b) = value.read_lock::<bool>() {
        return Ok((*b).into());
    }
    if let Some(i) = value.read_lock::<rhai::INT>() {
        return Ok((*i).into());
    }
    if let Some(f) = value.read_lock::<rhai::FLOAT>() {
        let f = *f;
        return Number::from_f64(f).map(Value::Number).ok_or_else(|| format!("non-finite number {f}"));
    }
    if let Some(c) = value.read_lock::<char>() {
        return Ok(c.to_string().into());
    }
    if let Some(s) = value.read_lock::<ImmutableString>() {
        return Ok(s.as_str().into());
    }
    if let Some(items) = value.read_lock::<Array>() {
        return items.iter().enumerate()
            .map(|(i, v)| to_value(v, remaining_depth - 1).map_err(|e| format!("[{i}]: {e}")))
            .collect();
    }
    if let Some(map) = value.read_lock::<RMap>() {
        return map
            .iter()
            .map(|(k, v)| Ok((k.to_string(), to_value(v, remaining_depth - 1).map_err(|e| format!("{k}: {e}"))?)))
            .collect::<Result<Map<_, _>, String>>()
            .map(Value::Object);
    }
    Err(format!("unsupported value of type {}", value.type_name()))
}

/// Reads a node map strictly: only `type`, `id`, `props`, `children`.
fn to_node(value: &Value) -> Result<Node, String> {
    read_node(value, "node")
}

fn read_node(value: &Value, path: &str) -> Result<Node, String> {
    let map = value.as_object().ok_or_else(|| format!("{path}: expected node map, got {}", short(value)))?;
    let kind = map.get("type").and_then(Value::as_str).ok_or_else(|| format!("{path}: missing \"type\""))?;
    let id = match map.get("id") {
        None | Some(Value::Null) => None,
        Some(Value::String(id)) => Some(id.clone()),
        Some(other) => return Err(format!("{path}: id must be a string, got {}", short(other))),
    };
    let here = match &id {
        Some(id) => format!("{kind} {id:?}"),
        None => kind.to_string(),
    };
    let here = if path == "node" { here } else { format!("{path}.{here}") };
    if let Some(key) = map.keys().find(|k| !matches!(k.as_str(), "type" | "id" | "props" | "children")) {
        return Err(format!("{here}: unknown key {key:?}"));
    }
    let props = match map.get("props") {
        None | Some(Value::Null) => Map::new(),
        Some(Value::Object(props)) => props.clone(),
        Some(other) => return Err(format!("{here}: props must be a map, got {}", short(other))),
    };
    let children = match map.get("children") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(items)) => items
            .iter()
            .enumerate()
            .map(|(i, child)| read_node(child, &format!("{here}[{i}]")))
            .collect::<Result<_, _>>()?,
        Some(other) => return Err(format!("{here}: children must be an array, got {}", short(other))),
    };
    Ok(Node { kind: kind.to_string(), id, props, children })
}

fn fmt_eval(e: &mut EvalAltResult) -> String {
    let position = e.take_position();
    with_line(e, position)
}

fn with_line(message: impl std::fmt::Display, position: Position) -> String {
    match position.line() {
        Some(line) => format!("{message} (line {line})"),
        None => message.to_string(),
    }
}
