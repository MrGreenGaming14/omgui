use super::*;
use crate::pixels::{RgbaImage, png_size};

fn png(width: u32, height: u32) -> Vec<u8> {
    RgbaImage::filled(width, height, [255, 0, 0, 255]).to_png().unwrap()
}

#[test]
fn images_shrink_to_the_edge_and_are_never_enlarged() {
    let big = preview_bytes("dir/sample.png", &png(40, 20), &Fonts::none(), 10).unwrap();
    assert_eq!((big.width, big.height, big.pages), (40, 20, 0));
    assert_eq!(png_size(&big.png), Some((10, 5)));
    let small = preview_bytes("tiny.png", &png(4, 2), &Fonts::none(), 100).unwrap();
    assert_eq!(png_size(&small.png), Some((4, 2)));
}

#[test]
fn document_previews_report_page_size_and_fit_the_edge() {
    let pdf = crate::docs::source::tests::tiny_pdf();
    let preview = preview_bytes("report.pdf", &pdf, &Fonts::none(), 100).unwrap();
    assert_eq!((preview.width, preview.height, preview.pages), (612, 792, 1));
    assert_eq!(png_size(&preview.png), Some((77, 100)));
}

#[test]
fn the_requested_edge_is_bounded() {
    let pdf = crate::docs::source::tests::tiny_pdf();
    let tall = |edge| png_size(&preview_bytes("a.pdf", &pdf, &Fonts::none(), edge).unwrap().png).unwrap();
    assert_eq!(tall(0).1, 1);
    assert_eq!(tall(u32::MAX).1, 792, "a page is not enlarged");
    let huge = RgbaImage::filled(3000, 2, [0, 0, 0, 255]).to_png().unwrap();
    let preview = preview_bytes("wide.png", &huge, &Fonts::none(), u32::MAX).unwrap();
    assert_eq!(png_size(&preview.png), Some((MAX_PREVIEW_EDGE, 1)));
}

#[test]
fn unsupported_bytes_are_refused() {
    let error = preview_bytes("notes.txt", b"plain text", &Fonts::none(), 64).unwrap_err();
    assert_eq!(error.code, Errc::Unsupported);
}
