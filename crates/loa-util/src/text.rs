//! UTF-8-safe cutting, random tokens and MIME lookup.

use std::path::Path;

/// The longest prefix of `s` that is at most `max` bytes and ends on a char boundary.
pub fn clip(s: &str, max: usize) -> &str { &s[..floor_boundary(s, max)] }

/// The first non-blank line of `s`, trimmed and cut to `max` chars with a trailing `…`.
pub fn first_line(s: &str, max: usize) -> String {
    let line = s.lines().map(str::trim).find(|line| !line.is_empty()).unwrap_or_default();
    line.char_indices().nth(max).map_or_else(|| line.to_owned(), |(cut, _)| format!("{}…", &line[..cut]))
}

/// The largest char boundary of `s` at or below `i`.
pub fn floor_boundary(s: &str, i: usize) -> usize { (0..=i.min(s.len())).rev().find(|&i| s.is_char_boundary(i)).unwrap_or(0) }

/// `bytes` bytes from the OS random source as lowercase hex.
pub fn random_hex(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    getrandom::fill(&mut buf).expect("OS random source");
    buf.iter().map(|b| format!("{b:02x}")).collect()
}

/// The MIME type of the media and document extensions harnesses treat specially.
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
        let s = "aé€b"; // byte offsets: a=0, é=1..3, €=3..6, b=6
        [(0, 0), (2, 1), (4, 3), (9, 7)].iter().for_each(|&(i, want)| assert_eq!(floor_boundary(s, i), want, "{i}"));
        assert_eq!((clip(s, 5), clip(s, 99)), ("aé", s));
        assert_eq!((first_line("\n  hello world \nx", 5), first_line("hi", 5)), ("hello…".to_owned(), "hi".to_owned()));
        assert!(random_hex(8).len() == 16 && random_hex(8) != random_hex(8));
        let mimes = [("x.PNG", Some("image/png")), ("doc.pdf", Some("application/pdf")), ("a.rs", None), ("noext", None)];
        mimes.iter().for_each(|&(p, m)| assert_eq!(mime_of(Path::new(p)), m));
    }
}
