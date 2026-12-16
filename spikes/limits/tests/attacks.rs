//! Runs each attack in a process of its own, since one that beats the limits
//! takes the whole process with it.

use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use spike_limits::attacks::{ATTACKS, Expect};

fn spawn(args: &[&str]) -> Child {
    Command::new(env!("CARGO_BIN_EXE_spike-limits"))
        .args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap()
}

/// Waits for the process, killing it at the deadline. `None` means killed.
fn finish(mut child: Child, limit: Duration) -> Option<bool> {
    let start = Instant::now();
    while start.elapsed() < limit {
        if let Some(status) = child.try_wait().unwrap() {
            return Some(status.success());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    child.kill().unwrap();
    child.wait().unwrap();
    None
}

#[test]
fn limits_stop_attacks_without_hurting_other_requests() {
    let failed: Vec<_> = ATTACKS
        .iter()
        .filter(|(_, expect, _)| *expect != Expect::KillOnly)
        .filter(|(name, ..)| {
            finish(spawn(&["attack", name]), Duration::from_secs(20)) != Some(true)
        })
        .map(|(name, ..)| name)
        .collect();
    assert!(failed.is_empty(), "not contained: {failed:?}");
}

/// If this fails because an attack now ends in time, V8 has improved: move that
/// attack to the group above.
#[test]
fn some_attacks_need_the_process_killed() {
    for (name, expect, _) in ATTACKS {
        if *expect == Expect::KillOnly {
            let ended = finish(spawn(&["attack", name]), Duration::from_secs(2));
            assert_eq!(ended, None, "{name} ended without being killed");
        }
    }
}

#[test]
fn many_attacks_in_a_row_are_contained() {
    assert_eq!(
        finish(spawn(&["soak", "200"]), Duration::from_secs(300)),
        Some(true)
    );
}

/// The same, with every runtime started from an app saved in its snapshot.
#[test]
fn limits_also_hold_for_saved_apps() {
    let child = Command::new(env!("CARGO_BIN_EXE_spike-limits"))
        .args(["soak", "200"])
        .env("SPIKE_SAVED", "1")
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    assert_eq!(finish(child, Duration::from_secs(300)), Some(true));
}
