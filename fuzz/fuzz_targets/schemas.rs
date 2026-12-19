//! Schemas from app.config.ts and endpoints, and the input that strangers send
//! them: the schema, a zero byte, then the input.
#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|bytes: &[u8]| {
    let (schema, input) = match bytes.iter().position(|byte| *byte == 0) {
        Some(at) => (&bytes[..at], &bytes[at + 1..]),
        None => (bytes, &b""[..]),
    };
    let Ok(schema) = serde_json::from_slice::<serde_json::Value>(schema) else {
        return;
    };
    let Ok(schema) = runtime::Schema::parse("input", &schema) else {
        return;
    };
    if let Ok(checked) = schema.check(input) {
        serde_json::from_str::<serde_json::Value>(&checked).expect("what passes is JSON");
    }
});
