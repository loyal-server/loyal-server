use tempfile::TempDir;

use super::*;
use crate::{Folder, Look};

const MINUTE: i64 = 60_000;
/// 2026-12-18, in milliseconds.
const NOW: i64 = 1_797_586_200_000;

fn request(at_ms: i64, name: &str, status: u16) -> Request {
    Request {
        id: at_ms << TIME_SHIFT | 7,
        kind: Kind::Endpoint,
        name: name.into(),
        method: "POST".into(),
        status,
        error: (status >= 400).then(|| "internal".into()),
        took_us: 1500,
        queued_us: None,
        writing_us: None,
        memory: None,
        bytes_in: Some(2),
        bytes_out: Some(10),
        user: Some("u1".into()),
        way: Some(Way::Token),
        proxy_id: None,
        grant: None,
    }
}

fn line(at_ms: i64, request: Option<&Request>, level: u8, message: &str) -> NewLine {
    NewLine {
        at_ms,
        request: request.map(|request| request.id),
        level,
        endpoint: request.map(|request| request.name.clone()),
        message: message.into(),
    }
}

fn messages(found: &[Recorded]) -> Vec<String> {
    let mut all = Vec::new();
    for recorded in found {
        match recorded {
            Recorded::Request(request, lines) => {
                all.push(format!("{} {}", request.name, request.status));
                all.extend(lines.iter().map(|line| format!("  {}", line.message)));
            }
            Recorded::Line(line) => all.push(line.message.clone()),
        }
    }
    all
}

#[test]
fn requests_and_lines_are_found_by_time_name_and_errors() {
    let parent = TempDir::new().unwrap();
    let folder = Folder::new(parent.path().join("data"));
    assert!(folder.telemetry_reader().unwrap().is_none());
    let mut telemetry = folder.telemetry().unwrap();
    let reader = folder.telemetry_reader().unwrap().unwrap();

    let first = request(NOW - 10 * MINUTE, "a", 200);
    let second = request(NOW - 5 * MINUTE, "b", 500);
    let third = request(NOW - MINUTE, "a", 200);
    let lines = [
        line(NOW - 20 * MINUTE, None, 1, "started"),
        line(NOW - 10 * MINUTE, Some(&first), 1, "one"),
        line(NOW - 5 * MINUTE, Some(&second), 3, "broken"),
        line(NOW - 3 * MINUTE, None, 3, "the mail server is gone"),
        line(NOW - MINUTE, Some(&third), 3, "handled, but bad"),
        // The clock went back, and the line still comes later.
        line(NOW - 30 * MINUTE, Some(&third), 1, "after"),
    ];
    let requests = [first.clone(), second.clone(), third.clone()];
    telemetry.write(&requests, &lines).unwrap();
    // The same request again changes nothing.
    telemetry.write(&requests[..1], &[]).unwrap();

    let all = Filter {
        limit: 100,
        ..Filter::default()
    };
    assert_eq!(
        messages(&reader.recent(&all).unwrap()),
        [
            "started",
            "a 200",
            "  one",
            "b 500",
            "  broken",
            "the mail server is gone",
            "a 200",
            "  handled, but bad",
            "  after",
        ]
    );
    let last = Filter {
        limit: 2,
        ..all.clone()
    };
    assert_eq!(
        messages(&reader.recent(&last).unwrap()),
        [
            "the mail server is gone",
            "a 200",
            "  handled, but bad",
            "  after"
        ]
    );
    let named = Filter {
        name: Some("a".into()),
        ..all.clone()
    };
    assert_eq!(
        messages(&reader.recent(&named).unwrap()),
        ["a 200", "  one", "a 200", "  handled, but bad", "  after"]
    );
    let errors = Filter {
        errors: true,
        since_ms: Some(NOW - 6 * MINUTE),
        ..all.clone()
    };
    assert_eq!(
        messages(&reader.recent(&errors).unwrap()),
        [
            "b 500",
            "  broken",
            "the mail server is gone",
            "a 200",
            "  handled, but bad",
            "  after",
        ]
    );
    let (found, lines) = reader.request(second.id).unwrap();
    assert_eq!(found, Some(second));
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].endpoint.as_deref(), Some("b"));
    assert_eq!(time_of(lines[0].id), NOW - 5 * MINUTE);
    assert_eq!(reader.request(1).unwrap(), (None, Vec::new()));

    // A new writer goes on after the last line.
    drop(telemetry);
    let mut telemetry = folder.telemetry().unwrap();
    telemetry
        .write(&[], &[line(NOW, None, 1, "restarted")])
        .unwrap();
    let found = reader.recent(&all).unwrap();
    assert_eq!(messages(&found).last().unwrap(), "restarted");

    telemetry.add_dropped(NOW, 3).unwrap();
    telemetry.add_dropped(NOW + 1000, 2).unwrap();
    assert_eq!(reader.dropped(NOW - MINUTE).unwrap(), 5);
    assert_eq!(reader.dropped(NOW + MINUTE).unwrap(), 0);
}

#[test]
fn old_entries_go_and_the_file_stays_small() {
    let parent = TempDir::new().unwrap();
    let folder = Folder::new(parent.path().join("data"));
    let mut telemetry = folder.telemetry().unwrap();
    let mode: i64 = (telemetry.connection)
        .query_row("PRAGMA auto_vacuum", [], |row| row.get(0))
        .unwrap();
    assert_eq!(mode, 2, "incremental");

    // A day of requests, one every 10 seconds, with a long line each.
    let long = "x".repeat(LONGEST_LINE * 2);
    let day = 24 * 60 * MINUTE;
    let start = NOW - day;
    for batch in 0..18 {
        let mut requests = Vec::new();
        let mut lines = Vec::new();
        for one in 0..480 {
            let at = start + (batch * 480 + one) * 10_000;
            let request = request(at, "a", 200);
            lines.push(line(at, Some(&request), 1, &long));
            requests.push(request);
        }
        telemetry.write(&requests, &lines).unwrap();
    }
    telemetry.add_dropped(start, 1).unwrap();
    let count = |telemetry: &Telemetry, table: &str| -> i64 {
        let query = format!("SELECT count(*) FROM {table}");
        telemetry
            .connection
            .query_row(&query, [], |row| row.get(0))
            .unwrap()
    };
    assert_eq!(count(&telemetry, "requests"), 8640);
    let length: i64 = (telemetry.connection)
        .query_row("SELECT max(length(message)) FROM lines", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(length as usize, LONGEST_LINE, "lines are cut");
    let size = || {
        std::fs::metadata(parent.path().join("data/telemetry.db"))
            .unwrap()
            .len()
    };
    let checkpoint = |telemetry: &Telemetry| {
        (telemetry.connection)
            .execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")
            .unwrap();
    };
    checkpoint(&telemetry);
    let full = size();
    assert!(full > 140_000_000, "{full}");

    // Half the day is too old.
    let deleted = telemetry
        .trim(NOW - day / 2, NOW - day / 2, u64::MAX)
        .unwrap();
    assert_eq!(deleted, 8640);
    assert_eq!(count(&telemetry, "requests"), 4320);
    assert_eq!(count(&telemetry, "dropped"), 0);
    checkpoint(&telemetry);
    assert!(size() < full * 6 / 10, "{} of {full}", size());

    // Then too large: the oldest go until 20 MB are left.
    telemetry.trim(NOW - day, NOW - day, 20_000_000).unwrap();
    let left = count(&telemetry, "requests");
    assert!((400..1300).contains(&left), "{left}");
    checkpoint(&telemetry);
    assert!(size() < 25_000_000, "{}", size());
    let first: i64 = (telemetry.connection)
        .query_row("SELECT min(id) FROM requests", [], |row| row.get(0))
        .unwrap();
    assert!(time_of(first) > NOW - day / 6, "the newest are kept");
}

#[test]
fn a_file_of_a_newer_server_is_left_alone() {
    let parent = TempDir::new().unwrap();
    let folder = Folder::new(parent.path().join("data"));
    let telemetry = folder.telemetry().unwrap();
    telemetry
        .connection
        .execute_batch("PRAGMA user_version = 99")
        .unwrap();
    drop(telemetry);
    let problem = folder.telemetry().err().unwrap();
    assert!(problem.contains("newer version"), "{problem}");
    assert!(
        folder
            .telemetry_reader()
            .err()
            .unwrap()
            .contains("another version")
    );
}

#[test]
fn cut_ends_at_a_character() {
    assert_eq!(cut("abc", 5), "abc");
    assert_eq!(cut("aé", 2), "a");
    assert_eq!(cut("aéb", 3), "aé");
}

#[test]
fn times_give_percentiles_within_a_few_percent() {
    let mut times = Times::default();
    assert_eq!(times.percentile(0.5), None);
    // 1 to 10,000 µs, once each.
    (1..=10_000).for_each(|micros| times.add(micros));
    for (share, truth) in [(0.5, 5000.0), (0.95, 9500.0), (0.99, 9900.0)] {
        let found = times.percentile(share).unwrap();
        assert!((found / truth - 1.0).abs() < 0.05, "{share}: {found}");
    }
    let mut other = Times::default();
    other.add(0);
    other.add(-5);
    times.merge(&other);
    assert_eq!(times.count(), 10_002);
    assert_eq!(Times::read(&times.write()), times);
    assert!(times.write().len() < 1000, "it stays small");
}

#[test]
fn summaries_add_up_per_minute() {
    let parent = TempDir::new().unwrap();
    let folder = Folder::new(parent.path().join("data"));
    let mut telemetry = folder.telemetry().unwrap();
    let reader = folder.telemetry_reader().unwrap().unwrap();
    let summary = |calls, micros: i64, memory| {
        let mut took = Times::default();
        (0..calls).for_each(|_| took.add(micros));
        Summary {
            calls,
            errors: 1,
            refused: 0,
            limited: 2,
            took,
            queued_us: 10 * calls,
            writing_us: 0,
            memory,
        }
    };
    let minute = NOW / MINUTE;
    let key = |minutes_ago: i64, name: &str| (minute - minutes_ago, Kind::Endpoint, name.into());
    let mut first = std::collections::BTreeMap::new();
    first.insert(key(0, "a"), summary(3, 1000, 5));
    first.insert(key(1, "a"), summary(1, 4000, 9));
    first.insert(key(100, "a"), summary(1, 1, 1));
    first.insert(key(0, "b"), summary(2, 1000, 1));
    telemetry.add_summaries(&first).unwrap();
    // Later in the same minute.
    let mut second = std::collections::BTreeMap::new();
    second.insert(key(0, "a"), summary(4, 2000, 7));
    telemetry.add_summaries(&second).unwrap();

    let found = reader.summaries(NOW - 10 * MINUTE).unwrap();
    let a = &found[&(Kind::Endpoint, "a".to_string())];
    assert_eq!((a.calls, a.errors, a.limited), (8, 3, 6));
    assert_eq!((a.queued_us, a.memory), (80, 9));
    assert_eq!(a.took.count(), 8);
    let median = a.took.percentile(0.5).unwrap();
    assert!((1900.0..2100.0).contains(&median), "{median}");
    assert_eq!(found.len(), 2);
    assert_eq!(
        reader.summaries(NOW - 1000 * MINUTE).unwrap()[&(Kind::Endpoint, "a".into())].calls,
        9
    );

    // Summaries stay longer than requests.
    telemetry.trim(NOW, NOW - 50 * MINUTE, u64::MAX).unwrap();
    assert_eq!(
        reader.summaries(0).unwrap()[&(Kind::Endpoint, "a".into())].calls,
        8
    );
}

#[test]
fn a_file_of_the_first_version_gets_summaries() {
    let parent = TempDir::new().unwrap();
    let folder = Folder::new(parent.path().join("data"));
    let telemetry = folder.telemetry().unwrap();
    // As step 2 of phase 08 left it.
    telemetry
        .connection
        .execute_batch(
            "DROP TABLE minutes; DROP INDEX requests_of_grant;
             ALTER TABLE requests DROP COLUMN grant_id; PRAGMA user_version = 1;",
        )
        .unwrap();
    telemetry
        .connection
        .execute(
            "INSERT INTO lines (id, level, message) VALUES (1, 1, 'kept')",
            [],
        )
        .unwrap();
    drop(telemetry);
    assert!(
        folder.telemetry_reader().is_err(),
        "not before the server updates it"
    );
    let telemetry = folder.telemetry().unwrap();
    assert_eq!(telemetry.last_line, 1);
    let reader = folder.telemetry_reader().unwrap().unwrap();
    assert!(reader.summaries(0).unwrap().is_empty());
}

#[test]
fn an_agent_s_calls_are_found_by_its_grant() {
    let parent = TempDir::new().unwrap();
    let folder = Folder::new(parent.path().join("data"));
    let mut telemetry = folder.telemetry().unwrap();
    let with = |at_ms, name: &str, grant: Option<&str>, kind| Request {
        grant: grant.map(String::from),
        kind,
        way: grant.map(|_| Way::Agent),
        ..request(at_ms, name, 200)
    };
    let requests = [
        with(NOW - 10 * MINUTE, "old", Some("g1"), Kind::Endpoint),
        Request {
            error: Some("not_found".into()),
            ..with(NOW - 5 * MINUTE, "a", Some("g1"), Kind::Endpoint)
        },
        with(NOW - 4 * MINUTE, "/mcp", Some("g1"), Kind::Page),
        with(NOW - 3 * MINUTE, "b", Some("g2"), Kind::Endpoint),
        with(NOW - 2 * MINUTE, "c", None, Kind::Endpoint),
        with(NOW - MINUTE, "d", Some("g1"), Kind::Endpoint),
    ];
    telemetry.write(&requests, &[]).unwrap();
    let reader = folder.telemetry_reader().unwrap().unwrap();
    let names = |since, limit| {
        let found = reader.of_grant("g1", since, limit).unwrap();
        found
            .into_iter()
            .map(|request| request.name)
            .collect::<Vec<_>>()
    };
    assert_eq!(names(NOW - 6 * MINUTE, 10), ["d", "a"]);
    assert_eq!(names(0, 1), ["d"]);
    let found = reader.of_grant("g1", 0, 1).unwrap();
    assert_eq!(
        (found[0].way, found[0].grant.as_deref()),
        (Some(Way::Agent), Some("g1"))
    );
    let activity = |grant| reader.grant_activity(grant, NOW - 6 * MINUTE).unwrap();
    assert_eq!(activity("g1"), (2, 1));
    assert_eq!(activity("g2"), (1, 0));
    assert_eq!(activity("g3"), (0, 0));
}

#[test]
fn minutes_are_added_up_step_by_step() {
    let parent = TempDir::new().unwrap();
    let folder = Folder::new(parent.path().join("data"));
    let mut telemetry = folder.telemetry().unwrap();
    let reader = folder.telemetry_reader().unwrap().unwrap();
    let summary = |calls, micros: i64| {
        let mut took = Times::default();
        (0..calls).for_each(|_| took.add(micros));
        Summary {
            calls,
            errors: 1,
            took,
            ..Summary::default()
        }
    };
    // A minute that starts a step of 15.
    let start = NOW / MINUTE / 15 * 15;
    let endpoint = |minute, name: &str| (minute, Kind::Endpoint, name.into());
    let mut all = std::collections::BTreeMap::new();
    all.insert(endpoint(start, "a"), summary(3, 1000));
    all.insert(endpoint(start + 14, "b"), summary(2, 1000));
    all.insert((start + 1, Kind::File, String::new()), summary(5, 900_000));
    all.insert(endpoint(start - 30, "a"), summary(1, 1000));
    // Before the first step, and after the last.
    all.insert(endpoint(start - 31, "a"), summary(100, 1000));
    all.insert(endpoint(start + 15, "a"), summary(100, 1000));
    telemetry.add_summaries(&all).unwrap();

    let of_a = reader
        .over_time((start + 3) * MINUTE, 15, 3, Some("a"))
        .unwrap();
    assert_eq!(of_a.buckets[2].calls, 3);
    assert_eq!(of_a.names.len(), 1);
    let found = reader.over_time((start + 3) * MINUTE, 15, 3, None).unwrap();
    let steps: Vec<_> = found
        .buckets
        .iter()
        .map(|one| (one.start_ms / MINUTE - start, one.calls, one.errors))
        .collect();
    assert_eq!(steps, [(-30, 1, 1), (-15, 0, 0), (0, 10, 3)]);
    // Files are calls, but their times are left out.
    let slowest = found.buckets[2].took.percentile(1.0).unwrap();
    assert!(slowest < 2000.0, "{slowest}");
    assert_eq!(found.names[&(Kind::Endpoint, "a".to_string())].calls, 4);
}

#[test]
fn agents_that_called_are_found_by_their_grants() {
    let parent = TempDir::new().unwrap();
    let folder = Folder::new(parent.path().join("data"));
    let mut telemetry = folder.telemetry().unwrap();
    let call = |at, grant: Option<&str>| Request {
        grant: grant.map(String::from),
        ..request(at, "a", 200)
    };
    let requests = [
        call(NOW - 10 * MINUTE, Some("old")),
        call(NOW, Some("one")),
        call(NOW + 1, Some("two")),
        call(NOW + 2, Some("one")),
        call(NOW + 3, None),
    ];
    telemetry.write(&requests, &[]).unwrap();
    let reader = folder.telemetry_reader().unwrap().unwrap();
    let found = reader.grants_since(NOW).unwrap();
    assert_eq!(
        found,
        [("one".into(), NOW + 2, 2), ("two".into(), NOW + 1, 1)]
    );
}

#[test]
fn requests_and_lines_are_searched_and_sorted() {
    let parent = TempDir::new().unwrap();
    let folder = Folder::new(parent.path().join("data"));
    let mut telemetry = folder.telemetry().unwrap();
    let slow = Request {
        took_us: 9000,
        ..request(NOW + 1, "orders.create", 500)
    };
    let fast = request(NOW + 2, "prices.list", 200);
    let said = [
        line(NOW + 1, Some(&slow), 3, "out of Stock"),
        line(NOW + 3, None, 1, "the server says stock"),
    ];
    telemetry.write(&[slow.clone(), fast], &said).unwrap();
    let mut reader = folder.telemetry_reader().unwrap().unwrap();
    let filter = Filter::default();
    let mut found = |look: Look| {
        let look = Look { size: 10, ..look };
        messages(&reader.search(&filter, &look).unwrap().0)
    };
    let text = |text: &str| Look {
        text: text.into(),
        ..Look::default()
    };
    // Newest first, with the server's own lines.
    assert_eq!(
        found(text("STOCK")),
        [
            "the server says stock",
            "orders.create 500",
            "  out of Stock"
        ]
    );
    assert_eq!(found(text("' OR 1=1 --")), [""; 0]);
    let status = Look {
        columns: [("status".to_string(), "50".to_string())].into(),
        ..Look::default()
    };
    assert_eq!(found(status), ["orders.create 500", "  out of Stock"]);
    let by_time_taken = Look {
        sort: "took".into(),
        descending: true,
        ..Look::default()
    };
    assert_eq!(found(by_time_taken)[0], "orders.create 500");
    let second = Look {
        size: 1,
        page: 1,
        ..Look::default()
    };
    let (page, more) = reader.search(&filter, &second).unwrap();
    assert_eq!(
        (messages(&page)[0].as_str(), more),
        ("prices.list 200", true)
    );
}
