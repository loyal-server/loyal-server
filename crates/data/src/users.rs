//! Users, their sessions, and the links that let people in. Whoever calls this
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

fn add_session(write: &Transaction, session: &Hash, id: &str, now: i64) -> rusqlite::Result<()> {
    write.execute(
        "DELETE FROM sessions WHERE used <= ? OR created <= ?",
        [now - IDLE, now - LONGEST],
    )?;
    write.execute("DELETE FROM links WHERE ends <= ?", [now])?;
    let sql = "INSERT INTO sessions (hash, user, created, used) VALUES (?, ?, ?3, ?3)";
    write.execute(sql, params![session, id, now]).map(drop)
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
    pub fn add_session(&self, session: &Hash, id: &str, now: i64) -> Result<bool> {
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

    /// Replaces other links for the same address. If there is no user with it, using
    /// the link makes one with this role.
    pub fn add_link(&self, link: &Hash, email: &str, role: Option<&str>, ends: i64) -> Result<()> {
        self.write(|write| {
            let email = normalize(email);
            write.execute("DELETE FROM links WHERE email = ?", [&email])?;
            let sql = "INSERT INTO links (hash, email, role, ends) VALUES (?, ?, ?, ?)";
            write
                .execute(sql, params![link, email, role, ends])
                .map(drop)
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

    /// Works once for each link. `id` is for a new user. Returns whether `session`
    /// now belongs to somebody.
    pub fn use_link(&self, link: &Hash, id: &str, session: &Hash, now: i64) -> Result<bool> {
        self.write(|write| {
            let sql = "DELETE FROM links WHERE hash = ? AND ends > ? RETURNING email, role";
            let found = write.query_row(sql, params![link, now], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?))
            });
            let Some((email, role)) = found.optional()? else {
                return Ok(false);
            };
            let sql = "SELECT id, is_disabled FROM users WHERE email = ?";
            let found = write.query_row(sql, [&email], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, bool>(1)?))
            });
            let id = match (found.optional()?, role) {
                (Some((id, false)), _) => id,
                (None, Some(role)) => {
                    let sql = "INSERT INTO users (id, email, role, created) VALUES (?, ?, ?, ?)";
                    write.execute(sql, params![id, email, role, now])?;
                    id.into()
                }
                (Some((_, true)), _) | (None, None) => return Ok(false),
            };
            add_session(write, session, &id, now)?;
            Ok(true)
        })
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
                 FROM links WHERE role IS NOT NULL AND ends > ?3 AND email NOT IN (SELECT email FROM users)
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
    pub fn sign_out(&self, email: &str) -> Result<bool> {
        self.write(|write| sign_out(write, &normalize(email)))
    }

    pub fn set_disabled(&self, email: &str, is_disabled: bool) -> Result<bool> {
        self.write(|write| {
            let email = normalize(email);
            if is_disabled {
                sign_out(write, &email)?;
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

fn sign_out(write: &Transaction, email: &str) -> rusqlite::Result<bool> {
    let sql = "DELETE FROM sessions WHERE user = (SELECT id FROM users WHERE email = ?)";
    write.execute(sql, [email])?;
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

    #[test]
    fn a_link_works_once_and_makes_the_user() {
        let (_parent, users) = start();
        let link = |link: u8, role, ends| {
            users
                .add_link(&[link; 32], " Sam@A.example", role, ends)
                .unwrap();
        };
        let use_link = |link: u8, id: &str, session: u8| {
            users
                .use_link(&[link; 32], id, &[session; 32], NOW)
                .unwrap()
        };
        link(1, Some("staff"), NOW + 1);
        assert_eq!(
            users.find_link(&[1; 32], NOW).unwrap().as_deref(),
            Some("sam@a.example")
        );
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

        // The user stays the same from now on.
        link(3, Some("customer"), NOW + 1);
        assert!(use_link(3, "z", 3));
        assert_eq!(who(&users, 3, NOW).as_deref(), Some("sam"));
        assert_eq!(users.find("SAM@a.example").unwrap().unwrap().role, "staff");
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
        let add = |session: u8, id: &str, now| users.add_session(&[session; 32], id, now).unwrap();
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
        assert!(users.sign_out("b@a.example").unwrap());
        assert_eq!(who(&users, 2, NOW), None);
        for found in [
            users.sign_out("c@a.example"),
            users.set_disabled("c@a.example", true),
            users.set_role("c@a.example", "staff"),
        ] {
            assert_eq!(found, Ok(false));
        }
    }
}
