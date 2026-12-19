use super::{Prompt, model_text_with_context};
use omgui_core_api::{Node, attr};
use serde::{Deserialize, Serialize};
use std::{borrow::Cow, collections::BTreeMap, path::PathBuf};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftAttachments {
    pub mentions: Vec<String>,
    #[serde(with = "image_paths")]
    pub images: BTreeMap<u32, PathBuf>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
}

impl DraftAttachments {
    pub fn is_empty(&self) -> bool { self.mentions.is_empty() && self.images.is_empty() && self.files.is_empty() }

    pub fn include(&mut self, other: Self) {
        self.images.extend(other.images);
        for mention in other.mentions {
            if !self.mentions.contains(&mention) { self.mentions.push(mention); }
        }
        for file in other.files {
            if !self.files.contains(&file) { self.files.push(file); }
        }
    }
}

impl Prompt {
    pub fn model_text_from_message(node: &Node) -> Cow<'_, str> {
        model_text_with_context(&node.text, node.str_attr(attr::APP_CONTEXT))
    }
}

mod image_paths {
    use serde::Deserialize;
    use std::{collections::BTreeMap, path::PathBuf};
    use serde::{Deserializer, Serializer, ser::SerializeMap};
    use std::ffi::OsString;

    pub fn serialize<S: Serializer>(images: &BTreeMap<u32, PathBuf>, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(images.len()))?;
        for (n, path) in images {
            match path.to_str() {
                Some(text) => map.serialize_entry(n, text)?,
                None => map.serialize_entry(n, path.as_os_str())?,
            }
        }
        map.end()
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> std::result::Result<BTreeMap<u32, PathBuf>, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum StoredPath { Text(String), Native(OsString) }

        let images = BTreeMap::<String, StoredPath>::deserialize(deserializer)?;
        images.into_iter().map(|(key, path)| {
            let n = key.parse().map_err(serde::de::Error::custom)?;
            let path = match path { StoredPath::Text(s) => PathBuf::from(s), StoredPath::Native(s) => PathBuf::from(s) };
            Ok((n, path))
        }).collect()
    }
}
