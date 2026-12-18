use tempfile::TempDir;

use super::*;
use crate::Folder;

fn entry(actor: Actor, action: &'static str, subject: &str) -> NewEntry {
    NewEntry {
        actor,
        action,
        subject: Some(subject.into()),
        detail: None,
        request: None,
    }
}

#[test]
fn entries_come_before_their_action() {
    let parent = TempDir::new().unwrap();
    let folder = Folder::new(parent.path().join("data"));
    let audit = folder.audit().unwrap();
    let operator = Actor::Operator("rob".into());
    // Later than what comes first, which uses the clock.
    let at = now() + 60_000;

    let done = audit.record(&entry(operator.clone(), "users.role", "u1"), || Ok(5));
    assert_eq!(done, Ok(5));
    let failed: Result<()> = audit.record(&entry(operator.clone(), "users.role", "u2"), || {
        Err("no such user".into())
    });
    assert!(failed.is_err());
    // Cut off before it ended.
    let cut = audit
        .begin(
            &entry(Actor::User("u1".into()), "password.change", "u1"),
            at,
        )
        .unwrap();
    // Two in the same millisecond still get an order.
    let same = audit
        .begin(&entry(Actor::User("u3".into()), "token.add", "u3"), at)
        .unwrap();
    assert!(same > cut);
    let late = audit
        .begin(&entry(Actor::User("u3".into()), "x", "u3"), at - 1000)
        .unwrap();
    assert!(late > same, "always later than the last one");

    // Another process at the same time.
    let other = Folder::new(parent.path().join("data")).audit().unwrap();
    other
        .record(&entry(operator, "snapshot.create", "daily"), || Ok(()))
        .unwrap();

    let all = audit
        .entries(&Filter {
            limit: 10,
            ..Filter::default()
        })
        .unwrap();
    let summary: Vec<_> = all
        .iter()
        .map(|one| (one.action.as_str(), one.done))
        .collect();
    assert_eq!(
        summary,
        [
            ("users.role", Some(true)),
            ("users.role", Some(false)),
            ("password.change", None),
            ("token.add", None),
            ("x", None),
            ("snapshot.create", Some(true)),
        ]
    );
    let about = |ids: &[&str]| Filter {
        about: ids.iter().map(|id| id.to_string()).collect(),
        limit: 10,
        ..Filter::default()
    };
    let of_u1 = audit.entries(&about(&["u1"])).unwrap();
    assert_eq!(of_u1.len(), 2);
    // An operator who has a user's ID as name is not that user.
    let rob = audit.entries(&about(&["rob"])).unwrap();
    assert!(rob.is_empty());
    let last = audit
        .entries(&Filter {
            limit: 1,
            ..Filter::default()
        })
        .unwrap();
    assert_eq!(last[0].action, "snapshot.create");

    audit.end_about(cut, true, "u9").unwrap();
    assert_eq!(
        audit.find(cut).unwrap().unwrap().subject.as_deref(),
        Some("u9")
    );
    assert_eq!(audit.find(cut).unwrap().unwrap().time(), at);

    // Old ones go, by age only: first the two from now, then the rest.
    assert_eq!(audit.trim(at - 500).unwrap(), 2);
    assert_eq!(audit.trim(at + 1).unwrap(), 4);
}

#[test]
fn nothing_happens_without_an_entry() {
    let parent = TempDir::new().unwrap();
    let folder = Folder::new(parent.path().join("data"));
    let audit = folder.audit().unwrap();
    audit
        .connection
        .lock()
        .unwrap()
        .execute_batch("DROP TABLE entries")
        .unwrap();
    let mut happened = false;
    let result = audit.record(&entry(Actor::User("u1".into()), "token.add", "u1"), || {
        happened = true;
        Ok(())
    });
    assert!(
        result
            .unwrap_err()
            .contains("audit trail cannot be written")
    );
    assert!(!happened);
}
