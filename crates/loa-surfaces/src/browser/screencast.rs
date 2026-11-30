//! Frames from Chrome's `Page.startScreencast`, the headless capture.

use crate::browser::cdp;
use crate::feed::{FrameFeed, InputLog};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use bytes::Bytes;
use chromiumoxide::Page;
use chromiumoxide::cdp::browser_protocol::page::{
    EventScreencastFrame, ScreencastFrameAckParams, StartScreencastFormat, StartScreencastParams, StopScreencastParams,
};
use chromiumoxide::listeners::EventStream;
use futures::StreamExt;
use loa_contracts::surface::{Encoding, Frame, Rect};
use loa_util::LockExt;
use loa_util::error::Result;
use loa_util::time::now_us;
use std::sync::{Arc, Mutex};

/// Starts the screencast at `width` x `height`; Chrome sends a frame per repaint and waits for its acknowledgement.
pub(crate) async fn start(page: &Page, width: u32, height: u32, quality: u8) -> Result<()> {
    let params = StartScreencastParams {
        format: Some(StartScreencastFormat::Jpeg),
        quality: Some(i64::from(quality.min(100))),
        max_width: Some(i64::from(width)),
        max_height: Some(i64::from(height)),
        every_nth_frame: Some(1),
    };
    page.execute(params).await.map_err(cdp)?;
    Ok(())
}

pub(crate) async fn stop(page: &Page) -> Result<()> {
    page.execute(StopScreencastParams::default()).await.map_err(cdp)?;
    Ok(())
}

/// Publishes screencast frames until the page goes away; `events` is subscribed before [`start`].
pub(crate) async fn pump(page: Page, mut events: EventStream<EventScreencastFrame>, feed: Arc<FrameFeed>, log: Arc<Mutex<InputLog>>) {
    while let Some(event) = events.next().await {
        let captured_us = event.metadata.timestamp.as_ref().map_or_else(now_us, |t| (*t.inner() * 1e6) as u64);
        match STANDARD.decode(event.data.as_ref() as &str) {
            Ok(jpeg) => {
                let input_seq = log.locked().seq_before(captured_us);
                // During a resize the metadata may describe the new viewport for a frame still at the old size: the
                // JPEG header is authoritative.
                let mut header = jpeg_decoder::Decoder::new(jpeg.as_slice());
                match header.read_info().ok().and_then(|()| header.info()) {
                    Some(info) => {
                        let (width, height) = (u32::from(info.width), u32::from(info.height));
                        let region = Rect { x: 0, y: 0, width, height };
                        let (encoding, data) = (Encoding::Jpeg, Bytes::from(jpeg));
                        feed.publish(Frame { seq: 0, captured_us, input_seq, width, height, region, encoding, keyframe: true, data });
                    }
                    None => tracing::warn!("screencast frame is not a JPEG"),
                }
            }
            Err(error) => tracing::warn!(%error, "screencast frame is not base64"),
        }
        if page.execute(ScreencastFrameAckParams::new(event.session_id)).await.is_err() {
            break;
        }
    }
}
