//! Users, their sessions and API tokens, and the links that let people in. Whoever calls this
//! makes the random values. Only their hashes are stored, so that a copy of the
//! data lets nobody in.

use std::sync::Mutex;

use rusqlite::{Connection, OptionalExtension, Row, Transaction, TransactionBehavior, params};
use serde::Serialize;

use crate::{Result, text};

mod agents;

pub use agents::{
    ACCESS as AGENT_ACCESS, Agent, Code, Connected, ConnectedAgent, Exchanged,
    GRACE as REFRESH_GRACE, Grant, Issued, NewCode, NewGrant, NewPair, Revoked, UserAgent,
};

pub type Hash = [u8; 32];

const HOUR: i64 = 60 * 60;
const DAY: i64 = 24 * HOUR;
/// Seconds without use after which a session ends, and after which it ends anyway.
const IDLE: i64 = 30 * DAY;
pub const LONGEST: i64 = 90 * DAY;
/// Use is written down only this often, since every write costs something.
const EXACT: i64 = HOUR;

/// A session of somebody, for the dashboard.
#[derive(Debug, PartialEq, Serialize)]
pub struct ActiveSession {
    pub email: String,
    pub browser: String,
    /// The last use, to the hour.
    pub used: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct User {
    /// Is never given to anyone else, also not after this user is deleted.
    pub id: String,
    pub email: String,
    pub role: String,
}

pub struct NewSession {
    pub hash: Hash,
    /// Such as "Firefox on Windows".
    pub browser: String,
}

/// As its user sees it. Nobody can use the hash to get in.
#[derive(Debug, PartialEq)]
pub struct Session {
    pub hash: Hash,
    pub browser: String,
    /// The last use, to the hour.
    pub used: String,
}

pub struct NewToken {
    pub hash: Hash,
    /// For its user, who chooses it.
    pub name: String,
    /// What it can do. Names without spaces.
    pub scopes: Vec<String>,
    pub ends: i64,
}

/// As its user sees it.
#[derive(Debug, PartialEq)]
pub struct Token {
    pub hash: Hash,
    pub name: String,
    pub scopes: Vec<String>,
    /// A day.
    pub ends: String,
    /// To the hour, if it was ever used.
    pub used: Option<String>,
}

fn scopes(text: &str) -> Vec<String> {
    text.split(' ').map(String::from).collect()
}

/// An account at another provider, which has just proven that it is theirs.
pub struct NewIdentity {
    /// The provider's issuer, such as `https://accounts.google.com`.
    pub provider: String,
    /// What the provider knows the account by. Never changes.
    pub subject: String,
    /// What the provider says, whether or not it vouches for it.
    pub email: String,
}

/// An account at another provider, as its user sees it.
#[derive(Debug, PartialEq)]
pub struct Linked {
    pub provider: String,
    pub email: String,
}

/// What else ends when somebody chooses a new password or uses a link.
#[derive(Debug, Clone, Copy, Default)]
pub struct Ends {
    pub tokens: bool,
    /// Accounts at other providers.
    pub identities: bool,
    pub passkeys: bool,
    /// Agents' grants, and so their tokens.
    pub agents: bool,
}

pub struct NewPasskey {
    /// What the authenticator calls it.
    pub id: Vec<u8>,
    /// Its public key, as COSE.
    pub key: Vec<u8>,
    pub count: u32,
    pub name: String,
}

/// As its user sees it.
#[derive(Debug, PartialEq)]
pub struct Passkey {
    pub id: Vec<u8>,
    pub name: String,
    /// A day.
    pub created: String,
    /// To the hour, if it was ever used.
    pub used: Option<String>,
}

/// What signing in with a passkey needs to check.
#[derive(Debug, PartialEq)]
pub struct StoredPasskey {
    pub user: User,
    pub key: Vec<u8>,
}

/// How somebody who uses a link signs in from now on. With neither, only links work.
#[derive(Default)]
pub struct Entering<'a> {
    /// Its hash.
    pub password: Option<&'a str>,
    pub identity: Option<&'a NewIdentity>,
    pub ends: Ends,
}

/// What came of an attempt to get in.
#[derive(Debug, PartialEq)]
pub enum Entry {
    In,
    /// The link does not work any more, or the account is disabled.
    Refused,
    /// The account at the provider belongs to another user.
    Taken,
    /// A user has the address, and has not linked this account.
    Exists,
    /// Nobody may sign up without an invitation.
    NotInvited,
    /// The provider does not vouch for the address.
    Unconfirmed,
}

/// What somebody needs who asks for a link.
#[derive(Debug, PartialEq)]
pub enum Wanted {
    Account,
    Password,
}

#[derive(Debug, PartialEq)]
pub struct Listed {
    pub email: String,
    pub role: String,
    pub state: State,
}

#[derive(Debug, PartialEq)]
pub enum State {
    SignedIn,
    SignedOut,
    Disabled,
    /// Has not used the link yet, which works until this time.
    Invited(String),
}

/// Reads never wait for writes.
pub struct Users {
    reader: Mutex<Connection>,
    writer: Mutex<Connection>,
}

fn user(row: &Row) -> rusqlite::Result<User> {
    Ok(User {
        id: row.get(0)?,
        email: row.get(1)?,
        role: row.get(2)?,
    })
}

/// Differences in case never mean another person in practice.
pub fn normalize(email: &str) -> String {
    email.trim().to_lowercase()
}

fn add_session(
    write: &Transaction,
    session: &NewSession,
    id: &str,
    now: i64,
) -> rusqlite::Result<()> {
    write.execute(
        "DELETE FROM sessions WHERE used <= ? OR created <= ?",
        [now - IDLE, now - LONGEST],
    )?;
    write.execute("DELETE FROM links WHERE ends <= ?", [now])?;
    let sql = "INSERT INTO sessions (hash, user, created, used, browser) VALUES (?, ?, ?3, ?3, ?)";
    let values = params![session.hash, id, now, session.browser];
    write.execute(sql, values).map(drop)
}

/// The user whom an account at a provider belongs to.
fn owner(write: &Transaction, identity: &NewIdentity) -> rusqlite::Result<Option<String>> {
    let sql = "SELECT user FROM identities WHERE provider = ? AND subject = ?";
    let found = write.query_row(sql, [&identity.provider, &identity.subject], |row| {
        row.get(0)
    });
    found.optional()
}

/// Replaces another account at the same provider. Returns false if this one
/// belongs to another user.
fn link_identity(
    write: &Transaction,
    id: &str,
    identity: &NewIdentity,
    now: i64,
) -> rusqlite::Result<bool> {
    if owner(write, identity)?.is_some_and(|owner| owner != id) {
        return Ok(false);
    }
    let sql = "DELETE FROM identities WHERE user = ? AND provider = ?";
    write.execute(sql, [id, &identity.provider])?;
    let sql =
        "INSERT INTO identities (provider, subject, user, email, created) VALUES (?, ?, ?, ?, ?)";
    let values = params![identity.provider, identity.subject, id, identity.email, now];
    write.execute(sql, values)?;
    Ok(true)
}

impl Users {
    pub(crate) fn new(reader: Connection, writer: Connection) -> Self {
        Self {
            reader: reader.into(),
            writer: writer.into(),
        }
    }

    fn read<T>(&self, read: impl FnOnce(&Connection) -> rusqlite::Result<T>) -> Result<T> {
        read(&self.reader.lock().unwrap()).map_err(text)
    }

    fn write<T>(&self, write: impl FnOnce(&Transaction) -> rusqlite::Result<T>) -> Result<T> {
        let mut connection = self.writer.lock().unwrap();
        let run = || {
            let behavior = TransactionBehavior::Immediate;
            let transaction = connection.transaction_with_behavior(behavior)?;
            let result = write(&transaction)?;
            transaction.commit()?;
            Ok(result)
        };
        run().map_err(text)
    }

    /// Whose session this is, and whether [`Self::touch`] should be called.
    pub fn find_session(&self, session: &Hash, now: i64) -> Result<Option<(User, bool)>> {
        self.read(|read| {
            let mut query = read.prepare_cached(
                "SELECT users.id, email, role, used FROM sessions JOIN users ON users.id = user
                 WHERE hash = ? AND used > ? AND sessions.created > ? AND NOT is_disabled",
            )?;
            let found = query.query_row(params![session, now - IDLE, now - LONGEST], |row| {
                Ok((user(row)?, row.get::<_, i64>(3)? <= now - EXACT))
            });
            found.optional()
        })
    }

    pub fn touch(&self, session: &Hash, now: i64) -> Result<()> {
        let sql = "UPDATE sessions SET used = ? WHERE hash = ?";
        self.write(|write| write.execute(sql, params![now, session]).map(drop))
    }

    /// Returns whether there is such a user, who is not disabled.
    pub fn add_session(&self, session: &NewSession, id: &str, now: i64) -> Result<bool> {
        self.write(|write| {
            let sql = "SELECT 1 FROM users WHERE id = ? AND NOT is_disabled";
            let is_there = write.query_row(sql, [id], |_| Ok(())).optional()?.is_some();
            if is_there {
                add_session(write, session, id, now)?;
            }
            Ok(is_there)
        })
    }

    pub fn end_session(&self, session: &Hash) -> Result<()> {
        let sql = "DELETE FROM sessions WHERE hash = ?";
        self.write(|write| write.execute(sql, [session]).map(drop))
    }

    /// For an operator. Replaces other links for the same address. If there is no
    /// user with it, using the link makes one with this role.
    pub fn add_link(&self, link: &Hash, email: &str, role: Option<&str>, ends: i64) -> Result<()> {
        self.write(|write| {
            let email = normalize(email);
            write.execute("DELETE FROM links WHERE email = ?", [&email])?;
            let sql =
                "INSERT INTO links (hash, email, role, ends, is_invitation) VALUES (?, ?, ?, ?, ?)";
            write
                .execute(sql, params![link, email, role, ends, role.is_some()])
                .map(drop)
        })
    }

    /// For somebody who only says what their address is. Leaves other links as they
    /// are, or strangers could end them. New users get `role`, or that of their
    /// invitation. Returns nothing if this person must not get a link.
    pub fn ask_for_link(
        &self,
        link: &Hash,
        email: &str,
        role: Option<&str>,
        now: i64,
        ends: i64,
    ) -> Result<Option<Wanted>> {
        self.write(|write| {
            let email = normalize(email);
            let sql = "SELECT is_disabled FROM users WHERE email = ?";
            let found = write.query_row(sql, [&email], |row| row.get::<_, bool>(0));
            let (wanted, role) = match found.optional()? {
                Some(true) => return Ok(None),
                Some(false) => (Wanted::Password, None),
                None => {
                    let sql =
                        "SELECT role FROM links WHERE email = ? AND ends > ? AND is_invitation";
                    let invited = write.query_row(sql, params![email, now], |row| row.get(0));
                    let role = invited.optional()?.or(role.map(String::from));
                    if role.is_none() {
                        return Ok(None);
                    }
                    (Wanted::Account, role)
                }
            };
            let sql =
                "INSERT INTO links (hash, email, role, ends, is_invitation) VALUES (?, ?, ?, ?, 0)";
            write.execute(sql, params![link, email, role, ends])?;
            Ok(Some(wanted))
        })
    }

    /// The address that a link is for. Does not use it up.
    pub fn find_link(&self, link: &Hash, now: i64) -> Result<Option<String>> {
        let sql = "SELECT email FROM links WHERE hash = ? AND ends > ?";
        self.read(|read| {
            let found = read.query_row(sql, params![link, now], |row| row.get(0));
            found.optional()
        })
    }

    /// Works once, and then ends other links for the same address, and all other
    /// sessions. `id` is for a new user. Signs in with `session`, and from now on
    /// as `entering` says.
    pub fn use_link(
        &self,
        link: &Hash,
        id: &str,
        entering: &Entering,
        session: &NewSession,
        now: i64,
    ) -> Result<Entry> {
        self.write(|write| {
            let sql = "SELECT email, role FROM links WHERE hash = ? AND ends > ?";
            let found = write.query_row(sql, params![link, now], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?))
            });
            let Some((email, role)) = found.optional()? else {
                return Ok(Entry::Refused);
            };
            let sql = "SELECT id, is_disabled FROM users WHERE email = ?";
            let found = write.query_row(sql, [&email], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, bool>(1)?))
            });
            let found = found.optional()?;
            let id = match (&found, &role) {
                (Some((known, false)), _) => known.clone(),
                (None, Some(_)) => id.to_string(),
                _ => return Ok(Entry::Refused),
            };
            if let Some(identity) = entering.identity
                && owner(write, identity)?.is_some_and(|owner| owner != id)
            {
                return Ok(Entry::Taken);
            }
            match (found, role) {
                (Some(_), _) => drop(sign_out(write, &email, entering.ends.tokens)?),
                (None, role) => {
                    write.execute("DELETE FROM links WHERE email = ?", [&email])?;
                    let sql = "INSERT INTO users (id, email, role, created) VALUES (?, ?, ?, ?)";
                    write.execute(sql, params![id, email, role, now])?;
                }
            }
            if entering.ends.identities {
                write.execute("DELETE FROM identities WHERE user = ?", [&id])?;
            }
            if entering.ends.passkeys {
                write.execute("DELETE FROM passkeys WHERE user = ?", [&id])?;
            }
            if entering.ends.agents {
                write.execute("DELETE FROM grants WHERE user = ?", [&id])?;
            }
            if let Some(password) = entering.password {
                let sql = "UPDATE users SET password = ? WHERE id = ?";
                write.execute(sql, [password, &id])?;
            }
            if let Some(identity) = entering.identity {
                link_identity(write, &id, identity, now)?;
            }
            add_session(write, session, &id, now)?;
            Ok(Entry::In)
        })
    }

    /// Signs in with an account at a provider. Without a user who has linked it, makes
    /// one with `id` and the role of an invitation, or else `role`, but only if
    /// the provider `vouches` for the address.
    pub fn sign_in_with(
        &self,
        identity: &NewIdentity,
        vouches: bool,
        id: &str,
        role: Option<&str>,
        session: &NewSession,
        now: i64,
    ) -> Result<Entry> {
        self.write(|write| {
            let sql = "SELECT users.id, is_disabled FROM identities JOIN users ON users.id = user
                 WHERE provider = ? AND subject = ?";
            let found = write.query_row(sql, [&identity.provider, &identity.subject], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, bool>(1)?))
            });
            if let Some((known, is_disabled)) = found.optional()? {
                if is_disabled {
                    return Ok(Entry::Refused);
                }
                let sql = "UPDATE identities SET email = ? WHERE provider = ? AND subject = ?";
                write.execute(
                    sql,
                    [&identity.email, &identity.provider, &identity.subject],
                )?;
                add_session(write, session, &known, now)?;
                return Ok(Entry::In);
            }
            if !vouches {
                return Ok(Entry::Unconfirmed);
            }
            let email = normalize(&identity.email);
            let sql = "SELECT 1 FROM users WHERE email = ?";
            if write
                .query_row(sql, [&email], |_| Ok(()))
                .optional()?
                .is_some()
            {
                return Ok(Entry::Exists);
            }
            let sql = "SELECT role FROM links WHERE email = ? AND ends > ? AND is_invitation";
            let invited = write.query_row(sql, params![email, now], |row| row.get(0));
            let Some(role) = invited.optional()?.or(role.map(String::from)) else {
                return Ok(Entry::NotInvited);
            };
            write.execute("DELETE FROM links WHERE email = ?", [&email])?;
            let sql = "INSERT INTO users (id, email, role, created) VALUES (?, ?, ?, ?)";
            write.execute(sql, params![id, email, role, now])?;
            link_identity(write, id, identity, now)?;
            add_session(write, session, id, now)?;
            Ok(Entry::In)
        })
    }

    /// For a user who is signed in. Replaces their account at the same provider.
    pub fn add_identity(&self, id: &str, identity: &NewIdentity, now: i64) -> Result<Entry> {
        self.write(|write| {
            let sql = "SELECT 1 FROM users WHERE id = ? AND NOT is_disabled";
            if write.query_row(sql, [id], |_| Ok(())).optional()?.is_none() {
                return Ok(Entry::Refused);
            }
            match link_identity(write, id, identity, now)? {
                true => Ok(Entry::In),
                false => Ok(Entry::Taken),
            }
        })
    }

    /// By provider.
    pub fn identities(&self, id: &str) -> Result<Vec<Linked>> {
        self.read(|read| {
            let sql = "SELECT provider, email FROM identities WHERE user = ? ORDER BY provider";
            let mut query = read.prepare(sql)?;
            let rows = query.query_map([id], |row| {
                Ok(Linked {
                    provider: row.get(0)?,
                    email: row.get(1)?,
                })
            })?;
            rows.collect()
        })
    }

    /// Returns `Taken` if an authenticator offers an id that is there already.
    pub fn add_passkey(&self, id: &str, passkey: &NewPasskey, now: i64) -> Result<Entry> {
        self.write(|write| {
            let sql = "SELECT 1 FROM users WHERE id = ? AND NOT is_disabled";
            if write.query_row(sql, [id], |_| Ok(())).optional()?.is_none() {
                return Ok(Entry::Refused);
            }
            let sql = "SELECT 1 FROM passkeys WHERE id = ?";
            if write.query_row(sql, [&passkey.id], |_| Ok(())).optional()?.is_some() {
                return Ok(Entry::Taken);
            }
            let sql =
                "INSERT INTO passkeys (id, user, key, count, name, created) VALUES (?, ?, ?, ?, ?, ?)";
            let values = params![passkey.id, id, passkey.key, passkey.count, passkey.name, now];
            write.execute(sql, values)?;
            Ok(Entry::In)
        })
    }

    /// Of a user who may sign in.
    pub fn find_passkey(&self, passkey: &[u8]) -> Result<Option<StoredPasskey>> {
        self.read(|read| {
            let sql =
                "SELECT users.id, email, role, key FROM passkeys JOIN users ON users.id = user
                 WHERE passkeys.id = ? AND NOT is_disabled";
            let found = read.query_row(sql, [passkey], |row| {
                Ok(StoredPasskey {
                    user: user(row)?,
                    key: row.get(3)?,
                })
            });
            found.optional()
        })
    }

    /// After its signature was checked. Refuses a count that is not higher than the
    /// last, which means that the passkey was copied, unless both are 0.
    pub fn sign_in_with_passkey(
        &self,
        passkey: &[u8],
        count: u32,
        session: &NewSession,
        now: i64,
    ) -> Result<Entry> {
        self.write(|write| {
            let sql = "SELECT users.id, count FROM passkeys JOIN users ON users.id = user
                 WHERE passkeys.id = ? AND NOT is_disabled";
            let found = write.query_row(sql, [passkey], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, u32>(1)?))
            });
            let Some((id, last)) = found.optional()? else {
                return Ok(Entry::Refused);
            };
            if (count != 0 || last != 0) && count <= last {
                return Ok(Entry::Taken);
            }
            let sql = "UPDATE passkeys SET count = ?, used = ? WHERE id = ?";
            write.execute(sql, params![count, now, passkey])?;
            add_session(write, session, &id, now)?;
            Ok(Entry::In)
        })
    }

    /// The newest first.
    pub fn passkeys(&self, id: &str) -> Result<Vec<Passkey>> {
        self.read(|read| {
            let mut query = read.prepare(
                "SELECT id, name, strftime('%Y-%m-%d', created, 'unixepoch'),
                 strftime('%Y-%m-%d %H:00 UTC', used, 'unixepoch') FROM passkeys
                 WHERE user = ? ORDER BY created DESC, id",
            )?;
            let rows = query.query_map([id], |row| {
                Ok(Passkey {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    created: row.get(2)?,
                    used: row.get(3)?,
                })
            })?;
            rows.collect()
        })
    }

    /// Of this user only.
    pub fn remove_passkey(&self, id: &str, passkey: &[u8]) -> Result<()> {
        let sql = "DELETE FROM passkeys WHERE user = ? AND id = ?";
        self.write(|write| write.execute(sql, params![id, passkey]).map(drop))
    }

    pub fn remove_identity(&self, id: &str, provider: &str) -> Result<()> {
        let sql = "DELETE FROM identities WHERE user = ? AND provider = ?";
        self.write(|write| write.execute(sql, [id, provider]).map(drop))
    }

    /// The id of a user who may sign in, and the hash of the password.
    pub fn find_password(&self, email: &str) -> Result<Option<(String, Option<String>)>> {
        let sql = "SELECT id, password FROM users WHERE email = ? AND NOT is_disabled";
        self.read(|read| {
            let found = read.query_row(sql, [normalize(email)], |row| {
                Ok((row.get(0)?, row.get(1)?))
            });
            found.optional()
        })
    }

    /// Returns whether it did, which takes the password that was just checked. It can
    /// have changed in the meantime, or the account.
    pub fn sign_in(
        &self,
        session: &NewSession,
        id: &str,
        password: &str,
        now: i64,
    ) -> Result<bool> {
        self.write(|write| {
            let sql = "SELECT 1 FROM users WHERE id = ? AND password = ? AND NOT is_disabled";
            let is_same = write
                .query_row(sql, [id, password], |_| Ok(()))
                .optional()?;
            if is_same.is_some() {
                add_session(write, session, id, now)?;
            }
            Ok(is_same.is_some())
        })
    }

    /// All sessions of this user but one.
    pub fn end_others(&self, id: &str, kept: &Hash) -> Result<()> {
        let sql = "DELETE FROM sessions WHERE user = ? AND hash <> ?";
        self.write(|write| write.execute(sql, params![id, kept]).map(drop))
    }

    /// Ends all links, and all sessions but this one.
    pub fn set_password(&self, id: &str, password: &str, kept: &Hash, ends: Ends) -> Result<()> {
        self.write(|write| {
            if ends.tokens {
                write.execute("DELETE FROM tokens WHERE user = ?", [id])?;
            }
            if ends.identities {
                write.execute("DELETE FROM identities WHERE user = ?", [id])?;
            }
            if ends.passkeys {
                write.execute("DELETE FROM passkeys WHERE user = ?", [id])?;
            }
            if ends.agents {
                write.execute("DELETE FROM grants WHERE user = ?", [id])?;
            }
            let sql = "UPDATE users SET password = ? WHERE id = ?";
            write.execute(sql, [password, id])?;
            let sql = "DELETE FROM sessions WHERE user = ? AND hash <> ?";
            write.execute(sql, params![id, kept])?;
            let sql = "DELETE FROM links WHERE email = (SELECT email FROM users WHERE id = ?)";
            write.execute(sql, [id]).map(drop)
        })
    }

    /// Sessions of anyone that were used after `since`, the last used first, at
    /// most `most` of them, and how many there are. Who, in which browser, and
    /// when, to the hour.
    pub fn active_sessions(
        &self,
        since: i64,
        now: i64,
        most: usize,
    ) -> Result<(u64, Vec<ActiveSession>)> {
        self.read(|read| {
            // Those that still work.
            let from = "FROM sessions JOIN users ON users.id = user
                WHERE used > max(?1, ?2) AND sessions.created > ?3 AND NOT is_disabled";
            let ends = params![since, now - IDLE, now - LONGEST];
            let count = format!("SELECT count(*) {from}");
            let total: i64 = read.query_row(&count, ends, |row| row.get(0))?;
            let mut query = read.prepare(&format!(
                "SELECT email, browser, strftime('%Y-%m-%d %H:00 UTC', used, 'unixepoch') {from}
                 ORDER BY used DESC, email, hash LIMIT {most}"
            ))?;
            let rows = query.query_map(ends, |row| {
                Ok(ActiveSession {
                    email: row.get(0)?,
                    browser: row.get(1)?,
                    used: row.get(2)?,
                })
            })?;
            Ok((total as u64, rows.collect::<rusqlite::Result<_>>()?))
        })
    }

    /// The last used first.
    pub fn sessions(&self, id: &str, now: i64) -> Result<Vec<Session>> {
        self.read(|read| {
            let mut query = read.prepare(
                "SELECT hash, browser, strftime('%Y-%m-%d %H:00 UTC', used, 'unixepoch') FROM sessions
                 WHERE user = ? AND used > ? AND created > ? ORDER BY used DESC, hash",
            )?;
            let rows = query.query_map(params![id, now - IDLE, now - LONGEST], |row| {
                Ok(Session {
                    hash: row.get(0)?,
                    browser: row.get(1)?,
                    used: row.get(2)?,
                })
            })?;
            rows.collect()
        })
    }

    /// Whether somebody has signed in since `time` to get it, and not only used it.
    pub fn is_newer(&self, session: &Hash, time: i64) -> Result<bool> {
        let sql = "SELECT created > ? FROM sessions WHERE hash = ?";
        self.read(|read| {
            let found = read.query_row(sql, params![time, session], |row| row.get(0));
            Ok(found.optional()?.unwrap_or(false))
        })
    }

    /// Returns whether there is such a user, who is not disabled.
    pub fn add_token(&self, token: &NewToken, id: &str, now: i64) -> Result<bool> {
        self.write(|write| {
            write.execute("DELETE FROM tokens WHERE ends <= ?", [now])?;
            let sql = "INSERT INTO tokens (hash, user, name, scopes, created, ends)
                 SELECT ?, id, ?, ?, ?, ? FROM users WHERE id = ? AND NOT is_disabled";
            let scopes = token.scopes.join(" ");
            let values = params![token.hash, token.name, scopes, now, token.ends, id];
            Ok(write.execute(sql, values)? > 0)
        })
    }

    /// Whose token this is, its scopes, and whether [`Self::touch_token`] should be
    /// called.
    pub fn find_token(&self, token: &Hash, now: i64) -> Result<Option<(User, Vec<String>, bool)>> {
        self.read(|read| {
            let mut query = read.prepare_cached(
                "SELECT users.id, email, role, scopes, used FROM tokens JOIN users ON users.id = user
                 WHERE hash = ? AND ends > ? AND NOT is_disabled",
            )?;
            let found = query.query_row(params![token, now], |row| {
                let used: Option<i64> = row.get(4)?;
                let is_stale = used.is_none_or(|used| used <= now - EXACT);
                Ok((user(row)?, scopes(&row.get::<_, String>(3)?), is_stale))
            });
            found.optional()
        })
    }

    pub fn touch_token(&self, token: &Hash, now: i64) -> Result<()> {
        let sql = "UPDATE tokens SET used = ? WHERE hash = ?";
        self.write(|write| write.execute(sql, params![now, token]).map(drop))
    }

    /// The newest first.
    pub fn tokens(&self, id: &str, now: i64) -> Result<Vec<Token>> {
        self.read(|read| {
            let mut query = read.prepare(
                "SELECT hash, name, scopes, strftime('%Y-%m-%d', ends, 'unixepoch'),
                 strftime('%Y-%m-%d %H:00 UTC', used, 'unixepoch') FROM tokens
                 WHERE user = ? AND ends > ? ORDER BY created DESC, name, hash",
            )?;
            let rows = query.query_map(params![id, now], |row| {
                Ok(Token {
                    hash: row.get(0)?,
                    name: row.get(1)?,
                    scopes: scopes(&row.get::<_, String>(2)?),
                    ends: row.get(3)?,
                    used: row.get(4)?,
                })
            })?;
            rows.collect()
        })
    }

    /// Of this user only, whatever the hash is.
    pub fn end_token_of(&self, id: &str, token: &Hash) -> Result<()> {
        let sql = "DELETE FROM tokens WHERE user = ? AND hash = ?";
        self.write(|write| write.execute(sql, params![id, token]).map(drop))
    }

    /// Of this user only, whatever the hash is.
    pub fn end_session_of(&self, id: &str, session: &Hash) -> Result<()> {
        let sql = "DELETE FROM sessions WHERE user = ? AND hash = ?";
        self.write(|write| write.execute(sql, params![id, session]).map(drop))
    }

    pub fn find(&self, email: &str) -> Result<Option<User>> {
        let sql = "SELECT id, email, role FROM users WHERE email = ?";
        self.read(|read| read.query_row(sql, [normalize(email)], user).optional())
    }

    pub fn find_by_id(&self, id: &str) -> Result<Option<User>> {
        let sql = "SELECT id, email, role FROM users WHERE id = ?";
        self.read(|read| read.query_row(sql, [id], user).optional())
    }

    pub fn is_disabled(&self, id: &str) -> Result<bool> {
        let sql = "SELECT 1 FROM users WHERE id = ? AND is_disabled";
        self.read(|read| Ok(read.query_row(sql, [id], |_| Ok(())).optional()?.is_some()))
    }

    /// With an id that is already known, such as during development. Changes the
    /// user if there is one with this id.
    pub fn put(&self, new: &User, now: i64) -> Result<()> {
        let sql = "INSERT INTO users (id, email, role, created) VALUES (?, ?, ?, ?)
             ON CONFLICT (id) DO UPDATE SET role = excluded.role";
        let values = params![new.id, normalize(&new.email), new.role, now];
        self.write(|write| write.execute(sql, values).map(drop))
    }

    /// Everyone, and those who are invited, by address.
    pub fn list(&self, now: i64) -> Result<Vec<Listed>> {
        self.read(|read| {
            let mut query = read.prepare(
                "SELECT email, role, is_disabled, NULL AS ends, EXISTS (
                     SELECT 1 FROM sessions WHERE user = id AND used > ?1 AND sessions.created > ?2
                 ) FROM users
                 UNION ALL
                 SELECT email, role, 0, strftime('%Y-%m-%d %H:%M UTC', ends, 'unixepoch'), 0
                 FROM links WHERE is_invitation AND ends > ?3 AND email NOT IN (SELECT email FROM users)
                 ORDER BY 1",
            )?;
            let rows = query.query_map([now - IDLE, now - LONGEST, now], |row| {
                let state = match (row.get(3)?, row.get(2)?, row.get(4)?) {
                    (Some(ends), ..) => State::Invited(ends),
                    (_, true, _) => State::Disabled,
                    (.., true) => State::SignedIn,
                    _ => State::SignedOut,
                };
                Ok(Listed {
                    email: row.get(0)?,
                    role: row.get(1)?,
                    state,
                })
            })?;
            rows.collect()
        })
    }

    /// This and the next ones return whether there is such a user. Each applies to
    /// the next request.
    /// Also changes the role a pending invitation gives.
    pub fn set_role(&self, email: &str, role: &str) -> Result<bool> {
        self.write(|write| {
            let email = normalize(email);
            let sql = "UPDATE users SET role = ? WHERE email = ?";
            let users = write.execute(sql, [role, &email])?;
            let sql = "UPDATE links SET role = ? WHERE email = ? AND is_invitation";
            let links = write.execute(sql, [role, &email])?;
            Ok(users + links > 0)
        })
    }

    /// Also ends links, which would let the person in again.
    pub fn sign_out(&self, email: &str, ends_tokens: bool) -> Result<bool> {
        self.write(|write| sign_out(write, &normalize(email), ends_tokens))
    }

    /// Ends everything that could let the user in again later.
    pub fn set_disabled(&self, email: &str, is_disabled: bool) -> Result<bool> {
        self.write(|write| {
            let email = normalize(email);
            if is_disabled {
                sign_out(write, &email, true)?;
                // Enabling the account again must not bring them back.
                let sql = "DELETE FROM grants WHERE user = (SELECT id FROM users WHERE email = ?)";
                write.execute(sql, [&email])?;
            }
            let sql = "UPDATE users SET is_disabled = ? WHERE email = ?";
            Ok(write.execute(sql, params![is_disabled, email])? > 0)
        })
    }

    /// Also takes back an invitation.
    pub fn delete(&self, email: &str) -> Result<bool> {
        self.write(|write| {
            let email = normalize(email);
            let links = write.execute("DELETE FROM links WHERE email = ?", [&email])?;
            let users = write.execute("DELETE FROM users WHERE email = ?", [&email])?;
            Ok(links + users > 0)
        })
    }
}

fn sign_out(write: &Transaction, email: &str, ends_tokens: bool) -> rusqlite::Result<bool> {
    let sql = "DELETE FROM sessions WHERE user = (SELECT id FROM users WHERE email = ?)";
    write.execute(sql, [email])?;
    if ends_tokens {
        let sql = "DELETE FROM tokens WHERE user = (SELECT id FROM users WHERE email = ?)";
        write.execute(sql, [email])?;
    }
    write.execute("DELETE FROM links WHERE email = ?", [email])?;
    let sql = "SELECT 1 FROM users WHERE email = ?";
    let found = write.query_row(sql, [email], |_| Ok(())).optional()?;
    Ok(found.is_some())
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;
    use crate::Folder;

    const NOW: i64 = 1_800_000_000;

    fn start() -> (TempDir, Users) {
        let parent = TempDir::new().unwrap();
        let users = Folder::new(parent.path()).users().unwrap();
        (parent, users)
    }

    fn who(users: &Users, session: u8, now: i64) -> Option<String> {
        let found = users.find_session(&[session; 32], now).unwrap();
        found.map(|(user, _)| user.id)
    }

    fn new(session: u8) -> NewSession {
        NewSession {
            hash: [session; 32],
            browser: "Firefox on Linux".into(),
        }
    }

    #[test]
    fn a_link_works_once_and_makes_the_user() {
        let (_parent, users) = start();
        let link = |link: u8, role, ends| {
            let add = users.add_link(&[link; 32], " Sam@A.example", role, ends);
            add.unwrap();
        };
        let use_link = |link: u8, id: &str, session: u8| {
            let password = format!("hash{link}");
            let entering = Entering {
                password: Some(&password),
                ..Entering::default()
            };
            let used = users.use_link(&[link; 32], id, &entering, &new(session), NOW);
            used.unwrap() == Entry::In
        };
        link(1, Some("staff"), NOW + 1);
        let email = users.find_link(&[1; 32], NOW).unwrap();
        assert_eq!(email.as_deref(), Some("sam@a.example"));
        assert!(users.find_link(&[1; 32], NOW + 1).unwrap().is_none());
        let invited = &users.list(NOW).unwrap()[0];
        assert!(matches!(&invited.state, State::Invited(ends) if ends == "2027-01-15 08:00 UTC"));
        assert!(users.set_role(&invited.email, "manager").unwrap());
        assert_eq!(users.list(NOW).unwrap()[0].role, "manager");
        // Another one takes its place.
        link(2, Some("staff"), NOW + 1);
        assert!(!use_link(1, "x", 1));
        assert!(use_link(2, "sam", 1));
        assert!(!use_link(2, "y", 2));
        assert_eq!(who(&users, 1, NOW).as_deref(), Some("sam"));
        assert_eq!(who(&users, 2, NOW), None);

        // The user stays the same from now on, with a new password.
        link(3, Some("customer"), NOW + 1);
        assert!(use_link(3, "z", 3));
        assert_eq!(who(&users, 3, NOW).as_deref(), Some("sam"));
        assert_eq!(who(&users, 1, NOW), None, "other sessions end");
        assert_eq!(users.find("SAM@a.example").unwrap().unwrap().role, "staff");
        let password = users.find_password("Sam@a.example").unwrap();
        assert_eq!(password, Some(("sam".into(), Some("hash3".into()))));
        link(4, None, NOW);
        assert!(!use_link(4, "z", 4), "it is too late");
        assert!(users.delete("sam@a.example").unwrap());
        assert!(!users.delete("sam@a.example").unwrap());
        assert_eq!(who(&users, 3, NOW), None);
        // This one is only for somebody who is there already.
        link(5, None, NOW + 1);
        assert!(!use_link(5, "z", 5));
        assert!(users.list(NOW).unwrap().is_empty());
    }

    #[test]
    fn tokens_end_with_everything_that_should_end_them() {
        let (_parent, users) = start();
        for id in ["a", "b"] {
            let user = User {
                id: id.into(),
                email: format!("{id}@a.example"),
                role: "staff".into(),
            };
            users.put(&user, NOW).unwrap();
        }
        let add = |token: u8, id: &str| {
            let token = NewToken {
                hash: [token; 32],
                name: format!("token {token}"),
                scopes: vec!["a:read".into(), "a:write".into()],
                ends: NOW + DAY,
            };
            users.add_token(&token, id, NOW).unwrap()
        };
        let find = |token: u8, now| users.find_token(&[token; 32], now).unwrap();
        assert!(add(1, "a") && add(2, "a") && add(3, "b") && !add(4, "c"));
        let (user, scopes, is_stale) = find(1, NOW).unwrap();
        assert_eq!((user.id.as_str(), is_stale), ("a", true));
        assert_eq!(scopes, ["a:read", "a:write"]);
        assert!(find(1, NOW + DAY).is_none() && find(9, NOW).is_none());
        users.touch_token(&[1; 32], NOW).unwrap();
        assert!(!find(1, NOW + 1).unwrap().2 && find(1, NOW + HOUR).unwrap().2);
        let all = users.tokens("a", NOW).unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].ends, "2027-01-16");
        assert_eq!(all[0].used.as_deref(), Some("2027-01-15 08:00 UTC"));
        assert_eq!(all[1].used, None);

        users.end_token_of("b", &[1; 32]).unwrap();
        assert!(find(1, NOW).is_some(), "it is not theirs");
        users.end_token_of("a", &[1; 32]).unwrap();
        assert!(find(1, NOW).is_none());
        // Only if somebody asks for it.
        users.sign_out("a@a.example", false).unwrap();
        users
            .set_password("a", "hash", &[0; 32], Ends::default())
            .unwrap();
        assert!(find(2, NOW).is_some());
        let ends = Ends {
            tokens: true,
            identities: false,
            passkeys: false,
            agents: false,
        };
        users.set_password("a", "hash", &[0; 32], ends).unwrap();
        assert!(find(2, NOW).is_none() && find(3, NOW).is_some());
        assert!(add(5, "a"));
        users
            .add_link(&[1; 32], "a@a.example", None, NOW + 1)
            .unwrap();
        let entering = Entering {
            ends,
            ..Entering::default()
        };
        let used = users.use_link(&[1; 32], "x", &entering, &new(1), NOW);
        assert_eq!(used.unwrap(), Entry::In);
        assert!(find(5, NOW).is_none());
        assert!(users.is_newer(&[1; 32], NOW - 1).unwrap());
        assert!(!users.is_newer(&[1; 32], NOW).unwrap());
        // Nothing comes back with the user.
        for is_disabled in [true, false] {
            users.set_disabled("b@a.example", is_disabled).unwrap();
            assert!(find(3, NOW).is_none());
        }
        assert!(add(6, "b"));
        users.delete("b@a.example").unwrap();
        assert!(find(6, NOW).is_none());
    }

    #[test]
    fn people_can_ask_for_links() {
        let (_parent, users) = start();
        let ask = |link: u8, email: &str, role| {
            let asked = users.ask_for_link(&[link; 32], email, role, NOW, NOW + HOUR);
            asked.unwrap()
        };
        let use_link = |link: u8, id: &str| {
            let entering = Entering {
                password: Some("hash"),
                ..Entering::default()
            };
            let used = users.use_link(&[link; 32], id, &entering, &new(link), NOW);
            used.unwrap() == Entry::In
        };
        assert_eq!(ask(1, "a@a.example", None), None);
        assert!(!use_link(1, "a"));
        assert_eq!(
            ask(2, "a@a.example", Some("customer")),
            Some(Wanted::Account)
        );
        assert!(
            users.list(NOW).unwrap().is_empty(),
            "nobody has invited them"
        );
        // Whoever else asks does not end the first link.
        assert_eq!(
            ask(3, "A@a.example", Some("customer")),
            Some(Wanted::Account)
        );
        assert!(use_link(2, "a"));
        assert!(!use_link(3, "a"), "both were for the same");
        assert_eq!(
            ask(4, "a@a.example", Some("customer")),
            Some(Wanted::Password)
        );
        users.set_disabled("a@a.example", true).unwrap();
        assert_eq!(ask(5, "a@a.example", Some("customer")), None);

        // An invitation stays as it is, and also counts for other links.
        let invited = [6; 32];
        users
            .add_link(&invited, "b@a.example", Some("staff"), NOW + DAY)
            .unwrap();
        assert_eq!(
            ask(7, "b@a.example", Some("customer")),
            Some(Wanted::Account)
        );
        assert!(users.find_link(&invited, NOW).unwrap().is_some());
        assert_eq!(users.list(NOW).unwrap().len(), 2);
        assert!(use_link(7, "b"));
        assert_eq!(users.find("b@a.example").unwrap().unwrap().role, "staff");
        assert!(users.find_link(&invited, NOW).unwrap().is_none());
    }

    fn identity(provider: &str, subject: &str, email: &str) -> NewIdentity {
        NewIdentity {
            provider: provider.into(),
            subject: subject.into(),
            email: email.into(),
        }
    }

    #[test]
    fn accounts_at_providers_are_never_linked_by_address_alone() {
        let (_parent, users) = start();
        let google = |subject: &str, email: &str| identity("https://g.example", subject, email);
        let sign_in = |identity: &NewIdentity, vouches, id: &str, role, session: u8| {
            let entry = users.sign_in_with(identity, vouches, id, role, &new(session), NOW);
            entry.unwrap()
        };
        // Only an address that the provider vouches for makes a user.
        let sam = google("1", "Sam@a.example");
        assert_eq!(
            sign_in(&sam, false, "x", Some("customer"), 1),
            Entry::Unconfirmed
        );
        assert_eq!(sign_in(&sam, true, "x", None, 1), Entry::NotInvited);
        assert_eq!(sign_in(&sam, true, "sam", Some("customer"), 1), Entry::In);
        assert_eq!(who(&users, 1, NOW).as_deref(), Some("sam"));
        assert_eq!(
            users.find("sam@a.example").unwrap().unwrap().role,
            "customer"
        );
        // From now on by its subject, whatever the address is.
        let moved = google("1", "sam@b.example");
        assert_eq!(sign_in(&moved, false, "y", None, 2), Entry::In);
        assert_eq!(who(&users, 2, NOW).as_deref(), Some("sam"));
        let linked = users.identities("sam").unwrap();
        assert_eq!(linked[0].email, "sam@b.example");
        // Another account with the address of a user does not get in.
        let other = google("2", "sam@a.example");
        assert_eq!(
            sign_in(&other, true, "z", Some("customer"), 3),
            Entry::Exists
        );
        assert_eq!(who(&users, 3, NOW), None);
        let other_provider = identity("https://h.example", "1", "sam@a.example");
        assert_eq!(
            sign_in(&other_provider, true, "z", Some("customer"), 3),
            Entry::Exists
        );

        // An invitation gives its role, and is used up.
        users
            .add_link(&[9; 32], "kim@a.example", Some("staff"), NOW + DAY)
            .unwrap();
        let kim = google("3", "kim@a.example");
        assert_eq!(sign_in(&kim, true, "kim", None, 4), Entry::In);
        assert_eq!(users.find("kim@a.example").unwrap().unwrap().role, "staff");
        assert!(users.find_link(&[9; 32], NOW).unwrap().is_none());

        // Adding one that belongs to somebody else changes nothing.
        assert_eq!(
            users.add_identity("kim", &moved, NOW).unwrap(),
            Entry::Taken
        );
        assert_eq!(
            users.add_identity("nobody", &other, NOW).unwrap(),
            Entry::Refused
        );
        assert_eq!(users.add_identity("kim", &other, NOW).unwrap(), Entry::In);
        // One for each provider: a second replaces the first.
        let again = google("4", "kim@c.example");
        assert_eq!(users.add_identity("kim", &again, NOW).unwrap(), Entry::In);
        assert_eq!(sign_in(&other, false, "z", None, 5), Entry::Unconfirmed);
        assert_eq!(sign_in(&again, false, "z", None, 5), Entry::In);
        assert_eq!(users.identities("kim").unwrap().len(), 1);
        users.remove_identity("kim", "https://g.example").unwrap();
        assert!(users.identities("kim").unwrap().is_empty());
        assert_eq!(sign_in(&again, false, "z", None, 6), Entry::Unconfirmed);

        // Disabled users stay out, and deleted ones take their accounts along.
        users.set_disabled("sam@a.example", true).unwrap();
        assert_eq!(sign_in(&moved, true, "x", None, 7), Entry::Refused);
        users.delete("sam@a.example").unwrap();
        assert_eq!(sign_in(&moved, false, "x", None, 7), Entry::Unconfirmed);
    }

    #[test]
    fn a_link_can_add_an_account_at_a_provider() {
        let (_parent, users) = start();
        let use_link = |link: u8, id: &str, entering: &Entering| {
            let used = users.use_link(&[link; 32], id, entering, &new(link), NOW);
            used.unwrap()
        };
        let acme = identity("https://acme.example", "a1", "whatever@acme.example");
        let with = |identity| Entering {
            identity: Some(identity),
            ..Entering::default()
        };
        // A new user, without a password.
        users
            .add_link(&[1; 32], "a@a.example", Some("staff"), NOW + 1)
            .unwrap();
        assert_eq!(use_link(1, "a", &with(&acme)), Entry::In);
        assert_eq!(
            users.find_password("a@a.example").unwrap(),
            Some(("a".into(), None))
        );
        let entry = users.sign_in_with(&acme, false, "x", None, &new(2), NOW);
        assert_eq!(entry.unwrap(), Entry::In);

        // Somebody else cannot take it with a link of their own.
        users
            .add_link(&[3; 32], "b@a.example", Some("staff"), NOW + 1)
            .unwrap();
        assert_eq!(use_link(3, "b", &with(&acme)), Entry::Taken);
        assert!(users.find("b@a.example").unwrap().is_none());
        assert!(
            users.find_link(&[3; 32], NOW).unwrap().is_some(),
            "still works"
        );

        // Whoever gets back in by email can remove what others may have linked.
        users
            .add_link(&[4; 32], "a@a.example", None, NOW + 1)
            .unwrap();
        let entering = Entering {
            password: Some("hash"),
            ends: Ends {
                tokens: false,
                identities: true,
                passkeys: false,
                agents: false,
            },
            ..Entering::default()
        };
        assert_eq!(use_link(4, "x", &entering), Entry::In);
        assert!(users.identities("a").unwrap().is_empty());
        assert_eq!(who(&users, 2, NOW), None, "other sessions end");
    }

    #[test]
    fn passkeys_belong_to_one_user_and_are_not_copied() {
        let (_parent, users) = start();
        for id in ["a", "b"] {
            let user = User {
                id: id.into(),
                email: format!("{id}@a.example"),
                role: "staff".into(),
            };
            users.put(&user, NOW).unwrap();
        }
        let passkey = |id: u8, count| NewPasskey {
            id: vec![id; 16],
            key: vec![9],
            count,
            name: "Chrome on Mac".into(),
        };
        assert_eq!(
            users.add_passkey("a", &passkey(1, 0), NOW).unwrap(),
            Entry::In
        );
        assert_eq!(
            users.add_passkey("b", &passkey(1, 0), NOW).unwrap(),
            Entry::Taken
        );
        assert_eq!(
            users.add_passkey("c", &passkey(2, 0), NOW).unwrap(),
            Entry::Refused
        );
        assert_eq!(
            users.add_passkey("b", &passkey(3, 5), NOW).unwrap(),
            Entry::In
        );
        let found = users.find_passkey(&[1; 16]).unwrap().unwrap();
        assert_eq!(
            (found.user.id.as_str(), found.key.as_slice()),
            ("a", &[9][..])
        );
        let sign_in = |id: u8, count, session: u8| {
            let entry = users.sign_in_with_passkey(&[id; 16], count, &new(session), NOW);
            entry.unwrap()
        };
        // Many always say 0.
        assert_eq!(sign_in(1, 0, 1), Entry::In);
        assert_eq!(sign_in(1, 0, 2), Entry::In);
        assert_eq!(who(&users, 2, NOW).as_deref(), Some("a"));
        // Others count, and a lower count means a copy.
        assert_eq!(sign_in(3, 5, 3), Entry::Taken);
        assert_eq!(sign_in(3, 6, 3), Entry::In);
        assert_eq!(sign_in(3, 6, 4), Entry::Taken);
        assert_eq!(who(&users, 4, NOW), None);
        let listed = users.passkeys("a").unwrap();
        assert_eq!(listed[0].used.as_deref(), Some("2027-01-15 08:00 UTC"));
        assert_eq!(listed[0].created, "2027-01-15");
        users.remove_passkey("b", &[1; 16]).unwrap();
        assert!(
            users.find_passkey(&[1; 16]).unwrap().is_some(),
            "it is not theirs"
        );
        users.set_disabled("a@a.example", true).unwrap();
        assert!(users.find_passkey(&[1; 16]).unwrap().is_none());
        assert_eq!(sign_in(1, 0, 5), Entry::Refused);
        users.set_disabled("a@a.example", false).unwrap();
        let ends = Ends {
            passkeys: true,
            ..Ends::default()
        };
        users.set_password("a", "hash", &[0; 32], ends).unwrap();
        assert!(users.passkeys("a").unwrap().is_empty());
        users.delete("b@a.example").unwrap();
        assert!(users.find_passkey(&[3; 16]).unwrap().is_none());
    }

    #[test]
    fn recent_sessions_of_everyone_are_counted() {
        let (_parent, users) = start();
        for (name, number) in [("a", 1), ("b", 2), ("c", 3)] {
            let user = User {
                id: name.into(),
                email: format!("{name}@a.example"),
                role: "staff".into(),
            };
            users.put(&user, NOW).unwrap();
            assert!(users.add_session(&new(number), name, NOW).unwrap());
        }
        users.touch(&[2; 32], NOW + 100).unwrap();
        users.set_disabled("c@a.example", true).unwrap();
        let (total, found) = users.active_sessions(NOW - 1, NOW + 200, 1).unwrap();
        assert_eq!(total, 2);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].email, "b@a.example");
        let (total, _) = users.active_sessions(NOW + 50, NOW + 200, 20).unwrap();
        assert_eq!(total, 1);
        let (total, _) = users.active_sessions(NOW - 1, NOW + LONGEST, 20).unwrap();
        assert_eq!(total, 0);
    }

    #[test]
    fn sessions_end() {
        let (_parent, users) = start();
        for name in ["a", "b"] {
            let user = User {
                id: name.into(),
                email: format!("{name}@a.example"),
                role: "staff".into(),
            };
            users.put(&user, NOW).unwrap();
        }
        let add = |session: u8, id: &str, now| users.add_session(&new(session), id, now).unwrap();
        assert!(add(1, "a", NOW) && add(2, "b", NOW) && !add(3, "c", NOW));
        let is_stale = |now| {
            users
                .find_session(&[1; 32], now)
                .unwrap()
                .map(|found| found.1)
        };
        assert_eq!(is_stale(NOW + HOUR - 1), Some(false));
        assert_eq!(is_stale(NOW + HOUR), Some(true));
        assert_eq!(is_stale(NOW + IDLE), None);
        for day in (20..90).step_by(20) {
            users.touch(&[1; 32], NOW + day * DAY).unwrap();
        }
        assert_eq!(is_stale(NOW + LONGEST - 1), Some(true));
        assert_eq!(is_stale(NOW + LONGEST), None);

        assert!(users.set_role("a@a.example", "customer").unwrap());
        assert_eq!(
            users.find_session(&[1; 32], NOW).unwrap().unwrap().0.role,
            "customer"
        );
        users.end_session(&[1; 32]).unwrap();
        assert_eq!(who(&users, 1, NOW), None);
        assert!(add(1, "a", NOW));
        users
            .add_link(&[1; 32], "a@a.example", None, NOW + 1)
            .unwrap();
        assert!(users.set_disabled("a@a.example", true).unwrap());
        assert_eq!(who(&users, 1, NOW), None);
        assert!(users.find_link(&[1; 32], NOW).unwrap().is_none());
        assert!(!add(1, "a", NOW));
        let states: Vec<_> = users
            .list(NOW)
            .unwrap()
            .into_iter()
            .map(|one| one.state)
            .collect();
        assert_eq!(states, [State::Disabled, State::SignedIn]);
        assert!(users.set_disabled("a@a.example", false).unwrap());
        assert!(add(1, "a", NOW));
        assert!(add(4, "a", NOW + HOUR) && add(5, "a", NOW + 2 * HOUR));
        let sessions = || {
            let all = users.sessions("a", NOW + 2 * HOUR).unwrap();
            all.iter().map(|one| one.hash[0]).collect::<Vec<_>>()
        };
        assert_eq!(sessions(), [5, 4, 1]);
        users.end_session_of("b", &[4; 32]).unwrap();
        assert_eq!(sessions().len(), 3, "it is not theirs");
        users.end_session_of("a", &[4; 32]).unwrap();
        assert_eq!(sessions(), [5, 1]);
        users
            .set_password("a", "hash", &[1; 32], Ends::default())
            .unwrap();
        assert_eq!(sessions(), [1]);
        for (password, expected) in [("old", false), ("hash", true)] {
            let signed_in = users.sign_in(&new(6), "a", password, NOW + 2 * HOUR);
            assert_eq!(signed_in.unwrap(), expected);
        }
        assert_eq!(sessions(), [6, 1]);
        users.end_others("a", &[1; 32]).unwrap();
        assert_eq!(sessions(), [1]);
        assert_eq!(who(&users, 2, NOW).as_deref(), Some("b"));
        assert!(users.sign_out("b@a.example", false).unwrap());
        assert_eq!(who(&users, 2, NOW), None);
        for found in [
            users.sign_out("c@a.example", true),
            users.set_disabled("c@a.example", true),
            users.set_role("c@a.example", "staff"),
        ] {
            assert_eq!(found, Ok(false));
        }
    }
}
