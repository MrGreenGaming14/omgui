use std::ffi::{CStr, c_char, c_int};
use std::io;
use std::ptr::{null, null_mut};

const PROFILE: &CStr = c"(version 1)
(deny default)
(allow file-read-metadata (subpath (param \"ROOT\")))
(allow file-read-data (require-all (subpath (param \"ROOT\")) (vnode-type REGULAR-FILE DIRECTORY)))
(deny file-read-data (with no-log) (require-not (vnode-type REGULAR-FILE DIRECTORY)))
";

unsafe extern "C" {
    fn sandbox_init_with_parameters(
        profile: *const c_char,
        flags: u64,
        parameters: *const *const c_char,
        error: *mut *mut c_char,
    ) -> c_int;
    fn sandbox_free_error(error: *mut c_char);
}

pub fn confine(root: &CStr) -> io::Result<()> {
    let parameters = [c"ROOT".as_ptr(), root.as_ptr(), null()];
    let mut error = null_mut();
    if unsafe { sandbox_init_with_parameters(PROFILE.as_ptr(), 0, parameters.as_ptr(), &mut error) } == 0 {
        return Ok(());
    }
    let reason = if error.is_null() {
        "sandbox_init_with_parameters failed".to_owned()
    } else {
        let reason = unsafe { CStr::from_ptr(error) }.to_string_lossy().into_owned();
        unsafe { sandbox_free_error(error) };
        reason
    };
    Err(io::Error::new(io::ErrorKind::PermissionDenied, reason))
}
