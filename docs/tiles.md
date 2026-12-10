# Scripted tiles — API v1 reference

A tile is a profile-defined panel driven by a Rhai script. The script keeps a
state value, describes a view tree from it, and turns events into a new state
plus effects the app performs. API versions are frozen: v1 never changes shape.
The machine-readable form of this page is
`crates/omgui-tile-api/schema/v1.json`, generated from the catalog in
`crates/omgui-tile-api/src/catalog.rs`; a test fails if they diverge.

## Create a tile in the Electron workspace

Choose **Create tile**, pick **Counter** or **Read-only transcript**, then edit the title and Rhai source. The live preview renders the draft without granting session access or changing a saved instance. Choose **Save tile**, then open it from **Add tile**. Each counter copy has its own count; moving or detaching a copy does not create a new instance.

Open tiles update when you save their definition in the editor or edit their active profile's `profile.toml` or Rhai file on disk. You don't need to close the tab, redock a detached tile, or restart Electron.

The counter needs no permissions. The transcript starter requests read access
to the selected session, but saving it does **not** grant access. Open the
definition for editing, choose **Grant session access**, and review the native
confirmation. **Revoke session access** removes the grant. Editing the script
requires a fresh grant. A tile cannot use this permission to send a message or
answer an approval.

These starters are editable examples, not special tile IDs. The Electron host
supports local interaction and read-only transcript views at this milestone;
the full v1 reference below also covers features of the original app, not a
promise that Electron supports every effect or subscription.

## Definition

Tiles are declared in `profile.toml`:

```toml
[[tiles]]
id = "actions"            # tab id: tile.actions (single) or tile.actions#<n> (multi)
api = 1                   # contract version; unsupported versions fail to load
title = "GitHub Actions"
icon = "play"             # optional theme icon name
file = "actions.rhai"     # script under the profile's scripts/ folder
instances = "single"      # "single" (default) or "multi"
capabilities = ["shell", "timer"]

[tiles.params.limit]      # per-instance parameters, shown in the tile's settings
type = "number"           # "string" | "number" | "bool"
label = "Runs to show"
default = 10
```

Per-instance data (`params` and the last `persist`ed value) lives in
`<profile dir>/tiles/<tab id, '#' → '.'>.json`; it is not exported.

## Lifecycle

The script defines functions only; top-level statements are never run.

| Function | Required | Returns |
| --- | --- | --- |
| `init(params, saved)` | yes | initial state. `params` is the instance's parameter map, `saved` the last persisted value or `()` |
| `view(state, ctx)` | yes | the root node |
| `update(state, event, ctx)` | yes | the new state, or `#{state, effects}` — a map with exactly those two keys |
| `subscriptions(state, ctx)` | no | array of subscriptions; re-evaluated after every update, diffed by `id` |

`update` returning any other map (including one with extra keys) is the new
state as-is. State must stay plain data: `()`, bool, int, float, string,
char (becomes a string), array, map. Function pointers and other Rhai values
are errors.

`ctx` is read-only: `session`, `busy`, `project`, `cwd`, `profile`, `theme`,
`tiles` (open tile tab ids), `draft` (composer text), `instance` (this tab id),
`size` (`#{width, height}`).

`print` and `debug` output is discarded. `eval` is disabled, `import` does
not exist, and `sleep` is an error (calls run on the UI thread). Rhai's
standard library is otherwise available, including `parse_json` (top-level
objects only) and `to_json`. Rhai string methods such as `trim` and `replace`
change the string in place and return `()`.

## Rhai binding: `ui.`, `fx.`, `sub.`

The app builds Rhai without modules, so there are no `ui::button` namespaces.
Helpers are methods on three constant objects available everywhere (including
inside your functions; they cannot be shadowed). Each returns a plain map, so
writing the map by hand is equivalent.

- `ui.<type>(..)` — one per node type, forms in the table below, plus
  `ui.node(type, id, props, children)` (`id` may be `()`). A positional
  argument overrides the same key in `props`.
- `fx.<effect>(fields…)` — fields in the order listed under Effects, e.g.
  `fx.task("r1", "git status")` → `#{effect: "task", req: "r1", cmd: "git status"}`.
- `sub.<kind>(fields…)` — e.g. `sub.timer("tick", 5000)` → `#{sub: "timer", id: "tick", ms: 5000}`.

## Nodes

A node is `#{type, id, props, children}`; no other keys. Shared enums:

- space: `"xs" "s" "m" "l" "xl"`
- text role: `"title" "heading" "body" "label" "caption" "mono"`
- tone: `"normal" "muted" "faint" "ok" "warn" "danger" "accent"`
- button tone: `"primary" "secondary" "danger" "ghost"`
- length: `"fill"`, `"shrink"` or a number of pixels
- align: `"start" "center" "end"`

**R** = required. Nodes marked *id* need an `id` unique within the view; the
`id` of the node is the `id` of its events.

| Type | Helper | Props | Children | Events (value) |
| --- | --- | --- | --- | --- |
| `column` | `(children)`, `(props, children)` | spacing, padding, align, width, height | many | |
| `row` | same as column | column props + `wrap` bool | many | |
| `stack` | same as column | — | many, first at the bottom | |
| `scroll` | `(child)`, `(props, child)` | `direction` vertical/horizontal/both, `height` | exactly one | |
| `spacer` | `()`, `(props)` | width, height | — | |
| `divider` | `()`, `(props)` | — | — | |
| `section` *id* | `(id, title, children)`, `(id, title, props, children)` | `title` R, `open` bool | many | `toggle` (bool) |
| `card` | same as column | `surface` card/raised/well/attention/none (no background), spacing, `padding` (default: the surface's own), align, width (default `"fill"`), height; with an `id`: `label` R, `selected` bool | many | `press` (null), only with an `id` |
| `text` | `(text)`, `(text, props)` | `text` R, role, tone, `wrap` bool, `width` (clips to that width) | — | |
| `markdown` | `(text)`, `(text, props)` | `text` R | — | |
| `code` | `(text)`, `(text, props)` | `text` R, `lang` | — | |
| `badge` | `(text)`, `(text, props)` | `text` R, tone | — | |
| `icon` | `(name)`, `(name, props)` | `name` R (theme icon), role, tone | — | |
| `image` | `(path)`, `(path, props)` | `path` R (profile-relative), width | — | |
| `button` *id* | `(id, label)`, `(id, label, props)` | `label` R, tone (button tone), `icon`, `disabled`, `compact` bool (icon only, label as tooltip; needs `icon`) | — | `press` (null) |
| `checkbox` *id* | same as button | `label` R, `checked` | — | `toggle` (bool) |
| `toggle` *id* | same as button | `label` R, `on` | — | `toggle` (bool) |
| `radio` *id* | same as button | `label` R, `options` R `[{value, label}]`, `selected` | — | `select` (value) |
| `select` *id* | same as button | radio props + `placeholder` | — | `select` (value) |
| `input` *id* | same as button | `label` R, `value`, `placeholder`, `secret`, `inline` bool (no caption; the label is the placeholder) | — | `change` (string), `submit` (string) |
| `textarea` *id* | same as button | `label` R, `value`, `placeholder` | — | `change` (string) |
| `number` *id* | same as button | `label` R, `value`, `min`, `max`, `step` | — | `change` (number) |
| `slider` *id* | same as button | `label` R, `value` R, `min` R, `max` R, `step` | — | `change` (number) |
| `list` *id* | same as button | `label` R, `items` R `[{id R, text R, detail, badge, tone}]`, `selected` | — | `select` (item id) |
| `table` *id* | same as button | `label` R, `columns` R `[{id R, title R, sortable, width}]` (`width`: relative share, integer, default 1), `rows` R `[{id R, cells R: [string\|number]}]`, `sort` `{column, desc}`, `selected` | — | `sort` (`{column, desc}`), `select` (row id) |
| `tree` *id* | same as button | `label` R, `nodes` R `[{id R, text R, children}]`, `expanded` [ids], `selected` | — | `expand` (`{id, open}`), `select` (node id) |
| `progress` | `(value)`, `(value, props)` | `value` R (0..1), `label` | — | |
| `spinner` | `()`, `(props)` | `label` | — | |
| `empty` | `(text)`, `(text, props)` | `text` R, `icon` | — | |

`list`, `table` and `tree` are virtualized: only visible rows render, so large
collections are fine up to the limits. The tile sorts table rows itself on a
`sort` event.

## Events

`update` receives `#{kind, id, value}`:

- node events from the table above, `id` = node id;
- `effect_result`, `id` = the effect's `req`: `task` → `#{ok, code, stdout, stderr}`, `read_file` → `#{ok, text, error}`;
- subscription events, `id` = subscription id: `timer` (int ms since epoch), `session` (`#{session, busy, status}`), `watch` (`#{path, exists, modified}`), `line` (one stdout line of a stream), `exit` (int exit code when a stream ends).

## Effects

Returned only from `update`, at most `effects` per call, as `#{effect: <name>, …}`.

| Effect | Fields | Capability |
| --- | --- | --- |
| `command` | id | app |
| `prompt` | text | prompt |
| `insert` | text | prompt |
| `shell` | cmd | shell |
| `open` / `close` / `focus` | tile | app |
| `theme` / `profile` | name | app |
| `set` | key, value | app |
| `notify` | text | — |
| `copy` | text | — |
| `persist` | value (any) | — |
| `task` | req, cmd | shell |
| `read_file` | req, path | fs.read |

The first twelve are the button-script actions. `persist` stores `value` as
the instance's `saved`. `task` runs `cmd` and answers with `effect_result`.
Paths are relative to the project root, or to the profile dir with a
`profile:` prefix; absolute paths and `..` are rejected.

## Subscriptions

| Kind | Fields | Capability |
| --- | --- | --- |
| `timer` | id, ms (≥ `timer_min_ms`) | timer |
| `session_events` | id | session.read |
| `watch` | id, path (same rules as `read_file`; polled) | fs.read |
| `stream` | id, cmd (long-running `sh -c`, one `line` event per line, then `exit`) | shell |

Ids must be unique in the returned list.

## Capabilities

`shell`, `prompt`, `fs.read`, `session.read`, `timer`, `app`. An effect or
subscription needing a capability the definition does not list is an error
for that call; nothing from it is performed.

## Limits (v1)

| Limit | Value |
| --- | --- |
| operations per call | 200 000 |
| call depth | 32 |
| string size | 1 MiB |
| array / map items | 10 000 |
| nodes per view | 2 000 |
| state size (serialized JSON) | 256 KiB |
| effects per update | 64 |
| subscriptions | 16 |
| minimum timer | 250 ms |

## Strictness

Every call is checked; any violation is an error that names the place, e.g.
`view: column[2].button "add": unknown prop "colour"`. Errors: unknown node
type, unknown prop, wrong prop type or enum value, missing required prop,
missing `id`, duplicate `id`, wrong child count, unknown effect or
subscription, unknown or missing effect field, undeclared capability, any
limit, unsupported value types, and script errors (with the script line).

On error the tile keeps its last good view and shows the error inside the
tile; the rest of the app is unaffected.

## Trust

Tiles follow button-script trust. A tile from a locally created profile runs
freely. A tile from an imported profile runs nothing (not even `init`/`view`)
until approved: it lists its capabilities and offers "Run once" (this app run)
or "Trust this code". Trust is bound to a digest of the definition and the
script, so any edit asks again. While run-once but untrusted, privileged
effects (`shell`, `prompt`, `insert`, `task`, starting a `stream`) ask
"Run once / Trust this code / Deny" inside the tile.

## Example

```rhai
// capabilities = ["shell", "timer"]
fn init(params, saved) {
    #{ output: "", interval: params.interval ?? 5000 }
}

fn view(state, ctx) {
    ui.column(#{ spacing: "s" }, [
        ui.row([ui.text("Uptime", #{ role: "heading" }), ui.button("run", "Refresh", #{ tone: "ghost" })]),
        ui.code(state.output),
    ])
}

fn update(state, event, ctx) {
    if event.kind == "timer" || event.id == "run" {
        return #{ state: state, effects: [fx.task("up", "uptime")] };
    }
    if event.kind == "effect_result" {
        state.output = event.value.stdout;
    }
    state
}

fn subscriptions(state, ctx) {
    [sub.timer("tick", state.interval)]
}
```
