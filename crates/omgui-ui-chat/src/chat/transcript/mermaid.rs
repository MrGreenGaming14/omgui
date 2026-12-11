use iced::widget::svg;
use mermaid_rs_renderer::{
    DiagramKind, LayoutConfig, Theme, compute_layout, parse_mermaid_strict, render_svg,
};
use std::collections::HashSet;
use std::panic::catch_unwind;
use std::sync::{Arc, LazyLock};
use usvg::fontdb::{Database, Source};

const MAX_SOURCE_BYTES: usize = 8 * 1024;
const MAX_SOURCE_LINES: usize = 100;
const MAX_LINE_BYTES: usize = 512;
// A single grouped connection can expand into the Cartesian product of both sides.
const MAX_GROUP_SEPARATORS: usize = 16;
const MAX_LAYOUT_ITEMS: usize = 128;
const MAX_RAW_SVG_BYTES: usize = 512 * 1024;
const MAX_FLAT_SVG_BYTES: usize = 2 * 1024 * 1024;
const MAX_DIMENSION: f32 = 4096.0;
const MAX_AREA: f32 = 2048.0 * 2048.0;

const TOO_LARGE: &str = "Diagram is too large to preview.";
const INVALID: &str = "Invalid or unsupported Mermaid diagram.";
const RENDER_FAILED: &str = "Could not render Mermaid diagram.";
const FONT_FAMILY: &str = "Figtree";

static THEME: LazyLock<Theme> = LazyLock::new(|| Theme {
    font_family: FONT_FAMILY.into(),
    // Keep the preview legible regardless of the chat theme.
    background: "#FFFFFF".into(),
    ..Theme::modern()
});

static LAYOUT: LazyLock<LayoutConfig> = LazyLock::new(|| LayoutConfig {
    fast_text_metrics: true,
    ..LayoutConfig::default()
});

static SVG_OPTIONS: LazyLock<usvg::Options<'static>> = LazyLock::new(|| {
    const FONTS: [&[u8]; 3] = [
        include_bytes!("../../../../omgui-ui-kit/fonts/Figtree-Regular.ttf"),
        include_bytes!("../../../../omgui-ui-kit/fonts/Figtree-Bold.ttf"),
        include_bytes!("../../../../omgui-ui-kit/fonts/Figtree-Italic.ttf"),
    ];
    let mut fonts = Database::new();
    for bytes in FONTS {
        fonts.load_font_source(Source::Binary(Arc::new(bytes)));
    }
    fonts.set_serif_family(FONT_FAMILY);
    fonts.set_sans_serif_family(FONT_FAMILY);
    usvg::Options {
        resources_dir: None,
        font_family: FONT_FAMILY.into(),
        fontdb: Arc::new(fonts),
        // Never let the upstream SVG load local files or embed even inline images.
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_data: Box::new(|_, _, _| None),
            resolve_string: Box::new(|_, _| None),
        },
        ..usvg::Options::default()
    }
});

#[derive(Clone, Debug, PartialEq)]
pub struct Diagram {
    pub svg: svg::Handle,
    pub width: f32,
    pub height: f32,
}

pub fn render(source: &str) -> Result<Diagram, &'static str> {
    if source.len() > MAX_SOURCE_BYTES
        || source.lines().enumerate().any(|(idx, line)| {
            idx >= MAX_SOURCE_LINES
                || line.len() > MAX_LINE_BYTES
                || line.bytes().filter(|&byte| byte == b'&').nth(MAX_GROUP_SEPARATORS).is_some()
        })
    {
        return Err(TOO_LARGE);
    }
    // Upstream diagram parsing/layout has invariants asserted on untrusted input.
    // A failed preview must not bring down the transcript.
    catch_unwind(|| render_bounded(source)).unwrap_or(Err(RENDER_FAILED))
}

fn render_bounded(source: &str) -> Result<Diagram, &'static str> {
    let graph = parse_mermaid_strict(source).map_err(|_| INVALID)?.graph;
    if graph.nodes.len() + graph.edges.len() + graph.subgraphs.len() > MAX_LAYOUT_ITEMS
        || graph.block.as_ref().is_some_and(|block| {
            block.nodes.len() > MAX_LAYOUT_ITEMS
                || block.columns.is_some_and(|columns| columns > MAX_LAYOUT_ITEMS)
        })
    {
        return Err(TOO_LARGE);
    }
    if graph.kind == DiagramKind::Flowchart && graph.nodes.is_empty() && graph.subgraphs.is_empty() {
        return Err(INVALID);
    }
    // C4 layout descends by boundary ID. Reusing an ancestor's ID can make it recurse forever.
    let mut boundary_ids = HashSet::new();
    if graph.c4.boundaries.iter().any(|b| b.id.is_empty() || !boundary_ids.insert(b.id.as_str())) {
        return Err(INVALID);
    }

    // Do not apply user-supplied init options to the fixed preview theme or layout.
    let layout = compute_layout(&graph, &THEME, &LAYOUT);
    normalize_svg(&render_svg(&layout, &THEME, &LAYOUT))
}

fn normalize_svg(source: &str) -> Result<Diagram, &'static str> {
    if source.len() > MAX_RAW_SVG_BYTES {
        return Err(TOO_LARGE);
    }
    let tree = usvg::Tree::from_str(source, &SVG_OPTIONS).map_err(|_| RENDER_FAILED)?;
    let (width, height) = (tree.size().width(), tree.size().height());
    if !((1.0..=MAX_DIMENSION).contains(&width)
        && (1.0..=MAX_DIMENSION).contains(&height)
        && width * height <= MAX_AREA)
    {
        return Err(TOO_LARGE);
    }
    // Only serialize the interpreted static SVG tree, with text outlined in the bundled font.
    let svg = tree.to_string(&usvg::WriteOptions {
        preserve_text: false,
        indent: usvg::Indent::None,
        ..usvg::WriteOptions::default()
    });
    if svg.len() > MAX_FLAT_SVG_BYTES {
        return Err(TOO_LARGE);
    }
    Ok(Diagram { svg: svg::Handle::from_memory(svg.into_bytes()), width, height })
}

#[cfg(test)]
mod tests;
