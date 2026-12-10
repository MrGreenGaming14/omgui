use super::*;

#[test]
fn formats_ages_and_timestamps() {
    let (min, day) = (60_000, 86_400_000);
    let ages = [(-20_000, "just now"), (-5 * min, "5m ago"), (-3 * 60 * min, "3h ago"), (-2 * day, "2d ago"), (min, "just now")];
    ages.iter().for_each(|&(then, want)| assert_eq!(ago(10 * day, 10 * day + then), want));
    let isos = [("2026-01-02T03:04:05.678Z", Some(1_767_323_045_678)), ("2026-01-02T05:04:05.678+02:00", Some(1_767_323_045_678)), ("1970-01-01T00:00:00Z", Some(0)), ("2026-13-02T03:04:05Z", None)];
    isos.iter().for_each(|&(iso, ms)| assert_eq!(parse_iso_ms(iso), ms, "{iso}"));
    assert_eq!(format_iso_ms(1_767_323_045_678), "2026-01-02T03:04:05.678Z");
    assert!(now_ms() > 1_700_000_000_000 && now_us() / 1000 >= now_ms() as u64 - 1000);
}
