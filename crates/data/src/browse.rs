//! What the app's database holds, for the admin dashboard: its tables and the
//! migrations that ran. Read on a connection of its own, which cannot write, so
//! this also works while a server uses the folder.

use rusqlite::{Connection, OpenFlags};
use serde::Serialize;

use crate::migrations::HISTORY;
use crate::{Folder, Result};

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Table {
    pub name: String,
    pub is_view: bool,
    /// Whether rows have a `rowid`. Tables declared `WITHOUT ROWID` and views do not.
    pub has_rowid: bool,
    pub columns: Vec<Column>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Column {
    pub name: String,
    /// As declared, such as `INTEGER`. Empty if it was not.
    pub kind: String,
    pub not_null: bool,
    /// SQL, such as `'x'` or `CURRENT_TIMESTAMP`.
    pub default: Option<String>,
    /// Its place in the primary key, counting from 1, or 0 if it is not part of it.
    pub key: u32,
}

impl Table {
    /// The columns that name a row, in order. Empty if none do.
    pub fn key(&self) -> Vec<&Column> {
        let mut key: Vec<&Column> = self.columns.iter().filter(|one| one.key > 0).collect();
        key.sort_by_key(|one| one.key);
        key
    }
}

/// A migration that ran.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Ran {
    pub name: String,
    /// Such as `2026-12-18T16:00:00Z`.
    pub applied_at: String,
    pub app_version: String,
    pub is_rollback_safe: bool,
}

impl Folder {
    /// `None` if there is no app database.
    fn look(&self) -> Result<Option<Connection>> {
        if !self.app().exists() {
            return Ok(None);
        }
        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let connection = Connection::open_with_flags(self.app(), flags);
        connection
            .map(Some)
            .map_err(|error| self.database_problem(error))
    }

    /// The tables and views that migrations made, by name.
    pub fn tables(&self) -> Result<Vec<Table>> {
        let Some(connection) = self.look()? else {
            return Ok(Vec::new());
        };
        tables(&connection).map_err(|error| self.database_problem(error))
    }

    /// The migrations that ran, the first first.
    pub fn history(&self) -> Result<Vec<Ran>> {
        let Some(connection) = self.look()? else {
            return Ok(Vec::new());
        };
        history(&connection).map_err(|error| self.database_problem(error))
    }
}

fn tables(connection: &Connection) -> rusqlite::Result<Vec<Table>> {
    let sql = "SELECT name, type, wr FROM pragma_table_list
        WHERE schema = 'main' AND type IN ('table', 'view', 'virtual') AND name NOT LIKE 'sqlite\\_%' ESCAPE '\\' AND name != ?
        ORDER BY name";
    let mut query = connection.prepare(sql)?;
    let found = query.query_map([HISTORY], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)? == "view",
            row.get::<_, bool>(2)?,
        ))
    })?;
    let found = found.collect::<rusqlite::Result<Vec<_>>>()?;
    let mut columns = connection.prepare(
        "SELECT name, type, \"notnull\", dflt_value, pk FROM pragma_table_info(?) ORDER BY cid",
    )?;
    found
        .into_iter()
        .map(|(name, is_view, without_rowid)| {
            let rows = columns.query_map([&name], |row| {
                Ok(Column {
                    name: row.get(0)?,
                    kind: row.get(1)?,
                    not_null: row.get(2)?,
                    default: row.get(3)?,
                    key: row.get(4)?,
                })
            })?;
            Ok(Table {
                columns: rows.collect::<rusqlite::Result<_>>()?,
                has_rowid: !is_view && !without_rowid,
                is_view,
                name,
            })
        })
        .collect()
}

fn history(connection: &Connection) -> rusqlite::Result<Vec<Ran>> {
    if !connection.table_exists(None, HISTORY)? {
        return Ok(Vec::new());
    }
    let sql =
        format!("SELECT name, applied_at, app_version, rollback_safe FROM {HISTORY} ORDER BY name");
    let mut query = connection.prepare(&sql)?;
    let rows = query.query_map([], |row| {
        Ok(Ran {
            name: row.get(0)?,
            applied_at: row.get(1)?,
            app_version: row.get(2)?,
            is_rollback_safe: row.get(3)?,
        })
    })?;
    rows.collect()
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;
    use crate::Migration;

    #[test]
    fn tables_and_history_are_read() {
        let parent = TempDir::new().unwrap();
        let folder = Folder::new(parent.path());
        assert_eq!(folder.tables().unwrap(), []);
        assert_eq!(folder.history().unwrap(), []);
        let sql = "CREATE TABLE product (id INTEGER PRIMARY KEY, name TEXT NOT NULL DEFAULT 'x') STRICT;
            CREATE TABLE part (product INTEGER NOT NULL, place INTEGER NOT NULL, note TEXT, PRIMARY KEY (place, product)) STRICT, WITHOUT ROWID;
            CREATE VIEW named AS SELECT name FROM product;
            CREATE VIRTUAL TABLE found USING fts5 (text);";
        let migration = Migration::parse("20261218000000_start.sql", sql.as_bytes()).unwrap();
        folder.migrate(&[migration], "1.2", |_| ()).unwrap();

        let tables = folder.tables().unwrap();
        let names: Vec<(&str, bool, bool)> = tables
            .iter()
            .map(|one| (one.name.as_str(), one.is_view, one.has_rowid))
            .collect();
        assert_eq!(
            names,
            [
                ("found", false, true),
                ("named", true, false),
                ("part", false, false),
                ("product", false, true)
            ]
        );
        let part = &tables[2];
        let key: Vec<&str> = part.key().iter().map(|one| one.name.as_str()).collect();
        assert_eq!(key, ["place", "product"]);
        assert_eq!(
            tables[3].columns[1],
            Column {
                name: "name".into(),
                kind: "TEXT".into(),
                not_null: true,
                default: Some("'x'".into()),
                key: 0,
            }
        );
        let ran = folder.history().unwrap();
        assert_eq!(ran.len(), 1);
        assert_eq!(
            (ran[0].name.as_str(), ran[0].app_version.as_str()),
            ("20261218000000_start.sql", "1.2")
        );
        assert!(ran[0].applied_at.ends_with('Z'));
    }
}
