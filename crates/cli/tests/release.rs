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

/// The files that name the repository's placeholder, apart from the plan.
fn waiting(root: &Path) -> Vec<String> {
    let placeholder = ["OWNER", "REPO"].join("/");
    let found = std::process::Command::new("git")
        .args(["grep", "-l", "-F", &placeholder, "--", ".", ":!plan"])
        .current_dir(root)
        .output()
        .unwrap();
    let mut files: Vec<String> = String::from_utf8(found.stdout)
        .unwrap()
        .lines()
        .map(String::from)
        .collect();
    files.sort();
    files
}

/// `repository` fills in every place, and `check` refuses a tag until it has.
/// It runs on a copy, in a repository of its own.
#[test]
fn the_repository_is_filled_in_before_a_release() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let copy = tempfile::tempdir().unwrap();
    let git = |arguments: &[&str]| {
        let done = std::process::Command::new("git")
            .args(arguments)
            .current_dir(copy.path())
            .output()
            .unwrap();
        assert!(done.status.success(), "git {arguments:?}: {done:?}");
    };
    git(&["init", "-q"]);
    // The copy names the placeholder again, wherever the repository is named.
    let placeholder = ["OWNER", "REPO"].join("/");
    let name = read("release/make.sh")
        .lines()
        .find_map(|line| line.strip_prefix("REPOSITORY="))
        .unwrap()
        .to_string();
    for file in [
        "release/make.sh",
        "Cargo.toml",
        "docs/quick-start.md",
        "release/advisories.json",
        "plan/11-release.md",
    ] {
        let to = copy.path().join(file);
        std::fs::create_dir_all(to.parent().unwrap()).unwrap();
        let mut text = read(file);
        if !file.starts_with("plan/") {
            text = text.replace(&name, &placeholder);
        }
        std::fs::write(&to, text).unwrap();
    }
    std::fs::set_permissions(
        copy.path().join("release/make.sh"),
        std::fs::metadata(root.join("release/make.sh"))
            .unwrap()
            .permissions(),
    )
    .unwrap();
    git(&["add", "."]);
    assert!(waiting(copy.path()).contains(&"release/make.sh".to_string()));
    let make = |arguments: &[&str]| {
        std::process::Command::new(copy.path().join("release/make.sh"))
            .args(arguments)
            .output()
            .unwrap()
    };
    let version = read("Cargo.toml")
        .lines()
        .find_map(|line| line.strip_prefix("version = \""))
        .unwrap()
        .trim_end_matches('"')
        .to_string();
    let tag = format!("v{version}");

    let refused = make(&["check", &tag]);
    let said = String::from_utf8_lossy(&refused.stderr);
    assert!(
        !refused.status.success() && said.contains("still name"),
        "{said}"
    );
    assert!(!make(&["repository", "no good"]).status.success());

    let filled = make(&["repository", "acme/shop"]);
    assert!(filled.status.success(), "{filled:?}");
    assert_eq!(waiting(copy.path()), Vec::<String>::new());
    let text = |file: &str| std::fs::read_to_string(copy.path().join(file)).unwrap();
    assert!(text("Cargo.toml").contains("repository = \"https://github.com/acme/shop\""));
    assert!(text("docs/quick-start.md").contains("https://github.com/acme/shop/releases"));
    assert!(text("release/make.sh").contains("\nREPOSITORY=acme/shop\n"));
    // The plan is history, and keeps what it said.
    assert_eq!(text("plan/11-release.md"), read("plan/11-release.md"));
    let checked = make(&["check", &tag]);
    assert!(checked.status.success(), "{checked:?}");
    // Once is enough.
    assert!(!make(&["repository", "acme/other"]).status.success());
}
