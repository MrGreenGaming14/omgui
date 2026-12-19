use super::{ProfileStore, valid_control_id};
use crate::app::invalid;
use omgui_util::error::Context;
use omgui_util_api::error::Result;
use omgui_util::fs::write_atomic;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::path::PathBuf;

const PREFIX: &str = "tile.";

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TileInstance {
    #[serde(default)]
    pub params: Map<String, Value>,
    #[serde(default)]
    pub saved: Option<Value>,
}

pub fn tile_tab(id: &str) -> String { format!("{PREFIX}{id}") }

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

    pub fn load_tile_instance(&self, slug: &str, tab: &str) -> Option<TileInstance> {
        let path = self.tile_instance_path(slug, tab).ok()?;
        serde_json::from_slice(&std::fs::read(path).ok()?).ok()
    }

    pub fn save_tile_instance(&self, slug: &str, tab: &str, instance: &TileInstance) -> Result<()> {
        let path = self.tile_instance_path(slug, tab)?;
        let bytes = serde_json::to_vec_pretty(instance).expect("JSON values serialize");
        write_atomic(&path, &bytes, None).with_context(|| format!("can't write {}", path.display()))
    }

    pub fn remove_tile_instance(&self, slug: &str, tab: &str) -> Result<()> {
        let path = self.tile_instance_path(slug, tab)?;
        match std::fs::remove_file(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(omgui_util_api::error::Error::from(e)).with_context(|| path.display()),
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests;
