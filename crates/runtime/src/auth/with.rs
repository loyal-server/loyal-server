//! Signing in with another provider. The browser keeps what the server needs to
//! finish, in a cookie that only lasts a few minutes, so the server keeps nothing.

use std::sync::Arc;

use app_data::{Entering, Entry, Hash, NewIdentity, Users};
use aws_lc_rs::digest;
use axum::http::header::{self, HeaderMap, HeaderValue};
use axum::http::request::Parts;
use axum::http::{Method, StatusCode};
use base64::Engine;
use base64::prelude::BASE64_URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};

use super::Change;
use super::pages::escape;
use super::providers::{Proof, Provider};
use super::tokens::RECENT;
use super::{
    ACCOUNT, Answer, Client, EMAIL, SIGN_IN, blocking, cookie_value, failed, go_to, hash,
    local_page, minutes, new_id, new_session, now, secret, session,
};
use crate::address::Address;
use crate::app::SignUp;
use crate::http::{Server, busy, not_found, wrong_method};
use crate::log::log_warn;

/// Followed by the provider's name, and then by [`BACK`] where it sends people.
pub const WITH: &str = "/auth/with/";
const BACK: &str = "/back";
/// Seconds that somebody has to sign in at the provider.
const TIME: i64 = 10 * 60;
const LONGEST_NEXT: usize = 2000;

/// Why somebody goes to the provider.
#[derive(Serialize, Deserialize)]
enum Purpose {
    /// And where to go afterwards.
    SignIn(String),
    /// To the account of this user.
    Add(String),
    /// With the secret of a link from an email.
    Link(String),
}

/// What the cookie holds.
#[derive(Serialize, Deserialize)]
struct Started {
    /// Makes every cookie another, and so every state.
    secret: String,
    provider: String,
    purpose: Purpose,
}

impl Started {
    fn read(value: &str) -> Option<Self> {
        let json = BASE64_URL_SAFE_NO_PAD.decode(value).ok()?;
        serde_json::from_slice(&json).ok()
    }

    fn value(&self) -> String {
        BASE64_URL_SAFE_NO_PAD.encode(serde_json::to_vec(self).expect("is plain data"))
    }
}

/// What the account page puts into its links to add a provider. Pages of other sites
/// cannot know it.
pub fn add_check(session: &Hash) -> String {
    let text = format!("add {}", BASE64_URL_SAFE_NO_PAD.encode(session));
    let hash = digest::digest(&digest::SHA256, text.as_bytes());
    BASE64_URL_SAFE_NO_PAD.encode(hash.as_ref())
}

/// Whether the browser says that one of our own pages sent it here. Browsers say
/// it except over plain HTTP, which only a computer of its own can use.
fn is_from_own_page(headers: &HeaderMap, address: &Address) -> bool {
    match headers.get("sec-fetch-site").map(HeaderValue::to_str) {
        Some(Ok(site)) => site == "same-origin",
        Some(Err(_)) => false,
        None => *address == Address::Local,
    }
}

fn query(request: &Parts, name: &str) -> Option<String> {
    let query = request.uri.query().unwrap_or_default();
    let pairs = url::form_urlencoded::parse(query.as_bytes());
    pairs
        .into_iter()
        .find(|(given, _)| given == name)
        .map(|(_, value)| value.into())
}

impl Server {
    fn with_cookie_name(&self) -> String {
        match self.address.is_https() {
            true => "__Host-with".into(),
            false => format!("with-{}", self.app().name),
        }
    }

    fn with_cookie(&self, value: &str, age: i64) -> HeaderValue {
        let secure = if self.address.is_https() {
            "; Secure"
        } else {
            ""
        };
        let name = self.with_cookie_name();
        let text = format!("{name}={value}; Path=/; Max-Age={age}; HttpOnly; SameSite=Lax{secure}");
        HeaderValue::from_str(&text).expect("is made of safe characters")
    }

    /// Where the provider sends people back to. It must know it in advance.
    fn back(&self, provider: &Provider, headers: &HeaderMap) -> String {
        let origin = match &*self.address {
            Address::Public(url) => url.origin().ascii_serialization(),
            Address::Local => format!("http://localhost:{}", self.address.port(headers)),
        };
        format!("{origin}{WITH}{}{BACK}", provider.name)
    }

    /// Links that look like buttons, one for each provider. `query` says what for,
    /// and can be used in HTML.
    pub(super) fn provider_buttons(&self, query: &str) -> String {
        let providers = self.auth().providers.all().iter();
        let buttons = providers.map(|provider| {
            format!(
                "<p><a class=\"button\" href=\"{WITH}{}?{query}\">Continue with {}</a></p>\n",
                provider.name,
                escape(&provider.label)
            )
        });
        buttons.collect()
    }

    /// Below `/auth/with/`.
    pub(super) async fn with(
        &self,
        users: &Arc<Users>,
        request: &Parts,
        rest: &str,
        client: Client,
    ) -> Answer {
        let (name, is_back) = match rest.strip_suffix(BACK) {
            Some(name) => (name, true),
            None => (rest, false),
        };
        let Some(provider) = self.auth().providers.find(name) else {
            return Err(not_found());
        };
        if !matches!(request.method, Method::GET | Method::HEAD) {
            return Err(wrong_method("GET, HEAD"));
        }
        if !is_back {
            return self.go_with(users, request, provider).await;
        }
        let answer = self.come_back(users, request, provider, client).await;
        let mut response = answer.unwrap_or_else(|refusal| refusal);
        // Works once.
        let forget = self.with_cookie("", 0);
        response.headers_mut().append(header::SET_COOKIE, forget);
        Ok(response)
    }

    async fn go_with(&self, users: &Arc<Users>, request: &Parts, provider: &Provider) -> Answer {
        let title = format!("Continue with {}", provider.label);
        let refuse = |status, text: &str| Err(self.page(status, &title, text));
        let purpose = if let Some(link) = query(request, "link") {
            if !is_from_own_page(&request.headers, &self.address) {
                let text =
                    "<p>Open the link from your email again, and choose the provider there.</p>";
                return refuse(StatusCode::FORBIDDEN, text);
            }
            Purpose::Link(link)
        } else if let Some(check) = query(request, "add") {
            let user = self.user(&request.method, &request.headers)?;
            let session = session(&request.headers, &self.cookie_name());
            let Some((user, current)) = user.zip(session) else {
                return Ok(go_to(&format!("{SIGN_IN}?next={ACCOUNT}")));
            };
            if check != add_check(&current) {
                let text =
                    format!("<p>Start again on <a href=\"{ACCOUNT}\">your account page</a>.</p>");
                return refuse(StatusCode::FORBIDDEN, &text);
            }
            let is_recent = users.is_newer(&current, now() - RECENT);
            if !is_recent.map_err(|e| failed(&e))? {
                let text = format!(
                    "<p>It has been a while since you signed in. <a href=\"{SIGN_IN}?next={ACCOUNT}\">Sign in again</a> to add another way.</p>"
                );
                return refuse(StatusCode::FORBIDDEN, &text);
            }
            Purpose::Add(user.id)
        } else {
            let next = local_page(&query(request, "next").unwrap_or_default());
            // Browsers drop cookies of more than 4 kB.
            Purpose::SignIn(if next.len() > LONGEST_NEXT {
                "/".into()
            } else {
                next
            })
        };
        let started = Started {
            secret: secret(),
            provider: provider.name.clone(),
            purpose,
        };
        let value = started.value();
        let back = self.back(provider, &request.headers);
        let fetcher = self.auth().providers.fetcher();
        let address = match provider.authorize(fetcher, &back, &Proof::of(&value)).await {
            Ok(address) => address,
            Err(problem) => {
                log_warn!("{} cannot be reached: {problem}", provider.label);
                let text = format!(
                    "<p>{} cannot be reached right now. Try again later.</p>",
                    escape(&provider.label)
                );
                return refuse(StatusCode::BAD_GATEWAY, &text);
            }
        };
        let mut response = go_to(&address);
        let cookie = self.with_cookie(&value, TIME);
        response.headers_mut().insert(header::SET_COOKIE, cookie);
        Ok(response)
    }

    async fn come_back(
        &self,
        users: &Arc<Users>,
        request: &Parts,
        provider: &Provider,
        client: Client,
    ) -> Answer {
        let label = escape(&provider.label);
        let title = format!("Continue with {}", provider.label);
        let page = |status, text: &str| self.page(status, &title, text);
        let again = format!(
            "<p>This did not start in this browser, or it took too long. <a href=\"{SIGN_IN}\">Try again</a></p>"
        );
        let value = cookie_value(&request.headers, &self.with_cookie_name());
        let started = value.and_then(|value| Some((Started::read(value)?, Proof::of(value))));
        let started = started.filter(|(started, proof)| {
            started.provider == provider.name
                && query(request, "state").is_some_and(|state| state == proof.state)
        });
        let Some((started, proof)) = started else {
            return Err(page(StatusCode::BAD_REQUEST, &again));
        };
        if query(request, "error").is_some() {
            let text = format!(
                "<p>{label} did not sign you in. <a href=\"{SIGN_IN}\">Back to signing in</a></p>"
            );
            return Err(page(StatusCode::UNAUTHORIZED, &text));
        }
        let Some(code) = query(request, "code") else {
            return Err(page(StatusCode::BAD_REQUEST, &again));
        };
        let auth = self.auth();
        if let Err(wait) = auth.tries.provider(client) {
            let text = format!("<p>Too many tries. Try again in {}.</p>", minutes(wait));
            return Err(page(StatusCode::TOO_MANY_REQUESTS, &text));
        }
        let Ok(_permit) = auth.providers.room.try_acquire() else {
            return Err(busy());
        };
        let back = self.back(provider, &request.headers);
        let claims = provider.claims(auth.providers.fetcher(), &back, &code, &proof);
        let claims = match claims.await {
            Ok(claims) => claims,
            Err(problem) => {
                log_warn!("signing in with {} failed: {problem}", provider.label);
                let text = format!(
                    "<p>Signing in with {label} did not work. <a href=\"{SIGN_IN}\">Try again</a></p>"
                );
                return Err(page(StatusCode::BAD_GATEWAY, &text));
            }
        };
        let identity = NewIdentity {
            provider: provider.issuer.clone(),
            subject: claims.subject,
            email: claims.email.clone().unwrap_or_default(),
        };
        let taken = || {
            let text = format!(
                "<p>This {label} account belongs to another user of this app. Sign in with it to use that user.</p>"
            );
            page(StatusCode::CONFLICT, &text)
        };
        match started.purpose {
            Purpose::SignIn(next) => {
                let role = match auth.sign_up {
                    SignUp::Open => auth.roles.first().cloned(),
                    SignUp::Invited => None,
                };
                let (secret, new) = new_session(&request.headers);
                let old = session(&request.headers, &self.cookie_name());
                let vouches = claims.vouches;
                let sign_in = move |users: &Users| {
                    if let Some(old) = old {
                        users.end_session(&old)?;
                    }
                    users.sign_in_with(&identity, vouches, &new_id(), role.as_deref(), &new, now())
                };
                let entry = blocking(users, sign_in).await?;
                let email = claims.email.as_deref().unwrap_or_default();
                let unconfirmed = |text: String| Err(page(StatusCode::FORBIDDEN, &text));
                match entry {
                    Entry::In => Ok(self.signed_in(&next, &secret)),
                    Entry::Exists => {
                        let text = format!(
                            "<p>There is an account with <strong>{}</strong> already. <a href=\"{SIGN_IN}\">Sign in</a> as you did before, and then add {label} on your account page.</p>",
                            escape(email)
                        );
                        Err(page(StatusCode::CONFLICT, &text))
                    }
                    Entry::NotInvited => unconfirmed(format!(
                        "<p>Nobody has invited <strong>{}</strong>. Ask whoever runs this app for an invitation.</p>",
                        escape(email)
                    )),
                    Entry::Unconfirmed if email.is_empty() => unconfirmed(format!(
                        "<p>{label} has not told us an email address that it confirms. Sign in another way.</p>"
                    )),
                    Entry::Unconfirmed if auth.mail.post.is_none() => unconfirmed(format!(
                        "<p>{label} does not confirm that <strong>{}</strong> is yours. Ask whoever runs this app for a link to sign in, and then continue with {label} on the page of the link.</p>",
                        escape(email)
                    )),
                    Entry::Unconfirmed => {
                        if let Err(wait) =
                            auth.tries.link(client, &app_data::normalize_email(email))
                        {
                            let text =
                                format!("<p>Too many links. Try again in {}.</p>", minutes(wait));
                            return Err(page(StatusCode::TOO_MANY_REQUESTS, &text));
                        }
                        self.send_link(users, &request.headers, email);
                        let text = format!(
                            "<p>{label} does not confirm that <strong>{}</strong> is yours, so we have sent a link there. Open it, and continue with {label} on its page.</p>
<p>If nothing arrives in a few minutes, look in your spam folder. <a href=\"{EMAIL}\">Ask for another link</a></p>",
                            escape(email)
                        );
                        Ok(page(StatusCode::OK, &text))
                    }
                    Entry::Refused | Entry::Taken => {
                        unconfirmed("<p>You cannot sign in. Ask whoever runs this app.</p>".into())
                    }
                }
            }
            Purpose::Add(id) => {
                let user = self.user(&request.method, &request.headers)?;
                if user.is_none_or(|user| user.id != id) {
                    return Ok(go_to(&format!("{SIGN_IN}?next={ACCOUNT}")));
                }
                let detail = Some(identity.provider.clone());
                let audited = Change {
                    user: id.clone(),
                    action: "linked.add",
                    detail,
                };
                let add = move |users: &Users| users.add_identity(&id, &identity, now());
                match self
                    .audited(users, audited, add, |entry| *entry == Entry::In)
                    .await?
                {
                    Entry::In => Ok(go_to(&format!("{ACCOUNT}?added"))),
                    Entry::Taken => Err(taken()),
                    _ => Ok(go_to(SIGN_IN)),
                }
            }
            Purpose::Link(link) => {
                let (secret, new) = new_session(&request.headers);
                let (link, id) = (hash(&link), new_id());
                let who = self.link_user(users, link, id.clone()).await?;
                let detail = Some(identity.provider.clone());
                let audited = Change {
                    user: who,
                    action: "link.use",
                    detail,
                };
                let use_link = move |users: &Users| {
                    let entering = Entering {
                        identity: Some(&identity),
                        ..Entering::default()
                    };
                    users.use_link(&link, &id, &entering, &new, now())
                };
                let is_in = |entry: &Entry| *entry == Entry::In;
                match self.audited(users, audited, use_link, is_in).await? {
                    Entry::In => Ok(self.signed_in("/", &secret)),
                    Entry::Taken => Err(taken()),
                    _ => Err(self.gone()),
                }
            }
        }
    }
}
