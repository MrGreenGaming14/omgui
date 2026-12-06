use crate::theme::{Corners, Look, StyleKey, StyleState, tokens};
use iced::advanced::graphics::geometry::Renderer as _;
use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer::{self, Renderer as _};
use iced::advanced::widget::{Tree, Widget};
use iced::widget::{canvas, row};
use iced::{Border, Color, Element, Fill, Length, Point, Rectangle, Renderer, Size, Theme, Vector, mouse};

fn max_cut(cut: Corners<f32>) -> f32 {
    cut.top_left.max(cut.top_right).max(cut.bottom_left).max(cut.bottom_right)
}

fn chamfer(size: Size, cut: Corners<f32>, inset: f32) -> [Point; 8] {
    let limit = size.width.min(size.height) / 2.0;
    // Moving both straight edges in by `inset` shortens the intercept of a
    // parallel 45° edge by (2 - sqrt(2)) * inset.
    let adjust = |c: f32| (c.min(limit) - (2.0 - std::f32::consts::SQRT_2) * inset).max(0.0);
    let (tl, tr, bl, br) = (adjust(cut.top_left), adjust(cut.top_right), adjust(cut.bottom_left), adjust(cut.bottom_right));
    let (l, t, r, b) = (inset, inset, size.width - inset, size.height - inset);
    [Point::new(l + tl, t), Point::new(r - tr, t), Point::new(r, t + tr), Point::new(r, b - br),
        Point::new(r - br, b), Point::new(l + bl, b), Point::new(l, b - bl), Point::new(l, t + tl)]
}

pub(super) fn paint_button(renderer: &mut Renderer, bounds: Rectangle, viewport: &Rectangle, look: Look, focus: Option<Color>) {
    let width = look.border.width;
    let color = look.border.color;
    if max_cut(look.cut) == 0.0 {
        if look.bg.is_some() || width > 0.0 || look.shadow.color.a > 0.0 {
            renderer.fill_quad(renderer::Quad { bounds, border: look.border, shadow: look.shadow, ..Default::default() }, look.bg.unwrap_or(Color::TRANSPARENT)); // lint:allow no fill behind a themed outline
        }
        if let Some(color) = focus {
            let inset = width.min(bounds.width.min(bounds.height) / 4.0);
            let bounds = bounds.shrink(iced::Padding::from(inset));
            renderer.fill_quad(renderer::Quad { bounds, border: Border { color, width: 1.0, radius: look.border.radius }, ..Default::default() }, Color::TRANSPARENT); // lint:allow draw only the focus outline
        }
        return;
    }

    let size = bounds.size();
    let path = |inset| canvas::Path::new(|path| {
        let [first, rest @ ..] = chamfer(size, look.cut, inset);
        path.move_to(first);
        let mut previous = first;
        for point in rest {
            if point != previous && point != first {
                path.line_to(point);
                previous = point;
            }
        }
        path.close();
    });
    let outer = (look.bg.is_some() || look.shadow.color.a > 0.0).then(|| path(0.0));
    if let Some(path) = &outer
        && look.shadow.color.a > 0.0
    {
        paint_shadow(renderer, bounds, viewport, path, look.shadow);
    }

    let width = width.min(size.width.min(size.height) / 2.0);
    let draw_border = width > 0.0 && color.a > 0.0;
    if look.bg.is_none() && !draw_border && focus.is_none() { return; }
    let mut frame = canvas::Frame::new(renderer, size);
    if let (Some(outline), Some(bg)) = (&outer, look.bg) { frame.fill(outline, bg); }
    if draw_border {
        frame.stroke(&path(width / 2.0), canvas::Stroke::default().with_color(color).with_width(width));
    }
    if let Some(color) = focus {
        let inset = (width + 0.5).min(size.width.min(size.height) / 4.0);
        frame.stroke(&path(inset), canvas::Stroke::default().with_color(color).with_width(1.0));
    }
    renderer.with_translation(Vector::new(bounds.x, bounds.y), |r| r.draw_geometry(frame.into_geometry()));
}

fn paint_shadow(renderer: &mut Renderer, bounds: Rectangle, viewport: &Rectangle, path: &canvas::Path, shadow: iced::Shadow) {
    // Follow the polygon, not a bounding quad. Translucent bands soften its edge.
    let blur = shadow.blur_radius.min(bounds.width.max(bounds.height));
    let origin = bounds.position() + shadow.offset;
    let extent = Rectangle { x: origin.x - blur, y: origin.y - blur, width: bounds.width + 2.0 * blur, height: bounds.height + 2.0 * blur };
    let Some(clip) = extent.intersection(viewport) else { return };
    let mut frame = canvas::Frame::new(renderer, clip.size());
    frame.translate(origin - clip.position());
    if blur > 0.0 {
        for fraction in [1.0, 0.75, 0.5, 0.25] {
            frame.stroke(path, canvas::Stroke::default().with_color(shadow.color.scale_alpha(0.125)).with_width(2.0 * blur * fraction).with_line_join(canvas::LineJoin::Round));
        }
    }
    frame.fill(path, shadow.color);
    renderer.with_translation(Vector::new(clip.x, clip.y), |r| r.draw_geometry(frame.into_geometry()));
}

/// A pinned decoration in its own gutter, beside (not within) the scrolling list.
pub fn sidebar_list<'a, M: 'a>(list: impl Into<Element<'a, M>>) -> Element<'a, M> {
    let list = list.into();
    let key = StyleKey { component: "sidebar", part: "list" };
    let Some(rail) = tokens().look(key, StyleState::Base).rail else { return list };
    row![Element::new(Rail { color: rail.color, width: rail.width, gap: rail.gap }), list].height(Fill).into()
}

// Accessibility: decorative; has no focus or pointer target.
struct Rail { color: Color, width: f32, gap: f32 }

fn rail_points(size: Size, width: f32, gap: f32) -> Option<(f32, [Point; 3])> {
    let width = width.min(size.height).min((size.width - gap).max(0.0));
    if width <= 0.0 { return None; }
    let half = width / 2.0;
    let hook = (size.width - gap - width).min(size.height - width).min(3.0 * width);
    let bottom = size.height - half;
    Some((width, [Point::new(half, half), Point::new(half, bottom - hook), Point::new(half + hook, bottom)]))
}

fn fit_rail(available: f32, width: f32, gap: f32) -> (f32, f32) {
    let width = width.min(available / 4.0);
    (width, gap.min((available - 4.0 * width).max(0.0)))
}

impl<M> Widget<M, Theme, Renderer> for Rail {
    fn size(&self) -> Size<Length> { Size::new(Length::Shrink, Fill) }

    fn layout(&mut self, _: &mut Tree, _: &Renderer, limits: &layout::Limits) -> layout::Node {
        let (width, gap) = fit_rail(limits.max().width / 4.0, self.width, self.gap);
        layout::atomic(limits, 4.0 * width + gap, Fill)
    }

    fn draw(&self, _: &Tree, renderer: &mut Renderer, _: &Theme, _: &renderer::Style, layout: Layout<'_>, _: mouse::Cursor, viewport: &Rectangle) {
        let bounds = layout.bounds();
        if bounds.intersection(viewport).is_none() { return; }
        let (width, gap) = fit_rail(bounds.width, self.width, self.gap);
        let Some((width, [start, bend, end])) = rail_points(bounds.size(), width, gap) else { return };
        let path = canvas::Path::new(|p| {
            p.move_to(start);
            if bend != start { p.line_to(bend); }
            if end != bend { p.line_to(end); }
        });
        let mut frame = canvas::Frame::new(renderer, bounds.size());
        frame.stroke(&path, canvas::Stroke::default().with_width(width).with_color(self.color).with_line_join(canvas::LineJoin::Round).with_line_cap(canvas::LineCap::Round));
        renderer.with_translation(Vector::new(bounds.x, bounds.y), |r| r.draw_geometry(frame.into_geometry()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_cut_scales_with_the_control_without_bending_other_corners() {
        let cut = Corners { bottom_right: 12.0, ..Default::default() };
        let wide = chamfer(Size::new(160.0, 38.0), cut, 0.0);
        assert_eq!([wide[0], wide[1], wide[5]], [Point::ORIGIN, Point::new(160.0, 0.0), Point::new(0.0, 38.0)]);
        assert_eq!([wide[3], wide[4]], [Point::new(160.0, 26.0), Point::new(148.0, 38.0)]);
        let tiny = chamfer(Size::new(9.0, 8.0), cut, 0.0);
        assert_eq!([tiny[3], tiny[4]], [Point::new(9.0, 4.0), Point::new(5.0, 8.0)]);
    }

    #[test]
    fn hook_cannot_cross_into_list_or_past_a_short_viewport() {
        let (width, [start, bend, end]) = rail_points(Size::new(14.0, 5.0), 3.0, 2.0).unwrap();
        assert_eq!(start, bend);
        assert_eq!(end, Point::new(3.5, 3.5));
        assert!(end.x + width / 2.0 <= 12.0);
        assert_eq!(end.y + width / 2.0, 5.0);
        assert!(rail_points(Size::new(1.0, 80.0), 3.0, 2.0).is_none());
    }
}
