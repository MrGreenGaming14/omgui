//! Seatbelt confinement for the macOS helper.
//!
//! XNU can't open a path beneath a directory atomically (`O_RESOLVE_BENEATH` only exists from macOS
//! 26) and has no O_PATH. Seatbelt's file-read checks run in the kernel while each open is
//! authorized, before the file's open handler, against where the file is at that moment. A confined
//! process can only read regular files and directories beneath `ROOT`.

use std::ffi::{CStr, c_char, c_int};
use std::io;
use std::ptr::{null, null_mut};

// Metadata stays readable beneath ROOT so non-regular entries can be recognized and skipped.
const PROFILE: &CStr = c"(version 1)
(deny default)
(allow file-read-metadata (subpath (param \"ROOT\")))
(allow file-read-data (require-all (subpath (param \"ROOT\")) (vnode-type REGULAR-FILE DIRECTORY)))
(deny file-read-data (with no-log) (require-not (vnode-type REGULAR-FILE DIRECTORY)))
";

// libsystem_sandbox exports these but the SDK headers don't declare them; Electron's own helper
// processes confine themselves through the same call.
unsafe extern "C" {
    fn sandbox_init_with_parameters(
        profile: *const c_char,
        flags: u64,
        parameters: *const *const c_char,
        error: *mut *mut c_char,
    ) -> c_int;
    fn sandbox_free_error(error: *mut c_char);
}

/// Confines this process to reading files and directories beneath `root` for the rest of its life.
/// `root` must be the path the kernel reports for the open directory (`Root::canonical_path`):
/// Seatbelt doesn't match spellings through links such as /tmp or firmlinks.
pub fn confine(root: &CStr) -> io::Result<()> {
    let parameters = [c"ROOT".as_ptr(), root.as_ptr(), null()];
    let mut error = null_mut();
    // SAFETY: the profile, the parameters and their NULL terminator outlive the call.
    if unsafe { sandbox_init_with_parameters(PROFILE.as_ptr(), 0, parameters.as_ptr(), &mut error) } == 0 {
        return Ok(());
    }
    let reason = if error.is_null() {
        "sandbox_init_with_parameters failed".to_owned()
    } else {
        // SAFETY: on failure the library returns a NUL-terminated message it allocated for us.
        let reason = unsafe { CStr::from_ptr(error) }.to_string_lossy().into_owned();
        // SAFETY: the message came from sandbox_init_with_parameters and is freed once.
        unsafe { sandbox_free_error(error) };
        reason
    };
    Err(io::Error::new(io::ErrorKind::PermissionDenied, reason))
}
