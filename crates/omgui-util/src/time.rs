use std::time::{SystemTime, UNIX_EPOCH};

use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use time::macros::format_description;

fn since_epoch() -> std::time::Duration { SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default() }

pub fn ms_of(t: SystemTime) -> i64 { t.duration_since(UNIX_EPOCH).map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX)) }

pub fn now_ms() -> i64 { ms_of(SystemTime::now()) }

pub fn now_secs() -> u64 { since_epoch().as_secs() }

pub fn now_us() -> u64 { u64::try_from(since_epoch().as_micros()).unwrap_or(u64::MAX) }

pub fn ago(now_ms: i64, then_ms: i64) -> String {
    let minutes = (now_ms - then_ms).max(0) / 60_000;
    match minutes {
        0 => "just now".to_owned(),
        1..=59 => format!("{minutes}m ago"),
        60..=1439 => format!("{}h ago", minutes / 60),
        _ => format!("{}d ago", minutes / 1440),
    }
}

pub fn parse_iso_ms(s: &str) -> Option<i64> {
    let at = OffsetDateTime::parse(s, &Rfc3339).ok()?;
    i64::try_from(at.unix_timestamp_nanos() / 1_000_000).ok()
}

pub fn format_iso_ms(ms: i64) -> String {
    let format = format_description!("[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:3]Z");
    OffsetDateTime::from_unix_timestamp_nanos(i128::from(ms) * 1_000_000)
        .ok()
        .and_then(|at| at.format(&format).ok())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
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
}
