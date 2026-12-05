//! Scripted tile tab ids and per-instance data under `<profile>/tiles/` (#606).
use super::{ProfileStore, valid_control_id};
use crate::app::invalid;
use omgui_util::error::{Context, Result};
use omgui_util::fs::write_atomic;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::path::PathBuf;

const PREFIX: &str = "tile.";

/// One tile tab's parameters and last persisted value; never exported.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TileInstance {
    #[serde(default)]
    pub params: Map<String, Value>,
    #[serde(default)]
    pub saved: Option<Value>,
}

/// The tab id of a single-instance tile.
pub fn tile_tab(id: &str) -> String { format!("{PREFIX}{id}") }

/// Splits `tile.<id>` / `tile.<id>#<n>` into the def id and instance number; `n` must be
/// a canonical positive integer so every instance has exactly one tab id.
pub fn parse_tile_tab(tab: &str) -> Option<(&str, Option<u32>)> {
    let rest = tab.strip_prefix(PREFIX)?;
    let (id, n) = match rest.split_once('#') {
        Some((id, n)) => {
            let parsed: u32 = n.parse().ok().filter(|v: &u32| *v > 0 && v.to_string() == n)?;
            (id, Some(parsed))
        }
        None => (rest, None),
    };
    valid_control_id(id).then_some((id, n))
}

/// The next multi-instance tab `tile.<id>#<n>`, `n` the smallest number not in `existing`.
pub fn next_tile_tab<'a>(id: &str, existing: impl IntoIterator<Item = &'a str>) -> String {
    let taken: std::collections::HashSet<u32> = existing.into_iter()
        .filter_map(parse_tile_tab)
        .filter(|(other, _)| *other == id)
        .filter_map(|(_, n)| n)
        .collect();
    let n = (1u32..).find(|n| !taken.contains(n)).unwrap();
    format!("{PREFIX}{id}#{n}")
}

impl ProfileStore {
    // Ids never contain '.', so `tile.<id>.<n>` can't collide with another def's single tab.
    fn tile_instance_path(&self, slug: &str, tab: &str) -> Result<PathBuf> {
        Self::check_slug(slug)?;
        let Some((id, n)) = parse_tile_tab(tab) else {
            return Err(invalid("tab", format!("{tab:?} is not a tile tab id")));
        };
        let name = match n {
            Some(n) => format!("{PREFIX}{id}.{n}.json"),
            None => format!("{PREFIX}{id}.json"),
        };
        Ok(self.dir(slug).join("tiles").join(name))
    }

    /// The stored instance for `tab`; `None` when absent, unreadable or malformed.
    pub fn load_tile_instance(&self, slug: &str, tab: &str) -> Option<TileInstance> {
        let path = self.tile_instance_path(slug, tab).ok()?;
        serde_json::from_slice(&std::fs::read(path).ok()?).ok()
    }

    pub fn save_tile_instance(&self, slug: &str, tab: &str, instance: &TileInstance) -> Result<()> {
        let path = self.tile_instance_path(slug, tab)?;
        let bytes = serde_json::to_vec_pretty(instance).expect("JSON values serialize");
        write_atomic(&path, &bytes, None).with_context(|| format!("can't write {}", path.display()))
    }

    /// Deletes `tab`'s instance file; a missing file is fine.
    pub fn remove_tile_instance(&self, slug: &str, tab: &str) -> Result<()> {
        let path = self.tile_instance_path(slug, tab)?;
        match std::fs::remove_file(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(omgui_util::error::Error::from(e)).with_context(|| path.display()),
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tab_ids_parse_canonically_and_number_from_the_smallest_gap() {
        assert_eq!(tile_tab("gh"), "tile.gh");
        assert_eq!(parse_tile_tab("tile.gh"), Some(("gh", None)));
        assert_eq!(parse_tile_tab("tile.gh#3"), Some(("gh", Some(3))));
        for bad in ["gh", "tile.", "tile.GH", "tile.gh#0", "tile.gh#01", "tile.gh#x", "tile.gh#", "tile.a.b"] {
            assert_eq!(parse_tile_tab(bad), None, "{bad}");
        }
        assert_eq!(next_tile_tab("gh", ["chat", "tile.gh#1", "tile.gh#3", "tile.other#2"]), "tile.gh#2");
        assert_eq!(next_tile_tab("gh", []), "tile.gh#1");
    }

    #[test]
    fn instances_round_trip_per_tab_and_remove_is_idempotent() {
        let tmp = tempfile::tempdir().unwrap();
        let store = ProfileStore::new(tmp.path().join("profiles"));
        let a = TileInstance { params: serde_json::json!({"limit": 5}).as_object().unwrap().clone(), saved: Some(serde_json::json!([1, "x"])) };
        store.save_tile_instance("p", "tile.gh#2", &a).unwrap();
        store.save_tile_instance("p", "tile.gh-2", &TileInstance::default()).unwrap();
        assert!(store.dir("p").join("tiles/tile.gh.2.json").is_file());
        assert_eq!(store.load_tile_instance("p", "tile.gh#2"), Some(a));
        assert_eq!(store.load_tile_instance("p", "tile.gh-2"), Some(TileInstance::default()));
        assert_eq!(store.load_tile_instance("p", "tile.gh"), None);
        std::fs::write(store.dir("p").join("tiles/tile.gh.json"), "{oops").unwrap();
        assert_eq!(store.load_tile_instance("p", "tile.gh"), None);
        store.remove_tile_instance("p", "tile.gh#2").unwrap();
        store.remove_tile_instance("p", "tile.gh#2").unwrap();
        assert_eq!(store.load_tile_instance("p", "tile.gh#2"), None);
        assert!(store.save_tile_instance("p", "chat", &TileInstance::default()).is_err());
        assert!(store.save_tile_instance("../x", "tile.gh", &TileInstance::default()).is_err());
    }
}
