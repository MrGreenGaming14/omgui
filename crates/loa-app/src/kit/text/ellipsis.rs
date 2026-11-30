//! Single-line ellipsis by real font measurement.

use iced::Font;

const ELLIPSIS: &str = "…";

/// How overflowing single-line text is shortened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EllipsisMode {
    /// Keep as much of the start as fits and append `…`.
    End,
    /// Keep the last path component (`/` or `\`), eliding parent segments.
    Path,
}

/// The single-line rendered width of `content` at `size` logical pixels in `font`.
pub fn measure_text_width(content: &str, size: f32, font: Font) -> f32 {
    use iced::advanced::graphics::text::Paragraph;
    use iced::advanced::text::{self, Paragraph as _};
    use iced::{Pixels, Size, alignment};

    if content.is_empty() || size <= 0.0 || !size.is_finite() {
        return 0.0;
    }
    let shaping = if content.is_ascii() { text::Shaping::Basic } else { text::Shaping::Advanced };
    let paragraph = Paragraph::with_text(text::Text {
        content,
        bounds: Size::INFINITE,
        size: Pixels(size),
        line_height: text::LineHeight::default(),
        font,
        align_x: text::Alignment::Left,
        align_y: alignment::Vertical::Top,
        shaping,
        wrapping: text::Wrapping::None,
    });
    paragraph.min_bounds().width
}

/// `content` shortened to fit `max_width`.
pub fn ellipsize_text(content: &str, max_width: f32, size: f32, font: Font, mode: EllipsisMode) -> String {
    ellipsize_with(content, max_width, mode, &mut |candidate| measure_text_width(candidate, size, font))
}

fn ellipsize_with(text: &str, max_width: f32, mode: EllipsisMode, measure: &mut dyn FnMut(&str) -> f32) -> String {
    if text.is_empty() || max_width <= 0.0 || max_width.is_nan() {
        return String::new();
    }
    if max_width == f32::INFINITY || measure(text) <= max_width {
        return text.to_owned();
    }
    if mode == EllipsisMode::Path {
        let trimmed = text.trim_end_matches(['/', '\\']);
        if !trimmed.is_empty() && trimmed.len() < text.len() && measure(trimmed) <= max_width {
            return trimmed.to_owned();
        }
        if let Some(at) = trimmed.rfind(['/', '\\']).filter(|&at| at > 0) {
            let tail = &trimmed[at + 1..];
            let suffix = format!("{ELLIPSIS}{}{tail}", &trimmed[at..at + 1]);
            if measure(&suffix) > max_width {
                return ellipsize_with(tail, max_width, EllipsisMode::End, measure);
            }
            return longest_prefix(&trimmed[..at], &suffix, max_width, measure);
        }
    }
    if measure(ELLIPSIS) > max_width {
        return String::new();
    }
    longest_prefix(text, ELLIPSIS, max_width, measure)
}

/// The longest char prefix of `text` that fits `max_width` with `suffix` after it.
fn longest_prefix(text: &str, suffix: &str, max_width: f32, measure: &mut dyn FnMut(&str) -> f32) -> String {
    let boundaries: Vec<usize> = text.char_indices().map(|(i, _)| i).collect();
    let (mut lo, mut hi) = (0, boundaries.len());
    let with = |n: usize| format!("{}{suffix}", &text[..boundaries[n]]);
    while lo + 1 < hi {
        let mid = lo + (hi - lo) / 2;
        if measure(&with(mid)) <= max_width { lo = mid } else { hi = mid }
    }
    if boundaries.is_empty() { suffix.to_owned() } else { with(lo) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortens_to_the_measured_budget() {
        let mut mono = |s: &str| s.chars().count() as f32 * 10.0;
        let cases = [
            ("crates/kit/src/mod.rs", 210.0, EllipsisMode::Path, "crates/kit/src/mod.rs"),
            ("abcdef", 40.0, EllipsisMode::End, "abc…"),
            ("/Users/alice/projects/loa-ui-kit", 130.0, EllipsisMode::Path, "/…/loa-ui-kit"),
            (r"C:\Users\alice\projects\loa-ui-kit", 170.0, EllipsisMode::Path, r"C:\Us…\loa-ui-kit"),
            ("/alpha/beta/gamma/", 80.0, EllipsisMode::Path, "/…/gamma"),
            ("/a/b/long_component", 100.0, EllipsisMode::Path, "long_comp…"),
            ("hello/world", 4.0, EllipsisMode::Path, ""),
            ("hello", 10.0, EllipsisMode::End, "…"),
            ("café 🚀 日本語", 50.0, EllipsisMode::End, "café…"),
        ];
        for (text, width, mode, want) in cases { assert_eq!(ellipsize_with(text, width, mode, &mut mono), want, "{text} at {width}") }
        let s = "A reasonably long session title for narrow windows";
        let full = measure_text_width(s, 14.0, Font::DEFAULT);
        let cut = ellipsize_text(s, full * 0.4, 14.0, Font::DEFAULT, EllipsisMode::End);
        assert!(cut.ends_with(ELLIPSIS) && measure_text_width(&cut, 14.0, Font::DEFAULT) <= full * 0.4 + 0.5);
    }
}
