use super::*;
use omgui_util_api::error::Errc;
use rust_xlsxwriter::{Format as CellFormat, Formula, Workbook};

use proptest::prelude::*;

static WORKBOOK: std::sync::LazyLock<Vec<u8>> = std::sync::LazyLock::new(|| {
    let mut book = Workbook::new();
    let data = book.add_worksheet().set_name("Data").unwrap();
    data.write_string(0, 0, "Name").unwrap();
    data.write_string(1, 0, "apple").unwrap();
    data.write_number(1, 1, 3.0).unwrap();
    data.write_boolean(2, 0, true).unwrap();
    data.write_formula(2, 1, Formula::new("=SUM(B2:B2)").set_result("3")).unwrap();
    data.write_number_with_format(3, 0, 45366.0, &CellFormat::new().set_num_format("yyyy-mm-dd")).unwrap();
    let offset = book.add_worksheet().set_name("Offset").unwrap();
    offset.write_string(2, 3, "origin").unwrap();
    offset.write_number(3, 4, 42.0).unwrap();
    book.save_to_buffer().unwrap()
});

proptest! {
    #![proptest_config(ProptestConfig { failure_persistence: None, ..ProptestConfig::default() })]

    #[test]
    fn parses_arbitrary_bytes(bytes in prop::collection::vec(any::<u8>(), 0..4096)) {
        let _ = XlsxDoc::parse(&bytes);
    }

    #[test]
    fn parses_corrupted_workbook(index in 0..WORKBOOK.len(), mask in 1..=u8::MAX) {
        let mut bytes = WORKBOOK.clone();
        bytes[index] ^= mask;
        let _ = XlsxDoc::parse(&bytes);
    }

    #[test]
    fn handles_cell_ranges(
        input in "[A-Za-z0-9:$!']{0,12}",
        a in prop::sample::select(vec!['A', 'B']), b in prop::sample::select(vec!['A', 'B']),
        i in 1u8..=4, j in 1u8..=4,
    ) {
        let doc = XlsxDoc::parse(&WORKBOOK).unwrap();
        let _ = doc.cells(None, &input);
        let range = format!("{}{}:{}{}", a.min(b), i.min(j), a.max(b), i.max(j));
        prop_assert!(doc.cells(None, &range).is_ok());
    }
}

#[test]
fn a_workbook_round_trips_to_sheets_cells_and_a_grid() {
    let doc = XlsxDoc::parse(&WORKBOOK).unwrap();

    let info = |name: &str, rows, columns, start: &str| SheetInfo { name: name.into(), rows, columns, start: Some(start.into()) };
    assert_eq!(doc.sheets(), [info("Data", 4, 2, "A1"), info("Offset", 2, 2, "D3")]);
    let block = doc.cells(None, "A1:B4").unwrap();
    let values: Vec<_> = block.rows.iter().flatten().map(|c| (c.address.as_str(), c.value.clone(), c.formula.as_deref())).collect();
    let date = Cell::DateTime { serial: Some(45366.0), iso: "2024-03-15T00:00:00".into() };
    assert_eq!(
        values,
        [
            ("A1", Cell::String("Name".into()), None),
            ("B1", Cell::Empty, None),
            ("A2", Cell::String("apple".into()), None),
            ("B2", Cell::Float(3.0), None),
            ("A3", Cell::Bool(true), None),
            ("B3", Cell::Float(3.0), Some("SUM(B2:B2)")),
            ("A4", date, None),
            ("B4", Cell::Empty, None),
        ]
    );
    assert_eq!(doc.cells(Some("offset"), "$E$4").unwrap().rows[0][0].value, Cell::Float(42.0));
    let wide = doc.cells(Some("Offset"), "A1:Z1000").unwrap();
    assert_eq!((wide.range.as_str(), &wide.rows[2][3].value), ("A1:E4", &Cell::String("origin".into())));
    for (sheet, range) in [(Some("Missing"), "A1"), (None, "B"), (None, "12"), (None, "A0"), (None, "XFE1")] {
        assert_eq!(doc.cells(sheet, range).err().map(|e| e.code), Some(Errc::InvalidArgument), "{sheet:?} {range}");
    }
    assert_eq!([0, 25, 26, 701, 702].map(column_name), ["A", "Z", "AA", "ZZ", "AAA"]);

    let size = PageSize { width: ROW_HEADER_WIDTH + 5.0 * COLUMN_WIDTH, height: 5.0 * ROW_HEIGHT };
    assert_eq!(doc.page_size(1).unwrap(), size);
    let image = doc.render_page(1, 1.0, &Fonts::none()).unwrap();
    let dark = |x: u32, y: u32| (y..y + 18).any(|py| (x..x + 62).any(|px| image.pixel(px, py).is_some_and(|p| p[0] < 128)));
    assert!(!dark(41, 21) && dark(233, 61));
    assert_ne!(image.pixel(ROW_HEADER_WIDTH as u32 + 3, 3), Some([255; 4]));
    assert_eq!(doc.render_page(2, 1.0, &Fonts::none()).unwrap_err().code, Errc::InvalidArgument);
    assert_eq!(XlsxDoc::parse(b"PK\x03\x04 not a workbook").err().map(|e| e.code), Some(Errc::Parse));
}
