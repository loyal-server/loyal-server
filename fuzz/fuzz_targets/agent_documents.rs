//! Agents' client IDs, documents and the addresses they ask to be sent back to.
#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|bytes: &[u8]| runtime::fuzzing::agent_document(bytes));
