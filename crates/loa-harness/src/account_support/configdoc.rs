//! String-setting edits of harness config documents (JSON keeps key order, TOML keeps comments).

use loa_util::error::{Context, Errc, Error, Result, fail};
use loa_util::fs::Snapshot;
use serde_json::{Map, Value};
use std::str::FromStr;
use toml_edit::{DocumentMut, Item, Table, value};

pub trait ConfigDoc: Sized {
    fn parse(text: &str, what: &str) -> Result<Self>;
    fn get(&self, path: &[&str]) -> Option<String>;
    fn set(&mut self, path: &[&str], value: Option<&str>) -> Result<()>;
    fn render(&self) -> String;
}

/// Applies `edit` to the file of `snapshot` holding `text`; `Ok(false)` when nothing changed, `Errc::Conflict`
/// when the file changed on disk since the snapshot.
pub(crate) fn edit_file<D: ConfigDoc>(snapshot: &mut Snapshot, text: &str, edit: impl FnOnce(&mut D) -> Result<()>) -> Result<bool> {
    let what = snapshot.path().display().to_string();
    let mut doc = D::parse(text, &what)?;
    let before = doc.render();
    edit(&mut doc)?;
    let after = doc.render();
    if before == after {
        return Ok(false);
    }
    // Check the rendered document before committing it.
    D::parse(&after, &what)?;
    match snapshot.save(after.as_bytes()) {
        Ok(true) => Ok(true),
        Ok(false) => fail(Errc::Conflict, format!("{what} changed on disk")),
        Err(e) => Err(e).context(format!("saving {what}")),
    }
}

fn not_a(what: &str, parent: &str, kind: &str) -> Error {
    Error::new(Errc::Unsupported, format!("{what}: {parent:?} is not {kind}"))
}

fn empty_path() -> Error {
    Error::new(Errc::InvalidArgument, "empty key path")
}

pub(crate) struct JsonDoc {
    pub(crate) root: Map<String, Value>,
    what: String,
}

impl ConfigDoc for JsonDoc {
    fn parse(text: &str, what: &str) -> Result<Self> {
        let value = if text.trim().is_empty() { Value::Object(Map::new()) } else { serde_json::from_str(text).map_err(|e| Error::new(Errc::Parse, format!("{what}: {e}")))? };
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

pub(crate) struct TomlDoc {
    doc: DocumentMut,
    what: String,
}

impl ConfigDoc for TomlDoc {
    fn parse(text: &str, what: &str) -> Result<Self> {
        let doc = DocumentMut::from_str(text).map_err(|e| Error::new(Errc::Parse, format!("{what}: {e}")))?;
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
mod tests {
    use super::*;

    #[test]
    fn edits_keep_order_and_comments_and_refuse_non_container_parents() {
        let mut json = JsonDoc::parse(r#"{"z":1,"nested":{"b":2,"a":"old"},"a":3}"#, "settings").unwrap();
        json.set(&["nested", "a"], Some("new")).unwrap();
        json.set(&["nested", "b"], None).unwrap();
        json.set(&["nested", "c"], Some("last")).unwrap();
        assert_eq!(json.render(), "{\n  \"z\": 1,\n  \"nested\": {\n    \"a\": \"new\",\n    \"c\": \"last\"\n  },\n  \"a\": 3\n}\n");
        assert_eq!(json.set(&["z", "child"], Some("x")).unwrap_err().code, Errc::Unsupported);
        let mut toml = TomlDoc::parse("# header\n[model]\nname = 'old' # note\n", "config").unwrap();
        toml.set(&["model", "name"], Some("new")).unwrap();
        assert_eq!((toml.get(&["model", "name"]).as_deref(), toml.render().as_str()), (Some("new"), "# header\n[model]\nname = \"new\" # note\n"));
    }
}
