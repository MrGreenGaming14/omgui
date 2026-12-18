use super::FsError;
use crate::wire::WireEntry;
use std::io;
use std::path::Path;

pub(super) struct Root;

fn unsupported<T>() -> Result<T, FsError> {
    Err(FsError::Io(io::Error::new(
        io::ErrorKind::Unsupported,
        "anchored shared-folder operations are only supported on Linux and Windows",
    )))
}

impl Root {
    pub(super) fn open(_folder: &Path) -> Result<(Self, String), FsError> {
        unsupported()
    }

    pub(super) fn check_list(&self, _segments: &[String]) -> Result<(), FsError> {
        unsupported()
    }

    pub(super) fn check_read(&self, _segments: &[String]) -> Result<(), FsError> {
        unsupported()
    }

    pub(super) fn check_write(&self, _segments: &[String]) -> Result<(), FsError> {
        unsupported()
    }

    pub(super) fn visit(&self, _segments: &[String], _visit: impl FnMut(Option<WireEntry>) -> Result<(), FsError>) -> Result<(), FsError> {
        unsupported()
    }

    pub(super) fn open_read(&self, _segments: &[String]) -> Result<std::fs::File, FsError> {
        unsupported()
    }

    pub(super) fn write_atomic_checked(
        &self,
        _segments: &[String],
        _bytes: &[u8],
        _before_commit: impl Fn() -> io::Result<()>,
    ) -> Result<(), FsError> {
        unsupported()
    }
}
