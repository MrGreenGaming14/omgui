use crate::feed::{FrameFeed, InputLog};
use crate::pixels::changed_rows;
use bytes::Bytes;
use omgui_contracts_base::surface::{Encoding, Frame, Rect};
use omgui_util::LockExt;
use omgui_util::error::{Errc, Error, Result};
use omgui_util::time::now_us;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};
use x11rb::connection::Connection;
use x11rb::protocol::randr::{self, ModeInfo, Rotation, SetConfig};
use x11rb::protocol::xproto::{ConnectionExt, ImageFormat, ImageOrder};
use x11rb::rust_connection::{DefaultStream, RustConnection};

fn x11(msg: impl std::fmt::Display) -> Error {
    Error::new(Errc::Io, format!("x11: {msg}"))
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
struct PixelLayout {
    red: usize,
    green: usize,
    blue: usize,
}

pub(crate) struct X11Capture {
    conn: RustConnection,
    root: u32,
    screen_width: u32,
    screen_height: u32,
    layout: PixelLayout,
    previous: Option<(u32, u32, Bytes)>,
}

impl X11Capture {
    pub fn connect(socket: &Path) -> Result<Self> {
        let (stream, _peer) = DefaultStream::from_unix_stream(UnixStream::connect(socket)?)?;
        let conn = RustConnection::connect_to_stream(stream, 0).map_err(x11)?;
        let setup = conn.setup();
        let screen = setup.roots.first().ok_or_else(|| x11("the server has no screen"))?;
        let format = setup.pixmap_formats.iter().find(|f| f.depth == screen.root_depth);
        let bits = format.map(|f| f.bits_per_pixel).ok_or_else(|| x11(format!("no pixmap format for depth {}", screen.root_depth)))?;
        let mut visuals = screen.allowed_depths.iter().flat_map(|d| d.visuals.iter());
        let visual = visuals.find(|v| v.visual_id == screen.root_visual).ok_or_else(|| x11("root visual not described"))?;
        if bits != 32 {
            return Err(x11(format!("{bits} bits per pixel, only 32 is supported")));
        }
        let msb = setup.image_byte_order == ImageOrder::MSB_FIRST;
        let layout = PixelLayout {
            red: channel_byte(visual.red_mask, msb)?,
            green: channel_byte(visual.green_mask, msb)?,
            blue: channel_byte(visual.blue_mask, msb)?,
        };
        let (root, screen_width, screen_height) =
            (screen.root, u32::from(screen.width_in_pixels), u32::from(screen.height_in_pixels));
        Ok(Self { conn, root, screen_width, screen_height, layout, previous: None })
    }

    /// Set the compositor clock on our private, single-output Xvfb before Chrome
    /// starts. Wheel hit testing waits for this clock; capture still runs at 60 Hz.
    pub(super) fn set_refresh_rate(&self, hz: u32) -> Result<()> {
        let conn = &self.conn;
        randr::query_version(conn, 1, 3).map_err(x11)?.reply().map_err(x11)?;
        let resources = randr::get_screen_resources_current(conn, self.root).map_err(x11)?.reply().map_err(x11)?;
        let &[output] = resources.outputs.as_slice() else { return Err(x11("expected one virtual output")) };
        let &[crtc] = resources.crtcs.as_slice() else { return Err(x11("expected one virtual CRTC")) };
        let (width, height) = (self.screen_width as u16, self.screen_height as u16);
        const NAME: &[u8] = b"omgui-input";
        // A virtual output has no physical blanking intervals.
        let info = ModeInfo { width, height, hsync_start: width, hsync_end: width, htotal: width,
            vsync_start: height, vsync_end: height, vtotal: height,
            dot_clock: self.screen_width * self.screen_height * hz, name_len: NAME.len() as u16, ..Default::default() };
        let mode = randr::create_mode(conn, self.root, info, NAME).map_err(x11)?.reply().map_err(x11)?.mode;
        randr::add_output_mode(conn, output, mode).map_err(x11)?.check().map_err(x11)?;
        let status = randr::set_crtc_config(conn, crtc, x11rb::CURRENT_TIME, x11rb::CURRENT_TIME,
            0, 0, mode, Rotation::ROTATE0, &[output]).map_err(x11)?.reply().map_err(x11)?.status;
        if status != SetConfig::SUCCESS { return Err(x11(format!("virtual refresh rate rejected: {status:?}"))) }
        Ok(())
    }

    pub fn screen_size(&self) -> (u32, u32) {
        (self.screen_width, self.screen_height)
    }

    pub fn grab(&mut self, width: u32, height: u32, keyframe: bool) -> Result<Option<Frame>> {
        let (width, height) = (width.min(self.screen_width), height.min(self.screen_height));
        if width == 0 || height == 0 {
            return Ok(None);
        }
        let cookie = self.conn.get_image(ImageFormat::Z_PIXMAP, self.root, 0, 0, width as u16, height as u16, !0).map_err(x11)?;
        let mut data = cookie.reply().map_err(x11)?.data;
        let row = width as usize * 4;
        if data.len() != row * height as usize {
            return Err(x11(format!("GetImage sent {} bytes for {width}x{height}", data.len())));
        }
        to_rgba(&mut data, self.layout);

        let band = match &self.previous {
            Some((w, h, previous)) if !keyframe && (*w, *h) == (width, height) => {
                let Some(band) = changed_rows(previous, &data, width) else { return Ok(None) };
                Some(band)
            }
            _ => None,
        };
        let full = Bytes::from(data);
        let (region, keyframe, data) = match band {
            Some((first, last)) if first > 0 || last + 1 < height => {
                let rows = first as usize * row..(last as usize + 1) * row;
                (Rect { x: 0, y: first, width, height: last + 1 - first }, false, full.slice(rows))
            }
            _ => (Rect { x: 0, y: 0, width, height }, true, full.clone()),
        };
        self.previous = Some((width, height, full));
        let (seq, captured_us, input_seq, encoding) = (0, 0, 0, Encoding::Rgba);
        Ok(Some(Frame { seq, captured_us, input_seq, width, height, region, encoding, keyframe, data }))
    }
}

fn channel_byte(mask: u32, msb_first: bool) -> Result<usize> {
    let shift = mask.trailing_zeros();
    if mask >> shift != 0xff || !shift.is_multiple_of(8) {
        return Err(x11(format!("unsupported channel mask {mask:#x}")));
    }
    let index = (shift / 8) as usize;
    Ok(if msb_first { 3 - index } else { index })
}

fn to_rgba(data: &mut [u8], layout: PixelLayout) {
    for pixel in data.as_chunks_mut::<4>().0 {
        *pixel = [pixel[layout.red], pixel[layout.green], pixel[layout.blue], 255];
    }
}

#[derive(Default)]
struct Demand {
    // The only sender lives here, so stopping closes even a retained tab's stream.
    feed: Option<FrameFeed>,
    baseline: bool,
    requested: bool,
}

impl Demand {
    fn feed(&self) -> Result<&FrameFeed> {
        self.feed.as_ref().ok_or_else(|| Error::new(Errc::Closed, "virtual display capture stopped"))
    }
}

pub(crate) struct CaptureTarget {
    size: Arc<Mutex<(u32, u32)>>,
    demand: Mutex<Demand>,
    wake: Condvar,
}

impl CaptureTarget {
    pub(super) fn new(feed: FrameFeed, size: Arc<Mutex<(u32, u32)>>) -> Self {
        let demand = Mutex::new(Demand { feed: Some(feed), ..Default::default() });
        Self { size, demand, wake: Condvar::new() }
    }

    pub(super) fn subscribe(&self) -> Result<tokio::sync::broadcast::Receiver<Arc<Frame>>> {
        let mut demand = self.demand.locked();
        let receiver = demand.feed()?.subscribe();
        demand.baseline = true;
        self.wake.notify_one();
        Ok(receiver)
    }

    pub(super) fn request_keyframe(&self) -> Result<()> {
        let mut demand = self.demand.locked();
        demand.feed()?;
        demand.requested = true;
        self.wake.notify_one();
        Ok(())
    }

    pub(super) fn resize(&self, width: u32, height: u32) {
        let mut demand = self.demand.locked();
        *self.size.locked() = (width, height);
        demand.baseline = true;
    }

    pub(super) fn stop(&self) {
        self.demand.locked().feed = None;
        self.wake.notify_one();
    }

    fn run(&self, log: &Mutex<InputLog>, interval: Duration, mut grab: impl FnMut(u32, u32, bool) -> Result<Option<Frame>>) {
        loop {
            let mut demand = self.wake.wait_while(self.demand.locked(), |d| {
                !d.requested && d.feed.as_ref().is_some_and(|feed| feed.viewers() == 0)
            }).unwrap_or_else(|e| e.into_inner());
            if demand.feed.is_none() {
                return;
            }
            let keyframe = demand.baseline || demand.requested;
            demand.baseline = false;
            demand.requested = false;
            let (width, height) = *self.size.locked();
            drop(demand);

            let started = Instant::now();
            let captured_us = now_us();
            let input_seq = log.locked().seq_before(captured_us);
            match grab(width, height, keyframe) {
                Ok(Some(frame)) => {
                    // A subscription or resize during GetImage invalidates this in-flight frame.
                    let demand = self.demand.locked();
                    let Some(feed) = &demand.feed else { return };
                    if !demand.baseline {
                        feed.publish_live(Frame { captured_us, input_seq, ..frame });
                    }
                }
                Ok(None) => {}
                Err(error) => {
                    self.stop();
                    tracing::warn!(%error, "virtual display capture stopped");
                    return;
                }
            }
            if let Some(rest) = interval.checked_sub(started.elapsed()) {
                std::thread::sleep(rest);
            }
        }
    }
}

pub(crate) fn spawn_capture(mut capture: X11Capture, target: Arc<CaptureTarget>, log: Arc<Mutex<InputLog>>, interval: Duration) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || target.run(&log, interval, |w, h, key| capture.grab(w, h, key)))
}

#[cfg(test)]
mod tests;
