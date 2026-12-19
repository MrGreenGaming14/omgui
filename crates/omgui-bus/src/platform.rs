use omgui_util_api::error::Result;
use std::fs::{self, File};
use std::io;
use std::path::Path;
use std::time::SystemTime;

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
    pub(crate) fn new(metadata: &fs::Metadata) -> io::Result<Self> {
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

pub(crate) fn publish_lock(writer: File) -> impl FnOnce(&Path) -> Result<File> {
    #[cfg(windows)]
    {
        drop(writer);
        crate::journal::lock
    }
    #[cfg(not(windows))]
    move |_| Ok(writer)
}
