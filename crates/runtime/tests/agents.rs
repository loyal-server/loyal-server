//! Agents connect through the OAuth server of the real program, with a document
//! on this computer, as an agent there would have.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use app_build::Files;
use app_bundle::{SERVER, pack};
use aws_lc_rs::digest;
use base64::Engine;
use base64::prelude::BASE64_URL_SAFE_NO_PAD;
use serde_json::{Value, json};
use tempfile::{NamedTempFile, TempDir};
use url::Url;

const RUNTIME: &str = env!("CARGO_BIN_EXE_loyal-server-runtime");
const VERIFIER: &str = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
const BACK: &str = "http://127.0.0.1:53682/callback";

struct Server {
    child: Child,
    port: u16,
    /// Of the dashboard.
    admin_port: u16,
    log: Arc<Mutex<String>>,
    _bundle: NamedTempFile,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct Answer {
    status: u16,
    head: String,
    body: String,
}

impl Answer {
    fn header(&self, name: &str) -> Option<&str> {
        self.head.lines().find_map(|line| {
            let (found, value) = line.split_once(": ")?;
            found.eq_ignore_ascii_case(name).then_some(value)
        })
    }

    fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or_else(|_| panic!("{}", self.body))
    }

    /// The query of where it leads.
    fn back(&self) -> HashMap<String, String> {
        assert_eq!(self.status, 303, "{}\n{}", self.head, self.body);
        let location = Url::parse(self.header("location").unwrap()).unwrap();
        assert!(location.as_str().starts_with(BACK), "{location}");
        location.query_pairs().into_owned().collect()
    }
}

fn save(files: &Files) -> NamedTempFile {
    let mut file = NamedTempFile::new().unwrap();
    file.write_all(&pack(files).unwrap()).unwrap();
    file
}

fn runtime() -> Command {
    let mut command = Command::new(RUNTIME);
    command.env("ADMIN_ADDRESS", "127.0.0.1:0");
    command
}

impl Server {
    fn start(files: &Files, data: &str) -> Self {
        let bundle = save(files);
        let mut child = runtime()
            .args(["serve", "--port", "0"])
            .arg(bundle.path())
            .env("LOG_FORMAT", "text")
            .env("DATA_DIR", data)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let log = Arc::new(Mutex::new(String::new()));
        let (copy, stderr) = (log.clone(), child.stderr.take().unwrap());
        std::thread::spawn(move || {
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                *copy.lock().unwrap() += &format!("{line}\n");
            }
        });
        let mut line = String::new();
        let mut stdout = BufReader::new(child.stdout.take().unwrap());
        stdout.read_line(&mut line).unwrap();
        let address = line.trim().rsplit_once(':');
        let port = address.and_then(|(_, port)| port.parse().ok());
        let port = port.unwrap_or_else(|| panic!("{line}{}", log.lock().unwrap()));
        // The dashboard's line comes in the same piece, after hints.
        let mut admin_port = None;
        let mut said = String::new();
        while admin_port.is_none() {
            let mut admin = String::new();
            if stdout.read_line(&mut admin).unwrap() == 0 {
                panic!("no dashboard in {said:?}");
            }
            admin_port = admin
                .strip_prefix("Admin  http://localhost:")
                .and_then(|rest| rest.split(' ').next()?.parse().ok());
            said += &admin;
        }
        let admin_port = admin_port.expect("found");
        Self {
            child,
            port,
            admin_port,
            log,
            _bundle: bundle,
        }
    }

    fn base(&self) -> String {
        format!("http://localhost:{}", self.port)
    }

    fn send(&self, request: &str, headers: &str, body: &str) -> Answer {
        let mut stream = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(30)))
            .unwrap();
        write!(
            stream,
            "{request} HTTP/1.1\r\nhost: localhost:{}\r\nconnection: close\r\ncontent-length: {}\r\n{headers}\r\n{body}",
            self.port,
            body.len()
        )
        .unwrap();
        let mut answer = String::new();
        stream.read_to_string(&mut answer).unwrap();
        let (head, body) = answer.split_once("\r\n\r\n").expect("an answer");
        Answer {
            status: head.split(' ').nth(1).unwrap().parse().unwrap(),
            head: head.into(),
            body: body.into(),
        }
    }

    fn get(&self, path: &str, cookie: &str) -> Answer {
        self.send(&format!("GET {path}"), &format!("cookie: {cookie}\r\n"), "")
    }

    /// As the browser sends a form of the app's page.
    fn post_form(&self, path: &str, cookie: &str, body: &str) -> Answer {
        let headers = format!(
            "origin: {}\r\ncookie: {cookie}\r\ncontent-type: application/x-www-form-urlencoded\r\n",
            self.base()
        );
        self.send(&format!("POST {path}"), &headers, body)
    }

    /// As an agent sends it, from outside any browser.
    fn agent_post(&self, path: &str, fields: &[(&str, &str)]) -> Answer {
        let body: String = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs(fields)
            .finish();
        let headers = "content-type: application/x-www-form-urlencoded\r\n";
        self.send(&format!("POST {path}"), headers, &body)
    }
}

/// Serves agents' documents, and counts how often it is asked.
fn documents() -> (String, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let (asked, count) = (Arc::new(AtomicUsize::new(0)), base.clone());
    let counter = asked.clone();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().map_while(Result::ok) {
            let mut first = String::new();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            reader.read_line(&mut first).unwrap();
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line.trim().is_empty() {
                    break;
                }
            }
            counter.fetch_add(1, Ordering::SeqCst);
            let path = first.split(' ').nth(1).unwrap_or_default();
            let (status, body) = match path {
                "/client.json" => (
                    200,
                    json!({
                        "client_id": format!("{count}/client.json"),
                        "client_name": "Example <Agent>",
                        "redirect_uris": ["http://127.0.0.1/callback"],
                        "token_endpoint_auth_method": "none",
                    })
                    .to_string(),
                ),
                "/other.json" => (
                    200,
                    json!({
                        "client_id": format!("{count}/somebody-else.json"),
                        "client_name": "Other",
                        "redirect_uris": ["http://127.0.0.1/callback"],
                    })
                    .to_string(),
                ),
                _ => (404, String::new()),
            };
            let _ = write!(
                stream,
                "HTTP/1.1 {status} x\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    (base, asked)
}

fn app() -> Files {
    let endpoint = |name: &str, more: &str| {
        format!(
            "['{name}.js', {{ name: '{name}', path: '/api/{name}', {more}, description: 'Does {name}', output: {{ type: 'string' }}, handler: () => 'ok' }}],"
        )
    };
    let endpoints = [
        endpoint(
            "orders",
            "access: 'user', scope: 'orders:read', mcp: { expose: true, readOnly: true }",
        ),
        endpoint(
            "order",
            "access: 'user', scope: 'orders:write', mcp: { expose: true }",
        ),
        endpoint(
            "everything",
            "access: ['staff'], scope: 'staff:read', mcp: { expose: true, readOnly: true }",
        ),
        endpoint("hidden", "access: 'user', scope: 'hidden:read'"),
    ];
    let code = format!(
        "export default {{ config: {{ name: 'shop', version: '1', roles: ['customer', 'staff'],
         signIn: {{ signUp: 'invited', password: true }},
         scopes: {{
           'orders:read': {{ access: 'read', description: 'See your orders' }},
           'orders:write': {{ access: 'write', description: 'Place <orders>' }},
           'staff:read': {{ access: 'read', description: 'See everything' }},
           'hidden:read': {{ access: 'read', description: 'Hidden' }},
         }} }},
         endpoints: [{}] }};",
        endpoints.concat()
    );
    Files::from([(SERVER.to_string(), code.into())])
}

fn challenge(verifier: &str) -> String {
    let hash = digest::digest(&digest::SHA256, verifier.as_bytes());
    BASE64_URL_SAFE_NO_PAD.encode(hash.as_ref())
}

/// Signs a new user in, and returns the cookie.
fn sign_in(files: &Files, data: &str, server: &Server, email: &str) -> String {
    let output = runtime()
        .args(["users", "--bundle"])
        .arg(save(files).path())
        .args(["invite", email])
        .env("DATA_DIR", data)
        .output()
        .unwrap();
    let said = String::from_utf8(output.stdout).unwrap();
    let link = &said[said.find("/auth/link/").expect("a link")..];
    let password = "new=kettle-lamp-orbit&again=kettle-lamp-orbit";
    let answer = server.post_form(link.trim(), "", password);
    let cookie = answer.header("set-cookie").expect("a cookie");
    cookie.split(';').next().unwrap().to_string()
}

#[test]
fn agents_connect_with_what_their_users_allow() {
    let (documents, asked) = documents();
    let client = format!("{documents}/client.json");
    let folder = TempDir::new().unwrap();
    let data = folder.path().to_str().unwrap();
    let files = app();
    let server = Server::start(&files, data);
    let base = server.base();
    let resource = format!("{base}/mcp");

    // What agents find first.
    let found = server
        .get("/.well-known/oauth-protected-resource/mcp", "")
        .json();
    assert_eq!(found["resource"], json!(resource));
    assert_eq!(found["authorization_servers"], json!([base]));
    let scopes = json!(["orders:read", "orders:write", "staff:read"]);
    assert_eq!(found["scopes_supported"], scopes);
    let found = server
        .get("/.well-known/oauth-authorization-server", "")
        .json();
    assert_eq!(found["issuer"], json!(base));
    assert_eq!(
        found["token_endpoint"],
        json!(format!("{base}/oauth/token"))
    );
    assert_eq!(found["code_challenge_methods_supported"], json!(["S256"]));
    assert_eq!(found["client_id_metadata_document_supported"], json!(true));

    let query = |pairs: &[(&str, &str)]| {
        let mut all = vec![
            ("response_type", "code"),
            ("client_id", client.as_str()),
            ("redirect_uri", BACK),
            ("state", "s1"),
            ("code_challenge_method", "S256"),
            ("resource", resource.as_str()),
        ];
        all.retain(|(name, _)| pairs.iter().all(|(other, _)| other != name));
        all.extend(pairs.iter().filter(|(_, value)| !value.is_empty()));
        let query: String = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs(all)
            .finish();
        format!("/oauth/authorize?{query}")
    };
    let pkce = challenge(VERIFIER);
    let good = query(&[("code_challenge", &pkce)]);

    // Nothing is fetched for somebody who has not signed in.
    let answer = server.get(&good, "");
    let location = answer.header("location").unwrap();
    assert!(
        location.starts_with("/auth/sign-in?next=%2Foauth%2Fauthorize%3F"),
        "{location}"
    );
    assert_eq!(asked.load(Ordering::SeqCst), 0);
    let cookie = sign_in(&files, data, &server, "sam@a.example");

    // Until the agent and its address are known, problems stay on our page.
    for (pairs, problem) in [
        (vec![("client_id", "")], "did not say who it is"),
        (
            vec![("client_id", &format!("{documents}/missing.json") as &str)],
            "answered 404",
        ),
        (
            vec![("client_id", &format!("{documents}/other.json") as &str)],
            "belongs to another address",
        ),
        (
            vec![("client_id", "https://agent.example:9/c.json")],
            "not a plain https address",
        ),
        (
            vec![("redirect_uri", "https://evil.example/callback")],
            "not published",
        ),
        (
            vec![("redirect_uri", "http://127.0.0.1:9/other")],
            "not published",
        ),
    ] {
        let answer = server.get(&query(&pairs), &cookie);
        assert_eq!(answer.status, 400, "{pairs:?}: {}", answer.body);
        assert!(answer.header("location").is_none());
        assert!(answer.body.contains(problem), "{pairs:?}: {}", answer.body);
    }
    // Then they go back to the agent.
    for (pairs, error) in [
        (
            vec![
                ("response_type", "token"),
                ("code_challenge", &pkce as &str),
            ],
            "unsupported_response_type",
        ),
        (vec![], "invalid_request"),
        (
            vec![
                ("code_challenge", &pkce),
                ("code_challenge_method", "plain"),
            ],
            "invalid_request",
        ),
        (vec![("code_challenge", "short")], "invalid_request"),
        (
            vec![
                ("code_challenge", &pkce),
                ("resource", "http://localhost:1/mcp"),
            ],
            "invalid_target",
        ),
        (
            vec![("code_challenge", &pkce), ("resource", "")],
            "invalid_target",
        ),
        (
            vec![
                ("code_challenge", &pkce),
                ("scope", "hidden:read staff:read"),
            ],
            "invalid_scope",
        ),
    ] {
        let back = server.get(&query(&pairs), &cookie).back();
        assert_eq!(back["error"], error, "{pairs:?}");
        assert_eq!(
            (back["state"].as_str(), back["iss"].as_str()),
            ("s1", base.as_str())
        );
    }

    // The consent screen offers only what the user's role allows.
    let consent = |query: &str| {
        let answer = server.get(query, &cookie);
        assert_eq!(answer.status, 200, "{}", answer.body);
        let key = answer.body.split("name=\"key\" value=\"").nth(1).unwrap();
        (key.split('"').next().unwrap().to_string(), answer)
    };
    let (key, page) = consent(&good);
    let body = &page.body;
    assert!(
        body.contains("Connect \u{201c}Example &lt;Agent&gt;\u{201d} to shop?"),
        "{body}"
    );
    assert!(body.contains("From: <strong>127.0.0.1</strong>"), "{body}");
    assert!(
        body.contains("We can't verify who made this agent"),
        "{body}"
    );
    assert!(body.contains("value=\"orders:read\" checked"), "{body}");
    assert!(body.contains("value=\"orders:write\">"), "{body}");
    assert!(body.contains("Place &lt;orders&gt;") && body.contains("without asking you"));
    assert!(
        !body.contains("staff:read") && !body.contains("hidden:read"),
        "{body}"
    );
    assert!(body.contains("<option value=\"90\" selected>"), "{body}");
    let policy = page.header("content-security-policy").unwrap();
    assert!(
        policy.contains("form-action 'self' http://127.0.0.1:53682;"),
        "{policy}"
    );
    assert_eq!(asked.load(Ordering::SeqCst), 3, "the document is kept");

    // Other sites cannot answer it, and nobody else can use its key.
    let headers = format!(
        "origin: https://evil.example\r\ncookie: {cookie}\r\ncontent-type: application/x-www-form-urlencoded\r\n"
    );
    let answer = server.send(
        "POST /oauth/authorize",
        &headers,
        &format!("key={key}&choice=connect&scope=orders:read&days=90"),
    );
    assert_eq!(answer.status, 403, "{}", answer.body);
    let ann = sign_in(&files, data, &server, "ann@a.example");
    let answer = server.post_form(
        "/oauth/authorize",
        &ann,
        &format!("key={key}&choice=connect&scope=orders:read&days=90"),
    );
    assert!(
        answer.status == 400 && answer.body.contains("expired"),
        "{}",
        answer.body
    );
    // It still works for Sam, once.
    let back = server
        .post_form(
            "/oauth/authorize",
            &cookie,
            &format!("key={key}&choice=cancel"),
        )
        .back();
    assert_eq!(
        (back["error"].as_str(), back["state"].as_str()),
        ("access_denied", "s1")
    );
    let answer = server.post_form(
        "/oauth/authorize",
        &cookie,
        &format!("key={key}&choice=cancel"),
    );
    assert!(
        answer.status == 400 && answer.body.contains("expired"),
        "{}",
        answer.body
    );

    // Nothing chosen asks again, with the same key.
    let (key, _) = consent(&good);
    let answer = server.post_form(
        "/oauth/authorize",
        &cookie,
        &format!("key={key}&choice=connect&days=90"),
    );
    assert!(
        answer.status == 422 && answer.body.contains("Choose what the agent can do"),
        "{}",
        answer.body
    );

    // What the screen did not offer is not granted.
    let connect = |scopes: &str| {
        let (key, _) = consent(&good);
        let body = format!("key={key}&choice=connect&days=30&{scopes}");
        let back = server.post_form("/oauth/authorize", &cookie, &body).back();
        assert_eq!(
            (back["state"].as_str(), back["iss"].as_str()),
            ("s1", base.as_str())
        );
        back["code"].clone()
    };
    let exchange = |code: &str, verifier: &str, redirect: &str| {
        server.agent_post(
            "/oauth/token",
            &[
                ("grant_type", "authorization_code"),
                ("code", code),
                ("client_id", &client),
                ("redirect_uri", redirect),
                ("code_verifier", verifier),
                ("resource", &resource),
            ],
        )
    };
    let refused = |answer: Answer| {
        assert_eq!(answer.status, 400, "{}", answer.body);
        assert_eq!(answer.json()["error"], "invalid_grant");
    };

    // A stolen code is useless without the verifier, and works only once.
    let code = connect("scope=orders:read&scope=staff:read");
    refused(exchange(&code, &"x".repeat(43), BACK));
    refused(exchange(&code, VERIFIER, BACK));
    let code = connect("scope=orders:read");
    refused(exchange(&code, VERIFIER, "http://127.0.0.1:1/callback"));
    let code = connect("scope=orders:read");
    let other = server.agent_post(
        "/oauth/token",
        &[
            ("grant_type", "authorization_code"),
            ("code", &code),
            ("client_id", "https://agent.example/c.json"),
            ("redirect_uri", BACK),
            ("code_verifier", VERIFIER),
        ],
    );
    refused(other);
    let answer = server.agent_post(
        "/oauth/token",
        &[
            ("grant_type", "authorization_code"),
            ("code", &code),
            ("resource", "http://localhost:1/mcp"),
        ],
    );
    assert_eq!(answer.json()["error"], "invalid_target");
    let tokens = exchange(&code, VERIFIER, BACK);
    assert_eq!(tokens.status, 200, "{}", tokens.body);
    assert_eq!(tokens.header("cache-control"), Some("no-store"));
    let tokens = tokens.json();
    assert_eq!(tokens["scope"], "orders:read");
    assert_eq!(tokens["token_type"], "Bearer");
    assert_eq!(tokens["expires_in"], 3600);
    refused(exchange(&code, VERIFIER, BACK));
    server_logs(&server, "was used a second time");

    // Refresh tokens are replaced at each use.
    let code = connect("scope=orders:read");
    let first = exchange(&code, VERIFIER, BACK).json();
    let refresh = |token: &Value, client: &str| {
        server.agent_post(
            "/oauth/token",
            &[
                ("grant_type", "refresh_token"),
                ("refresh_token", token.as_str().unwrap()),
                ("client_id", client),
            ],
        )
    };
    refused(refresh(
        &first["refresh_token"],
        "https://agent.example/c.json",
    ));
    let second = refresh(&first["refresh_token"], &client).json();
    assert_ne!(second["refresh_token"], first["refresh_token"]);
    // A lost answer: the same token once more, while the new pair is unused.
    let third = refresh(&first["refresh_token"], &client).json();
    refused(refresh(&second["refresh_token"], &client));
    let fourth = refresh(&third["refresh_token"], &client).json();
    assert_eq!(fourth["scope"], "orders:read");

    // Asking for more shows what it has, and what it asks for, unticked.
    let (_, page) = consent(&good);
    let body = &page.body;
    assert!(
        body.contains("It can already:") && body.contains("value=\"orders:read\" checked"),
        "{body}"
    );
    assert!(
        body.contains("It is also asking to:") && body.contains("value=\"orders:write\">"),
        "{body}"
    );

    // Disconnecting ends the grant; nobody learns which tokens exist.
    let revoke = |token: &str| {
        server.agent_post("/oauth/revoke", &[("token", token), ("client_id", &client)])
    };
    assert_eq!(revoke("nothing").status, 200);
    assert_eq!(
        revoke(fourth["refresh_token"].as_str().unwrap()).status,
        200
    );
    refused(refresh(&fourth["refresh_token"], &client));
    let (_, page) = consent(&good);
    assert!(page.body.contains("It will be able to:"), "{}", page.body);

    let output = runtime()
        .args(["audit", "--since", "1h"])
        .env("DATA_DIR", data)
        .output()
        .unwrap();
    let all = String::from_utf8(output.stdout).unwrap();
    assert!(
        all.contains("sam@a.example  agent.connect  (127.0.0.1 orders:read)"),
        "{all}"
    );
    assert!(all.contains("agent.change"), "{all}");
    assert!(
        all.contains("sam@a.example  agent.disconnect  (127.0.0.1)"),
        "{all}"
    );
    drop(server);
}

fn server_logs(server: &Server, text: &str) {
    for _ in 0..500 {
        if server.log.lock().unwrap().contains(text) {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("no {text:?} in:\n{}", server.log.lock().unwrap());
}

#[test]
fn apps_without_agents_have_no_oauth_server() {
    let folder = TempDir::new().unwrap();
    let code = "export default { config: { name: 'shop', version: '1', roles: ['customer'], signIn: { signUp: 'invited', password: true } }, endpoints: [] };";
    let files = Files::from([(SERVER.to_string(), code.into())]);
    let server = Server::start(&files, folder.path().to_str().unwrap());
    for path in [
        "/.well-known/oauth-authorization-server",
        "/oauth/authorize",
    ] {
        assert_eq!(server.get(path, "").status, 404, "{path}");
    }
}

/// An app whose tools do something, as agents see them.
fn shop() -> Files {
    let list = "{ type: 'object', additionalProperties: false, required: ['orders'], properties: { orders: { type: 'array', items: { type: 'string' } } } }";
    let sku = "{ type: 'object', additionalProperties: false, required: ['sku'], properties: { sku: { type: 'string', maxLength: 10 } } }";
    let code = format!(
        "export default {{ config: {{ name: 'shop', version: '1', roles: ['customer', 'staff'],
         signIn: {{ signUp: 'invited', password: true }},
         scopes: {{
           'orders:read': {{ access: 'read', description: 'See your orders' }},
           'orders:write': {{ access: 'write', description: 'Place orders' }},
           'staff:read': {{ access: 'read', description: 'See everything' }},
         }} }},
         endpoints: [
           ['orders.js', {{ name: 'orders.list', path: '/api/orders', method: 'GET', access: 'user',
             scope: 'orders:read', mcp: {{ expose: true, readOnly: true }}, description: 'Lists your orders',
             output: {list}, limits: {{ perMinute: 3 }},
             handler: ({{ user, via, log }}) => {{ log(`listed for ${{via}}`); return {{ orders: [user.email] }}; }} }}],
           ['order.js', {{ name: 'orders.place', path: '/api/order', access: 'user', scope: 'orders:write',
             mcp: {{ expose: true }}, description: 'Places an order', input: {sku}, output: {{ type: 'string' }},
             errors: {{ sold_out: {{ status: 409, message: 'That is sold out' }} }},
             handler: ({{ input, error }}) => {{ if (input.sku === 'none') throw error('sold_out'); return `ordered ${{input.sku}}`; }} }}],
           ['all.js', {{ name: 'orders.all', path: '/api/all', access: ['staff'], scope: 'staff:read',
             mcp: {{ expose: true, readOnly: true }}, description: 'Lists all orders', output: {{ type: 'string' }},
             handler: () => 'all' }}],
           ['secret.js', {{ name: 'secret', path: '/api/secret', access: 'user', scope: 'orders:read',
             output: {{ type: 'string' }}, handler: () => 'secret' }}],
         ] }};"
    );
    Files::from([(SERVER.to_string(), code.into())])
}

mod agent {
    use rmcp::model::{CallToolRequestParams, CallToolResult};
    use rmcp::service::{RunningService, ServiceError};
    use rmcp::transport::StreamableHttpClientTransport;
    use rmcp::transport::auth::{AuthClient, AuthorizationRequest, OAuthState};
    use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
    use rmcp::{RoleClient, ServiceExt};
    use serde_json::Value;

    use super::{BACK, Server};

    pub struct Agent {
        pub client: RunningService<RoleClient, ()>,
        pub auth: AuthClient<reqwest::Client>,
        /// The consent screen that the user saw.
        pub seen: String,
    }

    /// What a person does on the consent screen, given where the agent sends them.
    pub fn consent(server: &Server, cookie: &str, url: &str, scopes: &[&str]) -> String {
        consent_seen(server, cookie, url, scopes).1
    }

    /// Also the screen.
    pub fn consent_seen(
        server: &Server,
        cookie: &str,
        url: &str,
        scopes: &[&str],
    ) -> (String, String) {
        let path = &url[url.find("/oauth/").unwrap()..];
        let page = server.get(path, cookie);
        assert_eq!(page.status, 200, "{}", page.body);
        let key = page.body.split("name=\"key\" value=\"").nth(1).unwrap();
        let key = key.split('"').next().unwrap();
        let scopes: String = scopes
            .iter()
            .map(|scope| format!("&scope={scope}"))
            .collect();
        let body = format!("key={key}&choice=connect&days=90{scopes}");
        let answer = server.post_form("/oauth/authorize", cookie, &body);
        assert_eq!(answer.status, 303, "{}", answer.body);
        (page.body, answer.header("location").unwrap().to_string())
    }

    impl Agent {
        /// From nothing to a connection, as flow 1 describes.
        pub async fn connect(
            server: &Server,
            cookie: &str,
            client_id: &str,
            scopes: &[&str],
        ) -> Self {
            let resource = format!("{}/mcp", server.base());
            let started = ().serve(StreamableHttpClientTransport::from_uri(resource.clone()));
            let Err(error) = started.await else {
                panic!("no token, no connection");
            };
            let challenge = error
                .auth_challenge()
                .expect("the refusal says where to sign in");
            let mut state = OAuthState::new(resource.clone(), None).await.unwrap();
            // rmcp sends only https addresses of documents as such. The server
            // fetches this one all the same, since it is on this computer.
            let request = AuthorizationRequest::new(BACK)
                .with_preregistered_client(client_id)
                .with_challenge(challenge);
            state.start_authorization(request).await.unwrap();
            let url = state.get_authorization_url().await.unwrap();
            let (seen, back) = consent_seen(server, cookie, &url, scopes);
            if let Err(error) = state.handle_callback_url(&back).await {
                panic!("{error:?} for {back}\n{}", server.log.lock().unwrap());
            }
            let auth = AuthClient::new(
                reqwest::Client::new(),
                state.into_authorization_manager().unwrap(),
            );
            let config = StreamableHttpClientTransportConfig::with_uri(resource);
            let transport = StreamableHttpClientTransport::with_client(auth.clone(), config);
            Self {
                client: ().serve(transport).await.unwrap(),
                auth,
                seen,
            }
        }

        /// As a client does after a 403 that names more scopes: back to the
        /// consent screen, which the user agrees to. Returns the screen.
        pub async fn allow_more(&self, server: &Server, cookie: &str, scopes: &[&str]) -> String {
            let manager = self.auth.auth_manager.lock().await;
            let url = manager
                .request_scope_upgrade(&scopes.join(" "))
                .await
                .unwrap();
            let (seen, back) = consent_seen(server, cookie, &url, scopes);
            let back = url::Url::parse(&back).unwrap();
            let pairs: std::collections::HashMap<String, String> =
                back.query_pairs().into_owned().collect();
            let exchanged = manager.exchange_code_for_token_with_issuer(
                &pairs["code"],
                &pairs["state"],
                pairs.get("iss").map(String::as_str),
            );
            exchanged.await.unwrap();
            seen
        }

        pub async fn token(&self) -> String {
            let manager = self.auth.auth_manager.lock().await;
            manager.get_access_token().await.unwrap()
        }

        pub async fn tools(&self) -> Vec<String> {
            let tools = self.client.list_all_tools().await.unwrap();
            tools
                .into_iter()
                .map(|tool| tool.name.into_owned())
                .collect()
        }

        pub async fn call(
            &self,
            tool: &str,
            arguments: Value,
        ) -> Result<CallToolResult, ServiceError> {
            let mut params = CallToolRequestParams::new(tool.to_string());
            if let Value::Object(arguments) = arguments {
                params = params.with_arguments(arguments);
            }
            self.client.call_tool(params).await
        }
    }

    pub fn text(result: &CallToolResult) -> String {
        result.content[0].as_text().unwrap().text.clone()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn agents_call_the_tools_that_users_allow() {
    let (documents, _) = documents();
    let client = format!("{documents}/client.json");
    let folder = TempDir::new().unwrap();
    let data = folder.path().to_str().unwrap();
    let files = shop();
    let server = Server::start(&files, data);
    let cookie = sign_in(&files, data, &server, "sam@a.example");

    // Without a token: where to sign in, and with what.
    let answer = server.send("POST /mcp", "content-type: application/json\r\n", "{}");
    assert_eq!(answer.status, 401);
    let asked = answer.header("www-authenticate").unwrap();
    assert!(
        asked.contains(&format!(
            "resource_metadata=\"{}/.well-known/oauth-protected-resource/mcp\"",
            server.base()
        )),
        "{asked}"
    );
    let answer = server.send("POST /mcp", "authorization: Bearer nothing\r\n", "{}");
    assert!(
        answer
            .header("www-authenticate")
            .unwrap()
            .contains("invalid_token")
    );
    assert_eq!(server.get("/mcp", "").status, 405);

    let agent = agent::Agent::connect(&server, &cookie, &client, &["orders:read"]).await;
    // Its role may call these, also without the scope. Others are not tools.
    assert_eq!(agent.tools().await, ["orders.list", "orders.place"]);
    let tools = agent.client.list_all_tools().await.unwrap();
    let list = &tools[0];
    assert_eq!(list.description.as_deref(), Some("Lists your orders"));
    assert_eq!(
        list.annotations
            .as_ref()
            .and_then(|hints| hints.read_only_hint),
        Some(true)
    );
    assert!(list.output_schema.is_some() && tools[1].output_schema.is_none());
    assert_eq!(tools[1].input_schema["required"], json!(["sku"]));

    let listed = agent.call("orders.list", json!({})).await.unwrap();
    assert_ne!(
        listed.is_error,
        Some(true),
        "{listed:?}\n{}",
        server.log.lock().unwrap()
    );
    assert_eq!(
        listed.structured_content,
        Some(json!({ "orders": ["sam@a.example"] }))
    );
    assert_eq!(agent::text(&listed), r#"{"orders":["sam@a.example"]}"#);

    // A missing scope is an HTTP 403 that names everything the agent should have.
    let error = agent
        .call("orders.place", json!({ "sku": "tea" }))
        .await
        .unwrap_err();
    let asked = error.auth_challenge().expect("a challenge");
    assert!(
        asked.contains("insufficient_scope")
            && asked.contains("scope=\"orders:read orders:write\""),
        "{asked}"
    );

    // The user allows more, and the same agent goes on.
    let wanted = "orders:read orders:write";
    let url = agent
        .auth
        .auth_manager
        .lock()
        .await
        .request_scope_upgrade(wanted)
        .await
        .unwrap();
    let back = agent::consent(&server, &cookie, &url, &["orders:read", "orders:write"]);
    let back = Url::parse(&back).unwrap();
    let pairs: HashMap<String, String> = back.query_pairs().into_owned().collect();
    let manager = agent.auth.auth_manager.lock().await;
    let exchanged = manager.exchange_code_for_token_with_issuer(
        &pairs["code"],
        &pairs["state"],
        pairs.get("iss").map(String::as_str),
    );
    exchanged.await.unwrap();
    drop(manager);
    let placed = agent
        .call("orders.place", json!({ "sku": "tea" }))
        .await
        .unwrap();
    assert_eq!(
        (agent::text(&placed), placed.is_error),
        ("\"ordered tea\"".to_string(), Some(false))
    );

    // What the endpoint refuses comes back as a tool error, with its message.
    let refused = agent
        .call("orders.place", json!({ "sku": "none" }))
        .await
        .unwrap();
    assert_eq!(refused.is_error, Some(true));
    assert!(
        agent::text(&refused).starts_with("That is sold out (request "),
        "{refused:?}"
    );
    let invalid = agent
        .call("orders.place", json!({ "sku": "far too long for it" }))
        .await
        .unwrap();
    assert!(
        agent::text(&invalid).contains("does not match what this endpoint accepts"),
        "{invalid:?}"
    );
    assert!(agent.call("secret", json!({})).await.is_err(), "not a tool");
    // Not for this role: more access could not help, so it is no 403.
    let refused = agent.call("orders.all", json!({})).await.unwrap();
    assert!(
        agent::text(&refused).contains("more access would not help"),
        "{refused:?}"
    );

    // Limits count for each grant.
    for _ in 0..2 {
        assert_ne!(
            agent.call("orders.list", json!({})).await.unwrap().is_error,
            Some(true)
        );
    }
    let limited = agent.call("orders.list", json!({})).await.unwrap();
    assert!(
        agent::text(&limited).starts_with("Too many calls"),
        "{limited:?}"
    );

    // The logs say that it was an agent, with which grant.
    // The server writes them a moment after it answers.
    let is_it =
        |line: &&str| line.contains("\"name\":\"orders.place\"") && line.contains("sold_out");
    let mut logs = String::new();
    for _ in 0..250 {
        let output = runtime()
            .args(["logs", "--json", "--limit", "100"])
            .env("DATA_DIR", data)
            .output()
            .unwrap();
        logs = String::from_utf8(output.stdout).unwrap();
        if logs.lines().any(|line| is_it(&line)) {
            break;
        }
        std::thread::sleep(Duration::from_millis(40));
    }
    let line = logs.lines().find(is_it);
    let line: Value = serde_json::from_str(line.unwrap_or_else(|| panic!("{logs}"))).unwrap();
    assert_eq!(
        (line["way"].as_str(), line["kind"].as_str()),
        (Some("agent"), Some("endpoint"))
    );
    assert!(
        line["grant"]
            .as_str()
            .is_some_and(|grant| !grant.is_empty()),
        "{line}"
    );
    assert!(logs.contains("listed for agent"), "{logs}");

    // A disabled user's agent is asked to sign in again.
    let output = runtime()
        .args(["users", "--bundle"])
        .arg(save(&files).path())
        .args(["disable", "sam@a.example"])
        .env("DATA_DIR", data)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let error = agent.call("orders.list", json!({})).await.unwrap_err();
    assert!(
        error.auth_challenge().is_some() || format!("{error:?}").contains("Auth"),
        "{error:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn users_see_and_change_what_their_agents_do() {
    let (documents, _) = documents();
    let client = format!("{documents}/client.json");
    let folder = TempDir::new().unwrap();
    let data = folder.path().to_str().unwrap();
    let files = shop();
    let server = Server::start(&files, data);
    let cookie = sign_in(&files, data, &server, "sam@a.example");
    let page = |cookie: &str| server.get("/auth/agents", cookie);
    assert_eq!(
        page("").header("location"),
        Some("/auth/sign-in?next=/auth/agents")
    );
    assert!(page(&cookie).body.contains("No agent is connected"));
    let account = server.get("/auth/account", &cookie).body;
    assert!(account.contains("href=\"/auth/agents\""), "{account}");

    let scopes = ["orders:read", "orders:write"];
    let agent = agent::Agent::connect(&server, &cookie, &client, &scopes).await;
    agent.call("orders.list", json!({})).await.unwrap();
    agent
        .call("orders.place", json!({ "sku": "none" }))
        .await
        .unwrap();
    // The page reads the log, which is written soon after.
    let mut body = String::new();
    for _ in 0..100 {
        body = page(&cookie).body;
        if body.contains("Places an order") {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(body.contains("<h2>Example &lt;Agent&gt;</h2>"), "{body}");
    assert!(body.contains("From <strong>127.0.0.1</strong>"), "{body}");
    assert!(
        body.contains(&format!("<code>{}/mcp</code>", server.base())),
        "{body}"
    );
    assert!(
        body.contains("See your orders") && body.contains("Place orders"),
        "{body}"
    );
    assert!(
        body.contains("Lists your orders <small>Done</small>"),
        "{body}"
    );
    assert!(
        body.contains("Places an order <small>Not done (sold_out)</small>"),
        "{body}"
    );
    let id = body
        .split("name=\"id\" value=\"")
        .nth(1)
        .unwrap()
        .split('"')
        .next()
        .unwrap();

    // Only Sam can change Sam's agents, and only from the app's own pages.
    let remove = format!("action=remove&id={id}&scope=orders:write");
    let headers = format!(
        "origin: https://evil.example\r\ncookie: {cookie}\r\ncontent-type: application/x-www-form-urlencoded\r\n"
    );
    assert_eq!(
        server.send("POST /auth/agents", &headers, &remove).status,
        403
    );
    let ann = sign_in(&files, data, &server, "ann@a.example");
    server.post_form("/auth/agents", &ann, &remove);
    assert!(page(&cookie).body.contains("Place orders"));
    let removed = server.post_form("/auth/agents", &cookie, &remove);
    assert_eq!(removed.header("location"), Some("/auth/agents?removed"));
    let body = page(&cookie).body;
    assert!(
        !body.contains("Place orders") && body.contains("See your orders"),
        "{body}"
    );
    // At once, since tokens only point at the grant.
    let error = agent
        .call("orders.place", json!({ "sku": "tea" }))
        .await
        .unwrap_err();
    assert!(
        error
            .auth_challenge()
            .is_some_and(|asked| asked.contains("insufficient_scope")),
        "{error:?}"
    );
    assert!(agent.call("orders.list", json!({})).await.is_ok());

    // A new password asks about them, and can end them.
    let account = server.get("/auth/account", &cookie).body;
    assert!(
        account.contains("Also disconnect my agents (1)"),
        "{account}"
    );
    let change = "action=password&email=sam%40a.example&password=kettle-lamp-orbit&new=lamp-orbit-kettle&again=lamp-orbit-kettle&agents=end";
    let changed = server.post_form("/auth/account", &cookie, change);
    assert_eq!(
        changed.header("location"),
        Some("/auth/account?changed"),
        "{}",
        changed.body
    );
    assert!(agent.call("orders.list", json!({})).await.is_err());
    assert!(page(&cookie).body.contains("No agent is connected"));

    // Disconnecting ends every token at once.
    let agent = agent::Agent::connect(&server, &cookie, &client, &["orders:read"]).await;
    assert!(agent.call("orders.list", json!({})).await.is_ok());
    let body = page(&cookie).body;
    let id = body
        .split("name=\"id\" value=\"")
        .nth(1)
        .unwrap()
        .split('"')
        .next()
        .unwrap();
    let gone = server.post_form(
        "/auth/agents",
        &cookie,
        &format!("action=disconnect&id={id}"),
    );
    assert_eq!(gone.header("location"), Some("/auth/agents?disconnected"));
    assert!(agent.call("orders.list", json!({})).await.is_err());

    // Disabling the account ends them too, so enabling it brings none back.
    let agent = agent::Agent::connect(&server, &cookie, &client, &["orders:read"]).await;
    let users = |arguments: &[&str]| {
        let output = runtime()
            .args(["users", "--bundle"])
            .arg(save(&files).path())
            .args(arguments)
            .env("DATA_DIR", data)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    users(&["disable", "sam@a.example"]);
    users(&["enable", "sam@a.example"]);
    assert!(agent.call("orders.list", json!({})).await.is_err());

    let output = runtime()
        .args(["audit", "--since", "1h"])
        .env("DATA_DIR", data)
        .output()
        .unwrap();
    let all = String::from_utf8(output.stdout).unwrap();
    assert!(
        all.contains("sam@a.example  agent.change  (127.0.0.1 orders:read)"),
        "{all}"
    );
    assert!(
        all.contains("sam@a.example  agent.disconnect  (127.0.0.1)"),
        "{all}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn operators_turn_agents_off_and_disconnect_them() {
    use app_data::admins::Switch;

    let (documents, _) = documents();
    let client = format!("{documents}/client.json");
    let folder = TempDir::new().unwrap();
    let data = folder.path().to_str().unwrap();
    let files = shop();
    let server = Server::start(&files, data);
    let cookie = sign_in(&files, data, &server, "sam@a.example");
    let agent = agent::Agent::connect(&server, &cookie, &client, &["orders:read"]).await;
    assert_eq!(agent.tools().await, ["orders.list", "orders.place"]);

    // As the dashboard turns them off, which the next call sees.
    let admins = app_data::Folder::new(data).admins().unwrap();
    let refused = async |tool: &str, arguments| {
        let result = agent.call(tool, arguments).await.unwrap();
        assert_eq!(result.is_error, Some(true), "{result:?}");
        agent::text(&result)
    };
    admins
        .set_agents(&Switch::Tool("orders.list".into()), false)
        .unwrap();
    assert_eq!(agent.tools().await, ["orders.place"]);
    let text = refused("orders.list", json!({})).await;
    assert!(text.contains("turned off this tool"), "{text}");
    // Other tools still ask for the scope they lack.
    let error = agent
        .call("orders.place", json!({ "sku": "tea" }))
        .await
        .unwrap_err();
    assert!(error.auth_challenge().is_some(), "{error:?}");
    // Off, asking for more would not help, so it is no 403.
    admins
        .set_agents(&Switch::Role("customer".into()), false)
        .unwrap();
    assert!(agent.tools().await.is_empty());
    let text = refused("orders.place", json!({ "sku": "tea" })).await;
    assert!(text.contains("for the user's role"), "{text}");
    admins.set_agents(&Switch::App, false).unwrap();
    let text = refused("orders.place", json!({ "sku": "tea" })).await;
    assert!(text.contains("turned off agent access,"), "{text}");
    for switch in [
        Switch::App,
        Switch::Role("customer".into()),
        Switch::Tool("orders.list".into()),
    ] {
        admins.set_agents(&switch, true).unwrap();
    }
    assert!(agent.call("orders.list", json!({})).await.is_ok());

    // `my-app users` shows each user's agents, and can end them.
    let users = |arguments: &[&str]| {
        let output = runtime()
            .args(["users", "--bundle"])
            .arg(save(&files).path())
            .args(arguments)
            .env("DATA_DIR", data)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    };
    let listed = users(&[]);
    assert!(
        listed.contains("\n  agent Example <Agent> from 127.0.0.1: orders:read. Until "),
        "{listed}"
    );
    assert!(listed.contains(", last used "), "{listed}");
    assert_eq!(
        users(&["disconnect", "sam@a.example"]),
        "disconnected the agent of sam@a.example\n"
    );
    assert!(agent.call("orders.list", json!({})).await.is_err());
    assert_eq!(
        users(&["disconnect", "sam@a.example"]),
        "sam@a.example has no agents\n"
    );
    assert!(!users(&[]).contains("  agent "));
    let output = runtime()
        .args(["audit", "--since", "1h"])
        .env("DATA_DIR", data)
        .output()
        .unwrap();
    let all = String::from_utf8(output.stdout).unwrap();
    assert!(all.contains("  users.disconnect  sam@a.example\n"), "{all}");
}

/// The example app, as `build` bundles it.
async fn example() -> Files {
    use app_build::Mode;
    let project = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/orders");
    let mut files = app_build::server(&project, Mode::Production).await.unwrap();
    files.extend(app_build::client(&project, Mode::Production).await.unwrap());
    files
}

fn users_command(files: &Files, data: &str, arguments: &[&str]) -> String {
    let output = runtime()
        .args(["users", "--bundle"])
        .arg(save(files).path())
        .args(arguments)
        .env("DATA_DIR", data)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

/// Flow 1 of the plan, with the example app: connect, allow more later, review
/// and disconnect, and what goes wrong.
#[tokio::test(flavor = "multi_thread")]
async fn flow_1_with_the_example_app() {
    use app_data::admins::Switch;

    let (documents, _) = documents();
    let client = format!("{documents}/client.json");
    let folder = TempDir::new().unwrap();
    let data = folder.path().to_str().unwrap();
    let files = example().await;
    let server = Server::start(&files, data);
    let cookie = sign_in(&files, data, &server, "sam@a.example");
    let page = || server.get("/auth/agents", &cookie).body;

    // Connect: the address is on Sam's page, and the screen asks for reading only.
    assert!(
        server
            .get("/auth/account", &cookie)
            .body
            .contains("href=\"/auth/agents\"")
    );
    let address = format!("{}/mcp", server.base());
    assert!(page().contains(&format!("<code>{address}</code>")));
    let agent = agent::Agent::connect(&server, &cookie, &client, &["orders:read"]).await;
    let seen = &agent.seen;
    assert!(seen.contains("Example &lt;Agent&gt;"), "{seen}");
    assert!(
        seen.contains("We can't verify who made this agent"),
        "{seen}"
    );
    assert!(
        seen.contains("See products, prices and your orders"),
        "{seen}"
    );
    assert!(seen.contains("value=\"orders:read\" checked"), "{seen}");
    assert!(
        seen.contains("Place orders for you")
            && seen.contains("without asking you")
            && !seen.contains("value=\"orders:write\" checked"),
        "{seen}"
    );
    assert!(seen.contains("<option value=\"90\" selected>"), "{seen}");
    let mut tools = agent.tools().await;
    tools.sort();
    assert_eq!(tools, ["orders.create", "orders.list", "prices.list"]);
    let prices = agent.call("prices.list", json!({})).await.unwrap();
    assert!(agent::text(&prices).contains("A1"), "{prices:?}");

    // Allow more later: the tool is there, the call names the scope it lacks.
    let order = json!({ "sku": "A1", "quantity": 1 });
    let error = agent
        .call("orders.create", order.clone())
        .await
        .unwrap_err();
    let asked = error.auth_challenge().expect("a challenge");
    assert!(
        asked.contains("scope=\"orders:read orders:write\""),
        "{asked}"
    );
    let seen = agent
        .allow_more(&server, &cookie, &["orders:read", "orders:write"])
        .await;
    assert!(seen.contains("It can already:"), "{seen}");
    assert!(!seen.contains("value=\"orders:write\" checked"), "{seen}");
    let placed = agent.call("orders.create", order.clone()).await.unwrap();
    assert_eq!(
        placed.structured_content.as_ref().unwrap()["total"],
        250,
        "{placed:?}"
    );
    let listed = agent.call("orders.list", json!({})).await.unwrap();
    assert!(
        agent::text(&listed).contains("\"sku\":\"A1\""),
        "{listed:?}"
    );
    let refused = agent
        .call("orders.create", json!({ "sku": "ZZ", "quantity": 1 }))
        .await
        .unwrap();
    assert!(agent::text(&refused).starts_with("There is no product with this code"));

    // Review: what it can do, when, and what it did.
    let mut body = String::new();
    for _ in 0..100 {
        body = page();
        if body.contains("Not done (unknown_sku)") {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    for expected in [
        "From <strong>127.0.0.1</strong>",
        "See products, prices and your orders",
        "Place orders for you",
        "Last used ",
        "Access ends ",
        "Place an order. <small>Done</small>",
        "List your orders, the newest first. <small>Done</small>",
        "Place an order. <small>Not done (unknown_sku)</small>",
    ] {
        assert!(body.contains(expected), "{expected} in {body}");
    }

    // The operator turns agents off: tools go, calls are refused, the grant stays
    // and the page says why.
    let admins = app_data::Folder::new(data).admins().unwrap();
    admins.set_agents(&Switch::App, false).unwrap();
    assert!(agent.tools().await.is_empty());
    let off = agent.call("orders.list", json!({})).await.unwrap();
    assert!(
        agent::text(&off).contains("turned off agent access"),
        "{off:?}"
    );
    let body = page();
    assert!(
        body.contains("turned off agents for now") && body.contains("Disconnect"),
        "{body}"
    );
    admins.set_agents(&Switch::App, true).unwrap();
    admins
        .set_agents(&Switch::Tool("orders.create".into()), false)
        .unwrap();
    assert!(
        page().contains("turned off these for agents for now:</p>\n<ul><li>Place an order.</li>")
    );
    admins
        .set_agents(&Switch::Tool("orders.create".into()), true)
        .unwrap();
    assert!(!page().contains("turned off"));

    // Its token is for the app's MCP only.
    let token = agent.token().await;
    let mut stream = TcpStream::connect(("127.0.0.1", server.admin_port)).unwrap();
    let hello = r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#;
    write!(
        stream,
        "POST /mcp HTTP/1.1\r\nhost: localhost:{}\r\nconnection: close\r\ncontent-type: application/json\r\nauthorization: Bearer {token}\r\ncontent-length: {}\r\n\r\n{hello}",
        server.admin_port,
        hello.len()
    )
    .unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).unwrap();
    assert!(answer.starts_with("HTTP/1.1 401"), "{answer}");

    // Removing a permission applies to the next call, and so does disconnecting.
    let id = body_id(&page());
    let removed = server.post_form(
        "/auth/agents",
        &cookie,
        &format!("action=remove&id={id}&scope=orders:write"),
    );
    assert_eq!(removed.header("location"), Some("/auth/agents?removed"));
    let error = agent
        .call("orders.create", order.clone())
        .await
        .unwrap_err();
    assert!(error.auth_challenge().is_some(), "{error:?}");
    assert!(agent.call("orders.list", json!({})).await.is_ok());
    server.post_form(
        "/auth/agents",
        &cookie,
        &format!("action=disconnect&id={id}"),
    );
    assert!(agent.call("orders.list", json!({})).await.is_err());
    assert!(page().contains("No agent is connected"));

    // A disabled account stops every agent.
    let agent = agent::Agent::connect(&server, &cookie, &client, &["orders:read"]).await;
    assert!(agent.call("orders.list", json!({})).await.is_ok());
    users_command(&files, data, &["disable", "sam@a.example"]);
    assert!(agent.call("orders.list", json!({})).await.is_err());
}

fn body_id(body: &str) -> String {
    let after = body.split("name=\"id\" value=\"").nth(1).expect("an agent");
    after.split('"').next().unwrap().to_string()
}

/// A role that changes keeps the grant, and calls are checked against the role.
#[tokio::test(flavor = "multi_thread")]
async fn agents_lose_what_their_users_lose() {
    let (documents, _) = documents();
    let client = format!("{documents}/client.json");
    let folder = TempDir::new().unwrap();
    let data = folder.path().to_str().unwrap();
    let files = shop();
    let server = Server::start(&files, data);
    let cookie = sign_in(&files, data, &server, "sam@a.example");
    users_command(&files, data, &["role", "sam@a.example", "staff"]);
    let scopes = ["orders:read", "staff:read"];
    let agent = agent::Agent::connect(&server, &cookie, &client, &scopes).await;
    let all = agent.call("orders.all", json!({})).await.unwrap();
    assert_eq!(agent::text(&all), "\"all\"", "{all:?}");

    users_command(&files, data, &["role", "sam@a.example", "customer"]);
    assert!(!agent.tools().await.contains(&"orders.all".to_string()));
    let refused = agent.call("orders.all", json!({})).await.unwrap();
    assert!(
        agent::text(&refused).contains("more access would not help"),
        "{refused:?}"
    );
    assert!(agent.call("orders.list", json!({})).await.is_ok());
    let body = server.get("/auth/agents", &cookie).body;
    assert!(
        body.contains("See everything<br><small>Your account cannot do this now.</small>"),
        "{body}"
    );
    // Back again, it can.
    users_command(&files, data, &["role", "sam@a.example", "staff"]);
    assert!(agent.call("orders.all", json!({})).await.is_ok());
}
