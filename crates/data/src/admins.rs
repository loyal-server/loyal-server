//! Admins of the dashboard. They are not users of the app, and are kept in a file
//! of their own, so that a restore does not change who can run the server.
//!
//! Admins sign in only with passkeys. One-time codes, which the server prints at
//! its start and the operator's commands make, let a new admin add the first one,
//! or one who lost theirs add another.
//!
//! Times are in seconds since 1970.

use std::collections::BTreeSet;
use std::sync::Mutex;

use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde::Serialize;

use crate::users::Hash;
use crate::{Result, text};

const STEPS: [&str; 3] = [
    "
    -- role: 0 viewer, 1 admin, 2 owner.
    CREATE TABLE admins (
        id TEXT PRIMARY KEY,
        name TEXT NOT NULL UNIQUE,
        role INTEGER NOT NULL,
        created INTEGER NOT NULL,
        signed_in INTEGER
    ) STRICT;
    CREATE TABLE passkeys (
        id BLOB PRIMARY KEY,
        admin TEXT NOT NULL REFERENCES admins (id) ON DELETE CASCADE,
        key BLOB NOT NULL,
        count INTEGER NOT NULL,
        name TEXT NOT NULL,
        created INTEGER NOT NULL,
        used INTEGER
    ) STRICT;
    CREATE INDEX passkeys_by_admin ON passkeys (admin);
    CREATE TABLE sessions (
        hash BLOB PRIMARY KEY,
        admin TEXT NOT NULL REFERENCES admins (id) ON DELETE CASCADE,
        created INTEGER NOT NULL,
        used INTEGER NOT NULL
    ) STRICT;
    CREATE INDEX sessions_by_admin ON sessions (admin);
    -- name is NULL for the code of the first admin, who chooses one.
    CREATE TABLE codes (
        hash BLOB PRIMARY KEY,
        name TEXT,
        role INTEGER NOT NULL,
        until INTEGER NOT NULL
    ) STRICT;",
    // What operators turned off for agents. kind: 0 the whole app, with the name
    // '', 1 a role, 2 a tool. Here and not in system.db, so that a restore cannot
    // turn agents on again.
    "CREATE TABLE agents_off (
        kind INTEGER NOT NULL,
        name TEXT NOT NULL,
        PRIMARY KEY (kind, name)
    ) STRICT, WITHOUT ROWID;",
    // For the operator's agent, on the admin MCP. Each reads as a viewer.
    "CREATE TABLE tokens (
        hash BLOB PRIMARY KEY,
        id TEXT NOT NULL UNIQUE,
        admin TEXT NOT NULL REFERENCES admins (id) ON DELETE CASCADE,
        name TEXT NOT NULL,
        created INTEGER NOT NULL,
        ends INTEGER NOT NULL,
        used INTEGER
    ) STRICT;
    CREATE INDEX tokens_by_admin ON tokens (admin);",
];

/// How long a code works.
pub const CODE_TIME: i64 = 60 * 60;
/// A session ends after this long without a request.
pub const IDLE: i64 = 30 * 60;
/// And after this long anyway.
pub const LONGEST: i64 = 12 * 60 * 60;
/// Use is written down only this often.
const EXACT: i64 = 60;
/// For each admin.
pub const MOST_PASSKEYS: usize = 10;
const LONGEST_NAME: usize = 60;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    /// Sees everything.
    Viewer,
    /// Also changes users, settings and rows, and calls endpoints.
    Admin,
    /// Also writes with SQL and manages admins.
    Owner,
}

impl Role {
    pub const ALL: [Role; 3] = [Role::Viewer, Role::Admin, Role::Owner];

    pub fn name(self) -> &'static str {
        match self {
            Role::Viewer => "viewer",
            Role::Admin => "admin",
            Role::Owner => "owner",
        }
    }

    pub fn parse(name: &str) -> Result<Role> {
        let found = Self::ALL.into_iter().find(|role| role.name() == name);
        found
            .ok_or_else(|| format!("{name} is not a role of admins. Choose viewer, admin or owner"))
    }

    fn number(self) -> i64 {
        self as i64
    }

    fn from_number(number: i64) -> Role {
        match number {
            0 => Role::Viewer,
            1 => Role::Admin,
            // Never more than asked for.
            2 => Role::Owner,
            _ => Role::Viewer,
        }
    }
}

/// A token of the admin MCP, as owners see it.
#[derive(Clone, Debug, PartialEq)]
pub struct AdminToken {
    pub id: String,
    pub name: String,
    /// Who made it, and whom it reads as.
    pub admin: String,
    pub created: i64,
    pub ends: i64,
    pub used: Option<i64>,
}

/// For each admin.
pub const MOST_TOKENS: usize = 10;

/// What operators can turn off for agents.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Switch {
    App,
    Role(String),
    Tool(String),
}

impl Switch {
    fn key(&self) -> (i64, &str) {
        match self {
            Switch::App => (0, ""),
            Switch::Role(name) => (1, name),
            Switch::Tool(name) => (2, name),
        }
    }
}

/// What is off for agents. Anything not named is on.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AgentsOff {
    pub app: bool,
    pub roles: BTreeSet<String>,
    pub tools: BTreeSet<String>,
}

impl AgentsOff {
    /// Why agents of a user with `role` cannot have `tool`, if they cannot.
    pub fn refusal(&self, role: &str, tool: &str) -> Option<&'static str> {
        if self.app {
            Some("The app's operators have turned off agent access, so more access would not help.")
        } else if self.roles.contains(role) {
            Some(
                "The app's operators have turned off agent access for the user's role, so more access would not help.",
            )
        } else if self.tools.contains(tool) {
            Some(
                "The app's operators have turned off this tool for agents, so more access would not help.",
            )
        } else {
            None
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Admin {
    pub id: String,
    pub name: String,
    pub role: Role,
}

/// As `my-app admin` lists them.
#[derive(Clone, Debug, PartialEq)]
pub struct Listed {
    pub admin: Admin,
    pub created: i64,
    pub signed_in: Option<i64>,
    pub passkeys: usize,
}

/// What a code is for.
#[derive(Clone, Debug, PartialEq)]
pub struct Invite {
    /// `None` for the first admin, who chooses a name.
    pub name: Option<String>,
    pub role: Role,
    /// Whether an admin with this name exists, who adds a passkey.
    pub exists: bool,
}

pub struct NewPasskey {
    pub id: Vec<u8>,
    /// As COSE.
    pub key: Vec<u8>,
    pub count: u32,
    /// Such as "Chrome on macOS".
    pub name: String,
}

#[derive(Debug, PartialEq)]
pub enum Joined {
    In(Admin),
    /// The code is wrong, was used, or is too old.
    NoCode,
    /// The first admin chose a name that another took meanwhile.
    NameTaken,
    PasskeyTaken,
    TooManyPasskeys,
}

#[derive(Debug, PartialEq)]
pub enum Changed {
    Done,
    /// There is no admin with this name.
    Missing,
    /// It would leave no owner.
    LastOwner,
}

/// The server and the operator's commands write at the same time.
pub struct Admins {
    connection: Mutex<Connection>,
}

/// For names that the admin chooses or the operator gives.
pub fn check_name(name: &str) -> Result<()> {
    if name.trim() != name || name.is_empty() {
        return Err("A name cannot be empty, or start or end with a space".into());
    }
    if name.chars().count() > LONGEST_NAME {
        return Err(format!("A name can have up to {LONGEST_NAME} characters"));
    }
    if name.chars().any(char::is_control) {
        return Err("A name cannot contain control characters".into());
    }
    Ok(())
}

fn admin(row: &rusqlite::Row) -> rusqlite::Result<Admin> {
    Ok(Admin {
        id: row.get(0)?,
        name: row.get(1)?,
        role: Role::from_number(row.get(2)?),
    })
}

fn owners(transaction: &Transaction) -> rusqlite::Result<i64> {
    let sql = "SELECT count(*) FROM admins WHERE role = ?";
    transaction.query_row(sql, [Role::Owner.number()], |row| row.get(0))
}

fn add_session(
    transaction: &Transaction,
    session: &Hash,
    admin: &str,
    now: i64,
) -> rusqlite::Result<()> {
    let sql = "INSERT INTO sessions (hash, admin, created, used) VALUES (?, ?, ?, ?)";
    transaction.execute(sql, params![session, admin, now, now])?;
    let sql = "UPDATE admins SET signed_in = ? WHERE id = ?";
    transaction.execute(sql, params![now, admin])?;
    Ok(())
}

impl Admins {
    pub(crate) fn new(connection: Connection) -> Result<Self> {
        crate::apply_steps(&connection, &STEPS)?;
        Ok(Self {
            connection: Mutex::new(connection),
        })
    }

    fn read<T>(&self, read: impl FnOnce(&Connection) -> rusqlite::Result<T>) -> Result<T> {
        read(&self.connection.lock().expect("nothing panics with it")).map_err(text)
    }

    fn write<T>(&self, write: impl FnOnce(&Transaction) -> rusqlite::Result<T>) -> Result<T> {
        let mut connection = self.connection.lock().expect("nothing panics with it");
        let run = || {
            let behavior = TransactionBehavior::Immediate;
            let transaction = connection.transaction_with_behavior(behavior)?;
            let result = write(&transaction)?;
            transaction.commit()?;
            Ok(result)
        };
        run().map_err(text)
    }

    /// A token that `admin` makes, named `name`. `None` if the admin has the most
    /// already, or is no admin.
    pub fn make_token(
        &self,
        admin: &str,
        id: &str,
        name: &str,
        hash: &Hash,
        ends: i64,
        now: i64,
    ) -> Result<Option<()>> {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > LONGEST_NAME {
            return Err(format!(
                "Give the token a name of at most {LONGEST_NAME} characters"
            ));
        }
        self.write(|write| {
            let sql = "SELECT count(*) FROM tokens WHERE admin = ? AND ends > ?";
            let count: i64 = write.query_row(sql, params![admin, now], |row| row.get(0))?;
            let sql = "SELECT 1 FROM admins WHERE id = ?";
            let is_admin = write.query_row(sql, [admin], |_| Ok(())).optional()?.is_some();
            if !is_admin || count as usize >= MOST_TOKENS {
                return Ok(None);
            }
            write.execute("DELETE FROM tokens WHERE ends <= ?", [now])?;
            write.execute(
                "INSERT INTO tokens (hash, id, admin, name, created, ends) VALUES (?, ?, ?, ?, ?, ?)",
                params![hash, id, admin, name, now, ends],
            )?;
            Ok(Some(()))
        })
    }

    /// Those that have not ended, the newest first, with the names of their admins.
    pub fn tokens(&self, now: i64) -> Result<Vec<AdminToken>> {
        self.read(|read| {
            let mut query = read.prepare(
                "SELECT tokens.id, tokens.name, admins.name, tokens.created, ends, used
                 FROM tokens JOIN admins ON admins.id = tokens.admin
                 WHERE ends > ? ORDER BY tokens.created DESC, tokens.id",
            )?;
            let rows = query.query_map([now], |row| {
                Ok(AdminToken {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    admin: row.get(2)?,
                    created: row.get(3)?,
                    ends: row.get(4)?,
                    used: row.get(5)?,
                })
            })?;
            rows.collect()
        })
    }

    /// The token's name, if there was such a token.
    pub fn end_token(&self, id: &str) -> Result<Option<String>> {
        self.write(|write| {
            let sql = "DELETE FROM tokens WHERE id = ? RETURNING name";
            write.query_row(sql, [id], |row| row.get(0)).optional()
        })
    }

    /// The admin that the token reads as, if it has not ended. Whatever their
    /// role, it reads as a viewer.
    pub fn token_admin(&self, token: &Hash, now: i64) -> Result<Option<Admin>> {
        let found = self.read(|read| {
            let sql = "SELECT admins.id, admins.name, admins.role, used FROM tokens
                 JOIN admins ON admins.id = admin WHERE hash = ? AND ends > ?";
            let found = read.query_row(sql, params![token, now], |row| {
                Ok((admin(row)?, row.get::<_, Option<i64>>(3)?))
            });
            found.optional()
        })?;
        let Some((admin, used)) = found else {
            return Ok(None);
        };
        if used.is_none_or(|used| now - used >= EXACT) {
            self.write(|write| {
                let sql = "UPDATE tokens SET used = ? WHERE hash = ?";
                write.execute(sql, params![now, token])
            })?;
        }
        Ok(Some(Admin {
            role: Role::Viewer,
            ..admin
        }))
    }

    pub fn agents_off(&self) -> Result<AgentsOff> {
        self.read(|read| {
            let mut query = read.prepare_cached("SELECT kind, name FROM agents_off")?;
            let mut off = AgentsOff::default();
            let rows = query.query_map([], |row| Ok((row.get::<_, i64>(0)?, row.get(1)?)))?;
            for row in rows {
                match row? {
                    (0, _) => off.app = true,
                    (1, name) => drop(off.roles.insert(name)),
                    (2, name) => drop(off.tools.insert(name)),
                    // From a later version: when unsure, off.
                    _ => off.app = true,
                }
            }
            Ok(off)
        })
    }

    /// Whether anything changed.
    pub fn set_agents(&self, switch: &Switch, is_on: bool) -> Result<bool> {
        let (kind, name) = switch.key();
        self.write(|write| {
            let changed = match is_on {
                true => write.execute(
                    "DELETE FROM agents_off WHERE kind = ? AND name = ?",
                    params![kind, name],
                )?,
                false => write.execute(
                    "INSERT OR IGNORE INTO agents_off (kind, name) VALUES (?, ?)",
                    params![kind, name],
                )?,
            };
            Ok(changed > 0)
        })
    }

    pub fn has_any(&self) -> Result<bool> {
        self.read(|read| {
            let found = read.query_row("SELECT 1 FROM admins LIMIT 1", [], |_| Ok(()));
            Ok(found.optional()?.is_some())
        })
    }

    /// The code for the first admin, if there is none yet. It replaces the code
    /// from before. `false` if there is an admin.
    pub fn first_code(&self, code: &Hash, now: i64) -> Result<bool> {
        self.write(|write| {
            if write
                .query_row("SELECT 1 FROM admins LIMIT 1", [], |_| Ok(()))
                .optional()?
                .is_some()
            {
                return Ok(false);
            }
            write.execute("DELETE FROM codes WHERE name IS NULL OR until <= ?", [now])?;
            let sql = "INSERT INTO codes (hash, name, role, until) VALUES (?, NULL, ?, ?)";
            write.execute(sql, params![code, Role::Owner.number(), now + CODE_TIME])?;
            Ok(true)
        })
    }

    /// A code for `name`: a new admin with `role`, or one who exists and adds a
    /// passkey, in which case `role` must be `None` or theirs. Returns whether
    /// the admin exists.
    pub fn invite(&self, name: &str, role: Option<Role>, code: &Hash, now: i64) -> Result<bool> {
        check_name(name)?;
        let found = self.write(|write| {
            let sql = "SELECT role FROM admins WHERE name = ?";
            let existing: Option<i64> =
                write.query_row(sql, [name], |row| row.get(0)).optional()?;
            let existing = existing.map(Role::from_number);
            if let (Some(existing), Some(role)) = (existing, role)
                && existing != role
            {
                return Ok(Err(existing));
            }
            write.execute(
                "DELETE FROM codes WHERE name = ? OR until <= ?",
                params![name, now],
            )?;
            let role = existing.or(role).unwrap_or(Role::Viewer);
            let sql = "INSERT INTO codes (hash, name, role, until) VALUES (?, ?, ?, ?)";
            write.execute(sql, params![code, name, role.number(), now + CODE_TIME])?;
            Ok(Ok(existing.is_some()))
        })?;
        found.map_err(|role| {
            format!(
                "{name} is an admin already, with the role {}. Change it with: admin role {name} ROLE",
                role.name()
            )
        })
    }

    /// What a code is for, without using it up.
    pub fn invited(&self, code: &Hash, now: i64) -> Result<Option<Invite>> {
        self.read(|read| {
            let sql = "SELECT codes.name, codes.role, admins.id IS NOT NULL FROM codes
                 LEFT JOIN admins ON admins.name = codes.name WHERE hash = ? AND until > ?";
            let found = read.query_row(sql, params![code, now], |row| {
                Ok(Invite {
                    name: row.get(0)?,
                    role: Role::from_number(row.get(1)?),
                    exists: row.get(2)?,
                })
            });
            found.optional()
        })
    }

    /// Uses up the code, adds the passkey, and signs in. `name` is the one the
    /// first admin chose, and ignored for other codes. `id` is for a new admin.
    pub fn join(
        &self,
        code: &Hash,
        name: &str,
        id: &str,
        passkey: &NewPasskey,
        session: &Hash,
        now: i64,
    ) -> Result<Joined> {
        self.write(|write| {
            let sql = "DELETE FROM codes WHERE hash = ? AND until > ? RETURNING name, role";
            let found = write.query_row(sql, params![code, now], |row| {
                Ok((row.get::<_, Option<String>>(0)?, row.get::<_, i64>(1)?))
            });
            let Some((invited, role)) = found.optional()? else {
                return Ok(Joined::NoCode);
            };
            let is_first = invited.is_none();
            let name = invited.unwrap_or_else(|| name.to_string());
            let sql = "SELECT id, name, role FROM admins WHERE name = ?";
            let existing = write.query_row(sql, [&name], admin).optional()?;
            let has_any = write.query_row("SELECT 1 FROM admins LIMIT 1", [], |_| Ok(()));
            let has_any = has_any.optional()?.is_some();
            // The first code works only while there is no admin.
            if is_first && has_any {
                return Ok(if existing.is_some() {
                    Joined::NameTaken
                } else {
                    Joined::NoCode
                });
            }
            let sql = "SELECT 1 FROM passkeys WHERE id = ?";
            if write
                .query_row(sql, [&passkey.id], |_| Ok(()))
                .optional()?
                .is_some()
            {
                return Ok(Joined::PasskeyTaken);
            }
            let admin = match existing {
                Some(admin) => {
                    let sql = "SELECT count(*) FROM passkeys WHERE admin = ?";
                    let count: i64 = write.query_row(sql, [&admin.id], |row| row.get(0))?;
                    if count as usize >= MOST_PASSKEYS {
                        return Ok(Joined::TooManyPasskeys);
                    }
                    admin
                }
                None => {
                    let admin = Admin {
                        id: id.into(),
                        name,
                        role: Role::from_number(role),
                    };
                    let sql = "INSERT INTO admins (id, name, role, created) VALUES (?, ?, ?, ?)";
                    write.execute(sql, params![admin.id, admin.name, role, now])?;
                    admin
                }
            };
            let sql = "INSERT INTO passkeys (id, admin, key, count, name, created, used)
                 VALUES (?, ?, ?, ?, ?, ?, ?)";
            let values = params![
                passkey.id,
                admin.id,
                passkey.key,
                passkey.count,
                passkey.name,
                now,
                now
            ];
            write.execute(sql, values)?;
            add_session(write, session, &admin.id, now)?;
            Ok(Joined::In(admin))
        })
    }

    /// The admin's ID and the public key, as COSE.
    pub fn find_passkey(&self, passkey: &[u8]) -> Result<Option<(String, Vec<u8>)>> {
        self.read(|read| {
            let sql = "SELECT admin, key FROM passkeys WHERE id = ?";
            let found = read.query_row(sql, [passkey], |row| Ok((row.get(0)?, row.get(1)?)));
            found.optional()
        })
    }

    /// `None` if the passkey is gone, or its count did not go up, so that it may
    /// have been copied.
    pub fn sign_in(
        &self,
        passkey: &[u8],
        count: u32,
        session: &Hash,
        now: i64,
    ) -> Result<Option<Admin>> {
        self.write(|write| {
            let sql = "SELECT admins.id, admins.name, admins.role, count FROM passkeys
                 JOIN admins ON admins.id = admin WHERE passkeys.id = ?";
            let found = write.query_row(sql, [passkey], |row| {
                Ok((admin(row)?, row.get::<_, u32>(3)?))
            });
            let Some((admin, last)) = found.optional()? else {
                return Ok(None);
            };
            if (count != 0 || last != 0) && count <= last {
                return Ok(None);
            }
            let sql = "UPDATE passkeys SET count = ?, used = ? WHERE id = ?";
            write.execute(sql, params![count, now, passkey])?;
            add_session(write, session, &admin.id, now)?;
            Ok(Some(admin))
        })
    }

    /// Whose session this is, if it has not ended.
    pub fn session(&self, session: &Hash, now: i64) -> Result<Option<Admin>> {
        self.find_session(session, now, true)
    }

    /// For what a page asks by itself, which is not use: an unattended page
    /// must not keep its session from ending.
    pub fn session_unused(&self, session: &Hash, now: i64) -> Result<Option<Admin>> {
        self.find_session(session, now, false)
    }

    fn find_session(&self, session: &Hash, now: i64, is_use: bool) -> Result<Option<Admin>> {
        let found = self.read(|read| {
            let sql = "SELECT admins.id, admins.name, admins.role, used FROM sessions
                 JOIN admins ON admins.id = admin
                 WHERE hash = ? AND used > ? AND sessions.created > ?";
            let found = read.query_row(sql, params![session, now - IDLE, now - LONGEST], |row| {
                Ok((admin(row)?, row.get::<_, i64>(3)?))
            });
            found.optional()
        })?;
        let Some((admin, used)) = found else {
            return Ok(None);
        };
        if is_use && now - used >= EXACT {
            self.write(|write| {
                let sql = "UPDATE sessions SET used = ? WHERE hash = ?";
                write.execute(sql, params![now, session])?;
                // Sessions of others that ended.
                let sql = "DELETE FROM sessions WHERE used <= ? OR created <= ?";
                write.execute(sql, params![now - IDLE, now - LONGEST])
            })?;
        }
        Ok(Some(admin))
    }

    pub fn end_session(&self, session: &Hash) -> Result<()> {
        self.write(|write| write.execute("DELETE FROM sessions WHERE hash = ?", [session]))?;
        Ok(())
    }

    /// Ends all sessions of the admin. `false` if there is none with this name.
    pub fn sign_out(&self, name: &str) -> Result<bool> {
        self.write(|write| {
            let sql = "SELECT id FROM admins WHERE name = ?";
            let Some(id) = write
                .query_row(sql, [name], |row| row.get::<_, String>(0))
                .optional()?
            else {
                return Ok(false);
            };
            write.execute("DELETE FROM sessions WHERE admin = ?", [id])?;
            Ok(true)
        })
    }

    /// Takes effect with the admin's next request.
    pub fn set_role(&self, name: &str, role: Role) -> Result<Changed> {
        self.write(|write| {
            let sql = "SELECT role FROM admins WHERE name = ?";
            let Some(old) = write
                .query_row(sql, [name], |row| row.get::<_, i64>(0))
                .optional()?
            else {
                return Ok(Changed::Missing);
            };
            if Role::from_number(old) == Role::Owner && role != Role::Owner && owners(write)? <= 1 {
                return Ok(Changed::LastOwner);
            }
            let sql = "UPDATE admins SET role = ? WHERE name = ?";
            write.execute(sql, params![role.number(), name])?;
            Ok(Changed::Done)
        })
    }

    /// With the admin's passkeys and sessions.
    pub fn remove(&self, name: &str) -> Result<Changed> {
        self.write(|write| {
            let sql = "SELECT role FROM admins WHERE name = ?";
            let Some(old) = write
                .query_row(sql, [name], |row| row.get::<_, i64>(0))
                .optional()?
            else {
                return Ok(Changed::Missing);
            };
            if Role::from_number(old) == Role::Owner && owners(write)? <= 1 {
                return Ok(Changed::LastOwner);
            }
            write.execute("DELETE FROM admins WHERE name = ?", [name])?;
            write.execute("DELETE FROM codes WHERE name = ?", [name])?;
            Ok(Changed::Done)
        })
    }

    /// By name.
    pub fn list(&self) -> Result<Vec<Listed>> {
        self.read(|read| {
            let mut query = read.prepare(
                "SELECT id, name, role, created, signed_in,
                     (SELECT count(*) FROM passkeys WHERE admin = admins.id)
                 FROM admins ORDER BY name",
            )?;
            let rows = query.query_map([], |row| {
                Ok(Listed {
                    admin: admin(row)?,
                    created: row.get(3)?,
                    signed_in: row.get(4)?,
                    passkeys: row.get::<_, i64>(5)? as usize,
                })
            })?;
            rows.collect()
        })
    }

    /// For the audit trail, which names admins by their ID.
    pub fn find(&self, name: &str) -> Result<Option<Admin>> {
        self.read(|read| {
            let sql = "SELECT id, name, role FROM admins WHERE name = ?";
            read.query_row(sql, [name], admin).optional()
        })
    }

    /// The IDs of the passkeys of an admin, which the browser should not make again.
    pub fn passkey_ids(&self, admin: &str) -> Result<Vec<Vec<u8>>> {
        self.read(|read| {
            let mut query = read.prepare("SELECT id FROM passkeys WHERE admin = ?")?;
            let rows = query.query_map([admin], |row| row.get(0))?;
            rows.collect()
        })
    }
}

#[cfg(test)]
mod tests;
