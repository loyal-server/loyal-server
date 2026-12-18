//! Requests that endpoints make to other servers. The worker only describes what
//! it wants, and can be under an attacker's control. So the address, every
//! redirect and all sizes are checked here, and the server makes the request.

mod hosts;
mod network;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::pin::Pin;
use std::sync::Arc;

use axum::http::header::{self, HeaderMap, HeaderName, HeaderValue};
use axum::http::{Method, StatusCode};
use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use hyper::body::Bytes;
use serde::{Deserialize, Serialize};
use serde_json::json;
use serde_json::value::to_raw_value;
use tokio::sync::Semaphore;
use url::Url;

pub use hosts::{Allowed, is_public};
use network::Network;

use crate::pool::Given;
use crate::room::Room;
use crate::wire::MAX_ANSWER;

const MAX_REDIRECTS: usize = 5;
const MAX_SENT: usize = 1024 * 1024;
const MAX_RECEIVED: usize = 8 * 1024 * 1024;
const TOO_LARGE: &str = "the answer is larger than 8 MB";
const TOO_BUSY: &str = "the server is busy with too many large answers";
/// Bytes that all calls together can have on the way, so that many large answers
/// cannot use up the server's memory.
const MAX_HELD: usize = 128 * 1024 * 1024;

const METHODS: &[&str] = &["GET", "HEAD", "POST", "PUT", "PATCH", "DELETE", "OPTIONS"];

/// What decides where a request goes or where it ends. Only the server sets
/// these, since a wrong one could smuggle in a second request.
const OWN_HEADERS: &[&str] = &[
    "connection",
    "content-length",
    "expect",
    "host",
    "keep-alive",
    "proxy-authenticate",
    "proxy-authorization",
    "proxy-connection",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
];

/// As JSON, text that is easy to read and any other bytes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum Content {
    Text(String),
    Bytes { base64: String },
}

impl Default for Content {
    fn default() -> Self {
        Self::Text(String::new())
    }
}

impl Content {
    /// Bytes that are not text become text in which they are replaced.
    pub fn text(&self) -> String {
        match self {
            Self::Text(text) => text.clone(),
            Self::Bytes { base64 } => {
                let bytes = BASE64_STANDARD.decode(base64).unwrap_or_default();
                String::from_utf8_lossy(&bytes).into_owned()
            }
        }
    }

    fn new(bytes: &[u8]) -> Self {
        match std::str::from_utf8(bytes) {
            Ok(text) => Self::Text(text.into()),
            Err(_) => Self::Bytes {
                base64: BASE64_STANDARD.encode(bytes),
            },
        }
    }

    fn bytes(self) -> Result<Bytes, String> {
        match self {
            Self::Text(text) => Ok(text.into()),
            Self::Bytes { base64 } => match BASE64_STANDARD.decode(base64) {
                Ok(bytes) => Ok(bytes.into()),
                Err(_) => Err("the body is not valid base64".into()),
            },
        }
    }
}

/// What a handler asks for, or a test is asked.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Question {
    pub url: String,
    pub method: String,
    pub headers: BTreeMap<String, String>,
    pub body: Content,
}

/// What comes back.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Answer {
    pub status: u16,
    pub headers: BTreeMap<String, String>,
    pub body: Content,
}

struct Request {
    url: Url,
    method: Method,
    headers: HeaderMap,
    body: Bytes,
}

struct Response {
    status: StatusCode,
    headers: HeaderMap,
    body: Bytes,
}

fn headers(given: &BTreeMap<String, String>) -> Result<HeaderMap, String> {
    let mut headers = HeaderMap::new();
    for (name, value) in given {
        let wrong = || format!("the header {name:?} is not valid");
        let name = HeaderName::from_bytes(name.as_bytes()).map_err(|_| wrong())?;
        let value = HeaderValue::from_str(value).map_err(|_| wrong())?;
        if headers.insert(name, value).is_some() {
            return Err(format!("{} twice", wrong()));
        }
    }
    Ok(headers)
}

fn texts(headers: &HeaderMap) -> BTreeMap<String, String> {
    let mut texts = BTreeMap::<String, String>::new();
    for (name, value) in headers {
        let value = String::from_utf8_lossy(value.as_bytes());
        let text = texts.entry(name.as_str().into()).or_default();
        if !text.is_empty() {
            *text += ", ";
        }
        *text += &value;
    }
    texts
}

impl Request {
    fn parse(text: &str, agent: &str) -> Result<Self, String> {
        let question: Question =
            serde_json::from_str(text).map_err(|_| "use fetch(url, { method, headers, body })")?;
        let url = Url::parse(&question.url)
            .map_err(|error| format!("{:?} is not a full address: {error}", question.url))?;
        let method = question.method.as_str();
        if !METHODS.contains(&method) {
            return Err(format!("the method must be one of {}", METHODS.join(", ")));
        }
        let mut headers = headers(&question.headers)?;
        if let Some(name) = OWN_HEADERS.iter().find(|name| headers.contains_key(**name)) {
            return Err(format!("the server sets the header \"{name}\" itself"));
        }
        let body = question.body.bytes()?;
        if body.len() > MAX_SENT {
            return Err("the request is larger than 1 MB".into());
        }
        if !body.is_empty() && matches!(method, "GET" | "HEAD") {
            return Err(format!("a {method} request cannot have a body"));
        }
        // Some servers refuse requests without one.
        let agent = HeaderValue::from_str(agent).expect("is made of two checked names");
        headers.entry(header::USER_AGENT).or_insert(agent);
        // We do not unpack anything.
        let plain = HeaderValue::from_static("identity");
        headers.entry(header::ACCEPT_ENCODING).or_insert(plain);
        Ok(Self {
            url,
            method: Method::from_bytes(method.as_bytes()).expect("is in the list"),
            headers,
            body,
        })
    }

    fn follow(&mut self, response: &Response) -> Result<(), String> {
        let target = response.headers.get(header::LOCATION);
        let target = target.and_then(|target| target.to_str().ok());
        let target = target.and_then(|target| self.url.join(target).ok());
        let target = target.ok_or("it redirects to an address that is not valid")?;
        // As browsers do it.
        let becomes_get = match response.status {
            StatusCode::SEE_OTHER => self.method != Method::HEAD,
            StatusCode::MOVED_PERMANENTLY | StatusCode::FOUND => self.method == Method::POST,
            _ => false,
        };
        if becomes_get {
            self.method = Method::GET;
            self.body = Bytes::new();
            for name in [
                header::CONTENT_TYPE,
                header::CONTENT_ENCODING,
                header::CONTENT_LANGUAGE,
                header::CONTENT_LOCATION,
            ] {
                self.headers.remove(name);
            }
        }
        // Also if only the port or scheme is another, which can be another server.
        if self.url.origin() != target.origin() {
            self.headers.remove(header::AUTHORIZATION);
            self.headers.remove(header::COOKIE);
        }
        self.url = target;
        Ok(())
    }
}

fn leads_elsewhere(response: &Response) -> bool {
    let is_redirect = matches!(response.status.as_u16(), 301 | 302 | 303 | 307 | 308);
    is_redirect && response.headers.contains_key(header::LOCATION)
}

type Pending<T> = Pin<Box<dyn Future<Output = T> + Send>>;

/// Who answers requests that are allowed.
pub enum Outside {
    Network(Network),
    /// Nothing leaves this computer.
    Test(Box<dyn Fn(Question) -> Pending<Result<Answer, String>> + Send + Sync>),
}

impl Outside {
    pub fn network() -> Self {
        Self::Network(Network::new())
    }
}

pub struct Fetcher {
    allowed: Vec<Allowed>,
    /// How requests introduce themselves.
    agent: String,
    outside: Outside,
    room: Arc<Semaphore>,
}

impl Fetcher {
    pub fn new(allowed: Vec<Allowed>, agent: String, outside: Outside) -> Self {
        Self {
            allowed,
            agent,
            outside,
            room: Arc::new(Semaphore::new(MAX_HELD)),
        }
    }

    /// Takes a [`Question`] and gives an [`Answer`] or an `error`, all as JSON.
    pub async fn answer(&self, question: &str) -> Given {
        let mut room = Room::new(&self.room);
        let failed =
            |error: String| to_raw_value(&json!({ "error": error })).expect("is plain data");
        let json = match self.run(question, &mut room).await {
            Ok(answer) => to_raw_value(&answer).expect("is plain data"),
            Err(error) => failed(error),
        };
        // Text full of quotes, for example, is longer as JSON.
        let json = match json.get().len() {
            0..=MAX_ANSWER => json,
            _ => failed(TOO_LARGE.into()),
        };
        Given {
            json,
            room: room.held,
        }
    }

    /// For the server's own requests, which may reach only `allowed`.
    pub async fn ask(&self, question: &Question, allowed: &[Allowed]) -> Result<Answer, String> {
        let mut room = Room::new(&self.room);
        let text = serde_json::to_string(question).expect("is plain data");
        self.run_with(&text, allowed, &mut room).await
    }

    async fn run(&self, question: &str, room: &mut Room) -> Result<Answer, String> {
        self.run_with(question, &self.allowed, room).await
    }

    async fn run_with(
        &self,
        question: &str,
        allowed: &[Allowed],
        room: &mut Room,
    ) -> Result<Answer, String> {
        if !room.take(question.len()) {
            return Err(TOO_BUSY.into());
        }
        let mut request = Request::parse(question, &self.agent)?;
        for _ in 0..=MAX_REDIRECTS {
            let allowed = hosts::find(allowed, &request.url)?;
            // Not the whole address, which can contain secrets.
            let named = |error| format!("{}: {error}", allowed.host);
            let response = self.send(&request, allowed, room).await.map_err(named)?;
            if !leads_elsewhere(&response) {
                return Ok(Answer {
                    status: response.status.as_u16(),
                    headers: texts(&response.headers),
                    body: Content::new(&response.body),
                });
            }
            request.follow(&response).map_err(named)?;
        }
        Err(format!("more than {MAX_REDIRECTS} redirects"))
    }

    async fn send(
        &self,
        request: &Request,
        allowed: &Allowed,
        room: &mut Room,
    ) -> Result<Response, String> {
        let answer = match &self.outside {
            Outside::Network(network) => return network.send(request, allowed, room).await,
            Outside::Test(answer) => answer,
        };
        let question = Question {
            url: request.url.to_string(),
            method: request.method.to_string(),
            headers: texts(&request.headers),
            body: Content::new(&request.body),
        };
        let given = answer(question).await?;
        let status = StatusCode::from_u16(given.status).ok();
        let status = status.filter(|status| (200..600).contains(&status.as_u16()));
        Ok(Response {
            status: status.ok_or("the test must answer with a status from 200 to 599")?,
            headers: headers(&given.headers)?,
            body: given.body.bytes()?,
        })
    }
}
