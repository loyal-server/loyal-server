//! Runs the real server in each layout and talks to it over HTTP.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const EXE: &str = env!("CARGO_BIN_EXE_spike-layout");

struct Server {
    child: Child,
    port: u16,
    db: std::path::PathBuf,
}

impl Server {
    fn start(flags: &[&str]) -> Self {
        let port = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let db = std::env::temp_dir().join(format!("spike-layout-test-{port}.db"));
        assert!(
            Command::new(EXE)
                .arg("db")
                .arg(&db)
                .status()
                .unwrap()
                .success()
        );
        let mut child = Command::new(EXE)
            .args([
                "serve",
                "--port",
                &port.to_string(),
                "--db",
                db.to_str().unwrap(),
            ])
            .args(flags)
            // Workers must not see this.
            .env("SPIKE_SECRET", "hunter2")
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        child
            .stdout
            .as_mut()
            .unwrap()
            .read_exact(&mut [0; 5])
            .unwrap();
        Self { child, port, db }
    }

    fn call(&self, route: &str, body: &str) -> (u16, String) {
        let mut stream = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let length = body.len();
        write!(stream, "POST /{route} HTTP/1.1\r\nhost: x\r\nconnection: close\r\ncontent-length: {length}\r\n\r\n{body}").unwrap();
        let mut text = String::new();
        stream.read_to_string(&mut text).unwrap();
        let (head, body) = text.split_once("\r\n\r\n").unwrap();
        (head[9..12].parse().unwrap(), body.to_string())
    }

    fn workers(&self) -> Vec<String> {
        let parent = self.child.id().to_string();
        let output = Command::new("pgrep")
            .args(["-P", &parent])
            .output()
            .unwrap();
        String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .map(String::from)
            .collect()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        for end in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{end}", self.db.display()));
        }
    }
}

const LAYOUTS: [&[&str]; 5] = [
    &[],
    &["--apart"],
    &["--apart", "--fresh"],
    &["--apart", "--runtimes", "4"],
    &["--apart", "--overlap", "8"],
];

#[test]
fn every_layout_gives_the_same_answers() {
    for flags in LAYOUTS {
        let server = Server::start(flags);
        for (route, body, code, text) in [
            ("constant", "null", 200, r#"{"ok":true}"#),
            (
                "validate",
                r#"{"sku":"A1","quantity":3}"#,
                200,
                r#"{"sku":"A1","quantity":3}"#,
            ),
            (
                "validate",
                r#"{"sku":"A1","quantity":0}"#,
                500,
                "bad quantity",
            ),
            (
                "read1",
                r#"{"id":5}"#,
                200,
                r#"{"id":5,"sku":"A5","quantity":5}"#,
            ),
            ("read5", r#"{"id":5}"#, 200, r#""id":9"#),
            ("wait", "null", 200, "true"),
            ("loop", "null", 500, "stopped: Time"),
            ("constant", "null", 200, "true"),
            ("missing", "null", 500, "no such route"),
            ("constant", "{oops", 400, "not JSON"),
        ] {
            let (got, answer) = server.call(route, body);
            assert!(
                got == code && answer.contains(text),
                "{flags:?} {route} {body}: {got} {answer}"
            );
        }
    }
}

#[test]
fn overlapping_requests_do_not_mix_up_answers() {
    for flags in LAYOUTS {
        let server = Server::start(flags);
        std::thread::scope(|scope| {
            for id in 1..=40 {
                let server = &server;
                scope.spawn(move || {
                    let (_, answer) = server.call("read5", &format!(r#"{{"id":{id}}}"#));
                    assert!(
                        answer.starts_with(&format!(r#"[{{"id":{id},"#)),
                        "{flags:?}: {answer}"
                    );
                });
            }
        });
    }
}

#[test]
fn a_fresh_runtime_keeps_nothing_between_requests() {
    let server = Server::start(&["--apart", "--fresh", "--workers", "1"]);
    for _ in 0..5 {
        assert_eq!(server.call("seen", "null").1, r#"{"seen":1}"#);
    }
    let server = Server::start(&["--apart", "--workers", "1"]);
    server.call("seen", "null");
    assert_eq!(server.call("seen", "null").1, r#"{"seen":2}"#);
}

#[test]
fn a_worker_that_cannot_be_interrupted_is_killed_and_replaced() {
    let server = Server::start(&["--apart", "--workers", "1"]);
    for _ in 0..3 {
        let start = Instant::now();
        assert_eq!(server.call("hang", "null").0, 503);
        assert!(start.elapsed() < Duration::from_secs(2));
        assert_eq!(server.call("constant", "null").0, 200);
    }
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(server.workers().len(), 2, "one worker and one spare");
}

#[test]
fn workers_are_given_no_secrets_and_do_not_outlive_the_server() {
    let mut server = Server::start(&["--apart", "--workers", "2"]);
    std::thread::sleep(Duration::from_millis(200));
    let workers = server.workers();
    assert_eq!(workers.len(), 3);
    for worker in &workers {
        let output = Command::new("ps")
            .args(["eww", "-o", "command=", "-p", worker])
            .output()
            .unwrap();
        let seen = String::from_utf8_lossy(&output.stdout).to_string();
        assert!(seen.contains(" worker "), "{seen}");
        assert!(!seen.contains("hunter2") && !seen.contains(".db"), "{seen}");
    }
    server.child.kill().unwrap();
    server.child.wait().unwrap();
    std::thread::sleep(Duration::from_millis(300));
    for worker in &workers {
        assert!(
            !Command::new("kill")
                .args(["-0", worker])
                .stderr(Stdio::null())
                .status()
                .unwrap()
                .success()
        );
    }
}
