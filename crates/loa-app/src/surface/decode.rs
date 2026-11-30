//! Frames and documents into pixels: the retained framebuffer, the decoder chain (H.264 with `remote-video`, then
//! stills) and documents parsed and rasterized by the docs page renderers.

use bytes::{Bytes, BytesMut};
use iced::widget::image::Handle;
use loa_contracts::surface::{Encoding, Frame};
use loa_surfaces::pixels::{self, STILL_ENCODINGS};
use loa_util::error::Result;

/// A full surface RGBA picture. Showing it hands the pixels to iced without copying; the next update takes them
/// back, copying only when the renderer still holds the shown picture.
#[derive(Debug)]
pub struct Framebuffer {
    pub width: u32,
    pub height: u32,
    owned: Option<BytesMut>,
    shown: Bytes,
}

impl Framebuffer {
    /// A transparent black picture, `None` when the size overflows memory.
    pub fn new(width: u32, height: u32) -> Option<Self> {
        let len = (width as usize).checked_mul(height as usize)?.checked_mul(4)?;
        Some(Self { width, height, owned: Some(BytesMut::zeroed(len)), shown: Bytes::new() })
    }

    pub fn pixels(&self) -> &[u8] { self.owned.as_deref().unwrap_or(&self.shown[..]) }

    /// Writable pixels, taken back from the last shown picture.
    pub fn pixels_mut(&mut self) -> &mut [u8] {
        let shown = std::mem::take(&mut self.shown);
        self.owned.get_or_insert_with(|| shown.try_into_mut().unwrap_or_else(|still_shown| BytesMut::from(&still_shown[..])))
    }

    /// An image handle showing the current picture.
    pub fn handle(&mut self) -> Handle {
        if let Some(owned) = self.owned.take() {
            self.shown = owned.freeze();
        }
        Handle::from_rgba(self.width, self.height, self.shown.clone())
    }
}

/// One pixel tab's H.264 references, created only if the source sends video.
#[derive(Default)]
pub struct Decoder {
    #[cfg(feature = "remote-video")]
    h264: Option<Box<loa_surfaces::proto::video::decode::VideoDecoder>>,
}

pub const ACCEPTED: &[Encoding] = &[
    #[cfg(feature = "remote-video")]
    Encoding::H264,
    STILL_ENCODINGS[0], STILL_ENCODINGS[1], STILL_ENCODINGS[2],
];

impl Decoder {
    pub fn apply(&mut self, frame: &Frame, fb: &mut Framebuffer) -> Result<bool> {
        #[cfg(feature = "remote-video")]
        if frame.encoding == Encoding::H264 {
            return self.h264.get_or_insert_with(Box::default).decode(frame, fb.pixels_mut());
        }
        let (width, height) = (fb.width, fb.height);
        pixels::apply_still(fb.pixels_mut(), width, height, frame).map(|()| true)
    }

    pub fn reset(&mut self) {
        #[cfg(feature = "remote-video")]
        if let Some(decoder) = &mut self.h264 { decoder.reset(); }
    }
}

/// Whether frames of `encoding` reference earlier ones, so a lost frame needs a keyframe.
pub fn is_video(encoding: Encoding) -> bool { matches!(encoding, Encoding::H264 | Encoding::Hevc) }

/// A short name for messages on the tab.
pub fn encoding_name(encoding: Encoding) -> &'static str {
    match encoding {
        Encoding::Rgba => "RGBA",
        Encoding::Jpeg => "JPEG",
        Encoding::Png => "PNG",
        Encoding::H264 => "H.264",
        Encoding::Hevc => "HEVC",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use loa_contracts::surface::Rect;
    use loa_surfaces::pixels::RgbaImage;

    #[test]
    fn still_frames_land_on_the_retained_picture() {
        let mut fb = Framebuffer::new(8, 8).unwrap();
        let rect = |x, y, w, h| Rect { x, y, width: w, height: h };
        let mut decoder = Decoder::default();
        let frames = [
            (rect(0, 0, 8, 8), Encoding::Rgba, RgbaImage::filled(8, 8, [1, 1, 1, 255]).data),
            (rect(2, 1, 2, 2), Encoding::Rgba, RgbaImage::filled(2, 2, [9, 9, 9, 255]).data),
            (rect(0, 4, 4, 4), Encoding::Png, RgbaImage::filled(4, 4, [0, 200, 0, 255]).to_png().unwrap()),
        ];
        for (seq, (region, encoding, data)) in (1..).zip(frames) {
            let frame = Frame { seq, captured_us: 0, input_seq: 0, width: 8, height: 8, region, encoding, keyframe: seq == 1, data: Bytes::from(data) };
            assert!(decoder.apply(&frame, &mut fb).unwrap());
            let _shown = fb.handle();
        }
        let at = |x: usize, y: usize| <[u8; 4]>::try_from(&fb.pixels()[(y * 8 + x) * 4..][..4]).unwrap();
        assert_eq!([at(2, 1), at(1, 1), at(0, 7)], [[9, 9, 9, 255], [1, 1, 1, 255], [0, 200, 0, 255]]);
    }
}
