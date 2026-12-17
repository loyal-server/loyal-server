//! SQL files that change the app's database, each once and in the order of their
//! names.

use std::sync::{Arc, Mutex};

use app_bundle::MIGRATIONS;
use rusqlite::fallible_iterator::FallibleIterator;
use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
use rusqlite::{Batch, Connection, params};

use crate::database::{Rights, Schema};
use crate::{Result, set_up, text};

/// The database's own list of what has run.
pub const HISTORY: &str = "_migrations";

#[derive(Debug, Clone)]
pub struct Migration {
    name: String,
    sql: String,
    sha256: String,
    is_rollback_safe: bool,
}

/// One that has run, as the database remembers it.
pub struct Applied {
    name: String,
    sha256: String,
    is_rollback_safe: bool,
}

fn digits(name: &str) -> Option<&str> {
    let (time, rest) = name.strip_suffix(".sql")?.split_once('_')?;
    let is_time = time.len() == 14 && time.bytes().all(|byte| byte.is_ascii_digit());
    (is_time && is_title(rest)).then_some(time)
}

fn is_title(text: &str) -> bool {
    let allowed = |byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-');
    !text.is_empty() && text.len() <= 100 && text.bytes().all(allowed)
}

/// Where the first SQL is, after empty lines and comments.
fn start(sql: &str) -> usize {
    let mut rest = sql;
    loop {
        rest = rest.trim_start_matches(|c: char| c.is_ascii_whitespace() || c == ';');
        rest = if let Some(comment) = rest.strip_prefix("--") {
            comment.split_once('\n').map_or("", |(_, rest)| rest)
        } else if let Some(comment) = rest.strip_prefix("/*") {
            comment.split_once("*/").map_or("", |(_, rest)| rest)
        } else {
            return sql.len() - rest.len();
        };
    }
}

impl Migration {
    /// `name` is that of the file, without its folder.
    pub fn parse(name: &str, sql: &[u8]) -> Result<Self> {
        let problem = |problem: &str| format!("{MIGRATIONS}{name}: {problem}");
        if digits(name).is_none() {
            return Err(problem(
                "the name must be a time and a title, such as 20261231235959_add_orders.sql. `script-server migration add_orders` makes such a file",
            ));
        }
        let sql = std::str::from_utf8(sql).map_err(|_| problem("this is not valid text"))?;
        // Git can give each computer other line ends, which must not count as a
        // change.
        let sql = sql.trim_start_matches('\u{feff}').replace("\r\n", "\n");
        if sql.contains('\0') {
            return Err(problem("this is not valid text"));
        }
        let start = start(&sql);
        if start == sql.len() {
            return Err(problem("there is no SQL in it yet"));
        }
        let mut is_rollback_safe = false;
        for comment in sql[..start].lines() {
            let comment = comment.trim().strip_prefix("--").map(str::trim);
            match comment.and_then(|text| text.strip_prefix("rollback:")) {
                Some(value) if value.trim() == "safe" => is_rollback_safe = true,
                Some(_) => {
                    return Err(problem(
                        "\"-- rollback:\" can only be followed by \"safe\". Leave it out if the version before this one stops working",
                    ));
                }
                None => {}
            }
        }
        Ok(Self {
            name: name.into(),
            sha256: app_bundle::hash(sql.as_bytes()),
            sql,
            is_rollback_safe,
        })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// Whether the version before this one still works after it.
    pub fn is_rollback_safe(&self) -> bool {
        self.is_rollback_safe
    }

    /// With a position, for a place in the SQL.
    fn problem(&self, at: usize, problem: &str) -> String {
        let before = &self.sql[..self.sql.floor_char_boundary(at)];
        let line = before.matches('\n').count() + 1;
        let column = before.rsplit('\n').next().unwrap_or_default();
        let column = column.chars().count() + 1;
        format!("{MIGRATIONS}{}:{line}:{column}: {problem}", self.name)
    }

    fn execute(&self, connection: &mut Connection) -> Result<()> {
        let refused = Arc::new(Mutex::new(None));
        let reason = refused.clone();
        let rule = move |context: AuthContext| match refusal(context.action) {
            Some(text) => {
                *reason.lock().unwrap() = Some(text);
                Authorization::Deny
            }
            None => Authorization::Allow,
        };
        connection.authorizer(Some(rule)).map_err(text)?;
        let result = self.run_statements(connection);
        let none = None::<fn(AuthContext) -> Authorization>;
        connection.authorizer(none).map_err(text)?;
        result.map_err(|(at, problem)| {
            let refused = refused.lock().unwrap().take();
            self.problem(at, refused.unwrap_or(&problem))
        })
    }

    /// An error comes with its place.
    fn run_statements(&self, connection: &Connection) -> std::result::Result<(), (usize, String)> {
        let mut done = 0;
        let mut statements = Batch::new(connection, &self.sql);
        loop {
            let next = done + start(&self.sql[done..]);
            let statement = statements.next().map_err(|error| {
                let at = match &error {
                    rusqlite::Error::SqlInputError { sql, offset, .. } => {
                        self.sql.len() - sql.len() + usize::try_from(*offset).unwrap_or(0)
                    }
                    _ => next,
                };
                (at, text(error))
            })?;
            let Some(mut statement) = statement else {
                return Ok(());
            };
            if statement.parameter_count() > 0 {
                return Err((next, "a migration cannot have parameters".into()));
            }
            let sql = statement.expanded_sql().unwrap_or_default();
            let found = self.sql[done..].find(&sql).unwrap_or(0);
            done += found + sql.len();
            let mut rows = statement.raw_query();
            while rows.next().map_err(|error| (next, text(error)))?.is_some() {}
        }
    }
}

/// Why a migration cannot do this, if it cannot.
fn refusal(action: AuthAction) -> Option<&'static str> {
    use AuthAction as A;
    Some(match action {
        A::Transaction { .. } | A::Savepoint { .. } => {
            "all new migrations run in one transaction already, so a migration cannot begin or end one"
        }
        A::Attach { .. } | A::Detach { .. } => "a migration can only use the app's own database",
        // Full-text search and R-trees ask for these.
        A::Pragma {
            pragma_name: "data_version" | "page_size",
            pragma_value: None,
        } => return None,
        A::Pragma { pragma_name, .. } if pragma_name.eq_ignore_ascii_case("foreign_keys") => {
            "leave this out: foreign keys are off during migrations, and checked after the last one"
        }
        A::Pragma { .. } => "a migration cannot use PRAGMA",
        A::CreateIndex { table_name, .. }
        | A::CreateTable { table_name }
        | A::CreateTrigger { table_name, .. }
        | A::CreateTempTrigger { table_name, .. }
        | A::Delete { table_name }
        | A::DropTable { table_name }
        | A::Insert { table_name }
        | A::Read { table_name, .. }
        | A::Update { table_name, .. }
        | A::AlterTable { table_name, .. }
        | A::CreateVtable { table_name, .. }
        | A::CreateView {
            view_name: table_name,
        } if table_name.eq_ignore_ascii_case(HISTORY) => {
            "the table \"_migrations\" belongs to the server"
        }
        _ => return None,
    })
}

/// What has run on this database, in order.
pub fn applied(connection: &Connection) -> rusqlite::Result<Vec<Applied>> {
    if !connection.table_exists(None, HISTORY)? {
        return Ok(Vec::new());
    }
    let sql = format!("SELECT name, sha256, rollback_safe FROM {HISTORY} ORDER BY name");
    let mut query = connection.prepare(&sql)?;
    let rows = query.query_map([], |row| {
        Ok(Applied {
            name: row.get(0)?,
            sha256: row.get(1)?,
            is_rollback_safe: row.get(2)?,
        })
    })?;
    rows.collect()
}

/// Why a version of the app cannot use a database.
pub struct Refused {
    pub problem: String,
    /// An earlier state of the database could do.
    pub is_too_new: bool,
}

impl From<String> for Refused {
    fn from(problem: String) -> Self {
        Self {
            problem,
            is_too_new: false,
        }
    }
}

/// Those that have not run yet. Both lists are in order.
pub fn pending<'a>(
    migrations: &'a [Migration],
    applied: &[Applied],
) -> std::result::Result<&'a [Migration], Refused> {
    let mut unknown = Vec::new();
    for one in applied {
        match migrations
            .iter()
            .find(|migration| migration.name == one.name)
        {
            Some(migration) if migration.sha256 != one.sha256 => {
                return Err(format!(
                    "{MIGRATIONS}{}: this has changed since it ran on this database. Undo the change, and write a new migration instead",
                    one.name
                )
                .into());
            }
            Some(_) => {}
            None => unknown.push(one),
        }
    }
    let unsafe_ones = unknown.iter().filter(|one| !one.is_rollback_safe);
    let names: Vec<_> = unsafe_ones.map(|one| one.name.as_str()).collect();
    if !names.is_empty() {
        let problem = format!(
            "the database was changed by a newer version of the app, and this version does not work with: {}",
            names.join(", ")
        );
        return Err(Refused {
            problem,
            is_too_new: true,
        });
    }
    let Some(last) = applied.last() else {
        return Ok(migrations);
    };
    let is_new = |migration: &&Migration| applied.iter().all(|one| one.name != migration.name);
    if let Some(late) = (migrations.iter().filter(is_new)).find(|one| one.name < last.name) {
        return Err(format!(
            "{MIGRATIONS}{}: this comes before {}, which has run on this database already. Give it a newer time in its name",
            late.name, last.name
        )
        .into());
    }
    let first = migrations.partition_point(|migration| migration.name <= last.name);
    Ok(&migrations[first..])
}

/// Runs all or none. Takes the connection, since closing it undoes what was not
/// committed.
pub fn run(
    mut connection: Connection,
    migrations: &[Migration],
    version: &str,
    mut before: impl FnMut(&str),
) -> Result<()> {
    run_in(&mut connection, migrations, version, &mut before)
}

fn run_in(
    connection: &mut Connection,
    migrations: &[Migration],
    version: &str,
    before: &mut dyn FnMut(&str),
) -> Result<()> {
    let start = format!(
        "PRAGMA foreign_keys = OFF;
        BEGIN IMMEDIATE;
        CREATE TABLE IF NOT EXISTS {HISTORY} (
            name TEXT PRIMARY KEY,
            sha256 TEXT NOT NULL,
            rollback_safe INTEGER NOT NULL,
            applied_at TEXT NOT NULL,
            app_version TEXT NOT NULL
        ) STRICT, WITHOUT ROWID;"
    );
    connection.execute_batch(&start).map_err(text)?;
    for migration in migrations {
        before(&migration.name);
        migration.execute(connection)?;
        let sql = format!(
            "INSERT INTO {HISTORY} VALUES (?, ?, ?, strftime('%Y-%m-%dT%H:%M:%SZ', 'now'), ?)"
        );
        let row = params![
            migration.name,
            migration.sha256,
            migration.is_rollback_safe,
            version
        ];
        connection.execute(&sql, row).map_err(text)?;
    }
    check_references(connection)?;
    connection
        .execute_batch("COMMIT; PRAGMA foreign_keys = ON;")
        .map_err(text)
}

fn check_references(connection: &Connection) -> Result<()> {
    let sql = "SELECT \"table\", parent, count(*) FROM pragma_foreign_key_check GROUP BY 1, 2";
    let broken = || {
        let mut query = connection.prepare(sql)?;
        let rows = query.query_map([], |row| {
            let (table, parent, count) = (row.get(0)?, row.get(1)?, row.get(2)?);
            let (table, parent, count): (String, String, i64) = (table, parent, count);
            Ok(format!("{table} to {parent} ({count} rows)"))
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
    };
    match broken() {
        Ok(broken) if broken.is_empty() => Ok(()),
        Ok(broken) => Err(format!(
            "after the migrations, foreign keys would point to rows that do not exist: {}",
            broken.join(", ")
        )),
        Err(error) => Err(format!("after the migrations: {}", text(error))),
    }
}

/// What migrations make of an empty database.
pub struct Checked {
    /// What is allowed but looks wrong.
    pub warnings: Vec<String>,
    schema: Schema,
}

impl Checked {
    /// What is wrong with the names of tables that an endpoint declares.
    pub fn missing(&self, rights: &Rights) -> Vec<String> {
        self.schema.missing(rights)
    }
}

/// Runs all on an empty database.
pub fn check(migrations: &[Migration]) -> Result<Checked> {
    let mut connection = Connection::open_in_memory().map_err(text)?;
    set_up(&connection).map_err(text)?;
    if !migrations.is_empty() {
        run_in(&mut connection, migrations, "", &mut |_| {})?;
    }
    let loose = || {
        let sql = "SELECT name FROM pragma_table_list WHERE schema = 'main' AND type = 'table'
            AND NOT strict AND name NOT LIKE 'sqlite\\_%' ESCAPE '\\' ORDER BY name";
        let mut query = connection.prepare(sql)?;
        let rows = query.query_map([], |row| row.get::<_, String>(0))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
    };
    let warning = |table| {
        format!(
            "the table \"{table}\" takes any type of value in any column. Write STRICT after its last bracket to prevent that"
        )
    };
    Ok(Checked {
        warnings: loose().map_err(text)?.into_iter().map(warning).collect(),
        schema: Schema::read(&connection).map_err(text)?,
    })
}

/// The name for a new file, which comes after all others.
pub fn new_name(title: &str, existing: &[Migration]) -> Result<String> {
    if !is_title(title) {
        return Err(format!(
            "\"{title}\" cannot be the title of a migration. Use lowercase letters, digits, \"-\" and \"_\", such as add_orders"
        ));
    }
    let now = "SELECT CAST(strftime('%Y%m%d%H%M%S', 'now') AS INTEGER)";
    let now: i64 = Connection::open_in_memory()
        .and_then(|connection| connection.query_row(now, [], |row| row.get(0)))
        .map_err(text)?;
    let last = existing
        .last()
        .and_then(|last| digits(&last.name)?.parse().ok());
    let time = last.map_or(now, |last: i64| now.max(last + 1));
    Ok(format!("{time:014}_{title}.sql"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const NAME: &str = "20260101000000_a.sql";

    fn check_sql(sql: &str) -> Result<Vec<String>> {
        Ok(check(&[Migration::parse(NAME, sql.as_bytes())?])?.warnings)
    }

    #[test]
    fn files_have_a_time_and_say_if_rollback_is_safe() {
        for name in [
            "a.sql",
            "20260101_a.sql",
            "20260101000000.sql",
            "20260101000000_.sql",
            "20260101000000_A.sql",
            "20260101000000_a b.sql",
            "20260101000000_a.txt",
        ] {
            assert!(Migration::parse(name, b"SELECT 1").is_err(), "{name}");
        }
        let parse = |sql: &str| Migration::parse(NAME, sql.as_bytes());
        for (sql, expected) in [
            ("SELECT 1", false),
            ("-- rollback: safe\nSELECT 1", true),
            (
                "\u{feff}\r\n-- A note.\r\n--rollback:safe  \r\n/* b */ SELECT 1",
                true,
            ),
            ("SELECT 1;\n-- rollback: safe", false),
            ("-- Says nothing of rollback: safe\nSELECT 1", false),
        ] {
            assert_eq!(parse(sql).unwrap().is_rollback_safe, expected, "{sql}");
        }
        for sql in [
            "-- rollback: no\nSELECT 1",
            "",
            "-- a",
            "/* a",
            ";\n",
            "SELECT '\0'",
        ] {
            assert!(parse(sql).is_err(), "{sql}");
        }
        let hash = |sql| parse(sql).unwrap().sha256;
        assert_eq!(hash("SELECT 1;\r\n"), hash("SELECT 1;\n"));
        assert_ne!(hash("SELECT 1;"), hash("SELECT 2;"));
    }

    #[test]
    fn mistakes_have_a_place() {
        for (sql, expected) in [
            ("CREATE TABL a (b);", ":1:8: near \"TABL\""),
            (
                "-- é\n;\nSELECT 1;\n  SELECT 'é', b;",
                ":4:15: no such column: b",
            ),
            (
                "CREATE TABLE a (b TEXT) STRICT;\n\n-- c\nINSERT INTO a VALUES (x'00');",
                ":4:1: cannot store BLOB",
            ),
            (
                "SELECT 1; SELECT 1;\nSELECT abs(-9223372036854775808);",
                ":2:1: integer overflow",
            ),
            (
                "CREATE TABLE a (b TEXT DEFAULT \"x\") STRICT; SELECT \"c\";",
                "no such column",
            ),
            ("SELECT ?;", ":1:1: a migration cannot have parameters"),
            ("SELECT 1", ""),
        ] {
            let problem = check_sql(sql).err().unwrap_or_default();
            assert!(problem.contains(expected), "{sql}: {problem}");
            assert_eq!(problem.is_empty(), expected.is_empty(), "{sql}: {problem}");
        }
    }

    #[test]
    fn a_migration_stays_in_its_transaction_and_database() {
        for sql in [
            "COMMIT",
            "BEGIN",
            "ROLLBACK",
            "SAVEPOINT a",
            "ATTACH 'a.db' AS a",
            "VACUUM",
            "VACUUM INTO 'a.db'",
            "PRAGMA foreign_keys = ON",
            "PRAGMA journal_mode = DELETE",
            "PRAGMA writable_schema = ON",
            "DELETE FROM _migrations",
            "DROP TABLE _Migrations",
            "ALTER TABLE _migrations RENAME TO a",
            "ALTER TABLE _migrations ADD COLUMN a",
            "CREATE INDEX a ON _migrations (name)",
            "CREATE TRIGGER a AFTER INSERT ON _migrations BEGIN SELECT 1; END",
            "CREATE TABLE a AS SELECT * FROM _migrations",
            "DELETE FROM sqlite_schema",
        ] {
            let problem = check_sql(sql).unwrap_err();
            assert!(problem.starts_with("migrations/2026"), "{sql}: {problem}");
        }
    }

    #[test]
    fn everything_useful_works() {
        let sql = "
            CREATE TABLE product (id INTEGER PRIMARY KEY, name TEXT NOT NULL) STRICT;
            CREATE TABLE part (id INTEGER PRIMARY KEY, product INTEGER REFERENCES product) STRICT;
            CREATE VIRTUAL TABLE search USING fts5 (name, content = 'product', content_rowid = 'id');
            CREATE TRIGGER added AFTER INSERT ON product BEGIN
                INSERT INTO search (rowid, name) VALUES (new.id, new.name);
            END;
            CREATE VIEW names AS SELECT name FROM product;
            INSERT INTO product (name) VALUES ('a chair'), ('b');
            INSERT INTO part (product) SELECT id FROM product;
            CREATE INDEX part_product ON part (product);
            CREATE TEMP TABLE found AS SELECT rowid FROM search WHERE search MATCH 'chair';

            CREATE TABLE new_product (id INTEGER PRIMARY KEY, name TEXT NOT NULL, note TEXT) STRICT;
            INSERT INTO new_product (id, name) SELECT id, name FROM product;
            DROP VIEW names;
            DROP TABLE product;
            ALTER TABLE new_product RENAME TO product;
            ALTER TABLE product ADD COLUMN price REAL;
            ALTER TABLE product DROP COLUMN note;
            ANALYZE;";
        assert_eq!(check_sql(sql), Ok(Vec::new()));
    }

    #[test]
    fn broken_references_and_loose_tables_are_found() {
        let problem = check_sql(
            "CREATE TABLE a (id INTEGER PRIMARY KEY) STRICT;
            CREATE TABLE b (a INTEGER REFERENCES a) STRICT;
            INSERT INTO b VALUES (1), (2);",
        );
        let problem = problem.unwrap_err();
        assert!(problem.contains("b to a (2 rows)"), "{problem}");
        let warnings = check_sql("CREATE TABLE a (b); CREATE TABLE c (d TEXT) STRICT;").unwrap();
        assert!(
            warnings.len() == 1 && warnings[0].contains("\"a\""),
            "{warnings:?}"
        );
    }

    #[test]
    fn versions_of_the_app_take_turns() {
        let one = |time: u32, sql: &str| {
            Migration::parse(&format!("2026010100000{time}_a.sql"), sql.as_bytes()).unwrap()
        };
        let (first, second) = (one(1, "SELECT 1"), one(3, "-- rollback: safe\nSELECT 2"));
        let applied = |migrations: &[&Migration]| -> Vec<Applied> {
            let applied = |one: &&Migration| Applied {
                name: one.name.clone(),
                sha256: one.sha256.clone(),
                is_rollback_safe: one.is_rollback_safe,
            };
            migrations.iter().map(applied).collect()
        };
        let both = [first.clone(), second.clone()];
        let names = |migrations: &[Migration], applied: &[Applied]| -> Result<Vec<String>> {
            let pending = pending(migrations, applied).map_err(|refused| refused.problem)?;
            Ok(pending.iter().map(|one| one.name.clone()).collect())
        };
        assert_eq!(names(&both, &[]).unwrap().len(), 2);
        assert_eq!(
            names(&both, &applied(&[&first])),
            Ok(vec![second.name.clone()])
        );
        assert_eq!(names(&both, &applied(&[&first, &second])), Ok(vec![]));

        // An older version, after a safe and an unsafe migration.
        assert_eq!(names(&both[..1], &applied(&[&first, &second])), Ok(vec![]));
        let problem = names(&[], &applied(&[&first, &second])).unwrap_err();
        assert!(problem.contains("newer version"), "{problem}");

        let changed = [one(1, "SELECT 3"), second.clone()];
        let problem = names(&changed, &applied(&[&first])).unwrap_err();
        assert!(problem.contains("has changed"), "{problem}");

        // Two branches of the project came together.
        let late = [first.clone(), one(2, "SELECT 3"), second.clone()];
        let problem = names(&late, &applied(&[&first, &second])).unwrap_err();
        assert!(problem.contains("newer time"), "{problem}");
    }

    #[test]
    fn new_files_come_last() {
        let name = new_name("add_orders", &[]).unwrap();
        assert!(
            name.starts_with("20") && name.ends_with("_add_orders.sql"),
            "{name}"
        );
        let last = Migration::parse("29990101000000_a.sql", b"SELECT 1").unwrap();
        assert_eq!(new_name("b", &[last]).unwrap(), "29990101000001_b.sql");
        assert!(new_name("Add orders", &[]).is_err());
    }
}
