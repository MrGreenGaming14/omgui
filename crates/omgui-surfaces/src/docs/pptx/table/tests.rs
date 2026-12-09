use super::super::PptxDoc;
use super::*;

#[test]
fn medium_style_3_fills_header_bands_and_rules() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/pptx/tables.pptx");
    let doc = PptxDoc::parse(&std::fs::read(path).unwrap()).unwrap();
    let table = doc.model().slides[0]
        .elements
        .iter()
        .find_map(|e| if let ElementKind::Table(t) = &e.kind { Some(t) } else { None })
        .expect("slide 1 has a table");
    let solid = |r: usize, c: usize| match &table.rows[r].cells[c].fill {
        Fill::Solid(Color(rgba)) => Some(*rgba),
        _ => None,
    };
    // dk1 header with white bold text, grey first band, white second band, the explicit fill kept.
    let header = &table.rows[0].cells[0];
    assert_eq!(solid(0, 0), Some([0, 0, 0, 255]));
    assert!(header.text.paragraphs[0].runs[0].props.bold && header.text.paragraphs[0].runs[0].props.color == Color([255, 255, 255, 255]));
    let band = solid(1, 3).unwrap();
    assert!(band[0] > 180 && band[0] < 255 && band[0] == band[1], "{band:?}");
    assert_eq!(solid(2, 3), Some([255, 255, 255, 255]));
    assert_eq!(solid(4, 3), Some([0xFF, 0xE0, 0x80, 255]));
    // Table rules: under the header and along the bottom edge.
    assert!(header.borders[3].is_some() && table.rows[4].cells[0].borders[3].is_some() && table.rows[2].cells[3].borders[0].is_none());
}
