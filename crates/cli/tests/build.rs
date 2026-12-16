use std::path::Path;
use std::process::{Command, Output};

use app_bundle::{Bundle, SERVER};

fn build(project: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_script-server"))
        .arg("build")
        .arg(project)
        .output()
        .unwrap()
}

#[test]
fn builds_the_example_into_one_file() {
    let project = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/orders");
    let output = build(&project);
    assert!(output.status.success(), "{output:?}");
    let bytes = std::fs::read(project.join("dist/app.bundle")).unwrap();
    let bundle = Bundle::open(&bytes).unwrap();
    assert!(bundle.get(SERVER).unwrap().is_some());
    let page = bundle.get("client/index.html").unwrap().unwrap();
    let page = std::str::from_utf8(page).unwrap();
    for url in page.split('"').filter(|part| part.starts_with("/_app/")) {
        let path = format!("client{url}");
        assert!(bundle.get(&path).unwrap().is_some(), "{path}");
    }
}

#[test]
fn a_failed_build_keeps_the_last_bundle() {
    let project = std::env::temp_dir().join(format!("script-server-{}", std::process::id()));
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(project.join("app.config.ts"), "export default {}").unwrap();
    assert!(build(&project).status.success());
    let bundle = project.join("dist/app.bundle");
    let before = std::fs::read(&bundle).unwrap();

    std::fs::write(project.join("app.config.ts"), "export default {").unwrap();
    let output = build(&project);
    assert!(!output.status.success());
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(error.contains("app.config.ts"), "{error}");
    assert_eq!(std::fs::read(&bundle).unwrap(), before);
    assert_eq!(std::fs::read_dir(project.join("dist")).unwrap().count(), 1);
    std::fs::remove_dir_all(&project).unwrap();
}
