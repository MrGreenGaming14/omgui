use super::*;
use iced::advanced::svg::Data;
use std::io::Write;

fn svg_source(diagram: &Diagram) -> &str {
    let Data::Bytes(bytes) = diagram.svg.data() else {
        panic!("preview must be self-contained");
    };
    std::str::from_utf8(bytes).unwrap()
}

fn collect_paths<'a>(group: &'a usvg::Group, paths: &mut Vec<&'a usvg::Path>) {
    for node in group.children() {
        match node {
            usvg::Node::Group(group) => collect_paths(group, paths),
            usvg::Node::Path(path) if path.is_visible() => paths.push(path),
            _ => {}
        }
    }
}

#[test]
fn renders_left_to_right_nodes_labels_and_connector() {
    let diagram = render("flowchart LR\n%% 開 is not a label\nA[Début] --> B").unwrap();
    assert!(diagram.width > diagram.height);
    let tree = usvg::Tree::from_str(svg_source(&diagram), &usvg::Options::default()).unwrap();
    let mut paths = Vec::new();
    collect_paths(tree.root(), &mut paths);
    let mut nodes: Vec<_> = paths
        .iter()
        .filter(|p| p.fill().is_some() && p.stroke().is_some() && p.abs_bounding_box().height() > 20.0)
        .map(|p| p.abs_bounding_box())
        .collect();
    nodes.sort_by(|a, b| a.left().total_cmp(&b.left()));
    assert_eq!(nodes.len(), 2, "expected two outlined node boxes");
    let (left, right) = (nodes[0], nodes[1]);
    assert!(left.right() < right.left(), "nodes should be side by side");
    for node in nodes {
        assert!(paths.iter().any(|p| {
            let bounds = p.abs_bounding_box();
            p.fill().is_some()
                && p.stroke().is_none()
                && bounds.left() > node.left()
                && bounds.right() < node.right()
                && bounds.top() > node.top()
                && bounds.bottom() < node.bottom()
        }), "each node needs an outlined label even without external fonts");
    }
    assert!(paths.iter().any(|p| {
        let bounds = p.abs_bounding_box();
        p.fill().is_none() && p.stroke().is_some()
            && bounds.left() < left.right() + 10.0
            && bounds.right() > right.left() - 10.0
    }), "expected a connector spanning the gap between the nodes");
}

#[test]
fn renders_both_branches_and_their_connectors() {
    let diagram = render("\
flowchart LR
    A[Start] --> B{Cached?}
    B -->|Yes| C[Read cache]
    B -->|No| D[Fetch data]
    C --> E[Respond]
    D --> F[Save result]
    F --> E
    style C fill:#0066bb
    style D fill:#aa5500").unwrap();
    let tree = usvg::Tree::from_str(svg_source(&diagram), &usvg::Options::default()).unwrap();
    let mut paths = Vec::new();
    collect_paths(tree.root(), &mut paths);
    let branch_bounds = |color| {
        let paint = usvg::Paint::Color(color);
        paths.iter()
            .find(|p| p.fill().is_some_and(|fill| fill.paint() == &paint))
            .expect("branch should have a visible colored node")
            .abs_bounding_box()
    };
    let yes = branch_bounds(usvg::Color::new_rgb(0, 0x66, 0xbb));
    let no = branch_bounds(usvg::Color::new_rgb(0xaa, 0x55, 0));
    assert!(yes.bottom() < no.top() || no.bottom() < yes.top());
    assert!(paths.iter().filter(|p| p.fill().is_none() && p.stroke().is_some()).count() >= 6);
}

#[test]
fn rejects_malformed_and_oversized_diagrams() {
    assert_eq!(render("flowchart LR\n--> B"), Err(INVALID));
    let comment = format!("%% {}\n", "X".repeat(124));
    let bytes = format!("flowchart LR\nA --> B\n{}", comment.repeat(65));
    assert_eq!(render(&bytes), Err(TOO_LARGE));
    let lines = format!("flowchart LR\nA --> B\n{}", "%%\n".repeat(MAX_SOURCE_LINES));
    assert_eq!(render(&lines), Err(TOO_LARGE));
    let line = format!("flowchart LR\nA[{}] --> B", "A".repeat(MAX_LINE_BYTES));
    assert_eq!(render(&line), Err(TOO_LARGE));
    let grid = format!("block-beta\ncolumns {}\nA", MAX_LAYOUT_ITEMS + 1);
    assert_eq!(render(&grid), Err(TOO_LARGE));
    let repeated_boundary = "\
C4Context
System_Boundary(example, \"First\") {
    Person(first, \"First person\")
}
System_Boundary(example, \"Second\") {
    Person(second, \"Second person\")
}";
    assert_eq!(render(repeated_boundary), Err(INVALID));
    assert_eq!(normalize_svg(r#"<svg xmlns="http://www.w3.org/2000/svg" width="3000" height="3000"/>"#), Err(TOO_LARGE));
}

#[test]
fn rejects_unsupported_node_and_edge_labels() {
    assert_eq!(render("flowchart LR\nA[α] --> B"), Err(UNSUPPORTED_LABEL));
    assert_eq!(render("flowchart LR\nA -->|開始| B"), Err(UNSUPPORTED_LABEL));
}

#[test]
fn rejects_unsupported_character_references_in_text_spans() {
    let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="50">
        <text y="20">Start <tspan>&#x958B;</tspan></text>
    </svg>"#;
    assert_eq!(normalize_svg(svg), Err(UNSUPPORTED_LABEL));
}

#[test]
fn rewrites_links_and_discards_external_and_embedded_images() {
    let chart = render("flowchart LR\nA --> B\nclick A href \"https://example.invalid/readme\"").unwrap();
    let chart_svg = svg_source(&chart);
    assert!(!chart_svg.contains("href=") && !chart_svg.contains("<a "));

    let mut file = tempfile::Builder::new().suffix(".svg").tempfile().unwrap();
    file.write_all(br#"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"><rect width="10" height="10"/></svg>"#).unwrap();
    let path = file.path().display().to_string().replace('&', "&amp;").replace('"', "&quot;").replace('<', "&lt;");
    let source = format!(r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="100" height="50">
      <rect width="100" height="50" fill="white"/>
      <image width="10" height="10" xlink:href="{path}"/>
      <image width="10" height="10" xlink:href="https://example.invalid/icon.svg"/>
      <image width="10" height="10" xlink:href="data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7"/>
    </svg>"#);
    let assets = normalize_svg(&source).unwrap();
    let assets_svg = svg_source(&assets);
    assert!(!assets_svg.contains("<image") && !assets_svg.contains("href="));
}
