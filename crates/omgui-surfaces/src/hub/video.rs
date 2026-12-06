use crate::hub::{Opened, Origin};
use crate::proto::video::ffmpeg::FfmpegConfig;
use crate::proto::video::{LiveVideo, VideoSurface};
use omgui_contracts_base::surface::{Surface, SurfaceMode, SurfaceUri};
use omgui_util::LockExt;
use omgui_util::error::Result;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::OnceCell;

#[derive(Clone, Debug)]
pub struct VideoConfig {
    pub enabled: bool,
    pub ffmpeg: Option<FfmpegConfig>,
    pub encoders: Option<Arc<LiveVideo>>,
}

impl VideoConfig {
    pub fn discover() -> Self {
        Self { enabled: true, ffmpeg: FfmpegConfig::discover(), encoders: None }
    }
}

pub struct RemoteVideo {
    ffmpeg: Option<FfmpegConfig>,
    encoders: OnceCell<Arc<LiveVideo>>,
    enabled: AtomicBool,
    videos: Mutex<Vec<(SurfaceUri, Arc<VideoSurface>)>>,
}

impl RemoteVideo {
    pub(crate) fn new(config: &VideoConfig) -> Self {
        Self {
            ffmpeg: config.ffmpeg.clone(),
            encoders: OnceCell::new_with(config.encoders.clone()),
            enabled: AtomicBool::new(config.enabled),
            videos: Mutex::new(Vec::new()),
        }
    }

    pub async fn encoders(&self) -> Arc<LiveVideo> {
        let ffmpeg = self.ffmpeg.clone();
        let probe = || async move {
            let probed = tokio::task::spawn_blocking(move || LiveVideo::probe(ffmpeg)).await;
            Arc::new(probed.unwrap_or_else(|_| LiveVideo::probe(None)))
        };
        self.encoders.get_or_init(probe).await.clone()
    }

    pub fn enabled(&self) -> bool {
        self.enabled.load(Ordering::Acquire)
    }

    pub async fn set_enabled(&self, enabled: bool) {
        self.enabled.store(enabled, Ordering::Release);
        let videos: Vec<_> = self.videos.locked().iter().map(|(_, video)| video.clone()).collect();
        for video in videos {
            if let Err(error) = video.set_video(enabled).await {
                tracing::warn!(%error, "switching a surface's video");
            }
        }
    }

    pub(crate) async fn surface(&self, opened: Opened) -> Result<Arc<dyn Surface>> {
        let live = matches!(opened.origin, Origin::Browser | Origin::Vm) && opened.info.mode == SurfaceMode::Pixel;
        let uri = &opened.info.uri;
        let coded = |videos: &[(SurfaceUri, Arc<VideoSurface>)]| {
            videos.iter().find(|(open, _)| open == uri).map(|(_, video)| video.clone() as Arc<dyn Surface>)
        };
        if !live {
            return Ok(opened.surface);
        }
        if let Some(video) = coded(&self.videos.locked()) {
            return Ok(video);
        }
        let encoders = self.encoders().await;
        let mut videos = self.videos.locked();
        if let Some(video) = coded(&videos) {
            return Ok(video);
        }
        let video = VideoSurface::new(opened.surface, encoders, self.enabled())?;
        videos.push((uri.clone(), video.clone()));
        Ok(video)
    }

    pub(crate) fn forget(&self, uri: &SurfaceUri) {
        self.videos.locked().retain(|(open, _)| open != uri);
    }
}
