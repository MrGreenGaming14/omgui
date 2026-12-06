//! The v1 catalog as data: nodes, effects, subscriptions, capabilities and
//! limits. Validation, the JSON schema and the Rhai helpers all read these
//! tables, so a released version is frozen in one place.

use std::collections::HashSet;

use serde_json::{json, Map, Value};

use crate::contract::{Capability, Effect, Limits, Node, Sub};

pub const VERSIONS: &[u32] = &[1];

const V1_LIMITS: Limits = Limits {
    operations: 200_000,
    call_levels: 32,
    expr_depth: 128,
    fn_expr_depth: 64,
    string_bytes: 1 << 20,
    collection_items: 10_000,
    nodes: 2_000,
    state_bytes: 256 << 10,
    effects: 64,
    subscriptions: 16,
    timer_min_ms: 250,
};

pub fn limits(api: u32) -> Option<&'static Limits> {
    (api == 1).then_some(&V1_LIMITS)
}

const SPACE: &[&str] = &["xs", "s", "m", "l", "xl"];
const TEXT_ROLE: &[&str] = &["title", "heading", "body", "label", "caption", "mono"];
const TONE: &[&str] = &["normal", "muted", "faint", "ok", "warn", "danger", "accent"];
const BUTTON_TONE: &[&str] = &["primary", "secondary", "danger", "ghost"];
const ALIGN: &[&str] = &["start", "center", "end"];
const DIRECTION: &[&str] = &["vertical", "horizontal", "both"];
const SURFACE: &[&str] = &["card", "raised", "well", "attention", "none"];

/// The type of a prop or effect/subscription field.
#[derive(Clone, Copy)]
pub(crate) enum Ty {
    Str,
    Bool,
    Num,
    /// A number in `0..=1`.
    Fraction,
    /// A non-negative integer.
    Uint,
    /// One of the listed strings.
    OneOf(&'static [&'static str]),
    /// `"fill"`, `"shrink"` or a pixel number.
    Length,
    /// A string or a number.
    Scalar,
    /// Any JSON value.
    Any,
    /// `[{value, label}]`.
    Options,
    /// `[{id, text, detail?, badge?, tone?}]`.
    Items,
    /// `[{id, title, sortable?, width?}]`.
    Columns,
    /// `[{id, cells: [string|number]}]`.
    Rows,
    /// `[{id, text, children?: [..]}]`.
    TreeNodes,
    /// `[string]`.
    Ids,
    /// `[string|number]`.
    Cells,
    /// `{column, desc}`.
    Sort,
}

impl Ty {
    fn schema(self) -> Value {
        let obj = |fields: &[(&str, Ty, bool)]| {
            let props: Map<String, Value> = fields
                .iter()
                .map(|(name, ty, required)| {
                    // Tree nodes nest; name the recursion instead of expanding it.
                    let ty = if matches!(ty, Ty::TreeNodes) { json!("tree nodes") } else { ty.schema() };
                    (name.to_string(), json!({ "type": ty, "required": required }))
                })
                .collect();
            Value::Object(props)
        };
        match self {
            Ty::Str => json!("string"),
            Ty::Bool => json!("bool"),
            Ty::Num => json!("number"),
            Ty::Fraction => json!("number 0..1"),
            Ty::Uint => json!("integer >= 0"),
            Ty::OneOf(values) => json!({ "one_of": values }),
            Ty::Length => json!({ "one_of": ["fill", "shrink", "number"] }),
            Ty::Scalar => json!("string|number"),
            Ty::Any => json!("any"),
            Ty::Ids => json!({ "array": "string" }),
            Ty::Cells => json!({ "array": "string|number" }),
            Ty::Sort => json!({ "object": obj(SORT) }),
            Ty::Options => json!({ "array": { "object": obj(OPTION) } }),
            Ty::Items => json!({ "array": { "object": obj(ITEM) } }),
            Ty::Columns => json!({ "array": { "object": obj(COLUMN) } }),
            Ty::Rows => json!({ "array": { "object": obj(ROW) } }),
            Ty::TreeNodes => json!({ "array": { "object": obj(TREE_NODE) } }),
        }
    }
}

const OPTION: &[(&str, Ty, bool)] = &[("value", Ty::Str, true), ("label", Ty::Str, true)];
const ITEM: &[(&str, Ty, bool)] = &[
    ("id", Ty::Str, true),
    ("text", Ty::Str, true),
    ("detail", Ty::Str, false),
    ("badge", Ty::Str, false),
    ("tone", Ty::OneOf(TONE), false),
];
const COLUMN: &[(&str, Ty, bool)] = &[("id", Ty::Str, true), ("title", Ty::Str, true), ("sortable", Ty::Bool, false), ("width", Ty::Uint, false)];
const ROW: &[(&str, Ty, bool)] = &[("id", Ty::Str, true), ("cells", Ty::Cells, true)];
const TREE_NODE: &[(&str, Ty, bool)] = &[("id", Ty::Str, true), ("text", Ty::Str, true), ("children", Ty::TreeNodes, false)];
const SORT: &[(&str, Ty, bool)] = &[("column", Ty::Str, true), ("desc", Ty::Bool, true)];

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Children {
    None,
    One,
    Many,
}

/// How the `ui.<type>(..)` helper takes its arguments.
#[derive(Clone, Copy)]
pub(crate) enum Helper {
    /// `(children)` / `(props, children)`.
    Container,
    /// `(child)` / `(props, child)`.
    Single,
    /// `()` / `(props)`.
    Bare,
    /// `(<prop>)` / `(<prop>, props)`.
    Primary(&'static str),
    /// `(id, <prop>)` / `(id, <prop>, props)`.
    Labeled(&'static str),
    /// `(id, title, children)` / `(id, title, props, children)`.
    Section,
}

impl Helper {
    pub(crate) fn forms(self) -> [String; 2] {
        let pair = |a: &str, b: &str| [format!("({a})"), format!("({b})")];
        match self {
            Helper::Container => pair("children", "props, children"),
            Helper::Single => pair("child", "props, child"),
            Helper::Bare => pair("", "props"),
            Helper::Primary(p) => pair(p, &format!("{p}, props")),
            Helper::Labeled(p) => pair(&format!("id, {p}"), &format!("id, {p}, props")),
            Helper::Section => pair("id, title, children", "id, title, props, children"),
        }
    }
}

pub(crate) struct NodeSpec {
    pub kind: &'static str,
    /// Interactive, collection and section nodes need a view-unique `id`.
    pub id: bool,
    pub children: Children,
    pub props: &'static [(&'static str, Ty, bool)],
    pub events: &'static [(&'static str, &'static str)],
    pub helper: Helper,
}

const BOX: &[(&str, Ty, bool)] = &[
    ("spacing", Ty::OneOf(SPACE), false),
    ("padding", Ty::OneOf(SPACE), false),
    ("align", Ty::OneOf(ALIGN), false),
    ("width", Ty::Length, false),
    ("height", Ty::Length, false),
];
const ROW_PROPS: &[(&str, Ty, bool)] = &[
    ("spacing", Ty::OneOf(SPACE), false),
    ("padding", Ty::OneOf(SPACE), false),
    ("align", Ty::OneOf(ALIGN), false),
    ("width", Ty::Length, false),
    ("height", Ty::Length, false),
    ("wrap", Ty::Bool, false),
];
const SELECT_STR: (&str, &str) = ("select", "string");
const CHANGE_STR: (&str, &str) = ("change", "string");
const CHANGE_NUM: (&str, &str) = ("change", "number");
const TOGGLE: (&str, &str) = ("toggle", "bool");

pub(crate) const NODES: &[NodeSpec] = &[
    NodeSpec { kind: "column", id: false, children: Children::Many, props: BOX, events: &[], helper: Helper::Container },
    NodeSpec { kind: "row", id: false, children: Children::Many, props: ROW_PROPS, events: &[], helper: Helper::Container },
    NodeSpec { kind: "stack", id: false, children: Children::Many, props: &[], events: &[], helper: Helper::Container },
    NodeSpec {
        kind: "scroll",
        id: false,
        children: Children::One,
        props: &[("direction", Ty::OneOf(DIRECTION), false), ("height", Ty::Length, false)],
        events: &[],
        helper: Helper::Single,
    },
    NodeSpec {
        kind: "spacer",
        id: false,
        children: Children::None,
        props: &[("width", Ty::Length, false), ("height", Ty::Length, false)],
        events: &[],
        helper: Helper::Bare,
    },
    NodeSpec { kind: "divider", id: false, children: Children::None, props: &[], events: &[], helper: Helper::Bare },
    NodeSpec {
        kind: "section",
        id: true,
        children: Children::Many,
        props: &[("title", Ty::Str, true), ("open", Ty::Bool, false)],
        events: &[TOGGLE],
        helper: Helper::Section,
    },
    NodeSpec {
        kind: "card",
        id: false,
        children: Children::Many,
        props: &[
            ("surface", Ty::OneOf(SURFACE), false),
            ("spacing", Ty::OneOf(SPACE), false),
            ("padding", Ty::OneOf(SPACE), false),
            ("align", Ty::OneOf(ALIGN), false),
            ("width", Ty::Length, false),
            ("height", Ty::Length, false),
            ("label", Ty::Str, false),
            ("selected", Ty::Bool, false),
        ],
        events: &[("press", "null")],
        helper: Helper::Container,
    },
    NodeSpec {
        kind: "text",
        id: false,
        children: Children::None,
        props: &[
            ("text", Ty::Str, true),
            ("role", Ty::OneOf(TEXT_ROLE), false),
            ("tone", Ty::OneOf(TONE), false),
            ("wrap", Ty::Bool, false),
            ("width", Ty::Length, false),
        ],
        events: &[],
        helper: Helper::Primary("text"),
    },
    NodeSpec {
        kind: "markdown",
        id: false,
        children: Children::None,
        props: &[("text", Ty::Str, true)],
        events: &[],
        helper: Helper::Primary("text"),
    },
    NodeSpec {
        kind: "code",
        id: false,
        children: Children::None,
        props: &[("text", Ty::Str, true), ("lang", Ty::Str, false)],
        events: &[],
        helper: Helper::Primary("text"),
    },
    NodeSpec {
        kind: "badge",
        id: false,
        children: Children::None,
        props: &[("text", Ty::Str, true), ("tone", Ty::OneOf(TONE), false)],
        events: &[],
        helper: Helper::Primary("text"),
    },
    NodeSpec {
        kind: "icon",
        id: false,
        children: Children::None,
        props: &[("name", Ty::Str, true), ("role", Ty::OneOf(TEXT_ROLE), false), ("tone", Ty::OneOf(TONE), false)],
        events: &[],
        helper: Helper::Primary("name"),
    },
    NodeSpec {
        kind: "image",
        id: false,
        children: Children::None,
        props: &[("path", Ty::Str, true), ("width", Ty::Length, false)],
        events: &[],
        helper: Helper::Primary("path"),
    },
    NodeSpec {
        kind: "button",
        id: true,
        children: Children::None,
        props: &[
            ("label", Ty::Str, true),
            ("tone", Ty::OneOf(BUTTON_TONE), false),
            ("icon", Ty::Str, false),
            ("disabled", Ty::Bool, false),
            ("compact", Ty::Bool, false),
        ],
        events: &[("press", "null")],
        helper: Helper::Labeled("label"),
    },
    NodeSpec {
        kind: "checkbox",
        id: true,
        children: Children::None,
        props: &[("label", Ty::Str, true), ("checked", Ty::Bool, false)],
        events: &[TOGGLE],
        helper: Helper::Labeled("label"),
    },
    NodeSpec {
        kind: "toggle",
        id: true,
        children: Children::None,
        props: &[("label", Ty::Str, true), ("on", Ty::Bool, false)],
        events: &[TOGGLE],
        helper: Helper::Labeled("label"),
    },
    NodeSpec {
        kind: "radio",
        id: true,
        children: Children::None,
        props: &[("label", Ty::Str, true), ("options", Ty::Options, true), ("selected", Ty::Str, false)],
        events: &[SELECT_STR],
        helper: Helper::Labeled("label"),
    },
    NodeSpec {
        kind: "select",
        id: true,
        children: Children::None,
        props: &[
            ("label", Ty::Str, true),
            ("options", Ty::Options, true),
            ("selected", Ty::Str, false),
            ("placeholder", Ty::Str, false),
        ],
        events: &[SELECT_STR],
        helper: Helper::Labeled("label"),
    },
    NodeSpec {
        kind: "input",
        id: true,
        children: Children::None,
        props: &[
            ("label", Ty::Str, true),
            ("value", Ty::Str, false),
            ("placeholder", Ty::Str, false),
            ("secret", Ty::Bool, false),
            ("inline", Ty::Bool, false),
        ],
        events: &[CHANGE_STR, ("submit", "string")],
        helper: Helper::Labeled("label"),
    },
    NodeSpec {
        kind: "textarea",
        id: true,
        children: Children::None,
        props: &[("label", Ty::Str, true), ("value", Ty::Str, false), ("placeholder", Ty::Str, false)],
        events: &[CHANGE_STR],
        helper: Helper::Labeled("label"),
    },
    NodeSpec {
        kind: "number",
        id: true,
        children: Children::None,
        props: &[
            ("label", Ty::Str, true),
            ("value", Ty::Num, false),
            ("min", Ty::Num, false),
            ("max", Ty::Num, false),
            ("step", Ty::Num, false),
        ],
        events: &[CHANGE_NUM],
        helper: Helper::Labeled("label"),
    },
    NodeSpec {
        kind: "slider",
        id: true,
        children: Children::None,
        props: &[
            ("label", Ty::Str, true),
            ("value", Ty::Num, true),
            ("min", Ty::Num, true),
            ("max", Ty::Num, true),
            ("step", Ty::Num, false),
        ],
        events: &[CHANGE_NUM],
        helper: Helper::Labeled("label"),
    },
    NodeSpec {
        kind: "list",
        id: true,
        children: Children::None,
        props: &[("label", Ty::Str, true), ("items", Ty::Items, true), ("selected", Ty::Str, false)],
        events: &[SELECT_STR],
        helper: Helper::Labeled("label"),
    },
    NodeSpec {
        kind: "table",
        id: true,
        children: Children::None,
        props: &[
            ("label", Ty::Str, true),
            ("columns", Ty::Columns, true),
            ("rows", Ty::Rows, true),
            ("sort", Ty::Sort, false),
            ("selected", Ty::Str, false),
        ],
        events: &[("sort", "{column, desc}"), SELECT_STR],
        helper: Helper::Labeled("label"),
    },
    NodeSpec {
        kind: "tree",
        id: true,
        children: Children::None,
        props: &[
            ("label", Ty::Str, true),
            ("nodes", Ty::TreeNodes, true),
            ("expanded", Ty::Ids, false),
            ("selected", Ty::Str, false),
        ],
        events: &[("expand", "{id, open}"), SELECT_STR],
        helper: Helper::Labeled("label"),
    },
    NodeSpec {
        kind: "progress",
        id: false,
        children: Children::None,
        props: &[("value", Ty::Fraction, true), ("label", Ty::Str, false)],
        events: &[],
        helper: Helper::Primary("value"),
    },
    NodeSpec {
        kind: "spinner",
        id: false,
        children: Children::None,
        props: &[("label", Ty::Str, false)],
        events: &[],
        helper: Helper::Bare,
    },
    NodeSpec {
        kind: "empty",
        id: false,
        children: Children::None,
        props: &[("text", Ty::Str, true), ("icon", Ty::Str, false)],
        events: &[],
        helper: Helper::Primary("text"),
    },
];

pub(crate) fn node_spec(kind: &str) -> Option<&'static NodeSpec> {
    NODES.iter().find(|n| n.kind == kind)
}

/// An effect or subscription: wire tag, fields in helper argument order, and
/// the capability it needs.
pub(crate) struct CallSpec {
    pub name: &'static str,
    pub fields: &'static [(&'static str, Ty)],
    pub cap: Option<Capability>,
}

const fn call(name: &'static str, fields: &'static [(&'static str, Ty)], cap: Option<Capability>) -> CallSpec {
    CallSpec { name, fields, cap }
}

use Capability as C;

pub(crate) const EFFECTS: &[CallSpec] = &[
    call("command", &[("id", Ty::Str)], Some(C::App)),
    call("prompt", &[("text", Ty::Str)], Some(C::Prompt)),
    call("insert", &[("text", Ty::Str)], Some(C::Prompt)),
    call("shell", &[("cmd", Ty::Str)], Some(C::Shell)),
    call("open", &[("tile", Ty::Str)], Some(C::App)),
    call("close", &[("tile", Ty::Str)], Some(C::App)),
    call("focus", &[("tile", Ty::Str)], Some(C::App)),
    call("theme", &[("name", Ty::Str)], Some(C::App)),
    call("profile", &[("name", Ty::Str)], Some(C::App)),
    call("set", &[("key", Ty::Str), ("value", Ty::Str)], Some(C::App)),
    call("notify", &[("text", Ty::Str)], None),
    call("copy", &[("text", Ty::Str)], None),
    call("persist", &[("value", Ty::Any)], None),
    call("task", &[("req", Ty::Str), ("cmd", Ty::Str)], Some(C::Shell)),
    call("read_file", &[("req", Ty::Str), ("path", Ty::Str)], Some(C::FsRead)),
];

pub(crate) const SUBS: &[CallSpec] = &[
    call("timer", &[("id", Ty::Str), ("ms", Ty::Uint)], Some(C::Timer)),
    call("session_events", &[("id", Ty::Str)], Some(C::SessionRead)),
    call("watch", &[("id", Ty::Str), ("path", Ty::Str)], Some(C::FsRead)),
    call("stream", &[("id", Ty::Str), ("cmd", Ty::Str)], Some(C::Shell)),
];

const CAPABILITIES: &[(Capability, &str)] = &[
    (C::Shell, "shell"),
    (C::Prompt, "prompt"),
    (C::FsRead, "fs.read"),
    (C::SessionRead, "session.read"),
    (C::Timer, "timer"),
    (C::App, "app"),
];

pub(crate) fn cap_name(cap: Capability) -> &'static str {
    CAPABILITIES.iter().find(|(c, _)| *c == cap).map_or("", |(_, n)| n)
}

/// Events the app sends that do not come from a node.
const APP_EVENTS: &[(&str, &str)] = &[
    ("effect_result", "task: {ok, code, stdout, stderr}; read_file: {ok, text, error}"),
    ("timer", "int ms since epoch"),
    ("session", "{session, busy, status}"),
    ("watch", "{path, exists, modified}"),
    ("line", "string"),
    ("exit", "int exit code"),
];

/// The capability an effect needs, if any.
pub fn required(effect: &Effect) -> Option<Capability> {
    let name = serde_json::to_value(effect).ok()?.get("effect")?.as_str()?.to_string();
    EFFECTS.iter().find(|e| e.name == name).and_then(|e| e.cap)
}

pub fn required_sub(sub: &Sub) -> Capability {
    match sub {
        Sub::Timer { .. } => C::Timer,
        Sub::SessionEvents { .. } => C::SessionRead,
        Sub::Watch { .. } => C::FsRead,
        Sub::Stream { .. } => C::Shell,
    }
}

/// The machine-readable description of an API version.
pub fn schema(api: u32) -> Option<Value> {
    let limits = limits(api)?;
    let nodes: Map<String, Value> = NODES
        .iter()
        .map(|n| {
            let props: Map<String, Value> = n
                .props
                .iter()
                .map(|(name, ty, required)| (name.to_string(), json!({ "type": ty.schema(), "required": required })))
                .collect();
            let events: Map<String, Value> = n.events.iter().map(|(k, v)| (k.to_string(), json!(v))).collect();
            let children = match n.children {
                Children::None => "none",
                Children::One => "one",
                Children::Many => "many",
            };
            (n.kind.to_string(), json!({ "id": n.id, "children": children, "props": props, "events": events }))
        })
        .collect();
    let calls = |specs: &[CallSpec]| -> Value {
        Value::Object(
            specs
                .iter()
                .map(|s| {
                    let fields: Map<String, Value> =
                        s.fields.iter().map(|(name, ty)| (name.to_string(), ty.schema())).collect();
                    (s.name.to_string(), json!({ "fields": fields, "capability": s.cap.map(cap_name) }))
                })
                .collect(),
        )
    };
    let helpers = |specs: &[CallSpec]| -> Vec<String> {
        specs
            .iter()
            .map(|s| format!("{}({})", s.name, s.fields.iter().map(|(n, _)| *n).collect::<Vec<_>>().join(", ")))
            .collect()
    };
    let mut ui: Vec<String> =
        NODES.iter().flat_map(|n| n.helper.forms().map(|form| format!("{}{form}", n.kind))).collect();
    ui.push("node(type, id, props, children)".into());
    Some(json!({
        "api": api,
        "functions": ["init(params, saved)", "view(state, ctx)", "update(state, event, ctx)", "subscriptions(state, ctx)"],
        "update_returns": "state, or #{state, effects}",
        "ctx": ["session", "busy", "project", "cwd", "profile", "theme", "tiles", "draft", "instance", "size"],
        "limits": limits,
        "capabilities": CAPABILITIES.iter().map(|(_, n)| *n).collect::<Vec<_>>(),
        "nodes": nodes,
        "events": APP_EVENTS.iter().map(|(k, v)| (k.to_string(), json!(v))).collect::<Map<_, _>>(),
        "effects": calls(EFFECTS),
        "subscriptions": calls(SUBS),
        "helpers": { "ui": ui, "fx": helpers(EFFECTS), "sub": helpers(SUBS) },
    }))
}

/// Strictly checks a view tree against the catalog of `api`.
pub fn validate_node(api: u32, node: &Node) -> Result<(), String> {
    let limits = limits(api).ok_or_else(|| format!("unsupported tile api {api}"))?;
    let mut walk = Walk { ids: HashSet::new(), count: 0, max: limits.nodes };
    walk.node(&label(node), node)
}

fn label(node: &Node) -> String {
    match &node.id {
        Some(id) => format!("{} {id:?}", node.kind),
        None => node.kind.clone(),
    }
}

struct Walk<'a> {
    ids: HashSet<&'a str>,
    count: usize,
    max: usize,
}

impl<'a> Walk<'a> {
    fn node(&mut self, path: &str, node: &'a Node) -> Result<(), String> {
        self.count += 1;
        if self.count > self.max {
            return Err(format!("{path}: more than {} nodes", self.max));
        }
        let spec = node_spec(&node.kind).ok_or_else(|| format!("{path}: unknown node type {:?}", node.kind))?;
        match (&node.id, spec.id) {
            (None, true) => return Err(format!("{path}: missing id")),
            (Some(_), _) if node.kind == "card" && !node.props.contains_key("label") => {
                return Err(format!("{path}: a pressable card needs \"label\""))
            }
            (Some(id), _) if !self.ids.insert(id) => return Err(format!("{path}: duplicate id {id:?}")),
            _ => {}
        }
        for (key, value) in &node.props {
            let (_, ty, _) = spec
                .props
                .iter()
                .find(|(name, ..)| name == key)
                .ok_or_else(|| format!("{path}: unknown prop {key:?}"))?;
            check(*ty, value).map_err(|e| format!("{path}: prop {key:?}: {e}"))?;
        }
        if let Some((name, ..)) = spec.props.iter().find(|(name, _, req)| *req && !node.props.contains_key(*name)) {
            return Err(format!("{path}: missing {name:?}"));
        }
        let children = node.children.len();
        match spec.children {
            Children::None if children > 0 => return Err(format!("{path}: takes no children")),
            Children::One if children != 1 => return Err(format!("{path}: needs exactly one child, got {children}")),
            _ => {}
        }
        for (i, child) in node.children.iter().enumerate() {
            self.node(&format!("{path}[{i}].{}", label(child)), child)?;
        }
        Ok(())
    }
}

/// Checks `value` against `ty`; the error names the offending sub-path.
pub(crate) fn check(ty: Ty, value: &Value) -> Result<(), String> {
    let fail = |want: &str| Err(format!("expected {want}, got {}", short(value)));
    match ty {
        Ty::Str => value.is_string().then_some(()).map_or_else(|| fail("string"), Ok),
        Ty::Bool => value.is_boolean().then_some(()).map_or_else(|| fail("bool"), Ok),
        Ty::Num => value.is_number().then_some(()).map_or_else(|| fail("number"), Ok),
        Ty::Uint => value.is_u64().then_some(()).map_or_else(|| fail("integer >= 0"), Ok),
        Ty::Fraction => match value.as_f64() {
            Some(n) if (0.0..=1.0).contains(&n) => Ok(()),
            _ => fail("number 0..1"),
        },
        Ty::OneOf(values) => match value.as_str() {
            Some(s) if values.contains(&s) => Ok(()),
            _ => fail(&format!("one of {}", values.join("|"))),
        },
        Ty::Length => match value {
            Value::Number(_) => Ok(()),
            Value::String(s) if s == "fill" || s == "shrink" => Ok(()),
            _ => fail("\"fill\", \"shrink\" or number"),
        },
        Ty::Scalar => (value.is_string() || value.is_number()).then_some(()).map_or_else(|| fail("string or number"), Ok),
        Ty::Any => Ok(()),
        Ty::Ids => array(value, |v| check(Ty::Str, v)),
        Ty::Sort => object(SORT, value),
        Ty::Options => array(value, |v| object(OPTION, v)),
        Ty::Items => array(value, |v| object(ITEM, v)),
        Ty::Columns => array(value, |v| object(COLUMN, v)),
        Ty::Cells => array(value, |v| check(Ty::Scalar, v)),
        Ty::Rows => array(value, |v| object(ROW, v)),
        Ty::TreeNodes => array(value, |v| object(TREE_NODE, v)),
    }
}

fn array(value: &Value, each: impl Fn(&Value) -> Result<(), String>) -> Result<(), String> {
    let items = value.as_array().ok_or_else(|| format!("expected array, got {}", short(value)))?;
    items.iter().enumerate().try_for_each(|(i, v)| each(v).map_err(|e| format!("[{i}]: {e}")))
}

fn object(fields: &[(&str, Ty, bool)], value: &Value) -> Result<(), String> {
    let map = value.as_object().ok_or_else(|| format!("expected object, got {}", short(value)))?;
    for (key, v) in map {
        let (_, ty, _) =
            fields.iter().find(|(name, ..)| name == key).ok_or_else(|| format!("unknown field {key:?}"))?;
        check(*ty, v).map_err(|e| format!("{key}: {e}"))?;
    }
    match fields.iter().find(|(name, _, req)| *req && !map.contains_key(*name)) {
        Some((name, ..)) => Err(format!("missing {name:?}")),
        None => Ok(()),
    }
}

/// A one-word description of a value for error messages.
pub(crate) fn short(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "bool",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}
