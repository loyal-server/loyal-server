//! The CLI's tests cover what this program does. Having a test here also makes
//! `cargo test` build it, which those need.

use std::process::{Command, Stdio};

#[test]
fn it_ends_with_its_input() {
    let run = |arguments: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_script-server-dev-runtime"))
            .args(arguments)
            .stdin(Stdio::null())
            .output()
            .unwrap()
    };
    let output = run(&["0", "0", "unused"]);
    assert!(output.status.success(), "{output:?}");
    assert!(output.stdout.starts_with(b"{\"Ok\":"), "{output:?}");
    let output = run(&[]);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("starts this program itself"));
}
