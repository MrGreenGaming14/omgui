//! Slide-show transitions, composited on the CPU from the outgoing and incoming slide images.

use omgui_surfaces::docs::{Rgba, Transition, TransitionKind};

const BLACK: [u8; 4] = [0, 0, 0, 255];

/// An image to sample from: its size and RGBA rows.
#[derive(Clone, Copy)]
pub struct Source<'a> { pub width: u32, pub height: u32, pub pixels: &'a [u8] }

impl Source<'_> {
    /// The pixel under `(x, y)` in output coordinates of an `out_w` × `out_h` frame; `None` outside.
    /// Sources of another size are stretched onto the frame.
    fn at(&self, x: f32, y: f32, out_w: f32, out_h: f32) -> Option<[u8; 4]> {
        if x < 0.0 || y < 0.0 || x >= out_w || y >= out_h { return None }
        let (sx, sy) = ((x * self.width as f32 / out_w) as u32, (y * self.height as f32 / out_h) as u32);
        if sx >= self.width || sy >= self.height { return None }
        let i = (sy as usize * self.width as usize + sx as usize) * 4;
        self.pixels.get(i..i + 4).map(|p| [p[0], p[1], p[2], p[3]])
    }
}

/// `to` entering over `from` at `progress` (0 = only `from`, 1 = only `to`).
pub fn composite(from: Source<'_>, to: Rgba, transition: &Transition, progress: f32) -> Rgba {
    let p = progress.clamp(0.0, 1.0);
    if transition.kind == TransitionKind::Cut || p >= 1.0 { return to }
    let (w, h) = (to.width as f32, to.height as f32);
    let next = Source { width: to.width, height: to.height, pixels: &to.data };
    let (dx, dy) = match transition.direction {
        (0.0, 0.0) => (1.0, 0.0),
        d => d,
    };
    // Where the incoming page sits relative to its final place (push, cover) and where the outgoing one went (push, uncover).
    let incoming = ((p - 1.0) * dx * w, (p - 1.0) * dy * h);
    let outgoing = (p * dx * w, p * dy * h);
    let mut data = Vec::with_capacity(to.data.len());
    for y in 0..to.height {
        for x in 0..to.width {
            let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
            let old = |ox: f32, oy: f32| from.at(fx - ox, fy - oy, w, h);
            let new = |ox: f32, oy: f32| next.at(fx - ox, fy - oy, w, h);
            let pixel = match transition.kind {
                TransitionKind::Cut => unreachable!("cut returns early"),
                TransitionKind::Fade => blend(old(0.0, 0.0).unwrap_or(BLACK), new(0.0, 0.0).unwrap_or(BLACK), p),
                TransitionKind::Push => new(incoming.0, incoming.1).or_else(|| old(outgoing.0, outgoing.1)).unwrap_or(BLACK),
                TransitionKind::Cover => new(incoming.0, incoming.1).or_else(|| old(0.0, 0.0)).unwrap_or(BLACK),
                TransitionKind::Uncover => old(outgoing.0, outgoing.1).or_else(|| new(0.0, 0.0)).unwrap_or(BLACK),
                TransitionKind::Wipe => {
                    // Position along the direction of travel, 0 where the wipe starts and 1 where it ends.
                    let along = ((fx / w - 0.5) * dx + (fy / h - 0.5) * dy) / (dx.abs() + dy.abs()) + 0.5;
                    if along < p { new(0.0, 0.0) } else { old(0.0, 0.0) }.unwrap_or(BLACK)
                }
                TransitionKind::Split => {
                    let from_centre = if dx != 0.0 { (fx / w - 0.5).abs() } else { (fy / h - 0.5).abs() } * 2.0;
                    if from_centre < p { new(0.0, 0.0) } else { old(0.0, 0.0) }.unwrap_or(BLACK)
                }
                TransitionKind::Zoom => {
                    let s = p.max(1e-3);
                    let (cx, cy) = (w / 2.0, h / 2.0);
                    let (sx, sy) = (cx + (fx - cx) / s, cy + (fy - cy) / s);
                    next.at(sx, sy, w, h).or_else(|| old(0.0, 0.0)).unwrap_or(BLACK)
                }
            };
            data.extend_from_slice(&pixel);
        }
    }
    Rgba { width: to.width, height: to.height, data }
}

fn blend(a: [u8; 4], b: [u8; 4], t: f32) -> [u8; 4] {
    std::array::from_fn(|i| (a[i] as f32 + (b[i] as f32 - a[i] as f32) * t).round() as u8)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transitions_composite_both_slides() {
        let (red, blue) = (Rgba::filled(8, 4, [255, 0, 0, 255]), Rgba::filled(8, 4, [0, 0, 255, 255]));
        let from = Source { width: red.width, height: red.height, pixels: &red.data };
        let run = |kind, direction, p| composite(from, blue.clone(), &Transition { kind, duration_ms: 500, direction }, p);
        let fade = run(TransitionKind::Fade, (0.0, 0.0), 0.5);
        assert_eq!(fade.pixel(3, 2), Some([128, 0, 128, 255]), "the fade midpoint mixes both slides");
        assert_ne!(fade.data, red.data);
        assert_ne!(fade.data, blue.data);
        assert_eq!(run(TransitionKind::Fade, (0.0, 0.0), 0.0).data, red.data);
        assert_eq!(run(TransitionKind::Fade, (0.0, 0.0), 1.0).data, blue.data);
        // Pushing left: the new slide enters from the right while the old one leaves to the left.
        let push = run(TransitionKind::Push, (-1.0, 0.0), 0.5);
        assert_eq!((push.pixel(1, 1), push.pixel(6, 1)), (Some([255, 0, 0, 255]), Some([0, 0, 255, 255])));
        let wipe = run(TransitionKind::Wipe, (1.0, 0.0), 0.25);
        assert_eq!((wipe.pixel(0, 0), wipe.pixel(7, 0)), (Some([0, 0, 255, 255]), Some([255, 0, 0, 255])), "a rightward wipe reveals from the left");
        let split = run(TransitionKind::Split, (1.0, 0.0), 0.5);
        assert_eq!((split.pixel(4, 0), split.pixel(0, 0)), (Some([0, 0, 255, 255]), Some([255, 0, 0, 255])), "a split opens from the centre");
        let zoom = run(TransitionKind::Zoom, (0.0, 0.0), 0.5);
        assert_eq!((zoom.pixel(4, 2), zoom.pixel(0, 0)), (Some([0, 0, 255, 255]), Some([255, 0, 0, 255])), "zoom grows the new slide from the centre");
        let uncover = run(TransitionKind::Uncover, (0.0, 1.0), 0.5);
        assert_eq!((uncover.pixel(0, 0), uncover.pixel(0, 3)), (Some([0, 0, 255, 255]), Some([255, 0, 0, 255])), "uncover slides the old slide down off the new one");
        assert_eq!(run(TransitionKind::Cut, (0.0, 0.0), 0.1).data, blue.data);
    }
}
