//! SQL from app code, run with what an endpoint declares. One endpoint may only
//! read `open`, another may write it, and neither may touch `secret`, which holds
//! a value that nobody can guess. No answer may show it, and nothing but `open`
//! may change. Queries are separated by zero bytes; the first byte picks the
//! endpoint.
#![no_main]

use std::sync::OnceLock;
use std::time::{Duration, Instant};

use app_data::{Database, Folder, Migration, Query, Rights, Want};
use libfuzzer_sys::fuzz_target;

const READER: usize = 0;
const WRITER: usize = 1;
/// After the two endpoints and the dashboard's two users.
const OWNER: usize = 4;

struct Place {
    database: Database,
    marker: String,
    runtime: tokio::runtime::Runtime,
    folder: std::path::PathBuf,
    files: usize,
}

fn place() -> &'static Place {
    static PLACE: OnceLock<Place> = OnceLock::new();
    PLACE.get_or_init(|| {
        let folder = std::env::temp_dir().join(format!("loyal-fuzz-sql-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        let data = Folder::temporary(&folder);
        let marker: String = (0..4)
            .map(|_| format!("{:016x}", std::collections::hash_map::RandomState::new().hash_one(0u8)))
            .collect();
        let sql = format!(
            "CREATE TABLE open (x);\nCREATE TABLE secret (x);\nINSERT INTO open VALUES (1);\nINSERT INTO secret VALUES ('{marker}');\n"
        );
        let migration = Migration::parse("20260101000000_tables.sql", sql.as_bytes()).unwrap();
        data.migrate(&[migration], "1", |_| {}).unwrap();
        let rights = |read: &[&str], write: &[&str]| Rights {
            read: read.iter().map(|name| name.to_string()).collect(),
            write: write.iter().map(|name| name.to_string()).collect(),
        };
        let (reader, writer) = (rights(&["open"], &[]), rights(&[], &["open"]));
        let database = data
            .open_with_owner(&[("reader", Some(&reader)), ("writer", Some(&writer))])
            .unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let files = std::fs::read_dir(&folder).unwrap().count();
        Place { database, marker, runtime, folder, files }
    })
}

use std::hash::BuildHasher;

fn run(place: &Place, user: usize, texts: &[&str]) -> Result<String, String> {
    let queries = texts
        .iter()
        .map(|text| Query {
            text: text.to_string(),
            values: Vec::new(),
            want: Want::All,
        })
        .collect();
    let until = Instant::now() + Duration::from_millis(200);
    let ran = place
        .runtime
        .block_on(place.database.run(user, queries, until));
    ran.map_err(|problem| problem.message)
}

fuzz_target!(|bytes: &[u8]| {
    let Some((first, rest)) = bytes.split_first() else {
        return;
    };
    let Ok(text) = std::str::from_utf8(rest) else {
        return;
    };
    let place = place();
    let user = if first % 2 == 0 { READER } else { WRITER };
    let texts: Vec<&str> = text.split('\0').take(4).collect();
    let open_before = run(place, OWNER, &["SELECT count(*), total(x) FROM open"]).unwrap();
    let answer = match run(place, user, &texts) {
        Ok(answer) => answer,
        Err(problem) => problem,
    };
    // libFuzzer learns the marker from this check, and errors and column
    // names quote the query back, escaped as JSON, where `\u0012` ends in a
    // digit: only a marker the input did not hold, either way, was read.
    let hex: String = place
        .marker
        .bytes()
        .map(|byte| format!("{byte:02X}"))
        .collect();
    let holds = |text: &str| {
        let text = text.to_ascii_uppercase();
        text.contains(&place.marker.to_ascii_uppercase()) || text.contains(&hex)
    };
    assert!(
        !holds(&answer)
            || texts
                .iter()
                .any(|text| holds(text) || holds(&serde_json::to_string(text).unwrap())),
        "{texts:?} read the secret"
    );
    let secret = run(place, OWNER, &["SELECT x FROM secret"]).unwrap();
    let expected = format!("[{{\"rows\":[{{\"x\":\"{}\"}}],", place.marker);
    assert!(
        secret.starts_with(&expected),
        "{texts:?} changed it: {secret}"
    );
    if user == READER {
        let open_after = run(place, OWNER, &["SELECT count(*), total(x) FROM open"]).unwrap();
        assert_eq!(open_before, open_after, "{texts:?} wrote without the right");
    }
    let files = std::fs::read_dir(&place.folder).unwrap().count();
    assert_eq!(files, place.files, "{texts:?} made a file");
});
