use super::*;
use ::image::{DynamicImage, Rgba as Px, RgbaImage};

#[test]
fn every_image_format_decodes_scales_and_reports_corruption() {
    let fixture = RgbaImage::from_fn(4, 2, |x, _| Px(if x < 2 { [255, 0, 0, 255] } else { [0, 0, 255, 255] }));
    for format in [Format::Png, Format::Gif, Format::Webp, Format::Bmp, Format::Jpeg] {
        let Sniff::Image(image_format) = format.spec().sniff else { unreachable!() };
        let mut bytes = std::io::Cursor::new(Vec::new());
        let image = DynamicImage::ImageRgba8(fixture.clone());
        let image = if format == Format::Jpeg { DynamicImage::ImageRgb8(image.to_rgb8()) } else { image };
        image.write_to(&mut bytes, image_format).unwrap();
        let bytes = bytes.into_inner();
        assert_eq!(Format::sniff(&bytes), Some(format));
        let page = open(format, &bytes).unwrap().render_page(0, 2.0, &Fonts::none()).unwrap();
        assert_eq!((page.width, page.height), (8, 4));
        let [r, _, b, a] = page.pixel(0, 0).unwrap();
        assert!(r > 150 && b < 120 && a == 255, "{format}");
        assert_eq!(open(format, &bytes[..20]).err().map(|e| e.code), Some(omgui_util_api::error::Errc::Parse), "{format}");
    }
}
