use bytes::{Bytes, BytesMut};
use omgui_contracts_base::surface::Frame;
use prost::Message;
use prost::encoding::encoded_len_varint;
use std::collections::VecDeque;

use crate::proto::wire::{Datagram, DatagramKind, Fragment, FrameHeader};
use omgui_util::error::{Errc, Error, Result, fail};

pub const MAX_FRAGMENTS: u32 = 65_536;

const MAX_PENDING: usize = 8;

fn datagram(seq: u64, index: u32, count: u32, header: Option<FrameHeader>, data: Bytes) -> Datagram {
    Datagram { kind: Some(DatagramKind::Fragment(Fragment { seq, index, count, header, data })) }
}

pub fn fragment(frame: &Frame, max_datagram: usize, mut emit: impl FnMut(Bytes) -> Result<()>) -> Result<()> {
    let header = FrameHeader::from(frame);
    let room = |header: Option<&FrameHeader>| {
        let empty = datagram(frame.seq, u32::MAX, u32::MAX, header.cloned(), Bytes::new());
        max_datagram.saturating_sub(empty.encoded_len() + 1 + 2 * encoded_len_varint(max_datagram as u64))
    };
    let (first_room, rest_room) = (room(Some(&header)), room(None));
    if first_room == 0 || rest_room == 0 {
        return fail(Errc::Unsupported, format!("a {max_datagram} byte datagram limit leaves no room for frame data"));
    }
    let len = frame.data.len();
    let count = if len <= first_room { 1 } else { 1 + (len - first_room).div_ceil(rest_room) };
    let too_large = || Error::new(Errc::Unsupported, format!("a {len} byte frame needs more than {MAX_FRAGMENTS} fragments of {max_datagram} bytes"));
    let count = u32::try_from(count).ok().filter(|&c| c <= MAX_FRAGMENTS).ok_or_else(too_large)?;
    let (mut header, mut start) = (Some(header), 0);
    for index in 0..count {
        let end = (start + if index == 0 { first_room } else { rest_room }).min(len);
        let encoded = datagram(frame.seq, index, count, header.take(), frame.data.slice(start..end)).encode_to_vec();
        debug_assert!(encoded.len() <= max_datagram);
        emit(encoded.into())?;
        start = end;
    }
    Ok(())
}

#[derive(Debug, Default, PartialEq)]
pub(crate) struct Pushed {
    pub frame: Option<Frame>,
    pub request_keyframe: bool,
}

#[derive(Debug)]
pub(crate) struct Reassembler {
    last: Option<u64>,
    pending: VecDeque<Partial>,
    awaiting_keyframe: bool,
}

#[derive(Debug)]
struct Partial {
    seq: u64,
    header: Option<FrameHeader>,
    parts: Vec<Option<Bytes>>,
    have: u32,
}

impl Reassembler {
    pub fn new() -> Self {
        Self { last: None, pending: VecDeque::new(), awaiting_keyframe: true }
    }

    pub fn push_datagram(&mut self, datagram: Bytes) -> Pushed {
        match Datagram::decode(datagram) {
            Ok(Datagram { kind: Some(DatagramKind::Fragment(fragment)) }) => self.push_fragment(fragment),
            _ => Pushed::default(),
        }
    }

    fn push_fragment(&mut self, fragment: Fragment) -> Pushed {
        let Fragment { seq, index, count, header, data } = fragment;
        if count == 0 || count > MAX_FRAGMENTS || index >= count || self.is_stale(seq) || (index == 0 && header.is_none())
        {
            return Pushed::default();
        }
        let slot = match self.pending.iter().position(|p| p.seq == seq) {
            Some(slot) => slot,
            None => {
                if self.pending.len() == MAX_PENDING {
                    self.pending.pop_front();
                }
                let slot = self.pending.partition_point(|p| p.seq < seq);
                self.pending.insert(slot, Partial { seq, header: None, parts: vec![None; count as usize], have: 0 });
                slot
            }
        };
        let partial = &mut self.pending[slot];
        if partial.parts.len() != count as usize || partial.parts[index as usize].is_some() {
            return Pushed::default();
        }
        partial.parts[index as usize] = Some(data);
        partial.have += 1;
        if index == 0 {
            partial.header = header;
        }
        if partial.have < count {
            return Pushed::default();
        }
        let Some(partial) = self.pending.remove(slot) else { return Pushed::default() };
        match partial.header.and_then(|h| h.into_frame(join(partial.parts))) {
            Some(frame) => self.push_frame(frame),
            None => Pushed::default(),
        }
    }

    pub fn push_frame(&mut self, frame: Frame) -> Pushed {
        if self.is_stale(frame.seq) {
            return Pushed::default();
        }
        let lost = self.last.is_some_and(|last| frame.seq > last + 1);
        self.last = Some(frame.seq);
        self.pending.retain(|p| p.seq > frame.seq);
        if frame.keyframe {
            self.awaiting_keyframe = false;
            return Pushed { frame: Some(frame), request_keyframe: false };
        }
        let video = frame.encoding.is_video();
        self.awaiting_keyframe |= lost && video;
        let frame = (!(video && self.awaiting_keyframe)).then_some(frame);
        Pushed { frame, request_keyframe: lost }
    }

    fn is_stale(&self, seq: u64) -> bool {
        self.last.is_some_and(|last| seq <= last)
    }
}

fn join(parts: Vec<Option<Bytes>>) -> Bytes {
    if let [Some(only)] = parts.as_slice() {
        return only.clone();
    }
    let mut data = BytesMut::with_capacity(parts.iter().flatten().map(Bytes::len).sum());
    parts.iter().flatten().for_each(|part| data.extend_from_slice(part));
    data.freeze()
}

#[cfg(test)]
mod tests;
