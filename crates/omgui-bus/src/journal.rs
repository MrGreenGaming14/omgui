use crate::bus::Persist;
use crate::proto;
use omgui_core::{Dom, Draft, NodeId, Patch, Value, attr};
use omgui_util::time::now_ms;
use omgui_util::LockExt;
use omgui_util::error::{Context, Errc, Error, Result, fail};
use omgui_util::fs::sync_dir;
use prost::Message as _;
use std::collections::{HashMap, VecDeque};
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime};

const JOURNAL_FILE: &str = "journal.loaj";
const PUBLICATION_LOCK: &str = ".fork-publication.lock";
const BATCH_LOCK: &str = "batch.lock";
const MAGIC: [u8; 8] = *b"LOAJRNL\0";
const SNAP_MAGIC: [u8; 8] = *b"LOASNAP\0";
const VERSION: u32 = 1;
const BATCH_VERSION: u32 = 2;
/// Snapshot format 2 stores each node's insert time; format 1 snapshots are ignored and the
/// journal is replayed instead, so those times come back from the patches.
const SNAP_VERSION: u32 = 2;
const BATCH_FLAG: u32 = 1 << 31;
const SNAP_HEADER: usize = 52;
const PREAMBLE: usize = 12;
const RECORD_HEADER: u64 = 8;
const MAX_PAYLOAD: u32 = 1 << 28;
const MAX_HEADER: u64 = 64 * 1024;
const SYNC_PATCHES: usize = 64;
const SYNC_DELAY: Duration = Duration::from_millis(200);
const LOCK_WAIT: Duration = Duration::from_millis(100);
const SNAPSHOT_RETRY_PATCHES: u64 = 64;
// Seek short catch-up reads directly to a frame, without retaining any patch payloads.
const RECENT_FRAMES: usize = 8;

#[derive(Clone, PartialEq, prost::Message)]
struct Header {
    #[prost(string, tag = "1")] session_id: String,
    #[prost(string, optional, tag = "2")] parent_session: Option<String>,
    #[prost(uint64, optional, tag = "3")] forked_at: Option<u64>,
}

#[derive(Clone, PartialEq, prost::Message)]
struct Batch {
    #[prost(message, repeated, tag = "1")] patches: Vec<proto::Patch>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Parent {
    pub session_id: String,
    pub forked_at: u64,
}

#[derive(Clone, Debug)]
pub struct JournalOptions {
    pub snapshot_every: u64,
    pub keep_snapshots: usize,
}

impl Default for JournalOptions {
    fn default() -> Self { Self { snapshot_every: 1000, keep_snapshots: 2 } }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionInfo {
    pub id: String,
    pub parent: Option<Parent>,
    pub last_seq: u64,
}

#[derive(Debug)]
pub enum Listing {
    Session(SessionInfo),
    Unreadable { id: String, error: Error },
}

/// A cheap change detector for the canonical journal file, not its snapshots.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct JournalFingerprint {
    len: u64,
    modified: SystemTime,
    #[cfg(unix)]
    unix: (u64, u64, i64, i64),
    #[cfg(windows)]
    created: u64,
}

impl JournalFingerprint {
    fn new(metadata: &fs::Metadata) -> io::Result<Self> {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        #[cfg(windows)]
        use std::os::windows::fs::MetadataExt;
        Ok(Self {
            len: metadata.len(),
            modified: metadata.modified()?,
            #[cfg(unix)]
            unix: (metadata.dev(), metadata.ino(), metadata.ctime(), metadata.ctime_nsec()),
            #[cfg(windows)]
            created: metadata.creation_time(),
        })
    }
}

/// Lineage projected without loading a conversation DOM.
#[derive(Clone, Debug, Default)]
pub struct SessionLineage {
    pub parent: Option<String>,
    pub forked_at: Option<u64>,
}

impl SessionLineage {
    pub fn from_dom(dom: &Dom) -> Self {
        Self {
            parent: dom.root().and_then(|root| root.str_attr(attr::PARENT_SESSION)).map(str::to_owned),
            forked_at: dom.root().and_then(|root| root.int_attr(attr::FORKED_AT)).and_then(|seq| u64::try_from(seq).ok()),
        }
    }
}

impl From<Parent> for SessionLineage {
    fn from(parent: Parent) -> Self {
        Self { parent: Some(parent.session_id), forked_at: Some(parent.forked_at) }
    }
}

fn le32(b: &[u8], i: usize) -> u32 { u32::from_le_bytes(b[i..i + 4].try_into().expect("4 bytes")) }
fn le64(b: &[u8], i: usize) -> u64 { u64::from_le_bytes(b[i..i + 8].try_into().expect("8 bytes")) }

fn preamble(magic: [u8; 8], version: u32) -> Vec<u8> { magic.iter().copied().chain(version.to_le_bytes()).collect() }
pub fn lineage(root: NodeId, id: &str, parent: &str, at_seq: u64) -> [Draft; 3] {
    [Draft::set(root, attr::ID, id), Draft::set(root, attr::PARENT_SESSION, parent), Draft::set(root, attr::FORKED_AT, Value::from(at_seq))]
}

fn corrupt(path: &Path, offset: u64, reason: impl std::fmt::Display) -> Error {
    Error::new(Errc::Corrupt, format!("{}: corrupt record at byte {offset}: {reason}", path.display()))
}

fn put(buf: &mut Vec<u8>, msg: &impl prost::Message) -> Result<()> { put_frame(buf, msg, 0) }

fn put_frame(buf: &mut Vec<u8>, msg: &impl prost::Message, flags: u32) -> Result<()> {
    let len = msg.encoded_len();
    let Some(len32) = u32::try_from(len).ok().filter(|l| *l <= MAX_PAYLOAD) else {
        return fail(Errc::InvalidArgument, format!("encoded patch takes {len} bytes, more than a record holds"));
    };
    let start = buf.len();
    let body = start + RECORD_HEADER as usize;
    buf.resize(body, 0);
    msg.encode(buf).expect("a Vec never runs out of room");
    let crc = crc32fast::hash(&buf[body..]);
    buf[start..start + 4].copy_from_slice(&(len32 | flags).to_le_bytes());
    buf[start + 4..body].copy_from_slice(&crc.to_le_bytes());
    Ok(())
}

enum Frame {
    Whole { len: u32, batch: bool },
    Short,
    BadLen(u32),
    BadCrc(u32),
}

fn read_frame(r: &mut impl Read, room: u64, buf: &mut Vec<u8>) -> io::Result<Frame> {
    if room < RECORD_HEADER { return Ok(Frame::Short); }
    let mut h = [0; RECORD_HEADER as usize];
    r.read_exact(&mut h)?;
    let flagged = le32(&h, 0);
    let len = flagged & !BATCH_FLAG;
    let batch = flagged != len;
    if RECORD_HEADER + u64::from(len) > room { return Ok(Frame::Short); }
    if len == 0 || len > MAX_PAYLOAD { return Ok(Frame::BadLen(len)); }
    buf.resize(len as usize, 0);
    r.read_exact(buf)?;
    Ok(if crc32fast::hash(buf) == le32(&h, 4) { Frame::Whole { len, batch } } else { Frame::BadCrc(len) })
}

fn read_header(path: &Path) -> Result<(Header, u32, u64, u64)> {
    let mut file = File::open(path).with_context(|| path.display())?;
    let file_len = file.metadata().with_context(|| path.display())?.len();
    let mut fixed = [0u8; PREAMBLE];
    if file_len < PREAMBLE as u64 + RECORD_HEADER || file.read_exact(&mut fixed).is_err() || fixed[..8] != MAGIC {
        return fail(Errc::Corrupt, format!("{} is not a journal", path.display()));
    }
    let version = le32(&fixed, 8);
    if !matches!(version, VERSION | BATCH_VERSION) {
        return fail(Errc::Unsupported, format!("{} uses journal format {version}, this build reads through {BATCH_VERSION}", path.display()));
    }
    let mut buf = Vec::new();
    let room = (file_len - PREAMBLE as u64).min(RECORD_HEADER + MAX_HEADER);
    let header = match read_frame(&mut file, room, &mut buf) {
        Ok(Frame::Whole { len, batch: false }) => Header::decode(buf.as_slice()).ok().map(|h| (h, len)),
        _ => None,
    };
    let (header, len) = header.ok_or_else(|| Error::new(Errc::Corrupt, format!("{}: header is corrupt", path.display())))?;
    Ok((header, version, PREAMBLE as u64 + RECORD_HEADER + u64::from(len), file_len))
}

pub struct Patches {
    path: PathBuf,
    reader: BufReader<File>,
    offset: u64,
    end: u64,
    next_seq: u64,
    record: (u64, u64),
    queued: VecDeque<Patch>,
    buf: Vec<u8>,
}

impl Patches {
    fn new(path: &Path, offset: u64, end: u64, next_seq: u64) -> Result<Self> {
        let mut file = File::open(path).with_context(|| path.display())?;
        // A suffix reader is bounded by this snapshot, even if another
        // process appends. Never reserve more than it can actually read.
        let room = end.saturating_sub(offset);
        if room != 0 { file.seek(SeekFrom::Start(offset)).with_context(|| path.display())?; }
        let reader = BufReader::with_capacity(room.min(64 * 1024) as usize, file);
        Ok(Self { path: path.to_owned(), reader, offset, end, next_seq, record: (offset, next_seq), queued: VecDeque::new(), buf: Vec::new() })
    }

    fn corrupt(&self, reason: impl std::fmt::Display) -> Error { corrupt(&self.path, self.offset, reason) }
    fn read(&mut self) -> Result<Frame> {
        read_frame(&mut self.reader, self.end - self.offset, &mut self.buf).with_context(|| self.path.display())
    }

    fn accept(&mut self, len: u32, batch: bool, expected: Option<u64>) -> Result<Patch> {
        let patch = if batch {
            let batch = Batch::decode(self.buf.as_slice()).map_err(|e| self.corrupt(e))?;
            let mut patches = batch.patches.into_iter().map(|patch| Patch::try_from(patch).map_err(|e| self.corrupt(e)));
            let first = patches.next().ok_or_else(|| self.corrupt("empty patch batch"))??;
            self.queued = patches.enumerate().map(|(i, patch)| {
                let patch = patch?;
                if Some(patch.seq) != first.seq.checked_add(i as u64 + 1) {
                    return Err(self.corrupt("nonconsecutive patch batch"));
                }
                Ok(patch)
            }).collect::<Result<_>>()?;
            first
        } else {
            proto::decode::<proto::Patch, _>(&self.buf).map_err(|e| self.corrupt(e))?
        };
        if let Some(expected) = expected.filter(|seq| *seq != patch.seq) {
            self.queued.clear();
            return Err(self.corrupt(format!("expected seq {expected}, found {}", patch.seq)));
        }
        if patch.seq == 0 || patch.seq.checked_add(self.queued.len() as u64 + 1).is_none() {
            self.queued.clear();
            return Err(self.corrupt("invalid patch sequence"));
        }
        self.record = (self.offset, patch.seq);
        self.offset += RECORD_HEADER + u64::from(len);
        self.next_seq = patch.seq + 1;
        Ok(patch)
    }

    fn next_patch(&mut self) -> Result<Option<Patch>> {
        if let Some(patch) = self.queued.pop_front() {
            self.next_seq += 1;
            return Ok(Some(patch));
        }
        if self.offset >= self.end { return Ok(None); }
        match self.read()? {
            Frame::Whole { len, batch } => self.accept(len, batch, Some(self.next_seq)).map(Some),
            Frame::Short => Err(self.corrupt("record runs past the end")),
            Frame::BadLen(len) => Err(self.corrupt(format!("bad record length {len}"))),
            Frame::BadCrc(_) => Err(self.corrupt("checksum mismatch")),
        }
    }

    fn finish_frame(&mut self) -> u64 {
        self.next_seq += self.queued.len() as u64;
        self.queued.clear();
        self.next_seq - 1
    }

    fn expect(&mut self, target: u64) -> Result<Patch> {
        self.next_patch()?.ok_or_else(|| self.corrupt(format!("journal ends before seq {target}")))
    }

    fn scan(mut self, inner: &mut Inner) -> Result<()> {
        while self.offset < self.end {
            let off = self.offset;
            let (tail_from, reason) = match self.read()? {
                Frame::Whole { len, batch } => {
                    self.accept(len, batch, Some(self.next_seq))?;
                    inner.record_frame(self.record, self.offset, self.finish_frame());
                    continue;
                }
                Frame::Short => return Ok(()),
                Frame::BadLen(len) => (off, format!("bad record length {len}")),
                Frame::BadCrc(len) => (off + RECORD_HEADER + u64::from(len), "checksum mismatch".into()),
            };
            self.reader.seek(SeekFrom::Start(tail_from)).with_context(|| self.path.display())?;
            let mut rest = self.reader.by_ref().take(self.end - tail_from);
            let mut chunk = [0u8; 8192];
            loop {
                match rest.read(&mut chunk).with_context(|| self.path.display())? {
                    0 => return Ok(()),
                    n if chunk[..n].iter().any(|b| *b != 0) => return Err(self.corrupt(reason)),
                    _ => {}
                }
            }
        }
        Ok(())
    }
}

impl Iterator for Patches {
    type Item = Result<Patch>;

    fn next(&mut self) -> Option<Result<Patch>> {
        let next = self.next_patch().transpose();
        if matches!(next, Some(Err(_))) { self.end = self.offset; }
        next
    }
}

#[derive(Clone, Debug)]
struct Snapshot {
    path: PathBuf,
    seq: u64,
    offset: u64,
    prev_offset: u64,
    body_len: u64,
    body_crc: u32,
}

impl Snapshot {
    fn list(dir: &Path) -> Result<Vec<Snapshot>> {
        let mut out = Vec::new();
        for entry in fs::read_dir(dir).with_context(|| dir.display())? {
            let path = entry.with_context(|| dir.display())?.path();
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
            let seq = name.strip_prefix("snap-").and_then(|s| s.strip_suffix(".loas"));
            let mut h = [0u8; SNAP_HEADER];
            if seq.is_none_or(|s| s.parse::<u64>().is_err())
                || File::open(&path).and_then(|mut f| f.read_exact(&mut h)).is_err()
                || h[..PREAMBLE] != preamble(SNAP_MAGIC, SNAP_VERSION)
                || le32(&h, 48) != crc32fast::hash(&h[..48])
            {
                continue;
            }
            let (seq, offset, prev_offset) = (le64(&h, 12), le64(&h, 20), le64(&h, 28));
            if seq > 0 && prev_offset < offset {
                out.push(Snapshot { path, seq, offset, prev_offset, body_len: le64(&h, 36), body_crc: le32(&h, 44) });
            }
        }
        out.sort_by_key(|s| s.seq);
        Ok(out)
    }

    fn body<'a>(&self, file: &'a [u8]) -> Result<&'a [u8]> {
        let bad = |reason| Error::new(Errc::Corrupt, format!("{}: {reason}", self.path.display()));
        let body = file.get(SNAP_HEADER..).filter(|b| b.len() as u64 == self.body_len);
        let body = body.ok_or_else(|| bad("body length doesn't match the file"))?;
        if crc32fast::hash(body) != self.body_crc { return Err(bad("body checksum mismatch")); }
        Ok(body)
    }

    fn read_dom(&self) -> Result<Dom> {
        let file = fs::read(&self.path).with_context(|| self.path.display())?;
        let dom: Dom = proto::decode::<proto::Dom, _>(self.body(&file)?)?;
        if dom.seq() != self.seq {
            return fail(Errc::Corrupt, format!("{}: body seq differs from header", self.path.display()));
        }
        Ok(dom)
    }

    fn read_lineage(&self) -> Result<(Option<NodeId>, SessionLineage)> {
        use prost::encoding::{DecodeContext, WireType, decode_key, decode_varint, skip_field};
        let file = fs::read(&self.path).with_context(|| self.path.display())?;
        let mut body = self.body(&file)?;
        let decode_error = |error: prost::DecodeError| corrupt(&self.path, SNAP_HEADER as u64, error);
        let parsed = (|| -> Result<_> {
            let mut seq = 0;
            while !body.is_empty() {
                let (tag, wire) = decode_key(&mut body).map_err(decode_error)?;
                match (tag, wire) {
                    (1, WireType::Varint) => seq = decode_varint(&mut body).map_err(decode_error)?,
                    // Snapshots are written in DOM traversal order: the first node is the root.
                    (3, WireType::LengthDelimited) => {
                        let len = decode_varint(&mut body).map_err(decode_error)?;
                        let frame = usize::try_from(len).ok().and_then(|len| body.get(..len))
                            .ok_or_else(|| corrupt(&self.path, SNAP_HEADER as u64, "truncated snapshot root"))?;
                        let node = proto::Node::decode(frame).map_err(decode_error)?;
                        return Ok((seq, Some(node)));
                    }
                    _ => skip_field(wire, tag, &mut body, DecodeContext::default()).map_err(decode_error)?,
                }
            }
            Ok((seq, None))
        })()?;
        let root = match parsed {
            (seq, node) if seq == self.seq && node.as_ref().is_none_or(|node| node.parent == 0 && node.id != 0) => node,
            _ => return Err(corrupt(&self.path, SNAP_HEADER as u64, "invalid snapshot root")),
        };
        let mut lineage = SessionLineage::default();
        let Some(root) = root else { return Ok((None, lineage)); };
        for attribute in root.attrs {
            if matches!(attribute.name.as_str(), attr::PARENT_SESSION | attr::FORKED_AT)
                && let Some(value) = attribute.value
            {
                let value = Value::try_from(value)?;
                set_lineage(&mut lineage, &attribute.name, Some(&value));
            }
        }
        Ok((Some(NodeId(root.id)), lineage))
    }

    fn write(dir: &Path, dom: &Dom, offset: u64, prev_offset: u64) -> Result<Snapshot> {
        let body = proto::Dom::from(dom).encode_to_vec();
        let (seq, body_len, body_crc) = (dom.seq(), body.len() as u64, crc32fast::hash(&body));
        let mut buf = preamble(SNAP_MAGIC, SNAP_VERSION);
        [seq, offset, prev_offset, body_len].iter().for_each(|field| buf.extend(field.to_le_bytes()));
        buf.extend(body_crc.to_le_bytes());
        buf.extend(crc32fast::hash(&buf).to_le_bytes());
        buf.extend(body);
        let path = dir.join(format!("snap-{seq:020}.loas"));
        omgui_util::fs::write_atomic(&path, &buf, None).with_context(|| path.display())?;
        Ok(Snapshot { path, seq, offset, prev_offset, body_len, body_crc })
    }
}

pub struct Journal {
    session_id: String,
    parent: Option<Parent>,
    inner: Mutex<Inner>,
}

#[derive(Default)]
struct Inner {
    dir: PathBuf,
    path: PathBuf,
    files: Option<(File, File)>,
    options: JournalOptions,
    data_start: u64,
    end: u64,
    last_seq: u64,
    recent: [(u64, u64); RECENT_FRAMES],
    cursor: usize,
    version: u32,
    snapshots: Vec<Snapshot>,
    snapshot_retry_at: u64,
    snapshot_sync_warned: bool,
    pending: usize,
    oldest: Option<Instant>,
    damaged: bool,
    buf: Vec<u8>,
}

impl Journal {
    fn new(header: Header, inner: Inner) -> Result<Self> {
        let parent = parent_of(&header, &inner.path)?;
        Ok(Self { session_id: header.session_id, parent, inner: Mutex::new(inner) })
    }

    fn create(dir: &Path, header: Header, options: JournalOptions) -> Result<Self> {
        validate_session_id(&header.session_id)?;
        let namespace = publication_gate(dir.parent().unwrap_or(Path::new(".")), NamespaceLock::Shared)?;
        if let Err(e) = fs::create_dir(dir) {
            return match e.kind() {
                io::ErrorKind::AlreadyExists => fail(Errc::AlreadyExists, format!("session {} already exists", header.session_id)),
                _ => Err(e).with_context(|| dir.display()),
            };
        }
        let lock = lock(dir)?;
        drop(namespace);
        let path = dir.join(JOURNAL_FILE);
        let mut bytes = preamble(MAGIC, VERSION);
        put(&mut bytes, &header)?;
        let mut file = OpenOptions::new().read(true).append(true).create_new(true).open(&path).with_context(|| path.display())?;
        file.write_all(&bytes).with_context(|| path.display())?;
        file.sync_all().with_context(|| path.display())?;
        sync_dir(dir).with_context(|| dir.display())?;
        if let Some(root) = dir.parent().filter(|p| !p.as_os_str().is_empty()) { sync_dir(root).with_context(|| root.display())? }
        let data_start = bytes.len() as u64;
        Self::new(header, Inner { files: Some((file, lock)), ..Inner::new(dir, options, data_start) })
    }

    fn open(dir: &Path, options: JournalOptions, lock: File) -> Result<Self> {
        let gate_path = dir.join(BATCH_LOCK);
        let _gate = match OpenOptions::new().read(true).write(true).open(&gate_path) {
            Ok(gate) => {
                gate.lock().with_context(|| gate_path.display())?;
                Some(gate)
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error).with_context(|| gate_path.display()),
        };
        let (header, file_len, mut inner) = recover(dir, options)?;
        if inner.end < file_len {
            truncate_file(&inner.path, inner.end).with_context(|| inner.path.display())?;
        }
        let file = OpenOptions::new().read(true).append(true).open(&inner.path).with_context(|| inner.path.display())?;
        for entry in fs::read_dir(dir).with_context(|| dir.display())? {
            let path = entry.with_context(|| dir.display())?.path();
            if path.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.ends_with(".tmp") || n.starts_with(".tmp")) {
                fs::remove_file(&path).with_context(|| path.display())?;
            }
        }
        inner.files = Some((file, lock));
        Self::new(header, inner)
    }

    pub fn session_id(&self) -> &str { &self.session_id }
    pub fn parent(&self) -> Option<&Parent> { self.parent.as_ref() }
    pub fn last_seq(&self) -> u64 { self.inner.locked().last_seq }
    pub fn append(&self, patch: &Patch) -> Result<()> { self.inner.locked().append(patch) }
    pub(crate) fn append_batch<'a>(&self, patches: impl IntoIterator<Item = &'a Patch>) -> Result<()> {
        self.inner.locked().append_batch(patches.into_iter())
    }

    /// Append a patch and report errors if a scheduled checkpoint was attempted.
    /// A checkpoint error does not undo the append. Use `write_snapshot` to
    /// explicitly checkpoint without waiting for the automatic retry window.
    pub fn append_applied(&self, patch: &Patch, dom: &Dom) -> Result<()> {
        if dom.seq() != patch.seq {
            return fail(Errc::InvalidArgument, format!("the DOM is at seq {}, the patch at seq {}", dom.seq(), patch.seq));
        }
        let mut inner = self.inner.locked();
        inner.append(patch)?;
        inner.snapshot_if_due(dom)
    }

    pub fn write_snapshot(&self, dom: &Dom) -> Result<()> { self.inner.locked().write_snapshot(dom) }
    pub fn sync(&self) -> Result<()> { self.inner.locked().sync() }
    pub fn close(&self) -> Result<()> {
        let mut inner = self.inner.locked();
        if inner.files.is_some() { inner.sync()?; }
        inner.files = None;
        Ok(())
    }

    fn live(&self) -> Result<MutexGuard<'_, Inner>> {
        let mut inner = self.inner.locked();
        inner.file()?;
        Ok(inner)
    }

    pub fn patches(&self, from_seq: u64) -> Result<Patches> { self.live()?.reader_at(from_seq.max(1)) }
    pub fn load(&self) -> Result<Dom> { self.live().and_then(|inner| inner.load_at(inner.last_seq)) }
    pub fn load_at(&self, seq: u64) -> Result<Dom> { self.live()?.load_at(seq) }

    pub fn fork(&self, at_seq: u64, new_session_id: &str) -> Result<Journal> {
        validate_session_id(new_session_id)?;
        self.fork_into(at_seq, new_session_id, None)
    }

    /// Publish a fork only when its lineage and initialization are durable.
    pub fn fork_initialized<T>(&self, at_seq: u64, new_session_id: &str,
        initialize: impl FnOnce(&Dom) -> Result<(Vec<Draft>, T)>) -> Result<T>
    {
        self.fork_initialized_owned(at_seq, new_session_id, initialize).map(|(_, _, prepared)| prepared)
    }

    /// Return the initialized DOM and retain exclusive ownership of the published journal.
    pub fn fork_initialized_owned<T>(&self, at_seq: u64, new_session_id: &str,
        initialize: impl FnOnce(&Dom) -> Result<(Vec<Draft>, T)>) -> Result<(Journal, Dom, T)>
    {
        validate_session_id(new_session_id)?;
        let root = self.live()?.dir.parent().unwrap_or(Path::new(".")).to_owned();
        // Place the journal one level below the staging directory, outside Store's listing.
        let staging = tempfile::Builder::new().prefix(".fork-").tempdir_in(&root).with_context(|| root.display())?;
        let fork = self.fork_into(at_seq, new_session_id, Some(staging.path()))?;
        let mut dom = fork.load()?;
        let (drafts, prepared) = initialize(&dom)?;
        let ts = now_ms();
        for draft in drafts {
            fork.append_applied(&dom.commit(draft, ts)?, &dom)?;
        }
        let options = fork.inner.locked().options.clone();
        fork.close()?;

        let dir = root.join(new_session_id);
        let staged = staging.path().join(new_session_id);
        let journal = publish_directory(&staged, &dir, || Self::open(&dir, options, lock(&dir)?))?;
        Ok((journal, dom, prepared))
    }

    fn fork_into(&self, at_seq: u64, new_session_id: &str, staging_root: Option<&Path>) -> Result<Journal> {
        let src = self.live()?;
        let mut dom = src.load_at(at_seq)?;
        let (at_record, cut, copied_seq, partial_frame) = if at_seq == 0 {
            (None, src.data_start, 0, Vec::new())
        } else {
            let mut at = src.reader_at(at_seq)?;
            at.expect(at_seq)?;
            if at.queued.is_empty() {
                (Some(at.record), at.offset, at_seq, Vec::new())
            } else {
                let (offset, first_seq) = at.record;
                let mut frame = Patches::new(&src.path, offset, at.offset, first_seq)?;
                let prefix = (first_seq..=at_seq).map(|seq| frame.expect(seq)).collect::<Result<_>>()?;
                (None, offset, first_seq - 1, prefix)
            }
        };
        let dir = staging_root.or_else(|| src.dir.parent()).unwrap_or(Path::new(".")).join(new_session_id);
        let parent_session = Some(self.session_id.clone());
        let header = Header { session_id: new_session_id.to_owned(), parent_session, forked_at: Some(at_seq) };
        let fork = Self::create(&dir, header, src.options.clone())?;
        let filled = (|| {
            let mut out = fork.inner.locked();
            if src.version == BATCH_VERSION && cut > src.data_start { out.set_version(BATCH_VERSION)?; }
            let len = cut - src.data_start;
            let mut file = File::open(&src.path).with_context(|| src.path.display())?;
            file.seek(SeekFrom::Start(src.data_start)).with_context(|| src.path.display())?;
            let copied = io::copy(&mut file.take(len), out.file()?).with_context(|| out.path.display())?;
            if copied != len {
                return Err(corrupt(&src.path, src.data_start + copied, "journal shrank while forking"));
            }
            let (from, to) = (src.data_start, out.data_start);
            let shift = move |offset: u64| offset - from + to;
            out.pending = 1;
            if let Some((offset, seq)) = at_record {
                out.record_frame((shift(offset), seq), shift(cut), copied_seq);
            } else {
                (out.end, out.last_seq) = (shift(cut), copied_seq);
            }
            for patch in partial_frame { out.append(&patch)?; }
            if let Some(root) = dom.root().map(|n| n.id) {
                let ts = now_ms();
                for draft in lineage(root, new_session_id, self.session_id.as_str(), at_seq) {
                    out.append(&dom.commit(draft, ts)?)?;
                }
            }
            if out.last_seq > 0 { out.write_snapshot(&dom) } else { out.sync() }
        })();
        match filled {
            Ok(()) => Ok(fork),
            Err(e) => {
                drop(fork);
                let _ = fs::remove_dir_all(&dir);
                Err(e)
            }
        }
    }
}

impl Drop for Journal {
    fn drop(&mut self) { let _ = self.inner.get_mut().unwrap_or_else(PoisonError::into_inner).sync(); }
}

impl Persist for Arc<Journal> {
    fn append(&mut self, patch: &Patch) -> Result<()> { Journal::append(self, patch) }
    fn append_batch(&mut self, patches: &[Patch]) -> Result<()> { Journal::append_batch(self, patches) }
    fn applied(&mut self, dom: &Dom) {
        self.inner.locked().automatic_snapshot(&self.session_id, dom);
    }
}

fn report_checkpoint_error(session: &str, seq: u64, message: &str, error: &Error) {
    if tracing::enabled!(tracing::Level::WARN) {
        tracing::warn!(%session, seq, %error, "{message}");
    } else {
        // The Electron addon can run without a Rust tracing subscriber.
        // Diagnostic output must never turn a stored patch into a failed commit.
        let _ = writeln!(io::stderr().lock(), "{message} (session {session}, revision {seq}): {error}");
    }
}

impl Inner {
    fn new(dir: &Path, options: JournalOptions, data_start: u64) -> Self {
        let (dir, path) = (dir.to_owned(), dir.join(JOURNAL_FILE));
        Self { dir, path, options, data_start, end: data_start, version: VERSION, ..Self::default() }
    }

    fn file(&mut self) -> Result<&mut File> {
        match &mut self.files {
            Some((file, _)) => Ok(file),
            None => fail(Errc::Closed, "the session's journal was closed"),
        }
    }

    fn writable(&mut self) -> Result<()> {
        self.file()?;
        if self.damaged {
            return Err(corrupt(&self.path, self.end, "an earlier failed write left a partial record; reopen the journal"));
        }
        Ok(())
    }

    fn record_frame(&mut self, record: (u64, u64), end: u64, last_seq: u64) {
        self.recent[self.cursor] = record;
        self.cursor = (self.cursor + 1) % RECENT_FRAMES;
        (self.end, self.last_seq) = (end, last_seq);
    }

    // Newest first. Sequence zero marks an unused slot; a batch has just one start.
    fn recent_frames(&self) -> impl Iterator<Item = (u64, u64)> + '_ {
        let (head, tail) = self.recent.split_at(self.cursor);
        head.iter().rev().chain(tail.iter().rev()).copied().take_while(|&(_, seq)| seq != 0)
    }

    fn append(&mut self, patch: &Patch) -> Result<()> {
        self.writable()?;
        if patch.seq != self.last_seq + 1 {
            return fail(Errc::Conflict, format!("patch seq {} doesn't follow seq {}", patch.seq, self.last_seq));
        }
        let mut buf = std::mem::take(&mut self.buf);
        buf.clear();
        let written = put(&mut buf, &proto::Patch::from(patch)).and_then(|()| Ok(self.file()?.write_all(&buf)?));
        let len = buf.len() as u64;
        self.buf = buf;
        if let Err(e) = written {
            self.damaged = truncate_file(&self.path, self.end).is_err();
            return Err(e).with_context(|| self.path.display());
        }
        self.record_frame((self.end, patch.seq), self.end + len, patch.seq);
        self.pending += 1;
        let oldest = *self.oldest.get_or_insert_with(Instant::now);
        if self.pending >= SYNC_PATCHES || oldest.elapsed() >= SYNC_DELAY { self.sync() } else { Ok(()) }
    }

    fn set_version(&mut self, version: u32) -> Result<()> {
        (|| -> io::Result<()> {
            let mut file = OpenOptions::new().write(true).open(&self.path)?;
            file.seek(SeekFrom::Start(8))?;
            file.write_all(&version.to_le_bytes()[..1])?;
            file.sync_data()
        })().with_context(|| self.path.display())?;
        self.version = version;
        Ok(())
    }

    fn append_batch<'a>(&mut self, patches: impl Iterator<Item = &'a Patch>) -> Result<()> {
        self.writable()?;
        let first_seq = self.last_seq + 1;
        let patches = patches.enumerate().map(|(i, patch)| {
            if Some(patch.seq) != first_seq.checked_add(i as u64) {
                return fail(Errc::Conflict, format!("patch seq {} is out of order in the batch", patch.seq));
            }
            Ok(proto::Patch::from(patch))
        }).collect::<Result<Vec<_>>>()?;
        let Some(last_seq) = patches.last().map(|patch| patch.seq) else { return Ok(()); };
        let mut buf = std::mem::take(&mut self.buf);
        buf.clear();
        let encoded = put_frame(&mut buf, &Batch { patches }, BATCH_FLAG);
        let len = buf.len() as u64;
        let written = encoded.and_then(|()| self.publish_batch(&buf));
        self.buf = buf;
        written?;
        self.record_frame((self.end, first_seq), self.end + len, last_seq);
        (self.pending, self.oldest) = (0, None);
        Ok(())
    }

    fn publish_batch(&mut self, buf: &[u8]) -> Result<()> {
        let gate_path = self.dir.join(BATCH_LOCK);
        let gate = OpenOptions::new().read(true).write(true).create(true).truncate(false).open(&gate_path)
            .with_context(|| gate_path.display())?;
        gate.lock().with_context(|| gate_path.display())?;
        let upgrade = self.version == VERSION;
        let written = (|| -> Result<()> {
            // Older builds reject this version before attempting to repair any tail.
            if upgrade { self.set_version(BATCH_VERSION)?; }
            let file = self.file()?;
            file.write_all(buf)?;
            file.sync_data()?;
            Ok(())
        })();
        if let Err(error) = written {
            self.damaged = truncate_file(&self.path, self.end).is_err() || (upgrade && self.set_version(VERSION).is_err());
            if self.damaged {
                return Err(error).context("could not roll back the journal batch; reopen the journal");
            }
            return Err(error).with_context(|| self.path.display());
        }
        Ok(())
    }

    fn sync(&mut self) -> Result<()> {
        if self.pending > 0 {
            self.file()?.sync_data().with_context(|| self.path.display())?;
            (self.pending, self.oldest) = (0, None);
        }
        Ok(())
    }

    fn snapshot_due(&self) -> bool {
        let every = self.options.snapshot_every;
        let last = self.snapshots.last().map_or(0, |s| s.seq);
        every > 0 && self.last_seq - last >= every
    }

    fn snapshot_if_due(&mut self, dom: &Dom) -> Result<()> {
        if !self.snapshot_due() { return Ok(()); }
        let seq = self.last_seq;
        if seq < self.snapshot_retry_at {
            // A due checkpoint syncs the journal before writing the snapshot.
            // Keep that durability guarantee during the cooldown.
            return self.sync().context("sync the session journal during checkpoint backoff");
        }
        let result = self.write_snapshot(dom);
        // A pruning error follows a successful write and does not change its schedule.
        if result.is_err() && self.snapshot_due() {
            self.snapshot_retry_at = seq.saturating_add(SNAPSHOT_RETRY_PATCHES);
        }
        result
    }

    fn automatic_snapshot(&mut self, session: &str, dom: &Dom) {
        let seq = self.last_seq;
        let in_backoff = seq < self.snapshot_retry_at;
        match self.snapshot_if_due(dom) {
            Ok(()) => self.snapshot_sync_warned = false,
            Err(error) if !in_backoff => {
                let message = if self.snapshot_due() { "Session journal checkpoint failed" }
                    else { "Could not prune an old session journal checkpoint" };
                report_checkpoint_error(session, seq, message, &error);
            }
            Err(error) if !self.snapshot_sync_warned => {
                report_checkpoint_error(session, seq, "Session journal sync failed during checkpoint backoff", &error);
                self.snapshot_sync_warned = true;
            }
            Err(_) => {}
        }
    }

    fn write_snapshot(&mut self, dom: &Dom) -> Result<()> {
        self.file()?;
        let Some((prev, _)) = self.recent_frames().next().filter(|_| dom.seq() == self.last_seq) else {
            return fail(Errc::InvalidArgument, format!("the DOM is at seq {}, the journal at seq {}", dom.seq(), self.last_seq));
        };
        if self.snapshots.last().is_some_and(|s| s.seq == self.last_seq) { return Ok(()); }
        self.sync()?;
        let snapshot = Snapshot::write(&self.dir, dom, self.end, prev)?;
        self.snapshots.push(snapshot);
        self.snapshot_retry_at = 0;
        self.snapshot_sync_warned = false;
        while self.snapshots.len() > self.options.keep_snapshots.max(1) {
            let old = self.snapshots.remove(0);
            match fs::remove_file(&old.path) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e).with_context(|| old.path.display()),
                _ => {}
            }
        }
        Ok(())
    }

    fn load_at(&self, seq: u64) -> Result<Dom> {
        if seq > self.last_seq {
            return fail(Errc::InvalidArgument, format!("seq {seq} is past the last patch {}", self.last_seq));
        }
        let snapshots = self.snapshots.iter().rev().filter(|s| s.seq <= seq);
        let mut loaded = snapshots.filter_map(|s| s.read_dom().and_then(|dom| self.replay(dom, s.offset, seq)).ok());
        loaded.next().map_or_else(|| self.replay(Dom::new(), self.data_start, seq), Ok)
    }

    fn read_lineage(&self) -> Result<SessionLineage> {
        let (mut root, mut lineage, offset, seq) = self.snapshots.iter().rev().find_map(|snapshot| {
            let (root, lineage) = snapshot.read_lineage().ok()?;
            Some((root, lineage, snapshot.offset, snapshot.seq))
        }).unwrap_or((None, SessionLineage::default(), self.data_start, 0));
        for patch in Patches::new(&self.path, offset, self.end, seq + 1)? {
            let patch = patch?;
            match patch.op {
                omgui_core::Op::Insert { parent: NodeId::DOCUMENT, attrs, .. } => {
                    root = Some(patch.node);
                    lineage = SessionLineage::default();
                    set_lineage(&mut lineage, attr::PARENT_SESSION, attrs.get(attr::PARENT_SESSION));
                    set_lineage(&mut lineage, attr::FORKED_AT, attrs.get(attr::FORKED_AT));
                }
                omgui_core::Op::Set { name, value } if root == Some(patch.node) => {
                    set_lineage(&mut lineage, &name, value.as_ref());
                }
                omgui_core::Op::Remove if root == Some(patch.node) => {
                    root = None;
                    lineage = SessionLineage::default();
                }
                _ => {}
            }
        }
        Ok(lineage)
    }

    fn replay(&self, mut dom: Dom, offset: u64, target: u64) -> Result<Dom> {
        let mut reader = Patches::new(&self.path, offset, self.end, dom.seq() + 1)?;
        while dom.seq() < target {
            let patch = reader.expect(target)?;
            dom.apply(&patch).with_context(|| format!("replaying patch {}", patch.seq))?;
        }
        Ok(dom)
    }

    fn reader_at(&self, seq: u64) -> Result<Patches> {
        if seq > self.last_seq + 1 {
            return fail(Errc::InvalidArgument, format!("seq {seq} is past the last patch {}", self.last_seq));
        }
        let (offset, next) = if seq == self.last_seq + 1 {
            (self.end, seq)
        } else if let Some(frame) = self.recent_frames().find(|&(_, first)| first <= seq) {
            frame
        } else {
            self.snapshots.iter().rev().find(|s| s.seq < seq).map_or((self.data_start, 1), |s| (s.offset, s.seq + 1))
        };
        let mut reader = Patches::new(&self.path, offset, self.end, next)?;
        while reader.next_seq < seq { reader.expect(seq)?; }
        Ok(reader)
    }
}

fn set_lineage(lineage: &mut SessionLineage, name: &str, value: Option<&Value>) {
    match name {
        attr::PARENT_SESSION => lineage.parent = value.and_then(Value::as_str).map(str::to_owned),
        attr::FORKED_AT => lineage.forked_at = value.and_then(Value::as_int).and_then(|seq| u64::try_from(seq).ok()),
        _ => {}
    }
}

fn parent_of(header: &Header, path: &Path) -> Result<Option<Parent>> {
    match (&header.parent_session, header.forked_at) {
        (Some(session_id), Some(forked_at)) => Ok(Some(Parent { session_id: session_id.clone(), forked_at })),
        (None, None) => Ok(None),
        _ => fail(Errc::Corrupt, format!("{}: header is corrupt", path.display())),
    }
}

fn recover(dir: &Path, options: JournalOptions) -> Result<(Header, u64, Inner)> {
    let path = dir.join(JOURNAL_FILE);
    recover_at(dir, options, read_header(&path)?)
}

fn recover_at(dir: &Path, options: JournalOptions, sample: (Header, u32, u64, u64)) -> Result<(Header, u64, Inner)> {
    let path = dir.join(JOURNAL_FILE);
    let (header, version, data_start, file_len) = sample;
    let mut inner = Inner::new(dir, options, data_start);
    inner.version = version;
    let mut latest = None;
    for s in Snapshot::list(dir)? {
        let mut probe = Patches::new(&path, s.prev_offset, file_len, s.seq)?;
        if (data_start..file_len).contains(&s.prev_offset)
            && let Ok(Frame::Whole { len, batch }) = probe.read()
            && probe.accept(len, batch, None).is_ok()
            && probe.offset == s.offset && probe.finish_frame() == s.seq
        {
            latest = Some((probe.record, s.offset, s.seq));
            inner.snapshots.push(s);
        }
    }
    if let Some((record, end, seq)) = latest { inner.record_frame(record, end, seq); }
    Patches::new(&path, inner.end, file_len, inner.last_seq + 1)?.scan(&mut inner)?;
    Ok((header, file_len, inner))
}

fn validate_session_id(id: &str) -> Result<()> {
    let safe = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.');
    if (1..=128).contains(&id.len()) && !id.starts_with('.') && id.bytes().all(safe) { return Ok(()); }
    fail(Errc::InvalidArgument, format!("session id {id:?} must be 1 to 128 ASCII letters, digits, '-', '_' or '.', and not start with '.'"))
}

// This stable lock lives outside the directory being renamed. Windows requires all
// handles inside the staged directory to close before it can be published.
enum NamespaceLock { Shared, Exclusive }

fn publication_gate(root: &Path, mode: NamespaceLock) -> Result<File> {
    let path = root.join(PUBLICATION_LOCK);
    let gate = OpenOptions::new().read(true).write(true).create(true).truncate(false).open(&path).with_context(|| path.display())?;
    match mode {
        NamespaceLock::Shared => gate.lock_shared(),
        NamespaceLock::Exclusive => gate.lock(),
    }.with_context(|| path.display())?;
    Ok(gate)
}

fn publish_directory(staged: &Path, dir: &Path, take_ownership: impl FnOnce() -> Result<Journal>) -> Result<Journal> {
    let root = dir.parent().unwrap_or(Path::new("."));
    let _gate = publication_gate(root, NamespaceLock::Exclusive)?;
    if dir.exists() {
        return fail(Errc::AlreadyExists, format!("session at {} already exists", dir.display()));
    }
    fs::rename(staged, dir).with_context(|| dir.display())?;
    let owned = take_ownership().and_then(|journal| {
        sync_dir(root).with_context(|| root.display())?;
        Ok(journal)
    });
    if owned.is_err() {
        fs::rename(dir, staged).with_context(|| dir.display())?;
        sync_dir(root).with_context(|| root.display())?;
    }
    owned
}

fn lock(dir: &Path) -> Result<File> {
    let path = dir.join("lock");
    let file = OpenOptions::new().create(true).truncate(false).write(true).open(&path).with_context(|| path.display())?;
    let deadline = Instant::now() + LOCK_WAIT;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(fs::TryLockError::WouldBlock) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(5)),
            Err(fs::TryLockError::WouldBlock) => return fail(Errc::Locked, format!("session at {} is open in another journal", dir.display())),
            Err(fs::TryLockError::Error(e)) => return Err(e).with_context(|| path.display()),
        }
    }
}

fn truncate_file(path: &Path, len: u64) -> io::Result<()> {
    let file = OpenOptions::new().write(true).open(path)?;
    file.set_len(len)?;
    file.sync_all()
}

/// A new journal outside the store's namespace until its caller admits it.
pub struct StagedJournal {
    staging: tempfile::TempDir,
    journal: Arc<Journal>,
    published: bool,
}

impl StagedJournal {
    pub fn journal(&self) -> &Arc<Journal> { &self.journal }

    pub fn publish(mut self) -> Result<Arc<Journal>> {
        let dir = self.staging.path().with_file_name(self.journal.session_id());
        // Keep the sink usable across publication. Closing the underlying files
        // also permits the directory rename on Windows.
        let mut inner = self.journal.inner.locked();
        inner.sync()?;
        inner.files = None;
        let mut owned = publish_directory(&inner.dir, &dir, || Journal::open(&dir, inner.options.clone(), lock(&dir)?))?;
        *inner = std::mem::take(owned.inner.get_mut().unwrap_or_else(PoisonError::into_inner));
        drop(inner);
        self.published = true;
        Ok(self.journal.clone())
    }
}

impl Drop for StagedJournal {
    fn drop(&mut self) {
        if !self.published { self.journal.inner.locked().files = None; }
    }
}

#[derive(Clone, Debug)]
pub struct Store {
    root: PathBuf,
    options: JournalOptions,
}

impl Store {
    pub fn new(root: impl Into<PathBuf>, options: JournalOptions) -> Result<Self> {
        let root = root.into();
        fs::create_dir_all(&root).with_context(|| root.display())?;
        Ok(Self { root, options })
    }

    pub fn with_root(&self, root: &Path) -> Result<Self> { Self::new(root, self.options.clone()) }
    pub fn root(&self) -> &Path { &self.root }

    pub fn fingerprint(&self, id: &str) -> Result<JournalFingerprint> {
        validate_session_id(id)?;
        let path = self.root.join(id).join(JOURNAL_FILE);
        let metadata = fs::metadata(&path).with_context(|| path.display())?;
        if !metadata.is_file() { return fail(Errc::NotFound, format!("session {id} doesn't exist")); }
        JournalFingerprint::new(&metadata).with_context(|| path.display())
    }

    /// Enumerate journal files without opening them or creating the store.
    pub fn fingerprints(root: &Path) -> Result<HashMap<String, JournalFingerprint>> {
        let mut files = HashMap::new();
        let entries = match fs::read_dir(root) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(files),
            Err(error) => return Err(error).with_context(|| root.display()),
        };
        for entry in entries {
            let entry = entry.with_context(|| root.display())?;
            let Ok(id) = entry.file_name().into_string() else { continue };
            if validate_session_id(&id).is_err() { continue; }
            let path = entry.path().join(JOURNAL_FILE);
            if let Ok(metadata) = fs::metadata(&path)
                && metadata.is_file()
            {
                files.insert(id, JournalFingerprint::new(&metadata).with_context(|| path.display())?);
            }
        }
        Ok(files)
    }

    fn dir(&self, id: &str) -> Result<PathBuf> {
        validate_session_id(id)?;
        let dir = self.root.join(id);
        if dir.join(JOURNAL_FILE).is_file() { Ok(dir) } else { fail(Errc::NotFound, format!("session {id} doesn't exist")) }
    }

    pub fn list(&self) -> Result<Vec<Listing>> {
        let mut out = Vec::new();
        for entry in fs::read_dir(&self.root).with_context(|| self.root.display())? {
            let dir = entry.with_context(|| self.root.display())?.path();
            if dir.join(JOURNAL_FILE).is_file() {
                let id = dir.file_name().unwrap_or_default().to_string_lossy().into_owned();
                out.push(self.info(&dir).map_or_else(|error| Listing::Unreadable { id, error }, Listing::Session));
            }
        }
        out.sort_by_cached_key(|l| match l {
            Listing::Session(info) => info.id.clone(),
            Listing::Unreadable { id, .. } => id.clone(),
        });
        Ok(out)
    }

    fn sample<T>(&self, dir: &Path, read: impl FnOnce((Header, u32, u64, u64)) -> Result<T>) -> Result<T> {
        let path = dir.join(JOURNAL_FILE);
        let sample = read_header(&path)?;
        let gate_path = dir.join(BATCH_LOCK);
        let (sample, _gate) = match File::open(&gate_path) {
            Ok(gate) => {
                gate.lock_shared().with_context(|| gate_path.display())?;
                (read_header(&path)?, Some(gate))
            }
            // The sampled length predates the first batch, which creates the gate
            // before changing the journal. The existing prefix remains readable.
            Err(error) if error.kind() == io::ErrorKind::NotFound => (sample, None),
            Err(error) => return Err(error).with_context(|| gate_path.display()),
        };
        read(sample)
    }

    fn view<T>(&self, dir: &Path, read: impl FnOnce(Header, Inner) -> Result<T>) -> Result<T> {
        self.sample(dir, |sample| {
            let (header, _, inner) = recover_at(dir, self.options.clone(), sample)?;
            read(header, inner)
        })
    }

    fn info(&self, dir: &Path) -> Result<SessionInfo> {
        self.view(dir, |header, inner| {
            Ok(SessionInfo { parent: parent_of(&header, &inner.path)?, id: header.session_id, last_seq: inner.last_seq })
        })
    }

    pub fn inspect(&self, id: &str) -> Result<SessionInfo> { self.info(&self.dir(id)?) }
    pub fn create(&self, id: &str) -> Result<Journal> {
        let header = Header { session_id: id.to_owned(), parent_session: None, forked_at: None };
        Journal::create(&self.root.join(id), header, self.options.clone())
    }

    pub fn stage(&self, id: &str) -> Result<StagedJournal> {
        validate_session_id(id)?;
        let dir = self.root.join(id);
        if dir.try_exists().with_context(|| dir.display())? {
            return fail(Errc::AlreadyExists, format!("session {id} already exists"));
        }
        // Store only lists its immediate children. An interrupted creation is
        // never mistaken for history, even by a reader in another runtime.
        let staging = tempfile::Builder::new().prefix(".start-").tempdir_in(&self.root)
            .with_context(|| self.root.display())?;
        let header = Header { session_id: id.to_owned(), parent_session: None, forked_at: None };
        let journal = Journal::create(&staging.path().join(id), header, self.options.clone())?;
        Ok(StagedJournal { staging, journal: Arc::new(journal), published: false })
    }

    pub fn open(&self, id: &str) -> Result<Journal> {
        let gate = publication_gate(&self.root, NamespaceLock::Shared)?;
        let dir = self.dir(id)?;
        let writer = lock(&dir)?;
        drop(gate);
        Journal::open(&dir, self.options.clone(), writer)
    }
    pub fn read(&self, id: &str) -> Result<Dom> {
        self.view(&self.dir(id)?, |_, inner| inner.load_at(inner.last_seq))
    }

    pub fn read_with_lineage(&self, id: &str) -> Result<(Dom, SessionLineage)> {
        self.view(&self.dir(id)?, |header, inner| {
            let parent = parent_of(&header, &inner.path)?;
            let dom = inner.load_at(inner.last_seq)?;
            let lineage = parent.map_or_else(|| SessionLineage::from_dom(&dom), SessionLineage::from);
            Ok((dom, lineage))
        })
    }

    pub fn session_lineage(&self, id: &str) -> Result<SessionLineage> {
        let dir = self.dir(id)?;
        self.sample(&dir, |sample| {
            if let Some(parent) = parent_of(&sample.0, &dir.join(JOURNAL_FILE))? {
                return Ok(parent.into());
            }
            // Delegated and imported journals can record lineage only as root attributes.
            let (_, _, inner) = recover_at(&dir, self.options.clone(), sample)?;
            inner.read_lineage()
        })
    }

    /// Read the valid prefix without opening an exclusive writer or repairing the journal.
    pub fn visit_patches(&self, id: &str, mut visit: impl FnMut(&Patch)) -> Result<()> {
        self.view(&self.dir(id)?, |_, inner| {
            for patch in inner.reader_at(1)? { visit(&patch?); }
            Ok(())
        })
    }

    pub fn delete(&self, id: &str) -> Result<()> {
        // Keep the name reserved while closing the child lock for Windows removal.
        let _gate = publication_gate(&self.root, NamespaceLock::Exclusive)?;
        let dir = self.dir(id)?;
        drop(lock(&dir)?);
        fs::remove_dir_all(&dir).with_context(|| dir.display())
    }
}

#[cfg(test)]
mod publication_tests;
