//! Attaches an app to the runtime and runs the result.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

const PAGE: &str = "<h1>attached page</h1>";

struct Folder(PathBuf);

impl Folder {
    /// With a snapshot, some static files, and a finished program called `app`.
    fn new(test: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("spike-executable-{test}-{}", std::process::id()));
        std::fs::create_dir_all(path.join("static/sub")).unwrap();
        std::fs::write(path.join("static/index.html"), PAGE).unwrap();
        std::fs::write(path.join("static/sub/zeros"), vec![0; 1_000_000]).unwrap();
        let folder = Self(path);
        let runtime = env!("CARGO_BIN_EXE_spike-runtime");
        assert!(
            run(Command::new(runtime).args(["snapshot", &folder.path("snapshot")]))
                .status
                .success()
        );
        let attached = folder.attach(runtime, "app");
        assert!(attached.status.success(), "{attached:?}");
        folder
    }

    fn path(&self, name: &str) -> String {
        self.0.join(name).to_str().unwrap().into()
    }

    fn attach(&self, runtime: &str, output: &str) -> Output {
        let bundle = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../engine/fixtures/orders.create.js"
        );
        run(Command::new(env!("CARGO_BIN_EXE_spike-attach")).args([
            runtime,
            &self.path("snapshot"),
            bundle,
            &self.path("static"),
            &self.path(output),
        ]))
    }

    /// Changes one byte after the last `text`, then makes the signature valid
    /// again, since macOS kills the program otherwise.
    fn damage(&self, text: &str) -> String {
        let mut program = std::fs::read(self.path("app")).unwrap();
        let at = program
            .windows(text.len())
            .rposition(|window| window == text.as_bytes())
            .unwrap();
        program[at + text.len()] ^= 1;
        let damaged = self.path("damaged");
        std::fs::write(&damaged, program).unwrap();
        std::fs::set_permissions(
            &damaged,
            std::fs::metadata(self.path("app")).unwrap().permissions(),
        )
        .unwrap();
        if cfg!(target_os = "macos") {
            assert!(
                run(Command::new("codesign").args(["-f", "-s", "-", &damaged]))
                    .status
                    .success()
            );
        }
        damaged
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn run(command: &mut Command) -> Output {
    command.output().unwrap()
}

fn error(program: &str) -> String {
    let output = run(Command::new(program).arg("verify"));
    assert!(!output.status.success());
    String::from_utf8(output.stderr).unwrap()
}

#[test]
fn an_attached_app_runs() {
    let folder = Folder::new("runs");
    assert!(
        run(Command::new(folder.path("app")).arg("verify"))
            .status
            .success()
    );
    // A sandboxed worker, which cannot open its own file.
    let mut worker = Command::new(folder.path("app"))
        .arg("worker")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    worker
        .stdin
        .take()
        .unwrap()
        .write_all(br#"{"sku":"A1","quantity":3}"#)
        .unwrap();
    let output = String::from_utf8(worker.wait_with_output().unwrap().stdout).unwrap();
    assert!(output.contains(r#""total":750"#), "{output}");
    if cfg!(target_os = "macos") {
        assert!(
            run(Command::new("codesign").args(["--verify", "--strict", &folder.path("app")]))
                .status
                .success()
        );
    }
}

#[test]
fn damage_is_found() {
    let folder = Folder::new("damage");
    assert!(error(&folder.damage("<h1>attached ")).contains("static/index.html is damaged"));
    assert!(error(&folder.damage(r#""files":{""#)).contains("the attached app is damaged"));
}

#[test]
fn a_runtime_takes_one_app() {
    assert!(error(env!("CARGO_BIN_EXE_spike-runtime")).contains("no app is attached"));
    let folder = Folder::new("twice");
    let again = folder.attach(&folder.path("app"), "again");
    assert!(
        String::from_utf8(again.stderr)
            .unwrap()
            .contains("already has an app")
    );
    assert!(!Path::new(&folder.path("again")).exists());
}

#[test]
fn the_same_input_gives_the_same_program() {
    let folder = Folder::new("same");
    let first = std::fs::read(folder.path("app")).unwrap();
    assert!(
        folder
            .attach(env!("CARGO_BIN_EXE_spike-runtime"), "app")
            .status
            .success()
    );
    assert!(first == std::fs::read(folder.path("app")).unwrap());
}
