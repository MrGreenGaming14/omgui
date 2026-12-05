//! Tile view renderer: maps validated v1 nodes onto ui-kit widgets and keeps
//! the widget-local state (input drafts, editors, collection scroll) between views.

use std::collections::{HashMap, HashSet};
use std::path::{Component, Path};

use iced::widget::{Column, Row, Space, Stack, button, center, column, container, image, markdown, progress_bar, radio, row, rule, scrollable, slider, text, text_editor, toggler, tooltip};
use iced::{Alignment, Element, Fill, FillPortion, Length, Padding};
use omgui_tile_api::{Event, Node};
use omgui_ui_kit::icons::{Icon, tinted};
use omgui_ui_kit::style::{self as kit, ButtonKind, Surface, Tone};
use omgui_ui_kit::theme::{LayoutRole, SpaceRole as Sp, TextRole as T, sp, text_size as ts, tokens, width};
use omgui_ui_kit::widgets::{action, badge, check, collapsible, editor, field, label, mono_block, pick, plain, row_button, tip};
use serde_json::{Map, Value};

/// Widget-local state of one tile instance.
#[derive(Default)]
pub struct Local {
    drafts: HashMap<String, Draft>,
    editors: HashMap<String, Editor>,
    sections: HashMap<String, bool>,
    scroll: HashMap<String, (f32, f32)>,
    markdown: HashMap<String, Vec<markdown::Item>>,
}

/// Text typed into an `input`/`number` that the tile has not echoed back yet.
#[derive(Default)]
struct Draft {
    seen: Value,
    text: Option<String>,
    number: Option<(Option<f64>, Option<f64>)>,
}

struct Editor {
    seen: Value,
    content: text_editor::Content,
}

#[derive(Clone, Debug)]
pub enum Input {
    Event(Event),
    Draft { id: String, value: String },
    Edit { id: String, action: text_editor::Action },
    Scroll { id: String, offset: f32, height: f32 },
    Section { id: String },
}

impl Local {
    /// Reconciles with a new view: drafts survive while their prop value is unchanged.
    pub fn sync(&mut self, node: &Node) {
        let mut next = Local::default();
        self.collect(node, &mut next);
        let live: HashSet<&str> = collections(node).into_iter().collect();
        next.scroll = std::mem::take(&mut self.scroll).into_iter().filter(|(id, _)| live.contains(id.as_str())).collect();
        *self = next;
    }

    fn collect(&mut self, node: &Node, next: &mut Local) {
        let id = node.id.clone().unwrap_or_default();
        let seen = node.props.get("value").cloned().unwrap_or(Value::Null);
        match node.kind.as_str() {
            "input" | "number" => {
                let mut draft = self.drafts.remove(&id).filter(|d| d.seen == seen).unwrap_or_default();
                draft.seen = seen;
                draft.number = (node.kind == "number").then(|| (num(&node.props, "min"), num(&node.props, "max")));
                next.drafts.insert(id, draft);
            }
            "textarea" => {
                // Keep the editor (and its cursor) when the prop is unchanged or echoes the current text.
                let mut editor = self.editors.remove(&id).filter(|e| e.seen == seen || seen.as_str().is_some_and(|v| v == e.content.text())).unwrap_or_else(|| Editor { content: text_editor::Content::with_text(seen.as_str().unwrap_or_default()), seen: Value::Null });
                editor.seen = seen;
                next.editors.insert(id, editor);
            }
            "section" => _ = next.sections.insert(id, flag(&node.props, "open")),
            "markdown" => {
                let source = str_prop(&node.props, "text").to_owned();
                let items = self.markdown.remove(&source).unwrap_or_else(|| markdown::parse(&source).collect());
                next.markdown.insert(source, items);
            }
            _ => {}
        }
        for child in &node.children { self.collect(child, next) }
    }
}

fn collections(node: &Node) -> Vec<&str> {
    let mut out: Vec<&str> = node.children.iter().flat_map(collections).collect();
    if matches!(node.kind.as_str(), "list" | "table" | "tree") { out.extend(node.id.as_deref()) }
    out
}

/// Applies a widget input to the local state; returns the event for the tile's `update`.
pub fn apply(local: &mut Local, input: Input) -> Option<Event> {
    match input {
        Input::Event(e) => Some(e),
        Input::Draft { id, value } => {
            let draft = local.drafts.entry(id.clone()).or_default();
            draft.text = Some(value.clone());
            let value = match draft.number {
                None => Value::String(value),
                Some((min, max)) => {
                    let n = value.trim().parse::<f64>().ok().filter(|n| n.is_finite() && min.is_none_or(|m| *n >= m) && max.is_none_or(|m| *n <= m))?;
                    number(n)
                }
            };
            Some(Event { kind: "change".into(), id, value })
        }
        Input::Edit { id, action } => {
            let editor = local.editors.get_mut(&id)?;
            let edit = action.is_edit();
            editor.content.perform(action);
            edit.then(|| Event { kind: "change".into(), id, value: Value::String(editor.content.text()) })
        }
        Input::Scroll { id, offset, height } => {
            local.scroll.insert(id, (offset, height));
            None
        }
        Input::Section { id } => local.sections.get(&id).map(|open| Event { kind: "toggle".into(), id, value: Value::Bool(!open) }),
    }
}

#[derive(Clone, Copy)]
struct Cx<'a> {
    instance: &'a str,
    local: &'a Local,
    dir: &'a Path,
}

impl Cx<'_> {
    fn wid(&self, parts: &[&str]) -> iced::widget::Id { iced::widget::Id::from(format!("{}/{}", self.instance, parts.join("/"))) }
}

/// Renders a validated view tree; widget ids are `<instance>/<node id>`.
pub fn view<'a>(instance: &'a str, node: &'a Node, local: &'a Local, dir: &'a Path) -> Element<'a, Input> { render(Cx { instance, local, dir }, node) }

fn render<'a>(cx: Cx<'a>, node: &'a Node) -> Element<'a, Input> {
    let p = &node.props;
    let id = node.id.as_deref().unwrap_or_default();
    let children = || node.children.iter().map(move |c| render(cx, c));
    match node.kind.as_str() {
        // Width/height are only set when given, so a box still grows to fit `fill` children.
        "column" => {
            let mut c = Column::with_children(children()).spacing(space(p, "spacing")).padding(space(p, "padding")).align_x(align(p));
            if let Some(w) = opt_length(p, "width") { c = c.width(w) }
            if let Some(h) = opt_length(p, "height") { c = c.height(h) }
            c.into()
        }
        "row" => {
            let mut r = Row::with_children(children()).spacing(space(p, "spacing")).padding(space(p, "padding")).align_y(align(p));
            if let Some(w) = opt_length(p, "width") { r = r.width(w) }
            if let Some(h) = opt_length(p, "height") { r = r.height(h) }
            if flag(p, "wrap") { r.wrap().into() } else { r.into() }
        }
        "stack" => Stack::with_children(children()).into(),
        "scroll" => {
            let bar = scrollable::Scrollbar::default;
            let direction = match str_prop(p, "direction") {
                "horizontal" => scrollable::Direction::Horizontal(bar()),
                "both" => scrollable::Direction::Both { vertical: bar(), horizontal: bar() },
                _ => scrollable::Direction::Vertical(bar()),
            };
            let mut s = scrollable(Column::with_children(children())).direction(direction).style(kit::scrollbar);
            if let Some(h) = opt_length(p, "height") { s = s.height(h) }
            match node.id.as_deref() { Some(id) => s.id(cx.wid(&[id])).into(), None => s.into() }
        }
        "spacer" => Space::new().width(length(p, "width")).height(length(p, "height")).into(),
        "divider" => rule::horizontal(1).style(kit::rule).into(),
        "section" => {
            let body = move || Column::with_children(children()).spacing(sp(Sp::S)).into();
            collapsible(str_prop(p, "title"), flag(p, "open"), Input::Section { id: id.to_owned() }, body)
        }
        "card" => {
            // `none` draws no background: a flat (optionally pressable) row.
            let surface = match str_prop(p, "surface") { "raised" => Some(Surface::Raised), "well" => Some(Surface::Well), "attention" => Some(Surface::Attention), "none" => None, _ => Some(Surface::Card) };
            let pad = if p.contains_key("padding") { Padding::new(space(p, "padding")) } else { surface.map_or(Padding::new(sp(Sp::S)), |s| kit::surface_padding(s, sp(Sp::M))) };
            let body = Column::with_children(children()).spacing(space(p, "spacing")).align_x(align(p)).width(Fill);
            let inner: Element<'a, Input> = match node.id.as_deref() {
                Some(id) => {
                    let kind = ButtonKind::Row { selected: flag(p, "selected") };
                    let b = button(body).width(Fill).padding(pad).style(kit::button(kind)).on_press(event("press", id, Value::Null));
                    container(b).id(cx.wid(&[id])).into()
                }
                None => container(body).padding(pad).into(),
            };
            // Cards fill the row by default; `width: "shrink"` opts out.
            let w = if p.contains_key("width") { length(p, "width") } else { Fill };
            let mut c = container(inner).width(w).clip(true);
            if let Some(s) = surface { c = c.style(kit::container(s)) }
            if let Some(h) = opt_length(p, "height") { c = c.height(h) }
            c.into()
        }
        "text" => {
            let t = label(str_prop(p, "text"), role(p), tone(p));
            let t: Element<'a, Input> = if p.get("wrap").and_then(Value::as_bool) == Some(false) { t.wrapping(text::Wrapping::None).into() } else { t.into() };
            if p.contains_key("width") { container(t).width(length(p, "width")).clip(true).into() } else { t }
        }
        "markdown" => match cx.local.markdown.get(str_prop(p, "text")) {
            // Links are inert in v1: the section lookup for an empty id yields no event.
            Some(items) => markdown::view(items, kit::markdown(&tokens())).map(|_| Input::Section { id: String::new() }),
            None => label(str_prop(p, "text"), T::Body, Tone::Normal).into(),
        },
        "code" => mono_block(str_prop(p, "text")),
        "badge" => badge(str_prop(p, "text"), tone(p)),
        "icon" => Icon::parse(str_prop(p, "name")).map_or_else(|| Space::new().into(), |i| tinted(i, role(p), tone(p)).into()),
        "image" => image_view(cx, p),
        "button" => {
            let kind = match str_prop(p, "tone") { "primary" => ButtonKind::Primary, "danger" => ButtonKind::Danger, "ghost" => ButtonKind::Ghost, _ => ButtonKind::Secondary };
            let on = (!flag(p, "disabled")).then(|| event("press", id, Value::Null));
            let b = match p.get("icon").and_then(Value::as_str).and_then(Icon::parse) {
                Some(icon) if flag(p, "compact") => {
                    let b = button(tinted(icon, T::Body, Tone::Muted)).padding(kit::button_padding(kind, sp(Sp::Xs))).style(kit::button(kind)).on_press_maybe(on);
                    return container(tip(b, str_prop(p, "label"), tooltip::Position::Bottom)).id(cx.wid(&[id])).into();
                }
                Some(icon) => button(row![tinted(icon, T::Label, Tone::Normal), plain(str_prop(p, "label"), T::Label)].spacing(sp(Sp::Xs)).align_y(Alignment::Center))
                    .padding(kit::button_padding(kind, [sp(Sp::Xs), sp(Sp::S)]))
                    .style(kit::button(kind))
                    .on_press_maybe(on),
                None => action(str_prop(p, "label"), kind, on),
            };
            container(b).id(cx.wid(&[id])).into()
        }
        "checkbox" => container(check(flag(p, "checked"), str_prop(p, "label"), move |v| event("toggle", id, Value::Bool(v)))).id(cx.wid(&[id])).into(),
        "toggle" => {
            let t = toggler(flag(p, "on")).label(str_prop(p, "label")).size(ts(T::Body)).text_size(ts(T::Label)).font(tokens().font(T::Label)).on_toggle(move |v| event("toggle", id, Value::Bool(v)));
            container(t).id(cx.wid(&[id])).into()
        }
        "radio" => {
            let opts = options(p);
            let selected = opts.iter().position(|o| Some(&o.value) == p.get("selected"));
            let radios = opts.into_iter().enumerate().map(|(i, o)| {
                let value = o.value;
                let r = radio(o.label, i, selected, move |_| event("select", id, value.clone())).size(ts(T::Body)).text_size(ts(T::Label)).font(tokens().font(T::Label));
                container(r).id(cx.wid(&[id, &i.to_string()])).into()
            });
            titled(str_prop(p, "label"), Column::with_children(radios).spacing(sp(Sp::Xs)))
        }
        "select" => {
            let opts = options(p);
            let selected = opts.iter().find(|o| Some(&o.value) == p.get("selected")).cloned();
            let picker = pick(opts, selected, str_prop(p, "placeholder"), move |o: Opt| event("select", id, o.value));
            titled(str_prop(p, "label"), container(picker).id(cx.wid(&[id])))
        }
        "input" => {
            let draft = cx.local.drafts.get(id).and_then(|d| d.text.as_deref());
            let value = draft.unwrap_or(str_prop(p, "value"));
            // Inline inputs show their label as the placeholder instead of a caption.
            let inline = flag(p, "inline");
            let hint = match str_prop(p, "placeholder") { "" if inline => str_prop(p, "label"), h => h };
            let input = field(hint, value, move |v| Input::Draft { id: id.to_owned(), value: v })
                .id(cx.wid(&[id]))
                .secure(flag(p, "secret"))
                .on_submit(event("submit", id, Value::String(value.to_owned())));
            if inline { input.into() } else { titled(str_prop(p, "label"), input) }
        }
        "textarea" => match cx.local.editors.get(id) {
            Some(e) => titled(str_prop(p, "label"), editor(&e.content, str_prop(p, "placeholder"), Some(move |a| Input::Edit { id: id.to_owned(), action: a }))),
            None => titled(str_prop(p, "label"), label(str_prop(p, "value"), T::Body, Tone::Normal)),
        },
        "number" => {
            let shown = cx.local.drafts.get(id).and_then(|d| d.text.clone()).unwrap_or_else(|| p.get("value").filter(|v| v.is_number()).map(Value::to_string).unwrap_or_default());
            titled(str_prop(p, "label"), field("", &shown, move |v| Input::Draft { id: id.to_owned(), value: v }).id(cx.wid(&[id])))
        }
        "slider" => {
            let (min, max) = (num(p, "min").unwrap_or_default(), num(p, "max").unwrap_or_default());
            let value = num(p, "value").unwrap_or(min);
            let mut s = slider(min..=max.max(min), value, move |v| event("change", id, number(v))).style(kit::appearance_slider);
            s = s.step(slider_step(p, min, max));
            let head = row![label(str_prop(p, "label"), T::Caption, Tone::Muted), Space::new().width(Fill), label(number(value).to_string(), T::Caption, Tone::Faint)];
            column![head, container(s).id(cx.wid(&[id]))].spacing(sp(Sp::Xs)).into()
        }
        "list" => list_view(cx, id, p),
        "table" => table_view(cx, id, p),
        "tree" => tree_view(cx, id, p),
        "progress" => {
            let bar = progress_bar(0.0..=1.0, num(p, "value").unwrap_or_default().clamp(0.0, 1.0) as f32).girth(sp(Sp::Xs) + 2.0).style(kit::progress);
            column![].push(p.get("label").and_then(Value::as_str).map(|l| label(l, T::Caption, Tone::Muted))).push(bar).spacing(sp(Sp::Xs)).into()
        }
        "spinner" => {
            let l = p.get("label").and_then(Value::as_str);
            let icon = tinted(Icon::LoaderCircle, T::Body, Tone::Accent);
            let r = row![icon].push(l.map(|l| label(l, T::Label, Tone::Muted))).spacing(sp(Sp::S)).align_y(Alignment::Center);
            match l { Some(l) => tip(r, l, tooltip::Position::Bottom), None => r.into() }
        }
        "empty" => {
            let icon = p.get("icon").and_then(Value::as_str).and_then(Icon::parse).map(|i| tinted(i, T::Title, Tone::Faint));
            center(column![].push(icon).push(label(str_prop(p, "text"), T::Body, Tone::Muted)).spacing(sp(Sp::S)).align_x(Alignment::Center)).padding(sp(Sp::L)).into()
        }
        _ => Space::new().into(),
    }
}

fn image_view<'a>(cx: Cx<'a>, p: &'a Map<String, Value>) -> Element<'a, Input> {
    let rel = Path::new(str_prop(p, "path"));
    if rel.as_os_str().is_empty() || !rel.components().all(|c| matches!(c, Component::Normal(_) | Component::CurDir)) {
        return label(format!("image path outside the profile: {}", rel.display()), T::Caption, Tone::Danger).into();
    }
    image(image::Handle::from_path(cx.dir.join(rel))).width(length(p, "width")).into()
}

/// A visible caption above an interactive widget: its accessible label.
fn titled<'a>(title: &'a str, content: impl Into<Element<'a, Input>>) -> Element<'a, Input> { column![label(title, T::Caption, Tone::Muted), content.into()].spacing(sp(Sp::Xs)).into() }

fn event(kind: &str, id: &str, value: Value) -> Input { Input::Event(Event { kind: kind.into(), id: id.into(), value }) }

fn str_prop<'a>(p: &'a Map<String, Value>, key: &str) -> &'a str { p.get(key).and_then(Value::as_str).unwrap_or_default() }

fn flag(p: &Map<String, Value>, key: &str) -> bool { p.get(key).and_then(Value::as_bool).unwrap_or(false) }

fn num(p: &Map<String, Value>, key: &str) -> Option<f64> { p.get(key).and_then(Value::as_f64) }

/// Whole numbers go to the tile as ints so scripts can compare them with `==`.
/// Explicit `step`, else 1/100 of the range (iced's default of 1 would snap 0..1 sliders to the ends).
fn slider_step(p: &Map<String, Value>, min: f64, max: f64) -> f64 {
    num(p, "step").filter(|s| *s > 0.0).unwrap_or_else(|| if max > min { (max - min) / 100.0 } else { 1.0 })
}

fn number(n: f64) -> Value {
    if n.fract() == 0.0 && n.abs() < 9_007_199_254_740_992.0 { Value::from(n as i64) } else { serde_json::Number::from_f64(n).map_or(Value::Null, Value::Number) }
}

fn space(p: &Map<String, Value>, key: &str) -> f32 { p.get(key).and_then(Value::as_str).and_then(Sp::parse).map_or(0.0, sp) }

fn length(p: &Map<String, Value>, key: &str) -> Length {
    match p.get(key) {
        Some(Value::String(s)) if s == "fill" => Fill,
        Some(Value::Number(n)) => n.as_f64().map_or(Length::Shrink, |n| Length::from(n as f32)),
        _ => Length::Shrink,
    }
}

fn opt_length(p: &Map<String, Value>, key: &str) -> Option<Length> { p.contains_key(key).then(|| length(p, key)) }

fn align(p: &Map<String, Value>) -> Alignment {
    match str_prop(p, "align") { "center" => Alignment::Center, "end" => Alignment::End, _ => Alignment::Start }
}

fn role(p: &Map<String, Value>) -> T { p.get("role").and_then(Value::as_str).and_then(T::parse).unwrap_or(T::Body) }

fn tone(p: &Map<String, Value>) -> Tone { p.get("tone").and_then(Value::as_str).and_then(Tone::parse).unwrap_or(Tone::Normal) }

fn tone_of(v: &Value) -> Tone { v.get("tone").and_then(Value::as_str).and_then(Tone::parse).unwrap_or(Tone::Normal) }

#[derive(Clone, Debug, PartialEq)]
struct Opt {
    value: Value,
    label: String,
}

impl std::fmt::Display for Opt {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str(&self.label) }
}

fn options(p: &Map<String, Value>) -> Vec<Opt> {
    let items = p.get("options").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
    items.iter().map(|o| Opt { value: o.get("value").cloned().unwrap_or(Value::Null), label: o.get("label").map(text_of).unwrap_or_default() }).collect()
}

fn text_of(v: &Value) -> String { v.as_str().map_or_else(|| v.to_string(), str::to_owned) }

fn items<'a>(p: &'a Map<String, Value>, key: &str) -> &'a [Value] { p.get(key).and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default() }

fn field_str<'a>(v: &'a Value, key: &str) -> &'a str { v.get(key).and_then(Value::as_str).unwrap_or_default() }

/// Fixed collection row height: one body line (plus a caption line when rows carry details).
fn row_height(detail: bool) -> f32 {
    let t = tokens();
    let lines = ts(T::Body) + if detail { ts(T::Caption) } else { 0.0 };
    (lines * t.line_height).ceil() + 2.0 * sp(Sp::Xs)
}

/// The visible slice of `count` fixed-height rows plus its viewport height.
fn window(cx: Cx<'_>, id: &str, count: usize, h: f32) -> (std::ops::Range<usize>, f32) {
    let viewport = (count as f32 * h).min(width(LayoutRole::TallHeight));
    let (offset, height) = cx.local.scroll.get(id).copied().unwrap_or((0.0, viewport));
    let first = ((offset / h).floor().max(0.0) as usize).min(count);
    let last = (((offset + height.max(viewport)) / h).ceil() as usize + 1).min(count);
    (first..last.max(first), viewport)
}

fn virtual_rows<'a>(cx: Cx<'a>, id: &'a str, rows: Vec<Element<'a, Input>>, range: std::ops::Range<usize>, count: usize, h: f32, viewport: f32) -> Element<'a, Input> {
    let top = Space::new().height(range.start as f32 * h);
    let bottom = Space::new().height((count - range.end) as f32 * h);
    let body = Column::with_children(rows.into_iter().map(|r| container(r).height(h).clip(true).into())).push(bottom);
    let body = column![top, body].width(Fill);
    scrollable(body)
        .id(cx.wid(&[id]))
        .height(viewport)
        .style(kit::scrollbar)
        .on_scroll(move |v| Input::Scroll { id: id.to_owned(), offset: v.absolute_offset().y, height: v.bounds().height })
        .into()
}

fn list_view<'a>(cx: Cx<'a>, id: &'a str, p: &'a Map<String, Value>) -> Element<'a, Input> {
    let all = items(p, "items");
    let h = row_height(all.iter().any(|i| i.get("detail").is_some()));
    let (range, viewport) = window(cx, id, all.len(), h);
    let selected = p.get("selected").and_then(Value::as_str);
    let rows = all[range.clone()].iter().map(|item| {
        let key = field_str(item, "id");
        let text = column![label(field_str(item, "text"), T::Body, tone_of(item)).wrapping(text::Wrapping::None)].push(item.get("detail").and_then(Value::as_str).map(|d| label(d, T::Caption, Tone::Faint).wrapping(text::Wrapping::None)));
        let line = row![text, Space::new().width(Fill)].push(item.get("badge").and_then(Value::as_str).map(|b| badge(b, tone_of(item)))).align_y(Alignment::Center);
        row_button(line, selected == Some(key), event("select", id, Value::String(key.to_owned())))
    });
    titled(str_prop(p, "label"), virtual_rows(cx, id, rows.collect(), range, all.len(), h, viewport))
}

fn table_view<'a>(cx: Cx<'a>, id: &'a str, p: &'a Map<String, Value>) -> Element<'a, Input> {
    let columns = items(p, "columns");
    // Relative column shares; cells beyond the declared columns get 1.
    let shares: Vec<u16> = columns.iter().map(|c| c.get("width").and_then(Value::as_u64).map_or(1, |w| w.clamp(1, 100) as u16)).collect();
    let share = |i: usize| FillPortion(shares.get(i).copied().unwrap_or(1));
    let sort = p.get("sort");
    let (sorted, desc) = (sort.map(|s| field_str(s, "column")), sort.and_then(|s| s.get("desc")).and_then(Value::as_bool).unwrap_or(false));
    let head = columns.iter().enumerate().map(|(i, c)| {
        let col = field_str(c, "id");
        let title = label(field_str(c, "title"), T::Label, Tone::Muted).wrapping(text::Wrapping::None);
        let cell: Element<'a, Input> = if c.get("sortable").and_then(Value::as_bool).unwrap_or(false) {
            let arrow = (sorted == Some(col)).then(|| tinted(if desc { Icon::ChevronDown } else { Icon::ChevronUp }, T::Caption, Tone::Muted));
            let next = Value::Object(Map::from_iter([("column".to_owned(), Value::String(col.to_owned())), ("desc".to_owned(), Value::Bool(sorted == Some(col) && !desc))]));
            button(row![title].push(arrow).spacing(sp(Sp::Xs)).align_y(Alignment::Center))
                .padding(kit::button_padding(ButtonKind::Flat, Padding::ZERO))
                .style(kit::button(ButtonKind::Flat))
                .on_press(event("sort", id, next))
                .into()
        } else {
            title.into()
        };
        container(cell).width(share(i)).clip(true).into()
    });
    let head = container(Row::with_children(head).spacing(sp(Sp::S))).padding([sp(Sp::Xs), sp(Sp::S)]);
    let all = items(p, "rows");
    let h = row_height(false);
    let (range, viewport) = window(cx, id, all.len(), h);
    let selected = p.get("selected").and_then(Value::as_str);
    let rows = all[range.clone()].iter().map(|r| {
        let key = field_str(r, "id");
        let cells = r.get("cells").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
        let cells = cells.iter().enumerate().map(|(i, c)| container(label(text_of(c), T::Body, Tone::Normal).wrapping(text::Wrapping::None)).width(share(i)).clip(true).into());
        row_button(Row::with_children(cells).spacing(sp(Sp::S)), selected == Some(key), event("select", id, Value::String(key.to_owned())))
    });
    titled(str_prop(p, "label"), column![head, rule::horizontal(1).style(kit::rule), virtual_rows(cx, id, rows.collect(), range, all.len(), h, viewport)])
}

fn flatten<'a>(nodes: &'a [Value], depth: usize, open: &HashSet<&str>, out: &mut Vec<(usize, &'a Value)>) {
    for n in nodes {
        out.push((depth, n));
        if open.contains(field_str(n, "id")) { flatten(items_of(n), depth + 1, open, out) }
    }
}

fn items_of(v: &Value) -> &[Value] { v.get("children").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default() }

fn tree_view<'a>(cx: Cx<'a>, id: &'a str, p: &'a Map<String, Value>) -> Element<'a, Input> {
    let open: HashSet<&str> = items(p, "expanded").iter().filter_map(Value::as_str).collect();
    let mut visible = Vec::new();
    flatten(items(p, "nodes"), 0, &open, &mut visible);
    let h = row_height(false);
    let (range, viewport) = window(cx, id, visible.len(), h);
    let selected = p.get("selected").and_then(Value::as_str);
    let rows = visible[range.clone()].iter().map(|&(depth, n)| {
        let key = field_str(n, "id");
        let indent = Space::new().width(depth as f32 * sp(Sp::M));
        let toggle: Element<'a, Input> = if items_of(n).is_empty() {
            Space::new().width(ts(T::Caption) + 2.0 * sp(Sp::Xs)).into()
        } else {
            let is_open = open.contains(key);
            let chevron = tinted(if is_open { Icon::ChevronDown } else { Icon::ChevronRight }, T::Caption, Tone::Muted);
            let expand = Value::Object(Map::from_iter([("id".to_owned(), Value::String(key.to_owned())), ("open".to_owned(), Value::Bool(!is_open))]));
            let b = button(chevron).padding(kit::button_padding(ButtonKind::Ghost, sp(Sp::Xs))).style(kit::button(ButtonKind::Ghost)).on_press(event("expand", id, expand));
            tip(container(b).id(cx.wid(&[id, key, "expand"])), if is_open { "Collapse" } else { "Expand" }, tooltip::Position::Bottom)
        };
        let text = label(field_str(n, "text"), T::Body, Tone::Normal).wrapping(text::Wrapping::None);
        row![indent, toggle, row_button(text, selected == Some(key), event("select", id, Value::String(key.to_owned())))].align_y(Alignment::Center).into()
    });
    titled(str_prop(p, "label"), virtual_rows(cx, id, rows.collect(), range, visible.len(), h, viewport))
}

#[cfg(test)]
mod tests;
