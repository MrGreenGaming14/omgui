use super::*;

fn build_pdf(pages: &[(f32, f32, i32, &str)]) -> Vec<u8> {
    let kids: Vec<String> = (0..pages.len()).map(|i| format!("{} 0 R", 4 + 2 * i)).collect();
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        format!("<< /Type /Pages /Kids [{}] /Count {} >>", kids.join(" "), pages.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_owned(),
    ];
    for (i, (w, h, rotate, content)) in pages.iter().enumerate() {
        objects.push(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {w} {h}] /Rotate {rotate} /Resources << /Font << /F1 3 0 R >> >> /Contents {} 0 R >>",
            5 + 2 * i
        ));
        objects.push(format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len() + 1));
    }
    let mut out = b"%PDF-1.4\n".to_vec();
    let mut xref = format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1);
    for (i, object) in objects.iter().enumerate() {
        xref.push_str(&format!("{:010} 00000 n \n", out.len()));
        out.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", i + 1).as_bytes());
    }
    let start = out.len();
    out.extend_from_slice(format!("{xref}trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{start}\n%%EOF\n", objects.len() + 1).as_bytes());
    out
}

#[test]
fn a_pdf_round_trips_to_sizes_reading_order_text_and_pixels() {
    let first = "BT /F1 12 Tf 72 600 Td (Second line) Tj ET BT /F1 12 Tf 72 500 Td (Split) Tj 40 0 Td (words) Tj ET \
                     BT /F1 12 Tf 72 450 Td [(Ke) -20 (rn)] TJ ET BT /F1 24 Tf 72 700 Td (Hello PDF) Tj ET 0 0 1 rg 100 100 50 50 re f";
    let rotated = "BT /F1 12 Tf 0 1 -1 0 280 100 Tm (Body text) Tj ET BT /F1 20 Tf 0 1 -1 0 250 100 Tm (Upright title) Tj ET \
                       1 0 0 rg 0 0 50 50 re f";
    let doc = PdfDoc::parse(&build_pdf(&[(612.0, 792.0, 0, first), (842.0, 595.0, 0, ""), (612.0, 792.0, 90, rotated)])).unwrap();
    let sizes: Vec<_> = (0..3).map(|i| doc.page_size(i).unwrap()).map(|s| (s.width, s.height)).collect();
    assert_eq!(sizes, [(612.0, 792.0), (842.0, 595.0), (792.0, 612.0)]);
    assert_eq!(doc.text(), ["Hello PDF\nSecond line\nSplit words\nKern", "", "Upright title\nBody text"]);

    let image = doc.render_page(0, 2.0, &Fonts::none()).unwrap();
    assert_eq!((image.width, image.height), (1224, 1584));
    assert_eq!(image.pixel(250, 1334), Some([0, 0, 255, 255]));
    assert_eq!(image.pixel(350, 1334), Some([255, 255, 255, 255]));
    let text_ink = (144..360).flat_map(|x| (144..184).map(move |y| (x, y))).filter(|&(x, y)| image.pixel(x, y).unwrap()[0] < 128);
    assert!(text_ink.count() > 50);
    let image = doc.render_page(2, 1.0, &Fonts::none()).unwrap();
    assert_eq!((image.width, image.height, image.pixel(25, 25)), (792, 612, Some([255, 0, 0, 255])));
    assert_eq!(doc.render_page(0, 1.3, &Fonts::none()).map(|i| (i.width, i.height)).unwrap(), (796, 1030));

    use omgui_util_api::error::Errc;
    let code = |r: Result<Rgba>| r.unwrap_err().code;
    assert_eq!(doc.query(&DataQuery::Text { page: Some(3) }).unwrap().unwrap_err().code, Errc::InvalidArgument);
    assert_eq!(code(doc.render_page(0, 200.0, &Fonts::none())), Errc::InvalidArgument);
    assert_eq!(code(doc.render_page(0, 0.0, &Fonts::none())), Errc::InvalidArgument);
    assert_eq!(PdfDoc::parse(b"not a pdf").err().map(|e| e.code), Some(Errc::Parse));
}
