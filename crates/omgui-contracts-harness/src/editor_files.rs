use super::{Prompt, model_text_with_context};
use omgui_core::{Draft, Node, NodeId, attr};
use omgui_util::error::Result;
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
    /// Reconstruct sent text for matching a native transcript to its local journal entry.
    pub fn model_text_from_message(node: &Node) -> Cow<'_, str> {
        model_text_with_context(&node.text, node.str_attr(attr::APP_CONTEXT))
    }

    pub fn journal_message(&self, turn: NodeId, attrs: impl omgui_core::IntoAttrs) -> Result<Draft> {
        let mut attrs = attrs.into_attrs();
        if let Some(context) = &self.context {
            attrs.insert(attr::APP_CONTEXT.into(), context.clone().into());
        }
        if !self.editor_files.is_empty() {
            attrs.insert(attr::EDITOR_FILES.into(), serde_json::to_string(&self.editor_files)?.into());
        }
        if !self.sent_images.is_empty() {
            attrs.insert(omgui_core::schema::native_attr::SENT_IMAGES.into(), self.sent_images.clone().into());
        }
        Ok(Draft::insert(turn, omgui_core::ElementKind::Message, attrs, &self.text))
    }
}

impl DraftAttachments {
    pub fn from_message(node: &omgui_core::Node) -> Result<Self> {
        Ok(node.str_attr(attr::EDITOR_FILES).map(serde_json::from_str).transpose()?.unwrap_or_default())
    }
}

// Keep journal v2's string representation for ordinary paths. Serde's native
// OsString representation preserves otherwise unrepresentable filesystem names.
mod image_paths {
    use super::*;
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

        // A flattened rewind operation buffers its JSON keys as strings before
        // passing them to this deserializer.
        let images = BTreeMap::<String, StoredPath>::deserialize(deserializer)?;
        images.into_iter().map(|(key, path)| {
            let n = key.parse().map_err(serde::de::Error::custom)?;
            let path = match path { StoredPath::Text(s) => PathBuf::from(s), StoredPath::Native(s) => PathBuf::from(s) };
            Ok((n, path))
        }).collect()
    }
}
