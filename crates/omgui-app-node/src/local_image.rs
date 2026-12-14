use std::fs::File;
use std::io::{self, Cursor, Read};
use std::path::{Component, Path};

use image::{ImageDecoder, codecs::{jpeg::JpegDecoder, webp::WebPDecoder}};
use napi::Result;
use napi::bindgen_prelude::Buffer;
use napi_derive::napi;
use omgui_core::{Dom, attr};

use crate::{operation_error, runtime::Lease, validate_session_id};

#[derive(Debug, PartialEq, Eq)]
enum Unavailable { Missing, Disallowed, Unsupported }

fn local_root<'a>(dom: &'a Dom, id: &str, owner: &str) -> Option<&'a Path> {
    let root = dom.root()?;
    if root.str_attr(attr::ID) != Some(id) || root.str_attr(attr::NODE) != Some(owner) {
        return None;
    }
    root.str_attr(attr::CWD).map(Path::new).filter(|path| path.is_absolute())
}

async fn with_local_image<T: Send + 'static>(data_dir: String, id: String, target: String,
    run: impl FnOnce(Option<&Path>, &Path) -> T + Send + 'static) -> Result<T>
{
    validate_session_id(&id)?;
    let lease = Lease::acquire(data_dir).await?;
    // Load the actual host identity (including keychain-backed identities), not the
    // identity-free read-only store used by listSessions. No harness is started.
    lease.load().await?;
    lease.history(move |app| {
        let app = app.expect("workspace loaded before reading local images");
        let dom = app.snapshot(&id).map_err(|error| operation_error("Find local image session", error))?;
        Ok(run(local_root(&dom, &id, app.node()), Path::new(&target)))
    }).await
}

// These methods are consumed by the main process. Never return the workspace path.
#[napi]
pub(crate) async fn probe_session_image(data_dir: String, id: String, target: String) -> Result<String> {
    with_local_image(data_dir, id, target, |root, target| {
        let status = match probe(root, target) {
            Ok(()) => "ready",
            Err(Unavailable::Missing) => "missing",
            Err(Unavailable::Disallowed) => "disallowed",
            Err(Unavailable::Unsupported) => "unsupported",
        };
        status.into()
    }).await
}

#[napi(object)]
pub struct SessionImage {
    pub bytes: Buffer,
    pub format: String,
    pub width: u32,
    pub height: u32,
}

#[napi]
pub(crate) async fn read_session_image(data_dir: String, id: String, target: String) -> Result<Option<SessionImage>> {
    with_local_image(data_dir, id, target, |root, target| {
        let (bytes, format, (width, height)) = read(root, target)?;
        Some(SessionImage {bytes: Buffer::from(bytes), format: format.label().into(), width, height})
    }).await
}

#[cfg(unix)]
#[path = "local_image_unix.rs"]
mod platform;
#[cfg(windows)]
use crate::windows_image_file as platform;
#[cfg(not(any(unix, windows)))]
mod platform {
    use super::{File, Path, io};
    pub(super) fn open(_: &Path, _: &Path) -> io::Result<File> {
        Err(io::ErrorKind::Unsupported.into())
    }
}

// Open an existing file without following links or accepting hard-linked aliases.
pub(crate) fn open_scoped_file(root: &Path, relative: &Path) -> io::Result<File> {
    #[cfg(windows)]
    return platform::open_for_history(root, relative);
    #[cfg(not(windows))]
    platform::open(root, relative)
}

const MAX_BYTES: u64 = 16 * 1024 * 1024;
const MAX_SIDE: u32 = 8192;
const MAX_PIXELS: u64 = 16 * 1024 * 1024;
// Metadata probes read at most this header. Check decoder dimensions only
// when the user requests pixels.
const HEADER_BYTES: usize = 33; // PNG signature and complete IHDR chunk
type ImageResult<T> = std::result::Result<T, Unavailable>;
type Dimensions = (u32, u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Format { Png, Jpeg, WebP }

impl Format {
    fn for_target(target: &Path) -> Option<Self> {
        let ext = target.extension()?;
        if ext.eq_ignore_ascii_case("png") { Some(Self::Png) }
        else if ext.eq_ignore_ascii_case("jpg") || ext.eq_ignore_ascii_case("jpeg") { Some(Self::Jpeg) }
        else if ext.eq_ignore_ascii_case("webp") { Some(Self::WebP) }
        else { None }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Png => "PNG",
            Self::Jpeg => "JPEG",
            Self::WebP => "WebP",
        }
    }

    fn valid_header(self, header: &[u8; HEADER_BYTES], len: usize) -> bool {
        match self {
            Self::Png => len >= 57 && valid_png_header(header),
            Self::Jpeg => header.starts_with(b"\xff\xd8\xff"),
            Self::WebP => header.starts_with(b"RIFF") && &header[8..12] == b"WEBP"
                && matches!(&header[12..16], b"VP8 " | b"VP8L" | b"VP8X")
                && !(&header[12..16] == b"VP8X" && header[20] & 0x02 != 0),
        }
    }

    fn dimensions(self, bytes: &[u8]) -> Option<Dimensions> {
        let (width, height) = match self {
            Self::Png if is_still_png(bytes) => (u32_at(bytes, 16), u32_at(bytes, 20)),
            Self::Png => return None,
            Self::Jpeg => JpegDecoder::new(Cursor::new(bytes)).ok()?.dimensions(),
            Self::WebP => {
                let decoder = WebPDecoder::new(Cursor::new(bytes)).ok()?;
                if decoder.has_animation() { return None; }
                decoder.dimensions()
            }
        };
        bounded_dimensions(width, height).then_some((width, height))
    }
}

fn bounded_dimensions(width: u32, height: u32) -> bool {
    (1..=MAX_SIDE).contains(&width) && (1..=MAX_SIDE).contains(&height)
        && u64::from(width) * u64::from(height) <= MAX_PIXELS
}

#[cfg(windows)]
fn strip_windows_root<'a>(target: &'a Path, root: &Path) -> Option<&'a Path> {
    use std::path::Prefix;
    let mut root = root.components();
    let mut target = target.components();
    let (Some(Component::Prefix(root_prefix)), Some(Component::Prefix(target_prefix))) =
        (root.next(), target.next()) else { return None };
    // A recorded root may have a verbatim disk prefix; authored targets may not.
    let (Prefix::Disk(drive) | Prefix::VerbatimDisk(drive)) = root_prefix.kind() else { return None };
    if target_prefix.kind() != Prefix::Disk(drive) { return None; }
    // Do not fold directory case: case-sensitive Windows directories can coexist.
    for part in root {
        if target.next() != Some(part) { return None; }
    }
    Some(target.as_path())
}

fn relative_target<'a>(root: &Path, target: &'a Path) -> ImageResult<&'a Path> {
    let name = target.as_os_str().as_encoded_bytes();
    #[cfg(windows)]
    let drive_absolute = matches!(name, [drive, b':', b'/' | b'\\', ..] if drive.is_ascii_alphabetic());
    #[cfg(not(windows))]
    let drive_absolute = false;
    let (path_text, forbidden): (&[u8], &[u8]) = if drive_absolute { (&name[2..], b":?#") } else { (name, b"\\:?#") };
    if name.len() > 4096 || name.starts_with(b"//") || path_text.iter().any(|&b| b < b' ' || forbidden.contains(&b))
        || target.components().any(|part| part == Component::ParentDir) {
        return Err(Unavailable::Disallowed);
    }
    let path = if target.is_absolute() {
        #[cfg(windows)]
        let relative = strip_windows_root(target, root);
        #[cfg(not(windows))]
        let relative = target.strip_prefix(root).ok();
        relative.ok_or(Unavailable::Disallowed)?
    } else { target };
    let mut parts = path.components();
    if parts.clone().next() == Some(Component::CurDir) { parts.next(); }
    let relative = parts.as_path();
    if relative.as_os_str().is_empty() || relative.has_root() {
        return Err(Unavailable::Disallowed);
    }
    Ok(relative)
}

fn open_image(root: Option<&Path>, target: &Path) -> ImageResult<(File, [u8; HEADER_BYTES], usize, Format)> {
    let root = root.ok_or(Unavailable::Disallowed)?;
    let relative = relative_target(root, target)?;
    let format = Format::for_target(target).ok_or(Unavailable::Unsupported)?;
    let mut file = platform::open(root, relative).map_err(|error| {
        if error.kind() == io::ErrorKind::NotFound { Unavailable::Missing } else { Unavailable::Disallowed }
    })?;
    let meta = file.metadata().map_err(|_| Unavailable::Disallowed)?;
    if !meta.is_file() { return Err(Unavailable::Disallowed); }
    if !(20..=MAX_BYTES).contains(&meta.len()) { return Err(Unavailable::Unsupported); }

    let mut header = [0; HEADER_BYTES];
    let len = meta.len() as usize;
    file.read_exact(&mut header[..len.min(HEADER_BYTES)]).map_err(|_| Unavailable::Unsupported)?;
    if !format.valid_header(&header, len) { return Err(Unavailable::Unsupported); }
    Ok((file, header, len, format))
}

fn u32_at(bytes: &[u8], start: usize) -> u32 {
    u32::from_be_bytes(bytes[start..start + 4].try_into().expect("four bytes of checked PNG data"))
}

fn header_crc(bytes: &[u8]) -> u32 {
    let mut crc = u32::MAX;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ if crc & 1 != 0 { 0xedb88320 } else { 0 };
        }
    }
    !crc
}

fn valid_png_header(header: &[u8; HEADER_BYTES]) -> bool {
    let width = u32_at(header, 16);
    let height = u32_at(header, 20);
    &header[..16] == b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR"
        && bounded_dimensions(width, height)
        && match header[25] {
            0 => matches!(header[24], 1 | 2 | 4 | 8 | 16),
            3 => matches!(header[24], 1 | 2 | 4 | 8),
            2 | 4 | 6 => matches!(header[24], 8 | 16),
            _ => false,
        }
        && header[26] == 0 && header[27] == 0 && header[28] <= 1
        && header_crc(&header[12..29]) == u32_at(header, 29)
}

fn is_still_png(bytes: &[u8]) -> bool {
    let mut offset = HEADER_BYTES;
    let mut idat = false;
    while bytes.len() - offset >= 12 {
        let len = u32_at(bytes, offset) as usize;
        if len > bytes.len() - offset - 12 { return false; }
        let tag = &bytes[offset + 4..offset + 8];
        offset += 12 + len;
        match tag {
            b"IDAT" => idat |= len != 0,
            b"IEND" => return idat && len == 0 && offset == bytes.len(),
            b"IHDR" | b"acTL" | b"fcTL" | b"fdAT" => return false,
            _ => {},
        }
    }
    false
}

fn probe(root: Option<&Path>, target: &Path) -> ImageResult<()> {
    open_image(root, target).map(|_| ())
}

fn read(root: Option<&Path>, target: &Path) -> Option<(Vec<u8>, Format, Dimensions)> {
    let (mut file, header, len, format) = open_image(root, target).ok()?;
    let mut bytes = vec![0; len];
    let header_len = len.min(HEADER_BYTES);
    bytes[..header_len].copy_from_slice(&header[..header_len]);
    file.read_exact(&mut bytes[header_len..]).ok()?;
    if file.read(&mut [0]).ok()? != 0 { return None; }
    let size = format.dimensions(&bytes)?;
    Some((bytes, format, size))
}

/// Transcript links are untrusted. Never give the document renderer a path to reopen:
/// a symlink swap between validation and rendering must not change the file read.
pub(crate) async fn session_document(data_dir: String, id: String, target: String) -> Result<Option<(std::path::PathBuf, Vec<u8>)>> {
    with_local_image(data_dir, id, target, |root, target| {
        let root = root?;
        let relative = relative_target(root, target).ok()?;
        let path = root.join(relative);
        if Format::for_target(target).is_some() {
            return Some((path, read(Some(root), target)?.0));
        }
        let format = omgui_surfaces::docs::Format::from_path(target)?;
        let mut file = open_scoped_file(root, relative).ok()?;
        let meta = file.metadata().ok()?;
        if !meta.is_file() || !(1..=MAX_BYTES).contains(&meta.len()) { return None; }
        let mut bytes = vec![0; meta.len() as usize];
        file.read_exact(&mut bytes).ok()?;
        if file.read(&mut [0]).ok()? != 0 { return None; }
        if format.is_image() {
            let (width, height) = image::ImageReader::new(Cursor::new(&bytes)).with_guessed_format().ok()?.into_dimensions().ok()?;
            if !bounded_dimensions(width, height) { return None; }
        }
        Some((path, bytes))
    }).await
}

/// For matching an HTML link to a browser tab already opened by the host, not for filesystem access.
pub(crate) async fn session_path(data_dir: String, id: String, target: String) -> Result<Option<std::path::PathBuf>> {
    with_local_image(data_dir, id, target, |root, target| Some(root?.join(relative_target(root?, target).ok()?))).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use omgui_core::{Draft, ElementKind, NodeId};

    #[test]
    fn journal_root_requires_local_identity_and_the_requested_session() {
        let mut dom = Dom::new();
        let root = dom.commit(Draft::insert(NodeId::DOCUMENT, ElementKind::Session,
            [(attr::ID, omgui_core::Value::from("session-a")), (attr::NODE, "owner".into()),
                (attr::HARNESS, "codex".into()), (attr::CREATED, 1i64.into())], ""), 1).unwrap().node;
        assert_eq!(local_root(&dom, "session-a", "owner"), None);
        let folder = if cfg!(windows) { "C:\\workspace" } else { "/workspace" };
        dom.commit(Draft::set(root, attr::CWD, folder), 2).unwrap();
        assert_eq!(local_root(&dom, "session-a", "other-owner"), None);
        assert_eq!(local_root(&dom, "session-b", "owner"), None);
        assert_eq!(local_root(&dom, "session-a", "owner"), Some(Path::new(folder)));
        dom.commit(Draft::set(root, attr::CWD, "workspace"), 3).unwrap();
        assert_eq!(local_root(&dom, "session-a", "owner"), None);
    }

    #[cfg(any(unix, windows))]
    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR\0\0\0\x01\0\0\0\x01\x08\x06\0\0\0\x1f\x15\xc4\x89\
        \0\0\0\x0dIDAT\x78\x9c\x63\xf8\xcf\xc0\xf0\x1f\0\x05\0\x01\xff\x89\x99\x3d\x1d\0\0\0\0IEND\xae\x42\x60\x82";

    #[cfg(any(unix, windows))]
    #[tokio::test]
    async fn image_requests_follow_the_recorded_local_session_and_recheck_the_file() {
        use crate::runtime::test_host::{install_local, with_workspace};
        use omgui_core::PatchSink;
        use std::fs;

        with_workspace(async |dir| {
            let app = install_local(dir, &omgui_trust::NodeIdentity::generate().unwrap()).await;
            let project = Path::new(dir).join("project");
            fs::create_dir(&project).unwrap();
            fs::write(Path::new(dir).join("outside.png"), PNG).unwrap();
            let image = project.join("orbit.png");
            fs::write(&image, PNG).unwrap();
            for (id, node) in [("mine", app.node()), ("remote", "other-owner")] {
                let session = app.library().create(id).unwrap();
                session.writer.commit_at(Draft::insert(NodeId::DOCUMENT, ElementKind::Session, [
                    (attr::ID, omgui_core::Value::from(id)), (attr::NODE, node.into()),
                    (attr::HARNESS, "codex".into()), (attr::CREATED, 1i64.into()),
                    (attr::CWD, project.to_str().unwrap().into()),
                ], ""), 1).unwrap();
                app.library().close(id).unwrap();
            }

            for (id, target, status) in [
                ("remote", "orbit.png", "disallowed"),
                ("mine", "../outside.png", "disallowed"),
                ("mine", "missing.png", "missing"),
                ("mine", "orbit.svg", "unsupported"),
            ] {
                assert_eq!(probe_session_image(dir.into(), id.into(), target.into()).await.unwrap(), status);
                assert!(read_session_image(dir.into(), id.into(), target.into()).await.unwrap().is_none());
            }
            assert_eq!(probe_session_image(dir.into(), "mine".into(), "orbit.png".into()).await.unwrap(), "ready");
            let pixels = read_session_image(dir.into(), "mine".into(), "orbit.png".into()).await.unwrap().unwrap();
            assert_eq!((pixels.format.as_str(), pixels.width, pixels.height), ("PNG", 1, 1));
            assert_eq!(pixels.bytes.as_ref(), PNG);

            // A previously ready image can be replaced between the metadata and pixel requests.
            fs::write(image, b"not an image").unwrap();
            assert!(read_session_image(dir.into(), "mine".into(), "orbit.png".into()).await.unwrap().is_none());
        }).await;
    }

    #[cfg(windows)]
    #[test]
    fn drive_absolute_images_use_the_recorded_root_for_probe_and_read() {
        use std::fs;
        let temp = tempfile::tempdir().unwrap();
        let parent = omgui_util::fs::canonicalize(temp.path()).unwrap();
        let scope = parent.join("session");
        let sibling = parent.join("session-other");
        fs::create_dir_all(scope.join("images")).unwrap();
        fs::create_dir(&sibling).unwrap();
        let inside = scope.join("images/orbit.png");
        let outside = sibling.join("orbit.png");
        fs::write(&inside, PNG).unwrap();
        fs::write(&outside, PNG).unwrap();

        let backslash = inside.to_str().unwrap().replace('/', "\\");
        let slash = backslash.replace('\\', "/");
        let verbatim_root = scope.canonicalize().unwrap();
        for root in [&scope, &verbatim_root] {
            for target in [&backslash, &slash] {
                let target = Path::new(target);
                assert_eq!(probe(Some(root), target), Ok(()));
                assert_eq!(read(Some(root), target), Some((PNG.to_vec(), Format::Png, (1, 1))));
            }
        }

        let traversal = scope.join("../session-other/orbit.png");
        let stream = format!("{slash}:hidden.png");
        for target in [outside.as_path(), &traversal, Path::new(&stream), Path::new("C:orbit.png"),
            Path::new(r"\\server\share\orbit.png"), Path::new(r"\\?\C:\session\orbit.png"),
            Path::new(r"\\.\C:\session\orbit.png"), Path::new(r"\session\orbit.png")] {
            assert_eq!(probe(Some(&scope), target), Err(Unavailable::Disallowed), "{target:?}");
            assert_eq!(read(Some(&scope), target), None, "{target:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn png_recovery_and_size_checks_are_scoped_to_the_selected_session() {
        use std::fs;
        let tmp = tempfile::tempdir().unwrap();
        let parent = tmp.path().canonicalize().unwrap();
        let scope = parent.join("session");
        let sibling = parent.join("session-other");
        fs::create_dir(&scope).unwrap();
        fs::create_dir(&sibling).unwrap();
        let name = Path::new("orbit.png");
        let outside = sibling.join(name);
        fs::write(&outside, PNG).unwrap();
        assert_eq!(probe(Some(&scope), name), Err(Unavailable::Missing));
        assert_eq!(probe(Some(&scope), &outside), Err(Unavailable::Disallowed));
        assert_eq!(probe(Some(&scope), Path::new("../session-other/orbit.png")), Err(Unavailable::Disallowed));

        let absolute = scope.join(name);
        fs::write(&absolute, PNG).unwrap();
        assert_eq!(probe(Some(&scope), name), Ok(()));
        for path in [absolute.as_path(), Path::new("./orbit.png")] {
            let (bytes, format, size) = read(Some(&scope), path).unwrap();
            assert_eq!(bytes, PNG);
            assert_eq!(format, Format::Png);
            assert_eq!(size, (1, 1));
        }
        assert_eq!(read(None, name), None);

        let mut bigger = PNG.to_vec();
        bigger[16..20].copy_from_slice(&4097u32.to_be_bytes());
        bigger[20..24].copy_from_slice(&4096u32.to_be_bytes());
        let crc = header_crc(&bigger[12..29]);
        bigger[29..33].copy_from_slice(&crc.to_be_bytes());
        fs::write(&absolute, bigger).unwrap();
        assert_eq!(probe(Some(&scope), name), Err(Unavailable::Unsupported));
        assert_eq!(read(Some(&scope), name), None);
        fs::write(&absolute, PNG).unwrap();
        fs::OpenOptions::new().write(true).open(&absolute).unwrap().set_len(MAX_BYTES + 1).unwrap();
        assert_eq!(probe(Some(&scope), name), Err(Unavailable::Unsupported));
        fs::write(&absolute, b"Not a PNG").unwrap();
        assert_eq!(probe(Some(&scope), name), Err(Unavailable::Unsupported));
    }

    #[cfg(unix)]
    #[test]
    fn non_png_rasters_require_matching_content_and_bounded_dimensions() {
        use std::fs;
        use image::{ExtendedColorType, ImageEncoder, codecs::webp::WebPEncoder, codecs::jpeg::JpegEncoder};
        let scope = tempfile::tempdir().unwrap();
        let root = scope.path().canonicalize().unwrap();
        for (name, format) in [("diagram.JPEG", Format::Jpeg), ("diagram.webp", Format::WebP)] {
            let target = Path::new(name);
            let absolute = root.join(target);
            let mut encoded = Vec::new();
            let pixels = [127; 18];
            match format {
                Format::Jpeg => JpegEncoder::new(&mut encoded).write_image(&pixels, 3, 2, ExtendedColorType::Rgb8),
                Format::WebP => WebPEncoder::new_lossless(&mut encoded).write_image(&pixels, 3, 2, ExtendedColorType::Rgb8),
                Format::Png => unreachable!(),
            }.unwrap();
            assert_eq!(probe(Some(&root), target), Err(Unavailable::Missing));
            fs::write(&absolute, &encoded).unwrap();
            assert_eq!(probe(Some(&root), target), Ok(()));
            assert_eq!(read(Some(&root), &absolute), Some((encoded, format, (3, 2))));
            fs::write(&absolute, PNG).unwrap();
            assert_eq!(probe(Some(&root), target), Err(Unavailable::Unsupported));
            assert_eq!(read(Some(&root), target), None);
        }

        let mut wide = Vec::new();
        JpegEncoder::new(&mut wide).write_image(&vec![0; (MAX_SIDE as usize + 1) * 3],
            MAX_SIDE + 1, 1, ExtendedColorType::Rgb8).unwrap();
        fs::write(root.join("wide.jpg"), wide).unwrap();
        assert_eq!(read(Some(&root), Path::new("wide.jpg")), None);

        fs::write(root.join("active.webp"), b"RIFF\x19\0\0\0WEBPVP8X\x0a\0\0\0\x02\0\0\0\0\0\0\0\0\0\0\0\0").unwrap();
        assert_eq!(probe(Some(&root), Path::new("active.webp")), Err(Unavailable::Unsupported));
        assert_eq!(read(Some(&root), Path::new("active.webp")), None);
    }

    #[cfg(unix)]
    #[test]
    fn opening_rejects_links_even_if_they_appeared_after_a_successful_probe() {
        use std::fs;
        use std::os::unix::fs::symlink;
        let tmp = tempfile::tempdir().unwrap();
        let parent = tmp.path().canonicalize().unwrap();
        let scope = parent.join("scope");
        let outside = parent.join("outside");
        let sub = scope.join("sub");
        fs::create_dir_all(&sub).unwrap();
        fs::create_dir(&outside).unwrap();
        let name = Path::new("sub/orbit.png");
        fs::write(scope.join(name), PNG).unwrap();
        fs::write(outside.join("orbit.png"), PNG).unwrap();
        assert_eq!(probe(Some(&scope), name), Ok(()));
        fs::rename(&sub, scope.join("moved")).unwrap();
        symlink(&outside, &sub).unwrap();
        assert_eq!(probe(Some(&scope), name), Err(Unavailable::Disallowed));
        assert_eq!(read(Some(&scope), name), None);
        symlink(outside.join("orbit.png"), scope.join("link.png")).unwrap();
        assert_eq!(read(Some(&scope), Path::new("link.png")), None);
        fs::hard_link(outside.join("orbit.png"), scope.join("hard.png")).unwrap();
        assert_eq!(read(Some(&scope), Path::new("hard.png")), None);
        let alias = parent.join("alias");
        symlink(&outside, &alias).unwrap();
        assert_eq!(read(Some(&alias), Path::new("orbit.png")), None);
    }
}
