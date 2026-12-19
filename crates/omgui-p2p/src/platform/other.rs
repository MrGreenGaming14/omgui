use super::FsError;
use crate::wire::WireEntry;
use std::io;
use std::path::Path;

pub(in crate::protocols::folder::fs) struct Root;

fn unsupported<T>() -> Result<T, FsError> {
    Err(FsError::Io(io::Error::new(
        io::ErrorKind::Unsupported,
        "anchored shared-folder operations are only supported on Linux and Windows",
    )))
}

impl Root {
    pub(in crate::protocols::folder::fs) fn open(_folder: &Path) -> Result<(Self, String), FsError> {
        unsupported()
    }

    pub(in crate::protocols::folder::fs) fn check_list(&self, _segments: &[String]) -> Result<(), FsError> {
        unsupported()
    }

    pub(in crate::protocols::folder::fs) fn check_read(&self, _segments: &[String]) -> Result<(), FsError> {
        unsupported()
    }

    pub(in crate::protocols::folder::fs) fn check_write(&self, _segments: &[String]) -> Result<(), FsError> {
        unsupported()
    }

    pub(in crate::protocols::folder::fs) fn visit(&self, _segments: &[String], _visit: impl FnMut(Option<WireEntry>) -> Result<(), FsError>) -> Result<(), FsError> {
        unsupported()
    }

    pub(in crate::protocols::folder::fs) fn open_read(&self, _segments: &[String]) -> Result<std::fs::File, FsError> {
        unsupported()
    }

    pub(in crate::protocols::folder::fs) fn write_atomic_checked(
        &self,
        _segments: &[String],
        _bytes: &[u8],
        _before_commit: impl Fn() -> io::Result<()>,
    ) -> Result<(), FsError> {
        unsupported()
    }
}
