use std::path::Path;

pub fn clip(s: &str, max: usize) -> &str { &s[..s.floor_char_boundary(max)] }

pub fn first_line(s: &str, max: usize) -> String {
    ellipsize(s.lines().map(str::trim).find(|line| !line.is_empty()).unwrap_or_default(), max)
}

pub fn ellipsize(s: &str, max: usize) -> String {
    s.char_indices().nth(max).map_or_else(|| s.to_owned(), |(cut, _)| format!("{}…", s[..cut].trim_end()))
}

pub fn wildcard_match(pattern: &str, text: &str) -> bool {
    let (p, t) = (pattern.as_bytes(), text.as_bytes());
    let (mut pi, mut ti, mut star) = (0, 0, None);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == b'?' || p[pi] == t[ti]) {
            (pi, ti) = (pi + 1, ti + 1);
        } else if pi < p.len() && p[pi] == b'*' {
            star = Some((pi, ti));
            pi += 1;
        } else if let Some((sp, st)) = star {
            (pi, ti, star) = (sp + 1, st + 1, Some((sp, st + 1)));
        } else {
            return false;
        }
    }
    p[pi..].iter().all(|&c| c == b'*')
}

pub fn random_hex(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    getrandom::fill(&mut buf).expect("OS random source");
    buf.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn unique(prefix: &str) -> String {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    format!("{prefix}-{:x}-{}-{}", crate::time::now_ms(), std::process::id(), NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
}

pub fn is_http_url(s: &str) -> bool {
    let rest = s.strip_prefix("https://").or_else(|| s.strip_prefix("http://"));
    rest.is_some_and(|rest| !rest.is_empty()) && !s.chars().any(char::is_whitespace)
}

pub fn mime_of(p: &Path) -> Option<&'static str> {
    Some(match p.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "pdf" => "application/pdf",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cuts_and_looks_up() {
        let s = "aé€b";
        [(0, 0), (2, 1), (4, 3), (9, 7)].iter().for_each(|&(i, want)| assert_eq!(s.floor_char_boundary(i), want, "{i}"));
        assert_eq!((clip(s, 5), clip(s, 99)), ("aé", s));
        assert_eq!((first_line("\n  hello world \nx", 5), first_line("hi", 5)), ("hello…".to_owned(), "hi".to_owned()));
        assert_eq!((ellipsize("abcdef", 3), ellipsize("ab cd", 3), ellipsize("abc", 3)), ("abc…".to_owned(), "ab…".to_owned(), "abc".to_owned()));
        assert!(random_hex(8).len() == 16 && random_hex(8) != random_hex(8));
        let mimes = [("x.PNG", Some("image/png")), ("doc.pdf", Some("application/pdf")), ("a.rs", None), ("noext", None)];
        mimes.iter().for_each(|&(p, m)| assert_eq!(mime_of(Path::new(p)), m));
        for (pattern, text, want) in [("*.lan", "db.lan", true), ("d?", "db", true), ("*.lan", "db.lan.x", false), ("a*b*c", "aXbYc", true)] {
            assert_eq!(wildcard_match(pattern, text), want, "{pattern} {text}");
        }
    }
}
