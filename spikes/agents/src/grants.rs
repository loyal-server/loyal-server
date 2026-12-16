//! What each user lets each agent do. Tokens point at a grant and carry no
//! rights themselves, so a change to the grant applies to the next call.

use std::collections::{BTreeSet, HashMap};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

pub type Scopes = BTreeSet<String>;

pub struct Grant {
    pub id: u64,
    pub user: String,
    pub client_id: String,
    pub client_name: String,
    pub scopes: Scopes,
    pub ends: Instant,
    /// Newest last.
    pub activity: Vec<(String, &'static str)>,
}

pub struct Code {
    pub grant: u64,
    pub client_id: String,
    pub redirect: String,
    pub challenge: String,
    made: Instant,
}

struct Access {
    grant: u64,
    ends: Instant,
}

struct Refresh {
    grant: u64,
    client_id: String,
    /// Which sign-in it came from. Copies of a stolen token share it.
    family: u64,
    used: bool,
}

pub struct Tokens {
    pub access: String,
    pub refresh: String,
}

/// All of it in memory. Secrets are kept only as hashes.
#[derive(Default)]
pub struct Grants {
    next: u64,
    grants: HashMap<u64, Grant>,
    codes: HashMap<String, (Code, Option<u64>)>,
    access: HashMap<String, (Access, u64)>,
    refresh: HashMap<String, Refresh>,
}

pub fn secret() -> String {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).unwrap();
    hex(&bytes)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn hash(secret: &str) -> String {
    hex(&Sha256::digest(secret))
}

/// PKCE: only the program that started the sign-in knows the verifier.
fn challenge(verifier: &str) -> String {
    const DIGITS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let digest = Sha256::digest(verifier);
    let mut out = String::new();
    for part in digest.chunks(3) {
        let bits =
            part.iter().fold(0, |bits, byte| bits << 8 | *byte as u32) << (8 * (3 - part.len()));
        for place in 0..=part.len() {
            out.push(DIGITS[(bits >> (18 - 6 * place) & 63) as usize] as char);
        }
    }
    out
}

impl Grants {
    fn id(&mut self) -> u64 {
        self.next += 1;
        self.next
    }

    pub fn of_user(&self, user: &str) -> Vec<&Grant> {
        let mut found: Vec<_> = self
            .grants
            .values()
            .filter(|grant| grant.user == user)
            .collect();
        found.sort_by_key(|grant| grant.id);
        found
    }

    pub fn current(&self, user: &str, client_id: &str) -> Option<&Grant> {
        self.grants.values().find(|grant| {
            grant.user == user && grant.client_id == client_id && grant.ends > Instant::now()
        })
    }

    /// Saves the user's choice and gives a one-time code for it. One grant per
    /// user and agent, so connecting again changes the existing grant.
    pub fn allow(&mut self, grant: Grant, redirect: &str, challenge: &str) -> String {
        let client_id = grant.client_id.clone();
        let old = self
            .grants
            .values()
            .find(|old| old.user == grant.user && old.client_id == client_id);
        let id = match old.map(|old| old.id) {
            Some(id) => {
                let old = self.grants.get_mut(&id).unwrap();
                (old.scopes, old.ends, old.client_name) =
                    (grant.scopes, grant.ends, grant.client_name);
                id
            }
            None => {
                let id = self.id();
                self.grants.insert(id, Grant { id, ..grant });
                id
            }
        };
        let code = secret();
        let made = Instant::now();
        self.codes
            .retain(|_, (code, _)| code.made.elapsed() < Duration::from_secs(600));
        let entry = Code {
            grant: id,
            client_id,
            redirect: redirect.into(),
            challenge: challenge.into(),
            made,
        };
        self.codes.insert(hash(&code), (entry, None));
        code
    }

    pub fn use_code(
        &mut self,
        code: &str,
        client_id: &str,
        redirect: &str,
        verifier: &str,
        life: Duration,
    ) -> Result<(Tokens, &Grant), &'static str> {
        let family = self.id();
        let (code, used) = self.codes.get_mut(&hash(code)).ok_or("unknown code")?;
        if let Some(family) = *used {
            // Somebody has a copy. Nobody keeps what it gave.
            self.end_family(family);
            return Err("code already used");
        }
        if code.made.elapsed() > Duration::from_secs(60) {
            return Err("code expired");
        }
        if code.client_id != client_id
            || code.redirect != redirect
            || code.challenge != challenge(verifier)
        {
            return Err("code was given to another agent");
        }
        *used = Some(family);
        let grant = code.grant;
        self.issue(grant, family, client_id, life)
    }

    pub fn use_refresh(
        &mut self,
        token: &str,
        client_id: &str,
        life: Duration,
    ) -> Result<(Tokens, &Grant), &'static str> {
        let refresh = self.refresh.get_mut(&hash(token)).ok_or("unknown token")?;
        let (grant, family) = (refresh.grant, refresh.family);
        if refresh.client_id != client_id {
            return Err("token was given to another agent");
        }
        if std::mem::replace(&mut refresh.used, true) {
            self.end_family(family);
            return Err("token already used");
        }
        self.issue(grant, family, client_id, life)
    }

    fn issue(
        &mut self,
        grant: u64,
        family: u64,
        client_id: &str,
        life: Duration,
    ) -> Result<(Tokens, &Grant), &'static str> {
        let now = Instant::now();
        let found = self
            .grants
            .get(&grant)
            .filter(|grant| grant.ends > now)
            .ok_or("access has ended")?;
        let tokens = Tokens {
            access: secret(),
            refresh: secret(),
        };
        self.access.retain(|_, (access, _)| access.ends > now);
        self.access.insert(
            hash(&tokens.access),
            (
                Access {
                    grant,
                    ends: now + life,
                },
                family,
            ),
        );
        let refresh = Refresh {
            grant,
            client_id: client_id.into(),
            family,
            used: false,
        };
        self.refresh.insert(hash(&tokens.refresh), refresh);
        Ok((tokens, found))
    }

    fn end_family(&mut self, family: u64) {
        self.access.retain(|_, (_, from)| *from != family);
        self.refresh.retain(|_, refresh| refresh.family != family);
    }

    pub fn revoke(&mut self, token: &str) {
        let token = hash(token);
        let family = self.refresh.get(&token).map(|refresh| refresh.family);
        if let Some(family) = family.or(self.access.get(&token).map(|(_, family)| *family)) {
            self.end_family(family);
        }
    }

    /// The grant behind an access token, if both are still good.
    pub fn check(&mut self, token: &str) -> Option<&mut Grant> {
        let now = Instant::now();
        let (access, _) = self
            .access
            .get(&hash(token))
            .filter(|(access, _)| access.ends > now)?;
        self.grants
            .get_mut(&access.grant)
            .filter(|grant| grant.ends > now)
    }

    pub fn remove_scope(&mut self, user: &str, id: u64, scope: &str) {
        if let Some(grant) = self.grants.get_mut(&id).filter(|grant| grant.user == user) {
            grant.scopes.remove(scope);
        }
    }

    pub fn disconnect(&mut self, user: &str, id: u64) {
        if self.grants.get(&id).is_some_and(|grant| grant.user == user) {
            self.grants.remove(&id);
            self.access.retain(|_, (access, _)| access.grant != id);
            self.refresh.retain(|_, refresh| refresh.grant != id);
            self.codes.retain(|_, (code, _)| code.grant != id);
        }
    }
}

#[test]
fn pkce_matches_the_example_in_rfc_7636() {
    let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
    assert_eq!(
        challenge(verifier),
        "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
    );
}
