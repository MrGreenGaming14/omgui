pub use omgui_theme::*;

#[cfg(test)]
mod recipe_tests;
#[cfg(test)]
mod tests;

use omgui_util::error::{Errc, Error};

/// Font families the active token set names that the font system doesn't have.
/// Empty while fonts are still loading, so a theme's own fonts are never reported early.
pub fn missing_fonts(set: &TokenSet) -> Vec<Error> {
    if crate::fonts::loading() { return Vec::new() }
    let known = crate::fonts::families();
    let mut missing: Vec<&str> = Vec::new();
    for name in set.text.iter().filter_map(|(_, font)| font_name(*font)) {
        if !known.iter().any(|k| k.eq_ignore_ascii_case(name)) && !missing.iter().any(|k| k.eq_ignore_ascii_case(name)) {
            missing.push(name);
        }
    }
    missing.sort_unstable();
    missing.into_iter().map(|name| Error::new(Errc::NotFound, format!("font `{name}` is not installed; the default font is used instead"))).collect()
}
