use std::sync::{LazyLock, Mutex};

static FAMILIES: LazyLock<Mutex<Option<Vec<String>>>> = LazyLock::new(|| Mutex::new(None));

/// Sorted, deduplicated first family names of every face in the font system, cached.
pub fn families() -> Vec<String> {
    let mut cache = FAMILIES.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(f) = cache.as_ref() {
        return f.clone();
    }
    let mut names: Vec<String> = iced_graphics::text::font_system()
        .write()
        .unwrap_or_else(|e| e.into_inner())
        .raw()
        .db()
        .faces()
        .filter_map(|face| face.families.first().map(|(name, _)| name.clone()))
        .collect();
    names.sort();
    names.dedup();
    *cache = Some(names.clone());
    names
}

/// Clears the cached family list.
pub fn rescan() {
    *FAMILIES.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn families_are_sorted_and_deduplicated() {
        let f = families();
        let mut sorted = f.clone();
        sorted.sort();
        assert_eq!(f, sorted);
        let mut unique = f.clone();
        unique.dedup();
        assert_eq!(f, unique);
    }
}
