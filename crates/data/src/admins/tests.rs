use tempfile::TempDir;

use super::*;
use crate::Folder;

const NOW: i64 = 1_800_000_000;

fn passkey(id: u8) -> NewPasskey {
    NewPasskey {
        id: vec![id],
        key: vec![1, 2, 3],
        count: 0,
        name: "Chrome on macOS".into(),
    }
}

fn hash(text: &str) -> Hash {
    let mut hash = [0; 32];
    hash[..text.len()].copy_from_slice(text.as_bytes());
    hash
}

fn admins() -> (TempDir, Admins) {
    let parent = TempDir::new().unwrap();
    let admins = Folder::new(parent.path().join("data")).admins().unwrap();
    (parent, admins)
}

#[test]
fn the_first_admin_comes_from_the_first_code() {
    let (_parent, admins) = admins();
    assert!(!admins.has_any().unwrap());
    assert!(admins.first_code(&hash("old"), NOW).unwrap());
    // A new code replaces the one from before.
    assert!(admins.first_code(&hash("code"), NOW).unwrap());
    assert_eq!(admins.invited(&hash("old"), NOW).unwrap(), None);
    let invite = admins.invited(&hash("code"), NOW).unwrap().unwrap();
    assert_eq!(
        invite,
        Invite {
            name: None,
            role: Role::Owner,
            exists: false
        }
    );
    // Only for an hour.
    assert_eq!(
        admins.invited(&hash("code"), NOW + CODE_TIME).unwrap(),
        None
    );

    let joined = admins.join(
        &hash("code"),
        "rob",
        "a1",
        &passkey(1),
        &hash("s1"),
        NOW + 10,
    );
    let rob = Admin {
        id: "a1".into(),
        name: "rob".into(),
        role: Role::Owner,
    };
    assert_eq!(joined.unwrap(), Joined::In(rob.clone()));
    assert!(admins.has_any().unwrap());
    // Once only.
    let again = admins.join(
        &hash("code"),
        "sam",
        "a2",
        &passkey(2),
        &hash("s2"),
        NOW + 10,
    );
    assert_eq!(again.unwrap(), Joined::NoCode);
    // And not again while there is an admin.
    assert!(!admins.first_code(&hash("code"), NOW).unwrap());
    assert_eq!(admins.session(&hash("s1"), NOW + 20).unwrap(), Some(rob));
}

#[test]
fn the_first_code_stops_working_when_an_admin_exists() {
    let (_parent, admins) = admins();
    admins.first_code(&hash("first"), NOW).unwrap();
    admins
        .invite("sam", Some(Role::Viewer), &hash("sam"), NOW)
        .unwrap();
    let joined = admins.join(&hash("sam"), "ignored", "a1", &passkey(1), &hash("s1"), NOW);
    let sam = Admin {
        id: "a1".into(),
        name: "sam".into(),
        role: Role::Viewer,
    };
    assert_eq!(joined.unwrap(), Joined::In(sam));
    let first = admins.join(&hash("first"), "rob", "a2", &passkey(2), &hash("s2"), NOW);
    assert_eq!(first.unwrap(), Joined::NoCode);
    let first = admins.join(&hash("first"), "sam", "a2", &passkey(2), &hash("s2"), NOW);
    assert_eq!(admins.list().unwrap().len(), 1);
    assert!(first.is_ok());
}

#[test]
fn codes_add_passkeys_for_admins_who_exist() {
    let (_parent, admins) = admins();
    assert!(
        !admins
            .invite("rob", Some(Role::Owner), &hash("c1"), NOW)
            .unwrap()
    );
    admins
        .join(&hash("c1"), "", "a1", &passkey(1), &hash("s1"), NOW)
        .unwrap();
    // A new code, without a role or with the same.
    assert!(admins.invite("rob", None, &hash("c2"), NOW).unwrap());
    assert!(
        admins
            .invite("rob", Some(Role::Owner), &hash("c3"), NOW)
            .unwrap()
    );
    // The newest replaces the others.
    assert_eq!(admins.invited(&hash("c2"), NOW).unwrap(), None);
    let invite = admins.invited(&hash("c3"), NOW).unwrap().unwrap();
    assert_eq!(
        invite,
        Invite {
            name: Some("rob".into()),
            role: Role::Owner,
            exists: true
        }
    );
    let wrong = admins.invite("rob", Some(Role::Viewer), &hash("c4"), NOW);
    assert!(wrong.unwrap_err().contains("admin role rob"));

    // A passkey that is stored already.
    let taken = admins.join(&hash("c3"), "", "x", &passkey(1), &hash("s2"), NOW);
    assert_eq!(taken.unwrap(), Joined::PasskeyTaken);
    admins.invite("rob", None, &hash("c5"), NOW).unwrap();
    let joined = admins
        .join(&hash("c5"), "", "x", &passkey(2), &hash("s2"), NOW)
        .unwrap();
    assert!(matches!(joined, Joined::In(Admin { ref id, .. }) if id == "a1"));
    let listed = admins.list().unwrap();
    assert_eq!((listed.len(), listed[0].passkeys), (1, 2));

    for one in 3..=MOST_PASSKEYS as u8 {
        admins.invite("rob", None, &hash("c6"), NOW).unwrap();
        admins
            .join(&hash("c6"), "", "x", &passkey(one), &hash("s3"), NOW)
            .unwrap();
        admins.end_session(&hash("s3")).unwrap();
    }
    admins.invite("rob", None, &hash("c7"), NOW).unwrap();
    let full = admins.join(&hash("c7"), "", "x", &passkey(99), &hash("s4"), NOW);
    assert_eq!(full.unwrap(), Joined::TooManyPasskeys);
}

#[test]
fn passkeys_sign_in_while_their_count_goes_up() {
    let (_parent, admins) = admins();
    admins
        .invite("rob", Some(Role::Admin), &hash("c1"), NOW)
        .unwrap();
    let mut key = passkey(1);
    key.count = 5;
    admins
        .join(&hash("c1"), "", "a1", &key, &hash("s1"), NOW)
        .unwrap();
    assert_eq!(
        admins.find_passkey(&[1]).unwrap(),
        Some(("a1".into(), vec![1, 2, 3]))
    );
    assert_eq!(admins.find_passkey(&[9]).unwrap(), None);
    assert_eq!(admins.sign_in(&[1], 5, &hash("s2"), NOW).unwrap(), None);
    let rob = admins.sign_in(&[1], 6, &hash("s2"), NOW).unwrap().unwrap();
    assert_eq!(rob.name, "rob");
    assert_eq!(admins.session(&hash("s2"), NOW).unwrap(), Some(rob));
    assert_eq!(admins.sign_in(&[9], 7, &hash("s3"), NOW).unwrap(), None);
}

#[test]
fn sessions_end_when_idle_or_old() {
    let (_parent, admins) = admins();
    admins
        .invite("rob", Some(Role::Owner), &hash("c1"), NOW)
        .unwrap();
    admins
        .join(&hash("c1"), "", "a1", &passkey(1), &hash("s1"), NOW)
        .unwrap();
    let mut at = NOW;
    // Each use keeps it, up to the longest.
    while at + IDLE / 2 < NOW + LONGEST {
        at += IDLE / 2;
        assert!(
            admins.session(&hash("s1"), at).unwrap().is_some(),
            "at {}",
            at - NOW
        );
    }
    assert!(
        admins
            .session(&hash("s1"), NOW + LONGEST)
            .unwrap()
            .is_none()
    );

    admins.invite("rob", None, &hash("c2"), NOW).unwrap();
    admins
        .join(&hash("c2"), "", "x", &passkey(2), &hash("s2"), NOW)
        .unwrap();
    assert!(admins.session(&hash("s2"), NOW + IDLE).unwrap().is_none());

    admins.invite("rob", None, &hash("c3"), NOW).unwrap();
    admins
        .join(&hash("c3"), "", "x", &passkey(3), &hash("s3"), NOW)
        .unwrap();
    assert!(admins.sign_out("rob").unwrap());
    assert!(!admins.sign_out("nobody").unwrap());
    assert!(admins.session(&hash("s3"), NOW).unwrap().is_none());
}

#[test]
fn reading_in_the_background_does_not_keep_a_session() {
    let (_parent, admins) = admins();
    admins.invite("rob", None, &hash("c1"), NOW).unwrap();
    admins
        .join(&hash("c1"), "", "x", &passkey(1), &hash("s1"), NOW)
        .unwrap();
    // A page that asks every minute, with nobody there.
    let mut at = NOW;
    while at + 60 < NOW + IDLE {
        at += 60;
        assert!(admins.session_unused(&hash("s1"), at).unwrap().is_some());
    }
    assert!(
        admins
            .session_unused(&hash("s1"), NOW + IDLE)
            .unwrap()
            .is_none()
    );
    assert!(admins.session(&hash("s1"), NOW + IDLE).unwrap().is_none());
}

#[test]
fn there_is_always_an_owner() {
    let (_parent, admins) = admins();
    for (name, number) in [("rob", 1), ("sam", 2)] {
        admins
            .invite(name, Some(Role::Owner), &hash(name), NOW)
            .unwrap();
        admins
            .join(&hash(name), "", name, &passkey(number), &hash(name), NOW)
            .unwrap();
    }
    assert_eq!(admins.set_role("rob", Role::Viewer).unwrap(), Changed::Done);
    assert_eq!(
        admins.set_role("sam", Role::Admin).unwrap(),
        Changed::LastOwner
    );
    assert_eq!(admins.remove("sam").unwrap(), Changed::LastOwner);
    assert_eq!(
        admins.set_role("nobody", Role::Admin).unwrap(),
        Changed::Missing
    );
    // The new role counts from the next request.
    assert_eq!(
        admins.session(&hash("rob"), NOW).unwrap().unwrap().role,
        Role::Viewer
    );
    assert_eq!(admins.remove("rob").unwrap(), Changed::Done);
    assert_eq!(admins.session(&hash("rob"), NOW).unwrap(), None);
    assert_eq!(admins.find_passkey(&[1]).unwrap(), None);
    assert_eq!(admins.remove("rob").unwrap(), Changed::Missing);
}

#[test]
fn names_are_plain() {
    for wrong in ["", " rob", "rob ", "a\nb", &"x".repeat(61)] {
        assert!(check_name(wrong).is_err(), "{wrong:?}");
    }
    assert!(check_name("Rob Higgins · ops").is_ok());
    assert_eq!(Role::parse("owner"), Ok(Role::Owner));
    assert!(Role::parse("root").is_err());
}

#[test]
fn operators_turn_agents_off_for_the_app_a_role_or_a_tool() {
    let (_parent, admins) = admins();
    assert_eq!(admins.agents_off().unwrap(), AgentsOff::default());
    assert_eq!(admins.agents_off().unwrap().refusal("buyer", "look"), None);

    let tool = Switch::Tool("look".into());
    assert!(admins.set_agents(&tool, false).unwrap());
    assert!(!admins.set_agents(&tool, false).unwrap());
    let off = admins.agents_off().unwrap();
    assert!(off.refusal("buyer", "look").unwrap().contains("this tool"));
    assert_eq!(off.refusal("buyer", "order"), None);

    assert!(
        admins
            .set_agents(&Switch::Role("buyer".into()), false)
            .unwrap()
    );
    let off = admins.agents_off().unwrap();
    assert!(off.refusal("buyer", "order").unwrap().contains("role"));
    assert_eq!(off.refusal("seller", "order"), None);

    assert!(admins.set_agents(&Switch::App, false).unwrap());
    let off = admins.agents_off().unwrap();
    assert!(
        off.refusal("seller", "order")
            .unwrap()
            .contains("turned off agent access,")
    );

    for switch in [Switch::App, Switch::Role("buyer".into()), tool] {
        assert!(admins.set_agents(&switch, true).unwrap());
    }
    assert_eq!(admins.agents_off().unwrap(), AgentsOff::default());
}

#[test]
fn tokens_read_as_viewers_until_they_end() {
    let (_parent, admins) = admins();
    admins.first_code(&hash("first"), NOW).unwrap();
    let joined = admins.join(&hash("first"), "rob", "a1", &passkey(1), &hash("s"), NOW);
    let Joined::In(rob) = joined.unwrap() else {
        panic!("the first admin joins");
    };
    assert_eq!(rob.role, Role::Owner);
    let make = |id: &str, token: &str| {
        admins.make_token(&rob.id, id, "laptop", &hash(token), NOW + 90 * 86_400, NOW)
    };
    assert_eq!(make("t1", "token").unwrap(), Some(()));
    assert!(
        admins
            .make_token(&rob.id, "t0", " ", &hash("x"), NOW + 60, NOW)
            .is_err()
    );
    assert_eq!(
        admins
            .make_token("nobody", "t2", "x", &hash("y"), NOW + 60, NOW)
            .unwrap(),
        None
    );

    let found = admins.token_admin(&hash("token"), NOW).unwrap().unwrap();
    assert_eq!((found.name.as_str(), found.role), ("rob", Role::Viewer));
    assert_eq!(admins.token_admin(&hash("other"), NOW).unwrap(), None);
    assert_eq!(
        admins
            .token_admin(&hash("token"), NOW + 90 * 86_400)
            .unwrap(),
        None
    );
    let listed = admins.tokens(NOW).unwrap();
    assert_eq!(
        (listed.len(), listed[0].admin.as_str(), listed[0].used),
        (1, "rob", Some(NOW))
    );

    for number in 2..=MOST_TOKENS {
        make(&format!("t{number}"), &format!("token{number}"))
            .unwrap()
            .unwrap();
    }
    assert_eq!(make("t99", "token99").unwrap(), None, "at most ten");

    assert_eq!(admins.end_token("t1").unwrap().as_deref(), Some("laptop"));
    assert_eq!(admins.end_token("t1").unwrap(), None);
    assert_eq!(admins.token_admin(&hash("token"), NOW).unwrap(), None);
}
