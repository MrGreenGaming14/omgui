use super::*;
use crate::docs::pptx::xml::parse;

#[test]
fn colours_resolve_through_the_map_and_transforms() {
    let theme = Theme::parse(&parse(concat!(
        r#"<a:theme xmlns:a="a"><a:themeElements><a:clrScheme name="x"><a:dk1><a:sysClr val="windowText" lastClr="111111"/></a:dk1>"#,
        r#"<a:lt1><a:srgbClr val="FEFEFE"/></a:lt1><a:accent1><a:srgbClr val="4472C4"/></a:accent1></a:clrScheme>"#,
        r#"<a:fontScheme name="f"><a:majorFont><a:latin typeface="Aptos Display"/></a:majorFont><a:minorFont><a:latin typeface="Aptos"/></a:minorFont></a:fontScheme></a:themeElements></a:theme>"#
    )).unwrap());
    assert_eq!((theme.font("+mj-lt"), theme.font("+mn-lt"), theme.font("Arial")), ("Aptos Display".into(), "Aptos".into(), "Arial".into()));
    let swapped = ClrMap::parse(&parse(r#"<p:clrMap bg1="dk1" tx1="lt1" bg2="lt2" tx2="dk2"/>"#).unwrap());
    let (map, ph) = (ClrMap::default(), Some(Color([10, 20, 30, 255])));
    let colors = Colors { theme: &theme, map: &map, placeholder: None };
    let color = |xml: &str| colors.color(&parse(xml).unwrap()).unwrap().0;
    assert_eq!(color(r#"<a:schemeClr val="tx1"/>"#), [0x11, 0x11, 0x11, 255]);
    assert_eq!(Colors { map: &swapped, ..colors }.color(&parse(r#"<a:schemeClr val="tx1"/>"#).unwrap()).unwrap().0, [0xFE, 0xFE, 0xFE, 255]);
    // Office's "Accent 1, lighter 40%" (8FAADC) and "darker 50%" (1F3864, Office rounds the red down).
    assert_eq!(color(r#"<a:schemeClr val="accent1"><a:lumMod val="60000"/><a:lumOff val="40000"/></a:schemeClr>"#), [0x8F, 0xAA, 0xDC, 255]);
    assert_eq!(color(r#"<a:schemeClr val="accent1"><a:lumMod val="50000"/></a:schemeClr>"#), [0x20, 0x38, 0x64, 255]);
    assert_eq!(color(r#"<a:srgbClr val="FF0000"><a:alpha val="50000"/></a:srgbClr>"#), [255, 0, 0, 128]);
    assert_eq!(color(r#"<a:srgbClr val="808080"><a:shade val="0"/></a:srgbClr>"#), [0, 0, 0, 255]);
    assert_eq!(color(r#"<a:srgbClr val="000000"><a:tint val="0"/></a:srgbClr>"#), [255, 255, 255, 255]);
    assert_eq!(color(r#"<a:srgbClr val="FF0000"><a:hueOff val="7200000"/></a:srgbClr>"#), [0, 255, 0, 255]);
    assert_eq!(color(r#"<a:srgbClr val="FF8080"><a:satMod val="0"/></a:srgbClr>"#), [192, 192, 192, 255]);
    assert_eq!(color(r#"<a:prstClr val="dkSlateGray"/>"#), [0x2F, 0x4F, 0x4F, 255]);
    assert_eq!(color(r#"<a:hslClr hue="14400000" sat="100000" lum="50000"/>"#), [0, 0, 255, 255]);
    assert_eq!(color(r#"<a:sysClr val="window"/>"#), [255, 255, 255, 255]);
    let placeholder = colors.with_placeholder(ph);
    assert_eq!(placeholder.color(&parse(r#"<a:schemeClr val="phClr"><a:alpha val="0"/></a:schemeClr>"#).unwrap()).unwrap().0, [10, 20, 30, 0]);
}
