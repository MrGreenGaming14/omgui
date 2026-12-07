use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{LazyLock, Mutex, Once};

pub const DEFAULT: iced::Font = iced::Font::with_name("Figtree");
const BUILTIN: [&[u8]; 5] = [
    include_bytes!("../fonts/Figtree-Regular.ttf"),
    include_bytes!("../fonts/Figtree-Medium.ttf"),
    include_bytes!("../fonts/Figtree-SemiBold.ttf"),
    include_bytes!("../fonts/Figtree-Bold.ttf"),
    include_bytes!("../fonts/Figtree-Italic.ttf"),
];

/// Loads the bundled Figtree faces into iced before text is measured or rendered.
pub fn load_builtin() {
    static LOADED: Once = Once::new();
    LOADED.call_once(|| {
        let mut system = iced_graphics::text::font_system().write().unwrap_or_else(|e| e.into_inner());
        for bytes in BUILTIN { system.load_font(bytes.into()); }
        drop(system);
        rescan();
    });
}

static FAMILIES: LazyLock<Mutex<Option<Vec<String>>>> = LazyLock::new(|| Mutex::new(None));

/// Font load batches still in flight.
#[cfg(not(any(test, feature = "testing")))]
static LOADING: AtomicUsize = AtomicUsize::new(0);

// Tests run in parallel threads, each with its own app; keep their counters apart.
#[cfg(any(test, feature = "testing"))]
thread_local! {
    static LOADING: AtomicUsize = const { AtomicUsize::new(0) };
}

fn with_loading<R>(f: impl FnOnce(&AtomicUsize) -> R) -> R {
    #[cfg(not(any(test, feature = "testing")))]
    { f(&LOADING) }
    #[cfg(any(test, feature = "testing"))]
    { LOADING.with(f) }
}

/// Marks the start of a font load batch.
pub fn begin_load() {
    with_loading(|n| n.fetch_add(1, Ordering::SeqCst));
}

/// Marks a font load batch finished; never goes below zero.
pub fn end_load() {
    with_loading(|n| n.try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))).ok();
}

/// Whether any font load batch is still in flight.
pub fn loading() -> bool {
    with_loading(|n| n.load(Ordering::SeqCst) > 0)
}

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
    fn load_counter_saturates() {
        assert!(!loading());
        end_load();
        assert!(!loading());
        begin_load();
        begin_load();
        assert!(loading());
        end_load();
        assert!(loading());
        end_load();
        assert!(!loading());
    }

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
