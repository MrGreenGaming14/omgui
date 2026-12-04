use super::pixel::{ACCEPTED, Framebuffer, KeyInput, LatencyMeter, Placement, Viewer, encoding_name, fit};
use super::code::{self, Code, Origin};
use super::{body, document_palette, hint, warning};
use crate::kit::widgets::{badge, plain};
use crate::kit::Tone;
use crate::kit::style::{self, ButtonKind, Surface as Look};
use crate::kit::theme::{SpaceRole as Sp, TextRole, pad_x, sp};
use futures::Stream;
use iced::widget::image::Handle;
use iced::widget::{button, canvas, column, container, image, row, scrollable, space, stack, text};
use iced::{Center, ContentFit, Element, Fill, Point, Size, Task};
use omgui_contracts::surface::{Document, Encoding, Frame, Input, InputEvent, Modifiers, MouseButton, Rect, StreamInfo, Surface, SurfaceInfo, SurfaceMode, SurfaceUri};
use omgui_surfaces::{docs::{Fonts, Format, Paged, RenderOpts, open_pages, source}, pixels::{Decoder, STILL_ENCODINGS, image_size}};
use std::ops::Range;
use std::sync::Arc;
use std::time::Instant;
use tokio::sync::{broadcast, mpsc};

const LOOKAHEAD: usize = 1;
const KEEP: usize = 3;
const ZOOM: (f32, f32, f32) = (0.25, 4.0, 1.25);
const CLOSED: &str = "The surface closed";

#[derive(Clone, Debug)]
pub enum Message {
    Frame(Arc<Frame>),
    Lagged,
    StreamEnded,
    Panel(Size),
    Pointer { panel: Size, input: PointerInput },
    Modifiers(Modifiers),
    Key(KeyInput),
    Blur,
    Document(Result<Arc<Document>, String>),
    /// The file behind a document changed: fetch it again, keeping the old pages up until it arrives.
    Reload,
    DocumentScrolled { top: f32, viewport: Size },
    Zoom(Option<bool>),
    Failed(String),
    Done,
    /// Switches between the rendered view and the Code view.
    ToggleCode,
    Code(code::Message),
}

#[derive(Clone, Debug, PartialEq)]
pub enum PointerInput {
    Moved(Point),
    Left,
    Button { at: Point, button: MouseButton, pressed: bool },
    Scroll { at: Point, dx: f32, dy: f32 },
}

#[derive(Copy, Clone, Debug, PartialEq)]
pub struct LocalCursor { pub at: Point, pub on_surface: Option<Point>, pub pressed: bool }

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

pub struct DocumentMode { doc: Doc, fonts: Fonts, zoom: f32, top: f32, viewport: Size, scroll: iced::widget::Id }
enum Mode { Pixel(PixelMode), Document(DocumentMode) }
pub struct State {
    pub info: SurfaceInfo,
    surface: Arc<dyn Surface>,
    notice: Option<String>,
    mode: Mode,
    /// The source behind the pixels, when there is one; its presence shows the Rendered / Code toggle.
    code: Option<Code>,
    showing_code: bool,
    _tasks: iced::task::Handle,
}

impl State {
    pub fn open(surface: Arc<dyn Surface>, fonts: &Fonts) -> (Self, Task<Message>) {
        let info = surface.info();
        let mut notice = None;
        let (mode, work) = match info.mode {
            SurfaceMode::Pixel => {
                let (input, inputs) = mpsc::unbounded_channel();
                let mut work = vec![Task::stream(deliver_input(surface.clone(), inputs))];
                match surface.frames() {
                    Ok(frames) => work.extend([Task::stream(frame_stream(frames)), keyframe(&surface), negotiate(&surface, ACCEPTED)]),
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
                let viewport = Size::new(info.width as f32, info.height as f32);
                (Mode::Document(DocumentMode { doc: Doc::Loading, fonts: fonts.clone(), zoom: 1.0, top: 0.0, viewport, scroll: iced::widget::Id::unique() }), fetch(&surface))
            }
        };
        let (task, handle) = work.abortable();
        (Self { info, surface, notice, mode, code: None, showing_code: false, _tasks: handle.abort_on_drop() }, task)
    }

    pub fn uri(&self) -> &SurfaceUri { &self.info.uri }

    /// Gives the tab a source to show in its Code view.
    pub fn set_source(&mut self, origin: Origin) { self.code = Some(Code::new(origin)) }

    pub fn code(&self) -> Option<&Code> { self.code.as_ref() }

    #[cfg(test)]
    pub fn showing_code(&self) -> bool { self.showing_code }

    #[cfg(test)]
    /// The first page in view, for documents.
    pub fn page(&self) -> usize { if let Mode::Document(doc) = &self.mode { doc.page() } else { 0 } }

    pub fn update(&mut self, message: Message) -> (Task<Message>, Option<Encoding>) {
        match message {
            Message::ToggleCode => return (self.toggle_code(), None),
            Message::Code(message) => return (self.code.as_mut().map_or_else(Task::none, |code| code.update(message).map(Message::Code)), None),
            _ => {}
        }
        let mut sent = false;
        match (message, &mut self.mode) {
            (Message::StreamEnded, _) => self.notice = Some(CLOSED.to_owned()),
            (Message::Failed(message), _) => self.notice = Some(message),
            (Message::Frame(frame), Mode::Pixel(pixel)) => return pixel.on_frame(&frame, &self.surface, &mut self.notice),
            (Message::Lagged, Mode::Pixel(pixel)) => {
                if pixel.last_encoding.is_some_and(Encoding::is_video) {
                    pixel.awaiting_keyframe = true;
                    pixel.decoder.reset();
                }
                return (keyframe(&self.surface), None);
            }
            (Message::Panel(size), Mode::Pixel(pixel)) => {
                pixel.on_panel(size);
                sent = true;
            }
            (Message::Pointer { panel, input }, Mode::Pixel(pixel)) => {
                pixel.on_panel(panel);
                pixel.on_pointer(input);
                sent = true;
            }
            (Message::Modifiers(modifiers), Mode::Pixel(pixel)) => pixel.modifiers = modifiers,
            (Message::Key(key), Mode::Pixel(pixel)) => {
                if pixel.focused && let Some(input) = key.to_input(&mut pixel.held_keys) {
                    pixel.send(input, key.pressed);
                    sent = true;
                }
            }
            (Message::Blur, Mode::Pixel(pixel)) => pixel.focused = false,
            (Message::Reload, Mode::Document(_)) => return (fetch(&self.surface), None),
            (message, Mode::Document(doc)) => {
                match message {
                    Message::Document(document) => match document.and_then(|document| Doc::open(&document).map(|opened| (opened, document))) {
                        Ok((opened, document)) => {
                            if let Some(format) = opened.1.filter(|format| source::has_source(*format)) { self.code = Some(Code::new(Origin::Document(format, document))) }
                            (self.notice, doc.doc) = (None, opened.0);
                        }
                        Err(e) => (self.notice, doc.doc) = (Some(e.clone()), Doc::Failed(e)),
                    },
                    Message::DocumentScrolled { top, viewport } => (doc.top, doc.viewport) = (top, viewport),
                    Message::Zoom(Some(true)) => doc.zoom = (doc.zoom * ZOOM.2).min(ZOOM.1),
                    Message::Zoom(Some(false)) => doc.zoom = (doc.zoom / ZOOM.2).max(ZOOM.0),
                    Message::Zoom(None) => doc.zoom = 1.0,
                    _ => return (Task::none(), None),
                }
                if let Err(e) = doc.refresh() { self.notice = Some(e) }
            }
            _ => {}
        }
        if sent && let Mode::Pixel(pixel) = &self.mode && pixel.input.is_closed() { self.notice = Some(CLOSED.to_owned()) }
        (Task::none(), None)
    }

    pub fn view(&self) -> Element<'_, Message> {
        let name = container(body(&self.info.name).wrapping(text::Wrapping::None)).width(Fill).clip(true);
        let header = row![name].push(self.notice.as_deref().map(|notice| Element::from(warning(notice))));
        let toggle = self.code.as_ref().map(|_| {
            let choice = |label: &'static str, selected: bool| button(plain(label, TextRole::Caption)).on_press_maybe((!selected).then_some(Message::ToggleCode)).padding(pad_x(Sp::S)).style(style::button(ButtonKind::Row { selected }));
            Element::from(row![choice("Rendered", !self.showing_code), choice("Code", self.showing_code)].align_y(Center))
        });
        let (chips, body): (Vec<Element<'_, Message>>, Element<'_, Message>) = match (&self.mode, self.code.as_ref().filter(|_| self.showing_code)) {
            (_, Some(code)) => (Vec::new(), code.view().map(Message::Code)),
            (Mode::Pixel(pixel), None) => {
                let reading = pixel.meter.reading();
                let tone = if reading.is_some_and(|r| r.warning) { Tone::Warn } else { Tone::Faint };
                let latency = reading.map_or_else(|| "Latency -- ms".to_owned(), |r| format!("Latency {} ms, p95 {} ms", r.median_us.div_ceil(1000), r.p95_us.div_ceil(1000)));
                let stream = self.surface.stream().or_else(|| Some(StreamInfo { encoding: pixel.last_encoding?, encoder: String::new(), hardware: false }));
                (stream.map(|s| badge(stream_label(&s), Tone::Faint)).into_iter().chain([badge(latency, tone)]).collect(), pixel.view())
            }
            (Mode::Document(doc), None) => {
                let zoom = |label: String, message| button(plain(label, TextRole::Label)).on_press(message).padding(pad_x(Sp::S)).style(style::button(ButtonKind::Row { selected: false }));
                let reset = zoom(format!("{:.0}%", doc.zoom * 100.0), Message::Zoom(None));
                (vec![row![zoom("−".into(), Message::Zoom(Some(false))), reset, zoom("+".into(), Message::Zoom(Some(true)))].align_y(Center).into()], doc.view())
            }
        };
        column![header.extend(chips).push(toggle).spacing(sp(Sp::S)).padding([sp(Sp::Xs), sp(Sp::M)]).align_y(Center), body].into()
    }

    /// Shows the Code view on the part behind the current page, or the rendered
    /// view on the page of the part last picked (else where it was).
    fn toggle_code(&mut self) -> Task<Message> {
        let Some(code) = &mut self.code else { return Task::none() };
        self.showing_code = !self.showing_code;
        if self.showing_code {
            let page = if let Mode::Document(doc) = &self.mode { doc.page() } else { 0 };
            return code.show(page).map(Message::Code);
        }
        let Mode::Document(doc) = &mut self.mode else { return Task::none() };
        if let Some(page) = code.page() { doc.top = doc.page_top(page) }
        if let Err(e) = doc.refresh() { self.notice = Some(e) }
        iced::widget::operation::scroll_to(doc.scroll.clone(), iced::widget::operation::AbsoluteOffset { x: None, y: Some(doc.top) })
    }
}

impl PixelMode {
    pub fn placement(&self) -> Option<Placement> {
        let (width, height) = self.fb.as_ref().map_or(self.size, |fb| (fb.width, fb.height));
        fit(width, height, self.panel)
    }

    fn send(&mut self, input: Input, measured: bool) {
        let (seq, sent_us) = (self.next_seq, u64::try_from(self.started.elapsed().as_micros()).unwrap_or(u64::MAX));
        self.next_seq += 1;
        if measured { self.meter.input_sent(seq, sent_us) }
        let _ = self.input.send(InputEvent { seq, sent_us, input });
    }

    fn on_panel(&mut self, size: Size) {
        if size == self.panel { return }
        self.panel = size;
        let (width, height) = (size.width.round() as u32, size.height.round() as u32);
        if width > 0 && height > 0 { self.send(Input::Resize { width, height }, false) }
    }

    fn on_pointer(&mut self, input: PointerInput) {
        let placement = self.placement();
        match input {
            PointerInput::Moved(at) => {
                let dragging = self.buttons_held > 0;
                let on_surface = placement.and_then(|p| if dragging { Some(p.to_surface_clamped(at)) } else { p.to_surface(at) });
                self.cursor = Some(LocalCursor { at, on_surface, pressed: dragging });
                if let Some(p) = on_surface { self.send(Input::MouseMove { x: p.x, y: p.y }, false) }
            }
            PointerInput::Left if self.buttons_held == 0 => self.cursor = None,
            PointerInput::Left => {}
            PointerInput::Button { at, button, pressed } => {
                self.focused |= pressed;
                let Some(target) = placement.and_then(|p| if pressed { p.to_surface(at) } else { Some(p.to_surface_clamped(at)) }) else { return };
                if pressed { self.buttons_held += 1; } else {
                    let Some(held) = self.buttons_held.checked_sub(1) else { return };
                    self.buttons_held = held;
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
        let none = || (Task::none(), None);
        if self.last_seq.is_some_and(|last| frame.seq <= last) { return none() }
        let video = frame.encoding.is_video();
        if !ACCEPTED.contains(&frame.encoding) {
            *notice = Some(format!("{} video can't be shown here, asked for PNG, JPEG or RGBA", encoding_name(frame.encoding)));
            if self.asked_for_still.replace(frame.encoding) == Some(frame.encoding) { return none() }
            return (negotiate(surface, &STILL_ENCODINGS), Some(frame.encoding));
        }
        if video && self.awaiting_keyframe && !frame.keyframe { return none() }
        let mut task = Task::none();
        if self.fb.as_ref().is_none_or(|fb| (fb.width, fb.height) != (frame.width, frame.height)) {
            let Some(fb) = Framebuffer::new(frame.width, frame.height) else {
                *notice = Some(format!("a {}x{} frame is too large", frame.width, frame.height));
                return none();
            };
            self.fb = Some(fb);
            if frame.region != (Rect { x: 0, y: 0, width: frame.width, height: frame.height }) && !frame.keyframe { task = keyframe(surface) }
        }
        let Some(fb) = self.fb.as_mut() else { return (task, None) };
        self.picture = None;
        let (width, height) = (fb.width, fb.height);
        match self.decoder.apply(frame, fb.pixels_mut(), width, height) {
            Ok(shown) => {
                (self.last_seq, self.last_encoding, self.awaiting_keyframe) = (Some(frame.seq), Some(frame.encoding), false);
                if shown {
                    self.meter.frame_shown(frame.input_seq, u64::try_from(self.started.elapsed().as_micros()).unwrap_or(u64::MAX));
                    if notice.as_deref().is_some_and(|notice| notice != CLOSED) { *notice = None }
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
        if self.last_seq.is_some() { self.picture = Some(fb.handle()) }
        (task, None)
    }

    fn view(&self) -> Element<'_, Message> {
        let picture: Element<'_, Message> = match &self.picture {
            Some(handle) => image::Image::new(handle.clone()).width(Fill).height(Fill).content_fit(ContentFit::Contain).expand(true).into(),
            None => space().width(Fill).height(Fill).into(),
        };
        stack![picture, canvas(Viewer(self)).width(Fill).height(Fill)].clip(true).into()
    }
}

fn stream_label(stream: &StreamInfo) -> String {
    let encoding = encoding_name(stream.encoding);
    if !stream.encoding.is_video() || stream.encoder.is_empty() { return encoding.to_owned() }
    format!("{encoding} · {} · {}", stream.encoder, if stream.hardware { "hardware" } else { "software" })
}

impl DocumentMode {
    /// The first page in view.
    fn page(&self) -> usize {
        let Doc::Pages { sizes, .. } = &self.doc else { return 0 };
        visible_pages(sizes.iter().map(|s| s.height * self.zoom), sp(Sp::S), self.top, self.top + self.viewport.height.max(1.0)).start
    }

    /// The scroll offset that puts `page` at the top.
    fn page_top(&self, page: usize) -> f32 {
        let Doc::Pages { sizes, .. } = &self.doc else { return 0.0 };
        sizes.iter().take(page).map(|s| s.height * self.zoom + sp(Sp::S)).sum()
    }

    fn refresh(&mut self) -> Result<(), String> {
        let Doc::Pages { paged, sizes, rendered } = &mut self.doc else { return Ok(()) };
        let visible = visible_pages(sizes.iter().map(|s| s.height * self.zoom), sp(Sp::S), self.top, self.top + self.viewport.height);
        let wanted = visible.start.saturating_sub(LOOKAHEAD)..(visible.end + LOOKAHEAD).min(sizes.len());
        let kept = visible.start.saturating_sub(KEEP)..visible.end + KEEP;
        rendered.iter_mut().enumerate().filter(|(i, _)| !kept.contains(i)).for_each(|(_, slot)| *slot = None);
        let opts = RenderOpts { palette: document_palette(), ..RenderOpts::default() };
        for i in wanted {
            if rendered[i].as_ref().is_none_or(|(z, _)| *z != self.zoom) {
                let page = paged.render(i, self.zoom, &self.fonts, &opts).map_err(|e| e.msg)?;
                rendered[i] = Some((self.zoom, Handle::from_rgba(page.width, page.height, page.data)));
            }
        }
        Ok(())
    }

    fn view(&self) -> Element<'_, Message> {
        let page = |size: &Size, handle: Option<&Handle>| -> Element<'_, Message> {
            let (w, h) = (size.width * self.zoom, size.height * self.zoom);
            match handle {
                Some(handle) => image(handle.clone()).width(w).height(h).into(),
                None => container(space()).width(w).height(h).style(style::container(Look::Well)).into(),
            }
        };
        let content: Element<'_, Message> = match &self.doc {
            Doc::Loading => return container(hint("Loading")).center(Fill).into(),
            Doc::Failed(e) => return container(warning(e.as_str())).center(Fill).into(),
            Doc::Image { handle, size } => page(size, Some(handle)),
            Doc::Pages { sizes, rendered, .. } => column(sizes.iter().zip(rendered).map(|(size, p)| page(size, p.as_ref().map(|(_, h)| h)))).spacing(sp(Sp::S)).into(),
        };
        let both = scrollable::Direction::Both { vertical: scrollable::Scrollbar::default(), horizontal: scrollable::Scrollbar::default() };
        scrollable(content)
            .id(self.scroll.clone())
            .direction(both)
            .style(style::scrollbar)
            .on_scroll(|v| Message::DocumentScrolled { top: v.absolute_offset().y, viewport: v.bounds().size() })
            .width(Fill)
            .height(Fill)
            .into()
    }
}

impl Doc {
    /// The opened document, and its format when it is a paged one (images have none).
    fn open(document: &Document) -> Result<(Self, Option<Format>), String> {
        if document.mime.starts_with("image/") {
            let (w, h) = image_size(&document.data).map_err(|e| e.msg)?;
            return Ok((Self::Image { handle: Handle::from_bytes(document.data.clone()), size: Size::new(w as f32, h as f32) }, None));
        }
        let format = Format::from_mime(&document.mime).or_else(|| Format::sniff(&document.data)).ok_or_else(|| format!("no viewer for {}", document.mime))?;
        let paged = open_pages(format, &document.data).map_err(|e| e.msg)?;
        let sizes = (0..paged.page_count()).map(|i| paged.page_size(i).map(|s| Size::new(s.width, s.height))).collect::<Result<Vec<_>, _>>().map_err(|e| e.msg)?;
        Ok((Self::Pages { paged, rendered: vec![None; sizes.len()], sizes }, Some(format)))
    }
}

fn visible_pages(heights: impl IntoIterator<Item = f32>, gap: f32, top: f32, bottom: f32) -> Range<usize> {
    let (mut y, mut first, mut end) = (0.0, None, 0);
    for (i, h) in heights.into_iter().enumerate() {
        if y >= bottom { break }
        if y + h > top {
            first.get_or_insert(i);
            end = i + 1;
        }
        y += h + gap;
    }
    first.map_or(0..0, |first| first..end)
}

fn call<T>(f: impl Future<Output = omgui_util::error::Result<T>> + Send + 'static) -> Task<Message> {
    Task::future(async move { f.await.map_or_else(|e| Message::Failed(e.msg), |_| Message::Done) })
}

fn fetch(surface: &Arc<dyn Surface>) -> Task<Message> {
    let source = surface.clone();
    Task::future(async move { Message::Document(source.document().await.map(Arc::new).map_err(|e| e.msg)) })
}

fn negotiate(surface: &Arc<dyn Surface>, accepted: &'static [Encoding]) -> Task<Message> {
    let surface = surface.clone();
    call(async move { surface.negotiate(accepted).await })
}

fn keyframe(surface: &Arc<dyn Surface>) -> Task<Message> {
    let surface = surface.clone();
    call(async move { surface.request_keyframe().await })
}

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

fn deliver_input(surface: Arc<dyn Surface>, inputs: mpsc::UnboundedReceiver<InputEvent>) -> impl Stream<Item = Message> {
    futures::stream::unfold((surface, inputs), |(surface, mut inputs)| async move {
        loop {
            let event = inputs.recv().await?;
            if let Err(e) = surface.input(event).await { return Some((Message::Failed(e.msg), (surface, inputs))) }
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
