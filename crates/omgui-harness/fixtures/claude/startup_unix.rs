pub(super) fn failure(kind: &str) -> (&'static str, u8) {
    match kind {
        "root" => ("Cannot use --dangerously-skip-permissions as root; private-startup-value", 1),
        "missing" => ("No conversation found with session ID: private-startup-value", 1),
        "exit" => ("Configured tool failed: private-startup-value", 23),
        #[cfg(unix)]
        "signal" => {
            unsafe extern "C" {
                fn raise(signal: std::ffi::c_int) -> std::ffi::c_int;
            }
            const SIGTERM: std::ffi::c_int = 15;
            unsafe { raise(SIGTERM) };
            ("", 0)
        }
        _ => ("", 0),
    }
}
