use crate::{Manager, allow_all, to_output};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use bytes::Bytes;
use omgui_base_api::surface::{SurfaceInfo, SurfaceUri};
use omgui_core_api::SurfaceMode;
use omgui_tools_api::ToolOutput;
use omgui_tools_api::mcp::{McpClient, Reply};
use omgui_util_api::error::{Errc, Result, err};
use rmcp::model::{Resource, ResourceContents};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

const META_KEY: &str = "omp/surface";

#[derive(Serialize, Deserialize)]
struct SurfaceMeta {
    width: u32,
    height: u32,
    mode: String,
}

pub(crate) fn resource(info: SurfaceInfo) -> Option<Resource> {
    let meta = SurfaceMeta { width: info.width, height: info.height, mode: <&str>::from(info.mode).to_owned() };
    let mut resource = json!({ "uri": info.uri.as_str(), "name": info.name, "_meta": { META_KEY: meta } });
    if let Some(mime) = info.mime {
        resource["mimeType"] = Value::String(mime);
    }
    serde_json::from_value(resource).ok()
}

fn declared_info(uri: SurfaceUri, resource: Resource) -> SurfaceInfo {
    let value = serde_json::to_value(&resource).unwrap_or_default();
    let meta = value.get("_meta").and_then(|m| m.get(META_KEY)).and_then(|m| SurfaceMeta::deserialize(m).ok());
    let mime = resource.mime_type.clone();
    match meta.and_then(|m| Some((m.mode.parse().ok()?, m))) {
        Some((mode, m)) => SurfaceInfo { uri, name: resource.name.clone(), width: m.width, height: m.height, mode, mime },
        None => SurfaceInfo {
            uri,
            name: resource.title.clone().unwrap_or_else(|| resource.name.clone()),
            width: 0,
            height: 0,
            mode: if mime.is_some() { SurfaceMode::Document } else { SurfaceMode::Pixel },
            mime,
        },
    }
}

impl McpClient for Manager {
    fn running_servers(&self) -> Vec<String> {
        self.running_names()
    }

    fn declared<'a>(&'a self, server: &'a str) -> Reply<'a, Result<Vec<SurfaceInfo>>> {
        Box::pin(async move {
            Ok(self.surfaces(server).await?.into_iter().map(|(uri, resource)| declared_info(uri, resource)).collect())
        })
    }

    fn document<'a>(&'a self, server: &'a str, uri: &'a SurfaceUri) -> Reply<'a, Result<(Option<String>, Bytes)>> {
        Box::pin(async move {
            let contents = self.read_resource(server, uri.as_str()).await?;
            contents.into_iter().find_map(|c| match c {
                ResourceContents::BlobResourceContents { blob, mime_type, .. } => Some((mime_type, Bytes::from(STANDARD.decode(blob).ok()?))),
                ResourceContents::TextResourceContents { text, mime_type, .. } => Some((mime_type, Bytes::from(text))),
                _ => None,
            }).ok_or_else(|| err(Errc::Protocol, format!("{uri} has no contents")))
        })
    }

    fn call<'a>(&'a self, server: &'a str, tool: &'a str, arguments: Value) -> Reply<'a, Result<ToolOutput>> {
        Box::pin(async move {
            let arguments = if let Value::Object(map) = arguments { Some(map) } else { None };
            self.call_tool(server, tool, arguments, &allow_all).await.map(to_output)
        })
    }
}
