//! Forms and queries for the sign-in pages and the OAuth server.
#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|bytes: &[u8]| runtime::fuzzing::oauth_form(bytes));
