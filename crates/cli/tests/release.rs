//! Checks on the files that a release is made from.

use std::path::Path;

fn read(path: &str) -> String {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    std::fs::read_to_string(root.join(path)).unwrap()
}

/// The v8 crate ships no license files, so release/v8-notices.txt carries them.
/// They must be redone when the crate changes.
#[test]
fn the_v8_notices_are_of_the_v8_in_use() {
    let lock = read("Cargo.lock");
    let at = lock.find("\nname = \"v8\"\n").expect("v8 is in Cargo.lock");
    let version = lock[at..]
        .lines()
        .find_map(|line| line.strip_prefix("version = \""))
        .and_then(|rest| rest.strip_suffix('"'))
        .unwrap();
    let notices = read("release/v8-notices.txt");
    let head: String = notices.lines().take(3).collect::<Vec<_>>().join(" ");
    assert!(
        head.contains(&format!("the v8 crate {version}.")),
        "release/v8-notices.txt is for another v8 crate than {version}: redo it"
    );
}

/// Programs of every version read the newest release's copy of this file.
#[test]
fn the_advisory_file_is_valid() {
    let text = read("release/advisories.json");
    let advisories = app_updates::Advisories::parse(&text).unwrap();
    assert_eq!(advisories.news(env!("CARGO_PKG_VERSION")).newer, None);
}
