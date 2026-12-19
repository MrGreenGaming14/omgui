use std::time::{SystemTime, UNIX_EPOCH};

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

#[cfg(test)]
mod tests;
