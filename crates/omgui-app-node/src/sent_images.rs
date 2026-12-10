use std::fs::File;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use omgui_app::Application;
use omgui_contracts_harness::Attachment;
use omgui_core::{Dom, ElementKind, Node, Role, Value, attr, schema::native_attr};
use omgui_util::fs::sync_dir;

pub(crate) const MAX_IMAGES: u32 = 8;
pub(crate) const MAX_BYTES: usize = 16 * 1024 * 1024;
pub(crate) const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";
const BATCH_PREFIX: &str = "sent-";
const BATCH_LEN: usize = 24;

pub(crate) fn session_dir(data_dir: &Path, session: &str) -> PathBuf {
    data_dir.join("sessions").join(session)
}

fn batch_name(batch: &tempfile::TempDir) -> &str {
    batch.path().file_name().and_then(|name| name.to_str())
        .and_then(|name| name.strip_prefix(BATCH_PREFIX)).expect("ASCII tempfile name")
}

pub(crate) fn first_key(batch: &tempfile::TempDir) -> String {
    format!("{}1", batch_name(batch))
}

pub(crate) fn persist(session: &Path, images: Vec<Vec<u8>>) -> io::Result<(tempfile::TempDir, Vec<Attachment>, Vec<String>)> {
    // Session storage is app-owned; do not write through a substituted session folder.
    if session.canonicalize()? != session {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let mut builder = tempfile::Builder::new();
    builder.prefix(BATCH_PREFIX).rand_bytes(BATCH_LEN);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o700));
    }
    let batch = builder.tempdir_in(session)?;
    let name = batch_name(&batch);
    let mut attachments = Vec::with_capacity(images.len());
    let mut keys = Vec::with_capacity(images.len());
    for (index, bytes) in images.into_iter().enumerate() {
        let ordinal = index + 1;
        let path = batch.path().join(format!("{ordinal}.png"));
        let mut file = File::create_new(&path)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        attachments.push(Attachment { path, mime: Some("image/png".into()) });
        keys.push(format!("{name}{ordinal}"));
    }
    sync_dir(batch.path())?;
    sync_dir(session)?;
    Ok((batch, attachments, keys))
}

pub(crate) fn split_key(key: &str) -> Option<(&str, &str)> {
    let (batch, ordinal) = key.split_at_checked(BATCH_LEN)?;
    let [number] = ordinal.as_bytes() else { return None };
    (batch.bytes().all(|byte| byte.is_ascii_alphanumeric()) && (b'1'..b'1' + MAX_IMAGES as u8).contains(number))
        .then_some((batch, ordinal))
}

pub(crate) fn keys(node: &Node) -> Option<&[Value]> {
    node.attr(native_attr::SENT_IMAGES)?.as_list()
}

pub(crate) fn recorded(app: &Application, session: &str, key: &str) -> Option<bool> {
    if let Some(live) = app.library().live(session) {
        return Some(live.writer.with_dom(|dom| recorded_in_dom(dom, session, key)));
    }
    app.snapshot(session).ok().map(|dom| recorded_in_dom(&dom, session, key))
}

fn recorded_in_dom(dom: &Dom, session: &str, key: &str) -> bool {
    dom.root().and_then(|root| root.str_attr(attr::ID)) == Some(session)
        && dom.iter().any(|node| {
            node.kind == ElementKind::Message
                && node.str_attr(attr::ROLE) == Some(Role::User.as_str())
                && keys(node).is_some_and(|keys| keys.iter().any(|entry| entry.as_str() == Some(key)))
        })
}

pub(crate) fn read(data_dir: &Path, session: &str, key: &str) -> io::Result<Vec<u8>> {
    let (batch, ordinal) = key.split_at(BATCH_LEN); // validated by the endpoint
    let file = open(data_dir, session, &format!("{BATCH_PREFIX}{batch}"), &format!("{ordinal}.png"))?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.len() > MAX_BYTES as u64 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.nlink() != 1 { return Err(io::ErrorKind::PermissionDenied.into()); }
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    file.take(MAX_BYTES as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > MAX_BYTES || !bytes.starts_with(PNG_SIGNATURE) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(bytes)
}

#[cfg(unix)]
fn open(data_dir: &Path, session: &str, batch: &str, name: &str) -> io::Result<File> {
    use rustix::fs::{Mode, OFlags, open, openat};
    let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::DIRECTORY;
    use std::path::Component;
    let mut parts = data_dir.components();
    if parts.next() != Some(Component::RootDir) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut dir = open("/", flags, Mode::empty())?;
    for part in parts {
        let Component::Normal(name) = part else { return Err(io::ErrorKind::InvalidInput.into()) };
        dir = openat(&dir, name, flags, Mode::empty())?;
    }
    let dir = openat(&dir, "sessions", flags, Mode::empty())?;
    let dir = openat(&dir, session, flags, Mode::empty())?;
    let dir = openat(&dir, batch, flags, Mode::empty())?;
    Ok(openat(&dir, name, OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK, Mode::empty())?.into())
}

#[cfg(windows)]
fn open(data_dir: &Path, session: &str, batch: &str, name: &str) -> io::Result<File> {
    crate::windows_image_file::open(data_dir, &session_dir(Path::new(""), session).join(batch).join(name))
}

#[cfg(not(any(unix, windows)))]
fn open(_data_dir: &Path, _session: &str, _batch: &str, _name: &str) -> io::Result<File> {
    Err(io::ErrorKind::Unsupported.into())
}
