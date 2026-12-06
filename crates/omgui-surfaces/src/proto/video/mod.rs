pub mod decode;
pub mod encode;
pub mod ffmpeg;

use crate::feed::FrameFeed;
use crate::pixels::RgbaImage;
use async_trait::async_trait;
use bytes::Bytes;
use decode::FrameDecoder;
use encode::{Codec, EncoderInfo, LiveEncoder, ProbeResult, SoftwareH264, VideoEncoder, software_info};
use ffmpeg::FfmpegConfig;
use omgui_contracts_base::surface::{Document, Encoding, Frame, InputEvent, StreamInfo, Surface, SurfaceInfo};
use omgui_util::LockExt;
use omgui_util::error::{Context, Errc, Error, Result};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use tokio::sync::broadcast::{self, error::RecvError, error::TryRecvError};

pub(crate) fn video_error(message: impl Into<String>) -> Error {
    Error::new(Errc::Io, message)
}

#[derive(Clone, Debug)]
pub struct LiveVideo {
    ffmpeg: Option<FfmpegConfig>,
    probed: Vec<ProbeResult>,
}

impl LiveVideo {
    pub fn probe(ffmpeg: Option<FfmpegConfig>) -> Self {
        Self { probed: encode::probe(ffmpeg.as_ref()), ffmpeg }
    }

    pub fn encoders(&self) -> &[ProbeResult] {
        &self.probed
    }

    pub fn choose(&self, accepted: &[Encoding]) -> Option<EncoderInfo> {
        let hardware = |codec| {
            let found = self.probed.iter().find(|p| p.works() && p.info.accel.is_hardware() && p.info.codec == codec);
            found.map(|p| p.info.clone())
        };
        let mut codecs = accepted.iter().filter_map(|&e| [Codec::H264, Codec::Hevc].into_iter().find(|c| c.encoding() == e));
        codecs.find_map(hardware).or_else(|| accepted.contains(&Encoding::H264).then(software_info))
    }

    fn open(&self, info: &EncoderInfo, size: (u32, u32)) -> Result<LiveEncoder> {
        let encoder: Box<dyn VideoEncoder> = match (info.name.strip_prefix(ffmpeg::NAME_PREFIX), &self.ffmpeg) {
            (Some(name), Some(config)) => Box::new(ffmpeg::FfmpegEncoder::spawn(config, name, size)?),
            (Some(name), None) => return Err(video_error(format!("{name} needs an ffmpeg binary"))),
            (None, _) => Box::new(SoftwareH264::new(size.0, size.1)?),
        };
        Ok(LiveEncoder::new(size, info.codec, encoder))
    }
}

pub fn stream_info(info: &EncoderInfo) -> StreamInfo {
    StreamInfo {
        encoding: info.codec.encoding(),
        encoder: info.name.trim_start_matches(ffmpeg::NAME_PREFIX).to_owned(),
        hardware: info.accel.is_hardware(),
    }
}

pub const SOURCE: &str = "source";

fn source_stream(encoding: Encoding) -> StreamInfo {
    StreamInfo { encoding, encoder: SOURCE.to_owned(), hardware: false }
}

struct Shared {
    live: Arc<LiveVideo>,
    source: Weak<dyn Surface>,
    runtime: tokio::runtime::Handle,
    wanted: Mutex<Option<EncoderInfo>>,
    stream: Mutex<Option<StreamInfo>>,
    keyframe: AtomicBool,
    enabled: AtomicBool,
    accepted: Mutex<Vec<Encoding>>,
    stop: AtomicBool,
}

impl Shared {
    fn source_keyframe(&self) {
        if let Some(source) = self.source.upgrade() {
            self.runtime.spawn(async move {
                if let Err(error) = source.request_keyframe().await {
                    tracing::debug!(%error, "asking the source surface for a keyframe");
                }
            });
        }
    }
}

pub struct VideoSurface {
    inner: Arc<dyn Surface>,
    shared: Arc<Shared>,
    feed: Arc<FrameFeed>,
}

impl VideoSurface {
    pub fn new(inner: Arc<dyn Surface>, live: Arc<LiveVideo>, enabled: bool) -> Result<Arc<Self>> {
        let source = inner.frames()?;
        let shared = Arc::new(Shared {
            live,
            source: Arc::downgrade(&inner),
            runtime: tokio::runtime::Handle::current(),
            wanted: Mutex::new(None),
            stream: Mutex::new(None),
            keyframe: AtomicBool::new(true),
            enabled: AtomicBool::new(enabled),
            accepted: Mutex::new(Vec::new()),
            stop: AtomicBool::new(false),
        });
        let feed = Arc::new(FrameFeed::new(8));
        let worker = Worker {
            shared: shared.clone(),
            feed: feed.clone(),
            decoder: FrameDecoder::new(),
            canvas: RgbaImage::default(),
            encoder: None,
        };
        std::thread::Builder::new().name("surface-video".into()).spawn(move || worker.run(source)).context("starting the video encoder thread")?;
        Ok(Arc::new(Self { inner, shared, feed }))
    }

    pub async fn set_video(&self, enabled: bool) -> Result<Option<StreamInfo>> {
        self.shared.enabled.store(enabled, Ordering::Release);
        let accepted = self.shared.accepted.locked().clone();
        if accepted.is_empty() {
            return Ok(self.stream());
        }
        self.negotiate(&accepted).await
    }
}

impl Drop for VideoSurface {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
    }
}

#[async_trait]
impl Surface for VideoSurface {
    fn info(&self) -> SurfaceInfo {
        self.inner.info()
    }

    fn frames(&self) -> Result<broadcast::Receiver<Arc<Frame>>> {
        let frames = self.feed.subscribe();
        self.shared.keyframe.store(true, Ordering::Release);
        self.shared.source_keyframe();
        Ok(frames)
    }

    async fn request_keyframe(&self) -> Result<()> {
        self.shared.keyframe.store(true, Ordering::Release);
        self.inner.request_keyframe().await
    }

    async fn input(&self, event: InputEvent) -> Result<()> {
        self.inner.input(event).await
    }

    async fn document(&self) -> Result<Document> {
        self.inner.document().await
    }

    async fn screenshot(&self) -> Result<Bytes> {
        self.inner.screenshot().await
    }

    async fn negotiate(&self, accepted: &[Encoding]) -> Result<Option<StreamInfo>> {
        *self.shared.accepted.locked() = accepted.to_vec();
        let chosen = self.shared.enabled.load(Ordering::Acquire).then(|| self.shared.live.choose(accepted)).flatten();
        let stream = match &chosen {
            Some(info) => stream_info(info),
            None => {
                let passed_on = || self.shared.stream.locked().as_ref().filter(|s| s.encoder == SOURCE).map(|s| s.encoding);
                source_stream(self.inner.stream().map(|s| s.encoding).or_else(passed_on).unwrap_or(Encoding::Rgba))
            }
        };
        *self.shared.wanted.locked() = chosen;
        *self.shared.stream.locked() = Some(stream.clone());
        self.request_keyframe().await?;
        Ok(Some(stream))
    }

    fn stream(&self) -> Option<StreamInfo> {
        self.shared.stream.locked().clone()
    }
}

struct Worker {
    shared: Arc<Shared>,
    feed: Arc<FrameFeed>,
    decoder: FrameDecoder,
    canvas: RgbaImage,
    encoder: Option<(EncoderInfo, LiveEncoder)>,
}

impl Worker {
    fn run(mut self, mut source: broadcast::Receiver<Arc<Frame>>) {
        loop {
            let first = match source.blocking_recv() {
                Ok(frame) => frame,
                Err(RecvError::Lagged(_)) => {
                    self.shared.source_keyframe();
                    continue;
                }
                Err(RecvError::Closed) => return,
            };
            if self.shared.stop.load(Ordering::Acquire) {
                return;
            }
            let mut batch = vec![first];
            loop {
                match source.try_recv() {
                    Ok(frame) => batch.push(frame),
                    Err(TryRecvError::Lagged(_)) => self.shared.source_keyframe(),
                    Err(TryRecvError::Empty | TryRecvError::Closed) => break,
                }
            }
            self.handle(&batch);
        }
    }

    fn handle(&mut self, batch: &[Arc<Frame>]) {
        let Some(last) = batch.last() else { return };
        if self.feed.viewers() == 0 {
            self.encoder = None;
            return;
        }
        let even = last.width.is_multiple_of(2) && last.height.is_multiple_of(2) && last.width > 0;
        let Some(wanted) = self.shared.wanted.locked().clone().filter(|_| even) else {
            self.encoder = None;
            for frame in batch {
                self.pass_on(frame);
            }
            return;
        };
        for frame in batch {
            if let Err(error) = self.decoder.apply(frame, &mut self.canvas) {
                tracing::debug!(%error, "source frame");
                self.shared.source_keyframe();
            }
        }
        self.encode(wanted, last);
    }

    fn pass_on(&mut self, frame: &Frame) {
        *self.shared.stream.locked() = Some(source_stream(frame.encoding));
        self.feed.publish(frame.clone());
    }

    fn encode(&mut self, wanted: EncoderInfo, last: &Frame) {
        let size = (self.canvas.width, self.canvas.height);
        if !self.encoder.as_ref().is_some_and(|(info, encoder)| *info == wanted && encoder.size() == size) {
            match self.shared.live.open(&wanted, size) {
                Ok(encoder) => {
                    *self.shared.stream.locked() = Some(stream_info(&wanted));
                    self.encoder = Some((wanted, encoder));
                }
                Err(error) => return self.fall_back(&wanted, &error.to_string(), last),
            }
        }
        let Some((info, encoder)) = self.encoder.as_mut() else { return };
        if self.shared.keyframe.swap(false, Ordering::AcqRel) {
            encoder.request_keyframe();
        }
        match encoder.encode(&self.canvas.data, last.input_seq, last.captured_us) {
            Ok(Some(frame)) => self.feed.publish(frame),
            Ok(None) => {}
            Err(error) => {
                let info = info.clone();
                self.encoder = None;
                self.fall_back(&info, &error.to_string(), last);
            }
        }
    }

    fn fall_back(&mut self, failed: &EncoderInfo, error: &str, last: &Frame) {
        tracing::warn!(encoder = %failed.name, %error, "live video encoder failed");
        let next = (failed.accel.is_hardware() && failed.codec == Codec::H264).then(software_info);
        *self.shared.wanted.locked() = next.clone();
        self.shared.keyframe.store(true, Ordering::Release);
        match next {
            Some(next) => self.encode(next, last),
            None => {
                self.shared.source_keyframe();
                self.pass_on(last);
            }
        }
    }
}
