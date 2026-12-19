use omgui_util::error::Context;
use omgui_util_api::error::{Errc, Error, Result};
use omgui_util::fs::Snapshot;
use serde_json::{Map, Value};
use std::path::Path;
#[cfg(any(test, feature = "codex"))]
use std::str::FromStr;
#[cfg(any(test, feature = "codex"))]
use toml_edit::{DocumentMut, Item, Table, value};

pub trait ConfigDoc: Sized {
    fn parse(text: &str, what: &str) -> Result<Self>;
    fn get(&self, path: &[&str]) -> Option<String>;
    fn set(&mut self, path: &[&str], value: Option<&str>) -> Result<()>;
    fn render(&self) -> String;
}

pub(crate) fn edit_file<D: ConfigDoc>(snapshot: &mut Snapshot, text: &str, edit: impl FnOnce(&mut D) -> Result<()>) -> Result<bool> {
    let what = snapshot.path().display().to_string();
    let mut doc = D::parse(text, &what)?;
    let before = doc.render();
    edit(&mut doc)?;
    let after = doc.render();
    if before == after {
        return Ok(false);
    }
    D::parse(&after, &what)?;
    snapshot.save_checked(after.as_bytes())?;
    Ok(true)
}

pub(crate) fn load(path: &Path) -> Result<(Snapshot, String)> {
    let snapshot = Snapshot::load(path).with_context(|| path.display())?;
    let text = snapshot.text()?.to_owned();
    Ok((snapshot, text))
}

fn not_a(what: &str, parent: &str, kind: &str) -> Error {
    omgui_util::error::err(Errc::Unsupported, format!("{what}: {parent:?} is not {kind}"))
}

fn empty_path() -> Error {
    omgui_util::error::err(Errc::InvalidArgument, "empty key path")
}

pub(crate) struct JsonDoc {
    pub(crate) root: Map<String, Value>,
    what: String,
}

impl ConfigDoc for JsonDoc {
    fn parse(text: &str, what: &str) -> Result<Self> {
        let value = if text.trim().is_empty() { Value::Object(Map::new()) } else { serde_json::from_str(text).map_err(|e| omgui_util::error::err(Errc::Parse, format!("{what}: {e}")))? };
        let Value::Object(root) = value else { return Err(not_a(what, "the root", "an object")) };
        Ok(Self { root, what: what.into() })
    }

    fn get(&self, path: &[&str]) -> Option<String> {
        let (first, rest) = path.split_first()?;
        let mut item = self.root.get(*first)?;
        for key in rest {
            item = item.as_object()?.get(*key)?;
        }
        item.as_str().map(str::to_owned)
    }

    fn set(&mut self, path: &[&str], value: Option<&str>) -> Result<()> {
        let (key, parents) = path.split_last().ok_or_else(empty_path)?;
        let mut map = &mut self.root;
        for parent in parents {
            if value.is_none() && !map.contains_key(*parent) {
                return Ok(());
            }
            let item = map.entry((*parent).to_owned()).or_insert_with(|| Value::Object(Map::new()));
            if value.is_none() && !item.is_object() {
                return Ok(());
            }
            map = item.as_object_mut().ok_or_else(|| not_a(&self.what, parent, "an object"))?;
        }
        match value {
            Some(v) => drop(map.insert((*key).to_owned(), Value::String(v.to_owned()))),
            None => drop(map.shift_remove(*key)),
        }
        Ok(())
    }

    fn render(&self) -> String {
        let mut text = serde_json::to_string_pretty(&self.root).expect("JSON values always serialize");
        text.push('\n');
        text
    }
}

#[cfg(any(test, feature = "codex"))]
pub(crate) struct TomlDoc {
    doc: DocumentMut,
    what: String,
}

#[cfg(any(test, feature = "codex"))]
impl ConfigDoc for TomlDoc {
    fn parse(text: &str, what: &str) -> Result<Self> {
        let doc = DocumentMut::from_str(text).map_err(|e| omgui_util::error::err(Errc::Parse, format!("{what}: {e}")))?;
        Ok(Self { doc, what: what.into() })
    }

    fn get(&self, path: &[&str]) -> Option<String> {
        let (first, rest) = path.split_first()?;
        let mut item = self.doc.get(first)?;
        for key in rest {
            item = item.as_table_like()?.get(key)?;
        }
        item.as_str().map(str::to_owned)
    }

    fn set(&mut self, path: &[&str], setting: Option<&str>) -> Result<()> {
        let (key, parents) = path.split_last().ok_or_else(empty_path)?;
        let mut table: &mut dyn toml_edit::TableLike = self.doc.as_table_mut();
        for parent in parents {
            if setting.is_none() && !table.contains_key(parent) {
                return Ok(());
            }
            if !table.contains_key(parent) {
                table.insert(parent, Item::Table(Table::new()));
            }
            let item = table.get_mut(parent).expect("inserted table");
            if setting.is_none() && !item.is_table_like() {
                return Ok(());
            }
            table = item.as_table_like_mut().ok_or_else(|| not_a(&self.what, parent, "a table"))?;
        }
        match (setting, table.get_mut(key).and_then(Item::as_value_mut)) {
            (Some(text), Some(existing)) => {
                let decor = existing.decor().clone();
                *existing = toml_edit::Value::from(text);
                *existing.decor_mut() = decor;
            }
            (Some(text), None) => drop(table.insert(key, value(text))),
            (None, _) => drop(table.remove(key)),
        }
        Ok(())
    }

    fn render(&self) -> String {
        self.doc.to_string()
    }
}

#[cfg(test)]
#[path = "configdoc_tests.rs"]
mod tests;
