//! Passkeys, which users add on their account page and then use instead of a
//! password. They belong to the host of `PUBLIC_URL`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use app_data::{Entry, NewPasskey, User, Users};
use axum::body::Body;
use axum::http::header::{self, HeaderValue};
use axum::http::request::Parts;
use axum::http::{Method, Response, StatusCode};
use serde::Deserialize;
use serde_json::json;

use super::Change;
use super::pages::{browser, button, escape};
use super::tokens::RECENT;
use super::webauthn::{ALGORITHMS, Expected, challenge_of, check_new, check_use, decode, encode};
use super::{
    ACCOUNT, Answer, Client, SIGN_IN, blocking, failed, local_page, minutes, new_session, now,
    secret, session,
};
use crate::address::Address;
use crate::http::{Server, error, json_response, not_found, read, wrong_method};
use crate::log::{log, log_warn};
use crate::room::Room;

pub const SCRIPT: &str = "/auth/passkey.js";
pub const OPTIONS: &str = "/auth/passkey/options";
pub const SIGN_IN_WITH: &str = "/auth/passkey/sign-in";
pub const ADD: &str = "/auth/passkey/add";
/// For each user.
const MOST: usize = 20;
/// Challenges that can wait for an answer at the same time.
const MOST_ASKED: usize = 10_000;
/// How long the browser and the person have to answer one.
const TIME: Duration = Duration::from_secs(5 * 60);
const BODY_KB: usize = 16;

/// What a challenge was made for.
#[derive(Debug, Clone, PartialEq)]
enum Asked {
    SignIn,
    /// To this user's account.
    Add(String),
}

/// Kept in memory only, and each can be answered once.
#[derive(Default)]
pub struct Challenges(Mutex<HashMap<String, (Instant, Asked)>>);

impl Challenges {
    /// `None` if too many wait already.
    fn ask(&self, asked: Asked) -> Option<String> {
        let mut all = self.0.lock().expect("nothing panics with it");
        if all.len() >= MOST_ASKED {
            all.retain(|_, (at, _)| at.elapsed() < TIME);
        }
        if all.len() >= MOST_ASKED {
            return None;
        }
        let challenge = secret();
        all.insert(challenge.clone(), (Instant::now(), asked));
        Some(challenge)
    }

    fn take(&self, challenge: &str) -> Option<Asked> {
        let mut all = self.0.lock().expect("nothing panics with it");
        let (at, asked) = all.remove(challenge)?;
        (at.elapsed() < TIME).then_some(asked)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Wanted {
    #[serde(rename = "for")]
    purpose: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Used {
    id: String,
    client_data_json: String,
    authenticator_data: String,
    signature: String,
    user_handle: Option<String>,
    #[serde(default)]
    next: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Made {
    client_data_json: String,
    attestation_object: String,
}

fn invalid(message: &str) -> Response<Body> {
    error(StatusCode::BAD_REQUEST, "invalid_passkey", message)
}

/// What the operator is told when `passkeys_work` is false.
pub const PASSKEYS_OFF: &str =
    "Passkeys are off: browsers have them only where PUBLIC_URL begins with https://";

/// Browsers have passkeys only with HTTPS, and on this computer.
pub fn passkeys_work(address: &Address) -> bool {
    match address {
        Address::Public(url) => url.scheme() == "https",
        Address::Local => true,
    }
}

impl Server {
    /// Whether the app has passkeys, and browsers can use them at its address.
    pub(super) fn has_passkeys(&self) -> bool {
        self.auth().passkeys && passkeys_work(&self.address)
    }

    /// The page's origin and the host that passkeys belong to.
    fn passkey_site(&self, request: &Parts) -> Option<(String, String)> {
        if !self.has_passkeys() {
            return None;
        }
        match &*self.address {
            Address::Public(url) if url.scheme() == "https" => {
                let host = url.host_str()?.to_string();
                Some((url.origin().ascii_serialization(), host))
            }
            Address::Public(_) => None,
            Address::Local => {
                let port = self.address.port(&request.headers);
                Some((format!("http://localhost:{port}"), "localhost".into()))
            }
        }
    }

    /// For the sign-in page. Only browsers with passkeys show it.
    pub(super) fn passkey_button(&self, next: &str) -> String {
        if !self.has_passkeys() {
            return String::new();
        }
        format!(
            "<p><button type=\"button\" class=\"button\" data-passkey=\"sign-in\" data-next=\"{}\" hidden>Sign in with a passkey</button></p>
<p id=\"passkey-problem\" class=\"problem\" role=\"alert\" hidden></p>
<script src=\"{SCRIPT}\" defer></script>
",
            escape(next)
        )
    }

    /// Below `/auth/passkey`.
    pub(super) async fn passkey(
        &self,
        users: &Arc<Users>,
        request: &Parts,
        body: Body,
        client: Client,
    ) -> Answer {
        match request.uri.path() {
            SCRIPT => self.passkey_script(request),
            OPTIONS | SIGN_IN_WITH | ADD => self.passkey_call(users, request, body, client).await,
            _ => Err(not_found()),
        }
    }

    fn passkey_script(&self, request: &Parts) -> Answer {
        if !self.has_passkeys() {
            return Err(not_found());
        }
        if !matches!(request.method, Method::GET | Method::HEAD) {
            return Err(wrong_method("GET, HEAD"));
        }
        let mut response = Response::new(Body::from(include_str!("passkey.js")));
        let kind = HeaderValue::from_static("text/javascript; charset=utf-8");
        response.headers_mut().insert(header::CONTENT_TYPE, kind);
        Ok(response)
    }

    async fn passkey_call(
        &self,
        users: &Arc<Users>,
        request: &Parts,
        body: Body,
        client: Client,
    ) -> Answer {
        let Some((origin, rp_id)) = self.passkey_site(request) else {
            return Err(not_found());
        };
        if request.method != Method::POST {
            return Err(wrong_method("POST"));
        }
        let kind = request.headers.get(header::CONTENT_TYPE);
        let kind = kind.and_then(|kind| kind.to_str().ok()).unwrap_or_default();
        if !kind.starts_with("application/json") {
            let status = StatusCode::UNSUPPORTED_MEDIA_TYPE;
            return Err(error(status, "not_json", "Send JSON"));
        }
        if let Err(wait) = self.auth().tries.passkey(client) {
            let message = format!("Too many tries. Try again in {}", minutes(wait));
            return Err(error(StatusCode::TOO_MANY_REQUESTS, "too_many", &message));
        }
        let mut room = Room::new(&self.endpoints.bodies);
        let body = read(body, BODY_KB, &mut room).await?;
        let wrong = || invalid("The request is not what this page sends");
        match request.uri.path() {
            OPTIONS => {
                let wanted: Wanted = serde_json::from_slice(&body).map_err(|_| wrong())?;
                self.passkey_options(users, request, &wanted.purpose, &rp_id)
            }
            SIGN_IN_WITH => {
                let used: Used = serde_json::from_slice(&body).map_err(|_| wrong())?;
                let expected = (origin.as_str(), rp_id.as_str());
                self.use_passkey(users, request, used, expected).await
            }
            _ => {
                let made: Made = serde_json::from_slice(&body).map_err(|_| wrong())?;
                let expected = (origin.as_str(), rp_id.as_str());
                self.add_passkey(users, request, made, expected).await
            }
        }
    }

    /// The user who is signed in, if that was recent enough to add a way in.
    fn recent_user(&self, users: &Users, request: &Parts) -> Result<User, Response<Body>> {
        let user = self.user(&request.method, &request.headers)?;
        let session = session(&request.headers, &self.cookie_name());
        let Some((user, current)) = user.zip(session) else {
            return Err(error(
                StatusCode::UNAUTHORIZED,
                "sign_in_required",
                "Sign in first",
            ));
        };
        let is_recent = users.is_newer(&current, now() - RECENT);
        if !is_recent.map_err(|e| failed(&e))? {
            let message = "It has been a while since you signed in. Sign in again first";
            return Err(error(StatusCode::FORBIDDEN, "sign_in_again", message));
        }
        Ok(user)
    }

    fn passkey_options(
        &self,
        users: &Users,
        request: &Parts,
        purpose: &str,
        rp_id: &str,
    ) -> Answer {
        let busy = || {
            let message = "Too many people sign in right now. Try again soon";
            error(StatusCode::SERVICE_UNAVAILABLE, "busy", message)
        };
        let challenges = &self.auth().challenges;
        let options = match purpose {
            "sign-in" => {
                let challenge = challenges.ask(Asked::SignIn).ok_or_else(busy)?;
                json!({
                    "challenge": challenge,
                    "rpId": rp_id,
                    "timeout": TIME.as_millis() as u64,
                    "userVerification": "required",
                })
            }
            "add" => {
                let user = self.recent_user(users, request)?;
                let existing = users.passkeys(&user.id).map_err(|e| failed(&e))?;
                if existing.len() >= MOST {
                    let message = "You have 20 passkeys already. Remove one first";
                    return Err(error(StatusCode::CONFLICT, "too_many_passkeys", message));
                }
                let exclude = existing
                    .iter()
                    .map(|one| json!({ "type": "public-key", "id": encode(&one.id) }));
                let algorithms = ALGORITHMS.map(|alg| json!({ "type": "public-key", "alg": alg }));
                let challenge = challenges.ask(Asked::Add(user.id.clone()));
                json!({
                    "challenge": challenge.ok_or_else(busy)?,
                    "rp": { "id": rp_id, "name": self.app().name },
                    "user": {
                        "id": encode(user.id.as_bytes()),
                        "name": user.email,
                        "displayName": user.email,
                    },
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
            _ => return Err(invalid("Ask for \"sign-in\" or \"add\"")),
        };
        let json = json!({ "publicKey": options }).to_string();
        Ok(json_response(StatusCode::OK, json))
    }

    async fn use_passkey(
        &self,
        users: &Arc<Users>,
        request: &Parts,
        used: Used,
        (origin, rp_id): (&str, &str),
    ) -> Answer {
        let refused = || {
            let message = "This passkey does not work here. Sign in another way";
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
        let challenge = challenge_of(&client_data).unwrap_or_default();
        if self.auth().challenges.take(&challenge) != Some(Asked::SignIn) {
            return Err(invalid("This took too long. Try again"));
        }
        let found = users.find_passkey(&id).map_err(|e| failed(&e))?;
        let Some(stored) = found else {
            return Err(refused());
        };
        // Browsers send whose it is, which must be the same.
        let handle = used.user_handle.as_deref().map(decode);
        if handle.is_some_and(|handle| handle.as_deref() != Some(stored.user.id.as_bytes())) {
            return Err(refused());
        }
        let expected = Expected {
            challenge: &challenge,
            origin,
            rp_id,
        };
        let count = match check_use(&client_data, &auth, &signature, &stored.key, &expected) {
            Ok(count) => count,
            Err(problem) => {
                log!("a passkey was refused: {problem}");
                return Err(refused());
            }
        };
        let (secret, new) = new_session(&request.headers);
        let old = session(&request.headers, &self.cookie_name());
        let sign_in = move |users: &Users| {
            if let Some(old) = old {
                users.end_session(&old)?;
            }
            users.sign_in_with_passkey(&id, count, &new, now())
        };
        match blocking(users, sign_in).await? {
            Entry::In => {
                let next = local_page(&used.next);
                let json = json!({ "next": next }).to_string();
                let mut response = json_response(StatusCode::OK, json);
                let cookie = self.session_cookie(&secret);
                response.headers_mut().insert(header::SET_COOKIE, cookie);
                Ok(response)
            }
            Entry::Taken => {
                log_warn!(
                    "a passkey was refused, since its count did not go up. It may have been copied"
                );
                Err(refused())
            }
            _ => Err(refused()),
        }
    }

    async fn add_passkey(
        &self,
        users: &Arc<Users>,
        request: &Parts,
        made: Made,
        (origin, rp_id): (&str, &str),
    ) -> Answer {
        let user = self.recent_user(users, request)?;
        let decoded = (
            decode(&made.client_data_json),
            decode(&made.attestation_object),
        );
        let (Some(client_data), Some(attestation)) = decoded else {
            return Err(invalid("The passkey is not valid"));
        };
        let challenge = challenge_of(&client_data).unwrap_or_default();
        if self.auth().challenges.take(&challenge) != Some(Asked::Add(user.id.clone())) {
            return Err(invalid("This took too long. Try again"));
        }
        let expected = Expected {
            challenge: &challenge,
            origin,
            rp_id,
        };
        let made = match check_new(&client_data, &attestation, &expected) {
            Ok(made) => made,
            Err(problem) => {
                log!("a new passkey was refused: {problem}");
                return Err(invalid("This passkey cannot be used here"));
            }
        };
        let passkey = NewPasskey {
            id: made.id,
            key: made.key,
            count: made.count,
            name: match browser(&request.headers) {
                name if name.is_empty() => "Passkey".into(),
                name => name,
            },
        };
        let audited = Change {
            user: user.id.clone(),
            action: "passkey.add",
            detail: None,
        };
        let add = move |users: &Users| users.add_passkey(&user.id, &passkey, now());
        match self
            .audited(users, audited, add, |entry| *entry == Entry::In)
            .await?
        {
            Entry::In => Ok(json_response(StatusCode::OK, "{}".into())),
            Entry::Taken => {
                let message = "This passkey belongs to an account already";
                Err(error(StatusCode::CONFLICT, "passkey_taken", message))
            }
            _ => Err(error(
                StatusCode::UNAUTHORIZED,
                "sign_in_required",
                "Sign in first",
            )),
        }
    }

    /// A part of the account page. Empty if the app has no passkeys, and the user
    /// none from before.
    pub(super) fn passkey_list(
        &self,
        users: &Users,
        user: &User,
        is_recent: bool,
    ) -> crate::Result<String> {
        let passkeys = users.passkeys(&user.id)?;
        if !self.has_passkeys() && passkeys.is_empty() {
            return Ok(String::new());
        }
        let rows = passkeys.iter().map(|one| {
            let used = match &one.used {
                Some(used) => format!("Last used {used}"),
                None => "Never used".into(),
            };
            format!(
                "<li><span>{}<br><small>Added {}. {used}</small></span> {}</li>\n",
                escape(&one.name),
                one.created,
                button("remove-passkey", &encode(&one.id), "Remove"),
            )
        });
        let rows: String = rows.collect();
        let add = match (self.has_passkeys(), is_recent) {
            (false, _) => String::new(),
            (true, true) => format!(
                "<p><button type=\"button\" data-passkey=\"add\" hidden>Add a passkey</button></p>
<p id=\"passkey-problem\" class=\"problem\" role=\"alert\" hidden></p>
<script src=\"{SCRIPT}\" defer></script>
"
            ),
            (true, false) => format!(
                "<p><a href=\"{SIGN_IN}?next={ACCOUNT}\">Sign in again to add a passkey</a></p>\n"
            ),
        };
        Ok(format!(
            "<h2>Passkeys</h2>
<p>With a passkey, your device signs you in, such as with your fingerprint.</p>
<ul>
{rows}</ul>
{add}"
        ))
    }
}
