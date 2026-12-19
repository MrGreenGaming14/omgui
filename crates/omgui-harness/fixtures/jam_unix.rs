use std::fs::File;
use std::io::{self, BufReader};

pub(super) fn open_jam() -> io::Result<BufReader<File>> {
    #[cfg(unix)]
    if std::env::var_os("OMGUI_JAM_FD").is_some_and(|fd| fd == "3") {
        use std::os::fd::FromRawFd;
        return Ok(BufReader::new(unsafe { File::from_raw_fd(3) }));
    }
    Err(io::Error::other("missing Jam fd"))
}
