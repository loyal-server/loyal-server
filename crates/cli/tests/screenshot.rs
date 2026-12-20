//! Runs `loyal-server screenshot` with a script in place of Chrome, which notes
//! what it was asked, and writes the start of a PNG.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use tempfile::TempDir;

/// `answer` is what it does with `$picture` and `$url`.
fn chrome(folder: &Path, answer: &str) -> PathBuf {
    let path = folder.join("chrome");
    let script = format!(
        "#!/bin/sh\n\
         for argument; do\n\
           case $argument in --screenshot=*) picture=${{argument#*=}};; esac\n\
           url=$argument\n\
         done\n\
         echo \"$@\" >> \"{}\"\n\
         {answer}\n",
        folder.join("asked").display()
    );
    std::fs::write(&path, script).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}

/// A PNG's first bytes, then what the page says.
const PICTURE: &str = r#"{ printf '\211PNG\r\n\032\n'; curl -s "$url"; } > "$picture""#;

fn run(project: &Path, chrome: &Path, arguments: &[&str]) -> (bool, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_loyal-server"))
        .arg("screenshot")
        .arg(project)
        .args(arguments)
        .env("CHROME", chrome)
        .output()
        .unwrap();
    let said = [output.stdout, output.stderr].concat();
    (output.status.success(), String::from_utf8(said).unwrap())
}

#[test]
fn takes_a_light_and_a_dark_picture_of_the_running_project() {
    let folder = TempDir::new().unwrap();
    let project = folder.path().join("shop");
    let made = Command::new(env!("CARGO_BIN_EXE_loyal-server"))
        .arg("new")
        .arg(&project)
        .output()
        .unwrap();
    assert!(made.status.success());
    let chrome = chrome(folder.path(), PICTURE);
    let (is_ok, said) = run(&project, &chrome, &[]);
    assert!(is_ok, "{said}");
    for name in ["light.png", "dark.png"] {
        let picture = std::fs::read(project.join("screenshots").join(name)).unwrap();
        let text = String::from_utf8_lossy(&picture);
        assert!(
            picture.starts_with(b"\x89PNG") && text.contains("<title>shop</title>"),
            "{text}"
        );
        // It would keep a browser waiting for the page to be done.
        assert!(!text.contains("_dev/page.js"), "{text}");
    }
    let asked = std::fs::read_to_string(folder.path().join("asked")).unwrap();
    let asked: Vec<_> = asked.lines().collect();
    assert!(asked[0].contains("preferredColorScheme=1"), "{asked:?}");
    assert!(asked[1].contains("preferredColorScheme=0"), "{asked:?}");
    assert!(!project.join(".data").exists(), "the database is a new one");
}

#[test]
fn says_what_is_wrong_and_writes_nothing() {
    let folder = TempDir::new().unwrap();
    let project = folder.path();
    let url = ["--url", "https://a.example"];
    let failing = chrome(project, "exit 3");
    let (is_ok, said) = run(project, &failing, &url);
    assert!(!is_ok && said.contains("no app.config.ts"), "{said}");
    std::fs::write(project.join("app.config.ts"), "").unwrap();
    let (is_ok, said) = run(project, &failing, &["--url", "file:///etc/passwd"]);
    assert!(!is_ok && said.contains("--url takes an address"), "{said}");
    let (is_ok, said) = run(project, &failing, &url);
    assert!(!is_ok && said.contains("took no picture"), "{said}");
    let (is_ok, said) = run(project, &project.join("nothing"), &url);
    assert!(!is_ok && said.contains("cannot run"), "{said}");
    // One good picture is not enough.
    let once = r#"case "$*" in *Scheme=1*) printf '\211PNG\r\n\032\n' > "$picture";; esac"#;
    let (is_ok, said) = run(project, &chrome(project, once), &url);
    assert!(!is_ok, "{said}");
    assert!(!project.join("screenshots").exists());
}
