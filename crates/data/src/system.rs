//! The server's own database. App code can never reach it: it is not even open
//! where queries of endpoints run.

use std::path::Path;
use std::sync::Mutex;

use rusqlite::{Connection, OpenFlags, params};

use crate::{Result, text};

/// Of its tables. A database with a higher one is from a newer server.
const VERSION: i64 = 1;

fn version(connection: &Connection) -> rusqlite::Result<i64> {
    connection.query_row("PRAGMA user_version", [], |row| row.get(0))
}

fn check(version: i64) -> Result<()> {
    match version <= VERSION {
        true => Ok(()),
        false => Err("it was changed by a newer version of the server".into()),
    }
}

/// Whether this version of the server works with it.
pub fn check_version(path: &Path) -> Result<()> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let found = Connection::open_with_flags(path, flags).and_then(|open| version(&open));
    check(found.map_err(text)?)
}

/// What is stored for one setting or feature.
#[derive(Debug, Clone, PartialEq)]
pub struct Stored {
    pub name: String,
    /// JSON.
    pub value: String,
}

pub struct System {
    connection: Mutex<Connection>,
}

impl System {
    pub(crate) fn new(connection: Connection) -> Result<Self> {
        check(version(&connection).map_err(text)?)?;
        let create = || {
            connection.execute_batch("BEGIN IMMEDIATE")?;
            // Another process can have done the same just now.
            if version(&connection)? == 0 {
                connection.execute_batch(
                    "CREATE TABLE settings (
                        name TEXT PRIMARY KEY,
                        value TEXT NOT NULL,
                        changed_at TEXT NOT NULL
                    ) STRICT, WITHOUT ROWID;",
                )?;
                connection.pragma_update(None, "user_version", VERSION)?;
            }
            connection.execute_batch("COMMIT")
        };
        create().map_err(text)?;
        Ok(Self {
            connection: Mutex::new(connection),
        })
    }

    pub fn settings(&self) -> Result<Vec<Stored>> {
        let connection = self.connection.lock().unwrap();
        let read = || {
            let sql = "SELECT name, value FROM settings ORDER BY name";
            let mut query = connection.prepare_cached(sql)?;
            let rows = query.query_map([], |row| {
                Ok(Stored {
                    name: row.get(0)?,
                    value: row.get(1)?,
                })
            })?;
            rows.collect::<rusqlite::Result<_>>()
        };
        read().map_err(text)
    }

    /// Without a value, it has its default again. Nothing here checks them.
    pub fn set(&self, name: &str, value: Option<&str>) -> Result<()> {
        let connection = self.connection.lock().unwrap();
        let result = match value {
            Some(value) => connection.execute(
                "INSERT INTO settings VALUES (?, ?, strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
                 ON CONFLICT DO UPDATE SET value = excluded.value, changed_at = excluded.changed_at",
                params![name, value],
            ),
            None => connection.execute("DELETE FROM settings WHERE name = ?", [name]),
        };
        result.map(drop).map_err(text)
    }

    /// A number that is different after another process has changed something.
    /// Costs almost nothing.
    pub fn state(&self) -> Result<i64> {
        let connection = self.connection.lock().unwrap();
        let state = connection.query_row("PRAGMA data_version", [], |row| row.get(0));
        state.map_err(text)
    }
}
