//! A session directory: `journal.loaj` (magic, version, header record, then one `[len u32][crc32][proto::Patch]`
//! record per patch, LE), `snap-<seq>.loas` DOM snapshots, and a `lock` held while a [`Journal`] is open.

use crate::bus::Persist;
use crate::proto;
use loa_core::{Dom, Draft, Patch, Value, attr, now_ms};
use loa_util::LockExt;
use loa_util::error::{Context, Errc, Error, Result, fail};
use loa_util::fs::sync_dir;
use prost::Message as _;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

const JOURNAL_FILE: &str = "journal.loaj";
const MAGIC: [u8; 8] = *b"LOAJRNL\0";
const SNAP_MAGIC: [u8; 8] = *b"LOASNAP\0";
const VERSION: u32 = 1;
/// Snapshot header: preamble, seq, next record offset, record-at-seq offset, body len, body crc, header crc.
const SNAP_HEADER: usize = 52;
const PREAMBLE: usize = 12;
const RECORD_HEADER: u64 = 8;
const MAX_PAYLOAD: u32 = 1 << 28;
const MAX_HEADER: u64 = 64 * 1024;
/// Appends are fsynced once this many are pending, or when an append finds the oldest this old.
const SYNC_PATCHES: usize = 64;
const SYNC_DELAY: Duration = Duration::from_millis(200);
/// How long a held lock is retried: a forked child holds copies until it execs.
const LOCK_WAIT: Duration = Duration::from_millis(100);

#[derive(Clone, PartialEq, prost::Message)]
struct Header {
    #[prost(string, tag = "1")] session_id: String,
    #[prost(string, optional, tag = "2")] parent_session: Option<String>,
    #[prost(uint64, optional, tag = "3")] forked_at: Option<u64>,
}

/// The session a fork was made from, and the last source patch it shares.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Parent {
    pub session_id: String,
    pub forked_at: u64,
}

/// Snapshot cadence: every `snapshot_every` patches (0 never), keeping the newest `keep_snapshots` (at least 1).
#[derive(Clone, Debug)]
pub struct JournalOptions {
    pub snapshot_every: u64,
    pub keep_snapshots: usize,
}

impl Default for JournalOptions {
    fn default() -> Self { Self { snapshot_every: 1000, keep_snapshots: 2 } }
}

/// A session directory read without opening it for writing; `last_seq` excludes a torn tail.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionInfo {
    pub id: String,
    pub parent: Option<Parent>,
    pub last_seq: u64,
}

/// One entry of [`Store::list`]: a session, or a directory whose journal can't be read.
#[derive(Debug)]
pub enum Listing {
    Session(SessionInfo),
    Unreadable { id: String, error: Error },
}

fn le32(b: &[u8], i: usize) -> u32 { u32::from_le_bytes(b[i..i + 4].try_into().expect("4 bytes")) }
fn le64(b: &[u8], i: usize) -> u64 { u64::from_le_bytes(b[i..i + 8].try_into().expect("8 bytes")) }

fn preamble(magic: [u8; 8]) -> Vec<u8> { magic.iter().copied().chain(VERSION.to_le_bytes()).collect() }
fn corrupt(path: &Path, offset: u64, reason: impl std::fmt::Display) -> Error {
    Error::new(Errc::Corrupt, format!("{}: corrupt record at byte {offset}: {reason}", path.display()))
}

/// Appends `msg` to `buf` as one record.
fn put(buf: &mut Vec<u8>, msg: &impl prost::Message) -> Result<()> {
    let start = buf.len();
    let body = start + RECORD_HEADER as usize;
    buf.resize(body, 0);
    msg.encode(buf).expect("a Vec never runs out of room");
    let len = buf.len() - body;
    let Some(len32) = u32::try_from(len).ok().filter(|l| *l <= MAX_PAYLOAD) else {
        buf.truncate(start);
        return fail(Errc::InvalidArgument, format!("encoded patch takes {len} bytes, more than a record holds"));
    };
    let crc = crc32fast::hash(&buf[body..]);
    buf[start..start + 4].copy_from_slice(&len32.to_le_bytes());
    buf[start + 4..body].copy_from_slice(&crc.to_le_bytes());
    Ok(())
}

enum Frame {
    Whole(u32),
    Short,
    BadLen(u32),
    BadCrc(u32),
}

/// Reads one record that must end within `room` bytes, its payload into `buf`.
fn read_frame(r: &mut impl Read, room: u64, buf: &mut Vec<u8>) -> io::Result<Frame> {
    if room < RECORD_HEADER { return Ok(Frame::Short); }
    let mut h = [0; RECORD_HEADER as usize];
    r.read_exact(&mut h)?;
    let len = le32(&h, 0);
    if RECORD_HEADER + u64::from(len) > room { return Ok(Frame::Short); }
    if len == 0 || len > MAX_PAYLOAD { return Ok(Frame::BadLen(len)); }
    buf.resize(len as usize, 0);
    r.read_exact(buf)?;
    Ok(if crc32fast::hash(buf) == le32(&h, 4) { Frame::Whole(len) } else { Frame::BadCrc(len) })
}

/// Reads the journal header; returns it, the offset of the first record and the file length.
fn read_header(path: &Path) -> Result<(Header, u64, u64)> {
    let mut file = File::open(path).with_context(|| path.display())?;
    let file_len = file.metadata().with_context(|| path.display())?.len();
    let mut fixed = [0u8; PREAMBLE];
    if file_len < PREAMBLE as u64 + RECORD_HEADER || file.read_exact(&mut fixed).is_err() || fixed[..8] != MAGIC {
        return fail(Errc::Corrupt, format!("{} is not a journal", path.display()));
    }
    if le32(&fixed, 8) != VERSION {
        let found = le32(&fixed, 8);
        return fail(Errc::Unsupported, format!("{} uses journal format {found}, this build reads {VERSION}", path.display()));
    }
    let mut buf = Vec::new();
    let room = (file_len - PREAMBLE as u64).min(RECORD_HEADER + MAX_HEADER);
    let header = match read_frame(&mut file, room, &mut buf) {
        Ok(Frame::Whole(len)) => Header::decode(buf.as_slice()).ok().map(|h| (h, len)),
        _ => None,
    };
    let (header, len) = header.ok_or_else(|| Error::new(Errc::Corrupt, format!("{}: header is corrupt", path.display())))?;
    Ok((header, PREAMBLE as u64 + RECORD_HEADER + u64::from(len), file_len))
}

/// Patches read forward from a record boundary, in order. Stops after the first error.
pub struct Patches {
    path: PathBuf,
    reader: BufReader<File>,
    offset: u64,
    end: u64,
    next_seq: u64,
    buf: Vec<u8>,
}

impl Patches {
    fn new(path: &Path, offset: u64, end: u64, next_seq: u64) -> Result<Self> {
        let mut file = File::open(path).with_context(|| path.display())?;
        file.seek(SeekFrom::Start(offset)).with_context(|| path.display())?;
        let reader = BufReader::with_capacity(64 * 1024, file);
        Ok(Self { path: path.to_owned(), reader, offset, end, next_seq, buf: Vec::new() })
    }

    fn corrupt(&self, reason: impl std::fmt::Display) -> Error { corrupt(&self.path, self.offset, reason) }
    fn read(&mut self) -> Result<Frame> {
        read_frame(&mut self.reader, self.end - self.offset, &mut self.buf).with_context(|| self.path.display())
    }

    fn accept(&mut self, len: u32) -> Result<Patch> {
        let patch: Patch = proto::decode::<proto::Patch, _>(&self.buf).map_err(|e| self.corrupt(e))?;
        if patch.seq != self.next_seq {
            return Err(self.corrupt(format!("expected seq {}, found {}", self.next_seq, patch.seq)));
        }
        self.offset += RECORD_HEADER + u64::from(len);
        self.next_seq += 1;
        Ok(patch)
    }

    fn next_patch(&mut self) -> Result<Option<Patch>> {
        if self.offset >= self.end { return Ok(None); }
        match self.read()? {
            Frame::Whole(len) => self.accept(len).map(Some),
            Frame::Short => Err(self.corrupt("record runs past the end")),
            Frame::BadLen(len) => Err(self.corrupt(format!("bad record length {len}"))),
            Frame::BadCrc(_) => Err(self.corrupt("checksum mismatch")),
        }
    }

    fn expect(&mut self, target: u64) -> Result<Patch> {
        self.next_patch()?.ok_or_else(|| self.corrupt(format!("journal ends before seq {target}")))
    }

    /// Checks records to the end, stopping at a torn tail (a record running past the end or followed by zeros).
    fn scan(mut self, inner: &mut Inner) -> Result<()> {
        while self.offset < self.end {
            let off = self.offset;
            // A bad length tells nothing about where the record ends, so zeros must follow its start.
            let (tail_from, reason) = match self.read()? {
                Frame::Whole(len) => {
                    let patch = self.accept(len)?;
                    (inner.end, inner.last_seq, inner.last_record) = (self.offset, patch.seq, Some(off));
                    continue;
                }
                Frame::Short => return Ok(()),
                Frame::BadLen(len) => (off, format!("bad record length {len}")),
                Frame::BadCrc(len) => (off + RECORD_HEADER + u64::from(len), "checksum mismatch".into()),
            };
            let mut rest = File::open(&self.path).with_context(|| self.path.display())?;
            rest.seek(SeekFrom::Start(tail_from)).with_context(|| self.path.display())?;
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

/// A snapshot header: `offset` is the record after `seq`, `prev_offset` the record at it.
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
    /// Every snapshot in `dir` with a valid header, oldest first; anything else is skipped.
    fn list(dir: &Path) -> Result<Vec<Snapshot>> {
        let mut out = Vec::new();
        for entry in fs::read_dir(dir).with_context(|| dir.display())? {
            let path = entry.with_context(|| dir.display())?.path();
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
            let seq = name.strip_prefix("snap-").and_then(|s| s.strip_suffix(".loas"));
            let mut h = [0u8; SNAP_HEADER];
            if seq.is_none_or(|s| s.parse::<u64>().is_err())
                || File::open(&path).and_then(|mut f| f.read_exact(&mut h)).is_err()
                || h[..PREAMBLE] != preamble(SNAP_MAGIC)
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

    fn read_dom(&self) -> Result<Dom> {
        let bad = |reason| Error::new(Errc::Corrupt, format!("{}: {reason}", self.path.display()));
        let file = fs::read(&self.path).with_context(|| self.path.display())?;
        let body = file.get(SNAP_HEADER..).filter(|b| b.len() as u64 == self.body_len);
        let body = body.ok_or_else(|| bad("body length doesn't match the file"))?;
        if crc32fast::hash(body) != self.body_crc { return Err(bad("body checksum mismatch")); }
        let dom: Dom = proto::decode::<proto::Dom, _>(body)?;
        if dom.seq() != self.seq { return Err(bad("body seq differs from header")); }
        Ok(dom)
    }

    /// Writes `dom` as the snapshot at its seq: temp file, fsync, rename, directory fsync.
    fn write(dir: &Path, dom: &Dom, offset: u64, prev_offset: u64) -> Result<Snapshot> {
        let body = proto::Dom::from(dom).encode_to_vec();
        let (seq, body_len, body_crc) = (dom.seq(), body.len() as u64, crc32fast::hash(&body));
        let mut buf = preamble(SNAP_MAGIC);
        [seq, offset, prev_offset, body_len].iter().for_each(|field| buf.extend(field.to_le_bytes()));
        buf.extend(body_crc.to_le_bytes());
        buf.extend(crc32fast::hash(&buf).to_le_bytes());
        buf.extend(body);
        let path = dir.join(format!("snap-{seq:020}.loas"));
        loa_util::fs::write_atomic(&path, &buf, None).with_context(|| path.display())?;
        Ok(Snapshot { path, seq, offset, prev_offset, body_len, body_crc })
    }
}

/// One session's journal, holding its lock until closed. Appends reach the OS at once and are fsynced in batches.
pub struct Journal {
    session_id: String,
    parent: Option<Parent>,
    inner: Mutex<Inner>,
}

/// `files` (journal, lock) is `None` once closed; `damaged` when a failed write couldn't be cut off.
#[derive(Default)]
struct Inner {
    dir: PathBuf,
    path: PathBuf,
    files: Option<(File, File)>,
    options: JournalOptions,
    data_start: u64,
    end: u64,
    last_seq: u64,
    last_record: Option<u64>,
    snapshots: Vec<Snapshot>,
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
        if let Err(e) = fs::create_dir(dir) {
            return match e.kind() {
                io::ErrorKind::AlreadyExists => fail(Errc::AlreadyExists, format!("session {} already exists", header.session_id)),
                _ => Err(e).with_context(|| dir.display()),
            };
        }
        let lock = lock(dir)?;
        let path = dir.join(JOURNAL_FILE);
        let mut bytes = preamble(MAGIC);
        put(&mut bytes, &header)?;
        let mut file = OpenOptions::new().read(true).append(true).create_new(true).open(&path).with_context(|| path.display())?;
        file.write_all(&bytes).with_context(|| path.display())?;
        file.sync_all().with_context(|| path.display())?;
        sync_dir(dir).with_context(|| dir.display())?;
        if let Some(root) = dir.parent().filter(|p| !p.as_os_str().is_empty()) { sync_dir(root).with_context(|| root.display())? }
        let data_start = bytes.len() as u64;
        Self::new(header, Inner { files: Some((file, lock)), ..Inner::new(dir, options, data_start) })
    }

    /// Opens the session in `dir` for writing; a torn last record is cut off.
    fn open(dir: &Path, options: JournalOptions) -> Result<Self> {
        let lock = lock(dir)?;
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
    /// The session this one was forked from.
    pub fn parent(&self) -> Option<&Parent> { self.parent.as_ref() }
    /// Sequence of the last appended patch, 0 when empty.
    pub fn last_seq(&self) -> u64 { self.inner.locked().last_seq }
    /// Appends the next patch; its sequence must follow [`Journal::last_seq`].
    pub fn append(&self, patch: &Patch) -> Result<()> { self.inner.locked().append(patch) }
    /// Appends a patch already applied to `dom`, then snapshots `dom` when one is due.
    pub fn append_applied(&self, patch: &Patch, dom: &Dom) -> Result<()> {
        if dom.seq() != patch.seq {
            return fail(Errc::InvalidArgument, format!("the DOM is at seq {}, the patch at seq {}", dom.seq(), patch.seq));
        }
        let mut inner = self.inner.locked();
        inner.append(patch)?;
        inner.snapshot_if_due(dom)
    }

    /// Writes `dom`, which must be at [`Journal::last_seq`], as a snapshot.
    pub fn write_snapshot(&self, dom: &Dom) -> Result<()> { self.inner.locked().write_snapshot(dom) }
    /// Fsyncs every pending append.
    pub fn sync(&self) -> Result<()> { self.inner.locked().sync() }
    /// Syncs and releases the file and the session lock; later calls fail with [`Errc::Closed`].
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

    /// Patches from `from_seq` (1 when 0) to the current end, read from disk without the lock.
    pub fn patches(&self, from_seq: u64) -> Result<Patches> { self.live()?.reader_at(from_seq.max(1)) }
    /// The DOM after the last patch.
    pub fn load(&self) -> Result<Dom> { self.live().and_then(|inner| inner.load_at(inner.last_seq)) }
    /// The DOM after patch `seq`: the newest good snapshot before it plus a replay, else a full replay.
    pub fn load_at(&self, seq: u64) -> Result<Dom> { self.live()?.load_at(seq) }

    /// Copies patches `1..=at_seq` into sibling session `new_session_id`, linked to this one in header and root.
    pub fn fork(&self, at_seq: u64, new_session_id: &str) -> Result<Journal> {
        validate_session_id(new_session_id)?;
        let src = self.live()?;
        let mut dom = src.load_at(at_seq)?;
        let (at_record, cut) = match at_seq {
            0 => (None, src.data_start),
            _ => {
                let mut at = src.reader_at(at_seq)?;
                (Some(at.offset), at.expect(at_seq).map(|_| at.offset)?)
            }
        };
        let dir = src.dir.parent().unwrap_or(Path::new("")).join(new_session_id);
        let parent_session = Some(self.session_id.clone());
        let header = Header { session_id: new_session_id.to_owned(), parent_session, forked_at: Some(at_seq) };
        let fork = Self::create(&dir, header, src.options.clone())?;
        let filled = (|| {
            let mut out = fork.inner.locked();
            let len = cut - src.data_start;
            let mut file = File::open(&src.path).with_context(|| src.path.display())?;
            file.seek(SeekFrom::Start(src.data_start)).with_context(|| src.path.display())?;
            let copied = io::copy(&mut file.take(len), out.file()?).with_context(|| out.path.display())?;
            if copied != len {
                return Err(corrupt(&src.path, src.data_start + copied, "journal shrank while forking"));
            }
            let (from, to) = (src.data_start, out.data_start);
            let shift = move |offset: u64| offset - from + to;
            (out.end, out.last_seq, out.last_record, out.pending) = (shift(cut), at_seq, at_record.map(shift), 1);
            if let Some(root) = dom.root().map(|n| n.id) {
                let drafts = [
                    Draft::set(root, attr::ID, new_session_id),
                    Draft::set(root, attr::PARENT_SESSION, self.session_id.as_str()),
                    Draft::set(root, attr::FORKED_AT, Value::Int(i64::try_from(at_seq).unwrap_or(i64::MAX))),
                ];
                let ts = now_ms();
                for draft in drafts {
                    out.append(&dom.commit(draft, ts)?)?;
                }
            }
            if out.last_seq > 0 { out.write_snapshot(&dom) } else { out.sync() }
        })();
        match filled {
            Ok(()) => Ok(fork),
            Err(e) => {
                // Leave no half made session behind.
                drop(fork);
                let _ = fs::remove_dir_all(&dir);
                Err(e)
            }
        }
    }
}

impl Drop for Journal {
    // Best effort; callers that need to know call `sync` first.
    fn drop(&mut self) { let _ = self.inner.get_mut().unwrap_or_else(PoisonError::into_inner).sync(); }
}

impl Persist for Arc<Journal> {
    fn append(&mut self, patch: &Patch) -> Result<()> { Journal::append(self, patch) }
    fn applied(&mut self, dom: &Dom) {
        // The patch is journaled; a failed snapshot only means a longer replay, and is retried.
        let _ = self.inner.locked().snapshot_if_due(dom);
    }
}

impl Inner {
    fn new(dir: &Path, options: JournalOptions, data_start: u64) -> Self {
        let (dir, path) = (dir.to_owned(), dir.join(JOURNAL_FILE));
        Self { dir, path, options, data_start, end: data_start, ..Self::default() }
    }

    fn file(&mut self) -> Result<&mut File> {
        match &mut self.files {
            Some((file, _)) => Ok(file),
            None => fail(Errc::Closed, "the session's journal was closed"),
        }
    }

    fn append(&mut self, patch: &Patch) -> Result<()> {
        self.file()?;
        if self.damaged {
            return Err(corrupt(&self.path, self.end, "an earlier failed write left a partial record; reopen the journal"));
        }
        if patch.seq != self.last_seq + 1 {
            return fail(Errc::Conflict, format!("patch seq {} doesn't follow seq {}", patch.seq, self.last_seq));
        }
        let mut buf = std::mem::take(&mut self.buf);
        buf.clear();
        let written = put(&mut buf, &proto::Patch::from(patch)).and_then(|()| Ok(self.file()?.write_all(&buf)?));
        let len = buf.len() as u64;
        self.buf = buf;
        if let Err(e) = written {
            // Cut a partial record; if that fails, later appends would turn a torn tail into damage.
            self.damaged = truncate_file(&self.path, self.end).is_err();
            return Err(e).with_context(|| self.path.display());
        }
        (self.last_record, self.end, self.last_seq) = (Some(self.end), self.end + len, patch.seq);
        self.pending += 1;
        let oldest = *self.oldest.get_or_insert_with(Instant::now);
        if self.pending >= SYNC_PATCHES || oldest.elapsed() >= SYNC_DELAY { self.sync() } else { Ok(()) }
    }

    fn sync(&mut self) -> Result<()> {
        if self.pending > 0 {
            self.file()?.sync_data().with_context(|| self.path.display())?;
            (self.pending, self.oldest) = (0, None);
        }
        Ok(())
    }

    fn snapshot_if_due(&mut self, dom: &Dom) -> Result<()> {
        let every = self.options.snapshot_every;
        let last = self.snapshots.last().map_or(0, |s| s.seq);
        if every > 0 && self.last_seq - last >= every { self.write_snapshot(dom) } else { Ok(()) }
    }

    /// Syncs first, so a snapshot never covers patches that could still be lost.
    fn write_snapshot(&mut self, dom: &Dom) -> Result<()> {
        self.file()?;
        let Some(prev) = self.last_record.filter(|_| dom.seq() == self.last_seq) else {
            return fail(Errc::InvalidArgument, format!("the DOM is at seq {}, the journal at seq {}", dom.seq(), self.last_seq));
        };
        if self.snapshots.last().is_some_and(|s| s.seq == self.last_seq) { return Ok(()); }
        self.sync()?;
        let snapshot = Snapshot::write(&self.dir, dom, self.end, prev)?;
        self.snapshots.push(snapshot);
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

    fn replay(&self, mut dom: Dom, offset: u64, target: u64) -> Result<Dom> {
        let mut reader = Patches::new(&self.path, offset, self.end, dom.seq() + 1)?;
        while dom.seq() < target {
            let patch = reader.expect(target)?;
            dom.apply(&patch).with_context(|| format!("replaying patch {}", patch.seq))?;
        }
        Ok(dom)
    }

    /// A reader at the record with `seq` (the end for `last_seq + 1`), skipping from the nearest anchor.
    fn reader_at(&self, seq: u64) -> Result<Patches> {
        if seq > self.last_seq + 1 {
            return fail(Errc::InvalidArgument, format!("seq {seq} is past the last patch {}", self.last_seq));
        }
        let (offset, next) = match self.last_record {
            _ if seq == self.last_seq + 1 => (self.end, seq),
            Some(offset) if seq == self.last_seq => (offset, seq),
            _ => self.snapshots.iter().rev().find(|s| s.seq < seq).map_or((self.data_start, 1), |s| (s.offset, s.seq + 1)),
        };
        let mut reader = Patches::new(&self.path, offset, self.end, next)?;
        while reader.next_seq < seq { reader.expect(seq)?; }
        Ok(reader)
    }
}

fn parent_of(header: &Header, path: &Path) -> Result<Option<Parent>> {
    match (&header.parent_session, header.forked_at) {
        (Some(session_id), Some(forked_at)) => Ok(Some(Parent { session_id: session_id.clone(), forked_at })),
        (None, None) => Ok(None),
        _ => fail(Errc::Corrupt, format!("{}: header is corrupt", path.display())),
    }
}

/// Reads the journal in `dir` without locking or repairing it; returns the header and file length too.
fn recover(dir: &Path, options: JournalOptions) -> Result<(Header, u64, Inner)> {
    let path = dir.join(JOURNAL_FILE);
    let (header, data_start, file_len) = read_header(&path)?;
    let mut inner = Inner::new(dir, options, data_start);
    for s in Snapshot::list(dir)? {
        // A snapshot counts only when the record it follows is there and ends where it resumes.
        let mut probe = Patches::new(&path, s.prev_offset, file_len, s.seq)?;
        if s.prev_offset >= data_start && matches!(probe.next_patch(), Ok(Some(_))) && probe.offset == s.offset {
            (inner.end, inner.last_seq, inner.last_record) = (s.offset, s.seq, Some(s.prev_offset));
            inner.snapshots.push(s);
        }
    }
    Patches::new(&path, inner.end, file_len, inner.last_seq + 1)?.scan(&mut inner)?;
    Ok((header, file_len, inner))
}

fn validate_session_id(id: &str) -> Result<()> {
    let safe = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.');
    if (1..=128).contains(&id.len()) && !id.starts_with('.') && id.bytes().all(safe) { return Ok(()); }
    fail(Errc::InvalidArgument, format!("session id {id:?} must be 1 to 128 ASCII letters, digits, '-', '_' or '.', and not start with '.'"))
}

/// Takes the session's exclusive lock, retrying for [`LOCK_WAIT`].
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

/// Truncates through a dedicated write handle: an append-only one can't `set_len` on Windows.
fn truncate_file(path: &Path, len: u64) -> io::Result<()> {
    let file = OpenOptions::new().write(true).open(path)?;
    file.set_len(len)?;
    file.sync_all()
}

/// The session journals under a root directory, one subdirectory per session.
#[derive(Clone, Debug)]
pub struct Store {
    root: PathBuf,
    options: JournalOptions,
}

impl Store {
    /// A store over `root`, created when missing; `options` apply to every journal.
    pub fn new(root: impl Into<PathBuf>, options: JournalOptions) -> Result<Self> {
        let root = root.into();
        fs::create_dir_all(&root).with_context(|| root.display())?;
        Ok(Self { root, options })
    }

    pub fn with_root(&self, root: &Path) -> Result<Self> { Self::new(root, self.options.clone()) }
    pub fn root(&self) -> &Path { &self.root }

    fn dir(&self, id: &str) -> Result<PathBuf> {
        validate_session_id(id)?;
        let dir = self.root.join(id);
        if dir.join(JOURNAL_FILE).is_file() { Ok(dir) } else { fail(Errc::NotFound, format!("session {id} doesn't exist")) }
    }

    /// Every session, sorted by id, read without repairing anything.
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

    fn info(&self, dir: &Path) -> Result<SessionInfo> {
        let (header, _, inner) = recover(dir, self.options.clone())?;
        Ok(SessionInfo { parent: parent_of(&header, &inner.path)?, id: header.session_id, last_seq: inner.last_seq })
    }

    /// The id, fork link and last sequence of a session, without opening it for writing.
    pub fn inspect(&self, id: &str) -> Result<SessionInfo> { self.info(&self.dir(id)?) }
    pub fn create(&self, id: &str) -> Result<Journal> {
        let header = Header { session_id: id.to_owned(), parent_session: None, forked_at: None };
        Journal::create(&self.root.join(id), header, self.options.clone())
    }

    /// Opens a session for writing, cutting off a torn last record.
    pub fn open(&self, id: &str) -> Result<Journal> { Journal::open(&self.dir(id)?, self.options.clone()) }
    /// The latest complete state, read without the lock or repairs.
    pub fn read(&self, id: &str) -> Result<Dom> {
        let (_, _, inner) = recover(&self.dir(id)?, self.options.clone())?;
        inner.load_at(inner.last_seq)
    }

    /// Deletes a session ([`Errc::Locked`] while open); forks keep their own copy of the shared patches.
    pub fn delete(&self, id: &str) -> Result<()> {
        let dir = self.dir(id)?;
        // Released before removal: some platforms can't delete an open file.
        drop(lock(&dir)?);
        fs::remove_dir_all(&dir).with_context(|| dir.display())
    }
}
