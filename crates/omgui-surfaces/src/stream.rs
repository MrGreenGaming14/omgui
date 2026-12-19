use async_trait::async_trait;
use bytes::Bytes;
use omgui_base_api::surface::{Encoding, InputEvent, Rect, StreamInfo, SurfaceInfo};
use omgui_util_api::error::Result;
use std::sync::Arc;
use tokio::sync::broadcast;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    pub seq: u64,
    pub captured_us: u64,
    pub input_seq: u64,
    pub width: u32,
    pub height: u32,
    pub region: Rect,
    pub encoding: Encoding,
    pub keyframe: bool,
    pub data: Bytes,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Document {
    pub name: String,
    pub mime: String,
    pub data: Bytes,
}

#[async_trait]
pub trait Surface: Send + Sync {
    fn info(&self) -> SurfaceInfo;

    fn frames(&self) -> Result<broadcast::Receiver<Arc<Frame>>>;

    async fn request_keyframe(&self) -> Result<()>;

    async fn input(&self, event: InputEvent) -> Result<()>;

    fn wheel_pipeline_depth(&self) -> usize { 1 }

    async fn document(&self) -> Result<Document>;

    async fn screenshot(&self) -> Result<Bytes>;

    async fn negotiate(&self, _accepted: &[Encoding]) -> Result<Option<StreamInfo>> { Ok(None) }

    fn stream(&self) -> Option<StreamInfo> { None }
}
