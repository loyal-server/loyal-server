//! Finding the app attached to a program, in any file.
#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|bytes: &[u8]| {
    let _ = app_executable::find(&bytes::Bytes::copy_from_slice(bytes));
});
