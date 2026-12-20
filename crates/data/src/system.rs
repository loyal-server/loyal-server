//! The server's own database. App code can never reach it: it is not even open
//! where queries of endpoints run.

use std::path::Path;
use std::sync::Mutex;

use rusqlite::{Connection, OpenFlags, params};

use crate::{Result, text};

/// Each brings the tables to the next version. What is here must never change,
/// since databases exist that have it.
const STEPS: [&str; 8] = [
    "CREATE TABLE settings (
        name TEXT PRIMARY KEY,
        value TEXT NOT NULL,
        changed_at TEXT NOT NULL
    ) STRICT, WITHOUT ROWID;",
    // Times are in seconds since 1970.
    "CREATE TABLE users (
        id TEXT PRIMARY KEY,
        email TEXT NOT NULL UNIQUE,
        role TEXT NOT NULL,
        is_disabled INTEGER NOT NULL DEFAULT 0,
        created INTEGER NOT NULL
    ) STRICT;
    CREATE TABLE sessions (
        hash BLOB PRIMARY KEY,
        user TEXT NOT NULL REFERENCES users ON DELETE CASCADE,
        created INTEGER NOT NULL,
        used INTEGER NOT NULL
    ) STRICT, WITHOUT ROWID;
    CREATE INDEX sessions_of_user ON sessions (user);
    CREATE TABLE links (
        hash BLOB PRIMARY KEY,
        email TEXT NOT NULL,
        -- For a new user.
        role TEXT,
        ends INTEGER NOT NULL
    ) STRICT, WITHOUT ROWID;",
    // Others are links that people have asked for themselves.
    "ALTER TABLE users ADD COLUMN password TEXT;
    ALTER TABLE sessions ADD COLUMN browser TEXT NOT NULL DEFAULT '';
    ALTER TABLE links ADD COLUMN is_invitation INTEGER NOT NULL DEFAULT 1;
    CREATE INDEX links_by_email ON links (email);",
    "CREATE TABLE tokens (
        hash BLOB PRIMARY KEY,
        user TEXT NOT NULL REFERENCES users ON DELETE CASCADE,
        name TEXT NOT NULL,
        -- With spaces in between.
        scopes TEXT NOT NULL,
        created INTEGER NOT NULL,
        ends INTEGER NOT NULL,
        used INTEGER
    ) STRICT, WITHOUT ROWID;
    CREATE INDEX tokens_of_user ON tokens (user);",
    // Accounts at other providers. A provider is named by its issuer, such as
    // https://accounts.google.com, and knows each account by its subject.
    "CREATE TABLE identities (
        provider TEXT NOT NULL,
        subject TEXT NOT NULL,
        user TEXT NOT NULL REFERENCES users ON DELETE CASCADE,
        -- What the provider said last, only to show it.
        email TEXT NOT NULL,
        created INTEGER NOT NULL,
        PRIMARY KEY (provider, subject),
        UNIQUE (user, provider)
    ) STRICT, WITHOUT ROWID;",
    // Its id is the one that the authenticator chose.
    "CREATE TABLE passkeys (
        id BLOB PRIMARY KEY,
        user TEXT NOT NULL REFERENCES users ON DELETE CASCADE,
        -- As COSE, the way the authenticator gave it.
        key BLOB NOT NULL,
        -- How often the authenticator says it was used. Many say 0 always.
        count INTEGER NOT NULL,
        -- Such as the browser in which it was made.
        name TEXT NOT NULL,
        created INTEGER NOT NULL,
        used INTEGER
    ) STRICT, WITHOUT ROWID;
    CREATE INDEX passkeys_of_user ON passkeys (user);",
    // What a user lets one agent do. An agent is known by the address of its
    // metadata document.
    "CREATE TABLE grants (
        id TEXT PRIMARY KEY,
        user TEXT NOT NULL REFERENCES users ON DELETE CASCADE,
        client TEXT NOT NULL,
        -- What the document called it when the user agreed.
        name TEXT NOT NULL,
        -- With spaces in between.
        scopes TEXT NOT NULL,
        created INTEGER NOT NULL,
        changed INTEGER NOT NULL,
        ends INTEGER NOT NULL,
        used INTEGER,
        UNIQUE (user, client)
    ) STRICT;
    CREATE TABLE agent_codes (
        hash BLOB PRIMARY KEY,
        grant_id TEXT NOT NULL REFERENCES grants ON DELETE CASCADE,
        -- PKCE's, made with S256.
        challenge TEXT NOT NULL,
        redirect TEXT NOT NULL,
        ends INTEGER NOT NULL,
        is_used INTEGER NOT NULL DEFAULT 0
    ) STRICT, WITHOUT ROWID;
    CREATE INDEX agent_codes_of_grant ON agent_codes (grant_id);
    -- An access token and a refresh token are made together, as a pair.
    CREATE TABLE agent_tokens (
        hash BLOB PRIMARY KEY,
        grant_id TEXT NOT NULL REFERENCES grants ON DELETE CASCADE,
        pair INTEGER NOT NULL,
        is_refresh INTEGER NOT NULL,
        ends INTEGER NOT NULL,
        -- For a refresh token, its only use.
        used INTEGER,
        -- For a refresh token that was used, the pair that it got.
        gave INTEGER
    ) STRICT, WITHOUT ROWID;
    CREATE INDEX agent_tokens_of_grant ON agent_tokens (grant_id, pair);",
    // What the operator chose for the look of the app: rows "colors" and "logo",
    // and "revision", which changes with each of them.
    "CREATE TABLE theme (
        name TEXT PRIMARY KEY,
        value ANY NOT NULL
    ) STRICT, WITHOUT ROWID;",
];
const VERSION: i64 = STEPS.len() as i64;

fn version(connection: &Connection) -> rusqlite::Result<i64> {
    connection.query_row("PRAGMA user_version", [], |row| row.get(0))
}

/// Returns whether it lacks something that this version of the server needs.
fn is_outdated(version: i64) -> Result<bool> {
    match version <= VERSION {
        true => Ok(version < VERSION),
        false => Err("it was changed by a newer version of the server".into()),
    }
}

/// Fails if this version of the server does not work with it.
pub fn check_version(path: &Path) -> Result<bool> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let found = Connection::open_with_flags(path, flags).and_then(|open| version(&open));
    is_outdated(found.map_err(text)?)
}

/// Adds what is missing, or nothing if that fails.
pub fn update(connection: &Connection) -> Result<()> {
    let update = || {
        connection.execute_batch("BEGIN IMMEDIATE")?;
        // Another process can have done the same just now.
        let version = version(connection)?.clamp(0, VERSION);
        for step in &STEPS[version as usize..] {
            connection.execute_batch(step)?;
        }
        connection.pragma_update(None, "user_version", VERSION)?;
        connection.execute_batch("COMMIT")
    };
    update().map_err(|error| {
        let _ = connection.execute_batch("ROLLBACK");
        text(error)
    })
}

/// Makes the tables of a new database. An older one stays as it is, since a server
/// may be using it. Returns whether it is one.
pub fn prepare(connection: &Connection) -> Result<bool> {
    let found = version(connection).map_err(text)?;
    if found == 0 {
        update(connection)?;
        return Ok(false);
    }
    is_outdated(found)
}

/// Ends everything that lets somebody in. For a copy of which nobody needs half.
pub fn revoke(path: &Path) -> Result<()> {
    let revoke = || {
        let connection = Connection::open(path)?;
        let tables = match version(&connection)? {
            ..2 => return Ok(()),
            2 | 3 => "DELETE FROM sessions; DELETE FROM links;",
            4..=6 => "DELETE FROM sessions; DELETE FROM links; DELETE FROM tokens;",
            _ => {
                "DELETE FROM sessions; DELETE FROM links; DELETE FROM tokens;
                 DELETE FROM agent_tokens; DELETE FROM agent_codes; DELETE FROM grants;"
            }
        };
        // Another file could be left behind, and then be used for the next copy.
        connection.query_row("PRAGMA journal_mode = MEMORY", [], |_| Ok(()))?;
        connection.pragma_update(None, "synchronous", "FULL")?;
        connection.execute_batch(&format!("BEGIN; {tables} COMMIT"))
    };
    revoke().map_err(text)
}

/// What is stored for one setting or feature.
#[derive(Debug, Clone, PartialEq)]
pub struct Stored {
    pub name: String,
    /// JSON.
    pub value: String,
}

/// The theme as it is stored. Nothing here checks it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StoredTheme {
    /// JSON.
    pub colors: Option<Vec<u8>>,
    pub logo: Option<Vec<u8>>,
}

pub struct System {
    connection: Mutex<Connection>,
}

impl System {
    pub(crate) fn new(connection: Connection) -> Result<Self> {
        // Settings have been there from the start.
        prepare(&connection)?;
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

    pub fn theme(&self) -> Result<StoredTheme> {
        let connection = self.connection.lock().unwrap();
        let read = || {
            // In one statement, so that both are of the same moment.
            let mut query = connection.prepare_cached("SELECT name, value FROM theme")?;
            let mut theme = StoredTheme::default();
            let mut rows = query.query([])?;
            while let Some(row) = rows.next()? {
                match row.get_ref(0)?.as_str()? {
                    "colors" => theme.colors = Some(row.get(1)?),
                    "logo" => theme.logo = Some(row.get(1)?),
                    _ => {}
                }
            }
            Ok(theme)
        };
        read().map_err(|error: rusqlite::Error| text(error))
    }

    /// Different after each change of the theme, and much smaller than it.
    pub fn theme_revision(&self) -> Result<i64> {
        let connection = self.connection.lock().unwrap();
        let sql = "SELECT coalesce((SELECT value FROM theme WHERE name = 'revision'), 0)";
        connection
            .query_row(sql, [], |row| row.get(0))
            .map_err(text)
    }

    /// Replaces the whole theme.
    pub fn set_theme(&self, theme: &StoredTheme) -> Result<()> {
        let mut connection = self.connection.lock().unwrap();
        let mut write = || {
            let change =
                connection.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            change.execute("DELETE FROM theme WHERE name != 'revision'", [])?;
            let rows = [("colors", &theme.colors), ("logo", &theme.logo)];
            for (name, value) in rows {
                if let Some(value) = value {
                    change.execute("INSERT INTO theme VALUES (?, ?)", params![name, value])?;
                }
            }
            change.execute(
                "INSERT INTO theme VALUES ('revision', 1)
                 ON CONFLICT DO UPDATE SET value = value + 1",
                [],
            )?;
            change.commit()
        };
        write().map_err(text)
    }

    /// A number that is different after another process has changed something.
    /// Costs almost nothing.
    pub fn state(&self) -> Result<i64> {
        let connection = self.connection.lock().unwrap();
        let state = connection.query_row("PRAGMA data_version", [], |row| row.get(0));
        state.map_err(text)
    }
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;
    use crate::{
        Entering, Entry, Exchanged, Folder, NewCode, NewGrant, NewPair, NewSession, NewToken,
    };

    #[test]
    fn an_older_database_is_updated_after_a_snapshot() {
        let parent = TempDir::new().unwrap();
        let path = parent.path().join("system.db");
        let old = Connection::open(&path).unwrap();
        old.execute_batch(STEPS[0]).unwrap();
        old.execute_batch("PRAGMA user_version = 1").unwrap();
        drop(old);
        let folder = Folder::new(parent.path());
        // This can be while the older server still runs.
        folder.system().unwrap().set("a", Some("1")).unwrap();
        let problem = folder.users().err().unwrap();
        assert!(
            problem.contains("Start the app with this version first"),
            "{problem}"
        );
        assert!(folder.status(&[]).unwrap().updates_server);

        let mut said = Vec::new();
        let update = |said: &mut Vec<String>| {
            folder
                .migrate(&[], "2", |step| said.push(step.into()))
                .unwrap();
        };
        update(&mut said);
        assert_eq!(
            said,
            ["making a snapshot", "updating the server's own database"]
        );
        update(&mut said);
        assert_eq!(said.len(), 2);
        assert!(folder.users().unwrap().list(0).unwrap().is_empty());
        assert_eq!(folder.settings().unwrap().len(), 1);
        assert!(!folder.status(&[]).unwrap().updates_server);

        // As an older server would see it.
        let new = Connection::open(&path).unwrap();
        new.pragma_update(None, "user_version", VERSION + 1)
            .unwrap();
        let problem = folder.migrate(&[], "1", |_| {}).unwrap_err();
        assert!(problem.contains("snapshot restore before-2"), "{problem}");
    }

    fn session(byte: u8) -> NewSession {
        NewSession {
            hash: [byte; 32],
            browser: String::new(),
        }
    }

    #[test]
    fn a_restore_lets_nobody_in() {
        let parent = TempDir::new().unwrap();
        let folder = Folder::new(parent.path());
        let users = folder.users().unwrap();
        users
            .add_link(&[1; 32], "a@a.example", Some("staff"), 10)
            .unwrap();
        let used = users.use_link(&[1; 32], "a", &Entering::default(), &session(2), 1);
        assert_eq!(used.unwrap(), Entry::In);
        users
            .add_link(&[3; 32], "b@a.example", Some("staff"), 10)
            .unwrap();
        let token = NewToken {
            hash: [4; 32],
            name: "a".into(),
            scopes: vec!["a:read".into()],
            ends: 10,
        };
        assert!(users.add_token(&token, "a", 1).unwrap());
        let grant = NewGrant {
            id: "g",
            client: "https://agent.example/c.json",
            name: "Agent",
            scopes: &["a:read".into()],
            ends: 10,
        };
        let code = NewCode {
            hash: [5; 32],
            challenge: "c".into(),
            redirect: "http://127.0.0.1/".into(),
            ends: 10,
        };
        assert!(users.connect("a", &grant, &code, 1).unwrap().is_some());
        let pair = NewPair {
            access: [6; 32],
            refresh: [7; 32],
        };
        let used = users.use_code(&[5; 32], grant.client, |_| true, &pair, 1);
        assert!(matches!(used.unwrap(), Exchanged::Pair(_)));
        drop(users);
        let name = folder.create_snapshot().unwrap();
        folder.prepare_restore(&name, &[]).unwrap().run().unwrap();
        let users = folder.users().unwrap();
        assert!(users.find("a@a.example").unwrap().is_some());
        assert!(users.find_session(&[2; 32], 1).unwrap().is_none());
        assert!(users.find_link(&[3; 32], 1).unwrap().is_none());
        assert!(users.find_token(&[4; 32], 1).unwrap().is_none());
        assert!(users.find_agent(&[6; 32], 1).unwrap().is_none());
        assert!(users.find_grant("a", grant.client, 1).unwrap().is_none());
    }
}
