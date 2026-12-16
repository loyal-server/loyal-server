//! Starts the real server and talks to it over HTTP.
#![allow(dead_code)]

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

const EXE: &str = env!("CARGO_BIN_EXE_spike-layout");

pub struct Server {
    pub child: Child,
    pub port: u16,
    pub db: std::path::PathBuf,
}

impl Server {
    pub fn start(flags: &[&str]) -> Self {
        Self::start_with(Command::new(EXE), flags)
    }

    /// In a systemd scope of its own, so that it may set memory limits.
    pub fn start_in_scope(flags: &[&str]) -> Self {
        let mut command = Command::new("systemd-run");
        command.args(["--user", "--scope", "-q", "-p", "Delegate=yes", EXE]);
        Self::start_with(command, flags)
    }

    fn start_with(mut command: Command, flags: &[&str]) -> Self {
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
        let mut child = command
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

    pub fn call(&self, route: &str, body: &str) -> (u16, String) {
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

    pub fn workers(&self) -> Vec<String> {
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
