//! Release builds know where their runtimes are, and the checksum of each:
//! `LOYAL_SERVER_RELEASE` is the address of the release's files, and
//! `LOYAL_SERVER_SUMS` names its `SHA256SUMS`. Other builds have neither, and
//! find runtimes only on disk.

use std::fmt::Write;

fn main() {
    println!("cargo::rerun-if-env-changed=LOYAL_SERVER_RELEASE");
    println!("cargo::rerun-if-env-changed=LOYAL_SERVER_SUMS");
    let release = std::env::var("LOYAL_SERVER_RELEASE")
        .ok()
        .filter(|release| !release.is_empty());
    let mut sums = Vec::new();
    if let Some(path) = std::env::var_os("LOYAL_SERVER_SUMS").filter(|path| !path.is_empty()) {
        println!("cargo::rerun-if-changed={}", path.display());
        let text = std::fs::read_to_string(&path).expect("LOYAL_SERVER_SUMS names a file");
        for line in text.lines().filter(|line| !line.trim().is_empty()) {
            let (sum, name) = line.split_once("  ").expect("lines are `SUM  NAME`");
            let is_sum = sum.len() == 64 && sum.bytes().all(|byte| byte.is_ascii_hexdigit());
            assert!(is_sum, "not a SHA-256: {sum}");
            if name.starts_with("loyal-server-runtime-") {
                sums.push((name.to_string(), sum.to_ascii_lowercase()));
            }
        }
    }
    match (&release, sums.is_empty()) {
        // This machine is allowed too, to try a release before making it.
        (Some(release), false) => assert!(
            (release.starts_with("https://") || release.starts_with("http://127.0.0.1:"))
                && !release.ends_with('/'),
            "LOYAL_SERVER_RELEASE must be an https address without a / at the end"
        ),
        (None, true) => {}
        _ => panic!("give both LOYAL_SERVER_RELEASE and LOYAL_SERVER_SUMS, or neither"),
    }
    let mut code = format!("pub const RELEASE: Option<&str> = {release:?};\n");
    code += "pub const SUMS: &[(&str, &str)] = &[\n";
    for (name, sum) in &sums {
        writeln!(code, "    ({name:?}, {sum:?}),").expect("writes to a string");
    }
    code += "];\n";
    let out = std::env::var_os("OUT_DIR").expect("cargo sets OUT_DIR");
    std::fs::write(std::path::Path::new(&out).join("release.rs"), code).expect("can write");
}
