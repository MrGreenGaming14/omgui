use std::fs::File;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use omgui_session::library::Library;
use omgui_contracts_harness::Attachment;
use omgui_core_api::{Dom, ElementKind, Node, Role, Value, attr, schema::native_attr};
use omgui_util::fs::sync_dir;

pub const MAX_IMAGES: u32 = 8;
pub const MAX_BYTES: usize = 16 * 1024 * 1024;
pub const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";
const BATCH_PREFIX: &str = "sent-";
const BATCH_LEN: usize = 24;

pub fn session_dir(data_dir: &Path, session: &str) -> PathBuf {
    data_dir.join("sessions").join(session)
}

fn batch_name(batch: &tempfile::TempDir) -> &str {
    batch.path().file_name().and_then(|name| name.to_str())
        .and_then(|name| name.strip_prefix(BATCH_PREFIX)).expect("ASCII tempfile name")
}

pub fn first_key(batch: &tempfile::TempDir) -> String {
    format!("{}1", batch_name(batch))
}

pub fn persist(session: &Path, images: Vec<Vec<u8>>) -> io::Result<(tempfile::TempDir, Vec<Attachment>, Vec<String>)> {
    if session.canonicalize()? != session {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let batch = crate::platform::private_batch(session, BATCH_PREFIX, BATCH_LEN)?;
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

pub fn split_key(key: &str) -> Option<(&str, &str)> {
    let (batch, ordinal) = key.split_at_checked(BATCH_LEN)?;
    let [number] = ordinal.as_bytes() else { return None };
    (batch.bytes().all(|byte| byte.is_ascii_alphanumeric()) && (b'1'..b'1' + MAX_IMAGES as u8).contains(number))
        .then_some((batch, ordinal))
}

pub(crate) fn keys(node: &Node) -> Option<&[Value]> {
    node.attr(native_attr::SENT_IMAGES)?.as_list()
}

pub fn recorded(library: &Library, session: &str, key: &str) -> Option<bool> {
    if let Some(live) = library.live(session) {
        return Some(live.writer.with_dom(|dom| recorded_in_dom(dom, session, key)));
    }
    library.load(session).ok().map(|dom| recorded_in_dom(&dom, session, key))
}

fn recorded_in_dom(dom: &Dom, session: &str, key: &str) -> bool {
    dom.root().and_then(|root| root.str_attr(attr::ID)) == Some(session)
        && dom.iter().any(|node| {
            node.kind == ElementKind::Message
                && node.str_attr(attr::ROLE) == Some(Role::User.as_str())
                && keys(node).is_some_and(|keys| keys.iter().any(|entry| entry.as_str() == Some(key)))
        })
}

pub fn read(data_dir: &Path, session: &str, key: &str) -> io::Result<Vec<u8>> {
    let (batch, ordinal) = key.split_at(BATCH_LEN);
    let file = crate::platform::open_image(data_dir, session, &format!("{BATCH_PREFIX}{batch}"), &format!("{ordinal}.png"))?;
    let meta = crate::platform::image_metadata(&file)?;
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    file.take(MAX_BYTES as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > MAX_BYTES || !bytes.starts_with(PNG_SIGNATURE) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(bytes)
}
