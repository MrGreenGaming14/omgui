use std::collections::{BTreeMap, HashMap};

use iced::widget::canvas::{self, Frame, LineDash, Path, Stroke};
use iced::{Element, Event, Fill, Point, Rectangle, Renderer, Size, Theme, Vector, mouse};
use omgui_jam::graph::{Graph, Node, NodeKind};
use omgui_jam::run::NodeState;
use omgui_ui_kit::text::{EllipsisMode, ellipsize_text, measure_text_width};
use omgui_ui_kit::theme::{AlphaRole, ColorRole as C, SpaceRole as S, TextRole as T, TokenSet, for_theme, tokens};

use super::{Action, editor, runs::{Progress, RunUi}};

pub(crate) type Positions = BTreeMap<String, (f32, f32)>;

pub(crate) fn view<'a>(id: &'a str, graph: &'a Graph, ui: &'a RunUi) -> Element<'a, Action> {
    let style = tokens();
    canvas::Canvas::new(Canvas { id, graph, ui, metrics: Metrics::new(&style) }).width(Fill)
        .height(style.space(S::Xl) * 12.0).into()
}

struct Canvas<'a> { id: &'a str, graph: &'a Graph, ui: &'a RunUi, metrics: Metrics }

struct Metrics { size: Size, step: Size, origin: Point, pad: f32 }

impl Metrics {
    fn new(t: &TokenSet) -> Self {
        let large = t.space(S::Xl);
        let size = Size::new(t.text(T::Body) * 12.0, t.text(T::Body) * 5.0 + t.space(S::S));
        Self { size, step: Size::new(size.width + large * 3.0, size.height + large * 2.0),
            origin: Point::new(t.space(S::M), large * 2.0), pad: t.space(S::S) }
    }
}

#[derive(Default)]
struct Gesture { drag: Option<Drag> }

struct Drag { node: Option<String>, start: Point, delta: Vector }

impl Canvas<'_> {
    fn rect(&self, index: usize, drag: Option<&Drag>) -> Rectangle {
        let id = &self.graph.nodes[index].id;
        let (x, y) = self.ui.position(id);
        let m = &self.metrics;
        let shift = drag.filter(|d| d.node.as_ref().is_none_or(|node| node == id)).map_or(Vector::ZERO, |d| d.delta);
        Rectangle::new(m.origin + self.ui.pan + Vector::new(x * m.step.width, y * m.step.height) + shift, m.size)
    }

    fn hit(&self, at: Point) -> Option<usize> {
        (0..self.graph.nodes.len()).rev().find(|&i| self.rect(i, None).contains(at))
    }
}

impl canvas::Program<Action> for Canvas<'_> {
    type State = Gesture;

    fn update(&self, state: &mut Gesture, event: &Event, bounds: Rectangle, cursor: mouse::Cursor) -> Option<canvas::Action<Action>> {
        let drag_at = || cursor.land().position_from(bounds.position());
        match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                let at = cursor.position_in(bounds)?;
                state.drag = Some(Drag { node: self.hit(at).map(|i| self.graph.nodes[i].id.clone()), start: at, delta: Vector::ZERO });
                Some(canvas::Action::capture())
            }
            Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                let drag = state.drag.as_mut()?;
                drag.delta = drag_at()? - drag.start;
                Some(canvas::Action::request_redraw().and_capture())
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                let drag = state.drag.take()?;
                let delta = drag_at().map_or(drag.delta, |p| p - drag.start);
                let moved = delta.x.hypot(delta.y) >= self.metrics.pad / 2.0;
                let action = match (drag.node, moved) {
                    (Some(id), false) => Some(editor::action(self.id, editor::Edit::Select(id))),
                    (Some(id), true) => {
                        let (x, y) = self.ui.position(&id);
                        Some(Action::Place(self.id.to_owned(), id, (x + delta.x / self.metrics.step.width, y + delta.y / self.metrics.step.height)))
                    }
                    (None, true) => Some(Action::Pan(self.id.to_owned(), self.ui.pan + delta)),
                    (None, false) => None,
                };
                Some(action.map_or_else(canvas::Action::request_redraw, canvas::Action::publish).and_capture())
            }
            Event::Window(iced::window::Event::Unfocused) if state.drag.take().is_some() => Some(canvas::Action::request_redraw()),
            _ => None,
        }
    }

    fn mouse_interaction(&self, state: &Gesture, bounds: Rectangle, cursor: mouse::Cursor) -> mouse::Interaction {
        if state.drag.is_some() { mouse::Interaction::Grabbing }
        else if let Some(at) = cursor.position_in(bounds) {
            if self.hit(at).is_some() { mouse::Interaction::Pointer } else { mouse::Interaction::Grab }
        } else { mouse::Interaction::default() }
    }

    fn draw(&self, state: &Gesture, renderer: &Renderer, theme: &Theme, bounds: Rectangle, _: mouse::Cursor) -> Vec<canvas::Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        let area = Rectangle::with_size(bounds.size());
        let t = for_theme(theme);
        frame.fill_rectangle(Point::ORIGIN, area.size(), t.color(C::Ground));
        let nodes: HashMap<_, _> = self.graph.nodes.iter().enumerate().map(|(i, node)| (node.id.as_str(), i)).collect();
        let rect = |i| self.rect(i, state.drag.as_ref());
        let mut parallel = HashMap::new();
        for edge in &self.graph.edges {
            let Some((&from, &to)) = nodes.get(edge.from.as_str()).zip(nodes.get(edge.to.as_str())) else { continue; };
            let same = parallel.entry((from, to)).or_insert(0u32);
            let loopback = edge.max_visits.is_some() && self.ui.rank(&edge.to) <= self.ui.rank(&edge.from);
            let label = match edge.max_visits {
                Some(n) => format!("{} · ≤{n}", edge.on),
                None => edge.on.clone(),
            };
            link(&mut frame, &t, rect(from), rect(to), loopback || from == to, false, *same as f32, label);
            *same += 1;
        }
        for (to, node) in self.graph.nodes.iter().enumerate() {
            for dep in &node.after {
                if let Some(&from) = nodes.get(dep.as_str()) {
                    let same = parallel.entry((from, to)).or_insert(0u32);
                    link(&mut frame, &t, rect(from), rect(to), from == to, true, *same as f32, "after".into());
                    *same += 1;
                }
            }
        }
        let dragged = state.drag.as_ref().and_then(|drag| nodes.get(drag.node.as_deref()?).copied());
        let draw = |frame: &mut Frame, i: usize, node: &Node| {
            let bounds = rect(i);
            if area.intersects(&bounds) {
                draw_node(frame, &t, bounds, area, node, self.ui.progress.get(&node.id), self.ui.editor.selected() == Some(i));
            }
        };
        for (i, node) in self.graph.nodes.iter().enumerate() {
            if dragged != Some(i) { draw(&mut frame, i, node); }
        }
        if let Some((i, node)) = dragged.and_then(|i| self.graph.nodes.get(i).map(|node| (i, node))) { draw(&mut frame, i, node); }
        vec![frame.into_geometry()]
    }
}

fn draw_node(frame: &mut Frame, t: &TokenSet, rect: Rectangle, area: Rectangle, node: &Node, progress: Option<&Progress>, selected: bool) {
    let state = progress.map_or(NodeState::Waiting, |p| p.state);
    let role = match state {
        NodeState::Waiting => C::Text3, NodeState::Running => C::Accent, NodeState::Asked | NodeState::Held => C::Warn,
        NodeState::Done => C::Ok, NodeState::Failed => C::Danger, NodeState::Cancelled => C::Text2,
    };
    let color = t.color(role);
    let pad = t.space(S::S);
    let outline = Path::rectangle(rect.position(), rect.size());
    frame.fill(&outline, t.color(C::Raised));
    frame.fill(&outline, color.scale_alpha(t.alpha(AlphaRole::Tint)));
    frame.stroke(&outline, Stroke::default().with_color(if selected { t.color(C::Accent) } else { t.color(C::LineStrong) })
        .with_width(if selected { 2.0 } else { 1.0 }));
    frame.fill_rectangle(rect.position(), Size::new(t.space(S::Xs), rect.height), color);
    let x = rect.x + pad + t.space(S::Xs);
    let width = rect.x + rect.width - pad - x;
    let line = t.text(T::Body) + t.space(S::Xs);
    let kind = match &node.kind {
        NodeKind::Agent(agent) => agent.agent.as_deref().unwrap_or("Agent").to_owned(),
        NodeKind::Graph { graph, .. } => format!("Graph · {graph}"),
        NodeKind::Program(program) => editor::command(program.argv.as_deref(), program.shell.as_deref()).into_owned(),
    };
    let label = progress.and_then(|p| p.outcome.as_deref()).map_or_else(|| super::runs::state(state).to_owned(), |outcome| {
        format!("{} · {outcome}", super::runs::state(state))
    });
    let visit = progress.map_or(0, |p| p.visit);
    let workers = progress.map_or(0, |p| p.workers);
    let detail = if node.for_each.is_some() || workers > 0 { format!("Visit {visit} · {workers} workers") }
        else if visit > 0 { format!("Visit {visit}") } else { "Not started".into() };
    let (name, kind_role) = if matches!(&node.kind, NodeKind::Program(_)) { (format!(">_ {}", node.id), T::Mono) } else { (node.id.clone(), T::Caption) };
    for (row, (label, role, tone)) in [(name, T::Label, C::Text), (kind, kind_role, C::Text2), (label, T::Caption, C::Text), (detail, T::Caption, C::Text2)].into_iter().enumerate() {
        let line_box = Rectangle::new(Point::new(x, rect.y + pad + row as f32 * line), Size::new(width, line));
        if area.intersects(&line_box) { text_at(frame, t, label, role, tone, line_box.position(), width, false); }
    }
}

fn link(frame: &mut Frame, t: &TokenSet, from: Rectangle, to: Rectangle, curved: bool, join: bool, lane: f32, label: String) {
    let pad = t.space(S::S);
    let role = if join { C::Text3 } else { C::Text2 };
    let color = t.color(role);
    let dashed = [t.space(S::Xs), t.space(S::Xs)];
    let mut stroke = Stroke::default().with_color(color);
    if join { stroke.line_dash = LineDash { segments: &dashed, offset: 0 }; }
    let (path, end, tangent, label_at) = if curved {
        let a = Point::new(from.center_x() + pad * 2.0, from.y);
        let b = Point::new(to.center_x() - pad * 2.0, to.y);
        let top = from.y.min(to.y) - pad * (4.0 + lane * 1.6);
        let c = Point::new(a.x + pad * 3.0, top);
        let d = Point::new(b.x - pad * 3.0, top);
        let path = Path::new(|p| { p.move_to(a); p.bezier_curve_to(c, d, b); });
        let label_at = Point::new((a.x + 3.0 * c.x + 3.0 * d.x + b.x) / 8.0, (a.y + 6.0 * top + b.y) / 8.0 - pad * 2.0);
        (path, b, b - d, label_at)
    } else {
        let shift = lane * pad;
        let a = port(from, to.center(), shift);
        let b = port(to, from.center(), shift);
        let label_at = Point::new((a.x + b.x) / 2.0, (a.y + b.y) / 2.0 - pad * 2.0);
        (Path::line(a, b), b, b - a, label_at)
    };
    frame.stroke(&path, stroke);
    let length = tangent.x.hypot(tangent.y);
    if length > f32::EPSILON {
        let unit = Vector::new(tangent.x / length, tangent.y / length);
        let base = end - unit * pad;
        let wing = Vector::new(-unit.y, unit.x) * (pad / 2.0);
        frame.fill(&Path::new(|p| { p.move_to(end); p.line_to(base + wing); p.line_to(base - wing); p.close(); }), color);
    }
    text_at(frame, t, label, T::Caption, role, label_at, from.width, true);
}

fn port(rect: Rectangle, toward: Point, shift: f32) -> Point {
    let center = rect.center();
    let delta = toward - center;
    let dx = delta.x.abs() / rect.width;
    let dy = delta.y.abs() / rect.height;
    if dx >= dy { Point::new(center.x + rect.width * delta.x.signum() / 2.0, center.y + shift.min(rect.height / 3.0)) }
    else { Point::new(center.x + shift.min(rect.width / 3.0), center.y + rect.height * delta.y.signum() / 2.0) }
}

fn text_at(frame: &mut Frame, t: &TokenSet, content: String, role: T, tone: C, position: Point, max_width: f32, center: bool) {
    let (size, font) = (t.text(role), t.font(role));
    let content = if let Some((first, _)) = content.split_once(['\n', '\r']) { format!("{first}…") } else { content };
    let content = if measure_text_width(&content, size, font) > max_width { ellipsize_text(&content, max_width, size, font, EllipsisMode::End) } else { content };
    frame.fill_text(canvas::Text { content, position, max_width, color: t.color(tone), size: size.into(), font,
        align_x: if center { iced::advanced::text::Alignment::Center } else { iced::advanced::text::Alignment::Left }, ..Default::default() });
}
