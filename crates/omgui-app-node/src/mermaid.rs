use std::collections::HashSet;
use std::sync::LazyLock;

use mermaid_rs_renderer::layout::DiagramData;
use mermaid_rs_renderer::{
    DiagramKind, LayoutConfig, Theme, compute_layout, parse_mermaid_strict, render_svg,
};
use napi_derive::napi;
use roxmltree::Document;

const MAX_SOURCE_BYTES: usize = 8 * 1024;
const MAX_SOURCE_LINES: usize = 100;
const MAX_LINE_BYTES: usize = 512;
// Connecting two groups can expand into their Cartesian product.
const MAX_GROUP_SEPARATORS: usize = 16;
const MAX_LAYOUT_ITEMS: usize = 128;
const MAX_SVG_BYTES: usize = 512 * 1024;
const MAX_DIMENSION: f32 = 4096.0;
const MAX_AREA: f32 = 2048.0 * 2048.0;

static THEME: LazyLock<Theme> = LazyLock::new(|| Theme {
    font_family: "sans-serif".into(),
    // Keep the preview legible independently of the transcript theme.
    background: "#FFFFFF".into(),
    ..Theme::modern()
});

static LAYOUT: LazyLock<LayoutConfig> = LazyLock::new(|| LayoutConfig {
    fast_text_metrics: true,
    ..LayoutConfig::default()
});

#[napi(object, object_from_js = false)]
pub(crate) struct MermaidPreview {
    pub status: String,
    pub svg: Option<String>,
}

enum PreviewError {
    TooLarge,
    Invalid,
    Failed,
}

pub(crate) async fn preview(source: String) -> MermaidPreview {
    // The blocking task's join error also catches unwinding renderer panics.
    let result = tokio::task::spawn_blocking(move || render(&source))
        .await
        .unwrap_or(Err(PreviewError::Failed));
    let (status, svg) = match result {
        Ok(svg) => ("ready", Some(svg)),
        Err(PreviewError::TooLarge) => ("too-large", None),
        Err(PreviewError::Invalid) => ("invalid", None),
        Err(PreviewError::Failed) => ("failed", None),
    };
    MermaidPreview { status: status.into(), svg }
}

fn render(source: &str) -> Result<String, PreviewError> {
    if source.len() > MAX_SOURCE_BYTES
        || source.lines().enumerate().any(|(idx, line)| {
            idx >= MAX_SOURCE_LINES
                || line.len() > MAX_LINE_BYTES
                || line.bytes().filter(|&byte| byte == b'&').nth(MAX_GROUP_SEPARATORS).is_some()
        })
    {
        return Err(PreviewError::TooLarge);
    }

    let graph = parse_mermaid_strict(source).map_err(|_| PreviewError::Invalid)?.graph;
    if graph.nodes.len() + graph.edges.len() + graph.subgraphs.len() > MAX_LAYOUT_ITEMS
        || graph.block.as_ref().is_some_and(|block| {
            block.nodes.len() > MAX_LAYOUT_ITEMS
                || block.columns.is_some_and(|columns| columns > MAX_LAYOUT_ITEMS)
        })
    {
        return Err(PreviewError::TooLarge);
    }
    if graph.kind == DiagramKind::Flowchart && graph.nodes.is_empty() && graph.subgraphs.is_empty() {
        return Err(PreviewError::Invalid);
    }
    // C4 layout descends by boundary ID; repeated IDs can cause unbounded recursion.
    let mut boundary_ids = HashSet::new();
    if graph.c4.boundaries.iter().any(|b| b.id.is_empty() || !boundary_ids.insert(b.id.as_str())) {
        return Err(PreviewError::Invalid);
    }

    // Do not apply user-supplied init options to the fixed preview theme or layout.
    let layout = compute_layout(&graph, &THEME, &LAYOUT);
    if matches!(layout.diagram, DiagramData::Error(_)) {
        return Err(PreviewError::Invalid);
    }
    let svg = render_svg(&layout, &THEME, &LAYOUT);
    validate_svg(&svg)?;
    Ok(svg)
}

fn check_dimensions(width: f32, height: f32) -> Result<(), PreviewError> {
    if !width.is_finite() || !height.is_finite() || width <= 0.0 || height <= 0.0 {
        return Err(PreviewError::Failed);
    }
    if width > MAX_DIMENSION || height > MAX_DIMENSION || width * height > MAX_AREA {
        return Err(PreviewError::TooLarge);
    }
    Ok(())
}

fn validate_svg(svg: &str) -> Result<(), PreviewError> {
    if svg.len() > MAX_SVG_BYTES {
        return Err(PreviewError::TooLarge);
    }
    let xml = Document::parse(svg).map_err(|_| PreviewError::Failed)?;
    let root = xml.root_element();
    if !root.has_tag_name(("http://www.w3.org/2000/svg", "svg")) {
        return Err(PreviewError::Failed);
    }
    let mut viewbox = root.attribute("viewBox").ok_or(PreviewError::Failed)?.split_ascii_whitespace();
    let mut number = || viewbox.next().and_then(|part| part.parse::<f32>().ok()).ok_or(PreviewError::Failed);
    let (x, y, width, height) = (number()?, number()?, number()?, number()?);
    if !x.is_finite() || !y.is_finite() || viewbox.next().is_some() {
        return Err(PreviewError::Failed);
    }
    check_dimensions(width, height)?;

    match (root.attribute("width"), root.attribute("height")) {
        // Upstream uses the viewBox as the intrinsic geometry for responsive diagrams.
        (Some("100%"), None) => Ok(()),
        (Some(width), Some(height)) => check_dimensions(
            width.parse().map_err(|_| PreviewError::Failed)?,
            height.parse().map_err(|_| PreviewError::Failed)?,
        ),
        _ => Err(PreviewError::Failed),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render_mermaid_preview;

    #[tokio::test]
    async fn previews_do_not_return_svg_for_invalid_or_oversized_graphs() {
        let chain = |edges| {
            use std::fmt::Write;
            let mut graph = String::from("flowchart LR\n");
            for i in 0..edges { writeln!(graph, "N{i} --> N{}", i + 1).unwrap(); }
            graph
        };
        let repeated_boundary = "C4Context\nSystem_Boundary(example, \"First\") {\nPerson(a, \"A\")\n}\n\
            System_Boundary(example, \"Second\") {\nPerson(b, \"B\")\n}";
        for (case, source, status) in [
            ("empty chart", "flowchart LR".into(), "invalid"),
            ("syntax", "flowchart LR\n--> B".into(), "invalid"),
            ("reused C4 boundary", repeated_boundary.into(), "invalid"),
            ("source lines", format!("flowchart LR\nA --> B\n{}", "%%\n".repeat(MAX_SOURCE_LINES - 1)), "too-large"),
            ("line bytes", format!("flowchart LR\n%%{}", "x".repeat(MAX_LINE_BYTES - 1)), "too-large"),
            ("group expansion", format!("flowchart LR\n{}B --> C", "A & ".repeat(MAX_GROUP_SEPARATORS + 1)), "too-large"),
            ("graph items", chain(65), "too-large"),
            ("block columns", "block-beta\ncolumns 129\nA".into(), "too-large"),
            ("rendered geometry", chain(60), "too-large"),
        ] {
            let preview = render_mermaid_preview(source).await;
            assert_eq!(preview.status, status, "{case}");
            assert!(preview.svg.is_none());
        }
    }
}
