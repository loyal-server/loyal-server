//! Accounts at other providers: Google, GitHub, and any with OpenID Connect. The
//! server talks to them only to turn a code from the browser into an account.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::{Duration, Instant};

use aws_lc_rs::digest;
use base64::Engine;
use base64::prelude::{BASE64_STANDARD, BASE64_URL_SAFE_NO_PAD};
use serde_json::{Map, Value};
use tokio::sync::{Mutex, Semaphore};
use url::Url;

use crate::app::{App, credentials};
use crate::fetch::{Allowed, Content, Fetcher, Outside, Question};
use crate::log::log;
use crate::{Result, is_email};

/// For each request to a provider.
const TIME: Duration = Duration::from_secs(10);
/// How long what a provider says about itself is used.
const KEPT: Duration = Duration::from_secs(60 * 60);
/// Sign-ins that can wait for providers at the same time.
const AT_ONCE: usize = 100;
/// Seconds that clocks may be apart.
const SKEW: f64 = 300.0;
const GOOGLE: &str = "https://accounts.google.com";
const GITHUB: &str = "https://github.com";

/// What happens if the environment lacks the credentials of a provider.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Need {
    /// The server does not start.
    Fail,
    /// The log says so, and the app has no button for it.
    Note,
    /// As in tests, which never reach providers.
    Ignore,
}

#[derive(Debug, Clone, PartialEq)]
enum Kind {
    Google,
    GitHub,
    /// Whether it may be in a private network.
    Oidc {
        private: bool,
    },
}

/// Where a provider takes requests.
#[derive(Debug, Clone)]
struct Places {
    authorize: Url,
    token: Url,
    user: Option<Url>,
    /// Whether the token endpoint wants the credentials in a header.
    basic: bool,
    allowed: Vec<Allowed>,
}

pub struct Provider {
    /// In addresses, such as `google`.
    pub name: String,
    /// For people, such as "Google".
    pub label: String,
    /// What identities are stored by. Stays the same when the app renames it.
    pub issuer: String,
    kind: Kind,
    client_id: String,
    secret: String,
    places: Mutex<Option<(Instant, Arc<Places>)>>,
}

/// What the browser's cookie stands for. Only it can finish what it started.
pub struct Proof {
    pub state: String,
    pub nonce: String,
    verifier: String,
}

impl Proof {
    pub fn of(cookie: &str) -> Self {
        let derive = |purpose: &str| {
            let hash = digest::digest(&digest::SHA256, format!("{purpose} {cookie}").as_bytes());
            BASE64_URL_SAFE_NO_PAD.encode(hash.as_ref())
        };
        Self {
            state: derive("state"),
            nonce: derive("nonce"),
            verifier: derive("verifier"),
        }
    }

    fn challenge(&self) -> String {
        let hash = digest::digest(&digest::SHA256, self.verifier.as_bytes());
        BASE64_URL_SAFE_NO_PAD.encode(hash.as_ref())
    }
}

/// An account, as its provider describes it.
#[derive(Debug, PartialEq)]
pub struct Claims {
    pub subject: String,
    pub email: Option<String>,
    /// Whether the provider vouches that the address is theirs.
    pub vouches: bool,
}

fn url(text: &str) -> Url {
    Url::parse(text).expect("is an address")
}

fn allowed(hosts: &[&str]) -> Vec<Allowed> {
    let allowed = hosts.iter().map(|host| Allowed::parse(&Value::from(*host)));
    allowed.map(|one| one.expect("is a host")).collect()
}

impl Kind {
    /// Those that do not change.
    fn places(&self) -> Option<Places> {
        match self {
            Self::Google => Some(Places {
                authorize: url("https://accounts.google.com/o/oauth2/v2/auth"),
                token: url("https://oauth2.googleapis.com/token"),
                user: Some(url("https://openidconnect.googleapis.com/v1/userinfo")),
                basic: false,
                allowed: allowed(&["oauth2.googleapis.com", "openidconnect.googleapis.com"]),
            }),
            Self::GitHub => Some(Places {
                authorize: url("https://github.com/login/oauth/authorize"),
                token: url("https://github.com/login/oauth/access_token"),
                user: Some(url("https://api.github.com/user")),
                basic: false,
                allowed: allowed(&["github.com", "api.github.com"]),
            }),
            Self::Oidc { .. } => None,
        }
    }
}

fn text<'a>(object: &'a Map<String, Value>, name: &str) -> Option<&'a str> {
    object.get(name).and_then(Value::as_str)
}

/// Some providers write `true` as text.
fn is_true(value: Option<&Value>) -> bool {
    matches!(value, Some(Value::Bool(true))) || value.and_then(Value::as_str) == Some("true")
}

fn json(content: &Content) -> Result<Map<String, Value>> {
    match serde_json::from_str(&content.text()) {
        Ok(Value::Object(object)) => Ok(object),
        _ => Err("it did not answer with a JSON object".into()),
    }
}

/// What a provider says went wrong, without anything that could be a secret.
fn refusal(status: u16, object: &Map<String, Value>) -> String {
    let code = text(object, "error").unwrap_or("no reason");
    let code: String = code
        .chars()
        .filter(char::is_ascii_graphic)
        .take(64)
        .collect();
    format!("it answered {status}: {code}")
}

fn form(pairs: &[(&str, &str)]) -> String {
    let mut form = url::form_urlencoded::Serializer::new(String::new());
    form.extend_pairs(pairs);
    form.finish()
}

/// Only addresses that can be real.
fn address(email: Option<&str>) -> Option<String> {
    let email = email?.trim();
    (email.len() <= 254 && is_email(email)).then(|| email.into())
}

impl Provider {
    fn new(name: &str, label: &str, issuer: &str, kind: Kind, credentials: [String; 2]) -> Self {
        let [client_id, secret] = credentials;
        Self {
            name: name.into(),
            label: label.into(),
            issuer: issuer.into(),
            kind,
            client_id,
            secret,
            places: Mutex::default(),
        }
    }

    fn private(&self) -> bool {
        matches!(self.kind, Kind::Oidc { private: true })
    }

    fn get(&self, url: &Url, token: Option<&str>) -> Question {
        let mut headers = BTreeMap::new();
        headers.insert("accept".into(), "application/json".into());
        if let Some(token) = token {
            headers.insert("authorization".into(), format!("Bearer {token}"));
        }
        if self.kind == Kind::GitHub {
            headers.insert("accept".into(), "application/vnd.github+json".into());
            headers.insert("x-github-api-version".into(), "2022-11-28".into());
        }
        Question {
            url: url.to_string(),
            method: "GET".into(),
            headers,
            body: Content::default(),
        }
    }

    /// From what it publishes about itself, which is kept for a while.
    async fn places(&self, fetcher: &Fetcher) -> Result<Arc<Places>> {
        if let Some(places) = self.kind.places() {
            return Ok(places.into());
        }
        let mut kept = self.places.lock().await;
        if let Some((at, places)) = kept.as_ref()
            && at.elapsed() < KEPT
        {
            return Ok(places.clone());
        }
        let private = self.private();
        let issuer = Url::parse(&self.issuer).map_err(|_| "the issuer is not an address")?;
        let own = vec![Allowed::for_url(&issuer, private)?];
        let address = format!(
            "{}/.well-known/openid-configuration",
            self.issuer.trim_end_matches('/')
        );
        let answer = fetcher.ask(&self.get(&url(&address), None), &own).await?;
        let object = json(&answer.body)?;
        if answer.status != 200 {
            return Err(refusal(answer.status, &object));
        }
        if text(&object, "issuer") != Some(&self.issuer) {
            return Err("it names another issuer than app.config.ts".into());
        }
        let mut allowed = own;
        let mut place = |field: &str| -> Result<Option<Url>> {
            let Some(text) = text(&object, field) else {
                return Ok(None);
            };
            let wrong = || format!("its {field} is not an address that it may use");
            let url = Url::parse(text).map_err(|_| wrong())?;
            if url.scheme() != "https" && !(private && url.scheme() == "http") {
                return Err(wrong());
            }
            allowed.push(Allowed::for_url(&url, private).map_err(|_| wrong())?);
            Ok(Some(url))
        };
        let missing = |field: &str| format!("it does not name its {field}");
        let authorize =
            place("authorization_endpoint")?.ok_or(missing("authorization_endpoint"))?;
        let token = place("token_endpoint")?.ok_or(missing("token_endpoint"))?;
        let user = place("userinfo_endpoint")?;
        let methods = object.get("token_endpoint_auth_methods_supported");
        let methods = methods
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let has = |method: &str| methods.iter().any(|one| one.as_str() == Some(method));
        let places = Arc::new(Places {
            authorize,
            token,
            user,
            // The standard's default.
            basic: methods.is_empty() || has("client_secret_basic"),
            allowed,
        });
        *kept = Some((Instant::now(), places.clone()));
        Ok(places)
    }

    /// Where the browser goes to sign in.
    pub async fn authorize(&self, fetcher: &Fetcher, back: &str, proof: &Proof) -> Result<String> {
        let places = tokio::time::timeout(TIME, self.places(fetcher)).await;
        let places = places.map_err(|_| "it took too long to answer".to_string())??;
        let challenge = proof.challenge();
        let mut pairs = vec![
            ("client_id", self.client_id.as_str()),
            ("redirect_uri", back),
            ("state", &proof.state),
            ("code_challenge", &challenge),
            ("code_challenge_method", "S256"),
        ];
        match self.kind {
            Kind::GitHub => pairs.extend([("scope", "user:email"), ("prompt", "select_account")]),
            Kind::Google | Kind::Oidc { .. } => {
                pairs.extend([
                    ("response_type", "code"),
                    ("scope", "openid email"),
                    ("nonce", &proof.nonce),
                ]);
                if self.kind == Kind::Google {
                    pairs.push(("prompt", "select_account"));
                }
            }
        }
        let mut url = places.authorize.clone();
        url.query_pairs_mut().extend_pairs(pairs);
        Ok(url.into())
    }

    /// Turns the code that came back into the account it stands for.
    pub async fn claims(
        &self,
        fetcher: &Fetcher,
        back: &str,
        code: &str,
        proof: &Proof,
    ) -> Result<Claims> {
        let asking = async {
            let places = self.places(fetcher).await?;
            let tokens = self.tokens(fetcher, &places, back, code, proof).await?;
            match self.kind {
                Kind::GitHub => self.github(fetcher, &places, &tokens).await,
                Kind::Google | Kind::Oidc { .. } => {
                    self.open_id(fetcher, &places, &tokens, proof).await
                }
            }
        };
        match tokio::time::timeout(TIME, asking).await {
            Ok(claims) => claims,
            Err(_) => Err("it took too long to answer".into()),
        }
    }

    async fn tokens(
        &self,
        fetcher: &Fetcher,
        places: &Places,
        back: &str,
        code: &str,
        proof: &Proof,
    ) -> Result<Map<String, Value>> {
        let mut pairs = vec![
            ("grant_type", "authorization_code"),
            ("code", code),
            ("redirect_uri", back),
            ("code_verifier", &proof.verifier),
            ("client_id", &self.client_id),
        ];
        let mut headers = BTreeMap::new();
        headers.insert("accept".into(), "application/json".into());
        let kind = "application/x-www-form-urlencoded";
        headers.insert("content-type".into(), kind.into());
        if places.basic {
            let encoded = |text: &str| form(&[("", text)])[1..].to_string();
            let both = format!("{}:{}", encoded(&self.client_id), encoded(&self.secret));
            let header = format!("Basic {}", BASE64_STANDARD.encode(both));
            headers.insert("authorization".into(), header);
        } else {
            pairs.push(("client_secret", &self.secret));
        }
        let question = Question {
            url: places.token.to_string(),
            method: "POST".into(),
            headers,
            body: Content::Text(form(&pairs)),
        };
        let answer = fetcher.ask(&question, &places.allowed).await?;
        let object = json(&answer.body)?;
        // GitHub says what went wrong with 200.
        if answer.status != 200 || object.contains_key("error") {
            return Err(refusal(answer.status, &object));
        }
        Ok(object)
    }

    /// The ID token comes straight from the provider over TLS, so its signature
    /// adds nothing, as the standard says.
    async fn open_id(
        &self,
        fetcher: &Fetcher,
        places: &Places,
        tokens: &Map<String, Value>,
        proof: &Proof,
    ) -> Result<Claims> {
        let token = text(tokens, "id_token").ok_or("it sent no ID token")?;
        let claims = id_token(token)?;
        self.check(&claims, &proof.nonce, crate::auth::now() as f64)?;
        let subject = text(&claims, "sub").expect("was checked").to_string();
        let mut found = claims;
        if text(&found, "email").is_none()
            && let (Some(user), Some(access)) = (&places.user, text(tokens, "access_token"))
        {
            let question = self.get(user, Some(access));
            let answer = fetcher.ask(&question, &places.allowed).await?;
            let more = json(&answer.body)?;
            if answer.status != 200 {
                return Err(refusal(answer.status, &more));
            }
            if text(&more, "sub") != Some(&subject) {
                return Err("its user info is about another account".into());
            }
            found = more;
        }
        let email = address(text(&found, "email"));
        let is_verified = is_true(found.get("email_verified"));
        // Google vouches only for its own addresses, and for those of organizations
        // that it manages.
        let vouches = match self.kind {
            Kind::Google => {
                let is_gmail = email
                    .as_ref()
                    .is_some_and(|email| email.to_ascii_lowercase().ends_with("@gmail.com"));
                is_verified && (is_gmail || text(&found, "hd").is_some_and(|hd| !hd.is_empty()))
            }
            _ => is_verified,
        };
        Ok(Claims {
            subject,
            vouches: vouches && email.is_some(),
            email,
        })
    }

    fn check(&self, claims: &Map<String, Value>, nonce: &str, now: f64) -> Result<()> {
        let issuer = text(claims, "iss").unwrap_or_default();
        let is_issuer =
            issuer == self.issuer || (self.kind == Kind::Google && issuer == "accounts.google.com");
        if !is_issuer {
            return Err("its ID token is from another issuer".into());
        }
        let audience: Vec<&str> = match claims.get("aud") {
            Some(Value::String(one)) => vec![one],
            Some(Value::Array(all)) => all.iter().filter_map(Value::as_str).collect(),
            _ => Vec::new(),
        };
        let party = text(claims, "azp");
        let is_ours = audience.contains(&self.client_id.as_str())
            && (audience.len() == 1 || party.is_some())
            && party.is_none_or(|party| party == self.client_id);
        if !is_ours {
            return Err("its ID token is for another app".into());
        }
        let ends = claims.get("exp").and_then(Value::as_f64);
        if ends.is_none_or(|ends| ends + SKEW < now) {
            return Err("its ID token has ended".into());
        }
        if text(claims, "nonce") != Some(nonce) {
            return Err("its ID token is for another sign-in".into());
        }
        let subject = text(claims, "sub").unwrap_or_default();
        if subject.is_empty() || subject.len() > 255 {
            return Err("its ID token names no account".into());
        }
        Ok(())
    }

    async fn github(
        &self,
        fetcher: &Fetcher,
        places: &Places,
        tokens: &Map<String, Value>,
    ) -> Result<Claims> {
        let access = text(tokens, "access_token").ok_or("it sent no access token")?;
        let user = places.user.as_ref().expect("GitHub has one");
        let question = self.get(user, Some(access));
        let answer = fetcher.ask(&question, &places.allowed).await?;
        let object = json(&answer.body)?;
        if answer.status != 200 {
            return Err(refusal(answer.status, &object));
        }
        let id = object.get("id").filter(|id| id.as_u64().is_some());
        let subject = id.ok_or("it names no account")?.to_string();
        let emails = user.join("/user/emails").expect("is an address");
        let question = self.get(&emails, Some(access));
        let answer = fetcher.ask(&question, &places.allowed).await?;
        let all = match serde_json::from_str(&answer.body.text()) {
            Ok(Value::Array(all)) if answer.status == 200 => all,
            _ => {
                return Err(format!(
                    "its list of addresses did not come: {}",
                    answer.status
                ));
            }
        };
        // Its own addresses for those who keep theirs private are no use to us.
        let email = all.iter().filter_map(Value::as_object).find_map(|one| {
            let is_it = is_true(one.get("primary")) && is_true(one.get("verified"));
            let email = address(text(one, "email").filter(|_| is_it))?;
            let is_hidden = email.ends_with("@users.noreply.github.com");
            (!is_hidden).then_some(email)
        });
        Ok(Claims {
            subject,
            vouches: email.is_some(),
            email,
        })
    }
}

/// What a JSON Web Token says.
fn id_token(token: &str) -> Result<Map<String, Value>> {
    let wrong = || "its ID token cannot be read".to_string();
    let mut parts = token.split('.');
    let payload = parts.nth(1).ok_or_else(wrong)?;
    let bytes = BASE64_URL_SAFE_NO_PAD.decode(payload.trim_end_matches('='));
    let bytes = bytes.map_err(|_| wrong())?;
    match serde_json::from_slice(&bytes) {
        Ok(Value::Object(claims)) => Ok(claims),
        _ => Err(wrong()),
    }
}

/// All providers of an app, with what they need.
pub struct Providers {
    list: Vec<Provider>,
    fetcher: Fetcher,
    pub(super) room: Arc<Semaphore>,
}

impl Providers {
    /// Takes credentials from the environment, and then from `more`.
    pub fn start(
        app: &App,
        more: &HashMap<String, String>,
        need: Need,
        outside: Outside,
    ) -> Result<Self> {
        let value = |name: &str| {
            let found = std::env::var(name).ok().or_else(|| more.get(name).cloned());
            found.filter(|value| !value.is_empty())
        };
        let mut list = Vec::new();
        let rules = app.sign_in.as_ref();
        for name in rules
            .map(|rules| rules.provider_names())
            .unwrap_or_default()
        {
            let names = credentials(&name);
            let (id, secret) = (value(&names[0]), value(&names[1]));
            let Some(credentials) = id.zip(secret).map(|(id, secret)| [id, secret]) else {
                let problem = format!(
                    "signing in with {name} needs {} and {} in the environment",
                    names[0], names[1]
                );
                match need {
                    Need::Fail => return Err(problem),
                    Need::Note => log!("{problem}. Until then, the app does not offer it"),
                    Need::Ignore => {}
                }
                continue;
            };
            let provider = match name.as_str() {
                "google" => Provider::new(&name, "Google", GOOGLE, Kind::Google, credentials),
                "github" => Provider::new(&name, "GitHub", GITHUB, Kind::GitHub, credentials),
                _ => {
                    let declared = &rules.expect("names come from it").providers[&name];
                    let kind = Kind::Oidc {
                        private: declared.private,
                    };
                    let label = declared.name.trim();
                    Provider::new(&name, label, &declared.issuer, kind, credentials)
                }
            };
            list.push(provider);
        }
        let agent = format!("{}/{}", app.name, app.version);
        Ok(Self {
            list,
            fetcher: Fetcher::new(Vec::new(), agent, outside),
            room: Arc::new(Semaphore::new(AT_ONCE)),
        })
    }

    pub fn all(&self) -> &[Provider] {
        &self.list
    }

    pub fn find(&self, name: &str) -> Option<&Provider> {
        self.list.iter().find(|provider| provider.name == name)
    }

    /// For people, also of a provider that the app no longer has.
    pub fn label<'a>(&'a self, issuer: &'a str) -> &'a str {
        let found = self.list.iter().find(|provider| provider.issuer == issuer);
        found.map_or(issuer, |provider| &provider.label)
    }

    /// Such as "Google, Acme".
    pub fn label_list(&self, linked: &[app_data::Linked]) -> String {
        let labels: Vec<&str> = linked.iter().map(|one| self.label(&one.provider)).collect();
        labels.join(", ")
    }

    pub fn fetcher(&self) -> &Fetcher {
        &self.fetcher
    }
}

#[cfg(test)]
mod tests;
