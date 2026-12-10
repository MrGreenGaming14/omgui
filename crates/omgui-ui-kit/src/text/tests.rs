use super::*;

#[test]
fn formats_match_and_shorten() {
    assert_eq!([12, 400, 1_000, 125_000, 3_780_000].map(format_duration), ["12ms", "400ms", "1s", "2m 5s", "1h 3m"]);
    assert_eq!([512, 1536, 5 << 40].map(format_bytes), ["512 B", "1.5 KB", "5120.0 GB"]);
    assert_eq!(filter("main", ["crates/model.rs", "src/main.rs"], 10), vec![1]);
    let mut m = Matcher::new();
    for (q, class, indices) in [("tog", Class::Prefix, vec![0, 1, 2]), ("PAN", Class::WordPrefix, vec![7, 8, 9]), ("tp", Class::WordBoundary, vec![0, 7]), ("gl", Class::Fuzzy, vec![3, 4])] {
        m.set_query(q);
        let found = m.matches("Toggle panel").unwrap();
        assert_eq!((found.class, found.indices), (class, indices), "{q}");
    }
    assert_eq!(highlight_runs("Über", &[0]), [(0..2, true), (2..5, false)]);
    let mut mono = |s: &str| s.chars().count() as f32 * 10.0;
    let cases = [
        ("abcdef", 40.0, EllipsisMode::End, "abc…"),
        ("/Users/alice/projects/omgui-docs", 130.0, EllipsisMode::Path, "/…/omgui-docs"),
        (r"C:\Users\alice\projects\omgui-docs", 170.0, EllipsisMode::Path, r"C:\Us…\omgui-docs"),
        ("/a/b/long_component", 100.0, EllipsisMode::Path, "long_comp…"),
        ("hello", 10.0, EllipsisMode::End, "…"),
    ];
    for (text, width, mode, want) in cases { assert_eq!(ellipsize_with(text, width, mode, &mut mono), want, "{text} at {width}") }
}

#[test]
fn clock_shows_time_today_and_adds_the_date_otherwise() {
    use chrono::{Local, TimeZone};
    let today = Local::now().date_naive().and_hms_opt(14, 2, 31).unwrap();
    let today_ms = Local.from_local_datetime(&today).single().unwrap().timestamp_millis();
    assert_eq!(format_clock(today_ms).as_deref(), Some("14:02:31"));
    let old = Local.with_ymd_and_hms(2024, 3, 7, 9, 5, 0).single().unwrap().timestamp_millis();
    assert_eq!(format_clock(old).as_deref(), Some("Mar 7 09:05:00"));
    assert_eq!(format_clock(0), None, "an unknown time shows nothing");
}
