//! Admins sign in with passkeys only. A one-time code lets them make the first,
//! or another after losing theirs.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use app_data::Hash;
use app_data::admins::{self, Admin, Admins, Joined, NewPasskey, Role};
use app_data::audit::{Actor, Audit, NewEntry};
use aws_lc_rs::rand;
use axum::body::Body;
use axum::http::header;
use axum::http::{Method, Response, StatusCode};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Answer, Asked, Boxed, Dashboard, Gate};
use crate::auth::pages::browser;
use crate::auth::webauthn::{
    ALGORITHMS, Expected, challenge_of, check_new, check_use, decode, encode,
};
use crate::auth::{cookie_value, hash, new_id, now, secret};
use crate::http::{error, json_response, not_found, wrong_method};
use crate::log::{log, log_error, log_warn};

/// How long the browser and the person have to answer a challenge.
const TIME: Duration = Duration::from_secs(5 * 60);
const MOST_ASKED: usize = 1000;
/// Wrong codes and refused passkeys, from everyone together, since all come
/// through the same tunnel.
const MOST_FAILURES: u32 = 10;
const FAILURE_TIME: Duration = Duration::from_secs(60);
/// Crockford's base 32, which has no letters that look like others.
const LETTERS: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

#[derive(Clone, Debug, PartialEq)]
enum Purpose {
    SignIn,
    /// With a code, which is used up once the passkey is made.
    Join {
        code: Hash,
        name: String,
        /// The admin's, or a new one.
        id: String,
        exists: bool,
        role: Role,
    },
}

/// The gate of the server that apps ship in.
pub struct Passkeys {
    admins: Arc<Admins>,
    audit: Arc<Audit>,
    challenges: Mutex<HashMap<String, (Instant, Purpose)>>,
    /// Since when, and how many.
    failures: Mutex<(Instant, u32)>,
}

/// Such as `7KQ2-M9XD`, and its hash.
pub fn new_code() -> (String, Hash) {
    let mut bytes = [0; 8];
    rand::fill(&mut bytes).expect("the system has random numbers");
    let letters: String = bytes
        .iter()
        .map(|byte| LETTERS[usize::from(byte % 32)] as char)
        .collect();
    let code = format!("{}-{}", &letters[..4], &letters[4..]);
    let hash = code_hash(&code);
    (code, hash)
}

/// Forgives what people get wrong when they copy a code.
fn code_hash(code: &str) -> Hash {
    let plain: String = code
        .chars()
        .filter(|letter| !matches!(letter, '-' | ' '))
        .map(|letter| match letter.to_ascii_uppercase() {
            'O' => '0',
            'I' | 'L' => '1',
            letter => letter,
        })
        .collect();
    hash(&plain)
}

fn failed(problem: &str) -> Response<Body> {
    log_error!("admins cannot be read or changed: {problem}");
    error(
        StatusCode::INTERNAL_SERVER_ERROR,
        "internal",
        "Internal error",
    )
}

fn invalid(message: &str) -> Response<Body> {
    error(StatusCode::BAD_REQUEST, "invalid", message)
}

fn wrong_code() -> Response<Body> {
    let message = "This code is wrong, used, or older than an hour. The operator can make a new one with: admin invite NAME";
    error(StatusCode::BAD_REQUEST, "wrong_code", message)
}

/// Writes wait for the disk.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> crate::Result<T> + Send + 'static,
) -> std::result::Result<T, Response<Body>> {
    let done = tokio::task::spawn_blocking(work).await;
    let done = done.unwrap_or_else(|_| Err("the task failed".into()));
    done.map_err(|problem| failed(&problem))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Code {
    code: String,
}

#[derive(Deserialize)]
#[serde(tag = "for", rename_all = "kebab-case", deny_unknown_fields)]
enum Wanted {
    SignIn,
    Join {
        code: String,
        /// For the first admin, who chooses one.
        #[serde(default)]
        name: String,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Used {
    id: String,
    client_data_json: String,
    authenticator_data: String,
    signature: String,
    user_handle: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Made {
    client_data_json: String,
    attestation_object: String,
}

impl Passkeys {
    pub fn new(admins: Arc<Admins>, audit: Arc<Audit>) -> Self {
        Self {
            admins,
            audit,
            challenges: Mutex::default(),
            failures: Mutex::new((Instant::now(), 0)),
        }
    }

    /// A new code for the first admin, while there is none.
    pub fn first_code(&self) -> crate::Result<Option<String>> {
        let (code, hash) = new_code();
        Ok(self.admins.first_code(&hash, now())?.then_some(code))
    }

    /// `Err` while there were too many.
    fn may_try(&self) -> std::result::Result<(), Response<Body>> {
        let mut failures = self.failures.lock().expect("nothing panics with it");
        if failures.0.elapsed() >= FAILURE_TIME {
            *failures = (Instant::now(), 0);
        }
        match failures.1 < MOST_FAILURES {
            true => Ok(()),
            false => {
                let message = "Too many tries. Try again in a minute";
                Err(error(StatusCode::TOO_MANY_REQUESTS, "too_many", message))
            }
        }
    }

    fn failure(&self) {
        let mut failures = self.failures.lock().expect("nothing panics with it");
        failures.1 += 1;
    }

    fn ask(&self, purpose: Purpose) -> std::result::Result<String, Response<Body>> {
        let mut all = self.challenges.lock().expect("nothing panics with it");
        if all.len() >= MOST_ASKED {
            all.retain(|_, (at, _)| at.elapsed() < TIME);
        }
        if all.len() >= MOST_ASKED {
            let message = "Too many sign-ins wait. Try again soon";
            return Err(error(StatusCode::SERVICE_UNAVAILABLE, "busy", message));
        }
        let challenge = secret();
        all.insert(challenge.clone(), (Instant::now(), purpose));
        Ok(challenge)
    }

    fn take(&self, challenge: &str) -> Option<Purpose> {
        let mut all = self.challenges.lock().expect("nothing panics with it");
        let (at, purpose) = all.remove(challenge)?;
        (at.elapsed() < TIME).then_some(purpose)
    }

    fn session(&self, asked: &Asked) -> Option<Hash> {
        cookie_value(&asked.parts.headers, &asked.site.cookie).map(hash)
    }

    fn signed_in(&self, asked: &Asked, admin: &Admin, secret: &str) -> Response<Body> {
        let json = json!({ "admin": admin }).to_string();
        let mut response = json_response(StatusCode::OK, json);
        let cookie = asked.site.cookie(secret);
        response.headers_mut().insert(header::SET_COOKIE, cookie);
        response
    }

    async fn answer(&self, dashboard: &Dashboard, asked: Asked) -> Answer {
        if asked.parts.method != Method::POST {
            return Err(wrong_method("POST"));
        }
        let path = asked.parts.uri.path().to_string();
        if path == "/api/sign-out" {
            if let Some(session) = self.session(&asked) {
                let admins = self.admins.clone();
                blocking(move || admins.end_session(&session)).await?;
            }
            let mut response = json_response(StatusCode::OK, "{}".into());
            response
                .headers_mut()
                .insert(header::SET_COOKIE, asked.site.no_cookie());
            return Ok(response);
        }
        self.may_try()?;
        let wrong = || invalid("The request is not what the dashboard sends");
        match path.as_str() {
            "/api/sign-in/code" => {
                let Code { code } = serde_json::from_slice(&asked.body).map_err(|_| wrong())?;
                let invite = self.admins.invited(&code_hash(&code), now());
                let Some(invite) = invite.map_err(|problem| failed(&problem))? else {
                    self.failure();
                    return Err(wrong_code());
                };
                let json = json!({
                    "name": invite.name,
                    "role": invite.role,
                    "exists": invite.exists,
                });
                Ok(json_response(StatusCode::OK, json.to_string()))
            }
            "/api/sign-in/options" => {
                let wanted = serde_json::from_slice(&asked.body).map_err(|_| wrong())?;
                self.options(dashboard, &asked, wanted)
            }
            "/api/sign-in/join" => {
                let made = serde_json::from_slice(&asked.body).map_err(|_| wrong())?;
                self.join(&asked, made).await
            }
            "/api/sign-in/passkey" => {
                let used = serde_json::from_slice(&asked.body).map_err(|_| wrong())?;
                self.use_passkey(&asked, used).await
            }
            _ => Err(not_found()),
        }
    }

    fn options(&self, dashboard: &Dashboard, asked: &Asked, wanted: Wanted) -> Answer {
        let Some(rp_id) = &asked.site.rp_id else {
            let message =
                "Browsers have passkeys only at a name. Open the dashboard at localhost instead";
            return Err(invalid(message));
        };
        let options = match wanted {
            Wanted::SignIn => json!({
                "challenge": self.ask(Purpose::SignIn)?,
                "rpId": rp_id,
                "timeout": TIME.as_millis() as u64,
                "userVerification": "required",
            }),
            Wanted::Join { code, name } => {
                let code = code_hash(&code);
                let invite = self.admins.invited(&code, now());
                let Some(invite) = invite.map_err(|problem| failed(&problem))? else {
                    self.failure();
                    return Err(wrong_code());
                };
                let name = match invite.name {
                    Some(name) => name,
                    None => {
                        admins::check_name(&name).map_err(|problem| invalid(&problem))?;
                        name
                    }
                };
                let found = self
                    .admins
                    .find(&name)
                    .map_err(|problem| failed(&problem))?;
                if invite.exists != found.is_some() {
                    let message = "This name belongs to another admin. Choose another";
                    return Err(error(StatusCode::CONFLICT, "name_taken", message));
                }
                let id = found.map_or_else(new_id, |admin| admin.id);
                let existing = self
                    .admins
                    .passkey_ids(&id)
                    .map_err(|problem| failed(&problem))?;
                if existing.len() >= admins::MOST_PASSKEYS {
                    let message = format!(
                        "{name} has {} passkeys already. Remove one first",
                        existing.len()
                    );
                    return Err(error(StatusCode::CONFLICT, "too_many_passkeys", &message));
                }
                let exclude = existing
                    .iter()
                    .map(|one| json!({ "type": "public-key", "id": encode(one) }));
                let algorithms = ALGORITHMS.map(|alg| json!({ "type": "public-key", "alg": alg }));
                let shown = dashboard.passkey_name(&name);
                let user =
                    json!({ "id": encode(id.as_bytes()), "name": shown, "displayName": shown });
                let purpose = Purpose::Join {
                    code,
                    name,
                    id,
                    exists: invite.exists,
                    role: invite.role,
                };
                json!({
                    "challenge": self.ask(purpose)?,
                    "rp": { "id": rp_id, "name": format!("Admin of {}", dashboard.about().app) },
                    "user": user,
                    "pubKeyCredParams": algorithms,
                    "timeout": TIME.as_millis() as u64,
                    "attestation": "none",
                    "authenticatorSelection": {
                        "residentKey": "required",
                        "requireResidentKey": true,
                        "userVerification": "required",
                    },
                    "excludeCredentials": exclude.collect::<Vec<_>>(),
                })
            }
        };
        let json = json!({ "publicKey": options }).to_string();
        Ok(json_response(StatusCode::OK, json))
    }

    async fn join(&self, asked: &Asked, made: Made) -> Answer {
        let decoded = (
            decode(&made.client_data_json),
            decode(&made.attestation_object),
        );
        let (Some(client_data), Some(attestation), Some(rp_id)) =
            (decoded.0, decoded.1, &asked.site.rp_id)
        else {
            return Err(invalid("The passkey is not valid"));
        };
        let challenge = challenge_of(&client_data).unwrap_or_default();
        let Some(Purpose::Join {
            code,
            name,
            id,
            exists,
            role,
        }) = self.take(&challenge)
        else {
            return Err(invalid("This took too long. Try again"));
        };
        let expected = Expected {
            challenge: &challenge,
            origin: &asked.site.origin,
            rp_id,
        };
        let made = match check_new(&client_data, &attestation, &expected) {
            Ok(made) => made,
            Err(problem) => {
                log!("a new passkey of an admin was refused: {problem}");
                self.failure();
                return Err(invalid("This passkey cannot be used here"));
            }
        };
        let passkey = NewPasskey {
            id: made.id,
            key: made.key,
            count: made.count,
            name: match browser(&asked.parts.headers) {
                browser if browser.is_empty() => "Passkey".into(),
                browser => browser,
            },
        };
        let entry = NewEntry {
            actor: Actor::Admin(id.clone()),
            action: if exists {
                "admin.passkey.add"
            } else {
                "admin.join"
            },
            subject: None,
            detail: (!exists).then(|| role.name().to_string()),
            request: None,
        };
        let secret = secret();
        let session = hash(&secret);
        let (admins, audit) = (self.admins.clone(), self.audit.clone());
        let joined = blocking(move || {
            let join = || admins.join(&code, &name, &id, &passkey, &session, now());
            audit.record_when(&entry, join, |joined| matches!(joined, Joined::In(_)))
        });
        match joined.await? {
            Joined::In(admin) => Ok(self.signed_in(asked, &admin, &secret)),
            Joined::NoCode => Err(wrong_code()),
            Joined::NameTaken => {
                let message = "This name belongs to another admin. Choose another";
                Err(error(StatusCode::CONFLICT, "name_taken", message))
            }
            Joined::PasskeyTaken => {
                let message = "This passkey belongs to an admin already";
                Err(error(StatusCode::CONFLICT, "passkey_taken", message))
            }
            Joined::TooManyPasskeys => {
                let message = "There are too many passkeys already. Remove one first";
                Err(error(StatusCode::CONFLICT, "too_many_passkeys", message))
            }
        }
    }

    async fn use_passkey(&self, asked: &Asked, used: Used) -> Answer {
        let refused = || {
            let message = "This passkey does not work here";
            error(StatusCode::UNAUTHORIZED, "passkey_refused", message)
        };
        let decoded = (
            decode(&used.id),
            decode(&used.client_data_json),
            decode(&used.authenticator_data),
            decode(&used.signature),
        );
        let (Some(id), Some(client_data), Some(auth), Some(signature)) = decoded else {
            return Err(invalid("The passkey's answer is not valid"));
        };
        let Some(rp_id) = &asked.site.rp_id else {
            return Err(invalid("Open the dashboard at localhost"));
        };
        let challenge = challenge_of(&client_data).unwrap_or_default();
        if self.take(&challenge) != Some(Purpose::SignIn) {
            return Err(invalid("This took too long. Try again"));
        }
        let found = self
            .admins
            .find_passkey(&id)
            .map_err(|problem| failed(&problem))?;
        let Some((admin, key)) = found else {
            self.failure();
            return Err(refused());
        };
        let handle = used.user_handle.as_deref().map(decode);
        if handle.is_some_and(|handle| handle.as_deref() != Some(admin.as_bytes())) {
            self.failure();
            return Err(refused());
        }
        let expected = Expected {
            challenge: &challenge,
            origin: &asked.site.origin,
            rp_id,
        };
        let count = match check_use(&client_data, &auth, &signature, &key, &expected) {
            Ok(count) => count,
            Err(problem) => {
                log!("a passkey of an admin was refused: {problem}");
                self.failure();
                return Err(refused());
            }
        };
        let secret = secret();
        let session = hash(&secret);
        let old = self.session(asked);
        let admins = self.admins.clone();
        let signed_in = blocking(move || {
            if let Some(old) = old {
                admins.end_session(&old)?;
            }
            admins.sign_in(&id, count, &session, now())
        });
        match signed_in.await? {
            Some(admin) => Ok(self.signed_in(asked, &admin, &secret)),
            None => {
                log_warn!(
                    "a passkey of an admin was refused, since its count did not go up. It may have been copied"
                );
                self.failure();
                Err(refused())
            }
        }
    }
}

impl Gate for Passkeys {
    fn admin(&self, asked: &Asked) -> std::result::Result<Option<Admin>, Response<Body>> {
        let Some(session) = self.session(asked) else {
            return Ok(None);
        };
        // Says the page, when it asks on a timer and not for a person.
        let found = match asked.parts.headers.contains_key("x-background") {
            true => self.admins.session_unused(&session, now()),
            false => self.admins.session(&session, now()),
        };
        found.map_err(|problem| failed(&problem))
    }

    fn state(&self) -> Value {
        let first = self.admins.has_any().map(|has| !has).unwrap_or(false);
        json!({ "signIn": true, "firstAdmin": first })
    }

    fn sign_in<'a>(&'a self, dashboard: &'a Dashboard, asked: Asked) -> Boxed<'a> {
        Box::pin(async move {
            self.answer(dashboard, asked)
                .await
                .unwrap_or_else(|response| response)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_forgive_how_they_are_copied() {
        let (code, hash) = new_code();
        assert_eq!(code.len(), 9);
        assert_eq!(&code[4..5], "-");
        assert!(
            code.chars()
                .all(|letter| letter == '-' || LETTERS.contains(&(letter as u8)))
        );
        assert_eq!(code_hash(&code.to_lowercase()), hash);
        assert_eq!(code_hash(&code.replace('-', " ")), hash);
        assert_eq!(code_hash("7KQ2-M9XD"), code_hash("7kq2m9xd"));
        assert_eq!(code_hash("1O00-0000"), code_hash("lo00 oooo"));
        assert_ne!(new_code().0, new_code().0);
    }
}
