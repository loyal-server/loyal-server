//! What users let agents do, and the tokens that agents use. A grant is for one
//! agent of one user, and holds the permissions; tokens only point at it.

use rusqlite::{OptionalExtension, Transaction, params};

use super::{EXACT, HOUR, Hash, User, Users, scopes, user};
use crate::Result;

/// How long an access token works.
pub const ACCESS: i64 = HOUR;
/// How long a refresh token can be used again, while what its first use gave
/// is unused: the answer can have been lost on the way.
pub const GRACE: i64 = 60;
/// How long the server remembers a refresh token after its use, to notice a
/// second one.
const REMEMBERED: i64 = 30 * 24 * HOUR;

/// What a user agrees to.
pub struct NewGrant<'a> {
    /// Made by the caller, for a new grant. An older one keeps its own.
    pub id: &'a str,
    /// The address of the agent's metadata document.
    pub client: &'a str,
    /// What the document calls the agent.
    pub name: &'a str,
    pub scopes: &'a [String],
    pub ends: i64,
}

/// The authorization code that the agent gets for a grant.
pub struct NewCode {
    pub hash: Hash,
    /// PKCE's, as the agent sent it.
    pub challenge: String,
    /// Where the user's browser goes with it.
    pub redirect: String,
    pub ends: i64,
}

/// What the agent gets for a code or a refresh token.
pub struct NewPair {
    pub access: Hash,
    pub refresh: Hash,
}

/// What came of [`Users::connect`].
#[derive(Debug, PartialEq)]
pub struct Connected {
    pub id: String,
    /// The scopes before, if the user had connected this agent already.
    pub before: Option<Vec<String>>,
}

/// A grant, as the consent screen needs it.
#[derive(Debug, PartialEq)]
pub struct Grant {
    pub id: String,
    pub scopes: Vec<String>,
    pub ends: i64,
}

/// A grant, as its user sees it.
#[derive(Debug, PartialEq)]
pub struct ConnectedAgent {
    pub id: String,
    /// The address of the agent's document.
    pub client: String,
    pub name: String,
    pub scopes: Vec<String>,
    /// Days.
    pub created: String,
    pub ends: String,
    /// To the hour, if it was ever used.
    pub used: Option<String>,
}

/// A grant with its user, as operators see it.
#[derive(Debug, PartialEq)]
pub struct UserAgent {
    pub email: String,
    pub role: String,
    pub agent: ConnectedAgent,
}

/// What a code holds, to check before it is exchanged.
pub struct Code {
    pub challenge: String,
    pub redirect: String,
}

/// What an agent got.
#[derive(Debug, PartialEq)]
pub struct Issued {
    pub grant: String,
    pub scopes: Vec<String>,
    /// When the access token ends.
    pub access_ends: i64,
}

#[derive(Debug, PartialEq)]
pub enum Exchanged {
    Pair(Issued),
    /// Unknown, ended, for another agent, or the user is disabled.
    Refused,
    /// Was used before, so somebody else can have it. Every token of its grant
    /// has ended.
    Reused {
        grant: String,
    },
}

/// Whose access token this is.
#[derive(Debug, PartialEq)]
pub struct Agent {
    pub user: User,
    pub grant: String,
    pub client: String,
    pub scopes: Vec<String>,
}

/// What [`Users::revoke_agent_token`] ended.
#[derive(Debug, PartialEq)]
pub struct Revoked {
    pub user: String,
    pub grant: String,
    /// The whole grant ended, as with a refresh token.
    pub is_grant: bool,
}

fn end_tokens(write: &Transaction, grant: &str) -> rusqlite::Result<()> {
    write.execute("DELETE FROM agent_tokens WHERE grant_id = ?", [grant])?;
    write
        .execute("DELETE FROM agent_codes WHERE grant_id = ?", [grant])
        .map(drop)
}

/// Gives a new pair for a grant of a user who is not disabled.
fn add_pair(
    write: &Transaction,
    grant: &str,
    pair: &NewPair,
    now: i64,
) -> rusqlite::Result<Option<(i64, Issued)>> {
    let found = write
        .query_row(
            "SELECT scopes, grants.ends FROM grants JOIN users ON users.id = user
             WHERE grants.id = ? AND grants.ends > ? AND NOT is_disabled",
            params![grant, now],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)),
        )
        .optional()?;
    let Some((scopes_text, ends)) = found else {
        return Ok(None);
    };
    let number: i64 = write.query_row(
        "SELECT coalesce(max(pair), 0) + 1 FROM agent_tokens WHERE grant_id = ?",
        [grant],
        |row| row.get(0),
    )?;
    let access_ends = ends.min(now + ACCESS);
    let sql =
        "INSERT INTO agent_tokens (hash, grant_id, pair, is_refresh, ends) VALUES (?, ?, ?, ?, ?)";
    write.execute(sql, params![pair.access, grant, number, false, access_ends])?;
    write.execute(sql, params![pair.refresh, grant, number, true, ends])?;
    let issued = Issued {
        grant: grant.into(),
        scopes: scopes(&scopes_text),
        access_ends,
    };
    Ok(Some((number, issued)))
}

fn forget(write: &Transaction, now: i64) -> rusqlite::Result<()> {
    write.execute("DELETE FROM grants WHERE ends <= ?", [now])?;
    write.execute("DELETE FROM agent_codes WHERE ends <= ?", [now])?;
    write
        .execute(
            "DELETE FROM agent_tokens WHERE ends <= ? OR used <= ?",
            [now, now - REMEMBERED],
        )
        .map(drop)
}

impl Users {
    /// Makes or changes the grant of this user for this agent, and adds its code.
    /// Returns nothing if there is no such user, or the user is disabled.
    pub fn connect(
        &self,
        id: &str,
        grant: &NewGrant,
        code: &NewCode,
        now: i64,
    ) -> Result<Option<Connected>> {
        self.write(|write| {
            forget(write, now)?;
            let sql = "SELECT 1 FROM users WHERE id = ? AND NOT is_disabled";
            if write.query_row(sql, [id], |_| Ok(())).optional()?.is_none() {
                return Ok(None);
            }
            let sql = "SELECT id, scopes FROM grants WHERE user = ? AND client = ?";
            let found = write
                .query_row(sql, [id, grant.client], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })
                .optional()?;
            let new_scopes = grant.scopes.join(" ");
            let connected = match found {
                Some((kept, before)) => {
                    write.execute(
                        "UPDATE grants SET name = ?, scopes = ?, changed = ?, ends = ? WHERE id = ?",
                        params![grant.name, new_scopes, now, grant.ends, kept],
                    )?;
                    Connected {
                        id: kept,
                        before: Some(scopes(&before)),
                    }
                }
                None => {
                    write.execute(
                        "INSERT INTO grants (id, user, client, name, scopes, created, changed, ends)
                         VALUES (?, ?, ?, ?, ?, ?6, ?6, ?)",
                        params![grant.id, id, grant.client, grant.name, new_scopes, now, grant.ends],
                    )?;
                    Connected {
                        id: grant.id.into(),
                        before: None,
                    }
                }
            };
            write.execute(
                "INSERT INTO agent_codes (hash, grant_id, challenge, redirect, ends) VALUES (?, ?, ?, ?, ?)",
                params![code.hash, connected.id, code.challenge, code.redirect, code.ends.min(grant.ends)],
            )?;
            Ok(Some(connected))
        })
    }

    /// What the user has let this agent do, to show what it asks for in addition.
    /// Whose grant this is, and what its agent is called, if it is still there.
    pub fn grant_names(&self, grant: &str) -> Result<Option<(String, String)>> {
        let sql = "SELECT email, name FROM grants JOIN users ON users.id = user
             WHERE grants.id = ?";
        self.read(|read| {
            let found = read.query_row(sql, [grant], |row| Ok((row.get(0)?, row.get(1)?)));
            found.optional()
        })
    }

    pub fn find_grant(&self, id: &str, client: &str, now: i64) -> Result<Option<Grant>> {
        let sql = "SELECT id, scopes, ends FROM grants WHERE user = ? AND client = ? AND ends > ?";
        self.read(|read| {
            let found = read.query_row(sql, params![id, client, now], |row| {
                Ok(Grant {
                    id: row.get(0)?,
                    scopes: scopes(&row.get::<_, String>(1)?),
                    ends: row.get(2)?,
                })
            });
            found.optional()
        })
    }

    /// The newest first.
    pub fn connections(&self, id: &str, now: i64) -> Result<Vec<ConnectedAgent>> {
        self.read(|read| {
            let mut query = read.prepare(
                "SELECT id, client, name, scopes, strftime('%Y-%m-%d', created, 'unixepoch'),
                 strftime('%Y-%m-%d', ends, 'unixepoch'),
                 strftime('%Y-%m-%d %H:00 UTC', used, 'unixepoch')
                 FROM grants WHERE user = ? AND ends > ? ORDER BY created DESC, id",
            )?;
            let rows = query.query_map(params![id, now], |row| {
                Ok(ConnectedAgent {
                    id: row.get(0)?,
                    client: row.get(1)?,
                    name: row.get(2)?,
                    scopes: scopes(&row.get::<_, String>(3)?),
                    created: row.get(4)?,
                    ends: row.get(5)?,
                    used: row.get(6)?,
                })
            })?;
            rows.collect()
        })
    }

    /// Of every user, for operators: by email, then the newest first.
    pub fn every_connection(&self, now: i64) -> Result<Vec<UserAgent>> {
        self.read(|read| {
            let mut query = read.prepare(
                "SELECT grants.id, client, name, scopes,
                 strftime('%Y-%m-%d', grants.created, 'unixepoch'),
                 strftime('%Y-%m-%d', ends, 'unixepoch'),
                 strftime('%Y-%m-%d %H:00 UTC', used, 'unixepoch'), email, role
                 FROM grants JOIN users ON users.id = grants.user
                 WHERE ends > ? ORDER BY email, grants.created DESC, grants.id",
            )?;
            let rows = query.query_map([now], |row| {
                Ok(UserAgent {
                    email: row.get(7)?,
                    role: row.get(8)?,
                    agent: ConnectedAgent {
                        id: row.get(0)?,
                        client: row.get(1)?,
                        name: row.get(2)?,
                        scopes: scopes(&row.get::<_, String>(3)?),
                        created: row.get(4)?,
                        ends: row.get(5)?,
                        used: row.get(6)?,
                    },
                })
            })?;
            rows.collect()
        })
    }

    /// For operators: any user's. Returns the user's ID and the agent's address,
    /// if there was such a grant.
    pub fn end_grant(&self, grant: &str) -> Result<Option<(String, String)>> {
        self.write(|write| {
            let sql = "DELETE FROM grants WHERE id = ? RETURNING user, client";
            let found = write.query_row(sql, [grant], |row| Ok((row.get(0)?, row.get(1)?)));
            found.optional()
        })
    }

    /// Every agent of the user, by email. `None` if there is no such user.
    pub fn disconnect_all(&self, email: &str) -> Result<Option<usize>> {
        self.write(|write| {
            let sql = "SELECT id FROM users WHERE email = ?";
            let found: Option<String> =
                write.query_row(sql, [email], |row| row.get(0)).optional()?;
            let Some(id) = found else {
                return Ok(None);
            };
            Ok(Some(
                write.execute("DELETE FROM grants WHERE user = ?", [id])?,
            ))
        })
    }

    /// Of this user only. Without scopes left, the grant ends. Returns the scopes
    /// left, or nothing if there was no such grant.
    pub fn remove_scope(&self, id: &str, grant: &str, scope: &str) -> Result<Option<Vec<String>>> {
        self.write(|write| {
            let sql = "SELECT scopes FROM grants WHERE id = ? AND user = ?";
            let found = write.query_row(sql, [grant, id], |row| row.get::<_, String>(0));
            let Some(found) = found.optional()? else {
                return Ok(None);
            };
            let left: Vec<String> = scopes(&found)
                .into_iter()
                .filter(|one| one != scope)
                .collect();
            match left.is_empty() {
                true => drop(write.execute("DELETE FROM grants WHERE id = ?", [grant])?),
                false => {
                    let sql = "UPDATE grants SET scopes = ? WHERE id = ?";
                    write.execute(sql, [&left.join(" "), grant])?;
                }
            }
            Ok(Some(left))
        })
    }

    /// Of this user only. Returns its agent's address, if there was such a grant.
    pub fn disconnect(&self, id: &str, grant: &str) -> Result<Option<String>> {
        self.write(|write| {
            let sql = "DELETE FROM grants WHERE id = ? AND user = ? RETURNING client";
            let found = write.query_row(sql, [grant, id], |row| row.get(0));
            found.optional()
        })
    }

    /// Exchanges a code once, if `check` accepts it. A second use ends every token
    /// of its grant.
    pub fn use_code(
        &self,
        code: &Hash,
        client: &str,
        check: impl FnOnce(&Code) -> bool,
        pair: &NewPair,
        now: i64,
    ) -> Result<Exchanged> {
        self.write(|write| {
            let found = write
                .query_row(
                    "SELECT grant_id, challenge, redirect, is_used FROM agent_codes
                     JOIN grants ON grants.id = grant_id
                     WHERE hash = ? AND client = ? AND agent_codes.ends > ?",
                    params![code, client, now],
                    |row| {
                        let code = Code {
                            challenge: row.get(1)?,
                            redirect: row.get(2)?,
                        };
                        Ok((row.get::<_, String>(0)?, code, row.get::<_, bool>(3)?))
                    },
                )
                .optional()?;
            let Some((grant, found, is_used)) = found else {
                return Ok(Exchanged::Refused);
            };
            if is_used {
                end_tokens(write, &grant)?;
                return Ok(Exchanged::Reused { grant });
            }
            write.execute("UPDATE agent_codes SET is_used = 1 WHERE hash = ?", [code])?;
            if !check(&found) {
                return Ok(Exchanged::Refused);
            }
            Ok(match add_pair(write, &grant, pair, now)? {
                Some((_, issued)) => Exchanged::Pair(issued),
                None => Exchanged::Refused,
            })
        })
    }

    /// Replaces a refresh token. See [`GRACE`] for a second use; any other ends
    /// every token of the grant.
    pub fn refresh(
        &self,
        refresh: &Hash,
        client: &str,
        pair: &NewPair,
        now: i64,
    ) -> Result<Exchanged> {
        self.write(|write| {
            let found = write
                .query_row(
                    "SELECT grant_id, agent_tokens.used, gave FROM agent_tokens
                     JOIN grants ON grants.id = grant_id
                     WHERE hash = ? AND is_refresh AND client = ? AND agent_tokens.ends > ?",
                    params![refresh, client, now],
                    |row| {
                        let used: Option<i64> = row.get(1)?;
                        let gave: Option<i64> = row.get(2)?;
                        Ok((row.get::<_, String>(0)?, used.zip(gave)))
                    },
                )
                .optional()?;
            let Some((grant, used)) = found else {
                return Ok(Exchanged::Refused);
            };
            if let Some((used, gave)) = used {
                let sql = "SELECT 1 FROM agent_tokens WHERE grant_id = ? AND pair = ? AND used IS NOT NULL";
                let is_unused = write
                    .query_row(sql, params![grant, gave], |_| Ok(()))
                    .optional()?
                    .is_none();
                if now > used + GRACE || !is_unused {
                    end_tokens(write, &grant)?;
                    return Ok(Exchanged::Reused { grant });
                }
                let sql = "DELETE FROM agent_tokens WHERE grant_id = ? AND pair = ?";
                write.execute(sql, params![grant, gave])?;
            }
            let Some((number, issued)) = add_pair(write, &grant, pair, now)? else {
                return Ok(Exchanged::Refused);
            };
            // The first use stays the one that counts for the grace.
            write.execute(
                "UPDATE agent_tokens SET used = coalesce(used, ?), gave = ? WHERE hash = ?",
                params![now, number, refresh],
            )?;
            Ok(Exchanged::Pair(issued))
        })
    }

    /// Whose access token this is, and whether [`Self::touch_agent`] should be
    /// called. Nobody's if the user is disabled.
    pub fn find_agent(&self, access: &Hash, now: i64) -> Result<Option<(Agent, bool)>> {
        self.read(|read| {
            let mut query = read.prepare_cached(
                "SELECT users.id, email, role, grants.id, client, scopes, agent_tokens.used
                 FROM agent_tokens JOIN grants ON grants.id = grant_id
                 JOIN users ON users.id = grants.user
                 WHERE hash = ? AND NOT is_refresh AND agent_tokens.ends > ?2
                 AND grants.ends > ?2 AND NOT is_disabled",
            )?;
            let found = query.query_row(params![access, now], |row| {
                let used: Option<i64> = row.get(6)?;
                let agent = Agent {
                    user: user(row)?,
                    grant: row.get(3)?,
                    client: row.get(4)?,
                    scopes: scopes(&row.get::<_, String>(5)?),
                };
                Ok((agent, used.is_none_or(|used| used <= now - EXACT)))
            });
            found.optional()
        })
    }

    /// Notes a use of an access token, and of its grant.
    pub fn touch_agent(&self, access: &Hash, now: i64) -> Result<()> {
        self.write(|write| {
            let sql = "UPDATE agent_tokens SET used = ? WHERE hash = ? AND NOT is_refresh";
            write.execute(sql, params![now, access])?;
            let sql = "UPDATE grants SET used = ?
                 WHERE id = (SELECT grant_id FROM agent_tokens WHERE hash = ?)";
            write.execute(sql, params![now, access]).map(drop)
        })
    }

    /// Ends a token of this agent, whatever it is. A refresh token ends its grant,
    /// as when an agent disconnects.
    pub fn revoke_agent_token(&self, token: &Hash, client: &str) -> Result<Option<Revoked>> {
        self.write(|write| {
            let found = write
                .query_row(
                    "SELECT grants.user, grant_id, is_refresh FROM agent_tokens
                     JOIN grants ON grants.id = grant_id WHERE hash = ? AND client = ?",
                    params![token, client],
                    |row| {
                        Ok(Revoked {
                            user: row.get(0)?,
                            grant: row.get(1)?,
                            is_grant: row.get(2)?,
                        })
                    },
                )
                .optional()?;
            match &found {
                Some(revoked) if revoked.is_grant => {
                    end_tokens(write, &revoked.grant)?;
                    write.execute("DELETE FROM grants WHERE id = ?", [&revoked.grant])?;
                }
                Some(_) => drop(write.execute("DELETE FROM agent_tokens WHERE hash = ?", [token])?),
                None => {}
            }
            Ok(found)
        })
    }
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;
    use crate::Folder;

    const NOW: i64 = 1_800_000_000;
    const CLIENT: &str = "https://agent.example/client.json";

    fn start() -> (TempDir, Users) {
        let parent = TempDir::new().unwrap();
        let users = Folder::new(parent.path()).users().unwrap();
        for id in ["a", "b"] {
            let user = User {
                id: id.into(),
                email: format!("{id}@a.example"),
                role: "staff".into(),
            };
            users.put(&user, NOW).unwrap();
        }
        (parent, users)
    }

    fn connect(users: &Users, id: &str, scopes: &[&str], code: u8) -> Option<Connected> {
        let scopes: Vec<String> = scopes.iter().map(|&scope| scope.into()).collect();
        let grant = NewGrant {
            id: &format!("g-{id}-{code}"),
            client: CLIENT,
            name: "Agent",
            scopes: &scopes,
            ends: NOW + 90 * 24 * HOUR,
        };
        let code = NewCode {
            hash: [code; 32],
            challenge: "challenge".into(),
            redirect: "http://127.0.0.1:9/back".into(),
            ends: NOW + 60,
        };
        users.connect(id, &grant, &code, NOW).unwrap()
    }

    fn pair(byte: u8) -> NewPair {
        NewPair {
            access: [byte; 32],
            refresh: [byte + 100; 32],
        }
    }

    fn use_code(users: &Users, code: u8, pair_byte: u8) -> Exchanged {
        let check = |code: &Code| code.challenge == "challenge";
        let used = users.use_code(&[code; 32], CLIENT, check, &pair(pair_byte), NOW);
        used.unwrap()
    }

    fn is_valid(users: &Users, access: u8, now: i64) -> bool {
        users.find_agent(&[access; 32], now).unwrap().is_some()
    }

    #[test]
    fn a_code_works_once_for_its_agent() {
        let (_parent, users) = start();
        let connected = connect(&users, "a", &["shop:read"], 1).unwrap();
        assert_eq!(connected.before, None);
        assert!(connect(&users, "c", &["shop:read"], 2).is_none());
        let refused = users.use_code(
            &[1; 32],
            "https://other.example/c.json",
            |_| true,
            &pair(1),
            NOW,
        );
        assert_eq!(refused.unwrap(), Exchanged::Refused);

        let Exchanged::Pair(issued) = use_code(&users, 1, 1) else {
            panic!("no pair")
        };
        assert_eq!(issued.scopes, ["shop:read"]);
        assert_eq!(issued.access_ends, NOW + ACCESS);
        let (agent, is_stale) = users.find_agent(&[1; 32], NOW).unwrap().unwrap();
        assert_eq!(
            (agent.user.id.as_str(), agent.client.as_str()),
            ("a", CLIENT)
        );
        assert!(is_stale);
        assert!(
            !is_valid(&users, 101, NOW),
            "a refresh token is no access token"
        );
        assert!(!is_valid(&users, 1, NOW + ACCESS));

        // A second use ends what the first one gave.
        let grant = connected.id;
        assert_eq!(use_code(&users, 1, 2), Exchanged::Reused { grant });
        assert!(!is_valid(&users, 1, NOW));

        // A wrong verifier uses the code up.
        connect(&users, "a", &["shop:read"], 3).unwrap();
        let used = users.use_code(&[3; 32], CLIENT, |_| false, &pair(3), NOW);
        assert_eq!(used.unwrap(), Exchanged::Refused);
        assert!(!is_valid(&users, 3, NOW));
        assert!(matches!(use_code(&users, 3, 4), Exchanged::Reused { .. }));
    }

    #[test]
    fn asking_again_changes_the_same_grant() {
        let (_parent, users) = start();
        let first = connect(&users, "a", &["shop:read"], 1).unwrap();
        let again = connect(&users, "a", &["shop:read", "shop:write"], 2).unwrap();
        assert_eq!(again.id, first.id);
        assert_eq!(again.before, Some(vec!["shop:read".to_string()]));
        let grant = users.find_grant("a", CLIENT, NOW).unwrap().unwrap();
        assert_eq!(grant.scopes, ["shop:read", "shop:write"]);
        assert!(users.find_grant("b", CLIENT, NOW).unwrap().is_none());
        assert!(users.find_grant("a", CLIENT, grant.ends).unwrap().is_none());
    }

    #[test]
    fn a_refresh_token_is_replaced_at_each_use() {
        let (_parent, users) = start();
        let grant = connect(&users, "a", &["shop:read"], 1).unwrap().id;
        assert!(matches!(use_code(&users, 1, 1), Exchanged::Pair(_)));
        let refresh = |token: u8, gets: u8, now| {
            users
                .refresh(&[token; 32], CLIENT, &pair(gets), now)
                .unwrap()
        };
        assert!(matches!(refresh(101, 2, NOW + 10), Exchanged::Pair(_)));
        assert!(is_valid(&users, 2, NOW + 10));

        // The answer was lost: the same token again gets another pair.
        assert!(matches!(
            refresh(101, 3, NOW + 10 + GRACE),
            Exchanged::Pair(_)
        ));
        assert!(!is_valid(&users, 2, NOW + 10) && is_valid(&users, 3, NOW + 10));
        assert_eq!(refresh(102, 9, NOW + 20), Exchanged::Refused);

        // Once the new pair is used, a second use is somebody else.
        users.touch_agent(&[3; 32], NOW + 20).unwrap();
        let reused = Exchanged::Reused {
            grant: grant.clone(),
        };
        assert_eq!(refresh(101, 4, NOW + 30), reused);
        assert!(!is_valid(&users, 3, NOW + 30));
        assert_eq!(refresh(103, 5, NOW + 30), Exchanged::Refused);
        // The grant stays, so its user sees what happened.
        assert!(users.find_grant("a", CLIENT, NOW).unwrap().is_some());

        // Too late for the grace.
        connect(&users, "a", &["shop:read"], 6).unwrap();
        assert!(matches!(use_code(&users, 6, 6), Exchanged::Pair(_)));
        assert!(matches!(refresh(106, 7, NOW + 100), Exchanged::Pair(_)));
        assert_eq!(refresh(106, 8, NOW + 101 + GRACE), reused);
        assert!(!is_valid(&users, 7, NOW + 101));
    }

    #[test]
    fn tokens_end_with_their_user_or_grant() {
        let (_parent, users) = start();
        connect(&users, "a", &["shop:read"], 1).unwrap();
        assert!(matches!(use_code(&users, 1, 1), Exchanged::Pair(_)));
        users.set_disabled("a@a.example", true).unwrap();
        assert!(!is_valid(&users, 1, NOW));
        let refresh = users.refresh(&[101; 32], CLIENT, &pair(2), NOW).unwrap();
        assert_eq!(refresh, Exchanged::Refused);
        users.set_disabled("a@a.example", false).unwrap();
        assert!(!is_valid(&users, 1, NOW), "disabling ended the grant");
        assert!(users.connections("a", NOW).unwrap().is_empty());

        // An access token ends alone; a refresh token ends the grant.
        connect(&users, "a", &["shop:read"], 1).unwrap();
        assert!(matches!(use_code(&users, 1, 1), Exchanged::Pair(_)));
        assert!(
            users
                .revoke_agent_token(&[1; 32], "https://other.example/c")
                .unwrap()
                .is_none()
        );
        let revoked = users.revoke_agent_token(&[1; 32], CLIENT).unwrap().unwrap();
        assert!(!revoked.is_grant && !is_valid(&users, 1, NOW));
        let revoked = users
            .revoke_agent_token(&[101; 32], CLIENT)
            .unwrap()
            .unwrap();
        assert!(revoked.is_grant && revoked.user == "a");
        assert!(users.find_grant("a", CLIENT, NOW).unwrap().is_none());

        connect(&users, "b", &["shop:read"], 2).unwrap();
        assert!(matches!(use_code(&users, 2, 2), Exchanged::Pair(_)));
        assert!(users.delete("b@a.example").unwrap());
        assert!(!is_valid(&users, 2, NOW));
    }

    #[test]
    fn users_see_change_and_end_their_grants() {
        let (_parent, users) = start();
        let first = connect(&users, "a", &["shop:read", "shop:write"], 1)
            .unwrap()
            .id;
        assert!(matches!(use_code(&users, 1, 1), Exchanged::Pair(_)));
        let listed = users.connections("a", NOW).unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(
            (listed[0].name.as_str(), listed[0].client.as_str()),
            ("Agent", CLIENT)
        );
        assert_eq!(
            (listed[0].created.as_str(), listed[0].used.as_deref()),
            ("2027-01-15", None)
        );
        users.touch_agent(&[1; 32], NOW).unwrap();
        let used = users.connections("a", NOW).unwrap()[0].used.clone();
        assert_eq!(used.as_deref(), Some("2027-01-15 08:00 UTC"));
        assert!(users.connections("b", NOW).unwrap().is_empty());

        // Only the user's own, and the last scope ends it.
        assert_eq!(users.remove_scope("b", &first, "shop:write").unwrap(), None);
        let left = users.remove_scope("a", &first, "shop:write").unwrap();
        assert_eq!(left, Some(vec!["shop:read".to_string()]));
        let (agent, _) = users.find_agent(&[1; 32], NOW).unwrap().unwrap();
        assert_eq!(
            agent.scopes,
            ["shop:read"],
            "the token has what the grant has"
        );
        assert_eq!(
            users.remove_scope("a", &first, "shop:read").unwrap(),
            Some(vec![])
        );
        assert!(!is_valid(&users, 1, NOW) && users.connections("a", NOW).unwrap().is_empty());

        let second = connect(&users, "a", &["shop:read"], 2).unwrap().id;
        assert_eq!(users.disconnect("b", &second).unwrap(), None);
        assert_eq!(
            users.disconnect("a", &second).unwrap().as_deref(),
            Some(CLIENT)
        );
        assert_eq!(users.disconnect("a", &second).unwrap(), None);

        // A new password can end them too.
        connect(&users, "a", &["shop:read"], 3).unwrap();
        assert!(matches!(use_code(&users, 3, 3), Exchanged::Pair(_)));
        let mut ends = crate::Ends::default();
        users.set_password("a", "hash", &[9; 32], ends).unwrap();
        assert!(is_valid(&users, 3, NOW));
        ends.agents = true;
        users.set_password("a", "hash", &[9; 32], ends).unwrap();
        assert!(!is_valid(&users, 3, NOW) && users.connections("a", NOW).unwrap().is_empty());
    }

    #[test]
    fn operators_see_and_end_every_grant() {
        let (_parent, users) = start();
        let theirs = connect(&users, "b", &["shop:read"], 2).unwrap().id;
        connect(&users, "a", &["shop:read", "shop:write"], 1).unwrap();
        assert!(matches!(use_code(&users, 1, 1), Exchanged::Pair(_)));
        let every = users.every_connection(NOW).unwrap();
        let shown: Vec<_> = every
            .iter()
            .map(|one| {
                (
                    one.email.as_str(),
                    one.role.as_str(),
                    one.agent.scopes.len(),
                )
            })
            .collect();
        assert_eq!(
            shown,
            [("a@a.example", "staff", 2), ("b@a.example", "staff", 1)]
        );
        assert!(
            users
                .every_connection(NOW + 91 * 24 * HOUR)
                .unwrap()
                .is_empty()
        );

        assert_eq!(
            users.end_grant(&theirs).unwrap(),
            Some(("b".to_string(), CLIENT.to_string()))
        );
        assert_eq!(users.end_grant(&theirs).unwrap(), None);

        assert_eq!(users.disconnect_all("c@a.example").unwrap(), None);
        assert_eq!(users.disconnect_all("a@a.example").unwrap(), Some(1));
        assert!(!is_valid(&users, 1, NOW));
        assert_eq!(users.disconnect_all("a@a.example").unwrap(), Some(0));
        assert!(users.every_connection(NOW).unwrap().is_empty());
    }
}
