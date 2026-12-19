use super::*;
use proptest::prelude::*;
use docx_rs::{
    AbstractNumbering, BreakType, Docx, IndentLevel, Level, LevelJc, LevelText, NumberFormat, Numbering,
    NumberingId, PageMargin, Start, Style, StyleType, TableCell, TableRow,
};

fn para(text: &str) -> docx_rs::Paragraph {
    docx_rs::Paragraph::new().add_run(docx_rs::Run::new().add_text(text))
}

#[test]
fn body_typography_changes_layout_without_changing_headings() {
    let cell = TableCell::new().add_paragraph(para("table text"));
    let mut source = Docx::new()
        .page_size(8000, 10000)
        .page_margin(PageMargin::new().top(1440).left(1440).right(1440).bottom(1440))
        .add_style(Style::new("Heading1", StyleType::Paragraph).name("heading 1"))
        .add_paragraph(para("Heading").style("Heading1"))
        .add_table(docx_rs::Table::new(vec![TableRow::new(vec![cell])]));
    for _ in 0..25 {
        source = source.add_paragraph(para("Body text with enough words to wrap at a larger size."));
    }
    let mut bytes = std::io::Cursor::new(Vec::new());
    source.build().pack(&mut bytes).unwrap();
    let doc = DocxDoc::parse(bytes.get_ref()).unwrap();
    let mut opts = RenderOpts::default();
    opts.typography.body = 24.0;
    let pages = layout(&doc.outline, doc.page, doc.margins, &Fonts::none(), opts.typography.body);
    assert!(pages.len() > doc.page_count());
    assert!(pages.iter().flatten().any(|op| matches!(op, Op::Text { block: 0, size, .. } if *size == HEADING_SIZES[1])));
    assert!(pages.iter().flatten().any(|op| matches!(op, Op::Text { cell: Some(_), size, .. } if *size == 24.0)));
    assert_ne!(doc.render_page(0, 1.0, &Fonts::none()).unwrap().data, doc.render(0, 1.0, &Fonts::none(), &opts).unwrap().data);
    assert!(doc.render(pages.len() - 1, 1.0, &Fonts::none(), &opts).is_ok());
}

static DOCUMENT: std::sync::LazyLock<Vec<u8>> = std::sync::LazyLock::new(|| {
    let level = |l: usize, format: &str, text: &str| {
        Level::new(l, Start::new(1), NumberFormat::new(format), LevelText::new(text), LevelJc::new("left"))
    };
    let item = |text: &str, l: usize| para(text).numbering(NumberingId::new(2), IndentLevel::new(l));
    let cell = |text: &str| TableCell::new().add_paragraph(para(text));
    let docx = Docx::new()
        .page_size(8000, 10000)
        .page_margin(PageMargin::new().top(1440).left(1440).right(1440).bottom(1440))
        .add_style(Style::new("Heading1", StyleType::Paragraph).name("heading 1"))
        .add_style(Style::new("Custom", StyleType::Paragraph).name("heading 2"))
        .add_abstract_numbering(
            AbstractNumbering::new(5).add_level(level(0, "decimal", "%1.")).add_level(level(1, "lowerLetter", "%1.%2)")),
        )
        .add_numbering(Numbering::new(2, 5))
        .add_paragraph(para("Intro").style("Heading1"))
        .add_paragraph(
            docx_rs::Paragraph::new()
                .add_run(docx_rs::Run::new().add_text("plain "))
                .add_run(docx_rs::Run::new().add_text("strong").bold())
                .add_run(docx_rs::Run::new().add_text(" em").italic().underline("single").add_tab().add_text("x")),
        )
        .add_paragraph(item("first", 0))
        .add_paragraph(item("sub", 1))
        .add_paragraph(item("second", 0))
        .add_table(docx_rs::Table::new(vec![TableRow::new(vec![cell("a1"), cell("b1")])]))
        .add_paragraph(para("Details").style("Custom").page_break_before(true))
        .add_paragraph(docx_rs::Paragraph::new().add_run(docx_rs::Run::new().add_break(BreakType::Page)))
        .add_paragraph(para("Deep").style("Heading3"));
    let mut bytes = std::io::Cursor::new(Vec::new());
    docx.build().pack(&mut bytes).unwrap();
    bytes.into_inner()
});

proptest! {
    #![proptest_config(ProptestConfig { failure_persistence: None, ..ProptestConfig::default() })]

    #[test]
    fn parses_arbitrary_bytes(bytes in prop::collection::vec(any::<u8>(), 0..4096)) {
        let _ = DocxDoc::parse(&bytes);
    }

    #[test]
    fn parses_corrupted_document(index in 0..DOCUMENT.len(), mask in 1..=u8::MAX) {
        let mut bytes = DOCUMENT.clone();
        bytes[index] ^= mask;
        let _ = DocxDoc::parse(&bytes);
    }
}

#[test]
fn a_document_round_trips_to_outline_text_pages_and_pixels() {
    let doc = DocxDoc::parse(&DOCUMENT).unwrap();

    assert_eq!(doc.text(), "Intro\nplain strong em\tx\nfirst\nsub\nsecond\na1\tb1\nDetails\n\n\nDeep");
    let paragraphs: Vec<&Paragraph> =
        doc.outline.blocks.iter().filter_map(|b| if let Block::Paragraph(p) = b { Some(p) } else { None }).collect();
    let headings: Vec<_> = paragraphs.iter().filter_map(|p| Some((p.heading_level?, p.text.as_str()))).collect();
    assert_eq!(headings, [(1, "Intro"), (2, "Details"), (3, "Deep")]);
    let runs: Vec<_> = paragraphs[1].runs.iter().map(|r| (r.text.as_str(), r.bold, r.italic, r.underline)).collect();
    assert_eq!(runs, [("plain ", false, false, false), ("strong", true, false, false), (" em\tx", false, true, true)]);
    let markers: Vec<_> = paragraphs[2..5].iter().map(|p| p.list.as_ref().map(|l| (l.level, l.marker.as_str()))).collect();
    assert_eq!(markers, [Some((0, "1.")), Some((1, "1.a)")), Some((0, "2."))]);
    assert!(matches!(&doc.outline.blocks[5], Block::Table(t) if t.rows == [["a1", "b1"]]));

    assert_eq!((doc.page_count(), doc.page_size(0).unwrap()), (3, PageSize { width: 400.0, height: 500.0 }));
    let image = doc.render_page(0, 2.0, &Fonts::none()).unwrap();
    assert_eq!((image.width, image.height), (800, 1000));
    let dark = |x0: u32, y0: u32, x1, y1| (y0..y1).any(|y| (x0..x1).any(|x| image.pixel(x, y).is_some_and(|p| p[0] < 128)));
    assert!(dark(144, 144, 344, 210) && !dark(0, 0, 800, 140) && !dark(0, 0, 140, 1000));
    assert_eq!(doc.render_page(3, 1.0, &Fonts::none()).unwrap_err().code, omgui_util_api::error::Errc::InvalidArgument);
    assert_eq!(DocxDoc::parse(b"not a zip").unwrap_err().code, omgui_util_api::error::Errc::Parse);
}
