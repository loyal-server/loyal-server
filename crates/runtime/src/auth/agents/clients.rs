//! Who is asking? An agent's client ID is the address of a document that names
//! the agent and the addresses that browsers may be sent back to. A stranger
//! chooses that address, so it gets the same checks as what endpoints fetch.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Deserialize;
use url::Url;

use crate::fetch::{Allowed, Fetcher, Question};

const LONGEST_ID: usize = 500;
const MOST_BYTES: usize = 64 * 1024;
const MOST_TIME: Duration = Duration::from_secs(5);
const KEPT: Duration = Duration::from_secs(60 * 60);
/// Documents kept at once.
const MOST_KEPT: usize = 1000;

#[derive(Clone, Debug, Deserialize)]
pub struct Client {
    pub client_id: String,
    pub client_name: String,
    pub redirect_uris: Vec<String>,
    token_endpoint_auth_method: Option<String>,
}

/// Any program on the user's computer can listen here, and claim to be any agent.
pub fn is_local(url: &Url) -> bool {
    url.scheme() == "http" && matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"))
}

/// Of an address that was checked.
pub fn host(address: &str) -> String {
    let url = Url::parse(address).ok();
    url.and_then(|url| url.host_str().map(String::from))
        .unwrap_or_default()
}

impl Client {
    /// Exact, except that programs on the user's computer may use any port.
    pub fn allows(&self, redirect: &str) -> bool {
        let Ok(asked) = Url::parse(redirect) else {
            return false;
        };
        let is_plain =
            asked.fragment().is_none() && asked.username().is_empty() && asked.password().is_none();
        is_plain
            && self
                .redirect_uris
                .iter()
                .any(|known| match is_local(&asked) {
                    true => Url::parse(known).is_ok_and(|mut known| {
                        let _ = known.set_port(asked.port());
                        is_local(&known) && known == asked
                    }),
                    false => asked.scheme() == "https" && known == redirect,
                })
    }

    /// Whether nobody can tell who made it: it runs on the user's computer.
    pub fn is_unverified(&self, redirect: &str) -> bool {
        Url::parse(redirect).is_ok_and(|url| is_local(&url))
    }
}

/// Looks up documents, and keeps them for a while.
pub struct Clients {
    fetcher: Arc<Fetcher>,
    kept: Mutex<HashMap<String, (Client, Instant)>>,
}

/// `local` allows documents on this computer, for an app without a public address.
pub fn check_address(id: &str, local: bool) -> Result<Url, String> {
    let url = Url::parse(id).map_err(|_| "the client ID is not a web address")?;
    let is_plain = url.path() != "/"
        && url.fragment().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        // Also refuses anything that the parser had to tidy up, such as `/../`.
        && url.as_str() == id
        && id.len() <= LONGEST_ID;
    let is_https = url.scheme() == "https" && url.port().is_none();
    match is_plain && (is_https || local && is_local(&url)) {
        true => Ok(url),
        false => Err("the client ID is not a plain https address".into()),
    }
}

/// The document at `id`, if it is one that the server can use.
pub fn read(id: &str, text: &str) -> Result<Client, String> {
    let client: Client =
        serde_json::from_str(text).map_err(|_| "the agent's document is not valid")?;
    if client.client_id != id {
        return Err("the agent's document belongs to another address".into());
    }
    if client.client_name.trim().is_empty() || client.client_name.contains(char::is_control) {
        return Err("the agent's document does not name it".into());
    }
    let method = client.token_endpoint_auth_method.as_deref();
    if method.is_some_and(|method| method != "none") {
        return Err("agents that use a secret or a key are not supported".into());
    }
    Ok(client)
}

impl Clients {
    pub fn new(fetcher: Arc<Fetcher>) -> Self {
        Self {
            fetcher,
            kept: Mutex::default(),
        }
    }

    /// The error says what is wrong, for the user and the agent's developer.
    pub async fn find(&self, id: &str, local: bool) -> Result<Client, String> {
        if let Some((client, found)) = self.kept.lock().unwrap().get(id)
            && found.elapsed() < KEPT
        {
            return Ok(client.clone());
        }
        let url = check_address(id, local)?;
        let client = read(id, &self.fetch(&url).await?)?;
        let mut kept = self.kept.lock().unwrap();
        kept.retain(|_, (_, found)| found.elapsed() < KEPT);
        if kept.len() < MOST_KEPT {
            kept.insert(id.into(), (client.clone(), Instant::now()));
        }
        Ok(client)
    }

    async fn fetch(&self, url: &Url) -> Result<String, String> {
        // Only a document on this computer may be in a private network.
        let private = || "the agent's address is not on the internet".to_string();
        let allowed = [Allowed::for_url(url, is_local(url)).map_err(|_| private())?];
        let question = Question {
            url: url.to_string(),
            method: "GET".into(),
            headers: BTreeMap::from([("accept".into(), "application/json".into())]),
            body: Default::default(),
        };
        let asked = self.fetcher.ask(&question, &allowed);
        let answer = tokio::time::timeout(MOST_TIME, asked).await;
        let unreachable = |problem| format!("the agent's document cannot be read: {problem}");
        let answer = answer
            .map_err(|_| unreachable("it took too long".into()))?
            .map_err(|problem| match problem.contains("private network") {
                true => private(),
                false => unreachable(problem),
            })?;
        if answer.status != 200 {
            return Err(unreachable(format!(
                "its server answered {}",
                answer.status
            )));
        }
        let text = answer.body.text();
        match text.len() <= MOST_BYTES {
            true => Ok(text),
            false => Err("the agent's document is too large".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex as StdMutex;

    use serde_json::json;

    use super::*;
    use crate::fetch::{Answer, Content, Outside};

    const ID: &str = "https://agent.example/client.json";

    fn clients(
        answers: Arc<StdMutex<Vec<(u16, String)>>>,
        asked: Arc<StdMutex<Vec<String>>>,
    ) -> Clients {
        let outside = Outside::Test(Box::new(move |question: Question| {
            asked.lock().unwrap().push(question.url);
            let (status, body) = answers.lock().unwrap().remove(0);
            Box::pin(async move {
                Ok(Answer {
                    status,
                    headers: BTreeMap::new(),
                    body: Content::Text(body),
                })
            })
        }));
        Clients::new(Arc::new(Fetcher::new(Vec::new(), "test/1".into(), outside)))
    }

    fn document(id: &str) -> String {
        json!({
            "client_id": id,
            "client_name": "Agent",
            "redirect_uris": ["https://agent.example/back", "http://127.0.0.1/callback"],
            "token_endpoint_auth_method": "none",
        })
        .to_string()
    }

    fn run<T>(future: impl Future<Output = T>) -> T {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build();
        runtime.unwrap().block_on(future)
    }

    #[test]
    fn documents_are_checked_and_kept() {
        let answers = Arc::new(StdMutex::new(vec![(200, document(ID))]));
        let asked = Arc::new(StdMutex::new(Vec::new()));
        let clients = clients(answers.clone(), asked.clone());
        let client = run(clients.find(ID, false)).unwrap();
        assert_eq!(client.client_name, "Agent");
        run(clients.find(ID, false)).unwrap();
        assert_eq!(asked.lock().unwrap().len(), 1, "kept");

        let other = "https://agent.example/other.json";
        let wrong = [
            (200, document(ID), "belongs to another address"),
            (404, String::new(), "answered 404"),
            (200, "{".into(), "not valid"),
            (200, " ".repeat(MOST_BYTES + 1), "too large"),
        ];
        for (status, body, problem) in wrong {
            answers.lock().unwrap().push((status, body));
            let found = run(clients.find(other, false)).unwrap_err();
            assert!(found.contains(problem), "{found}");
        }
        let mut secret: serde_json::Value = serde_json::from_str(&document(other)).unwrap();
        secret["token_endpoint_auth_method"] = json!("private_key_jwt");
        answers.lock().unwrap().push((200, secret.to_string()));
        let found = run(clients.find(other, false)).unwrap_err();
        assert!(found.contains("secret or a key"), "{found}");
    }

    #[test]
    fn only_plain_addresses_are_fetched() {
        let asked = Arc::new(StdMutex::new(Vec::new()));
        let clients = clients(Arc::default(), asked.clone());
        for id in [
            "http://agent.example/c.json",
            "https://agent.example/",
            "https://agent.example:8443/c.json",
            "https://agent.example/a/../c.json",
            "https://user@agent.example/c.json",
            "https://agent.example/c.json#x",
            "https://AGENT.example/c.json",
            "http://127.0.0.1:9/c.json",
            "http://localhost/c.json",
            "file:///etc/passwd",
        ] {
            let found = run(clients.find(id, false)).unwrap_err();
            assert!(found.contains("not a plain https address"), "{id}: {found}");
        }
        // The address checks of fetch: never a private network.
        for id in [
            "https://127.0.0.1/c.json",
            "https://10.0.0.1/c.json",
            "https://[::1]/c.json",
        ] {
            let found = run(clients.find(id, false)).unwrap_err();
            assert!(found.contains("is not on the internet"), "{id}: {found}");
        }
        let found = run(clients.find("c.json", false)).unwrap_err();
        assert!(found.contains("not a web address"), "{found}");
        assert!(asked.lock().unwrap().is_empty());
        let long = format!("https://agent.example/{}", "a".repeat(LONGEST_ID));
        assert!(run(clients.find(&long, false)).is_err());
    }

    #[test]
    fn an_app_without_a_public_address_takes_documents_on_this_computer() {
        let id = "http://127.0.0.1:9/c.json";
        let answers = Arc::new(StdMutex::new(vec![(200, document(id))]));
        let clients = clients(answers, Arc::default());
        assert_eq!(run(clients.find(id, true)).unwrap().client_id, id);
    }

    #[test]
    fn browsers_go_back_only_to_listed_addresses() {
        let client: Client = serde_json::from_str(&document(ID)).unwrap();
        assert!(client.allows("https://agent.example/back"));
        assert!(client.allows("http://127.0.0.1:53682/callback"));
        assert!(client.allows("http://127.0.0.1/callback"));
        for wrong in [
            "https://agent.example/back/",
            "https://agent.example/back?x=1",
            "https://agent.example/back#x",
            "https://evil.example/back",
            "http://agent.example/back",
            "http://127.0.0.1:1/other",
            "http://localhost:1/callback",
            "http://u@127.0.0.1:1/callback",
            "back",
        ] {
            assert!(!client.allows(wrong), "{wrong}");
        }
        assert!(client.is_unverified("http://127.0.0.1:53682/callback"));
        assert!(!client.is_unverified("https://agent.example/back"));
    }
}
