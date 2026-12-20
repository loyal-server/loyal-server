//! Builds projects with the real programs. The runtime must be next to the CLI,
//! as it is after building the whole workspace.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};

use app_bundle::SERVER;
use app_executable::{Target, find};
use bytes::Bytes;
use tempfile::TempDir;

fn build(project: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_loyal-server"))
        .arg("build")
        .arg(project)
        .output()
        .unwrap()
}

fn program(project: &Path, name: &str) -> PathBuf {
    let target = Target::own().unwrap();
    project.join(format!("dist/{name}-{target}"))
}

/// The orders example in a folder of its own, already built.
fn example() -> (TempDir, PathBuf) {
    let folder = TempDir::new().unwrap();
    let example = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/orders");
    copy(&example, folder.path());
    let output = build(folder.path());
    assert!(output.status.success(), "{output:?}");
    let program = program(folder.path(), "orders-0.1.0");
    (folder, program)
}

fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let to = to.join(entry.file_name());
        if entry.file_name() == "dist" {
            continue;
        } else if entry.file_type().unwrap().is_dir() {
            copy(&entry.path(), &to);
        } else {
            std::fs::copy(entry.path(), to).unwrap();
        }
    }
}

fn run(program: &Path, arguments: &[&str]) -> Output {
    Command::new(program).args(arguments).output().unwrap()
}

struct Server {
    process: Child,
    address: String,
    cookie: String,
    _data: TempDir,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

impl Server {
    fn start(program: &Path) -> Self {
        let data = TempDir::new().unwrap();
        let mut child = Command::new(program)
            // Nothing but the file itself is needed.
            .current_dir("/")
            .env_clear()
            .env("DATA_DIR", data.path())
            .env("ADMIN_ADDRESS", "127.0.0.1:0")
            .args(["serve", "--port", "0", "--workers", "1"])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        let mut stdout = BufReader::new(child.stdout.take().unwrap());
        stdout.read_line(&mut line).unwrap();
        let address = line.trim().rsplit_once("http://").expect("an address").1;
        let mut server = Self {
            process: child,
            address: address.into(),
            cookie: String::new(),
            _data: data,
        };
        // With the same program, while it serves.
        let invited = Command::new(program)
            .env("DATA_DIR", server._data.path())
            .args(["users", "invite", "sam@a.example"])
            .output()
            .unwrap();
        let link = String::from_utf8(invited.stdout).unwrap();
        let link = link.trim().strip_prefix("http://localhost:3000").unwrap();
        let password = "new=kettle-lamp-orbit&again=kettle-lamp-orbit";
        let answer = server.send(link, "x-www-form-urlencoded", password);
        let cookie = answer.split("set-cookie: ").nth(1).expect("a cookie");
        server.cookie = cookie.split(';').next().unwrap().into();
        server
    }

    fn order(&self) -> String {
        self.post("/api/orders", r#"{"sku":"A1","quantity":3}"#)
    }

    fn post(&self, path: &str, body: &str) -> String {
        self.send(path, "json", body)
    }

    fn send(&self, path: &str, kind: &str, body: &str) -> String {
        let mut stream = TcpStream::connect(&self.address).unwrap();
        write!(
            stream,
            "POST {path} HTTP/1.1\r\nhost: localhost\r\nconnection: close\r\n\
             origin: http://localhost\r\ncookie: {}\r\n\
             content-type: application/{kind}\r\ncontent-length: {}\r\n\r\n{body}",
            self.cookie,
            body.len()
        )
        .unwrap();
        let mut answer = String::new();
        stream.read_to_string(&mut answer).unwrap();
        answer
    }
}

#[test]
fn builds_the_example_into_one_program() {
    let (folder, path) = example();
    let program: Bytes = std::fs::read(&path).unwrap().into();
    let bundle = find(&program).unwrap();
    assert!(bundle.get(SERVER).unwrap().is_some());
    let page = bundle.get("client/index.html").unwrap().unwrap();
    let page = std::str::from_utf8(&page).unwrap();
    // The server makes the theme's files. All others are in the program.
    let built = |part: &&str| part.starts_with("/_app/") && !part.starts_with("/_app/theme.");
    for url in page.split('"').filter(built) {
        let path = format!("client{url}");
        assert!(bundle.get(&path).unwrap().is_some(), "{path}");
    }

    for folder in ["client-br", "client-gz"] {
        let packed = bundle.get(&format!("{folder}/index.html")).unwrap();
        assert!(packed.unwrap().len() < page.len(), "{folder}");
    }

    let version = String::from_utf8(run(&path, &["--version"]).stdout).unwrap();
    let expected = format!("content {})", &bundle.id()[..12]);
    assert!(version.starts_with("orders 0.1.0 (runtime "), "{version}");
    assert!(version.trim_end().ends_with(&expected), "{version}");
    assert!(run(&path, &["verify"]).status.success());
    assert!(!run(&path, &["serve", "other.bundle"]).status.success());
    if cfg!(target_os = "macos") {
        let path = path.to_str().unwrap();
        let signed = run(Path::new("codesign"), &["--verify", "--strict", path]);
        assert!(signed.status.success(), "{signed:?}");
    }
    let answer = Server::start(&path).order();
    assert!(answer.ends_with(r#""total":750}"#), "{answer}");

    assert!(build(folder.path()).status.success());
    assert!(
        std::fs::read(&path).unwrap() == program,
        "a second build differs"
    );
}

/// A deploy usually replaces the file while the old version still runs. That
/// version must keep starting its own workers, and not those of the new one.
#[cfg(target_os = "linux")]
#[test]
fn a_running_server_survives_being_replaced() {
    let (_folder, path) = example();
    let server = Server::start(&path);
    std::fs::remove_file(&path).unwrap();
    std::fs::write(&path, "another program").unwrap();
    let id = server.process.id().to_string();
    for _ in 0..3 {
        let killed = run(Path::new("pkill"), &["-KILL", "-P", &id]);
        assert!(killed.status.success());
        std::thread::sleep(std::time::Duration::from_millis(1500));
        let answer = server.order();
        assert!(answer.ends_with(r#""total":750}"#), "{answer}");
    }
}

#[test]
fn a_damaged_program_says_which_file() {
    let (_folder, path) = example();
    let mut program = std::fs::read(&path).unwrap();
    let text = b"User-agent";
    let at = program.windows(text.len()).rposition(|part| part == text);
    program[at.unwrap()] ^= 1;
    let damaged = path.with_file_name("damaged");
    std::fs::write(&damaged, program).unwrap();
    let permissions = std::fs::metadata(&path).unwrap().permissions();
    std::fs::set_permissions(&damaged, permissions).unwrap();
    if cfg!(target_os = "macos") {
        // Otherwise macOS does not even start it.
        let file = damaged.to_str().unwrap();
        let signed = run(Path::new("codesign"), &["-f", "-s", "-", file]);
        assert!(signed.status.success(), "{signed:?}");
    }
    let output = run(&damaged, &["verify"]);
    assert!(!output.status.success());
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(error.contains("client/robots.txt was changed"), "{error}");
}

#[test]
fn a_failed_build_keeps_the_last_program() {
    let folder = TempDir::new().unwrap();
    let project = folder.path();
    let config = |text: &str| std::fs::write(project.join("app.config.ts"), text).unwrap();
    config("export default { name: 'a', version: '1' }");
    assert!(build(project).status.success());
    let path = program(project, "a-1");
    let before = std::fs::metadata(&path).unwrap().modified().unwrap();

    config("export default {");
    let output = build(project);
    assert!(!output.status.success());
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(error.contains("app.config.ts"), "{error}");
    let after = std::fs::metadata(&path).unwrap().modified().unwrap();
    assert_eq!(before, after);
    assert_eq!(std::fs::read_dir(project.join("dist")).unwrap().count(), 1);
}

#[test]
fn runtimes_are_checked() {
    let folder = TempDir::new().unwrap();
    let project = folder.path();
    let config = "export default { name: 'a', version: '1' }";
    std::fs::write(project.join("app.config.ts"), config).unwrap();
    let own = Path::new(env!("CARGO_BIN_EXE_loyal-server")).with_file_name("loyal-server-runtime");
    let runtimes = TempDir::new().unwrap();
    std::fs::copy(&own, runtimes.path().join("loyal-server-runtime")).unwrap();
    let other = Target::ALL
        .into_iter()
        .find(|target| Some(*target) != Target::own());
    let other = other.unwrap().to_string();
    let error = || {
        let output = Command::new(env!("CARGO_BIN_EXE_loyal-server"))
            .env("LOYAL_SERVER_RUNTIMES", runtimes.path())
            .args(["build", "--target", &other])
            .arg(project)
            .output()
            .unwrap();
        assert!(!output.status.success());
        String::from_utf8(output.stderr).unwrap()
    };
    let missing = format!("the runtime for {other} is missing");
    assert!(error().contains(&missing), "{}", error());
    // Our own system's runtime, under the wrong name.
    let name = format!("loyal-server-runtime-{other}");
    std::fs::copy(&own, runtimes.path().join(name)).unwrap();
    assert!(error().contains("but this needs"), "{}", error());
    assert!(!project.join("dist").exists());
}

#[test]
fn config_is_checked_and_can_name_a_front_end_build() {
    let folder = tempfile::tempdir().unwrap();
    let project = folder.path();
    let config = |text: &str| std::fs::write(project.join("app.config.ts"), text).unwrap();

    config("export default { name: 'a b', version: '1', database: {} }");
    let output = build(project);
    assert!(!output.status.success());
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(error.contains("app.config.ts: \"name\" must be"), "{error}");
    assert!(error.contains("\"database\" is not supported"), "{error}");
    assert!(!project.join("dist").exists());

    config(
        "export default { name: 'a', version: '1', \
         client: { command: 'mkdir -p web && echo hello > web/index.html', output: 'web' } }",
    );
    let output = build(project);
    assert!(output.status.success(), "{output:?}");
    let program = std::fs::read(program(project, "a-1")).unwrap().into();
    let bundle = find(&program).unwrap();
    assert_eq!(
        bundle.get("client/index.html").unwrap(),
        Some("hello\n".into())
    );
}

#[test]
fn the_program_prints_a_service_that_runs_it() {
    let (_folder, path) = example();
    let output = run(&path, &["systemd", "--port", "8080"]);
    assert!(output.status.success(), "{output:?}");
    let unit = String::from_utf8(output.stdout).unwrap();
    let program = path.canonicalize().unwrap();
    let start = format!(
        "\nExecStart={} serve --host 127.0.0.1 --port 8080 --worker-memory 512\n",
        program.display()
    );
    assert!(unit.contains(&start), "{unit}");
    assert!(
        unit.contains("\nUser=orders\n") && unit.contains("\nDelegate=yes\n"),
        "{unit}"
    );
    let refused = run(&path, &["systemd", "--name", "Orders"]);
    assert!(!refused.status.success());
}
