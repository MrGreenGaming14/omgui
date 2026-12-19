use super::*;

#[test]
fn formats_and_parses_timestamps() {
    let isos = [("2026-01-02T03:04:05.678Z", Some(1_767_323_045_678)), ("2026-01-02T05:04:05.678+02:00", Some(1_767_323_045_678)), ("1970-01-01T00:00:00Z", Some(0)), ("2026-13-02T03:04:05Z", None)];
    isos.iter().for_each(|&(iso, ms)| assert_eq!(parse_iso_ms(iso), ms, "{iso}"));
    assert_eq!(format_iso_ms(1_767_323_045_678), "2026-01-02T03:04:05.678Z");
}
