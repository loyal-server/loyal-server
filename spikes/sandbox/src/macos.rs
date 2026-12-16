//! Apple marks this interface as deprecated and does not document profiles, so
//! it may stop working in any release. Good enough for a developer's machine.

use std::ffi::{CStr, CString, c_char, c_int};

unsafe extern "C" {
    fn sandbox_init(profile: *const c_char, flags: u64, error: *mut *mut c_char) -> c_int;
}

/// V8 and the system libraries need little once they are loaded.
const PROFILE: &str = "(version 1)
(deny default)
(allow signal (target self))
(allow sysctl-read)";

pub fn lock_down() -> Result<(), String> {
    let profile = CString::new(PROFILE).unwrap();
    let mut error = std::ptr::null_mut();
    // SAFETY: the profile is a valid string, and `error` is only read after a
    // failure, when it has been set.
    unsafe {
        if sandbox_init(profile.as_ptr(), 0, &mut error) == 0 {
            return Ok(());
        }
        let error = CStr::from_ptr(error).to_string_lossy();
        Err(format!("cannot sandbox the worker: {error}"))
    }
}
