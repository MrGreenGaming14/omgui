use super::*;
use std::io::Write as _;

fn zip_parts(parts: &[(&str, Vec<u8>)]) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, data) in parts {
        zip.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
        zip.write_all(data).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

fn rels(entries: &[(&str, &str, &str)]) -> Vec<u8> {
    let rel = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    let body: String = entries
        .iter()
        .map(|(id, kind, target)| format!(r#"<Relationship Id="{id}" Type="{rel}/{kind}" Target="{target}"/>"#))
        .collect();
    format!(r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{body}</Relationships>"#).into_bytes()
}

const R: &str = r#"xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships""#;

fn names(parts: &[Part]) -> Vec<&str> {
    parts.iter().map(|p| p.name.as_str()).collect()
}

#[test]
fn ooxml_parts_are_ordered_paged_and_pretty_printed() {
    let slide = br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:sld xmlns:p="urn:p" xmlns:a="urn:a"><p:cSld><a:t xml:space="preserve"> Q&amp;A  </a:t><a:t> </a:t><a:off x="1"  y="2"/><a:e></a:e></p:cSld></p:sld>"#;
    let pptx = zip_parts(&[
        ("[Content_Types].xml", b"<Types/>".to_vec()),
        ("_rels/.rels", rels(&[("rId1", "officeDocument", "ppt/presentation.xml")])),
        ("ppt/presentation.xml", format!(r#"<p:presentation xmlns:p="urn:p" {R}><p:sldIdLst><p:sldId id="256" r:id="rId3"/><p:sldId id="257" r:id="rId2"/></p:sldIdLst></p:presentation>"#).into_bytes()),
        ("ppt/_rels/presentation.xml.rels", rels(&[("rId2", "slide", "slides/slide2.xml"), ("rId3", "slide", "slides/slide10.xml"), ("rId4", "theme", "theme/theme1.xml")])),
        ("ppt/slides/slide2.xml", slide.to_vec()),
        ("ppt/slides/slide10.xml", slide.to_vec()),
        ("ppt/slideMasters/slideMaster1.xml", b"<m/>".to_vec()),
        ("ppt/slideLayouts/slideLayout10.xml", b"<l/>".to_vec()),
        ("ppt/slideLayouts/slideLayout2.xml", b"<l/>".to_vec()),
        ("ppt/theme/theme1.xml", b"<t/>".to_vec()),
        ("ppt/media/image1.png", b"\x89PNG".to_vec()),
    ]);
    let listed = parts(Format::Pptx, &pptx).unwrap();
    assert_eq!(names(&listed), [
        "ppt/slides/slide10.xml", "ppt/slides/slide2.xml", "ppt/slideLayouts/slideLayout2.xml", "ppt/slideLayouts/slideLayout10.xml",
        "ppt/slideMasters/slideMaster1.xml", "ppt/theme/theme1.xml", "_rels/.rels", "ppt/_rels/presentation.xml.rels",
        "[Content_Types].xml", "ppt/presentation.xml",
    ]);
    assert!(listed.iter().all(|p| p.language == "xml"));
    for page in 0..2 {
        let part = part_for_page(Format::Pptx, &pptx, page).unwrap();
        assert_eq!(page_for_part(Format::Pptx, &pptx, &part), Some(page));
    }
    assert_eq!(part_for_page(Format::Pptx, &pptx, 2), None);
    assert_eq!(page_for_part(Format::Pptx, &pptx, "ppt/theme/theme1.xml"), None);
    assert_eq!(part_text(Format::Pptx, &pptx, "ppt/slides/slide2.xml").unwrap(), concat!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n",
        "<p:sld xmlns:p=\"urn:p\" xmlns:a=\"urn:a\">\n",
        "  <p:cSld>\n",
        "    <a:t xml:space=\"preserve\"> Q&amp;A  </a:t>\n",
        "    <a:t> </a:t>\n",
        "    <a:off x=\"1\"  y=\"2\"/>\n",
        "    <a:e></a:e>\n",
        "  </p:cSld>\n",
        "</p:sld>\n",
    ));
    assert_eq!(part_text(Format::Pptx, &pptx, "ppt/media/image1.png").unwrap_err().code, Errc::InvalidArgument);
    assert_eq!(part_text(Format::Pptx, &pptx, "ppt/slides/slide9.xml").unwrap_err().code, Errc::NotFound);

    let docx = zip_parts(&[
        ("_rels/.rels", rels(&[("rId1", "officeDocument", "word/document.xml")])),
        ("word/styles.xml", b"<s/>".to_vec()),
        ("word/_rels/document.xml.rels", rels(&[])),
        ("word/document.xml", b"<w:document xmlns:w=\"urn:w\"/>".to_vec()),
        ("word/theme/theme1.xml", b"<t/>".to_vec()),
    ]);
    let listed = parts(Format::Docx, &docx).unwrap();
    assert_eq!(names(&listed), ["word/document.xml", "word/theme/theme1.xml", "_rels/.rels", "word/_rels/document.xml.rels", "word/styles.xml"]);
    assert_eq!(part_for_page(Format::Docx, &docx, 3).as_deref(), Some("word/document.xml"));
    assert_eq!(page_for_part(Format::Docx, &docx, "word/document.xml"), Some(0));

    let xlsx = zip_parts(&[
        ("_rels/.rels", rels(&[("rId1", "officeDocument", "xl/workbook.xml")])),
        ("xl/workbook.xml", format!(r#"<workbook {R}><sheets><sheet name="B" sheetId="2" r:id="rId2"/><sheet name="C" sheetId="3" r:id="rId3"/><sheet name="A" sheetId="1" r:id="rId1"/></sheets></workbook>"#).into_bytes()),
        ("xl/_rels/workbook.xml.rels", rels(&[("rId1", "worksheet", "worksheets/sheet1.xml"), ("rId2", "worksheet", "worksheets/sheet2.xml"), ("rId3", "chartsheet", "chartsheets/sheet1.xml")])),
        ("xl/worksheets/sheet1.xml", b"<worksheet/>".to_vec()),
        ("xl/worksheets/sheet2.xml", b"<worksheet/>".to_vec()),
        ("xl/chartsheets/sheet1.xml", b"<chartsheet/>".to_vec()),
        ("xl/styles.xml", b"<styleSheet/>".to_vec()),
    ]);
    let listed = parts(Format::Xlsx, &xlsx).unwrap();
    assert_eq!(names(&listed)[..2], ["xl/worksheets/sheet2.xml", "xl/worksheets/sheet1.xml"]);
    assert_eq!(part_for_page(Format::Xlsx, &xlsx, 1).as_deref(), Some("xl/worksheets/sheet1.xml"));
    assert_eq!(page_for_part(Format::Xlsx, &xlsx, "xl/worksheets/sheet2.xml"), Some(0));

    let huge = format!("<w:document xmlns:w=\"urn:w\"><w:t>{}</w:t></w:document>", "x".repeat(MAX_TEXT));
    let docx = zip_parts(&[("word/document.xml", huge.into_bytes())]);
    let error = part_text(Format::Docx, &docx, "word/document.xml").unwrap_err();
    assert_eq!(error.code, Errc::InvalidArgument);
    assert!(error.msg.contains("8 MiB"), "{error}");
    assert!(!has_source(Format::Png) && has_source(Format::Pdf));
    assert_eq!(parts(Format::Png, b"").unwrap_err().code, Errc::InvalidArgument);
}

#[test]
fn pretty_printing_deep_nesting_is_bounded() {
    // 200k nested elements: 1.4 MiB of XML that would indent to ~40 GiB.
    let n = 200_000;
    let xml = format!("{}{}", "<a>".repeat(n), "</a>".repeat(n));
    let out = pretty_xml(&xml).unwrap();
    assert!(out.len() <= MAX_TEXT + 2 * n + 8, "{}", out.len());
    let docx = zip_parts(&[("word/document.xml", xml.into_bytes())]);
    let error = part_text(Format::Docx, &docx, "word/document.xml").unwrap_err();
    assert_eq!(error.code, Errc::InvalidArgument);
    assert!(error.msg.contains("8 MiB"), "{error}");
}

/// A one-page PDF whose page content is an array of a FlateDecode stream and a plain one.
pub(crate) fn tiny_pdf() -> Vec<u8> {
    let mut deflate = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    deflate.write_all(b"BT /F1 12 Tf 72 700 Td (Hello) Tj ET").unwrap();
    let packed = deflate.finish().unwrap();
    let mut pdf = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    let mut object = |pdf: &mut Vec<u8>, body: &[u8]| {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n", offsets.len()).as_bytes());
        pdf.extend_from_slice(body);
        pdf.extend_from_slice(b"\nendobj\n");
    };
    object(&mut pdf, b"<< /Type /Catalog /Pages 2 0 R >>");
    object(&mut pdf, b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
    object(&mut pdf, b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents [4 0 R 5 0 R] >>");
    let mut flated = format!("<< /Length {} /Filter /FlateDecode >>\nstream\n", packed.len()).into_bytes();
    flated.extend_from_slice(&packed);
    flated.extend_from_slice(b"\nendstream");
    object(&mut pdf, &flated);
    object(&mut pdf, b"<< /Length 8 >>\nstream\n0 0 m S\nendstream");
    let xref = pdf.len();
    let mut table = format!("xref\n0 {}\n0000000000 65535 f \n", offsets.len() + 1);
    for offset in &offsets {
        table.push_str(&format!("{offset:010} 00000 n \n"));
    }
    table.push_str(&format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", offsets.len() + 1));
    pdf.extend_from_slice(table.as_bytes());
    pdf
}

#[test]
fn pdf_parts_decode_page_streams_and_list_objects() {
    let pdf = tiny_pdf();
    let listed = parts(Format::Pdf, &pdf).unwrap();
    assert_eq!(names(&listed), ["page 1", "objects"]);
    assert!(listed.iter().all(|p| p.language == "pdf"));
    let page = part_text(Format::Pdf, &pdf, "page 1").unwrap();
    assert!(page.starts_with("BT /F1 12 Tf 72 700 Td (Hello) Tj ET"), "{page}");
    assert!(page.contains("0 0 m S"), "{page}");
    let objects = part_text(Format::Pdf, &pdf, "objects").unwrap();
    assert!(objects.contains("/Catalog") && objects.contains("/FlateDecode") && objects.contains("stream ("), "{objects}");
    assert!(!objects.contains("Hello"));
    assert_eq!(part_for_page(Format::Pdf, &pdf, 0).as_deref(), Some("page 1"));
    assert_eq!(page_for_part(Format::Pdf, &pdf, "page 1"), Some(0));
    assert_eq!((part_for_page(Format::Pdf, &pdf, 1), page_for_part(Format::Pdf, &pdf, "page 2")), (None, None));
    assert_eq!(part_text(Format::Pdf, &pdf, "page 2").unwrap_err().code, Errc::NotFound);
}
