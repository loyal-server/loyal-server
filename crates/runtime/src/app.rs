//! What an app declares. This comes from app code, so everything is checked.

use std::collections::{BTreeMap, HashMap};
use std::time::Duration;

use app_data::Rights;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::browser::Browser;
use crate::env::{Env, Variable};
use crate::fetch::Allowed;
use crate::pool::Terms;
use crate::schema::Schema;
use crate::text::printable;
use crate::wire::Requests;
use crate::{DATA_DIR, MAIL_FROM, Result, SMTP_URL, SNAPSHOTS, query};

const METHODS: &[&str] = &["GET", "POST", "PUT", "PATCH", "DELETE"];
/// Paths that the server answers itself.
const RESERVED: &[&str] = &["_app", "auth", "mcp", "oauth", ".well-known"];

#[derive(Debug, Clone, Serialize)]
pub struct App {
    pub name: String,
    pub version: String,
    /// Where the app's own code is, which the dashboard links to.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repository: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client: Option<Client>,
    /// Of users. New ones get the first. Without any, the app has no users.
    pub roles: Vec<String>,
    /// Present whenever there are roles.
    #[serde(rename = "signIn", skip_serializing_if = "Option::is_none")]
    pub sign_in: Option<SignIn>,
    /// By name.
    pub scopes: BTreeMap<String, Scope>,
    pub fetch: Fetch,
    /// Values from the environment, by name.
    pub env: BTreeMap<String, Variable>,
    pub browser: Browser,
    /// An object, in which every field has a default.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub settings: Option<Schema>,
    /// Descriptions, by name. All of them are off at first.
    pub features: BTreeMap<String, String>,
    /// What the app counts for itself, by name.
    pub metrics: BTreeMap<String, Metric>,
    pub endpoints: Vec<Endpoint>,
    /// What may be wrong, but is allowed.
    pub warnings: Vec<String>,
}

/// Something the app counts, which its code records with `track`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Metric {
    pub description: String,
    /// The labels by which it is told apart, such as `sku`.
    #[serde(default)]
    pub by: Vec<String>,
    /// `money`: whole numbers of the smallest unit. Without it, a count.
    #[serde(default)]
    pub unit: Option<String>,
    /// `page`: pages can record it too, one at a time.
    #[serde(default)]
    pub from: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SignIn {
    pub sign_up: SignUp,
    #[serde(default)]
    pub password: bool,
    /// Whether users can make API tokens.
    #[serde(default)]
    pub tokens: bool,
    /// Which users add on their account page.
    #[serde(default)]
    pub passkeys: bool,
    #[serde(default)]
    pub google: bool,
    #[serde(default)]
    pub github: bool,
    /// Others with OpenID Connect, by the name in their addresses.
    #[serde(default)]
    pub providers: BTreeMap<String, Provider>,
}

impl SignIn {
    /// The names of all providers other than passwords, as in addresses.
    pub fn provider_names(&self) -> Vec<String> {
        let built_in = [("google", self.google), ("github", self.github)];
        let built_in = built_in.iter().filter(|(_, is_on)| *is_on);
        let built_in = built_in.map(|(name, _)| name.to_string());
        built_in.chain(self.providers.keys().cloned()).collect()
    }
}

/// The environment values with the credentials for a provider.
pub fn credentials(provider: &str) -> [String; 2] {
    let prefix = provider.to_ascii_uppercase();
    [
        format!("{prefix}_CLIENT_ID"),
        format!("{prefix}_CLIENT_SECRET"),
    ]
}

/// A provider with OpenID Connect.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Provider {
    /// For people, as in "Continue with Acme".
    pub name: String,
    /// Such as `https://login.acme.example`.
    pub issuer: String,
    /// Whether it may be on this computer or in a private network, and so without TLS.
    #[serde(default)]
    pub private: bool,
}

/// Who can make an account.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SignUp {
    /// Everyone with an email address.
    Open,
    /// Only people whom the operator invites.
    Invited,
}

/// What endpoints can reach.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Fetch {
    pub allow: Vec<Allowed>,
}

/// Something users can allow a token or an agent to do.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Scope {
    pub access: Access,
    /// Shown to users when they are asked.
    pub description: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Access {
    Read,
    Write,
}

/// A front end with a build of its own. Only the CLI uses this.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Client {
    pub command: String,
    /// The folder with the built files, inside the project.
    pub output: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Endpoint {
    pub file: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub method: String,
    pub path: String,
    pub access: Audience,
    /// What tokens and agents need to call it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    /// `None` if it takes no input.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input: Option<Schema>,
    /// `None` if it returns nothing.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<Schema>,
    /// What can go wrong as part of normal use, by code.
    pub errors: BTreeMap<String, DeclaredError>,
    /// `None` if agents cannot see it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mcp: Option<Exposed>,
    pub limits: Limits,
    /// Whether calls can share a runtime, and so what modules remember.
    pub reuse: bool,
    /// The tables it uses. `None` if it does not use the database.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub db: Option<Rights>,
}

impl Endpoint {
    pub fn terms(&self) -> Terms {
        Terms {
            time: Duration::from_secs_f64(self.limits.seconds),
            memory: self.limits.memory_mb << 20,
            reuse: self.reuse,
            requests: Requests {
                db: self.db.is_some(),
                ..Requests::default()
            },
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Limits {
    pub seconds: f64,
    #[serde(rename = "memoryMB")]
    pub memory_mb: usize,
    #[serde(rename = "bodyKB")]
    pub body_kb: usize,
    /// `None` is half of what the server can run.
    #[serde(rename = "atOnce", skip_serializing_if = "Option::is_none")]
    pub at_once: Option<usize>,
    /// For each client.
    #[serde(rename = "perMinute")]
    pub per_minute: u32,
}

impl Default for Limits {
    fn default() -> Self {
        let terms = Terms::default();
        Self {
            seconds: terms.time.as_secs_f64(),
            memory_mb: terms.memory >> 20,
            body_kb: 1024,
            at_once: None,
            per_minute: 300,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeclaredError {
    pub status: u16,
    /// Sent to whoever made the request.
    pub message: String,
}

/// Who may call an endpoint.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Audience {
    Public,
    /// Everyone who is signed in.
    User,
    #[serde(untagged)]
    Roles(Vec<String>),
}

/// How agents can use an endpoint.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Exposed {
    pub read_only: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct DeclaredMcp {
    expose: bool,
    #[serde(default)]
    read_only: bool,
}

#[derive(Deserialize)]
struct Declared {
    #[serde(default)]
    config: Value,
    endpoints: Vec<DeclaredEndpoint>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DeclaredEndpoint {
    file: String,
    name: Option<Value>,
    description: Option<Value>,
    method: Option<Value>,
    path: Option<Value>,
    access: Option<Value>,
    input: Option<Value>,
    output: Option<Value>,
    errors: Option<Value>,
    scope: Option<Value>,
    mcp: Option<Value>,
    limits: Option<Value>,
    reuse: Option<Value>,
    db: Option<Value>,
    has_handler: Option<bool>,
    /// Whether its source has the word. Good enough for a warning.
    #[serde(default)]
    mentions_fetch: bool,
    #[serde(default)]
    other: Vec<String>,
}

/// Collects every problem, so that all can be fixed at once.
#[derive(Default)]
struct Problems(Vec<String>);

impl Problems {
    fn add(&mut self, file: &str, problem: impl std::fmt::Display) {
        self.0.push(printable(&format!("{file}: {problem}")));
    }

    /// A required text that must pass `check`.
    fn text(
        &mut self,
        file: &str,
        field: &str,
        value: Option<&Value>,
        rule: &str,
        check: impl Fn(&str) -> bool,
    ) -> String {
        match value.and_then(Value::as_str) {
            Some(text) if check(text) => text.into(),
            _ => {
                self.add(file, format!("\"{field}\" must be {rule}"));
                String::new()
            }
        }
    }
}

/// What the server itself answers, in `http.rs`. An app's error with the same
/// code would mean two things.
const OWN_ERRORS: &[&str] = &[
    "busy",
    "cut_off",
    "internal",
    "invalid_input",
    "invalid_json",
    "invalid_token",
    "memory_limit",
    "missing_scope",
    "not_allowed",
    "not_found",
    "not_json",
    "not_ready",
    "sign_in_required",
    "stopped",
    "time_limit",
    "too_large",
    "too_many",
    "too_slow",
    "wrong_host",
    "wrong_method",
    "wrong_origin",
];

/// Environment values that set up the server, now or in later versions.
const OWN_ENV: &[&str] = &[
    DATA_DIR,
    "ENVIRONMENT_NAME",
    MAIL_FROM,
    "PUBLIC_URL",
    SMTP_URL,
    SNAPSHOTS,
    "TRUSTED_PROXIES",
];

/// Long enough for a sentence or two.
fn is_sentence(text: &str) -> bool {
    !text.trim().is_empty() && text.len() <= 500
}

fn is_code(text: &str) -> bool {
    let allowed = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_';
    let starts_well = text.starts_with(|c: char| c.is_ascii_lowercase());
    starts_well && text.len() <= 64 && text.chars().all(allowed)
}

const SETTING_RULE: &str = "the name must be letters, digits and \"_\", such as \"newCheckout\"";

/// Of a setting or a feature. Handlers can then write it after a dot.
fn is_setting(text: &str) -> bool {
    let starts_well = text.starts_with(|c: char| c.is_ascii_alphabetic());
    let allowed = |c: char| c.is_ascii_alphanumeric() || c == '_';
    starts_well && text.len() <= 64 && text.chars().all(allowed)
}

/// Two or more parts, which keeps clear of the names that OAuth gives a meaning,
/// such as "email".
fn is_scope(text: &str) -> bool {
    let allowed = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '-' | '_');
    let part = |part: &str| !part.is_empty() && part.chars().all(allowed);
    text.len() <= 64 && text.contains(':') && text.split(':').all(part)
}

impl Problems {
    /// An object whose values are each a `T`.
    fn map<T: serde::de::DeserializeOwned>(
        &mut self,
        file: &str,
        field: &str,
        value: Option<&Value>,
        rule: &str,
    ) -> BTreeMap<String, T> {
        let Some(value) = value else {
            return BTreeMap::new();
        };
        let Some(values) = value.as_object() else {
            self.add(file, format!("\"{field}\" must be an object"));
            return BTreeMap::new();
        };
        let mut map = BTreeMap::new();
        for (name, value) in values {
            match T::deserialize(value) {
                Ok(value) => drop(map.insert(name.clone(), value)),
                Err(_) => self.add(file, format!("{field}.{name}: must be {rule}")),
            }
        }
        map
    }

    fn scopes(&mut self, file: &str, value: Option<&Value>) -> BTreeMap<String, Scope> {
        let rule = "{ access: \"read\" or \"write\", description: \"...\" }";
        let scopes: BTreeMap<_, Scope> = self.map(file, "scopes", value, rule);
        for (name, scope) in &scopes {
            if !is_scope(name) {
                let rule = "the name must be lowercase and have two parts, such as \"orders:read\"";
                self.add(file, format!("scopes.{name}: {rule}"));
            }
            if !is_sentence(&scope.description) {
                let rule = "the description must be 1 to 500 characters, since users see it";
                self.add(file, format!("scopes.{name}: {rule}"));
            }
        }
        scopes
    }

    fn fetch(&mut self, file: &str, value: Option<&Value>) -> Fetch {
        let Some(value) = value else {
            return Fetch::default();
        };
        let list = match value.as_object() {
            Some(fields) if fields.keys().all(|field| field == "allow") => fields.get("allow"),
            _ => None,
        };
        let Some(list) = list.and_then(Value::as_array) else {
            self.add(file, "\"fetch\" must be { allow: [\"api.example.com\"] }");
            return Fetch::default();
        };
        let mut allow: Vec<Allowed> = Vec::new();
        for entry in list {
            match Allowed::parse(entry) {
                Ok(new) if allow.iter().any(|old| old.host == new.host) => {
                    self.add(file, format!("fetch.allow: {:?} is there twice", new.host));
                }
                Ok(new) => allow.push(new),
                Err(problem) => self.add(file, format!("fetch.allow: {problem}")),
            }
        }
        Fetch { allow }
    }

    fn env(&mut self, file: &str, value: Option<&Value>) -> BTreeMap<String, Variable> {
        let rule = "{ secret: true }, { public: true } or {}";
        let env: BTreeMap<_, Variable> = self.map(file, "env", value, rule);
        for (name, variable) in &env {
            let allowed = |c: char| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_';
            let starts_well = name.starts_with(|c: char| c.is_ascii_uppercase());
            if !starts_well || name.len() > 64 || !name.chars().all(allowed) {
                let rule = "the name must be uppercase, such as \"PAYMENTS_KEY\"";
                self.add(file, format!("env.{name}: {rule}"));
            }
            if OWN_ENV.contains(&name.as_str()) {
                self.add(
                    file,
                    format!("env.{name}: the server uses this name itself"),
                );
            }
            if variable.secret && variable.public {
                self.add(file, format!("env.{name}: a secret cannot be public"));
            }
        }
        env
    }

    fn roles(&mut self, file: &str, value: Option<&Value>) -> Vec<String> {
        let Some(value) = value else {
            return Vec::new();
        };
        let Ok(roles) = Vec::<String>::deserialize(value) else {
            self.add(
                file,
                "\"roles\" must be a list of names, such as [\"customer\", \"staff\"]",
            );
            return Vec::new();
        };
        if roles.is_empty() {
            self.add(
                file,
                "\"roles\" is empty. Leave it out if the app has no users",
            );
        }
        for (index, role) in roles.iter().enumerate() {
            if !is_code(role) {
                let rule = "must be a lowercase name, such as \"customer\"";
                self.add(file, format!("roles: {role:?} {rule}"));
            }
            // They mean something else in "access" and for features.
            if matches!(role.as_str(), "public" | "user" | "on" | "off") {
                self.add(file, format!("roles: the server uses {role:?} itself"));
            }
            if roles[..index].contains(role) {
                self.add(file, format!("roles: {role:?} is there twice"));
            }
        }
        roles
    }

    fn provider(&mut self, file: &str, name: &str, provider: &Provider) {
        let at = format!("signIn.providers.{name}");
        if !is_code(name) {
            let rule = "must be a lowercase name, such as \"acme\"";
            self.add(file, format!("{at}: the name {rule}"));
        }
        if matches!(name, "google" | "github") {
            self.add(file, format!("{at}: use signIn.{name}: true instead"));
        }
        let label = provider.name.trim();
        if label.is_empty() || label.chars().count() > 40 || label.contains(char::is_control) {
            self.add(
                file,
                format!("{at}.name: must be 1 to 40 characters, such as \"Acme\""),
            );
        }
        let rule = "must be an address such as \"https://login.acme.example\"";
        let Ok(url) = url::Url::parse(&provider.issuer) else {
            self.add(file, format!("{at}.issuer: {rule}"));
            return;
        };
        let is_plain =
            url.query().is_none() && url.fragment().is_none() && url.username().is_empty();
        let is_web = url.scheme() == "https" || (url.scheme() == "http" && provider.private);
        if !is_plain || !is_web {
            let more = match provider.private {
                true => "",
                false => ". Only one with private: true can use http://",
            };
            self.add(file, format!("{at}.issuer: {rule}{more}"));
        } else if let Err(problem) = Allowed::for_url(&url, provider.private) {
            let problem = problem.replace("To allow it, write", "Its entry needs");
            self.add(file, format!("{at}.issuer: {problem}"));
        }
    }

    /// Has no default, since guessing wrong about who can sign up is bad either way.
    fn sign_in(
        &mut self,
        file: &str,
        value: Option<&Value>,
        has_roles: bool,
        has_scopes: bool,
    ) -> Option<SignIn> {
        let rule = "{ signUp: \"open\" or \"invited\", password: true }, and maybe tokens, google, github or providers";
        match (value, has_roles) {
            (None, false) => None,
            (Some(_), false) => {
                self.add(
                    file,
                    "\"signIn\" needs \"roles\", such as [\"customer\", \"staff\"]",
                );
                None
            }
            (None, true) => {
                self.add(
                    file,
                    format!("an app with \"roles\" also needs \"signIn\", such as {rule}"),
                );
                None
            }
            (Some(value), true) => {
                let Ok(rules) = SignIn::deserialize(value) else {
                    self.add(file, format!("\"signIn\" must be {rule}"));
                    return None;
                };
                let names = rules.provider_names();
                if !rules.password && !rules.passkeys && names.is_empty() {
                    self.add(
                        file,
                        "signIn: nobody could sign in. Add password: true, or a provider such as google: true",
                    );
                }
                for (name, provider) in &rules.providers {
                    self.provider(file, name, provider);
                }
                if rules.tokens && !has_scopes {
                    self.add(
                        file,
                        "signIn.tokens: needs \"scopes\", since they say what a token can do",
                    );
                }
                Some(rules)
            }
        }
    }

    /// Required, so that nothing becomes public by accident.
    fn access(&mut self, file: &str, value: Option<&Value>, roles: &[String]) -> Audience {
        let audience = match value {
            Some(Value::String(text)) if text == "public" => return Audience::Public,
            Some(Value::String(text)) if text == "user" => Some(Audience::User),
            Some(value) => Vec::deserialize(value).ok().map(Audience::Roles),
            None => None,
        };
        match &audience {
            Some(Audience::Roles(listed)) if !listed.is_empty() => {
                for role in listed.iter().filter(|role| !roles.contains(role)) {
                    self.add(file, format!("access: \"roles\" in app.config.ts does not have {role:?}"));
                }
            }
            Some(Audience::User) if roles.is_empty() => {
                self.add(file, "access: \"user\" needs \"roles\" in app.config.ts");
            }
            Some(Audience::User) => {}
            _ => self.add(file, "\"access\" must be \"public\", \"user\" for everyone who is signed in, or a list of roles such as [\"staff\"]"),
        }
        audience.unwrap_or(Audience::User)
    }

    fn settings(&mut self, file: &str, value: Option<&Value>) -> Option<Schema> {
        let rule = "made with \"schema\" from loyal-server";
        let declared: BTreeMap<String, Value> = self.map(file, "settings", value, rule);
        let mut settings = Vec::new();
        for (name, json) in &declared {
            let place = format!("settings.{name}");
            if !is_setting(name) {
                self.add(file, format!("{place}: {SETTING_RULE}"));
            }
            match Schema::parse(&place, json) {
                // Without one, the app would not work until somebody sets it.
                Ok(schema) if schema.default().is_none() => {
                    self.add(
                        file,
                        format!("{place}: needs a default, such as schema.string().default(\"\")"),
                    );
                }
                Ok(schema) => settings.push((name.as_str(), schema)),
                Err(problem) => self.add(file, problem),
            }
        }
        let fields = settings.iter().map(|(name, schema)| (*name, schema));
        (!settings.is_empty()).then(|| Schema::object(fields))
    }

    fn metrics(&mut self, file: &str, value: Option<&Value>) -> BTreeMap<String, Metric> {
        let Some(value) = value else {
            return BTreeMap::new();
        };
        let rule = "\"metrics\" must be names, each with { description: \"...\" }, and by, unit or from if you like";
        let Ok(metrics) = BTreeMap::<String, Metric>::deserialize(value) else {
            self.add(file, rule);
            return BTreeMap::new();
        };
        if metrics.len() > 50 {
            self.add(file, "\"metrics\": there can be at most 50");
        }
        for (name, metric) in &metrics {
            let mut add = |problem: &str| self.add(file, format!("metrics.{name}: {problem}"));
            if !is_code(name) {
                add("the name must be a lowercase name, such as \"total_spend\"");
            }
            if metric.description.trim().is_empty() || metric.description.len() > 200 {
                add("\"description\" must be text of at most 200 characters");
            }
            if metric.by.len() > 2 || !metric.by.iter().all(|by| is_code(by)) {
                add("\"by\" must be at most 2 lowercase names, such as [\"sku\"]");
            }
            if metric.unit.as_deref().is_some_and(|unit| unit != "money") {
                add("\"unit\" can only be \"money\"");
            }
            if metric.from.as_deref().is_some_and(|from| from != "page") {
                add("\"from\" can only be \"page\"");
            }
            // Anyone can send what pages record.
            if metric.from.is_some() && (metric.unit.is_some() || !metric.by.is_empty()) {
                add("what pages record has no \"unit\" and no \"by\"");
            }
        }
        metrics
    }

    fn features(
        &mut self,
        file: &str,
        value: Option<&Value>,
        settings: Option<&Schema>,
    ) -> BTreeMap<String, String> {
        let rule = "a description, such as \"Use the new checkout page\"";
        let features: BTreeMap<_, String> = self.map(file, "features", value, rule);
        for (name, description) in &features {
            let mut add = |problem: &str| self.add(file, format!("features.{name}: {problem}"));
            if !is_setting(name) {
                add(SETTING_RULE);
            }
            if !is_sentence(description) {
                add("the description must be 1 to 500 characters");
            }
            // The same command changes both.
            if settings.is_some_and(|settings| settings.field(name).is_some()) {
                add("there is also a setting with this name");
            }
        }
        features
    }

    fn browser(&mut self, file: &str, value: Option<&Value>) -> Browser {
        let Some(value) = value else {
            return Browser::default();
        };
        let Ok(browser) = Browser::deserialize(value) else {
            let rule = "{ scripts: [\"https://cdn.example.com\"], connect: [...] }";
            self.add(file, format!("\"browser\" must be like {rule}. It can have scripts, styles, images, fonts, media, connect, frames and features"));
            return Browser::default();
        };
        for problem in browser.problems() {
            self.add(file, problem);
        }
        browser
    }

    /// Other sites can make a browser send a `GET` with the user's cookie, so it must
    /// not change anything.
    fn db(
        &mut self,
        file: &str,
        value: Option<&Value>,
        method: &str,
        is_read_only: bool,
    ) -> Option<Rights> {
        let Ok(rights) = Rights::deserialize(value?) else {
            let rule = "{ read: [\"products\"], write: [\"orders\"] }, with names of tables";
            self.add(file, format!("\"db\" must be like {rule}"));
            return None;
        };
        if !rights.write.is_empty() {
            if method == "GET" {
                self.add(file, "db.write: a GET endpoint cannot change anything. Use another method, such as POST");
            }
            if is_read_only {
                self.add(file, "db.write: the endpoint is \"readOnly\" for agents, so it cannot change anything");
            }
        }
        Some(rights)
    }

    fn errors(&mut self, file: &str, value: Option<&Value>) -> BTreeMap<String, DeclaredError> {
        let rule = "{ status: 404, message: \"...\" }";
        let errors: BTreeMap<_, DeclaredError> = self.map(file, "errors", value, rule);
        for (code, error) in &errors {
            let mut add = |problem: &str| self.add(file, format!("errors.{code}: {problem}"));
            if !is_code(code) {
                add("the code must be lowercase, such as \"unknown_sku\"");
            } else if OWN_ERRORS.contains(&code.as_str()) {
                add("the server uses this code itself");
            }
            if !(400..500).contains(&error.status) {
                add("the status must be from 400 to 499");
            }
            if !is_sentence(&error.message) {
                add("the message must be 1 to 500 characters");
            }
        }
        errors
    }

    fn limits(&mut self, file: &str, value: Option<&Value>) -> Limits {
        let mut limits = Limits::default();
        let Some(value) = value else {
            return limits;
        };
        let Some(values) = value.as_object() else {
            self.add(file, "\"limits\" must be an object");
            return limits;
        };
        for (name, value) in values {
            let mut read = |least: f64, most: f64, is_whole: bool| {
                let number = value.as_f64().filter(|number| {
                    (least..=most).contains(number) && (!is_whole || number.fract() == 0.0)
                });
                if number.is_none() {
                    let kind = if is_whole {
                        "a whole number"
                    } else {
                        "a number"
                    };
                    let rule = format!("limits.{name}: must be {kind} from {least} to {most}");
                    self.add(file, rule);
                }
                number.unwrap_or(least)
            };
            match name.as_str() {
                "seconds" => limits.seconds = read(0.1, 60.0, false),
                // Less could be too little for the app itself.
                "memoryMB" => limits.memory_mb = read(64.0, 512.0, true) as usize,
                "bodyKB" => limits.body_kb = read(1.0, 8192.0, true) as usize,
                "atOnce" => limits.at_once = Some(read(1.0, 10_000.0, true) as usize),
                "perMinute" => limits.per_minute = read(1.0, 10_000_000.0, true) as u32,
                _ => self.add(file, format!("limits.{name}: there is no such limit")),
            }
        }
        limits
    }

    /// Checks everything that agents and the users who approve them rely on.
    fn exposed(
        &mut self,
        file: &str,
        value: Option<&Value>,
        scope: Option<&Scope>,
        description: Option<&str>,
        input: Option<&Schema>,
    ) -> Option<Exposed> {
        let Ok(mcp) = DeclaredMcp::deserialize(value?) else {
            let rule = "{ expose: true, readOnly: true }";
            let hint = match value.and_then(|value| value.get("scope")) {
                Some(_) => ". The scope belongs to the endpoint itself, as \"scope\"",
                None => "",
            };
            self.add(file, format!("\"mcp\" must be like {rule}{hint}"));
            return None;
        };
        if !mcp.expose {
            return None;
        }
        if !description.is_some_and(|text| !text.trim().is_empty()) {
            self.add(file, "mcp: agents need a \"description\" of the endpoint");
        }
        if input.is_some_and(|input| !input.is_object()) {
            self.add(file, "mcp: agents can only send an object as \"input\"");
        }
        match scope {
            None => self.add(file, "mcp: an exposed endpoint needs a \"scope\""),
            // Users would allow reading, and get changes.
            Some(scope) if scope.access == Access::Read && !mcp.read_only => {
                let rule = "so the endpoint must be \"readOnly\"";
                self.add(file, format!("mcp: the scope is only for reading, {rule}"));
            }
            Some(_) => {}
        }
        Some(Exposed {
            read_only: mcp.read_only,
        })
    }

    fn scope<'a>(
        &mut self,
        file: &str,
        value: Option<&Value>,
        scopes: &'a BTreeMap<String, Scope>,
    ) -> Option<(&'a String, &'a Scope)> {
        let Some(name) = value?.as_str() else {
            self.add(
                file,
                "\"scope\" must be a name from \"scopes\" in app.config.ts",
            );
            return None;
        };
        let found = scopes.get_key_value(name);
        if found.is_none() {
            self.add(
                file,
                format!("app.config.ts does not declare the scope \"{name}\""),
            );
        }
        found
    }
}

fn is_name(text: &str) -> bool {
    let allowed = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_');
    // It becomes part of a file name.
    let starts_well = text.starts_with(|c: char| c.is_ascii_alphanumeric());
    starts_well && text.len() <= 64 && text.chars().all(allowed)
}

/// Only characters that mean the same before and after decoding a URL.
fn is_path(text: &str) -> bool {
    let allowed = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '~');
    let part = |part: &str| !matches!(part, "" | "." | "..") && part.chars().all(allowed);
    text.len() <= 256
        && text
            .strip_prefix('/')
            .is_some_and(|t| t.split('/').all(part))
}

impl App {
    /// Whether the environment, together with `more`, has all values that the app
    /// needs.
    pub fn check_environment(&self, more: &HashMap<String, String>) -> Result<()> {
        Env::read(&self.env, more, |name| std::env::var_os(name)).map(drop)
    }

    pub fn parse(description: &str) -> Result<Self> {
        let declared: Declared = serde_json::from_str(description)
            .map_err(|error| format!("the app describes itself in an unexpected way: {error}"))?;
        let mut problems = Problems::default();

        let config = "app.config.ts";
        let fields = declared.config.as_object().cloned().unwrap_or_default();
        let rule = "a name of letters, digits, \".\", \"-\" or \"_\"";
        let name = problems.text(config, "name", fields.get("name"), rule, is_name);
        let rule = "a version such as \"1.0.0\"";
        let version = problems.text(config, "version", fields.get("version"), rule, is_name);
        for field in fields.keys() {
            if !matches!(
                field.as_str(),
                "name"
                    | "version"
                    | "repository"
                    | "client"
                    | "scopes"
                    | "fetch"
                    | "env"
                    | "browser"
                    | "settings"
                    | "features"
                    | "metrics"
                    | "roles"
                    | "signIn"
            ) {
                problems.add(config, format!("\"{field}\" is not supported yet"));
            }
        }

        let repository = fields.get("repository").and_then(|value| {
            let is_address = |text: &&str| {
                let url = url::Url::parse(text).ok();
                // Without a password, which would be shown.
                url.is_some_and(|url| {
                    url.scheme() == "https" && url.username().is_empty() && url.password().is_none()
                }) && text.len() <= 300
            };
            let address = value.as_str().filter(is_address).map(String::from);
            if address.is_none() {
                let rule =
                    "\"repository\" must be an address such as \"https://github.com/you/shop\"";
                problems.add(config, rule);
            }
            address
        });

        let client = fields.get("client").and_then(|client| {
            let client = Client::deserialize(client);
            let rule = "\"client\" must be { command: \"...\", output: \"...\" }";
            client.map_err(|_| problems.add(config, rule)).ok()
        });

        let roles = problems.roles(config, fields.get("roles"));
        let has_roles = fields.contains_key("roles");
        let scopes = problems.scopes(config, fields.get("scopes"));
        let sign_in = fields.get("signIn");
        let sign_in = problems.sign_in(config, sign_in, has_roles, !scopes.is_empty());

        let fetch = problems.fetch(config, fields.get("fetch"));
        let env = problems.env(config, fields.get("env"));
        for name in sign_in.iter().flat_map(SignIn::provider_names) {
            for value in credentials(&name) {
                if env.contains_key(&value) {
                    let problem =
                        format!("env.{value}: the server uses this name itself, for signing in");
                    problems.add(config, problem);
                }
            }
        }
        let browser = problems.browser(config, fields.get("browser"));
        let settings = problems.settings(config, fields.get("settings"));
        let features = problems.features(config, fields.get("features"), settings.as_ref());
        let metrics = problems.metrics(config, fields.get("metrics"));

        let (mut endpoints, mut warnings) = (Vec::new(), Vec::new());
        let (mut names, mut routes) = (HashMap::new(), HashMap::new());
        for endpoint in declared.endpoints {
            let file = endpoint.file.as_str();
            let Some(has_handler) = endpoint.has_handler else {
                problems.add(file, "the default export must be an endpoint");
                continue;
            };
            let rule = "a name such as \"orders.create\"";
            let name = problems.text(file, "name", endpoint.name.as_ref(), rule, is_name);
            let rule = "a path such as \"/api/orders\"";
            let path = problems.text(file, "path", endpoint.path.as_ref(), rule, is_path);
            let method = endpoint.method.unwrap_or_else(|| "POST".into());
            let rule = format!("one of {}", METHODS.join(", "));
            let method = problems.text(file, "method", Some(&method), &rule, |method| {
                METHODS.contains(&method)
            });
            let first = path.split('/').nth(1).unwrap_or_default();
            if RESERVED.contains(&first) {
                problems.add(file, format!("the server uses \"/{first}\" itself"));
            }
            let access = problems.access(file, endpoint.access.as_ref(), &roles);
            if !has_handler {
                problems.add(file, "\"handler\" must be a function");
            }
            // Ignoring one could mean ignoring a rule the developer relies on.
            for field in &endpoint.other {
                problems.add(file, format!("\"{field}\" is not supported yet"));
            }
            let mut schema = |field: &str, json: Option<Value>| {
                let schema = Schema::parse(field, &json?);
                let schema = schema.map_err(|problem| problems.add(file, problem));
                schema.ok()
            };
            let input = schema("input", endpoint.input);
            let output = schema("output", endpoint.output);
            let description = match endpoint.description {
                None => None,
                Some(Value::String(text)) => Some(text),
                Some(_) => {
                    problems.add(file, "\"description\" must be text");
                    None
                }
            };
            if let Some(input) = input.as_ref().filter(|_| query::is_used_by(&method))
                && let Err(problem) = input.check_for_query()
            {
                let problem =
                    format!("input: {problem}, since {method} requests have it in the address");
                problems.add(file, problem);
            }
            let errors = problems.errors(file, endpoint.errors.as_ref());
            let limits = problems.limits(file, endpoint.limits.as_ref());
            let reuse = match endpoint.reuse {
                None => false,
                Some(Value::Bool(reuse)) => reuse,
                Some(_) => {
                    problems.add(file, "\"reuse\" must be true or false");
                    false
                }
            };
            let scope = problems.scope(file, endpoint.scope.as_ref(), &scopes);
            let mcp = problems.exposed(
                file,
                endpoint.mcp.as_ref(),
                scope.map(|(_, scope)| scope),
                description.as_deref(),
                input.as_ref(),
            );
            let is_read_only = mcp.as_ref().is_some_and(|mcp| mcp.read_only);
            let db = problems.db(file, endpoint.db.as_ref(), &method, is_read_only);
            let is_for_reading = scope.is_some_and(|(_, scope)| scope.access == Access::Read);
            if is_for_reading && db.as_ref().is_some_and(|db| !db.write.is_empty()) {
                problems.add(file, "db.write: the scope is only for reading, so the endpoint cannot change anything");
            }
            if is_read_only && endpoint.mentions_fetch && !fetch.allow.is_empty() {
                let warning = "is \"readOnly\" but uses fetch. Make sure that it changes nothing on other servers";
                warnings.push(printable(&format!("{file}: {warning}")));
            }
            if let Some(other) = names.insert(name.clone(), file.to_string())
                && !name.is_empty()
            {
                problems.add(file, format!("the name \"{name}\" is also used in {other}"));
            }
            let route = format!("{method} {path}");
            if let Some(other) = routes.insert(route.clone(), file.to_string())
                && !path.is_empty()
            {
                problems.add(file, format!("\"{route}\" is also used in {other}"));
            }
            endpoints.push(Endpoint {
                file: endpoint.file,
                name,
                description,
                method,
                path,
                access,
                scope: scope.map(|(name, _)| name.clone()),
                input,
                output,
                errors,
                mcp,
                limits,
                reuse,
                db,
            });
        }
        if problems.0.is_empty() {
            Ok(Self {
                name,
                version,
                repository,
                client,
                roles,
                sign_in,
                scopes,
                fetch,
                env,
                browser,
                settings,
                features,
                metrics,
                endpoints,
                warnings: [warnings, deprecated_keys(description, DEPRECATED)].concat(),
            })
        } else {
            Err(problems.0.join("\n"))
        }
    }
}

/// A key that still works, until a major version removes it.
pub struct Deprecated {
    /// In `app.config.ts`, such as `signIn.password`, or in each endpoint's
    /// definition, after `endpoint.`, such as `endpoint.limits`.
    pub key: &'static str,
    /// What to use instead.
    pub instead: &'static str,
}

/// Nothing yet. Each entry stays for at least one minor version.
const DEPRECATED: &[Deprecated] = &[];

/// Where the app's declarations use a deprecated key, as warnings.
fn deprecated_keys(description: &str, table: &[Deprecated]) -> Vec<String> {
    let Ok(declared) = serde_json::from_str::<Value>(description) else {
        return Vec::new();
    };
    let has = |at: &Value, key: &str| {
        let found = key.split('.').try_fold(at, |at, part| at.get(part));
        found.is_some_and(|value| !value.is_null())
    };
    let warning = |file: &str, key: &str, instead: &str| {
        printable(&format!(
            "{file}: \"{key}\" is deprecated. It still works, until a major version removes it. {instead}"
        ))
    };
    let mut warnings = Vec::new();
    for Deprecated { key, instead } in table {
        match key.strip_prefix("endpoint.") {
            Some(key) => {
                let endpoints = declared["endpoints"].as_array().into_iter().flatten();
                for endpoint in endpoints.filter(|endpoint| has(endpoint, key)) {
                    let file = endpoint["file"].as_str().unwrap_or("an endpoint");
                    warnings.push(warning(file, key, instead));
                }
            }
            None if has(&declared["config"], key) => {
                warnings.push(warning("app.config.ts", key, instead));
            }
            None => {}
        }
    }
    warnings
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn endpoint(changes: Value) -> Value {
        let mut endpoint = json!({
            "file": "endpoints/a.ts", "name": "a", "path": "/api/a", "access": "public",
            "hasHandler": true, "other": [],
        });
        let changes = changes.as_object().unwrap().clone();
        endpoint.as_object_mut().unwrap().extend(changes);
        endpoint
    }

    #[test]
    fn metrics_are_declared_with_care() {
        let config = |metrics: Value| json!({ "name": "a", "version": "1", "metrics": metrics });
        let good = json!({ "total_spend": { "description": "Spent", "unit": "money" },
            "seen": { "description": "Seen", "from": "page" } });
        assert_eq!(parse(config(good), &[]).unwrap().metrics.len(), 2);
        for wrong in [
            json!({ "Total": { "description": "a" } }),
            json!({ "a": {} }),
            json!({ "a": { "description": "a", "by": ["a", "b", "c"] } }),
            json!({ "a": { "description": "a", "unit": "euro" } }),
            json!({ "a": { "description": "a", "from": "page", "unit": "money" } }),
            json!({ "a": { "description": "a", "extra": 1 } }),
        ] {
            assert!(parse(config(wrong.clone()), &[]).is_err(), "{wrong}");
        }
    }

    #[test]
    fn the_repository_is_an_https_address() {
        let config = |address: Value| json!({ "name": "a", "version": "1", "repository": address });
        let app = parse(config(json!("https://github.com/a/shop")), &[]).unwrap();
        assert_eq!(app.repository.as_deref(), Some("https://github.com/a/shop"));
        for wrong in [
            json!("http://github.com/a/shop"),
            json!("javascript:alert(1)"),
            json!("https://rob:secret@github.com/a/shop"),
            json!(1),
        ] {
            let problems = parse(config(wrong.clone()), &[]).unwrap_err();
            assert!(
                problems.contains("\"repository\" must be"),
                "{wrong}: {problems}"
            );
        }
    }

    #[test]
    fn deprecated_keys_are_warned_of_where_they_are() {
        let table = [
            Deprecated {
                key: "signIn.openSignUp",
                instead: "Use signIn.signUp.",
            },
            Deprecated {
                key: "endpoint.limits.calls",
                instead: "Use limits.perMinute.",
            },
        ];
        let description = json!({
            "config": { "name": "a", "signIn": { "openSignUp": true } },
            "endpoints": [
                { "file": "endpoints/a.ts", "limits": { "calls": 5 } },
                { "file": "endpoints/b.ts", "limits": {} },
            ],
        });
        assert_eq!(
            deprecated_keys(&description.to_string(), &table),
            [
                "app.config.ts: \"signIn.openSignUp\" is deprecated. It still works, until a major version removes it. Use signIn.signUp.",
                "endpoints/a.ts: \"limits.calls\" is deprecated. It still works, until a major version removes it. Use limits.perMinute.",
            ]
        );
        let none = json!({ "config": { "signIn": { "openSignUp": null } }, "endpoints": [] });
        assert!(deprecated_keys(&none.to_string(), &table).is_empty());
    }

    fn parse(config: Value, endpoints: &[Value]) -> Result<App> {
        App::parse(&json!({ "config": config, "endpoints": endpoints }).to_string())
    }

    #[test]
    fn accepts_a_complete_app() {
        let client = json!({ "command": "make", "output": "out" });
        let config = json!({ "name": "shop", "version": "1.2.3-beta", "client": client });
        let get = json!({ "name": "b", "method": "GET", "description": "Reads" });
        let app = parse(config, &[endpoint(json!({})), endpoint(get)]).unwrap();
        assert_eq!(app.endpoints[0].method, "POST");
        assert_eq!(app.endpoints[1].description.as_deref(), Some("Reads"));
        assert_eq!(app.client.unwrap().output, "out");
    }

    #[test]
    fn refuses_anything_unclear() {
        let cases = [
            (json!({ "access": null }), "\"access\" must be \"public\""),
            (json!({ "access": [] }), "\"access\" must be \"public\""),
            (
                json!({ "access": "user" }),
                "access: \"user\" needs \"roles\"",
            ),
            (
                json!({ "access": ["staff"] }),
                "access: \"roles\" in app.config.ts does not have \"staff\"",
            ),
            (
                json!({ "access": "admin" }),
                "\"access\" must be \"public\"",
            ),
            (
                json!({ "other": ["rateLimit"] }),
                "\"rateLimit\" is not supported",
            ),
            (
                json!({ "hasHandler": false }),
                "\"handler\" must be a function",
            ),
            (json!({ "hasHandler": null }), "must be an endpoint"),
            (json!({ "name": "a b" }), "\"name\" must be"),
            (json!({ "method": "get" }), "\"method\" must be"),
            (json!({ "description": 1 }), "\"description\" must be"),
            (json!({ "path": "/auth/x" }), "the server uses \"/auth\""),
            (json!({ "path": "/mcp" }), "the server uses \"/mcp\""),
        ];
        let config = json!({ "name": "a", "version": "1" });
        for (changes, problem) in cases {
            let error = parse(config.clone(), &[endpoint(changes)]).unwrap_err();
            assert!(error.contains(problem), "{error}");
        }
        for path in [
            "", "/", "a", "/a/", "//a", "/a/../b", "/a%20b", "/a?b", "/:id", "/é",
        ] {
            let error = parse(config.clone(), &[endpoint(json!({ "path": path }))]).unwrap_err();
            assert!(error.contains("\"path\" must be"), "{path}: {error}");
        }
        for name in ["", "a b", "../a", "-a", "."] {
            let config = json!({ "name": name, "version": "1" });
            assert!(parse(config, &[]).unwrap_err().contains("\"name\" must be"));
        }
        for config in [
            json!(null),
            json!([]),
            json!({ "name": "a" }),
            json!({ "name": "a", "version": 1 }),
        ] {
            assert!(
                parse(config, &[])
                    .unwrap_err()
                    .contains("\"version\" must be")
            );
        }
        let client = json!({ "name": "a", "version": "1", "client": { "command": "x" } });
        assert!(
            parse(client, &[])
                .unwrap_err()
                .contains("\"client\" must be")
        );
    }

    #[test]
    fn checks_what_agents_and_users_rely_on() {
        let config = |scopes: Value| json!({ "name": "a", "version": "1", "scopes": scopes });
        let scopes = json!({
            "a:read": { "access": "read", "description": "See" },
            "a:write": { "access": "write", "description": "Change" },
        });
        let exposed = |scope: &str, mcp: Value| json!({ "description": "Does it", "scope": scope, "mcp": mcp });
        let reads = json!({ "expose": true, "readOnly": true });
        for (scope, mcp, read_only) in [
            ("a:write", json!({ "expose": true }), Some(false)),
            ("a:read", reads, Some(true)),
            ("a:read", json!({ "expose": false }), None),
        ] {
            let app = parse(config(scopes.clone()), &[endpoint(exposed(scope, mcp))]).unwrap();
            assert_eq!(app.endpoints[0].scope.as_deref(), Some(scope));
            let found = app.endpoints[0].mcp.as_ref().map(|mcp| mcp.read_only);
            assert_eq!(found, read_only);
        }
        let good = json!({ "expose": true });
        for (changes, problem) in [
            (
                json!({ "scope": "a:write", "mcp": good }),
                "agents need a \"description\"",
            ),
            (exposed("a:read", json!(true)), "\"mcp\" must be like"),
            (
                exposed("a:read", json!({ "expose": "true" })),
                "\"mcp\" must be like",
            ),
            (
                exposed("a:read", json!({ "expose": true, "readonly": true })),
                "\"mcp\" must be like",
            ),
            (
                exposed("a:read", json!({ "expose": true, "scope": "a:read" })),
                "The scope belongs to the endpoint itself",
            ),
            (
                json!({ "description": "x", "mcp": good }),
                "needs a \"scope\"",
            ),
            (json!({ "scope": 1 }), "\"scope\" must be a name"),
            (
                json!({ "scope": "b:c" }),
                "does not declare the scope \"b:c\"",
            ),
            (exposed("a:read", good.clone()), "only for reading"),
            (
                json!({ "scope": "a:read", "db": { "write": ["a"] } }),
                "db.write: the scope is only for reading",
            ),
            (
                json!({ "description": "x", "scope": "a:write", "mcp": good, "input": { "type": "string" } }),
                "can only send an object",
            ),
        ] {
            let error = parse(config(scopes.clone()), &[endpoint(changes)]).unwrap_err();
            assert!(error.contains(problem), "{problem}: {error}");
        }
        for (scopes, problem) in [
            (json!([]), "\"scopes\" must be an object"),
            (
                json!({ "email": { "access": "read", "description": "x" } }),
                "two parts",
            ),
            (
                json!({ "A:b": { "access": "read", "description": "x" } }),
                "must be lowercase",
            ),
            (
                json!({ "a:b": { "access": "read", "description": " " } }),
                "users see it",
            ),
            (
                json!({ "a:b": { "access": "all", "description": "x" } }),
                "scopes.a:b: must be {",
            ),
        ] {
            let error = parse(config(scopes), &[]).unwrap_err();
            assert!(error.contains(problem), "{problem}: {error}");
        }
    }

    #[test]
    fn checks_errors_and_queries() {
        let config = json!({ "name": "a", "version": "1" });
        let error = |code: &str, status: u32, message: &str| json!({ "errors": { code: { "status": status, "message": message } } });
        assert!(parse(config.clone(), &[endpoint(error("gone", 410, "Gone"))]).is_ok());
        let list = json!({ "type": "array", "items": { "type": "string" } });
        let object = |field: &Value| json!({ "type": "object", "additionalProperties": false, "properties": { "f": field } });
        let get = |input: Value| json!({ "method": "GET", "input": input });
        assert!(parse(config.clone(), &[endpoint(get(object(&list)))]).is_ok());
        let lists = json!({ "type": "array", "items": list });
        for (changes, problem) in [
            (
                error("Gone", 410, "x"),
                "errors.Gone: the code must be lowercase",
            ),
            (
                error("internal", 410, "x"),
                "the server uses this code itself",
            ),
            (error("gone", 200, "x"), "the status must be"),
            (error("gone", 500, "x"), "the status must be"),
            (error("gone", 410, ""), "the message must be"),
            (
                json!({ "errors": { "gone": 410 } }),
                "errors.gone: must be {",
            ),
            (json!({ "errors": false }), "\"errors\" must be an object"),
            (json!({ "reuse": 1 }), "\"reuse\" must be true or false"),
            (json!({ "limits": 5 }), "\"limits\" must be an object"),
            (
                json!({ "limits": { "seconds": 0 } }),
                "limits.seconds: must be a number from 0.1 to 60",
            ),
            (
                json!({ "limits": { "seconds": null } }),
                "limits.seconds: must be a number",
            ),
            (
                json!({ "limits": { "memoryMB": 64.5 } }),
                "must be a whole number from 64 to 512",
            ),
            (
                json!({ "limits": { "bodyKB": 9000 } }),
                "limits.bodyKB: must be",
            ),
            (
                json!({ "limits": { "atOnce": 0 } }),
                "limits.atOnce: must be",
            ),
            (
                json!({ "limits": { "perMinute": 0.5 } }),
                "limits.perMinute: must be a whole number from 1 to",
            ),
            (
                json!({ "limits": { "time": 5 } }),
                "limits.time: there is no such limit",
            ),
            (get(json!({ "type": "string" })), "input: must be an object"),
            (get(object(&lists)), "input: \"f\" can only be text"),
            (get(object(&object(&list))), "input: \"f\" can only be text"),
            (
                get(json!({ "anyOf": [object(&list), { "type": "null" }] })),
                "cannot be null",
            ),
        ] {
            let found = parse(config.clone(), &[endpoint(changes)]).unwrap_err();
            assert!(found.contains(problem), "{problem}: {found}");
        }
    }

    #[test]
    fn checks_what_endpoints_can_fetch() {
        let config = |fetch: Value| {
            let scopes = json!({ "a:read": { "access": "read", "description": "See" } });
            json!({ "name": "a", "version": "1", "scopes": scopes, "fetch": fetch })
        };
        let mcp = json!({ "expose": true, "readOnly": true });
        let reads = endpoint(
            json!({ "description": "x", "scope": "a:read", "mcp": mcp, "mentionsFetch": true }),
        );
        let some = config(json!({ "allow": ["b.example"] }));
        let app = parse(some.clone(), std::slice::from_ref(&reads)).unwrap();
        assert_eq!(app.fetch.allow[0].host, "b.example");
        assert_eq!(app.warnings.len(), 1, "{:?}", app.warnings);
        let app = parse(config(json!({ "allow": [] })), &[reads]).unwrap();
        assert!(app.warnings.is_empty(), "{:?}", app.warnings);
        let writes = endpoint(json!({ "mentionsFetch": true }));
        assert!(parse(some, &[writes]).unwrap().warnings.is_empty());
        for (fetch, problem) in [
            (json!(null), "\"fetch\" must be {"),
            (json!(["b.example"]), "\"fetch\" must be {"),
            (json!({ "allow": "b.example" }), "\"fetch\" must be {"),
            (json!({ "allow": [], "deny": [] }), "\"fetch\" must be {"),
            (
                json!({ "allow": ["b.example", { "host": "b.example", "private": true }] }),
                "is there twice",
            ),
            (json!({ "allow": ["*.example"] }), "fetch.allow: "),
        ] {
            let error = parse(config(fetch), &[]).unwrap_err();
            assert!(error.contains(problem), "{problem}: {error}");
        }
    }

    #[test]
    fn checks_what_endpoints_do_with_data() {
        let scopes = json!({ "a:read": { "access": "read", "description": "See" } });
        let config = json!({ "name": "a", "version": "1", "scopes": scopes });
        let parse = |changes| parse(config.clone(), &[endpoint(changes)]);
        let both = json!({ "read": ["a"], "write": ["b"] });
        let app = parse(json!({ "db": both })).unwrap();
        let db = app.endpoints[0].db.as_ref().unwrap();
        assert!(db.read == ["a"] && db.write == ["b"]);
        assert!(app.endpoints[0].terms().requests.db);
        assert!(!parse(json!({})).unwrap().endpoints[0].terms().requests.db);
        let reads = json!({ "read": ["a"] });
        assert!(parse(json!({ "method": "GET", "db": reads })).is_ok());

        let mcp = json!({ "expose": true, "readOnly": true });
        for (changes, problem) in [
            (json!({ "db": true }), "\"db\" must be like {"),
            (json!({ "db": { "read": "a" } }), "\"db\" must be like {"),
            (json!({ "db": { "reads": ["a"] } }), "\"db\" must be like {"),
            (
                json!({ "db": both, "method": "GET" }),
                "a GET endpoint cannot change",
            ),
            (
                json!({ "db": both, "description": "x", "scope": "a:read", "mcp": mcp }),
                "is \"readOnly\" for agents, so it cannot change",
            ),
        ] {
            let error = parse(changes).unwrap_err();
            assert!(error.contains(problem), "{problem}: {error}");
        }
    }

    #[test]
    fn checks_declared_environment_values() {
        let config = |env: Value| json!({ "name": "a", "version": "1", "env": env });
        let good = json!({ "A_1": { "secret": true }, "B": { "public": true }, "C": {} });
        let app = parse(config(good), &[]).unwrap();
        assert!(app.env["A_1"].secret && app.env["B"].public);
        for (env, problem) in [
            (json!(["A"]), "\"env\" must be an object"),
            (json!({ "A": "value" }), "env.A: must be {"),
            (json!({ "A": { "secrt": true } }), "env.A: must be {"),
            (
                json!({ "A": { "secret": true, "public": true } }),
                "cannot be public",
            ),
            (json!({ "PUBLIC_URL": {} }), "the server uses this name"),
            (json!({ "a": {} }), "must be uppercase"),
            (json!({ "A=B": {} }), "must be uppercase"),
            (json!({ "__proto__x": {} }), "must be uppercase"),
        ] {
            let error = parse(config(env), &[]).unwrap_err();
            assert!(error.contains(problem), "{problem}: {error}");
        }
    }

    #[test]
    fn refuses_two_endpoints_for_one_address() {
        let config = json!({ "name": "a", "version": "1" });
        let twice = [
            endpoint(json!({})),
            endpoint(json!({ "file": "endpoints/b.ts" })),
        ];
        let error = parse(config, &twice).unwrap_err();
        assert!(
            error.contains("the name \"a\" is also used in endpoints/a.ts"),
            "{error}"
        );
        assert!(
            error.contains("\"POST /api/a\" is also used in endpoints/a.ts"),
            "{error}"
        );
    }

    #[test]
    fn settings_need_defaults_and_names_of_their_own() {
        let config = |settings: Value, features: Value| {
            let config =
                json!({ "name": "a", "version": "1", "settings": settings, "features": features });
            App::parse(&json!({ "config": config, "endpoints": [] }).to_string())
        };
        let text = json!({ "type": "string", "default": "" });
        let app = config(json!({ "banner": text }), json!({ "new_one": "Does it" })).unwrap();
        assert!(app.settings.unwrap().field("banner").is_some());
        assert_eq!(app.features["new_one"], "Does it");
        assert!(config(json!({}), json!({})).unwrap().settings.is_none());
        for (settings, features, expected) in [
            (json!([]), json!({}), "\"settings\" must be an object"),
            (
                json!({ "a": { "type": "string" } }),
                json!({}),
                "settings.a: needs a default",
            ),
            (
                json!({ "a": 1 }),
                json!({}),
                "settings.a: must be made with",
            ),
            (
                json!({ "a-b": text }),
                json!({}),
                "settings.a-b: the name must be",
            ),
            (
                json!({ "__proto__": text }),
                json!({}),
                "settings.__proto__: the name must be",
            ),
            (
                json!({}),
                json!({ "a": true }),
                "features.a: must be a description",
            ),
            (
                json!({}),
                json!({ "a": "" }),
                "features.a: the description must be",
            ),
            (
                json!({}),
                json!({ "1a": "b" }),
                "features.1a: the name must be",
            ),
            (
                json!({ "a": text }),
                json!({ "a": "b" }),
                "features.a: there is also a setting",
            ),
        ] {
            let problem = config(settings, features).unwrap_err();
            assert!(problem.contains(expected), "{problem}");
        }
    }

    #[test]
    fn roles_are_declared_once() {
        let rules = json!({ "signUp": "open", "password": true });
        let config =
            |roles: Value| json!({ "name": "a", "version": "1", "roles": roles, "signIn": rules });
        let one = endpoint(json!({ "access": ["staff"] }));
        let app = parse(config(json!(["customer", "staff"])), &[one]).unwrap();
        let access = serde_json::to_value(&app.endpoints[0].access).unwrap();
        assert_eq!(access, json!(["staff"]));
        for (audience, expected) in [(Audience::Public, "public"), (Audience::User, "user")] {
            assert_eq!(serde_json::to_value(audience).unwrap(), expected);
        }
        for (roles, expected) in [
            (json!("staff"), "\"roles\" must be a list"),
            (json!([1]), "\"roles\" must be a list"),
            (json!([]), "\"roles\" is empty"),
            (
                json!(["Staff"]),
                "roles: \"Staff\" must be a lowercase name",
            ),
            (json!(["user"]), "roles: the server uses \"user\" itself"),
            (json!(["a", "b", "a"]), "roles: \"a\" is there twice"),
        ] {
            let problem = parse(config(roles), &[]).unwrap_err();
            assert!(problem.contains(expected), "{problem}");
        }
        for (rules, expected) in [
            (json!(null), "\"signIn\" must be {"),
            (json!({ "password": true }), "\"signIn\" must be {"),
            (
                json!({ "signUp": "all", "password": true }),
                "\"signIn\" must be {",
            ),
            (
                json!({ "signUp": "open", "magicLinks": true }),
                "\"signIn\" must be {",
            ),
            (json!({ "signUp": "open" }), "signIn: nobody could sign in"),
            (
                json!({ "signUp": "open", "password": true, "tokens": true }),
                "signIn.tokens: needs \"scopes\"",
            ),
        ] {
            let config = json!({ "name": "a", "version": "1", "roles": ["a"], "signIn": rules });
            let problem = parse(config, &[]).unwrap_err();
            assert!(problem.contains(expected), "{problem}");
        }
        let without = json!({ "name": "a", "version": "1", "roles": ["a"] });
        assert!(
            parse(without, &[])
                .unwrap_err()
                .contains("also needs \"signIn\"")
        );
        let without = json!({ "name": "a", "version": "1", "signIn": rules });
        assert!(
            parse(without, &[])
                .unwrap_err()
                .contains("\"signIn\" needs \"roles\"")
        );
    }

    #[test]
    fn providers_are_checked() {
        let config = |rules: Value, env: Value| json!({ "name": "a", "version": "1", "roles": ["a"], "signIn": rules, "env": env });
        let acme = |provider: Value| json!({ "signUp": "open", "providers": { "acme": provider } });
        let fine = acme(json!({ "name": "Acme", "issuer": "https://login.acme.example" }));
        let app = parse(config(fine, json!({})), &[]).unwrap();
        let rules = app.sign_in.unwrap();
        assert!(!rules.password);
        assert_eq!(rules.provider_names(), ["acme"]);
        let both = json!({ "signUp": "invited", "google": true, "github": true });
        let names = parse(config(both, json!({})), &[])
            .unwrap()
            .sign_in
            .unwrap();
        assert_eq!(names.provider_names(), ["google", "github"]);
        let local =
            json!({ "name": "Local", "issuer": "http://localhost:8080/realms/a", "private": true });
        assert!(parse(config(acme(local), json!({})), &[]).is_ok());
        assert_eq!(
            credentials("acme"),
            ["ACME_CLIENT_ID", "ACME_CLIENT_SECRET"]
        );

        for (rules, env, expected) in [
            (
                acme(json!({ "name": "", "issuer": "https://a.example" })),
                json!({}),
                "signIn.providers.acme.name: must be 1 to 40",
            ),
            (
                acme(json!({ "name": "Acme", "issuer": "http://a.example" })),
                json!({}),
                "Only one with private: true can use http://",
            ),
            (
                acme(json!({ "name": "Acme", "issuer": "https://localhost/a" })),
                json!({}),
                "is not on the internet",
            ),
            (
                acme(json!({ "name": "Acme", "issuer": "https://a.example/?x=1" })),
                json!({}),
                "must be an address",
            ),
            (
                acme(json!({ "name": "Acme" })),
                json!({}),
                "\"signIn\" must be {",
            ),
            (
                json!({ "signUp": "open", "providers": { "google": { "name": "G", "issuer": "https://accounts.google.com" } } }),
                json!({}),
                "use signIn.google: true instead",
            ),
            (
                json!({ "signUp": "open", "providers": { "Acme": { "name": "A", "issuer": "https://a.example" } } }),
                json!({}),
                "the name must be a lowercase name",
            ),
            (
                json!({ "signUp": "open", "google": true }),
                json!({ "GOOGLE_CLIENT_SECRET": { "secret": true } }),
                "env.GOOGLE_CLIENT_SECRET: the server uses this name itself",
            ),
            (
                json!({ "signUp": "open", "google": false }),
                json!({}),
                "nobody could sign in",
            ),
        ] {
            let problem = parse(config(rules, env), &[]).unwrap_err();
            assert!(problem.contains(expected), "{problem}");
        }
    }
}
