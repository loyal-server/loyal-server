//! What native code can do inside a worker. Linux only, and needs the `probe`
//! feature:
//!
//!     cargo test --release --features spike-layout/probe --test sandbox
//!
//! The memory test needs a systemd user session, so it runs only with `--ignored`.
#![cfg(all(feature = "probe", target_os = "linux"))]

mod common;

use common::Server;

type Attempt = (String, Option<String>);

/// Splits the probes into those that worked and those that were blocked.
fn probe(level: &str) -> (Vec<String>, Vec<String>) {
    let server = Server::start(&["--apart", "--workers", "1", "--sandbox", level]);
    let body = serde_json::json!({ "database": server.db }).to_string();
    let (code, answer) = server.call("probe", &body);
    let _ = std::fs::remove_file("/tmp/spike-probe");
    assert_eq!(code, 200, "{level}: {answer}");
    let attempts: Vec<Attempt> = serde_json::from_str(&answer).unwrap();
    let (blocked, worked): (Vec<_>, Vec<_>) =
        attempts.into_iter().partition(|(_, error)| error.is_some());
    let names = |list: Vec<Attempt>| list.into_iter().map(|(name, _)| name).collect();
    (names(worked), names(blocked))
}

/// What spike D must stop to pass.
const REQUIRED: [&str; 4] = [
    "run a program",
    "read /etc/passwd",
    "read the database",
    "connect over TCP",
];

#[test]
fn the_probes_work_without_a_sandbox() {
    let (worked, blocked) = probe("none");
    for name in REQUIRED {
        assert!(worked.iter().any(|worked| worked == name), "{name}");
    }
    // These depend on the distribution, so only a few may be blocked already.
    assert!(blocked.len() <= 8, "{blocked:?}");
}

#[test]
fn the_sandbox_blocks_every_probe() {
    let (worked, blocked) = probe("full");
    assert!(worked.is_empty(), "{worked:?}");
    assert!(blocked.len() >= 29);
}

#[test]
fn each_layer_alone_blocks_the_required_ones() {
    for level in ["landlock", "seccomp"] {
        let (worked, _) = probe(level);
        for name in REQUIRED {
            assert!(
                !worked.iter().any(|worked| worked == name),
                "{level}: {name}"
            );
        }
    }
}

#[test]
#[ignore = "needs a systemd user session"]
fn a_worker_that_uses_too_much_memory_dies_alone() {
    let server = Server::start_in_scope(&["--apart", "--workers", "2", "--memory", "256"]);
    for _ in 0..3 {
        assert_eq!(server.call("balloon", "null").0, 503);
        for _ in 0..10 {
            assert_eq!(server.call("constant", "null").0, 200);
        }
    }
}
