use super::*;

#[test]
fn png_round_trips_and_reports_its_size() {
    let img = RgbaImage::filled(3, 2, [10, 20, 30, 255]);
    let png = img.to_png().unwrap();
    assert_eq!(png_size(&png), Some((3, 2)));
    assert_eq!(image_size(&png).unwrap(), (3, 2));
    assert_eq!(decode_png(&png).unwrap(), img);
    assert_eq!(png_size(b"GIF89a"), None);
}

#[test]
fn chrome_jpeg_with_one_scan_per_component_keeps_its_colors() {
    let jpeg = include_bytes!("../../tests/fixtures/chrome-noninterleaved-red.jpg");
    let [r, g, b, a] = decode_jpeg(jpeg).unwrap().pixel(160, 120).unwrap();
    assert!(r > 240 && g < 15 && b < 15 && a == 255, "decoded {:?}", [r, g, b, a]);
}
