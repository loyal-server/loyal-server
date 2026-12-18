use tempfile::TempDir;

use super::*;
use crate::Folder;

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
    let deleted = telemetry.trim(NOW - day / 2, u64::MAX).unwrap();
    assert_eq!(deleted, 8640);
    assert_eq!(count(&telemetry, "requests"), 4320);
    assert_eq!(count(&telemetry, "dropped"), 0);
    checkpoint(&telemetry);
    assert!(size() < full * 6 / 10, "{} of {full}", size());

    // Then too large: the oldest go until 20 MB are left.
    telemetry.trim(NOW - day, 20_000_000).unwrap();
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
