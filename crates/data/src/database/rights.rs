//! Which tables an endpoint may use, and how SQLite enforces it.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use rusqlite::Connection;
use rusqlite::hooks::AuthAction;
use serde::{Deserialize, Serialize};

use crate::migrations::HISTORY;

/// What an endpoint declares, as names of tables and views.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Rights {
    pub read: Vec<String>,
    /// Includes reading.
    pub write: Vec<String>,
}

/// What is in a database.
pub struct Schema {
    tables: HashSet<String>,
    /// Tables in which others keep their data, such as those of a full-text search.
    /// Each with the one it belongs to.
    parts: Vec<(String, String)>,
    /// All names that mean something, also those built into SQLite. In lowercase.
    known: Arc<HashSet<String>>,
}

impl Schema {
    pub fn read(connection: &Connection) -> rusqlite::Result<Self> {
        let sql = "SELECT name, type FROM pragma_table_list WHERE schema = 'main'";
        let mut query = connection.prepare(sql)?;
        let rows = query.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
        let all = rows.collect::<rusqlite::Result<Vec<(String, String)>>>()?;
        // The tables that modules bring along have the names of these.
        let mut modules = connection.prepare("SELECT name FROM pragma_module_list")?;
        let modules = modules.query_map([], |row| row.get::<_, String>(0))?;
        let mut known = modules.collect::<rusqlite::Result<HashSet<_>>>()?;
        known.extend(all.iter().map(|(name, _)| name.clone()));
        let known = known.iter().map(|name| name.to_ascii_lowercase());
        let known = Arc::new(known.collect());
        let owner = |part: &str| {
            let virtual_ones = all.iter().filter(|(_, kind)| kind == "virtual");
            let owners = virtual_ones.filter(|(name, _)| {
                let rest = part.strip_prefix(name.as_str());
                rest.is_some_and(|rest| rest.starts_with('_'))
            });
            owners.map(|(name, _)| name).max_by_key(|name| name.len())
        };
        let parts = (all.iter().filter(|(_, kind)| kind == "shadow"))
            .filter_map(|(part, _)| Some((part.clone(), owner(part)?.clone())))
            .collect();
        let is_ours = |name: &str| name == HISTORY || name.starts_with("sqlite_");
        let tables = (all.into_iter())
            .filter(|(name, kind)| kind != "shadow" && !is_ours(name))
            .map(|(name, _)| name)
            .collect();
        Ok(Self {
            tables,
            parts,
            known,
        })
    }

    /// What is wrong with the names that an endpoint declares.
    pub fn missing(&self, rights: &Rights) -> Vec<String> {
        let lists = [("read", &rights.read), ("write", &rights.write)];
        let names =
            (lists.iter()).flat_map(|(list, names)| names.iter().map(move |name| (list, name)));
        names
            .filter(|(_, name)| !self.tables.contains(*name))
            .map(|(list, name)| format!("db.{list}: no migration makes a table called \"{name}\""))
            .collect()
    }

    /// Reading everything that migrations have made.
    pub fn reads_all(&self) -> Rights {
        Rights {
            read: self.tables.iter().cloned().collect(),
            write: Vec::new(),
        }
    }

    /// Everything that migrations have made.
    pub fn all(&self) -> Rights {
        Rights {
            read: Vec::new(),
            write: self.tables.iter().cloned().collect(),
        }
    }

    pub fn allowed(
        &self,
        rights: &Rights,
        numbers: &mut HashMap<[Vec<String>; 2], usize>,
    ) -> Allowed {
        let with_parts = |names: &[String]| {
            let mut all: HashSet<String> =
                names.iter().map(|name| name.to_ascii_lowercase()).collect();
            let parts = self.parts.iter().filter(|(_, owner)| names.contains(owner));
            all.extend(parts.map(|(part, _)| part.to_ascii_lowercase()));
            all
        };
        let sorted = |names: &[String]| {
            let mut names = names.to_vec();
            names.sort();
            names
        };
        let next = numbers.len();
        let number = numbers.entry([sorted(&rights.read), sorted(&rights.write)]);
        Allowed {
            number: *number.or_insert(next),
            read: with_parts(&rights.read),
            write: with_parts(&rights.write),
            known: self.known.clone(),
        }
    }
}

pub struct Allowed {
    /// The same for the same rights.
    pub number: usize,
    read: HashSet<String>,
    write: HashSet<String>,
    known: Arc<HashSet<String>>,
}

/// Functions that could do more than compute something.
const REFUSED_FUNCTIONS: &[&str] = &["fts3_tokenizer", "load_extension"];
/// They turn a value into rows.
const FREE_TABLES: &[&str] = &["json_each", "json_tree"];

impl Allowed {
    pub fn can_write(&self) -> bool {
        !self.write.is_empty()
    }

    fn can_read(&self, table: &str) -> bool {
        let table = table.to_ascii_lowercase();
        self.read.contains(&table)
            || self.write.contains(&table)
            || FREE_TABLES.contains(&table.as_str())
    }

    /// If a query uses no column of a table, SQLite asks about the name that the
    /// query has for it, without a column. That can be something from its own
    /// `WITH`, whose content SQLite asks about separately.
    fn is_made_up(&self, table: &str) -> bool {
        let table = table.to_ascii_lowercase();
        let is_built_in = table.starts_with("sqlite_") || table.starts_with("pragma_");
        !is_built_in && !self.known.contains(&table)
    }

    /// Why a query cannot do this, if it cannot. SQLite asks for every table that a
    /// query uses in any way. It also says which view this comes through, but a
    /// query can make up views, so that counts for nothing.
    pub fn refusal(&self, action: AuthAction) -> Option<String> {
        use AuthAction as A;
        let only_rows =
            "queries can only read and write rows. Use a migration for changes to tables";
        let missing = |verb: &str, list: &str, table: &str| {
            let lowercase = table.to_ascii_lowercase();
            if lowercase == HISTORY || lowercase.starts_with("sqlite_") {
                return Some(match list {
                    "read" => {
                        format!("queries cannot read \"{table}\", which belongs to the server")
                    }
                    // Creating a table, for example, is a change to one of these.
                    _ => only_rows.into(),
                });
            }
            Some(format!(
                "this endpoint cannot {verb} \"{table}\". To allow it, add the name to \"db.{list}\" of the endpoint"
            ))
        };
        match action {
            A::Select | A::Recursive => None,
            A::Read {
                table_name,
                column_name,
            } => {
                match self.can_read(table_name)
                    || (column_name.is_empty() && self.is_made_up(table_name))
                {
                    true => None,
                    false => missing("read", "read", table_name),
                }
            }
            A::Insert { table_name } | A::Delete { table_name } | A::Update { table_name, .. } => {
                match self.write.contains(&table_name.to_ascii_lowercase()) {
                    true => None,
                    false => missing("write to", "write", table_name),
                }
            }
            A::Function { function_name }
                if !REFUSED_FUNCTIONS
                    .iter()
                    .any(|name| name.eq_ignore_ascii_case(function_name)) =>
            {
                None
            }
            // Full-text search asks for this.
            A::Pragma {
                pragma_name: "data_version",
                pragma_value: None,
            } => None,
            A::Transaction { .. } | A::Savepoint { .. } => {
                Some("a query cannot begin or end a transaction. Use db.batch".into())
            }
            _ => Some(only_rows.into()),
        }
    }
}
