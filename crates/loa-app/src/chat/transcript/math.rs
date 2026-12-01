//! Offline LaTeX math detection and cached SVG rendering via RaTeX.

use super::Message;
use iced::widget::{container, svg, text};
use iced::{Color, Element, Fill, Padding};
use pulldown_cmark::{Event, Options, Parser};
use ratex_layout::{LayoutOptions, layout, to_display_list, validate_layout};
use ratex_svg::{SvgColorSyntax, SvgOptions, render_to_svg_with_color_syntax};
use ratex_types::color::Color as RatexColor;
use ratex_types::math_style::MathStyle;
use std::collections::HashMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{LazyLock, Mutex};

/// Private-use sentinel prefixing inline math inside synthetic code spans.
pub(crate) const INLINE_SENTINEL: char = '\u{E000}';

const MAX_CACHE_ENTRIES: usize = 512;

const MD_OPTIONS: Options = Options::ENABLE_MATH
    .union(Options::ENABLE_YAML_STYLE_METADATA_BLOCKS)
    .union(Options::ENABLE_PLUSES_DELIMITED_METADATA_BLOCKS)
    .union(Options::ENABLE_TABLES)
    .union(Options::ENABLE_STRIKETHROUGH)
    .union(Options::ENABLE_TASKLISTS);

/// Cached SVG handle and intrinsic pixel size for one rendered formula.
#[derive(Clone, Debug)]
pub(crate) struct Rendered {
    pub handle: svg::Handle,
    pub width: f32,
    pub height: f32,
}

type CacheKey = (String, bool, [u8; 4], u32);
static CACHE: LazyLock<Mutex<HashMap<CacheKey, Option<Rendered>>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

fn max_backticks(s: &str) -> usize {
    let (mut best, mut cur) = (0, 0);
    for b in s.bytes() {
        if b == b'`' { cur += 1; best = best.max(cur); } else { cur = 0; }
    }
    best
}

/// Rewrites math in `source` into sentinel inline code spans and `math` fenced blocks, or `None` if no math.
pub(crate) fn preprocess(source: &str) -> Option<String> {
    if !source.contains('$') { return None; }
    let (mut out, mut cursor, mut found) = (String::with_capacity(source.len()), 0, false);
    for (event, range) in Parser::new_ext(source, MD_OPTIONS).into_offset_iter() {
        match event {
            Event::InlineMath(tex) => {
                if source.as_bytes().get(range.end).is_some_and(u8::is_ascii_digit) { continue; }
                out.push_str(&source[cursor..range.start]);
                let ticks = "`".repeat(max_backticks(&tex) + 1);
                let pad = if tex.ends_with('`') { " " } else { "" };
                out.push_str(&ticks);
                out.push_str(pad);
                out.push(INLINE_SENTINEL);
                out.push_str(&tex);
                out.push_str(pad);
                out.push_str(&ticks);
                cursor = range.end;
                found = true;
            }
            Event::DisplayMath(tex) => {
                let inner = tex.trim();
                if inner.is_empty() { continue; }
                out.push_str(&source[cursor..range.start]);
                let fence = "`".repeat(max_backticks(inner).max(2) + 1);
                out.push_str("\n\n");
                out.push_str(&fence);
                out.push_str("math\n");
                out.push_str(inner);
                out.push('\n');
                out.push_str(&fence);
                out.push_str("\n\n");
                cursor = range.end;
                found = true;
            }
            _ => {}
        }
    }
    if !found { return None; }
    out.push_str(&source[cursor..]);
    Some(out)
}

/// Renders `latex` to a cached standalone SVG handle, or `None` on parse/layout failure.
pub(crate) fn render(latex: &str, display: bool, font_size: f32, color: Color) -> Option<Rendered> {
    let key = (latex.to_owned(), display, color.into_rgba8(), font_size.to_bits());
    if let Ok(guard) = CACHE.lock() && let Some(hit) = guard.get(&key) {
        return hit.clone();
    }
    let rendered = catch_unwind(AssertUnwindSafe(|| render_uncached(latex, display, font_size, color))).ok().flatten();
    if let Ok(mut guard) = CACHE.lock() {
        if guard.len() >= MAX_CACHE_ENTRIES { guard.clear(); }
        guard.insert(key, rendered.clone());
    }
    rendered
}

fn render_uncached(latex: &str, display: bool, font_size: f32, color: Color) -> Option<Rendered> {
    let ast = ratex_parser::parse(latex).ok()?;
    let style = if display { MathStyle::Display } else { MathStyle::Text };
    let opts = LayoutOptions::default().with_style(style).with_color(RatexColor::new(color.r, color.g, color.b, color.a));
    let lbox = layout(&ast, &opts);
    validate_layout(&lbox).ok()?;
    let list = to_display_list(&lbox);
    let (fs, pad) = (f64::from(font_size), if display { 4.0 } else { 1.0 });
    let svg_opts = SvgOptions { font_size: fs, padding: pad, stroke_width: (fs * 0.04).max(0.8), embed_glyphs: true, font_dir: String::new() };
    let doc = render_to_svg_with_color_syntax(&list, &svg_opts, SvgColorSyntax::Rgb);
    let width = (list.width * fs + 2.0 * pad).max(1.0) as f32;
    let height = ((list.height + list.depth) * fs + 2.0 * pad).max(1.0) as f32;
    Some(Rendered { handle: svg::Handle::from_memory(doc.into_bytes()), width, height })
}

/// Renders one inline `$...$` formula as an SVG widget, falling back to literal source on error.
pub(crate) fn view_inline<'a>(latex: &str, font_size: f32, color: Color) -> Element<'a, Message> {
    match render(latex, false, font_size, color) {
        Some(r) => svg(r.handle).width(r.width).height(r.height).into(),
        None => text(format!("${latex}$")).size(font_size).into(),
    }
}

/// Renders one display `$$...$$` formula as a centered block, falling back to literal source on error.
pub(crate) fn view_display<'a>(latex: &str, font_size: f32, color: Color) -> Element<'a, Message> {
    let inner: Element<'a, Message> = match render(latex, true, font_size * 1.15, color) {
        Some(r) => svg(r.handle).width(r.width).height(r.height).into(),
        None => text(format!("$${latex}$$")).size(font_size).into(),
    };
    container(inner).width(Fill).center_x(Fill).padding(Padding::ZERO.top(4.0).bottom(4.0)).into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::transcript::prose::Streamed;

    #[test]
    fn preprocess_and_render_table() {
        let cases: &[(&str, Option<&str>)] = &[
            ("plain text", None),
            ("from $5 to $10", None),
            ("Prices: $5-$10", None),
            (r"escaped \$x\$ stays", None),
            ("inline code `$x^2$` stays", None),
            ("```\n$$x^2$$\n```", None),
            ("raw \u{E000}text stays", None),
            ("inline $a_1 + b_2$ works", Some("inline `\u{E000}a_1 + b_2` works")),
            ("## Energy $E=mc^2$", Some("## Energy `\u{E000}E=mc^2`")),
            ("$$\n\\begin{pmatrix} 1 & 2 \\\\ 3 & 4 \\end{pmatrix}\n$$", Some("\n\n```math\n\\begin{pmatrix} 1 & 2 \\\\ 3 & 4 \\end{pmatrix}\n```\n\n")),
        ];
        for &(input, want) in cases {
            assert_eq!(preprocess(input).as_deref(), want, "input: {input:?}");
        }
        assert!(render(r"\frac{1}{2}", false, 14.0, Color::WHITE).is_some());
        assert!(render(r"\notarealcommand{", false, 14.0, Color::WHITE).is_none());
    }

    #[test]
    fn streaming_matches_reopen() {
        let cases: &[&[&str]] = &[
            &["Compute $x^", "2 + y^2$ and\n$", "$\n\\frac{1}{2}\n$", "$"],
            &["[label $x$]", ": https://example.com\n\nVisible"],
        ];
        for chunks in cases {
            let (mut streamed, mut acc) = (Streamed::default(), String::new());
            for &chunk in *chunks {
                acc.push_str(chunk);
                streamed.append(&acc, chunk);
            }
            let reopened = Streamed::new(&acc);
            assert_eq!(format!("{:?}", streamed.items()), format!("{:?}", reopened.items()), "input: {acc:?}");
        }
    }
}
