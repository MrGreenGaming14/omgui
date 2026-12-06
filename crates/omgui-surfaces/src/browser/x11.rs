use crate::feed::{FrameFeed, InputLog};
use crate::pixels::changed_rows;
use bytes::Bytes;
use omgui_contracts_base::surface::{Encoding, Frame, Rect};
use omgui_util::LockExt;
use omgui_util::error::{Errc, Error, Result};
use omgui_util::time::now_us;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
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
        let full = Bytes::from(data);

        let band = match &self.previous {
            Some((w, h, previous)) if !keyframe && (*w, *h) == (width, height) => {
                let Some(band) = changed_rows(previous, &full, width) else { return Ok(None) };
                Some(band)
            }
            _ => None,
        };
        self.previous = Some((width, height, full.clone()));
        let (region, keyframe, data) = match band {
            Some((first, last)) if first > 0 || last + 1 < height => {
                let rows = first as usize * row..(last as usize + 1) * row;
                (Rect { x: 0, y: first, width, height: last + 1 - first }, false, full.slice(rows))
            }
            _ => (Rect { x: 0, y: 0, width, height }, true, full),
        };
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

pub(crate) struct CaptureTarget {
    pub feed: Arc<FrameFeed>,
    pub log: Arc<Mutex<InputLog>>,
    pub size: Arc<Mutex<(u32, u32)>>,
    pub stop: AtomicBool,
    pub keyframe: AtomicBool,
    pub interval: Duration,
}

pub(crate) fn spawn_capture(mut capture: X11Capture, target: Arc<CaptureTarget>) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        target.keyframe.store(true, Ordering::Relaxed);
        while !target.stop.load(Ordering::Relaxed) {
            let started = Instant::now();
            let (width, height) = *target.size.locked();
            let captured_us = now_us();
            let input_seq = target.log.locked().seq_before(captured_us);
            match capture.grab(width, height, target.keyframe.swap(false, Ordering::Relaxed)) {
                Ok(Some(frame)) => target.feed.publish(Frame { captured_us, input_seq, ..frame }),
                Ok(None) => {}
                Err(error) => {
                    tracing::warn!(%error, "virtual display capture stopped");
                    return;
                }
            }
            if let Some(rest) = target.interval.checked_sub(started.elapsed()) {
                std::thread::sleep(rest);
            }
        }
    })
}
