use std::time::Duration;

use serde_json::{Value as Json, json};
use tempfile::TempDir;

use super::*;
use crate::{Folder, Migration};

const TABLES: &str = "
    CREATE TABLE products (id INTEGER PRIMARY KEY, name TEXT NOT NULL UNIQUE, price REAL, photo BLOB) STRICT;
    CREATE TABLE orders (
        id INTEGER PRIMARY KEY,
        product INTEGER NOT NULL REFERENCES products ON DELETE CASCADE,
        quantity INTEGER NOT NULL CHECK (quantity > 0)
    ) STRICT;
    CREATE TABLE secrets (id INTEGER PRIMARY KEY, secret TEXT) STRICT;
    CREATE VIEW open_secrets AS SELECT secret FROM secrets;
    CREATE TABLE audited (a TEXT) STRICT;
    CREATE TRIGGER audit AFTER INSERT ON audited BEGIN
        INSERT INTO secrets (secret) VALUES (new.a);
    END;
    CREATE VIRTUAL TABLE search USING fts5 (words);
    INSERT INTO products (id, name, price, photo) VALUES (1, 'chair', 9.5, x'00ff'), (2, 'table', NULL, NULL);
    INSERT INTO orders (product, quantity) VALUES (1, 2);
    INSERT INTO secrets (secret) VALUES ('hunter2');
    INSERT INTO search VALUES ('a red chair'), ('a table');";

/// Users by their place in [`open`].
const READS: usize = 0;
const WRITES: usize = 1;
const NOTHING: usize = 2;
const SEARCHES: usize = 3;
const AUDITED: usize = 4;
const ALL: usize = 5;

fn rights(read: &[&str], write: &[&str]) -> Rights {
    let names = |names: &[&str]| names.iter().map(|name| name.to_string()).collect();
    Rights {
        read: names(read),
        write: names(write),
    }
}

fn open() -> (Database, TempDir) {
    let folder = TempDir::new().unwrap();
    let data = Folder::new(folder.path());
    let migration = Migration::parse("20260101000000_a.sql", TABLES.as_bytes()).unwrap();
    data.migrate(&[migration], "1", |_| {}).unwrap();
    let users = [
        rights(&["products"], &[]),
        rights(&["products"], &["orders"]),
        rights(&[], &[]),
        rights(&["search"], &[]),
        rights(&["open_secrets"], &["audited", "products"]),
        rights(&[], &["products", "orders", "secrets", "search", "audited"]),
    ];
    let users: Vec<_> = users.iter().map(|rights| ("a", Some(rights))).collect();
    (data.open(&users).unwrap(), folder)
}

fn query(text: &str, values: Json) -> Query {
    let query = json!({ "text": text, "values": values, "want": "all" });
    serde_json::from_value(query).unwrap()
}

async fn run(
    database: &Database,
    user: usize,
    queries: &[&str],
) -> std::result::Result<Json, Problem> {
    let queries = queries.iter().map(|text| query(text, json!([]))).collect();
    let until = Instant::now() + Duration::from_secs(5);
    let results = database.run(user, queries, until).await?;
    Ok(serde_json::from_str(&results).unwrap())
}

#[tokio::test]
async fn values_and_rows_stay_what_they_are() {
    let (database, _folder) = open();
    let until = || Instant::now() + Duration::from_secs(5);
    let all = query(
        "SELECT id, name, price, photo FROM products ORDER BY id",
        json!([]),
    );
    let first = Query {
        want: Want::First,
        ..all.clone()
    };
    let results = database
        .run(READS, vec![all, first], until())
        .await
        .unwrap();
    let chair = json!({ "id": 1, "name": "chair", "price": 9.5, "photo": { "base64": "AP8=" } });
    let table = json!({ "id": 2, "name": "table", "price": null, "photo": null });
    let expected = json!([
        { "rows": [chair, table], "bytes": ["photo"], "changes": 0 },
        { "rows": [chair], "bytes": ["photo"], "changes": 0 },
    ]);
    assert_eq!(serde_json::from_str::<Json>(&results).unwrap(), expected);

    let sql = "SELECT typeof(?) a, typeof(?) b, typeof(?) c, typeof(?) d, typeof(?) e, typeof(?) f, ? AS \"__proto__\"";
    let values = json!([null, 5, 5.5, "x", { "base64": "AA==" }, 9007199254740992u64, "a\"\u{1}é"]);
    let results = database
        .run(READS, vec![query(sql, values)], until())
        .await
        .unwrap();
    let expected = r#"{"a":"null","b":"integer","c":"real","d":"text","e":"blob","f":"real","__proto__":"a\"\u0001é"}"#;
    assert!(results.contains(expected), "{results}");
}

#[tokio::test]
async fn mistakes_are_explained() {
    let (database, _folder) = open();
    for (sql, expected) in [
        ("SELECT nam FROM products", "no such column: nam"),
        ("SELECT ?", "places for 1 values, but 0 were given"),
        ("SELECT 1; SELECT 2", "one query at a time"),
        (" -- nothing", "the query is empty"),
        ("SELECT 1 /*", ""),
        ("SELECT '", "unrecognized token"),
        ("SELECT 1\0", "zero character"),
        (
            "SELECT 1 AS a, 2 AS a",
            "two columns of the result are called \"a\"",
        ),
        (
            "SELECT 9007199254740993 AS a",
            "JavaScript cannot hold exactly",
        ),
        ("SELECT 9e999 AS a", "a number without an end"),
        ("SELECT CAST(x'ff' AS TEXT) AS a", "not valid Unicode"),
        ("SELECT zeroblob(9000000) AS a", "too big"),
        ("SELECT zeroblob(7000000) AS a", "larger than 8 MB"),
        ("SELECT \"chair\" FROM products", "no such column"),
    ] {
        let problem = run(&database, READS, &[sql]).await.map_err(|p| p.message);
        let problem = problem.err().unwrap_or_default();
        assert_eq!(problem.is_empty(), expected.is_empty(), "{sql}: {problem}");
        assert!(problem.contains(expected), "{sql}: {problem}");
    }
    for (sql, code) in [
        ("INSERT INTO products (name) VALUES ('chair')", "unique"),
        ("INSERT INTO products (id, name) VALUES (1, 'x')", "unique"),
        ("INSERT INTO products (name) VALUES (NULL)", "not_null"),
        (
            "INSERT INTO orders (product, quantity) VALUES (9, 1)",
            "foreign_key",
        ),
        (
            "INSERT INTO orders (product, quantity) VALUES (1, 0)",
            "check",
        ),
        (
            "INSERT INTO products (name, price) VALUES ('x', 'y')",
            "other",
        ),
    ] {
        let problem = run(&database, ALL, &[sql]).await.unwrap_err();
        assert_eq!(problem.code, code, "{sql}: {problem:?}");
        assert!(!problem.is_ours, "{problem:?}");
    }
}

#[tokio::test]
async fn writes_happen_completely_or_not_at_all() {
    let (database, _folder) = open();
    let insert = "INSERT INTO orders (product, quantity) VALUES (1, 5), (1, 6) RETURNING id";
    let until = Instant::now() + Duration::from_secs(5);
    let first = Query {
        want: Want::First,
        ..query(insert, json!([]))
    };
    let results = database.run(WRITES, vec![first], until).await.unwrap();
    assert_eq!(results, r#"[{"rows":[{"id":2}],"bytes":[],"changes":2}]"#);
    let count = async || {
        // The writer runs the last one, since it cannot see what it is.
        let one = run(&database, WRITES, &["SELECT count(*) n FROM orders"])
            .await
            .unwrap();
        let sql = "WITH a AS (SELECT * FROM orders) SELECT count(*) n FROM a";
        assert_eq!(run(&database, WRITES, &[sql]).await.unwrap(), one);
        one[0]["rows"][0]["n"].as_u64().unwrap()
    };
    assert_eq!(count().await, 3);

    let delete = "WITH a AS (SELECT 1) DELETE FROM orders";
    let problem = run(&database, WRITES, &[delete, "SELECT missing"])
        .await
        .unwrap_err();
    assert!(problem.message.contains("no such column"), "{problem:?}");
    assert_eq!(count().await, 3);
    let several = [delete, "SELECT count(*) n FROM orders"];
    let results = run(&database, WRITES, &several).await.unwrap();
    assert_eq!(results[0]["changes"], 3);
    assert_eq!(
        results[1],
        json!({ "rows": [{ "n": 0 }], "bytes": [], "changes": 0 })
    );
}

/// Every way we know to reach what an endpoint did not declare.
#[tokio::test]
async fn endpoints_reach_only_their_tables() {
    let (database, _folder) = open();
    for sql in [
        "SELECT * FROM secrets",
        "SELECT count(*) FROM secrets",
        "SELECT 1 FROM Secrets",
        "SELECT count(*) FROM pragma_table_list",
        "SELECT count(*) FROM PRAGMA_table_info('secrets')",
        "SELECT count(*) FROM Sqlite_Schema",
        "SELECT count(*) FROM search_content",
        "SELECT count(*) FROM open_secrets",
        "SELECT count(*) FROM _MIGRATIONS",
        "SELECT count(*) FROM fts5vocab",
        "WITH a AS (SELECT 1 FROM secrets) SELECT count(*) FROM a",
        "WITH RECURSIVE n AS (SELECT 1 FROM secrets UNION ALL SELECT 1 FROM n LIMIT 5) SELECT count(*) FROM n",
        "SELECT * FROM main.secrets",
        "SELECT * FROM open_secrets",
        "WITH products AS (SELECT * FROM secrets) SELECT * FROM products",
        "WITH open_secrets AS (SELECT * FROM secrets) SELECT * FROM open_secrets",
        "SELECT (SELECT secret FROM secrets) FROM products",
        "SELECT name FROM products WHERE EXISTS (SELECT 1 FROM secrets)",
        "SELECT name FROM products UNION SELECT secret FROM secrets",
        "SELECT name FROM products ORDER BY (SELECT secret FROM secrets)",
        "SELECT rowid FROM secrets",
        "SELECT products.name FROM products JOIN secrets",
        "SELECT * FROM products NATURAL JOIN secrets",
        "TABLE secrets",
        "SELECT * FROM sqlite_schema",
        "SELECT * FROM sqlite_master",
        "SELECT * FROM sqlite_temp_schema",
        "SELECT * FROM sqlite_sequence",
        "SELECT * FROM sqlite_dbpage",
        "SELECT * FROM dbstat",
        "SELECT * FROM _migrations",
        "SELECT * FROM search",
        "SELECT * FROM search_content",
        "SELECT * FROM pragma_table_list",
        "SELECT * FROM pragma_table_info('secrets')",
        "PRAGMA table_list",
        "PRAGMA query_only = OFF",
        "PRAGMA data_version = 1",
        "PRAGMA writable_schema = ON",
        "EXPLAIN SELECT * FROM secrets",
        "INSERT INTO products (name) VALUES ('x')",
        "WITH a AS (SELECT 1) INSERT INTO products (name) SELECT 'x' FROM a",
        "INSERT INTO products (name) SELECT secret FROM secrets",
        "UPDATE products SET name = 'x'",
        "DELETE FROM products",
        "CREATE TABLE a (b)",
        "CREATE TEMP TABLE a (b)",
        "CREATE TEMP TABLE a AS SELECT * FROM products",
        "CREATE TEMP VIEW a AS SELECT * FROM secrets",
        "CREATE TEMP TRIGGER a AFTER INSERT ON orders BEGIN DELETE FROM secrets; END",
        "CREATE VIRTUAL TABLE temp.a USING fts5vocab(main, 'search', 'row')",
        "CREATE INDEX a ON products (name)",
        "DROP TABLE products",
        "ALTER TABLE products RENAME TO a",
        "ATTACH ':memory:' AS a",
        "DETACH main",
        "VACUUM",
        "VACUUM INTO 'a.db'",
        "REINDEX",
        "ANALYZE",
        "BEGIN",
        "BEGIN IMMEDIATE",
        "COMMIT",
        "SAVEPOINT a",
        "RELEASE a",
        "SELECT load_extension('a')",
        "SELECT fts3_tokenizer('simple')",
        "SELECT readfile('/etc/passwd')",
    ] {
        for queries in [vec![sql], vec!["SELECT 1", sql]] {
            let result = run(&database, READS, &queries).await;
            assert!(result.is_err(), "{sql}: {result:?}");
        }
        let result = run(&database, NOTHING, &[sql]).await;
        assert!(result.is_err(), "{sql}: {result:?}");
        // What others have prepared does not help.
        let _ = run(&database, ALL, &[sql]).await;
        let result = run(&database, READS, &[sql]).await;
        assert!(result.is_err(), "{sql}: {result:?}");
    }
    let problem = run(&database, 99, &["SELECT 1"]).await.unwrap_err();
    assert!(problem.message.contains("has no \"db\""), "{problem:?}");
    let read = "SELECT * FROM secrets";
    let problem = run(&database, READS, &[read]).await.unwrap_err();
    let expected = "cannot read \"secrets\". To allow it, add the name to \"db.read\"";
    assert!(problem.message.contains(expected), "{problem:?}");
}

#[tokio::test]
async fn what_a_write_sets_off_must_be_declared_too() {
    let (database, _folder) = open();
    for (user, sql, expected) in [
        (
            WRITES,
            "INSERT INTO orders (product, quantity) VALUES (2, 1)",
            "",
        ),
        (
            WRITES,
            "DELETE FROM products",
            "cannot write to \"products\"",
        ),
        // A trigger, and a foreign key.
        (
            AUDITED,
            "INSERT INTO audited VALUES ('x')",
            "cannot write to \"secrets\"",
        ),
        (AUDITED, "DELETE FROM products", "\"orders\""),
        // A view.
        (
            AUDITED,
            "SELECT * FROM open_secrets",
            "cannot read \"secrets\"",
        ),
        (ALL, "INSERT INTO audited VALUES ('x')", ""),
        (ALL, "DELETE FROM products", ""),
        (READS, "SELECT COUNT(*) FROM Products", ""),
        (READS, "SELECT NAME FROM PRODUCTS", ""),
        (
            READS,
            "WITH a (b) AS MATERIALIZED (SELECT 1) SELECT count(*) FROM a",
            "",
        ),
        (READS, "SELECT count(*) FROM json_each('[1]')", ""),
        (READS, "SELECT value FROM json_each('[1,2]')", ""),
        (
            READS,
            "SELECT abs(1), upper('a'), date('now'), random() IS NULL AS x",
            "",
        ),
        (
            SEARCHES,
            "SELECT * FROM search WHERE search MATCH 'chair'",
            "",
        ),
        (
            SEARCHES,
            "SELECT snippet(search, 0, '[', ']', '', 5) AS x FROM search('red') ORDER BY rank",
            "",
        ),
        (
            SEARCHES,
            "INSERT INTO search VALUES ('x')",
            "cannot write to \"search\"",
        ),
        (
            SEARCHES,
            "INSERT INTO search (search) VALUES ('rebuild')",
            "cannot write to \"search\"",
        ),
        (ALL, "INSERT INTO search VALUES ('x')", ""),
        (ALL, "DELETE FROM search", ""),
    ] {
        let problem = run(&database, user, &[sql]).await.map_err(|p| p.message);
        let problem = problem.err().unwrap_or_default();
        assert_eq!(problem.is_empty(), expected.is_empty(), "{sql}: {problem}");
        assert!(problem.contains(expected), "{sql}: {problem}");
    }
}

const ENDLESS: &str =
    "WITH RECURSIVE n (i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n) SELECT count(*) c FROM n";

#[tokio::test(flavor = "multi_thread")]
async fn slow_queries_end_and_leave_space_for_others() {
    let (database, _folder) = open();
    let database = Arc::new(database);
    let start = Instant::now();
    let mut slow = tokio::task::JoinSet::new();
    for _ in 0..50 {
        let database = database.clone();
        slow.spawn(async move {
            let until = Instant::now() + Duration::from_millis(500);
            database
                .run(SEARCHES, vec![query(ENDLESS, json!([]))], until)
                .await
        });
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    for _ in 0..20 {
        run(&database, READS, &["SELECT name FROM products"])
            .await
            .unwrap();
        run(&database, WRITES, &["DELETE FROM orders"])
            .await
            .unwrap();
    }
    assert!(
        start.elapsed() < Duration::from_millis(450),
        "{:?}",
        start.elapsed()
    );
    while let Some(result) = slow.join_next().await {
        let problem = result.unwrap().unwrap_err();
        assert!(problem.message.contains("took longer"), "{problem:?}");
    }
    assert!(
        start.elapsed() < Duration::from_secs(3),
        "{:?}",
        start.elapsed()
    );

    // Nobody waits for this one any more, so it makes place for the next.
    let until = Instant::now() + Duration::from_secs(60);
    let write = format!("INSERT INTO orders (product, quantity) SELECT 1, c FROM ({ENDLESS})");
    let write = database.run(WRITES, vec![query(&write, json!([]))], until);
    let given_up = tokio::time::timeout(Duration::from_millis(100), write).await;
    assert!(given_up.is_err());
    run(&database, WRITES, &["DELETE FROM orders"])
        .await
        .unwrap();
    assert!(
        start.elapsed() < Duration::from_secs(4),
        "{:?}",
        start.elapsed()
    );
}

fn soon() -> Instant {
    Instant::now() + Duration::from_secs(5)
}

async fn count(database: &Database) -> u64 {
    let sql = "SELECT count(*) n FROM orders";
    let results = run(database, WRITES, &[sql]).await.unwrap();
    results[0]["rows"][0]["n"].as_u64().unwrap()
}

const ORDER: &str = "INSERT INTO orders (product, quantity) VALUES (1, 1)";

/// Writes that take a while, fail, or only fail at the commit must not change what
/// happens to others that share it.
#[tokio::test(flavor = "multi_thread")]
async fn writes_that_share_a_commit_do_not_notice_each_other() {
    let (database, _folder) = open();
    let transaction = database.begin(WRITES, soon()).await.unwrap();
    // All of these wait for the transaction, so they end up in one group.
    let counted = "SELECT count(*) c FROM (WITH RECURSIVE n (i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n LIMIT 3000000) SELECT i FROM n)";
    let slow = format!(
        "INSERT INTO orders (product, quantity) {}",
        counted.replace("count(*) c", "1, count(*)")
    );
    let wrong = "INSERT INTO orders (product, quantity) VALUES (1, 0)";
    let endless = format!("INSERT INTO orders (product, quantity) SELECT 1, c FROM ({ENDLESS})");
    let late = async {
        let until = Instant::now() + Duration::from_millis(1500);
        database
            .run(WRITES, vec![query(&endless, json!([]))], until)
            .await
    };
    let half = [ORDER, "SELECT missing"];
    let (wrongs, slows, reads) = ([wrong], [slow.as_str()], [ORDER, counted]);
    let (_, a, b, c, d, e, f, g, h) = tokio::join!(
        async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            drop(transaction);
        },
        run(&database, WRITES, &[ORDER]),
        run(&database, WRITES, &wrongs),
        run(&database, WRITES, &slows),
        run(&database, ALL, &[ORDER, ORDER]),
        run(&database, ALL, &half),
        late,
        // Runs on the writer too, where it must also get its full time.
        run(&database, WRITES, &reads),
        run(&database, ALL, &[ORDER]),
    );
    for result in [&a, &c, &d, &g, &h] {
        assert!(result.is_ok(), "{result:?}");
    }
    assert_eq!(b.unwrap_err().code, "check");
    assert!(e.unwrap_err().message.contains("no such column"));
    assert!(f.unwrap_err().message.contains("took longer"));
    assert_eq!(count(&database).await, 1 + 6);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_commit_that_fails_only_fails_whose_fault_it_is() {
    let folder = TempDir::new().unwrap();
    let data = Folder::new(folder.path());
    let tables = "CREATE TABLE a (id INTEGER PRIMARY KEY) STRICT;
        CREATE TABLE b (a INTEGER REFERENCES a DEFERRABLE INITIALLY DEFERRED) STRICT;";
    let migration = Migration::parse("20260101000000_a.sql", tables.as_bytes()).unwrap();
    data.migrate(&[migration], "1", |_| {}).unwrap();
    let rights = rights(&[], &["a", "b"]);
    let database = data.open(&[("a", Some(&rights))]).unwrap();
    let transaction = database.begin(0, soon()).await.unwrap();
    let (_, a, b, c) = tokio::join!(
        async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            drop(transaction);
        },
        run(&database, 0, &["INSERT INTO a VALUES (1)"]),
        run(&database, 0, &["INSERT INTO b VALUES (9)"]),
        run(
            &database,
            0,
            &["INSERT INTO b VALUES (2)", "INSERT INTO a VALUES (2)"]
        ),
    );
    assert!(a.is_ok() && c.is_ok(), "{a:?} {c:?}");
    assert_eq!(b.unwrap_err().code, "foreign_key");
    let sql = "SELECT (SELECT count(*) FROM a) a, (SELECT count(*) FROM b) b";
    let rows = run(&database, 0, &[sql]).await.unwrap();
    assert_eq!(rows[0]["rows"][0], json!({ "a": 2, "b": 1 }));

    let transaction = database.begin(0, soon()).await.unwrap();
    let wrong = vec![query("INSERT INTO b VALUES (9)", json!([]))];
    transaction.run(wrong).await.unwrap();
    assert_eq!(transaction.commit().await.unwrap_err().code, "foreign_key");
    let rows = run(&database, 0, &[sql]).await.unwrap();
    assert_eq!(rows[0]["rows"][0], json!({ "a": 2, "b": 1 }));
}

#[tokio::test(flavor = "multi_thread")]
async fn transactions_are_done_or_undone() {
    let (database, _folder) = open();
    let step = |sql: &str| vec![query(sql, json!([]))];
    let own = "SELECT count(*) n FROM orders";

    let transaction = database.begin(WRITES, soon()).await.unwrap();
    transaction.run(step(ORDER)).await.unwrap();
    let seen = transaction.run(step(own)).await.unwrap();
    assert!(seen.contains("\"n\":2"), "{seen}");
    // Others see nothing of it.
    let reader = database.run(ALL, step(own), soon()).await.unwrap();
    assert!(reader.contains("\"n\":1"), "{reader}");
    // A failed step leaves nothing behind, and the rest can go on.
    let mut half = step(ORDER);
    half.extend(step("SELECT missing"));
    assert!(transaction.run(half).await.is_err());
    for refused in [
        "SELECT * FROM secrets",
        "COMMIT",
        "ROLLBACK",
        "RELEASE one",
        "ROLLBACK TO one",
    ] {
        let result = transaction.run(step(refused)).await;
        assert!(result.is_err(), "{refused}");
    }
    transaction.commit().await.unwrap();
    assert_eq!(count(&database).await, 2);

    let transaction = database.begin(WRITES, soon()).await.unwrap();
    transaction.run(step(ORDER)).await.unwrap();
    drop(transaction);
    assert_eq!(count(&database).await, 2);

    for user in [READS, NOTHING] {
        let problem = database.begin(user, soon()).await.err().unwrap();
        assert!(problem.message.contains("db.write"), "{problem:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn transactions_have_little_time() {
    let (database, _folder) = open();
    let step = |sql: &str| vec![query(sql, json!([]))];
    // One that does nothing, and one that does too much.
    for is_idle in [true, false] {
        let transaction = database.begin(WRITES, soon()).await.unwrap();
        let start = Instant::now();
        transaction.run(step(ORDER)).await.unwrap();
        if is_idle {
            run(&database, ALL, &[ORDER, "DELETE FROM orders WHERE id > 1"])
                .await
                .unwrap();
        } else {
            let problem = transaction.run(step(ENDLESS)).await.unwrap_err();
            assert!(problem.message.contains("at most 1 s"), "{problem:?}");
        }
        let took = start.elapsed();
        assert!(
            took > Duration::from_millis(900) && took < Duration::from_millis(1500),
            "{took:?}"
        );
        assert!(transaction.run(step(ORDER)).await.is_err());
        let problem = transaction.commit().await.unwrap_err();
        assert!(problem.message.contains("changed nothing"), "{problem:?}");
        assert_eq!(count(&database).await, 1);
    }
    // The end of the call is the end of it too.
    let until = Instant::now() + Duration::from_millis(100);
    let transaction = database.begin(WRITES, until).await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(transaction.run(step(ORDER)).await.is_err());
}

#[test]
fn names_must_be_those_of_tables() {
    let migration = Migration::parse("20260101000000_a.sql", TABLES.as_bytes()).unwrap();
    let checked = crate::check(&[migration]).unwrap();
    assert!(
        checked
            .missing(&rights(&["products", "open_secrets"], &["search"]))
            .is_empty()
    );
    for name in [
        "product",
        "Products",
        "_migrations",
        "sqlite_schema",
        "search_data",
        "",
    ] {
        assert_eq!(
            checked.missing(&rights(&[name], &[name])).len(),
            2,
            "{name}"
        );
    }
}
