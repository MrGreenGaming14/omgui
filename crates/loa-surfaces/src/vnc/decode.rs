//! RFB rectangle decoding: a pixel encoding reads one rectangle into a scratch picture its size, which the
//! caller blits into the framebuffer.

use crate::pixels::RgbaImage;
use crate::vnc::protocol;
use crate::vnc::proto::BPP;
use flate2::{Decompress, FlushDecompress, Status};
use loa_contracts::surface::Rect;
use loa_util::error::Result;
use tokio::io::{AsyncRead, AsyncReadExt};

/// Upper bound for one ZRLE rectangle's compressed data.
const MAX_ZRLE: u32 = 64 << 20;

const RAW: i32 = 0;
const COPY_RECT: i32 = 1;
const ZRLE: i32 = 16;
const DESKTOP_SIZE: i32 = -223;

/// The encodings the client asks for, best first. Every RFB server speaks Raw; without the cursor pseudo-encoding
/// the server draws the pointer.
pub(crate) const ENCODINGS: [i32; 4] = [COPY_RECT, ZRLE, RAW, DESKTOP_SIZE];

pub(crate) type Reader<'a> = dyn AsyncRead + Unpin + Send + 'a;

/// What a decoded rectangle does to the framebuffer.
#[derive(Debug, PartialEq)]
pub(crate) enum Update {
    /// The scratch picture holds the rectangle's pixels.
    Blit,
    /// Copy the rectangle's area from `(x, y)`.
    Copy { x: u32, y: u32 },
    /// The desktop is now the rectangle's size.
    Resize,
}

/// One connection's decoding state: the ZRLE zlib stream and the scratch picture.
pub(crate) struct Decoders {
    inflate: Decompress,
    zbuf: Vec<u8>,
    zout: Vec<u8>,
    pub scratch: RgbaImage,
}

impl Decoders {
    pub fn new() -> Self {
        Self { inflate: Decompress::new(true), zbuf: Vec::new(), zout: Vec::new(), scratch: RgbaImage::default() }
    }

    /// Decodes rectangle `r` of `encoding` from `rd`.
    pub async fn decode(&mut self, encoding: i32, r: Rect, rd: &mut Reader<'_>) -> Result<Update> {
        let out = &mut self.scratch;
        match encoding {
            RAW => {
                reset(out, r);
                read_opaque(rd, &mut out.data).await?;
            }
            COPY_RECT => return Ok(Update::Copy { x: u32::from(rd.read_u16().await?), y: u32::from(rd.read_u16().await?) }),
            ZRLE => {
                // Zlib compressed 64x64 tiles of CPIXELs (`R G B`); one zlib stream per connection.
                let len = rd.read_u32().await?;
                if len > MAX_ZRLE {
                    return Err(protocol(format!("ZRLE rectangle of {len} bytes")));
                }
                self.zbuf.clear();
                self.zbuf.resize(len as usize, 0);
                rd.read_exact(&mut self.zbuf).await?;
                inflate(&mut self.inflate, &self.zbuf, &mut self.zout)?;
                reset(out, r);
                decode_zrle_tiles(&self.zout, out)?;
            }
            DESKTOP_SIZE => return Ok(Update::Resize),
            other => return Err(protocol(format!("unrequested encoding {other}"))),
        }
        Ok(Update::Blit)
    }
}

fn reset(out: &mut RgbaImage, r: Rect) {
    (out.width, out.height) = (r.width, r.height);
    out.data.clear();
    out.data.resize(r.width as usize * r.height as usize * BPP, 0);
}

/// Reads wire pixels (`R G B X`) into `buf` as opaque RGBA.
async fn read_opaque(rd: &mut Reader<'_>, buf: &mut [u8]) -> Result<()> {
    rd.read_exact(buf).await?;
    for px in buf.as_chunks_mut::<BPP>().0 {
        px[3] = 255;
    }
    Ok(())
}

/// Reads a rectangle as four u16 fields.
pub(crate) async fn read_rect<R: AsyncRead + Unpin + ?Sized>(rd: &mut R) -> Result<Rect> {
    let mut f = [0u32; 4];
    for v in &mut f {
        *v = u32::from(rd.read_u16().await?);
    }
    Ok(Rect { x: f[0], y: f[1], width: f[2], height: f[3] })
}

/// Reads and discards `len` bytes.
pub(crate) async fn skip<R: AsyncRead + Unpin + ?Sized>(rd: &mut R, len: u64) -> Result<()> {
    let copied = tokio::io::copy(&mut rd.take(len), &mut tokio::io::sink()).await?;
    if copied < len {
        return Err(std::io::Error::from(std::io::ErrorKind::UnexpectedEof).into());
    }
    Ok(())
}

/// Inflates all of `input` (one sync flushed chunk of the stream) into `out`.
fn inflate(z: &mut Decompress, input: &[u8], out: &mut Vec<u8>) -> Result<()> {
    out.clear();
    let mut consumed = 0;
    loop {
        if out.len() == out.capacity() {
            out.reserve(out.capacity().max(input.len() * 4).max(4096));
        }
        let (in_before, out_before) = (z.total_in(), out.len());
        let status = z.decompress_vec(&input[consumed..], out, FlushDecompress::Sync).map_err(|e| protocol(format!("zlib: {e}")))?;
        consumed += (z.total_in() - in_before) as usize;
        let room_left = out.len() < out.capacity();
        if status == Status::StreamEnd || (consumed == input.len() && room_left) {
            return Ok(());
        }
        if z.total_in() == in_before && out.len() == out_before && room_left {
            return Err(protocol("ZRLE zlib stream stalled"));
        }
    }
}

/// Bounds checked reader over inflated ZRLE data.
struct TileData<'a>(&'a [u8]);

impl<'a> TileData<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        if self.0.len() < n {
            return Err(protocol("ZRLE data ends inside a tile"));
        }
        let (head, rest) = self.0.split_at(n);
        self.0 = rest;
        Ok(head)
    }

    fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }

    fn cpixel(&mut self) -> Result<[u8; 4]> {
        let p = self.take(3)?;
        Ok([p[0], p[1], p[2], 255])
    }

    /// A run length: bytes summed until one is not 255, plus one.
    fn run(&mut self) -> Result<usize> {
        let mut len = 1;
        loop {
            let b = self.u8()?;
            len += usize::from(b);
            if b != 255 {
                return Ok(len);
            }
        }
    }

    fn palette(&mut self, palette: &mut [[u8; 4]; 127], size: usize) -> Result<()> {
        for p in &mut palette[..size] {
            *p = self.cpixel()?;
        }
        Ok(())
    }
}

/// Decodes the inflated tiles of one ZRLE rectangle into `out`.
fn decode_zrle_tiles(data: &[u8], out: &mut RgbaImage) -> Result<()> {
    let (width, height) = (out.width, out.height);
    let mut rd = TileData(data);
    let mut palette = [[0u8; 4]; 127];
    let bad_index = |index: usize| protocol(format!("ZRLE palette index {index}"));
    for ty in (0..height).step_by(64) {
        for tx in (0..width).step_by(64) {
            let tile = Rect { x: tx, y: ty, width: (width - tx).min(64), height: (height - ty).min(64) };
            let tw = tile.width as usize;
            let count = tw * tile.height as usize;
            let at = |i: usize| ((tile.y as usize + i / tw) * width as usize + tile.x as usize + i % tw) * BPP;
            let mut put = |i: usize, px: &[u8; 4]| out.data[at(i)..at(i) + BPP].copy_from_slice(px);
            match rd.u8()? {
                0 => {
                    for i in 0..count {
                        put(i, &rd.cpixel()?);
                    }
                }
                1 => {
                    let px = rd.cpixel()?;
                    (0..count).for_each(|i| put(i, &px));
                }
                size @ 2..=16 => {
                    let size = usize::from(size);
                    rd.palette(&mut palette, size)?;
                    let bits = match size {
                        2 => 1,
                        3..=4 => 2,
                        _ => 4,
                    };
                    for y in 0..tile.height as usize {
                        let row = rd.take((tw * bits).div_ceil(8))?;
                        for x in 0..tw {
                            let bit = x * bits;
                            let index = usize::from((row[bit / 8] >> (8 - bits - bit % 8)) & ((1 << bits) - 1));
                            put(y * tw + x, palette[..size].get(index).ok_or_else(|| bad_index(index))?);
                        }
                    }
                }
                sub @ (128 | 130..=255) => {
                    let size = usize::from(sub - 128);
                    rd.palette(&mut palette, size)?;
                    let mut i = 0;
                    while i < count {
                        let (px, run) = if size == 0 {
                            (rd.cpixel()?, rd.run()?)
                        } else {
                            let b = rd.u8()?;
                            let index = usize::from(b & 0x7f);
                            let px = *palette[..size].get(index).ok_or_else(|| bad_index(index))?;
                            (px, if b & 0x80 != 0 { rd.run()? } else { 1 })
                        };
                        if i + run > count {
                            return Err(protocol("ZRLE run past the end of a tile"));
                        }
                        (i..i + run).for_each(|j| put(j, &px));
                        i += run;
                    }
                }
                other => return Err(protocol(format!("ZRLE subencoding {other}"))),
            }
        }
    }
    Ok(())
}
