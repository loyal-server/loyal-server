//! Users, their sessions and API tokens, and the links that let people in. Whoever calls this
//! makes the random values. Only their hashes are stored, so that a copy of the
//! data lets nobody in.

use std::sync::Mutex;

use rusqlite::{Connection, OptionalExtension, Row, Transaction, TransactionBehavior, params};
use serde::Serialize;

use crate::{Result, text};

pub type Hash = [u8; 32];

const HOUR: i64 = 60 * 60;
const DAY: i64 = 24 * HOUR;
/// Seconds without use after which a session ends, and after which it ends anyway.
const IDLE: i64 = 30 * DAY;
pub const LONGEST: i64 = 90 * DAY;
/// Use is written down only this often, since every write costs something.
const EXACT: i64 = HOUR;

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
    /// sessions. `id` is for a new user. Returns whether `session` now belongs to
    /// somebody.
    pub fn use_link(
        &self,
        link: &Hash,
        id: &str,
        password: &str,
        session: &NewSession,
        now: i64,
        ends_tokens: bool,
    ) -> Result<bool> {
        self.write(|write| {
            let sql = "SELECT email, role FROM links WHERE hash = ? AND ends > ?";
            let found = write.query_row(sql, params![link, now], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?))
            });
            let Some((email, role)) = found.optional()? else {
                return Ok(false);
            };
            let sql = "SELECT is_disabled FROM users WHERE email = ?";
            let found = write.query_row(sql, [&email], |row| row.get::<_, bool>(0));
            match (found.optional()?, role) {
                (Some(false), _) => drop(sign_out(write, &email, ends_tokens)?),
                (None, Some(role)) => {
                    write.execute("DELETE FROM links WHERE email = ?", [&email])?;
                    let sql = "INSERT INTO users (id, email, role, created) VALUES (?, ?, ?, ?)";
                    write.execute(sql, params![id, email, role, now])?;
                }
                (Some(true), _) | (None, None) => return Ok(false),
            }
            let sql = "UPDATE users SET password = ? WHERE email = ? RETURNING id";
            let id: String = write.query_row(sql, [password, &email], |row| row.get(0))?;
            add_session(write, session, &id, now)?;
            Ok(true)
        })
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
    pub fn set_password(
        &self,
        id: &str,
        password: &str,
        kept: &Hash,
        ends_tokens: bool,
    ) -> Result<()> {
        self.write(|write| {
            if ends_tokens {
                write.execute("DELETE FROM tokens WHERE user = ?", [id])?;
            }
            let sql = "UPDATE users SET password = ? WHERE id = ?";
            write.execute(sql, [password, id])?;
            let sql = "DELETE FROM sessions WHERE user = ? AND hash <> ?";
            write.execute(sql, params![id, kept])?;
            let sql = "DELETE FROM links WHERE email = (SELECT email FROM users WHERE id = ?)";
            write.execute(sql, [id]).map(drop)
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
    pub fn set_role(&self, email: &str, role: &str) -> Result<bool> {
        let sql = "UPDATE users SET role = ? WHERE email = ?";
        self.write(|write| Ok(write.execute(sql, [role, &normalize(email)])? > 0))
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
            let used = users.use_link(
                &[link; 32],
                id,
                &format!("hash{link}"),
                &new(session),
                NOW,
                false,
            );
            used.unwrap()
        };
        link(1, Some("staff"), NOW + 1);
        let email = users.find_link(&[1; 32], NOW).unwrap();
        assert_eq!(email.as_deref(), Some("sam@a.example"));
        assert!(users.find_link(&[1; 32], NOW + 1).unwrap().is_none());
        let invited = &users.list(NOW).unwrap()[0];
        assert!(matches!(&invited.state, State::Invited(ends) if ends == "2027-01-15 08:00 UTC"));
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
        users.set_password("a", "hash", &[0; 32], false).unwrap();
        assert!(find(2, NOW).is_some());
        users.set_password("a", "hash", &[0; 32], true).unwrap();
        assert!(find(2, NOW).is_none() && find(3, NOW).is_some());
        assert!(add(5, "a"));
        users
            .add_link(&[1; 32], "a@a.example", None, NOW + 1)
            .unwrap();
        assert!(
            users
                .use_link(&[1; 32], "x", "", &new(1), NOW, true)
                .unwrap()
        );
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
            let used = users.use_link(&[link; 32], id, "hash", &new(link), NOW, false);
            used.unwrap()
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
        users.set_password("a", "hash", &[1; 32], false).unwrap();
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
