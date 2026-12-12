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
use tokio::sync::watch;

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
    feed: Mutex<Weak<FrameFeed>>,
    sessions: watch::Sender<Mutex<Option<Session>>>,
}

struct Session {
    feed: Arc<FrameFeed>,
    source: broadcast::Receiver<Arc<Frame>>,
}

impl VideoSurface {
    pub fn new(inner: Arc<dyn Surface>, live: Arc<LiveVideo>, enabled: bool) -> Result<Arc<Self>> {
        // Preserve early rejection of surfaces that cannot stream, without keeping
        // a source subscription alive for the lifetime of the hub's cache.
        drop(inner.frames()?);
        let shared = Arc::new(Shared {
            live,
            source: Arc::downgrade(&inner),
            runtime: tokio::runtime::Handle::current(),
            wanted: Mutex::new(None),
            stream: Mutex::new(None),
            keyframe: AtomicBool::new(true),
            enabled: AtomicBool::new(enabled),
            accepted: Mutex::new(Vec::new()),
        });
        let (sessions, mut incoming) = watch::channel(Mutex::new(None::<Session>));
        let state = shared.clone();
        std::thread::Builder::new().name("surface-video".into()).spawn(move || {
            state.runtime.block_on(async {
                loop {
                    // Only the latest session matters if viewers churn during an encode.
                    let next = incoming.borrow_and_update().locked().take();
                    let Some(Session { feed, source }) = next else {
                        if incoming.changed().await.is_err() {
                            return;
                        }
                        continue;
                    };
                    let worker = Worker {
                        shared: state.clone(),
                        feed: feed.clone(),
                        decoder: FrameDecoder::new(),
                        canvas: RgbaImage::default(),
                        encoder: None,
                        synced: false,
                    };
                    tokio::select! {
                        biased;
                        changed = incoming.changed() => if changed.is_err() { return },
                        _ = feed.no_viewers() => continue,
                        _ = worker.run(source) => return,
                    };
                }
            });
        }).context("starting the video encoder thread")?;
        Ok(Arc::new(Self { inner, shared, feed: Mutex::default(), sessions }))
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

#[async_trait]
impl Surface for VideoSurface {
    fn info(&self) -> SurfaceInfo {
        self.inner.info()
    }

    fn frames(&self) -> Result<broadcast::Receiver<Arc<Frame>>> {
        let mut current = self.feed.locked();
        // Subscribe before counting: the last other viewer can leave concurrently.
        // A new viewing session gets a separate feed so an old encode cannot
        // deliver stale pixels to the returning viewer.
        let existing = current.upgrade().and_then(|feed| {
            let receiver = feed.subscribe();
            (feed.viewers() > 1).then_some(receiver)
        });
        let frames = match existing {
            Some(receiver) => {
                // A fresh encoder already starts with a pending keyframe.
                self.shared.keyframe.store(true, Ordering::Release);
                receiver
            }
            None => {
                let feed = Arc::new(FrameFeed::new(8));
                let receiver = feed.subscribe();
                let source = self.inner.frames()?;
                *current = Arc::downgrade(&feed);
                self.sessions.send(Mutex::new(Some(Session { feed, source }))).map_err(|_| video_error("video worker stopped"))?;
                receiver
            }
        };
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
    synced: bool,
}

impl Worker {
    async fn run(mut self, mut source: broadcast::Receiver<Arc<Frame>>) {
        let mut batch = Vec::new();
        loop {
            let first = match source.recv().await {
                Ok(frame) => frame,
                Err(RecvError::Lagged(_)) => {
                    self.resync();
                    continue;
                }
                Err(RecvError::Closed) => return,
            };
            batch.push(first);
            loop {
                match source.try_recv() {
                    Ok(frame) => batch.push(frame),
                    Err(TryRecvError::Lagged(_)) => {
                        batch.clear();
                        self.resync();
                    }
                    Err(TryRecvError::Empty | TryRecvError::Closed) => break,
                }
            }
            self.handle(&batch);
            batch.clear();
        }
    }

    fn resync(&mut self) {
        self.synced = false;
        self.shared.keyframe.store(true, Ordering::Release);
        self.shared.source_keyframe();
    }

    fn handle(&mut self, batch: &[Arc<Frame>]) {
        let Some(last) = batch.last() else { return };
        if self.feed.viewers() == 0 {
            self.encoder = None;
            return;
        }
        let even = last.width.is_multiple_of(2) && last.height.is_multiple_of(2) && last.width > 0;
        let wanted = self.shared.wanted.locked().clone().filter(|_| even);
        // A VM may send dirty rectangles before the requested snapshot. Neither
        // a new viewer nor a newly enabled encoder has a canvas to patch yet.
        let batch = if !self.synced || self.encoder.is_some() != wanted.is_some() {
            let Some(start) = batch.iter().position(|frame| frame.keyframe) else { return };
            self.synced = true;
            &batch[start..]
        } else {
            batch
        };
        let Some(wanted) = wanted else {
            self.encoder = None;
            for frame in batch {
                self.pass_on(frame);
            }
            return;
        };
        for frame in batch {
            if let Err(error) = self.decoder.apply(frame, &mut self.canvas) {
                tracing::debug!(%error, "source frame");
                self.resync();
                return;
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
