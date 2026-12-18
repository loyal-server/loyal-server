//! The dashboard's client is built with our own toolchain, and kept in the
//! repository, so that building the runtime needs no bundler. These tests keep it
//! up to date. To update it: `UPDATE_ADMIN=1 cargo test -p script-server-runtime --test admin_client`
//!
//! Types are checked with `tsc -p crates/runtime/admin/client`, such as with the
//! compiler that `script-server dev` downloads.

use std::collections::BTreeMap;
use std::path::Path;

use app_build::Mode;

const CLIENT: &str = "client/";
const LIST: &str = "files.rs";

/// What the runtime serves, by path.
async fn built() -> BTreeMap<String, Vec<u8>> {
    let project = Path::new(env!("CARGO_MANIFEST_DIR")).join("admin");
    let files = app_build::client(&project, Mode::Production).await;
    let files =
        files.unwrap_or_else(|problems| panic!("the dashboard does not build:\n{problems}"));
    let served = files
        .into_iter()
        .filter_map(|(path, bytes)| Some((path.strip_prefix(CLIENT)?.to_string(), bytes)));
    served.collect()
}

fn list(files: &BTreeMap<String, Vec<u8>>) -> String {
    let mut text = String::from(
        "// Made by tests/admin_client.rs. Do not change it by hand.\npub const FILES: &[(&str, &[u8])] = &[\n",
    );
    for path in files.keys() {
        text += &format!(
            "    ({path:?}, include_bytes!({:?})),\n",
            format!("files/{path}")
        );
    }
    text + "];\n"
}

#[tokio::test]
async fn the_built_dashboard_is_up_to_date() {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("admin/built");
    let files = built().await;
    assert!(files.contains_key("index.html"));
    if std::env::var_os("UPDATE_ADMIN").is_some() {
        let _ = std::fs::remove_dir_all(folder.join("files"));
        for (path, bytes) in &files {
            let path = folder.join("files").join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, bytes).unwrap();
        }
        std::fs::write(folder.join(LIST), list(&files)).unwrap();
        return;
    }
    let stale = "the built dashboard is out of date. Run: UPDATE_ADMIN=1 cargo test -p script-server-runtime --test admin_client";
    let listed = std::fs::read_to_string(folder.join(LIST)).unwrap_or_default();
    assert_eq!(listed, list(&files), "{stale}");
    for (path, bytes) in &files {
        let kept = std::fs::read(folder.join("files").join(path)).unwrap_or_default();
        assert!(kept == *bytes, "{path}: {stale}");
    }
}

/// Values from the app's data could otherwise run as scripts, with an admin's
/// rights.
#[test]
fn the_dashboard_never_makes_html_from_text() {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("admin/client");
    let forbidden = [
        "innerHTML",
        "outerHTML",
        "insertAdjacentHTML",
        "document.write",
        "createContextualFragment",
        "DOMParser",
        "eval(",
        "new Function",
        "srcdoc",
    ];
    for entry in std::fs::read_dir(&folder).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|extension| extension != "ts") {
            continue;
        }
        let code = std::fs::read_to_string(&path).unwrap();
        for word in forbidden {
            // Comments may name them, to say why not.
            let used = code
                .lines()
                .filter(|line| !line.trim_start().starts_with("//"))
                .any(|line| line.contains(word));
            assert!(!used, "{} uses {word}", path.display());
        }
    }
}
