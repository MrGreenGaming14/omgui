use crate::model::ArchiveFormat;
use omgui_util::error::{Context, Errc, Error, Result};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};

/// What an unpacked payload must hold for one archive entry. Executable bits are kept only
/// where `unpack` applies them, so the same archive describes Windows and Unix payloads.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Entry {
    Dir,
    File { len: u64, sha256: [u8; 32], executable: bool },
    Symlink(PathBuf),
}

/// The tree `unpack` would write, read by streaming the archive rather than extracting it.
/// Parents are implied, a later entry replaces an earlier one and a hard link copies its target.
pub(crate) fn expected_tree(format: ArchiveFormat, artifact: &Path) -> Result<BTreeMap<PathBuf, Entry>> {
    let mut tree = BTreeMap::new();
    let mut file = fs::File::open(artifact).context(artifact.display())?;
    let add = |tree: &mut BTreeMap<PathBuf, Entry>, rel: PathBuf, entry: Entry| {
        for parent in rel.ancestors().skip(1).filter(|p| !p.as_os_str().is_empty()) {
            tree.insert(parent.to_owned(), Entry::Dir);
        }
        tree.insert(rel, entry);
    };
    let at = artifact.display();
    match format {
        ArchiveFormat::TarGz | ArchiveFormat::NpmTarball => {
            let strip = usize::from(format == ArchiveFormat::NpmTarball);
            let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(io::BufReader::new(file)));
            for entry in archive.entries().context(&at)? {
                let mut entry = entry.context(&at)?;
                let raw = entry.path().context(&at)?.into_owned();
                let shown = raw.display().to_string();
                let Some(rel) = relative(&raw, strip, &shown)? else { continue };
                let kind = entry.header().entry_type();
                let link = entry.link_name().context(&at)?.map(|t| t.into_owned());
                let link = || link.clone().ok_or_else(|| unsafe_entry(&shown, "link without target"));
                let leaf = if kind.is_dir() {
                    Entry::Dir
                } else if kind.is_symlink() {
                    Entry::Symlink(link()?)
                } else if kind.is_hard_link() {
                    let target = relative(&link()?, strip, &shown)?.ok_or_else(|| unsafe_entry(&shown, "hard link to the archive root"))?;
                    match tree.get(&target) {
                        Some(Entry::File { len, sha256, executable }) => Entry::File { len: *len, sha256: *sha256, executable: *executable },
                        _ => return Err(unsafe_entry(&shown, "hard link target is not a regular file")),
                    }
                } else if kind.is_file() || kind.is_contiguous() {
                    let mode = entry.header().mode().context(&at)?;
                    file_entry(&mut entry, mode, &shown)?
                } else if kind.is_pax_global_extensions() {
                    continue;
                } else {
                    return Err(unsafe_entry(&shown, "unsupported entry type"));
                };
                add(&mut tree, rel, leaf);
            }
        }
        ArchiveFormat::Zip => {
            let zip_err = |e: zip::result::ZipError| Error::new(Errc::Corrupt, format!("archive: {e}"));
            let mut archive = zip::ZipArchive::new(io::BufReader::new(file)).map_err(zip_err)?;
            for index in 0..archive.len() {
                let mut entry = archive.by_index(index).map_err(zip_err)?;
                let shown = entry.name().map_err(zip_err)?.into_owned();
                let Some(rel) = relative(Path::new(&shown), 0, &shown)? else { continue };
                let leaf = if entry.is_dir() {
                    Entry::Dir
                } else if entry.is_symlink() {
                    let mut target = String::new();
                    entry.read_to_string(&mut target).context(&shown)?;
                    Entry::Symlink(target.into())
                } else {
                    let mode = entry.unix_mode().unwrap_or(0o644);
                    file_entry(&mut entry, mode, &shown)?
                };
                add(&mut tree, rel, leaf);
            }
        }
        ArchiveFormat::Raw => {
            let name = artifact.file_name().ok_or_else(|| Error::new(Errc::InvalidArgument, format!("{} has no file name", artifact.display())))?;
            let leaf = file_entry(&mut file, 0o755, &name.to_string_lossy())?;
            add(&mut tree, PathBuf::from(name), leaf);
        }
    }
    Ok(tree)
}

fn file_entry(data: &mut dyn Read, mode: u32, shown: &str) -> Result<Entry> {
    let (mut hasher, mut buf, mut len) = (Sha256::new(), [0u8; 64 * 1024], 0u64);
    loop {
        match data.read(&mut buf).context(shown)? {
            0 => break,
            n => { hasher.update(&buf[..n]); len += n as u64; }
        }
    }
    Ok(Entry::File { len, sha256: hasher.finalize().into(), executable: cfg!(unix) && mode & 0o111 != 0 })
}

pub(crate) fn unpack(format: ArchiveFormat, artifact: &Path, payload: &Path) -> Result<()> {
    fs::create_dir(payload).context(payload.display())?;
    let sink = EntrySink { root: payload.to_owned() };
    let mut file = fs::File::open(artifact).context(artifact.display())?;
    match format {
        ArchiveFormat::TarGz => tar_gz(&sink, file, 0),
        ArchiveFormat::NpmTarball => tar_gz(&sink, file, 1),
        ArchiveFormat::Zip => zip(&sink, file),
        ArchiveFormat::Raw => {
            let name = artifact.file_name().ok_or_else(|| Error::new(Errc::InvalidArgument, format!("{} has no file name", artifact.display())))?;
            sink.file(Path::new(name), &name.to_string_lossy(), &mut file, 0o755)
        }
    }
}

fn tar_gz(sink: &EntrySink, file: fs::File, strip: usize) -> Result<()> {
    let at = sink.root.display();
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(io::BufReader::new(file)));
    for entry in archive.entries().context(&at)? {
        let mut entry = entry.context(&at)?;
        let raw = entry.path().context(&at)?.into_owned();
        let shown = raw.display().to_string();
        let Some(rel) = relative(&raw, strip, &shown)? else { continue };
        let kind = entry.header().entry_type();
        let link = || -> Result<PathBuf> {
            let target = entry.link_name().context(&at)?;
            target.map(|t| t.into_owned()).ok_or_else(|| unsafe_entry(&shown, "link without target"))
        };
        if kind.is_dir() {
            sink.dirs(&rel, &shown)?;
        } else if kind.is_symlink() {
            sink.symlink(&rel, &link()?, &shown)?;
        } else if kind.is_hard_link() {
            let target = relative(&link()?, strip, &shown)?.ok_or_else(|| unsafe_entry(&shown, "hard link to the archive root"))?;
            sink.hard_link(&rel, &target, &shown)?;
        } else if kind.is_file() || kind.is_contiguous() {
            let mode = entry.header().mode().context(&at)?;
            sink.file(&rel, &shown, &mut entry, mode)?;
        } else if !kind.is_pax_global_extensions() {
            return Err(unsafe_entry(&shown, "unsupported entry type"));
        }
    }
    Ok(())
}

fn zip(sink: &EntrySink, file: fs::File) -> Result<()> {
    let zip_err = |e: zip::result::ZipError| Error::new(Errc::Corrupt, format!("archive: {e}"));
    let mut archive = zip::ZipArchive::new(io::BufReader::new(file)).map_err(zip_err)?;
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index).map_err(zip_err)?;
        let shown = entry.name().map_err(zip_err)?.into_owned();
        let Some(rel) = relative(Path::new(&shown), 0, &shown)? else { continue };
        if entry.is_dir() {
            sink.dirs(&rel, &shown)?;
        } else if entry.is_symlink() {
            let mut target = String::new();
            entry.read_to_string(&mut target).context(&shown)?;
            sink.symlink(&rel, Path::new(&target), &shown)?;
        } else {
            let mode = entry.unix_mode().unwrap_or(0o644);
            sink.file(&rel, &shown, &mut entry, mode)?;
        }
    }
    Ok(())
}

fn unsafe_entry(entry: &str, reason: &str) -> Error {
    Error::new(Errc::PermissionDenied, format!("archive entry {entry:?} rejected: {reason}"))
}

fn relative(raw: &Path, strip: usize, shown: &str) -> Result<Option<PathBuf>> {
    let mut out = PathBuf::new();
    for (index, part) in raw.components().filter(|c| *c != Component::CurDir).enumerate() {
        match part {
            Component::Normal(_) if index < strip => {}
            Component::Normal(name) => out.push(name),
            Component::ParentDir => return Err(unsafe_entry(shown, "path contains `..`")),
            _ => return Err(unsafe_entry(shown, "absolute path")),
        }
    }
    Ok((!out.as_os_str().is_empty()).then_some(out))
}

struct EntrySink {
    root: PathBuf,
}

impl EntrySink {
    fn confine(&self, rel: &Path, shown: &str) -> Result<PathBuf> {
        match omgui_util::fs::confine(&self.root, rel) {
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => Err(unsafe_entry(shown, "path leaves the payload")),
            other => other.context(self.root.join(rel).display()),
        }
    }

    fn dirs(&self, rel: &Path, shown: &str) -> Result<PathBuf> {
        let mut parent = self.root.clone();
        for part in rel.components() {
            parent.push(part);
            match fs::symlink_metadata(&parent) {
                Ok(meta) if meta.file_type().is_symlink() => return Err(unsafe_entry(shown, "entry parent is a symlink")),
                Ok(_) => {}
                Err(err) if err.kind() == io::ErrorKind::NotFound => break,
                Err(err) => return Err(err).context(parent.display()),
            }
        }
        let path = self.confine(rel, shown)?;
        fs::create_dir_all(&path).context(path.display())?;
        Ok(path)
    }

    fn leaf(&self, rel: &Path, shown: &str) -> Result<PathBuf> {
        let name = rel.file_name().ok_or_else(|| unsafe_entry(shown, "no file name"))?;
        let dest = self.dirs(rel.parent().unwrap_or(Path::new("")), shown)?.join(name);
        match fs::symlink_metadata(&dest) {
            Ok(meta) if meta.is_dir() => Err(unsafe_entry(shown, "replaces a directory")),
            Ok(_) => fs::remove_file(&dest).context(dest.display()).map(|()| dest),
            Err(_) => Ok(dest),
        }
    }

    fn file(&self, rel: &Path, shown: &str, data: &mut dyn Read, mode: u32) -> Result<()> {
        let dest = self.leaf(rel, shown)?;
        let mut file = fs::OpenOptions::new().write(true).create_new(true).open(&dest).context(dest.display())?;
        io::copy(data, &mut file).context(dest.display())?;
        file.sync_all().context(dest.display())?;
        drop(file);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&dest, fs::Permissions::from_mode((mode & 0o777) | 0o600)).context(dest.display())?;
        }
        #[cfg(not(unix))]
        let _ = mode;
        Ok(())
    }

    fn symlink(&self, rel: &Path, target: &Path, shown: &str) -> Result<()> {
        let mut depth = rel.parent().map_or(0, |p| p.components().count());
        let mut descended = false;
        for part in target.components() {
            match part {
                Component::ParentDir if descended => return Err(unsafe_entry(shown, "symlink target climbs after descending")),
                Component::ParentDir => depth = depth.checked_sub(1).ok_or_else(|| unsafe_entry(shown, "symlink points outside the payload"))?,
                Component::Normal(_) => descended = true,
                Component::CurDir => {}
                _ => return Err(unsafe_entry(shown, "symlink target is absolute")),
            }
        }
        if target.as_os_str().is_empty() {
            return Err(unsafe_entry(shown, "symlink without target"));
        }
        #[cfg_attr(not(unix), expect(unused_variables))]
        let dest = self.leaf(rel, shown)?;
        #[cfg(unix)]
        return std::os::unix::fs::symlink(target, &dest).context(dest.display());
        #[cfg(not(unix))]
        Err(unsafe_entry(shown, "symlinks are unsupported here"))
    }

    fn hard_link(&self, rel: &Path, target: &Path, shown: &str) -> Result<()> {
        let source = self.confine(target, shown)?;
        if !fs::symlink_metadata(&source).is_ok_and(|m| m.is_file()) {
            return Err(unsafe_entry(shown, "hard link target is not a regular file"));
        }
        let dest = self.leaf(rel, shown)?;
        fs::hard_link(&source, &dest).context(dest.display())
    }
}
