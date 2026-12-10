use super::*;

#[test]
fn formats_are_detected_by_extension_mime_and_magic() {
    let mut zip = b"PK\x03\x04....".to_vec();
    zip.extend_from_slice(b"word/document.xml");
    let png = crate::pixels::encode_png(1, 1, &[0; 4]).unwrap();
    let cases: &[(&str, &[u8], Option<Format>)] = &[
        ("upload", &zip, Some(Format::Docx)),
        ("a.PDF", b"", Some(Format::Pdf)),
        ("b.xlsm", b"", Some(Format::Xlsx)),
        ("c.jpeg", b"", Some(Format::Jpeg)),
        ("noext", b"%PDF-1.7", Some(Format::Pdf)),
        ("noext", b"PK\x03\x04 other zip", None),
        ("noext", &png, Some(Format::Png)),
        ("notes.txt", b"plain", None),
    ];
    for (path, bytes, want) in cases {
        assert_eq!(Format::detect(Path::new(path), bytes), *want, "{path}");
    }
    for spec in FORMATS {
        assert_eq!(Format::from_mime(&spec.mime.to_uppercase()), Some(spec.format));
        assert_eq!(spec.format.to_string(), spec.name);
    }
    assert!(Format::Gif.is_image() && !Format::Pptx.is_image());
}
