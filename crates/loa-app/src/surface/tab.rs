//! One surface open in the panel. Pixel surfaces stream frames through the decoder chain onto a retained
//! framebuffer and take pointer, wheel and keys back in surface coordinates; document surfaces arrive once and are
//! rendered here, so scrolling and zoom never touch the surface.

use crate::kit::Tone;
use crate::kit::style::{self, ButtonKind, Surface as Look};
use crate::kit::theme::{SpaceRole as Sp, TextRole, pad_x, sp, text_size};
use crate::surface::decode::{self, Decoder, Framebuffer, encoding_name, is_video};
use crate::surface::geometry::{Placement, fit};
use crate::surface::keys::KeyInput;
use crate::surface::latency::LatencyMeter;
use crate::surface::theme;
use crate::surface::viewer::Viewer;
use futures::Stream;
use iced::widget::image::Handle;
use iced::widget::{button, canvas, column, container, image, row, scrollable, space, stack, text};
use iced::{Center, ContentFit, Element, Fill, Point, Size, Task};
use loa_contracts::surface::{Document, Encoding, Frame, Input, InputEvent, Modifiers, MouseButton, Rect, StreamInfo, Surface, SurfaceInfo, SurfaceMode, SurfaceUri};
use loa_surfaces::{docs::{Fonts, Format, Paged, RenderOpts, open_pages}, pixels::{STILL_ENCODINGS, image_size}};
use std::ops::Range;
use std::sync::Arc;
use std::time::Instant;
use tokio::sync::{broadcast, mpsc};

/// Pages past the visible ones rendered ahead; rendered pages further than `KEEP` from view are dropped.
const LOOKAHEAD: usize = 1;
const KEEP: usize = 3;
const MIN_ZOOM: f32 = 0.25;
const MAX_ZOOM: f32 = 4.0;
const ZOOM_STEP: f32 = 1.25;
/// The notice of a surface that closed; frames don't clear it.
const CLOSED: &str = "The surface closed";

#[derive(Clone, Debug)]
pub enum Message {
    Frame(Arc<Frame>),
    /// The frame stream skipped frames.
    Lagged,
    StreamEnded,
    /// The canvas has a new size.
    Panel(Size),
    /// Pointer input in panel coordinates, with the panel size it was seen at.
    Pointer { panel: Size, input: PointerInput },
    Modifiers(Modifiers),
    Key(KeyInput),
    /// A click landed outside the surface.
    Blur,
    Document(Result<Arc<Document>, String>),
    /// The document view scrolled: `top` of the viewport in content pixels.
    DocumentScrolled { top: f32, viewport: Size },
    Zoom(Option<bool>),
    /// A call to the surface failed.
    Failed(String),
    Done,
}

/// Pointer input in panel coordinates; positive scroll `dy` scrolls the content down.
#[derive(Clone, Debug, PartialEq)]
pub enum PointerInput {
    Moved(Point),
    Left,
    Button { at: Point, button: MouseButton, pressed: bool },
    Scroll { at: Point, dx: f32, dy: f32 },
}

/// The locally drawn pointer: panel point, the surface point under it (`None` over the bars), a button held.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct LocalCursor {
    pub at: Point,
    pub on_surface: Option<Point>,
    pub pressed: bool,
}

pub struct PixelMode {
    started: Instant,
    input: mpsc::UnboundedSender<InputEvent>,
    next_seq: u64,
    pub(crate) focused: bool,
    modifiers: Modifiers,
    held_keys: Vec<String>,
    buttons_held: u32,
    pub(crate) cursor: Option<LocalCursor>,
    pub(crate) panel: Size,
    meter: LatencyMeter,
    decoder: Decoder,
    /// The size the info gives, until the first frame sets the framebuffer's.
    size: (u32, u32),
    fb: Option<Framebuffer>,
    picture: Option<Handle>,
    last_seq: Option<u64>,
    last_encoding: Option<Encoding>,
    awaiting_keyframe: bool,
    asked_for_still: Option<Encoding>,
}

enum Doc {
    Loading,
    Image { handle: Handle, size: Size },
    Pages { paged: Box<dyn Paged>, sizes: Vec<Size>, rendered: Vec<Option<(f32, Handle)>> },
    Failed(String),
}

pub struct DocumentMode {
    doc: Doc,
    fonts: Fonts,
    zoom: f32,
    top: f32,
    viewport: Size,
}

enum Mode {
    Pixel(PixelMode),
    Document(DocumentMode),
}

/// One surface open in the right panel; dropping it stops its streams.
pub struct State {
    pub info: SurfaceInfo,
    surface: Arc<dyn Surface>,
    notice: Option<String>,
    mode: Mode,
    _tasks: iced::task::Handle,
}

impl State {
    /// Opens `surface`; the task streams frames (or fetches the document) and delivers input in order.
    pub fn open(surface: Arc<dyn Surface>, fonts: &Fonts) -> (Self, Task<Message>) {
        let info = surface.info();
        let mut notice = None;
        let (mode, work) = match info.mode {
            SurfaceMode::Pixel => {
                let (input, inputs) = mpsc::unbounded_channel();
                let mut work = vec![Task::stream(deliver_input(surface.clone(), inputs))];
                match surface.frames() {
                    // A late viewer gets the current picture now instead of waiting for the next change.
                    Ok(frames) => work.extend([Task::stream(frame_stream(frames)), keyframe(&surface), negotiate(&surface, decode::ACCEPTED)]),
                    Err(e) => notice = Some(e.msg),
                }
                let mode = PixelMode {
                    started: Instant::now(), input, next_seq: 1, focused: false, modifiers: Modifiers::default(), held_keys: Vec::new(), buttons_held: 0, cursor: None,
                    panel: Size::ZERO, meter: LatencyMeter::default(), decoder: Decoder::default(), size: (info.width, info.height), fb: None, picture: None, last_seq: None,
                    last_encoding: None, awaiting_keyframe: false, asked_for_still: None,
                };
                (Mode::Pixel(mode), Task::batch(work))
            }
            SurfaceMode::Document => {
                let source = surface.clone();
                let fetch = Task::future(async move { Message::Document(source.document().await.map(Arc::new).map_err(|e| e.msg)) });
                let viewport = Size::new(info.width as f32, info.height as f32);
                (Mode::Document(DocumentMode { doc: Doc::Loading, fonts: fonts.clone(), zoom: 1.0, top: 0.0, viewport }), fetch)
            }
        };
        let (task, handle) = work.abortable();
        (Self { info, surface, notice, mode, _tasks: handle.abort_on_drop() }, task)
    }

    pub fn uri(&self) -> &SurfaceUri { &self.info.uri }

    /// Handles a message; an encoding the renderer can't show is returned for a notice.
    pub fn update(&mut self, message: Message) -> (Task<Message>, Option<Encoding>) {
        match (message, &mut self.mode) {
            (Message::StreamEnded, _) => self.notice = Some(CLOSED.to_owned()),
            (Message::Failed(message), _) => self.notice = Some(message),
            (Message::Frame(frame), Mode::Pixel(pixel)) => return pixel.on_frame(&frame, &self.surface, &mut self.notice),
            (Message::Lagged, Mode::Pixel(pixel)) => {
                if pixel.last_encoding.is_some_and(is_video) {
                    pixel.awaiting_keyframe = true;
                    pixel.decoder.reset();
                }
                return (keyframe(&self.surface), None);
            }
            (Message::Panel(size), Mode::Pixel(pixel)) => {
                pixel.on_panel(size);
                if pixel.input.is_closed() { self.notice = Some(CLOSED.to_owned()); }
            }
            (Message::Pointer { panel, input }, Mode::Pixel(pixel)) => {
                pixel.on_panel(panel);
                pixel.on_pointer(input);
                if pixel.input.is_closed() { self.notice = Some(CLOSED.to_owned()); }
            }
            (Message::Modifiers(modifiers), Mode::Pixel(pixel)) => pixel.modifiers = modifiers,
            (Message::Key(key), Mode::Pixel(pixel)) => {
                if pixel.focused
                    && let Some(input) = key.to_input(&mut pixel.held_keys)
                {
                    pixel.send(input, key.pressed);
                    if pixel.input.is_closed() { self.notice = Some(CLOSED.to_owned()); }
                }
            }
            (Message::Blur, Mode::Pixel(pixel)) => pixel.focused = false,
            (message, Mode::Document(doc)) => {
                match message {
                    Message::Document(document) => match document.and_then(|document| Doc::open(&document)) {
                        Ok(opened) => doc.doc = opened,
                        Err(e) => {
                            self.notice = Some(e.clone());
                            doc.doc = Doc::Failed(e);
                        }
                    },
                    Message::DocumentScrolled { top, viewport } => (doc.top, doc.viewport) = (top, viewport),
                    Message::Zoom(Some(true)) => doc.zoom = (doc.zoom * ZOOM_STEP).min(MAX_ZOOM),
                    Message::Zoom(Some(false)) => doc.zoom = (doc.zoom / ZOOM_STEP).max(MIN_ZOOM),
                    Message::Zoom(None) => doc.zoom = 1.0,
                    _ => return (Task::none(), None),
                }
                if let Err(e) = doc.refresh() {
                    self.notice = Some(e);
                }
            }
            _ => {}
        }
        (Task::none(), None)
    }

    pub fn view(&self) -> Element<'_, Message> {
        // Long names are clipped to one line so the chips keep their width.
        let name = container(theme::body(&self.info.name).wrapping(text::Wrapping::None)).width(Fill).clip(true);
        let header = row![name].push(self.notice.as_deref().map(|notice| Element::from(theme::warning(notice))));
        let (chips, body): (Vec<Element<'_, Message>>, Element<'_, Message>) = match &self.mode {
            Mode::Pixel(pixel) => {
                let reading = pixel.meter.reading();
                let tone = if reading.is_some_and(|r| r.warning) { Tone::Warn } else { Tone::Faint };
                let latency = match reading {
                    Some(r) => format!("Latency {} ms, p95 {} ms", r.median_us.div_ceil(1000), r.p95_us.div_ceil(1000)),
                    None => "Latency -- ms".to_owned(),
                };
                let stream = self.stream().map(|s| theme::chip(stream_label(&s), Tone::Faint));
                (stream.into_iter().chain([theme::chip(latency, tone)]).collect(), pixel.view())
            }
            Mode::Document(doc) => {
                let zoom = |label: String, message| button(text(label).size(text_size(TextRole::Label))).on_press(message).padding(pad_x(Sp::S)).style(style::button(ButtonKind::Row { selected: false }));
                let reset = zoom(format!("{:.0}%", doc.zoom * 100.0), Message::Zoom(None));
                (vec![row![zoom("−".into(), Message::Zoom(Some(false))), reset, zoom("+".into(), Message::Zoom(Some(true)))].align_y(Center).into()], doc.view())
            }
        };
        column![header.extend(chips).spacing(sp(Sp::S)).padding([sp(Sp::Xs), sp(Sp::M)]).align_y(Center), body].into()
    }

    /// What the surface streams: what it says, or else the encoding of the last frame shown.
    pub fn stream(&self) -> Option<StreamInfo> {
        let last = match &self.mode {
            Mode::Pixel(pixel) => pixel.last_encoding,
            Mode::Document(_) => None,
        };
        self.surface.stream().or_else(|| Some(StreamInfo { encoding: last?, encoder: String::new(), hardware: false }))
    }

    #[cfg(test)]
    pub fn document(&self) -> Option<&DocumentMode> {
        match &self.mode {
            Mode::Document(doc) => Some(doc),
            Mode::Pixel(_) => None,
        }
    }
}

impl PixelMode {
    /// Where the surface sits in the panel, as last measured.
    pub fn placement(&self) -> Option<Placement> {
        let (width, height) = self.fb.as_ref().map_or(self.size, |fb| (fb.width, fb.height));
        fit(width, height, self.panel)
    }

    /// Stamps and queues one input; `measured` inputs feed the latency meter.
    fn send(&mut self, input: Input, measured: bool) {
        let (seq, sent_us) = (self.next_seq, u64::try_from(self.started.elapsed().as_micros()).unwrap_or(u64::MAX));
        self.next_seq += 1;
        if measured {
            self.meter.input_sent(seq, sent_us);
        }
        let _ = self.input.send(InputEvent { seq, sent_us, input });
    }

    fn on_panel(&mut self, size: Size) {
        if size == self.panel {
            return;
        }
        self.panel = size;
        let (width, height) = (size.width.round() as u32, size.height.round() as u32);
        if width > 0 && height > 0 {
            self.send(Input::Resize { width, height }, false);
        }
    }

    fn on_pointer(&mut self, input: PointerInput) {
        let placement = self.placement();
        match input {
            PointerInput::Moved(at) => {
                let dragging = self.buttons_held > 0;
                let on_surface = placement.and_then(|p| if dragging { Some(p.to_surface_clamped(at)) } else { p.to_surface(at) });
                self.cursor = Some(LocalCursor { at, on_surface, pressed: dragging });
                if let Some(p) = on_surface {
                    self.send(Input::MouseMove { x: p.x, y: p.y }, false);
                }
            }
            PointerInput::Left if self.buttons_held == 0 => self.cursor = None,
            PointerInput::Left => {}
            PointerInput::Button { at, button, pressed } => {
                self.focused |= pressed;
                // A press must land on the picture; a release pins to its edge.
                let Some(target) = placement.and_then(|p| if pressed { p.to_surface(at) } else { Some(p.to_surface_clamped(at)) }) else { return };
                if pressed {
                    self.buttons_held += 1;
                } else if self.buttons_held == 0 {
                    return;
                } else {
                    self.buttons_held -= 1;
                }
                self.cursor = Some(LocalCursor { at, on_surface: Some(target), pressed: self.buttons_held > 0 });
                self.send(Input::MouseButton { x: target.x, y: target.y, button, pressed, modifiers: self.modifiers }, pressed);
            }
            PointerInput::Scroll { at, dx, dy } => {
                let Some((p, target)) = placement.and_then(|p| Some((p, p.to_surface(at)?))) else { return };
                let (dx, dy) = (p.to_surface_len(dx), p.to_surface_len(dy));
                self.send(Input::Scroll { x: target.x, y: target.y, dx, dy, modifiers: self.modifiers }, true);
            }
        }
    }

    fn on_frame(&mut self, frame: &Frame, surface: &Arc<dyn Surface>, notice: &mut Option<String>) -> (Task<Message>, Option<Encoding>) {
        if self.last_seq.is_some_and(|last| frame.seq <= last) {
            return (Task::none(), None);
        }
        let video = is_video(frame.encoding);
        if !decode::ACCEPTED.contains(&frame.encoding) {
            *notice = Some(format!("{} video can't be shown here, asked for PNG, JPEG or RGBA", encoding_name(frame.encoding)));
            if self.asked_for_still.replace(frame.encoding) == Some(frame.encoding) {
                return (Task::none(), None);
            }
            // Ask the surface for stills itself; the app hears about it too.
            return (negotiate(surface, &STILL_ENCODINGS), Some(frame.encoding));
        }
        if video && self.awaiting_keyframe && !frame.keyframe {
            return (Task::none(), None);
        }
        let mut task = Task::none();
        if self.fb.as_ref().is_none_or(|fb| (fb.width, fb.height) != (frame.width, frame.height)) {
            let Some(fb) = Framebuffer::new(frame.width, frame.height) else {
                *notice = Some(format!("a {}x{} frame is too large", frame.width, frame.height));
                return (Task::none(), None);
            };
            self.fb = Some(fb);
            if frame.region != (Rect { x: 0, y: 0, width: frame.width, height: frame.height }) && !frame.keyframe {
                task = keyframe(surface);
            }
        }
        let Some(fb) = self.fb.as_mut() else { return (task, None) };
        // Hand the pixels back from the renderer before writing.
        self.picture = None;
        match self.decoder.apply(frame, fb) {
            Ok(shown) => {
                (self.last_seq, self.last_encoding, self.awaiting_keyframe) = (Some(frame.seq), Some(frame.encoding), false);
                if shown {
                    self.meter.frame_shown(frame.input_seq, u64::try_from(self.started.elapsed().as_micros()).unwrap_or(u64::MAX));
                    if notice.as_deref().is_some_and(|notice| notice != CLOSED) {
                        *notice = None;
                    }
                }
            }
            Err(e) => {
                *notice = Some(e.msg);
                if video {
                    self.decoder.reset();
                    self.awaiting_keyframe = true;
                    task = keyframe(surface);
                }
            }
        }
        if self.last_seq.is_some() {
            self.picture = Some(fb.handle());
        }
        (task, None)
    }

    fn view(&self) -> Element<'_, Message> {
        let picture: Element<'_, Message> = match &self.picture {
            Some(handle) => image::Image::new(handle.clone()).width(Fill).height(Fill).content_fit(ContentFit::Contain).expand(true).into(),
            None => space().width(Fill).height(Fill).into(),
        };
        // Iced draws images after canvas paths in the same layer, obscuring the cursor.
        stack![picture, canvas(Viewer(self)).width(Fill).height(Fill)].clip(true).into()
    }
}

/// What the header says a pixel surface streams: codec and encoder for video, the encoding alone otherwise.
pub fn stream_label(stream: &StreamInfo) -> String {
    let encoding = encoding_name(stream.encoding);
    if !is_video(stream.encoding) || stream.encoder.is_empty() {
        return encoding.to_owned();
    }
    format!("{encoding} · {} · {}", stream.encoder, if stream.hardware { "hardware" } else { "software" })
}

impl DocumentMode {
    /// Pages in the loaded document, 1 for an image; `None` while loading or when it couldn't be opened.
    #[cfg(test)]
    pub fn page_count(&self) -> Option<usize> {
        match &self.doc {
            Doc::Image { .. } => Some(1),
            Doc::Pages { sizes, .. } => Some(sizes.len()),
            Doc::Loading | Doc::Failed(_) => None,
        }
    }

    #[cfg(test)]
    pub fn zoom(&self) -> f32 { self.zoom }

    /// Renders the pages in view at the zoom (plus a page ahead each way) and drops pages far from view.
    fn refresh(&mut self) -> Result<(), String> {
        let Doc::Pages { paged, sizes, rendered } = &mut self.doc else { return Ok(()) };
        let visible = visible_pages(sizes.iter().map(|s| s.height * self.zoom), sp(Sp::S), self.top, self.top + self.viewport.height);
        let wanted = visible.start.saturating_sub(LOOKAHEAD)..(visible.end + LOOKAHEAD).min(sizes.len());
        let kept = visible.start.saturating_sub(KEEP)..visible.end + KEEP;
        rendered.iter_mut().enumerate().filter(|(i, _)| !kept.contains(i)).for_each(|(_, slot)| *slot = None);
        let opts = RenderOpts { palette: theme::document_palette(), ..RenderOpts::default() };
        for i in wanted {
            if rendered[i].as_ref().is_none_or(|(z, _)| *z != self.zoom) {
                let page = paged.render(i, self.zoom, &self.fonts, &opts).map_err(|e| e.msg)?;
                rendered[i] = Some((self.zoom, Handle::from_rgba(page.width, page.height, page.data)));
            }
        }
        Ok(())
    }

    fn view(&self) -> Element<'_, Message> {
        let zoomed = |size: &Size| (size.width * self.zoom, size.height * self.zoom);
        let content: Element<'_, Message> = match &self.doc {
            Doc::Loading => return container(theme::hint("Loading")).center(Fill).into(),
            Doc::Failed(e) => return container(theme::warning(e.as_str())).center(Fill).into(),
            Doc::Image { handle, size } => {
                let (w, h) = zoomed(size);
                image(handle.clone()).width(w).height(h).into()
            }
            Doc::Pages { sizes, rendered, .. } => column(sizes.iter().zip(rendered).map(|(size, page)| {
                let (w, h) = zoomed(size);
                match page {
                    Some((_, handle)) => image(handle.clone()).width(w).height(h).into(),
                    None => container(space()).width(w).height(h).style(style::container(Look::Well)).into(),
                }
            }))
            .spacing(sp(Sp::S))
            .into(),
        };
        let both = scrollable::Direction::Both { vertical: scrollable::Scrollbar::default(), horizontal: scrollable::Scrollbar::default() };
        scrollable(content)
            .direction(both)
            .style(style::scrollbar(false))
            .on_scroll(|v| Message::DocumentScrolled { top: v.absolute_offset().y, viewport: v.bounds().size() })
            .width(Fill)
            .height(Fill)
            .into()
    }
}

impl Doc {
    fn open(document: &Document) -> Result<Self, String> {
        if document.mime.starts_with("image/") {
            let (w, h) = image_size(&document.data).map_err(|e| e.msg)?;
            return Ok(Self::Image { handle: Handle::from_bytes(document.data.clone()), size: Size::new(w as f32, h as f32) });
        }
        let format = Format::from_mime(&document.mime).or_else(|| Format::sniff(&document.data))
            .ok_or_else(|| format!("no viewer for {}", document.mime))?;
        let paged = open_pages(format, &document.data).map_err(|e| e.msg)?;
        let sizes = (0..paged.page_count()).map(|i| paged.page_size(i).map(|s| Size::new(s.width, s.height)))
            .collect::<Result<Vec<_>, _>>().map_err(|e| e.msg)?;
        Ok(Self::Pages { paged, rendered: vec![None; sizes.len()], sizes })
    }
}

/// Pages whose vertical extent meets `top..bottom`, stacked with `gap` between them.
fn visible_pages(heights: impl IntoIterator<Item = f32>, gap: f32, top: f32, bottom: f32) -> Range<usize> {
    let (mut y, mut first, mut end) = (0.0, None, 0);
    for (i, h) in heights.into_iter().enumerate() {
        if y >= bottom {
            break;
        }
        if y + h > top {
            first.get_or_insert(i);
            end = i + 1;
        }
        y += h + gap;
    }
    first.map_or(0..0, |first| first..end)
}

/// A surface call as a task reporting whether it went through.
fn call<T>(f: impl Future<Output = loa_util::error::Result<T>> + Send + 'static) -> Task<Message> {
    Task::future(async move { f.await.map_or_else(|e| Message::Failed(e.msg), |_| Message::Done) })
}

/// Tells the surface what this renderer decodes; it may switch encodings.
fn negotiate(surface: &Arc<dyn Surface>, accepted: &'static [Encoding]) -> Task<Message> {
    let surface = surface.clone();
    call(async move { surface.negotiate(accepted).await })
}

fn keyframe(surface: &Arc<dyn Surface>) -> Task<Message> {
    let surface = surface.clone();
    call(async move { surface.request_keyframe().await })
}

/// Frames from the broadcast receiver as messages, ending when it closes.
fn frame_stream(frames: broadcast::Receiver<Arc<Frame>>) -> impl Stream<Item = Message> {
    futures::stream::unfold(Some(frames), |frames| async move {
        let mut frames = frames?;
        match frames.recv().await {
            Ok(frame) => Some((Message::Frame(frame), Some(frames))),
            Err(broadcast::error::RecvError::Lagged(_)) => Some((Message::Lagged, Some(frames))),
            Err(broadcast::error::RecvError::Closed) => Some((Message::StreamEnded, None)),
        }
    })
}

/// Sends queued inputs to the surface one at a time, in order; yields a message only when a send fails.
fn deliver_input(surface: Arc<dyn Surface>, inputs: mpsc::UnboundedReceiver<InputEvent>) -> impl Stream<Item = Message> {
    futures::stream::unfold((surface, inputs), |(surface, mut inputs)| async move {
        loop {
            let event = inputs.recv().await?;
            if let Err(e) = surface.input(event).await {
                return Some((Message::Failed(e.msg), (surface, inputs)));
            }
        }
    })
}

#[cfg(test)]
#[test]
fn visible_pages_respect_gaps() {
    for (top, bottom, want) in [(0.0, 50.0, 0..1), (100.0, 108.0, 0..0), (150.0, 220.0, 1..3), (0.0, 10_000.0, 0..5)] {
        assert_eq!(visible_pages([100.0; 5], 8.0, top, bottom), want, "{top}..{bottom}");
    }
}
