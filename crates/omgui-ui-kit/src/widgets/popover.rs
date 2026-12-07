use iced::advanced::layout::{self, Layout};
use iced::advanced::widget::{Operation, Tree, Widget};
use iced::advanced::{Clipboard, Shell, mouse, overlay, renderer};
use iced::{Element, Event, Length, Point, Rectangle, Size, Vector, touch};

pub struct Popover<'a, M, T, R> {
    anchor: Element<'a, M, T, R>,
    popup: Option<Element<'a, M, T, R>>,
    adjacent: Option<Element<'a, M, T, R>>,
    gap: f32,
    fit_anchor: bool,
    align_end: bool,
    on_dismiss: Option<M>,
}

pub fn popover<'a, M, T, R>(anchor: impl Into<Element<'a, M, T, R>>, popup: Option<Element<'a, M, T, R>>) -> Popover<'a, M, T, R> {
    Popover { anchor: anchor.into(), popup, adjacent: None, gap: 6.0, fit_anchor: true, align_end: false, on_dismiss: None }
}

impl<'a, M, T, R> Popover<'a, M, T, R> {
    pub fn adjacent(mut self, panel: Option<Element<'a, M, T, R>>) -> Self {
        self.adjacent = self.popup.as_ref().and(panel);
        self
    }

    pub fn own_width(mut self) -> Self {
        self.fit_anchor = false;
        self
    }

    /// Aligns the popup's right edge with its anchor instead of the left edge.
    pub fn align_end(mut self) -> Self {
        self.align_end = true;
        self
    }

    pub fn on_dismiss(mut self, message: M) -> Self {
        self.on_dismiss = Some(message);
        self
    }
}

impl<M: Clone, T, R: renderer::Renderer> Widget<M, T, R> for Popover<'_, M, T, R> {
    fn children(&self) -> Vec<Tree> {
        std::iter::once(&self.anchor).chain(self.popup.as_ref()).chain(self.adjacent.as_ref()).map(Tree::new).collect()
    }

    fn diff(&self, tree: &mut Tree) {
        match (&self.popup, &self.adjacent) {
            (Some(popup), Some(adjacent)) => tree.diff_children(&[self.anchor.as_widget(), popup.as_widget(), adjacent.as_widget()]),
            (Some(popup), None) => tree.diff_children(&[self.anchor.as_widget(), popup.as_widget()]),
            (None, _) => tree.diff_children(&[self.anchor.as_widget()]),
        }
    }

    fn size(&self) -> Size<Length> { self.anchor.as_widget().size() }

    fn size_hint(&self) -> Size<Length> { self.anchor.as_widget().size_hint() }

    fn layout(&mut self, tree: &mut Tree, r: &R, limits: &layout::Limits) -> layout::Node { self.anchor.as_widget_mut().layout(&mut tree.children[0], r, limits) }

    fn update(&mut self, tree: &mut Tree, e: &Event, l: Layout<'_>, c: mouse::Cursor, r: &R, cb: &mut dyn Clipboard, s: &mut Shell<'_, M>, v: &Rectangle) {
        self.anchor.as_widget_mut().update(&mut tree.children[0], e, l, c, r, cb, s, v);
    }

    fn mouse_interaction(&self, tree: &Tree, l: Layout<'_>, c: mouse::Cursor, v: &Rectangle, r: &R) -> mouse::Interaction {
        self.anchor.as_widget().mouse_interaction(&tree.children[0], l, c, v, r)
    }

    fn draw(&self, tree: &Tree, r: &mut R, t: &T, s: &renderer::Style, l: Layout<'_>, c: mouse::Cursor, v: &Rectangle) {
        self.anchor.as_widget().draw(&tree.children[0], r, t, s, l, c, v);
    }

    fn operate(&mut self, tree: &mut Tree, l: Layout<'_>, r: &R, op: &mut dyn Operation) { self.anchor.as_widget_mut().operate(&mut tree.children[0], l, r, op) }

    fn overlay<'b>(&'b mut self, tree: &'b mut Tree, l: Layout<'b>, r: &R, v: &Rectangle, at: Vector) -> Option<overlay::Element<'b, M, T, R>> {
        let mut children = tree.children.iter_mut();
        let anchor = self.anchor.as_widget_mut().overlay(children.next()?, l, r, v, at);
        let popup = self.popup.as_mut().zip(children.next()).map(|(panel, tree)| {
            let popup = Panel { panel, tree };
            let adjacent = self.adjacent.as_mut().zip(children.next()).map(|(panel, tree)| Panel { panel, tree });
            overlay::Element::new(Box::new(Overlay {
                popup, adjacent, anchor: l.bounds() + at, gap: self.gap, fit_anchor: self.fit_anchor,
                align_end: self.align_end, on_dismiss: self.on_dismiss.clone(),
            }))
        });
        match (anchor, popup) {
            (None, None) => None,
            (anchor, popup) => Some(overlay::Group::with_children(anchor.into_iter().chain(popup).collect()).overlay()),
        }
    }
}

struct Panel<'a, 'b, M, T, R> {
    panel: &'b mut Element<'a, M, T, R>,
    tree: &'b mut Tree,
}

struct Overlay<'a, 'b, M, T, R> {
    popup: Panel<'a, 'b, M, T, R>,
    adjacent: Option<Panel<'a, 'b, M, T, R>>,
    anchor: Rectangle,
    gap: f32,
    fit_anchor: bool,
    align_end: bool,
    on_dismiss: Option<M>,
}

impl<'a, 'b, M, T, R> Overlay<'a, 'b, M, T, R> {
    fn panels(&self) -> impl Iterator<Item = &Panel<'a, 'b, M, T, R>> {
        std::iter::once(&self.popup).chain(self.adjacent.as_ref())
    }

    fn panels_mut(&mut self) -> impl Iterator<Item = &mut Panel<'a, 'b, M, T, R>> {
        std::iter::once(&mut self.popup).chain(self.adjacent.as_mut())
    }
}

fn panel_layouts(l: Layout<'_>, paired: bool) -> impl Iterator<Item = Layout<'_>> {
    l.children().take(if paired { 2 } else { 0 }).chain((!paired).then_some(l))
}

impl<M: Clone, T, R: renderer::Renderer> overlay::Overlay<M, T, R> for Overlay<'_, '_, M, T, R> {
    fn layout(&mut self, r: &R, bounds: Size) -> layout::Node {
        let above = (self.anchor.y - self.gap).max(0.0);
        let below = (bounds.height - self.anchor.y - self.anchor.height - self.gap).max(0.0);
        let separation = self.gap.min(bounds.width / 3.0);
        let paired = self.adjacent.is_some();
        let max_width = if paired { (bounds.width - separation) / 2.0 } else if self.fit_anchor { self.anchor.width } else { bounds.width };
        let limits = layout::Limits::new(Size::ZERO, Size::new(max_width, above.max(below)));
        let popup = self.popup.panel.as_widget_mut().layout(self.popup.tree, r, &limits);
        let size = popup.size();
        let (size, node) = match &mut self.adjacent {
            Some(adjacent) => {
                let child = adjacent.panel.as_widget_mut().layout(adjacent.tree, r, &limits);
                let child_size = child.size();
                let x = size.width + separation;
                let size = Size::new(x + child_size.width, size.height.max(child_size.height));
                (size, layout::Node::with_children(size, vec![popup, child.move_to(Point::new(x, 0.0))]))
            }
            None => (size, popup),
        };
        let y = if size.height <= above || above >= below { self.anchor.y - self.gap - size.height } else { self.anchor.y + self.anchor.height + self.gap };
        let x = if self.align_end {
            (self.anchor.x + self.anchor.width - size.width).clamp(0.0, (bounds.width - size.width).max(0.0))
        } else if self.fit_anchor && !paired { self.anchor.x } else { self.anchor.x.min(bounds.width - size.width).max(0.0) };
        node.move_to(Point::new(x, y.max(0.0)))
    }

    fn draw(&self, r: &mut R, t: &T, s: &renderer::Style, l: Layout<'_>, c: mouse::Cursor) {
        for (panel, l) in self.panels().zip(panel_layouts(l, self.adjacent.is_some())) {
            panel.panel.as_widget().draw(panel.tree, r, t, s, l, c, &l.bounds());
        }
    }

    fn operate(&mut self, l: Layout<'_>, r: &R, op: &mut dyn Operation) {
        let paired = self.adjacent.is_some();
        op.traverse(&mut |op| {
            for (panel, l) in self.panels_mut().zip(panel_layouts(l, paired)) {
                panel.panel.as_widget_mut().operate(panel.tree, l, r, op);
            }
        });
    }

    fn update(&mut self, e: &Event, l: Layout<'_>, c: mouse::Cursor, r: &R, cb: &mut dyn Clipboard, s: &mut Shell<'_, M>) {
        let (press, point) = match e {
            Event::Mouse(mouse::Event::ButtonPressed(_)) => (true, c.position()),
            Event::Mouse(mouse::Event::ButtonReleased(_) | mouse::Event::WheelScrolled { .. }) => (false, c.position()),
            Event::Touch(touch::Event::FingerPressed { position, .. }) => (true, Some(*position)),
            Event::Touch(touch::Event::FingerLifted { position, .. }) => (false, Some(*position)),
            _ => (false, None),
        };
        let paired = self.adjacent.is_some();
        let inside = point.is_some_and(|point| panel_layouts(l, paired).any(|panel| panel.bounds().contains(point)));
        if press && !inside && !point.is_some_and(|point| self.anchor.contains(point))
            && let Some(message) = &self.on_dismiss
        {
            s.publish(message.clone());
        }
        for (panel, l) in self.panels_mut().zip(panel_layouts(l, paired)) {
            panel.panel.as_widget_mut().update(panel.tree, e, l, c, r, cb, s, &l.bounds());
        }
        if inside { s.capture_event(); }
    }

    fn mouse_interaction(&self, l: Layout<'_>, c: mouse::Cursor, r: &R) -> mouse::Interaction {
        self.panels().zip(panel_layouts(l, self.adjacent.is_some())).map(|(panel, l)| panel.panel.as_widget().mouse_interaction(panel.tree, l, c, &l.bounds(), r)).max().unwrap_or_default()
    }

    fn overlay<'c>(&'c mut self, l: Layout<'c>, r: &R) -> Option<overlay::Element<'c, M, T, R>> {
        let paired = self.adjacent.is_some();
        let mut overlays = self.panels_mut().zip(panel_layouts(l, paired)).filter_map(|(panel, l)| {
            panel.panel.as_widget_mut().overlay(panel.tree, l, r, &l.bounds(), Vector::ZERO)
        });
        let first = overlays.next()?;
        Some(match overlays.next() {
            Some(second) => overlay::Group::with_children(vec![first, second]).overlay(),
            None => first,
        })
    }
}

impl<'a, M: Clone + 'a, T: 'a, R: renderer::Renderer + 'a> From<Popover<'a, M, T, R>> for Element<'a, M, T, R> {
    fn from(p: Popover<'a, M, T, R>) -> Self { Element::new(p) }
}
