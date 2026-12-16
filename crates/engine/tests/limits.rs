mod common;

use std::time::Duration;

use common::attacks::{self, ATTACKS, Expect};

#[test]
fn limits_stop_attacks_without_hurting_other_calls() {
    let mut names: Vec<_> = ATTACKS
        .iter()
        .filter(|(_, expect, _)| *expect != Expect::KillOnly)
        .map(|(name, ..)| *name)
        .collect();
    // Several in a row, since one can leave damage that only the next one shows.
    names.extend(names.clone());
    let result = attacks::app().attack(&names, Duration::from_secs(120));
    assert_eq!(result, Some(Ok(())));
}

/// These are why the server must be able to kill a worker. If this fails because
/// one now ends in time, V8 has improved: move it to the others.
#[test]
fn some_attacks_need_the_process_killed() {
    let app = attacks::app();
    for (name, expect, _) in ATTACKS {
        if *expect == Expect::KillOnly {
            let ended = app.attack(&[name], Duration::from_secs(2));
            assert_eq!(ended, None, "{name} ended without being killed");
        }
    }
}
