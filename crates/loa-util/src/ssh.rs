use std::path::{Path, PathBuf};

pub fn aliases(config: &Path) -> Vec<String> {
    let mut out = Vec::new();
    scan(config, config.parent().unwrap_or(Path::new(".")), 0, &mut out);
    out
}

fn scan(file: &Path, base: &Path, depth: usize, out: &mut Vec<String>) {
    let Ok(text) = std::fs::read_to_string(file) else { return };
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
        let (key, rest) = line.split_once(|c: char| c.is_whitespace() || c == '=').unwrap_or((line, ""));
        let words = rest.trim_start_matches(|c: char| c.is_whitespace() || c == '=').split_whitespace().map(|w| w.trim_matches('"'));
        match key.to_ascii_lowercase().as_str() {
            "host" => {
                for word in words.filter(|w| !w.starts_with('!') && !w.contains(['*', '?'])).map(str::to_ascii_lowercase) {
                    if !out.contains(&word) {
                        out.push(word);
                    }
                }
            }
            "include" if depth < 16 => {
                for pattern in words {
                    let path = match pattern.strip_prefix("~/") {
                        Some(rest) => crate::fs::home().unwrap_or_default().join(rest),
                        None => base.join(pattern),
                    };
                    glob(&path).iter().for_each(|p| scan(p, base, depth + 1, out));
                }
            }
            _ => {}
        }
    }
}

fn glob(pattern: &Path) -> Vec<PathBuf> {
    let mut current = vec![PathBuf::new()];
    for part in pattern.components().map(|c| c.as_os_str().to_string_lossy().into_owned()) {
        if !part.contains(['*', '?']) {
            current.iter_mut().for_each(|p| p.push(&part));
            continue;
        }
        current = current
            .iter()
            .flat_map(|dir| {
                let names = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.file_name().to_string_lossy().into_owned());
                let mut names: Vec<String> = names.filter(|n| !n.starts_with('.') && crate::text::wildcard_match(&part, n)).collect();
                names.sort();
                names.into_iter().map(|n| dir.join(n)).collect::<Vec<_>>()
            })
            .collect();
    }
    current.into_iter().filter(|p| p.is_file()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aliases_follow_includes() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("conf.d")).unwrap();
        std::fs::write(dir.path().join("conf.d/a.conf"), "Host inc-b inc-a\n").unwrap();
        let config = dir.path().join("config");
        std::fs::write(&config, "Host Db web*  !bad\n  HostName x\nInclude conf.d/*.conf\nMatch host y\nHost=db last\n").unwrap();
        assert_eq!(aliases(&config), ["db", "inc-b", "inc-a", "last"]);
        assert!(aliases(&dir.path().join("missing")).is_empty());
    }
}
