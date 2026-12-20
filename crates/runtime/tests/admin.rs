//! The admin dashboard of a running server: its listener, and how admins sign in.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::process::{Child, Command, Stdio};

use app_build::Files;
use app_bundle::{SERVER, pack};
use serde_json::{Value, json};
use tempfile::{NamedTempFile, TempDir};

const RUNTIME: &str = env!("CARGO_BIN_EXE_loyal-server-runtime");
const APP: &str = "export default { config: { name: 'shop', version: '2' }, endpoints: [] };";
/// With users, settings and a feature.
const SHOP: &str =
    "export default { config: { name: 'shop', version: '2', roles: ['customer', 'staff'],
    signIn: { signUp: 'invited', password: true },
    settings: { many: { type: 'number', minimum: 0, default: 3, description: 'How many' } },
    features: { gate: 'Opens the gate' } }, endpoints: [] };";

struct Server {
    child: Child,
    /// Of the dashboard.
    port: u16,
    /// For the first admin, if the server printed one.
    code: Option<String>,
    /// Of the app, such as `127.0.0.1:4000`.
    app: String,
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
        serde_json::from_str(&self.body).unwrap_or_else(|_| panic!("not JSON: {}", self.body))
    }

    /// Such as `admin-3001=...`.
    fn cookie(&self) -> String {
        let cookie = self
            .header("set-cookie")
            .unwrap_or_else(|| panic!("no cookie in {}", self.head));
        cookie.split(';').next().unwrap().to_string()
    }
}

impl Server {
    fn start(data: &Path, environment: &[(&str, &str)]) -> Self {
        Self::start_app(data, environment, APP)
    }

    fn start_app(data: &Path, environment: &[(&str, &str)], app: &str) -> Self {
        Self::start_files(
            data,
            environment,
            Files::from([(SERVER.to_string(), app.into())]),
        )
    }

    fn start_files(data: &Path, environment: &[(&str, &str)], files: Files) -> Self {
        let mut bundle = NamedTempFile::new().unwrap();
        bundle.write_all(&pack(&files).unwrap()).unwrap();
        // Read only if it does not start.
        let errors = NamedTempFile::new().unwrap();
        let mut child = Command::new(RUNTIME)
            .args(["serve", "--port", "0"])
            .arg(bundle.path())
            .env("LOG_FORMAT", "text")
            .env("DATA_DIR", data)
            .env("ADMIN_ADDRESS", "127.0.0.1:0")
            .envs(environment.iter().copied())
            .stdout(Stdio::piped())
            .stderr(errors.reopen().unwrap())
            .spawn()
            .unwrap();
        let mut stdout = BufReader::new(child.stdout.take().unwrap());
        let (mut port, mut code, mut app) = (None, None, None);
        let mut said = String::new();
        // The lines come in one piece, and the first admin's code last.
        loop {
            let mut line = String::new();
            if stdout.read_line(&mut line).unwrap() == 0 {
                break;
            }
            said += &line;
            if app.is_none() {
                app = line
                    .trim()
                    .rsplit_once("http://")
                    .map(|(_, address)| address.to_string());
            }
            if let Some(rest) = line.strip_prefix("Admin  http://localhost:") {
                port = rest.split(' ').next().and_then(|port| port.parse().ok());
            }
            if let Some(rest) = line.split("enter the code ").nth(1) {
                code = rest.split(' ').next().map(String::from);
            }
            if port.is_some() && stdout.buffer().is_empty() {
                break;
            }
        }
        // Without a code, the lines end with the dashboard's.
        let port = port.unwrap_or_else(|| {
            let errors = std::fs::read_to_string(errors.path()).unwrap_or_default();
            panic!("no dashboard in:\n{said}\n{errors}")
        });
        Self {
            child,
            port,
            code,
            app: app.unwrap_or_default(),
            _bundle: bundle,
        }
    }

    fn host(&self) -> String {
        format!("localhost:{}", self.port)
    }

    fn origin(&self) -> String {
        format!("http://localhost:{}", self.port)
    }

    /// `headers` end with `\r\n`.
    fn send(&self, request: &str, headers: &str, body: &str) -> Answer {
        let mut stream = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        let length = body.len();
        write!(
            stream,
            "{request} HTTP/1.1\r\nconnection: close\r\ncontent-length: {length}\r\n{headers}\r\n{body}"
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
        let headers = format!("host: {}\r\ncookie: {cookie}\r\n", self.host());
        self.send(&format!("GET {path}"), &headers, "")
    }

    /// As the dashboard's page sends it.
    fn post(&self, path: &str, cookie: &str, body: &Value) -> Answer {
        let headers = format!(
            "host: {}\r\norigin: {}\r\ncontent-type: application/json\r\ncookie: {cookie}\r\nuser-agent: Mozilla/5.0 (Macintosh) Chrome/150.0 Safari/537.36\r\n",
            self.host(),
            self.origin()
        );
        self.send(&format!("POST {path}"), &headers, &body.to_string())
    }

    fn state(&self, cookie: &str) -> Value {
        let answer = self.get("/api/state", cookie);
        assert_eq!(answer.status, 200, "{}", answer.body);
        answer.json()
    }

    fn challenge(&self, body: Value) -> Value {
        let answer = self.post("/api/sign-in/options", "", &body);
        assert_eq!(answer.status, 200, "{}", answer.body);
        answer.json()["publicKey"].clone()
    }

    /// Makes a passkey with the code, and returns the session's cookie.
    fn join(&self, device: &Authenticator, code: &str, name: &str) -> String {
        let options = self.challenge(json!({ "for": "join", "code": code, "name": name }));
        let made = device.create(options["challenge"].as_str().unwrap(), &self.origin());
        let answer = self.post("/api/sign-in/join", "", &made);
        assert_eq!(answer.status, 200, "{}", answer.body);
        answer.cookie()
    }

    fn sign_in(&self, device: &Authenticator, user: &str, count: u32) -> Answer {
        let options = self.challenge(json!({ "for": "sign-in" }));
        assert_eq!(options["rpId"], "localhost");
        let used = device.get(
            options["challenge"].as_str().unwrap(),
            &self.origin(),
            user,
            count,
        );
        self.post("/api/sign-in/passkey", "", &used)
    }
}

fn admin(data: &Path, arguments: &[&str]) -> (bool, String) {
    let output = Command::new(RUNTIME)
        .arg("admin")
        .args(arguments)
        .env("DATA_DIR", data)
        .output()
        .unwrap();
    let text = [output.stdout, output.stderr].concat();
    (output.status.success(), String::from_utf8(text).unwrap())
}

fn audit_of(data: &Path) -> String {
    let output = Command::new(RUNTIME)
        .arg("audit")
        .env("DATA_DIR", data)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout).unwrap()
}

/// Plays the part of a device with passkeys.
struct Authenticator {
    key: aws_lc_rs::signature::EcdsaKeyPair,
    id: Vec<u8>,
}

fn base64url(bytes: &[u8]) -> String {
    use base64::Engine;
    base64::prelude::BASE64_URL_SAFE_NO_PAD.encode(bytes)
}

fn sha256(bytes: &[u8]) -> Vec<u8> {
    aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, bytes)
        .as_ref()
        .to_vec()
}

/// CBOR for a byte string or text of fewer than 256 bytes.
fn cbor(kind: u8, bytes: &[u8]) -> Vec<u8> {
    let head = match bytes.len() {
        length @ 0..=23 => vec![kind << 5 | length as u8],
        length => vec![kind << 5 | 24, length as u8],
    };
    [head, bytes.to_vec()].concat()
}

impl Authenticator {
    fn new(id: u8) -> Self {
        let signing = &aws_lc_rs::signature::ECDSA_P256_SHA256_ASN1_SIGNING;
        Self {
            key: aws_lc_rs::signature::EcdsaKeyPair::generate(signing).unwrap(),
            id: vec![id; 16],
        }
    }

    fn auth_data(count: u32, attested: &[u8]) -> Vec<u8> {
        let flags = if attested.is_empty() { 0x05 } else { 0x45 };
        [
            sha256(b"localhost"),
            vec![flags],
            count.to_be_bytes().to_vec(),
            attested.to_vec(),
        ]
        .concat()
    }

    fn client_data(kind: &str, challenge: &str, origin: &str) -> Vec<u8> {
        let data = json!({ "type": kind, "challenge": challenge, "origin": origin });
        data.to_string().into_bytes()
    }

    fn create(&self, challenge: &str, origin: &str) -> Value {
        use aws_lc_rs::signature::KeyPair;
        let point = self.key.public_key().as_ref().to_vec();
        // {1: 2, 3: -7, -1: 1, -2: x, -3: y}
        let cose = [
            vec![0xa5, 0x01, 0x02, 0x03, 0x26, 0x20, 0x01, 0x21],
            cbor(2, &point[1..33]),
            vec![0x22],
            cbor(2, &point[33..]),
        ]
        .concat();
        let attested = [vec![0; 16], vec![0, 16], self.id.clone(), cose].concat();
        let auth = Self::auth_data(0, &attested);
        let attestation = [
            vec![0xa3],
            cbor(3, b"fmt"),
            cbor(3, b"none"),
            cbor(3, b"attStmt"),
            vec![0xa0],
            cbor(3, b"authData"),
            [vec![0x59], (auth.len() as u16).to_be_bytes().to_vec(), auth].concat(),
        ]
        .concat();
        let data = Self::client_data("webauthn.create", challenge, origin);
        json!({
            "clientDataJson": base64url(&data),
            "attestationObject": base64url(&attestation),
        })
    }

    fn get(&self, challenge: &str, origin: &str, user: &str, count: u32) -> Value {
        let data = Self::client_data("webauthn.get", challenge, origin);
        let auth = Self::auth_data(count, &[]);
        let message = [auth.clone(), sha256(&data)].concat();
        let random = aws_lc_rs::rand::SystemRandom::new();
        let signature = self.key.sign(&random, &message).unwrap();
        json!({
            "id": base64url(&self.id),
            "clientDataJson": base64url(&data),
            "authenticatorData": base64url(&auth),
            "signature": base64url(signature.as_ref()),
            "userHandle": base64url(user.as_bytes()),
        })
    }
}

#[test]
fn only_the_dashboards_own_page_reaches_it() {
    let folder = TempDir::new().unwrap();
    let server = Server::start(folder.path(), &[]);
    let page = server.get("/", "");
    assert_eq!(page.status, 200);
    assert!(
        page.body
            .contains("<script type=\"module\" src=\"/_app/main-"),
        "{}",
        page.body
    );
    let policy = page.header("content-security-policy").unwrap();
    assert!(policy.contains("script-src 'self'") && policy.contains("frame-ancestors 'none'"));
    assert_eq!(page.header("x-frame-options"), Some("DENY"));
    // Any path shows the client, which knows its screens.
    assert!(server.get("/users", "").body.contains("/_app/main-"));
    assert_eq!(server.get("/_app/nothing.js", "").status, 404);
    let script = page
        .body
        // The theme's script comes before it, and can change.
        .split("type=\"module\" src=\"")
        .nth(1)
        .unwrap()
        .split('"')
        .next()
        .unwrap();
    let script = server.get(script, "");
    assert_eq!(
        script.header("content-type"),
        Some("text/javascript; charset=utf-8")
    );
    assert!(
        script
            .header("cache-control")
            .unwrap()
            .contains("immutable")
    );

    // A web page cannot reach us by pointing its own name here.
    let elsewhere = server.send("GET /api/state", "host: shop.example\r\n", "");
    assert_eq!(elsewhere.status, 421);
    // Browsers have passkeys only at a name.
    let by_address = server.send(
        "GET /users?a=1",
        &format!("host: 127.0.0.1:{}\r\n", server.port),
        "",
    );
    assert_eq!(by_address.status, 307);
    assert_eq!(
        by_address.header("location"),
        Some(format!("http://localhost:{}/users?a=1", server.port).as_str())
    );

    // Changes come only from our own page, as JSON.
    let headers = |origin: &str, kind: &str| {
        format!(
            "host: {}\r\norigin: {origin}\r\ncontent-type: {kind}\r\n",
            server.host()
        )
    };
    let body = r#"{"code":"x"}"#;
    for (origin, kind, status) in [
        ("", "application/json", 403),
        ("http://localhost:3000", "application/json", 403),
        ("http://localhost", "application/json", 403),
        (&server.origin(), "text/plain", 415),
        (&server.origin(), "application/json", 400),
    ] {
        let answer = server.send("POST /api/sign-in/code", &headers(origin, kind), body);
        assert_eq!(answer.status, status, "{origin} {kind}: {}", answer.body);
    }
    let large = json!({ "code": "x".repeat(20_000) });
    assert_eq!(server.post("/api/sign-in/code", "", &large).status, 413);

    // Nothing else before signing in.
    let state = server.state("");
    assert_eq!(state["admin"], Value::Null);
    assert_eq!(state["environment"], Value::Null);
    assert_eq!(state["production"], true);
    assert_eq!(
        (state["app"].as_str(), state["version"].as_str()),
        (Some("shop"), Some("2"))
    );
    assert_eq!(server.get("/api/users", "").status, 401);
}

#[test]
fn the_first_admin_comes_with_the_code_from_the_start() {
    let folder = TempDir::new().unwrap();
    let data = folder.path();
    let server = Server::start(data, &[("ENVIRONMENT_NAME", "staging")]);
    let code = server.code.clone().expect("a code for the first admin");
    let state = server.state("");
    assert_eq!(state["gate"], json!({ "signIn": true, "firstAdmin": true }));
    assert_eq!(
        (state["environment"].as_str(), &state["production"]),
        (Some("staging"), &json!(false))
    );

    let wrong = server.post("/api/sign-in/code", "", &json!({ "code": "AAAA-AAAA" }));
    assert_eq!(
        (wrong.status, wrong.json()["error"]["code"].as_str()),
        (400, Some("wrong_code"))
    );
    // Lowercase, without the dash, is the same.
    let plain = code.to_lowercase().replace('-', "");
    let invite = server.post("/api/sign-in/code", "", &json!({ "code": plain }));
    assert_eq!(invite.status, 200, "{}", invite.body);
    assert_eq!(
        invite.json(),
        json!({ "name": null, "role": "owner", "exists": false })
    );

    // The first admin chooses a name, which browsers show with the app's.
    let bad_name = server.post(
        "/api/sign-in/options",
        "",
        &json!({ "for": "join", "code": code, "name": " rob" }),
    );
    assert_eq!(bad_name.status, 400, "{}", bad_name.body);
    let options = server.challenge(json!({ "for": "join", "code": code, "name": "rob" }));
    assert_eq!(options["user"]["name"], "rob · shop staging");
    assert_eq!(options["rp"]["id"], "localhost");
    let device = Authenticator::new(1);
    let made = device.create(options["challenge"].as_str().unwrap(), &server.origin());
    // From another page's origin, it does not count.
    let elsewhere = device.create(
        server.challenge(json!({ "for": "join", "code": code, "name": "rob" }))["challenge"]
            .as_str()
            .unwrap(),
        "http://localhost:3000",
    );
    assert_eq!(server.post("/api/sign-in/join", "", &elsewhere).status, 400);
    let joined = server.post("/api/sign-in/join", "", &made);
    assert_eq!(joined.status, 200, "{}", joined.body);
    let rob = joined.cookie();
    assert!(rob.starts_with(&format!("admin-{}=", server.port)), "{rob}");
    let cookie = joined.header("set-cookie").unwrap();
    assert!(
        cookie.contains("HttpOnly") && cookie.contains("SameSite=Strict"),
        "{cookie}"
    );
    let admin = &server.state(&rob)["admin"];
    assert_eq!(
        (admin["name"].as_str(), admin["role"].as_str()),
        (Some("rob"), Some("owner"))
    );
    let id = admin["id"].as_str().unwrap().to_string();
    // Signed in, the rest of the API is there.
    assert_eq!(server.get("/api/users", &rob).status, 200);
    assert_eq!(server.get("/api/nothing", &rob).status, 404);

    // The code works once, and the first code no more once there is an admin.
    let again = server.post("/api/sign-in/code", "", &json!({ "code": code }));
    assert_eq!(again.status, 400);
    assert_eq!(server.state("")["gate"]["firstAdmin"], false);

    // Signing out ends the session.
    let out = server.post("/api/sign-out", &rob, &json!({}));
    assert!(out.header("set-cookie").unwrap().contains("Max-Age=0"));
    assert_eq!(server.state(&rob)["admin"], Value::Null);

    // The passkey signs in, while its count goes up.
    let signed_in = server.sign_in(&device, &id, 1);
    assert_eq!(signed_in.status, 200, "{}", signed_in.body);
    let rob = signed_in.cookie();
    assert_eq!(server.state(&rob)["admin"]["name"], "rob");
    assert_eq!(server.sign_in(&device, &id, 1).status, 401);
    assert_eq!(server.sign_in(&Authenticator::new(9), &id, 5).status, 401);
    assert_eq!(server.sign_in(&device, "someone else", 6).status, 401);

    let all = audit_of(data);
    assert!(all.contains("  admin rob  admin.join  (owner)\n"), "{all}");
    drop(server);
    // Started again, there is no code, since there is an admin.
    let server = Server::start(data, &[]);
    assert_eq!(server.code, None);
}

#[test]
fn operators_invite_admins_and_change_them() {
    let folder = TempDir::new().unwrap();
    let data = folder.path();
    let server = Server::start(data, &[]);
    let rob = server.join(&Authenticator::new(1), server.code.as_ref().unwrap(), "rob");

    let (is_ok, said) = admin(data, &["invite", "sam", "--role", "admin"]);
    assert!(is_ok, "{said}");
    assert!(
        said.contains("sam becomes an admin with the role admin"),
        "{said}"
    );
    let code = said.lines().next().unwrap();
    let invite = server.post("/api/sign-in/code", "", &json!({ "code": code }));
    assert_eq!(
        invite.json(),
        json!({ "name": "sam", "role": "admin", "exists": false })
    );
    // The name comes with the code.
    let sam_device = Authenticator::new(2);
    let sam = server.join(&sam_device, code, "ignored");
    let state = server.state(&sam);
    assert_eq!(
        (
            state["admin"]["name"].as_str(),
            state["admin"]["role"].as_str()
        ),
        (Some("sam"), Some("admin"))
    );
    let sam_id = state["admin"]["id"].as_str().unwrap().to_string();

    // Lost passkeys: a new code adds one for the same admin.
    let (is_ok, said) = admin(data, &["invite", "sam"]);
    assert!(is_ok && said.contains("sam can add a passkey"), "{said}");
    let options = server.challenge(json!({ "for": "join", "code": said.lines().next().unwrap() }));
    assert_eq!(options["excludeCredentials"].as_array().unwrap().len(), 1);
    assert_eq!(options["user"]["id"], base64url(sam_id.as_bytes()));
    let (is_ok, said) = admin(data, &["invite", "sam", "--role", "owner"]);
    assert!(!is_ok && said.contains("admin role sam"), "{said}");

    let (is_ok, said) = admin(data, &[]);
    assert!(is_ok, "{said}");
    assert!(
        said.contains("rob  owner   1 passkey   last signed in "),
        "{said}"
    );
    assert!(
        said.contains("sam  admin   1 passkey   last signed in "),
        "{said}"
    );

    // A new role counts from the next request.
    assert!(admin(data, &["role", "sam", "viewer"]).0);
    assert_eq!(server.state(&sam)["admin"]["role"], "viewer");
    let (is_ok, said) = admin(data, &["role", "rob", "admin"]);
    assert!(!is_ok && said.contains("rob is the last owner"), "{said}");
    let (is_ok, said) = admin(data, &["remove", "nobody"]);
    assert!(
        !is_ok && said.contains("there is no admin nobody"),
        "{said}"
    );

    assert!(admin(data, &["sign-out", "sam"]).0);
    assert_eq!(server.state(&sam)["admin"], Value::Null);
    assert!(admin(data, &["remove", "sam"]).0);
    assert_eq!(server.sign_in(&sam_device, &sam_id, 1).status, 401);
    assert_eq!(server.state(&rob)["admin"]["name"], "rob");

    // Removed admins are named by their ID.
    let all = audit_of(data);
    let joined = format!("  admin {sam_id}  admin.join  (admin)\n");
    for expected in [
        "  admin.invite  admin sam  (admin)\n",
        &joined,
        "  admin.role  admin sam  (viewer)\n",
        "  admin.role  admin rob  (admin)  FAILED\n",
        "  admin.sign-out  admin sam\n",
        "  admin.remove  admin sam\n",
    ] {
        assert!(all.contains(expected), "{expected:?} in {all}");
    }
}

#[test]
fn guessing_codes_stops_soon() {
    let folder = TempDir::new().unwrap();
    let server = Server::start(folder.path(), &[]);
    for _ in 0..10 {
        let wrong = server.post("/api/sign-in/code", "", &json!({ "code": "AAAA-AAAA" }));
        assert_eq!(wrong.status, 400);
    }
    let code = server.code.as_ref().unwrap();
    let right = server.post("/api/sign-in/code", "", &json!({ "code": code }));
    assert_eq!(right.status, 429, "{}", right.body);
}

#[test]
fn the_dashboard_can_be_off_or_elsewhere() {
    let folder = TempDir::new().unwrap();
    let bundle = {
        let mut file = NamedTempFile::new().unwrap();
        file.write_all(&pack(&Files::from([(SERVER.to_string(), APP.into())])).unwrap())
            .unwrap();
        file
    };
    let start = |environment: &[(&str, &str)]| {
        let mut child = Command::new(RUNTIME)
            .args(["serve", "--port", "0"])
            .arg(bundle.path())
            .env("DATA_DIR", folder.path())
            .env("ADMIN_ADDRESS", "127.0.0.1:0")
            .envs(environment.iter().copied())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut said = String::new();
        let mut stdout = BufReader::new(child.stdout.take().unwrap());
        // The lines come in one piece, or none if the start fails.
        while stdout.read_line(&mut said).unwrap_or(0) > 0 && !stdout.buffer().is_empty() {}
        let _ = child.kill();
        let mut error = String::new();
        child
            .stderr
            .take()
            .unwrap()
            .read_to_string(&mut error)
            .unwrap();
        child.wait().unwrap();
        said + &error
    };
    let first_lines = |environment: &[(&str, &str)]| {
        // A worker that the last server was starting can hold its lock on the
        // folder for a moment after the server is gone.
        for _ in 0..50 {
            let said = start(environment);
            if !said.contains("another server is using it") {
                return said;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        panic!("the data folder stays locked");
    };
    let said = first_lines(&[("ADMIN_ADDRESS", "off")]);
    assert!(!said.contains("Admin"), "{said}");
    let said = first_lines(&[("ADMIN_URL", "https://admin.shop.example")]);
    assert!(
        said.contains("Admin  https://admin.shop.example/\n"),
        "{said}"
    );
    for (name, value) in [
        ("ADMIN_URL", "http://admin.shop.example"),
        ("ADMIN_ADDRESS", "3001"),
    ] {
        let said = first_lines(&[(name, value)]);
        assert!(said.contains(name) && !said.contains("Admin  "), "{said}");
    }
}

/// Polls, since the server writes what happened a moment later.
fn eventually(mut check: impl FnMut() -> bool) {
    let start = std::time::Instant::now();
    while !check() {
        assert!(
            start.elapsed() < std::time::Duration::from_secs(20),
            "it never happened"
        );
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
}

#[test]
fn admins_read_what_happened() {
    let folder = TempDir::new().unwrap();
    let data = folder.path();
    let server = Server::start(data, &[]);
    let rob = server.join(&Authenticator::new(1), server.code.as_ref().unwrap(), "rob");
    let code = admin(data, &["invite", "sam", "--role", "viewer"]).1;
    let sam = server.join(&Authenticator::new(2), code.lines().next().unwrap(), "");
    // Some traffic for the app.
    for _ in 0..3 {
        let mut stream = TcpStream::connect(&server.app).unwrap();
        write!(
            stream,
            "GET /nothing HTTP/1.1\r\nhost: localhost\r\nconnection: close\r\n\r\n"
        )
        .unwrap();
        stream.read_to_string(&mut String::new()).unwrap();
    }

    for path in ["/api/overview", "/api/logs", "/api/stats", "/api/audit"] {
        assert_eq!(server.get(path, "").status, 401, "{path}");
        assert_eq!(server.post(path, &sam, &json!({})).status, 405, "{path}");
        // Viewers see everything.
        assert_eq!(server.get(path, &sam).status, 200, "{path}");
    }
    let wrong = server.get("/api/logs?since=yesterday", &rob);
    assert_eq!(
        (wrong.status, wrong.json()["error"]["code"].as_str()),
        (400, Some("invalid"))
    );

    let mut logs = Value::Null;
    eventually(|| {
        logs = server.get("/api/logs?limit=10", &rob).json();
        logs["entries"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|one| one["status"] == 404)
            .count()
            == 3
    });
    let entries = logs["entries"].as_array().unwrap();
    let request = entries.iter().find(|one| one["status"] == 404).unwrap();
    assert_eq!(
        (request["kind"].as_str(), request["method"].as_str()),
        (Some("file"), Some("GET"))
    );
    let id = request["request"].as_str().unwrap();
    let one = server
        .get(&format!("/api/logs?request={}", id.to_lowercase()), &rob)
        .json();
    assert_eq!(one["entries"][0]["request"], id);
    assert_eq!(server.get("/api/logs?request=not-an-id", &rob).status, 400);
    assert_eq!(
        server.get("/api/logs?request=00000000000000", &rob).status,
        400
    );
    assert_eq!(
        server.get("/api/logs?request=0000000000000", &rob).status,
        404
    );
    let errors = server.get("/api/logs?errors=1", &rob).json();
    assert_eq!(errors["entries"], json!([]));
    assert_eq!(
        server.get("/api/logs?limit=1", &rob).json()["entries"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    // Sums come every few seconds.
    eventually(|| {
        let stats = server.get("/api/stats?since=1h", &rob).json();
        let pages = stats["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["kind"] == "file")
            .cloned();
        pages.is_some_and(|pages| pages["calls"] == 3 && pages["refused"] == 3)
    });
    let overview = server.get("/api/overview", &sam).json();
    assert_eq!(overview["lastHour"]["calls"], 3, "{overview}");
    assert_eq!(overview["lastHour"]["refused"], 3);
    assert_eq!(overview["admins"], 2);
    assert!(overview["dataBytes"].as_u64().unwrap() > 0);
    assert!(overview["nowMs"].as_i64() >= overview["startedMs"].as_i64());
    // The app has no users.
    assert_eq!(overview["users"], Value::Null);

    let audit = server.get("/api/audit?user=sam", &sam).json();
    let actions: Vec<&str> = audit["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|one| one["action"].as_str().unwrap())
        .collect();
    assert_eq!(actions, ["admin.invite", "admin.join"]);
    assert_eq!(audit["entries"][1]["actor"]["shown"], "admin sam");
    assert_eq!(audit["entries"][0]["subjectShown"], "admin sam");
    let all = server.get("/api/audit?since=1h&limit=2", &sam).json();
    assert_eq!(all["entries"].as_array().unwrap().len(), 2);
}

/// Signs in rob (owner), ann (admin) and sam (viewer).
fn three_admins(data: &Path, server: &Server) -> [String; 3] {
    let rob = server.join(&Authenticator::new(1), server.code.as_ref().unwrap(), "rob");
    let mut joined = Vec::new();
    for (id, name, role) in [(2, "ann", "admin"), (3, "sam", "viewer")] {
        let (is_ok, said) = admin(data, &["invite", name, "--role", role]);
        assert!(is_ok, "{said}");
        joined.push(server.join(&Authenticator::new(id), said.lines().next().unwrap(), ""));
    }
    let [ann, sam] = <[String; 2]>::try_from(joined).unwrap();
    [rob, ann, sam]
}

#[test]
fn admins_change_users_settings_and_admins() {
    let folder = TempDir::new().unwrap();
    let data = folder.path();
    let server = Server::start_app(data, &[("ENVIRONMENT_NAME", "staging")], SHOP);
    let [rob, ann, sam] = three_admins(data, &server);
    let error = |answer: Answer| (answer.status, answer.json()["error"]["code"].clone());

    // Viewers look; admins also change; owners also manage admins.
    assert_eq!(server.get("/api/users", "").status, 401);
    assert_eq!(server.get("/api/users", &sam).status, 200);
    assert_eq!(server.get("/api/settings", &sam).status, 200);
    assert_eq!(server.get("/api/admins", &ann).status, 403);
    assert_eq!(server.get("/api/admins", &rob).status, 200);
    let invite = json!({ "email": "Kim@A.example", "role": "staff" });
    assert_eq!(server.post("/api/users/invite", &sam, &invite).status, 403);
    let kim = json!({ "name": "kim" });
    assert_eq!(server.post("/api/admins/invite", &ann, &kim).status, 403);
    assert_eq!(server.post("/api/nothing", &ann, &json!({})).status, 404);
    // Not what the page sends.
    let odd = json!({ "email": "kim@a.example", "extra": 1 });
    assert_eq!(error(server.post("/api/users/invite", &ann, &odd)).0, 400);

    // Users.
    let invited = server.post("/api/users/invite", &ann, &invite);
    assert_eq!(invited.status, 200, "{}", invited.body);
    let link = invited.json()["link"].as_str().unwrap().to_string();
    let port = server.app.rsplit(':').next().unwrap();
    let start = format!("http://localhost:{port}/auth/link/");
    assert!(link.starts_with(&start), "{link}");
    let users = server.get("/api/users", &sam).json();
    assert_eq!(users["roles"], json!(["customer", "staff"]));
    let kim_user = &users["users"][0];
    assert_eq!(
        (&kim_user["email"], &kim_user["role"], &kim_user["state"]),
        (&json!("kim@a.example"), &json!("staff"), &json!("invited"))
    );
    let role = json!({ "email": "kim@a.example", "role": "customer" });
    assert_eq!(server.post("/api/users/role", &ann, &role).status, 200);
    assert_eq!(
        server.get("/api/users", &ann).json()["users"][0]["role"],
        "customer"
    );
    let wrong = json!({ "email": "kim@a.example", "role": "chef" });
    assert_eq!(
        error(server.post("/api/users/role", &ann, &wrong)),
        (400, json!("refused"))
    );
    let nobody = json!({ "email": "nobody@a.example", "role": "staff" });
    assert_eq!(server.post("/api/users/role", &ann, &nobody).status, 404);
    let again = server.post(
        "/api/users/invite",
        &ann,
        &json!({ "email": "not an address" }),
    );
    assert_eq!(again.status, 400);
    let delete = json!({ "email": "kim@a.example" });
    assert_eq!(server.post("/api/users/delete", &ann, &delete).status, 200);
    assert_eq!(server.get("/api/users", &ann).json()["users"], json!([]));
    assert_eq!(server.post("/api/users/delete", &ann, &delete).status, 404);

    // Settings and features.
    let described = server.get("/api/settings", &sam).json();
    let many = &described["settings"][0];
    assert_eq!(
        (&many["name"], &many["value"], &many["isDefault"]),
        (&json!("many"), &json!(3), &json!(true)),
        "{described}"
    );
    assert_eq!(described["features"][0]["name"], "gate");
    let set = |name: &str, value: Value| {
        let body = json!({ "name": name, "value": value });
        server.post("/api/settings/set", &ann, &body)
    };
    assert_eq!(set("many", json!(7)).status, 200);
    assert_eq!(error(set("many", json!(-1))), (400, json!("refused")));
    assert_eq!(error(set("much", json!(1))), (400, json!("refused")));
    assert_eq!(set("gate", json!("staff")).status, 200);
    assert_eq!(error(set("gate", json!("chef"))), (400, json!("refused")));
    let described = server.get("/api/settings", &sam).json();
    assert_eq!(described["settings"][0]["value"], 7, "{described}");
    let exported = server.get("/api/settings/export", &sam).json();
    let values = exported["values"].clone();
    assert_eq!(values["many"], 7, "{exported}");
    let reset = |name: &str| server.post("/api/settings/reset", &ann, &json!({ "name": name }));
    assert_eq!(reset("many").status, 200);
    assert_eq!(reset("gate").status, 200);
    assert_eq!(
        server.get("/api/settings", &sam).json()["settings"][0]["isDefault"],
        true
    );

    // Importing shows what changes first.
    let import = |values: &Value, apply: bool| {
        let body = json!({ "values": values, "apply": apply });
        server.post("/api/settings/import", &ann, &body)
    };
    let mut with_problem = values.clone();
    with_problem["much"] = json!(1);
    let review = import(&with_problem, false).json();
    assert_eq!(review["problems"][0]["name"], "much", "{review}");
    assert_eq!(review["changes"].as_array().unwrap().len(), 2, "{review}");
    assert_eq!(
        review["changes"][1],
        json!({ "name": "many", "before": null, "after": 7 })
    );
    assert_eq!(error(import(&with_problem, true)), (400, json!("refused")));
    assert_eq!(
        server.get("/api/settings/export", &sam).json()["values"],
        json!({})
    );
    let applied = import(&values, true).json();
    assert_eq!(applied["applied"], true, "{applied}");
    assert_eq!(
        server.get("/api/settings/export", &sam).json()["values"],
        values
    );
    assert_eq!(import(&values, false).json()["changes"], json!([]));

    // Admins.
    let admins = server.get("/api/admins", &rob).json();
    let names: Vec<(&str, &str, bool)> = admins["admins"]
        .as_array()
        .unwrap()
        .iter()
        .map(|one| {
            let text = |key: &str| one[key].as_str().unwrap();
            (text("name"), text("role"), one["isYou"] == true)
        })
        .collect();
    assert_eq!(
        names,
        [
            ("ann", "admin", false),
            ("rob", "owner", true),
            ("sam", "viewer", false)
        ]
    );
    let made = server.post(
        "/api/admins/invite",
        &rob,
        &json!({ "name": "kim", "role": "viewer" }),
    );
    assert_eq!(made.status, 200, "{}", made.body);
    let code = made.json()["code"].as_str().unwrap().to_string();
    let kim = server.join(&Authenticator::new(4), &code, "");
    assert_eq!(server.state(&kim)["admin"]["role"], "viewer");
    let bad = json!({ "name": "kim", "role": "king" });
    assert_eq!(
        error(server.post("/api/admins/role", &rob, &bad)),
        (400, json!("refused"))
    );
    let named = |name: &str, role: &str| json!({ "name": name, "role": role });
    assert_eq!(
        server
            .post("/api/admins/role", &rob, &named("kim", "admin"))
            .status,
        200
    );
    assert_eq!(server.state(&kim)["admin"]["role"], "admin");
    let last = server.post("/api/admins/role", &rob, &named("rob", "admin"));
    assert_eq!(error(last), (400, json!("refused")));
    assert_eq!(
        server
            .post("/api/admins/sign-out", &rob, &json!({ "name": "kim" }))
            .status,
        200
    );
    assert_eq!(server.state(&kim)["admin"], Value::Null);
    assert_eq!(
        server
            .post("/api/admins/remove", &rob, &json!({ "name": "kim" }))
            .status,
        200
    );
    assert_eq!(
        server
            .post("/api/admins/remove", &rob, &json!({ "name": "kim" }))
            .status,
        404
    );

    let all = audit_of(data);
    for expected in [
        "admin ann  users.invite  email ",
        "admin ann  users.role  email ",
        "admin ann  users.delete  email ",
        "admin ann  settings.set  many  (7)\n",
        "admin ann  settings.set  many  (-1)  FAILED\n",
        "admin ann  settings.reset  many\n",
        "admin ann  settings.import  2 values  (gate, many)\n",
        "admin rob  admin.invite  admin kim  (viewer)\n",
        "admin rob  admin.role  admin rob  (admin)  FAILED\n",
        "admin rob  admin.remove  admin kim\n",
    ] {
        assert!(all.contains(expected), "{expected:?} in {all}");
    }
}

#[test]
fn production_asks_before_changing() {
    let folder = TempDir::new().unwrap();
    let data = folder.path();
    // Without a name, an environment is production.
    let server = Server::start_app(data, &[], SHOP);
    let rob = server.join(&Authenticator::new(1), server.code.as_ref().unwrap(), "rob");
    assert_eq!(server.state(&rob)["production"], true);
    let set = |body: Value| server.post("/api/settings/set", &rob, &body);
    let unconfirmed = set(json!({ "name": "many", "value": 7 }));
    assert_eq!(
        (
            unconfirmed.status,
            unconfirmed.json()["error"]["code"].as_str()
        ),
        (428, Some("confirm"))
    );
    assert_eq!(
        set(json!({ "name": "many", "value": 7, "confirm": false })).status,
        428
    );
    assert_eq!(
        server.get("/api/settings/export", &rob).json()["values"],
        json!({})
    );
    assert_eq!(
        set(json!({ "name": "many", "value": 7, "confirm": true })).status,
        200
    );
    assert_eq!(
        server.get("/api/settings/export", &rob).json()["values"],
        json!({ "many": 7 })
    );
    // Looking needs no confirmation, and neither does comparing before an import.
    assert_eq!(server.get("/api/users", &rob).status, 200);
    let values = json!({ "values": { "many": 8 } });
    let compared = server.post("/api/settings/import", &rob, &values);
    assert_eq!(
        compared.json()["changes"][0]["after"],
        8,
        "{}",
        compared.body
    );
    let applied = json!({ "values": { "many": 8 }, "apply": true });
    assert_eq!(
        server.post("/api/settings/import", &rob, &applied).status,
        428
    );
    assert!(!audit_of(data).contains("FAILED"));
}

#[test]
fn admins_call_endpoints_as_users() {
    let endpoint = |name: &str, more: &str| {
        format!(
            "['{name}.js', {{ name: '{name}', path: '/api/{name}', {more}, output: {{ type: 'string' }},
              handler: ({{ user, input }}) => JSON.stringify([user && user.email, input]) }}],"
        )
    };
    let endpoints = [
        endpoint("look", "access: 'public', method: 'GET', description: 'Looks'"),
        endpoint(
            "order",
            "access: ['staff'], input: { type: 'object', properties: { count: { type: 'integer', minimum: 1, maximum: 9 } }, required: ['count'], additionalProperties: false }, errors: { gone: { status: 410, message: 'It is gone' } }",
        ),
        "['gone.js', { name: 'gone', path: '/api/gone', access: 'public', errors: { gone: { status: 410, message: 'It is gone' } }, handler: ({ error }) => { throw error('gone'); } }],".into(),
    ];
    let app = format!(
        "export default {{ config: {{ name: 'shop', version: '2', roles: ['customer', 'staff'], signIn: {{ signUp: 'invited', password: true }} }}, endpoints: [{}] }};",
        endpoints.concat()
    );
    let folder = TempDir::new().unwrap();
    let data = folder.path();
    let server = Server::start_app(data, &[], &app);
    let [rob, ann, sam] = three_admins(data, &server);
    let users = app_data::Folder::new(data).users().unwrap();
    for (id, email, role) in [
        ("u1", "kim@a.example", "staff"),
        ("u2", "lee@a.example", "customer"),
    ] {
        let user = app_data::User {
            id: id.into(),
            email: email.into(),
            role: role.into(),
        };
        users.put(&user, 0).unwrap();
    }

    // Everyone sees what there is.
    let list = server.get("/api/endpoints", &sam);
    assert_eq!(list.status, 200, "{}", list.body);
    let list = list.json();
    let order = &list["endpoints"][1];
    assert_eq!(
        (
            &order["name"],
            &order["access"],
            &order["changes"],
            &order["input"]["required"]
        ),
        (
            &json!("order"),
            &json!(["staff"]),
            &json!(true),
            &json!(["count"])
        ),
        "{order}"
    );
    assert_eq!(list["endpoints"][0]["changes"], false);
    assert_eq!(list["endpoints"][0]["description"], "Looks");

    // Viewers do not call.
    let call = |cookie: &str, body: Value| server.post("/api/endpoints/call", cookie, &body);
    assert_eq!(call(&sam, json!({ "name": "look" })).status, 403);
    // Without ENVIRONMENT_NAME, this is production: changes are confirmed first.
    let unconfirmed = call(
        &ann,
        json!({ "name": "order", "input": { "count": 2 }, "as": "kim@a.example" }),
    );
    assert_eq!(unconfirmed.status, 428, "{}", unconfirmed.body);
    let looked = call(&ann, json!({ "name": "look" }));
    assert_eq!(looked.status, 200, "{}", looked.body);
    let looked = looked.json();
    assert_eq!(
        (&looked["status"], &looked["body"]),
        (&json!(200), &json!("[null,null]"))
    );
    assert!(looked["tookMs"].as_f64().unwrap() > 0.0);

    // As the user, with their role.
    let as_kim = json!({ "name": "order", "input": { "count": 2 }, "as": " Kim@A.example", "confirm": true });
    let ordered = call(&ann, as_kim).json();
    assert_eq!(ordered["status"], 200, "{ordered}");
    assert_eq!(ordered["body"], r#"["kim@a.example",{"count":2}]"#);
    let request = ordered["requestId"].as_str().unwrap().to_string();
    let as_lee =
        json!({ "name": "order", "input": { "count": 2 }, "as": "lee@a.example", "confirm": true });
    let refused = call(&rob, as_lee).json();
    assert_eq!(
        (&refused["status"], &refused["body"]["error"]["code"]),
        (&json!(403), &json!("not_allowed"))
    );
    let visitor = call(
        &rob,
        json!({ "name": "order", "input": { "count": 2 }, "confirm": true }),
    )
    .json();
    assert_eq!(visitor["status"], 401);
    // The endpoint's checks.
    let wrong =
        json!({ "name": "order", "input": { "count": 0 }, "as": "kim@a.example", "confirm": true });
    let wrong = call(&ann, wrong).json();
    assert_eq!(
        (&wrong["status"], &wrong["body"]["error"]["code"]),
        (&json!(400), &json!("invalid_input"))
    );
    let gone = call(&ann, json!({ "name": "gone", "confirm": true })).json();
    assert_eq!(
        (&gone["status"], &gone["body"]["error"]["message"]),
        (&json!(410), &json!("It is gone"))
    );
    // Not for the dashboard to answer.
    assert_eq!(call(&ann, json!({ "name": "nothing" })).status, 404);
    let nobody = json!({ "name": "look", "as": "nobody@a.example" });
    assert_eq!(call(&ann, nobody).status, 404);
    users.set_disabled("kim@a.example", true).unwrap();
    let disabled = json!({ "name": "look", "as": "kim@a.example" });
    assert_eq!(call(&ann, disabled).status, 400);

    // In the logs with the way admin, and the user.
    let mut logs = Value::Null;
    eventually(|| {
        logs = server
            .get(&format!("/api/logs?request={request}"), &sam)
            .json();
        logs["entries"]
            .as_array()
            .is_some_and(|all| !all.is_empty())
    });
    let entry = &logs["entries"][0];
    assert_eq!(
        (&entry["way"], &entry["user"], &entry["name"]),
        (&json!("admin"), &json!("u1"), &json!("order")),
        "{entry}"
    );
    let all = audit_of(data);
    for expected in [
        "admin ann  endpoint.call  order  (as user u1)\n".to_string(),
        "admin ann  endpoint.call  look  (as a visitor)\n".into(),
        "admin rob  endpoint.call  order  (as user u2)  FAILED".into(),
    ] {
        assert!(all.contains(&expected), "{expected:?} in {all}");
    }
}

#[test]
fn admins_browse_and_edit_data() {
    let migration = "CREATE TABLE notes (id INTEGER PRIMARY KEY, text TEXT NOT NULL, pic BLOB) STRICT;
        CREATE TABLE tags (note INTEGER NOT NULL, tag TEXT NOT NULL, PRIMARY KEY (note, tag)) STRICT, WITHOUT ROWID;
        CREATE TABLE loose (a TEXT);
        CREATE VIEW long_notes AS SELECT * FROM notes WHERE length(text) > 3;
        INSERT INTO notes (text, pic) VALUES ('one', x'00ff'), ('two', NULL);
        INSERT INTO loose (a) WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 150) SELECT 'row ' || i FROM n;";
    let files = Files::from([
        (SERVER.to_string(), APP.into()),
        (
            "migrations/20261218000000_start.sql".to_string(),
            migration.into(),
        ),
    ]);
    let folder = TempDir::new().unwrap();
    let data = folder.path();
    // Without ENVIRONMENT_NAME, this is production.
    let server = Server::start_files(data, &[], files);
    let [rob, ann, sam] = three_admins(data, &server);
    let error = |answer: Answer| (answer.status, answer.json()["error"]["code"].clone());

    let shown = server.get("/api/data", &sam);
    assert_eq!(shown.status, 200, "{}", shown.body);
    let shown = shown.json();
    let tables: Vec<(&str, bool)> = shown["tables"]
        .as_array()
        .unwrap()
        .iter()
        .map(|one| (one["name"].as_str().unwrap(), one["editable"] == true))
        .collect();
    assert_eq!(
        tables,
        [
            ("long_notes", false),
            ("loose", true),
            ("notes", true),
            ("tags", true)
        ]
    );
    assert_eq!(shown["tables"][2]["columns"][0]["key"], 1);
    assert_eq!(shown["migrations"][0]["name"], "20261218000000_start.sql");
    assert!(
        shown["restore"]
            .as_str()
            .unwrap()
            .ends_with(" snapshot restore")
    );

    // Rows in pages, by key.
    let page = |path: &str| server.get(path, &sam).json();
    let first = page("/api/data/rows?table=loose");
    assert_eq!(
        (&first["key"], &first["columns"]),
        (&json!(["rowid"]), &json!(["rowid", "a"]))
    );
    assert_eq!(
        (first["rows"].as_array().unwrap().len(), &first["more"]),
        (100, &json!(true))
    );
    assert_eq!(first["rows"][0], json!({ "rowid": 1, "a": "row 1" }));
    let second = page("/api/data/rows?table=loose&page=1");
    assert_eq!(
        (second["rows"].as_array().unwrap().len(), &second["more"]),
        (50, &json!(false))
    );
    let notes = page("/api/data/rows?table=notes");
    assert_eq!(
        notes["rows"][0],
        json!({ "id": 1, "text": "one", "pic": { "base64": "AP8=" } })
    );
    assert_eq!(notes["bytes"], json!(["pic"]));
    assert_eq!(server.get("/api/data/rows?table=nothing", &sam).status, 404);
    assert_eq!(
        server.get("/api/data/rows?table=notes&page=x", &sam).status,
        400
    );

    // Queries read, unless an owner lets them write.
    let query = |cookie: &str, body: Value| server.post("/api/data/query", cookie, &body);
    let counted = query(&sam, json!({ "sql": "SELECT count(*) AS n FROM loose" }));
    assert_eq!(counted.status, 200, "{}", counted.body);
    assert_eq!(counted.json()["rows"], json!([{ "n": 150 }]));
    let many = "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 1500) SELECT i FROM n";
    let many = query(&sam, json!({ "sql": many })).json();
    assert_eq!(
        (many["rows"].as_array().unwrap().len(), &many["cut"]),
        (1000, &json!(true))
    );
    assert_eq!(
        error(query(&sam, json!({ "sql": "DELETE FROM loose" }))),
        (400, json!("refused"))
    );
    let sneaky = "WITH gone AS (SELECT 1) DELETE FROM loose";
    assert_eq!(
        error(query(&sam, json!({ "sql": sneaky }))),
        (400, json!("refused"))
    );
    let ours = query(&sam, json!({ "sql": "SELECT * FROM _migrations" }));
    assert_eq!(error(ours), (400, json!("refused")));
    let write = json!({ "sql": "UPDATE loose SET a = 'x' WHERE rowid = 1", "write": true, "confirm": true });
    assert_eq!(query(&ann, write.clone()).status, 403);
    let mut unconfirmed = write.clone();
    unconfirmed["confirm"] = json!(false);
    assert_eq!(error(query(&rob, unconfirmed)), (428, json!("confirm")));
    let written = query(&rob, write).json();
    assert_eq!(written["changes"], 1, "{written}");
    let dropped = json!({ "sql": "DROP TABLE loose", "write": true, "confirm": true });
    assert_eq!(error(query(&rob, dropped)), (400, json!("refused")));

    // Edits name the row by its key, and check what was shown.
    let edit = |cookie: &str, action: &str, body: Value| {
        let mut body = body;
        body["confirm"] = json!(true);
        server.post(&format!("/api/data/{action}"), cookie, &body)
    };
    let three = json!({ "table": "notes", "after": { "text": "three" } });
    assert_eq!(edit(&sam, "insert", three.clone()).status, 403);
    let unconfirmed = server.post("/api/data/insert", &ann, &three);
    assert_eq!(error(unconfirmed), (428, json!("confirm")));
    assert_eq!(edit(&ann, "insert", three).json()["changes"], 1);
    let one = json!({ "id": 1, "text": "one", "pic": { "base64": "AP8=" } });
    let change =
        json!({ "table": "notes", "key": { "id": 1 }, "before": one, "after": { "text": "uno" } });
    let changed = edit(&ann, "update", change.clone());
    assert_eq!(changed.status, 200, "{}", changed.body);
    assert_eq!(error(edit(&ann, "update", change)), (409, json!("changed")));
    let rekey = json!({ "table": "notes", "key": { "id": 1 }, "before": {}, "after": { "id": 9 } });
    assert_eq!(error(edit(&ann, "update", rekey)), (400, json!("refused")));
    let unknown = json!({ "table": "notes", "after": { "colour": "red" } });
    assert_eq!(
        error(edit(&ann, "insert", unknown)),
        (400, json!("invalid"))
    );
    let view = json!({ "table": "long_notes", "after": { "text": "four" } });
    assert_eq!(error(edit(&ann, "insert", view)), (400, json!("refused")));
    let two =
        json!({ "table": "notes", "key": { "id": 2 }, "before": { "text": "two", "pic": null } });
    assert_eq!(edit(&ann, "delete", two).status, 200);
    let notes = page("/api/data/rows?table=notes");
    let texts: Vec<&str> = (notes["rows"].as_array().unwrap().iter())
        .map(|row| row["text"].as_str().unwrap())
        .collect();
    assert_eq!(texts, ["uno", "three"]);

    // Snapshots are taken here, and restored with the command.
    assert_eq!(
        server.post("/api/data/snapshot", &sam, &json!({})).status,
        403
    );
    let taken = server.post("/api/data/snapshot", &ann, &json!({}));
    assert_eq!(taken.status, 200, "{}", taken.body);
    let name = taken.json()["name"].as_str().unwrap().to_string();
    assert_eq!(
        server.get("/api/data", &sam).json()["snapshots"][0]["name"],
        name
    );

    let all = audit_of(data);
    for expected in [
        "admin ann  data.insert  table notes  (columns text)\n".to_string(),
        "admin ann  data.update  table notes  (id=1; columns text)\n".into(),
        "admin ann  data.update  table notes  (id=1; columns text)  FAILED\n".into(),
        "admin ann  data.delete  table notes  (id=2)\n".into(),
        "admin rob  data.sql  (UPDATE loose SET a = 'x' WHERE rowid = 1)\n".into(),
        "admin rob  data.sql  (DROP TABLE loose)  FAILED\n".into(),
        format!("admin ann  snapshot.create  {name}\n"),
    ] {
        assert!(all.contains(&expected), "{expected:?} in {all}");
    }
    assert!(!all.contains("uno"), "values stay out: {all}");
}

#[test]
fn admins_turn_agents_off_and_disconnect_them() {
    let folder = TempDir::new().unwrap();
    let data = folder.path();
    let app = "export default { config: { name: 'shop', version: '2', roles: ['customer', 'staff'],
        signIn: { signUp: 'invited', password: true },
        scopes: { 'orders:read': { access: 'read', description: 'See your orders' } } },
        endpoints: [['orders.js', { name: 'orders.list', path: '/api/orders', method: 'GET',
          access: 'user', scope: 'orders:read', mcp: { expose: true, readOnly: true },
          description: 'Lists your orders', output: { type: 'string' }, handler: () => 'none' }]] };";
    let server = Server::start_app(data, &[("ENVIRONMENT_NAME", "staging")], app);
    let [_rob, ann, sam] = three_admins(data, &server);

    // A user with an agent, as the consent screen leaves them.
    let users = app_data::Folder::new(data).users().unwrap();
    let user = app_data::User {
        id: "u1".into(),
        email: "kim@a.example".into(),
        role: "customer".into(),
    };
    // In seconds, as the server keeps grants.
    let now = app_data::now() / 1000;
    users.put(&user, now).unwrap();
    let scopes = ["orders:read".to_string()];
    let grant = app_data::NewGrant {
        id: "g1",
        client: "https://agent.example/client.json",
        name: "Helper",
        scopes: &scopes,
        ends: now + 30 * 24 * 60 * 60,
    };
    let code = app_data::NewCode {
        hash: [7; 32],
        challenge: "challenge".into(),
        redirect: "https://agent.example/back".into(),
        ends: now + 60,
    };
    users.connect("u1", &grant, &code, now).unwrap().unwrap();

    let agents = server.get("/api/agents", &sam);
    assert_eq!(agents.status, 200, "{}", agents.body);
    let agents = agents.json();
    assert_eq!(agents["app"], true);
    assert_eq!(
        agents["roles"],
        json!([
            { "name": "customer", "on": true, "known": true },
            { "name": "staff", "on": true, "known": true },
        ])
    );
    assert_eq!(
        agents["tools"],
        json!([{ "name": "orders.list", "on": true, "known": true,
                 "scope": "orders:read", "readOnly": true }])
    );
    let listed = &agents["grants"][0];
    assert_eq!(
        (
            &listed["email"],
            &listed["name"],
            &listed["from"],
            &listed["calls"]
        ),
        (
            &json!("kim@a.example"),
            &json!("Helper"),
            &json!("agent.example"),
            &json!(0)
        )
    );

    // Viewers only look.
    let off = json!({ "kind": "tool", "name": "orders.list", "on": false });
    assert_eq!(server.post("/api/agents/switch", &sam, &off).status, 403);
    let answer = server.post("/api/agents/switch", &ann, &off);
    assert_eq!(answer.status, 200, "{}", answer.body);
    assert_eq!(answer.json()["done"], "The tool orders.list is off");
    let again = server.post("/api/agents/switch", &ann, &off).json();
    assert_eq!(again["done"], "The tool orders.list was off already");
    let role = json!({ "kind": "role", "name": "staff", "on": false });
    assert_eq!(server.post("/api/agents/switch", &ann, &role).status, 200);
    let app_off = json!({ "kind": "app", "on": false });
    assert_eq!(
        server.post("/api/agents/switch", &ann, &app_off).status,
        200
    );
    let nothing = json!({ "kind": "role", "name": "nobody", "on": false });
    assert_eq!(
        server.post("/api/agents/switch", &ann, &nothing).status,
        400
    );
    let agents = server.get("/api/agents", &sam).json();
    assert_eq!(
        (
            &agents["app"],
            &agents["roles"][1]["on"],
            &agents["tools"][0]["on"]
        ),
        (&json!(false), &json!(false), &json!(false))
    );
    // In admin.db, so that a restore cannot turn agents on again.
    let off = app_data::Folder::new(data)
        .admins()
        .unwrap()
        .agents_off()
        .unwrap();
    assert!(off.app && off.roles.contains("staff") && off.tools.contains("orders.list"));

    let gone = json!({ "grant": "g1" });
    assert_eq!(
        server.post("/api/agents/disconnect", &sam, &gone).status,
        403
    );
    let answer = server.post("/api/agents/disconnect", &ann, &gone);
    assert_eq!(answer.status, 200, "{}", answer.body);
    assert_eq!(
        answer.json()["done"],
        "Disconnected Helper from agent.example of kim@a.example"
    );
    assert_eq!(
        server.post("/api/agents/disconnect", &ann, &gone).status,
        404
    );
    assert_eq!(server.get("/api/agents", &sam).json()["grants"], json!([]));

    let all = audit_of(data);
    for expected in [
        "  agents.switch  tool orders.list  (off)\n",
        "  agents.switch  role staff  (off)\n",
        "  agents.switch  app  (off)\n",
        "  agents.disconnect  kim@a.example  (agent.example)\n",
    ] {
        assert!(all.contains(expected), "{expected} in\n{all}");
    }
}

/// What every file of the data folder holds, but `admin.db`, where tokens note
/// their use, and SQLite's shared memory, which reading changes.
fn contents(data: &Path) -> Vec<(String, Vec<u8>)> {
    let mut all = Vec::new();
    let mut folders = vec![data.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(&folder).unwrap() {
            let path = entry.unwrap().path();
            let name = path.strip_prefix(data).unwrap().display().to_string();
            if path.is_dir() {
                folders.push(path);
            } else if !name.starts_with("admin.db") && !name.ends_with("-shm") {
                all.push((name, sha256(&std::fs::read(&path).unwrap())));
            }
        }
    }
    all.sort();
    all
}

#[tokio::test(flavor = "multi_thread")]
async fn the_operator_s_agent_reads_and_changes_nothing() {
    use rmcp::ServiceExt;
    use rmcp::model::CallToolRequestParams;
    use rmcp::transport::StreamableHttpClientTransport;
    use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;

    let folder = TempDir::new().unwrap();
    let data = folder.path();
    let server = Server::start_app(data, &[("ENVIRONMENT_NAME", "staging")], SHOP);
    let [rob, ann, _sam] = three_admins(data, &server);
    let invite = json!({ "email": "kim@a.example", "role": "customer" });
    assert_eq!(server.post("/api/users/invite", &ann, &invite).status, 200);

    // Owners make tokens.
    assert_eq!(server.get("/api/tokens", &ann).status, 403);
    let laptop = json!({ "name": "laptop", "days": 30 });
    assert_eq!(server.post("/api/tokens/make", &ann, &laptop).status, 403);
    let odd = json!({ "name": "laptop", "days": 2 });
    assert_eq!(server.post("/api/tokens/make", &rob, &odd).status, 400);
    let made = server.post("/api/tokens/make", &rob, &laptop);
    assert_eq!(made.status, 200, "{}", made.body);
    let made = made.json();
    let token = made["token"].as_str().unwrap().to_string();
    let listed = server.get("/api/tokens", &rob).json();
    assert_eq!(
        (&listed["tokens"][0]["name"], &listed["tokens"][0]["admin"]),
        (&json!("laptop"), &json!("rob"))
    );
    assert!(!listed.to_string().contains(&token), "shown once only");

    // Only with the token, from no web page, at the dashboard's own names.
    let send = |headers: &str, body: &str| {
        let headers = format!(
            "content-type: application/json\r\naccept: application/json, text/event-stream\r\n{headers}"
        );
        server.send("POST /mcp", &headers, body)
    };
    let host = format!("host: {}\r\n", server.host());
    let hello = r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#;
    let refused = send(&host, hello);
    assert_eq!(refused.status, 401, "{}", refused.body);
    assert_eq!(
        refused.header("www-authenticate"),
        Some("Bearer realm=\"admin\"")
    );
    let wrong = format!("{host}authorization: Bearer {token}x\r\n");
    assert_eq!(send(&wrong, hello).status, 401);
    let bearer = format!("authorization: Bearer {token}\r\n");
    let page = format!("{host}{bearer}origin: https://evil.example\r\n");
    assert_eq!(send(&page, hello).status, 403);
    let elsewhere = format!("host: evil.example:{}\r\n{bearer}", server.port);
    assert_eq!(send(&elsewhere, hello).status, 421);
    let get = format!("host: {}\r\n{bearer}", server.host());
    assert_eq!(server.send("GET /mcp", &get, "").status, 405);
    // The app's own MCP does not know it.
    let app = server.app.split_once(':').unwrap().1;
    let mut stream = TcpStream::connect(("127.0.0.1", app.parse::<u16>().unwrap())).unwrap();
    write!(
        stream,
        "POST /mcp HTTP/1.1\r\nhost: localhost\r\nconnection: close\r\n{bearer}content-length: {}\r\n\r\n{hello}",
        hello.len()
    )
    .unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).unwrap();
    assert!(!answer.starts_with("HTTP/1.1 200"), "{answer}");

    let address = format!("http://{}/mcp", server.host());
    let config = StreamableHttpClientTransportConfig::with_uri(address).auth_header(token.clone());
    let agent = ().serve(StreamableHttpClientTransport::from_config(config)).await.unwrap();
    let tools = agent.list_all_tools().await.unwrap();
    let names: Vec<&str> = tools.iter().map(|tool| tool.name.as_ref()).collect();
    assert_eq!(
        names,
        [
            "overview",
            "logs",
            "metrics",
            "audit",
            "endpoints",
            "tables",
            "settings",
            "users"
        ]
    );
    for tool in &tools {
        let hints = tool.annotations.as_ref().unwrap();
        assert_eq!(
            (hints.read_only_hint, hints.destructive_hint),
            (Some(true), Some(false)),
            "{}",
            tool.name
        );
    }

    // No tool changes anything, whatever it is asked.
    let before = contents(data);
    let call = async |name: &str, arguments: Value| {
        let mut params = CallToolRequestParams::new(name.to_string());
        if let Value::Object(arguments) = arguments {
            params = params.with_arguments(arguments);
        }
        agent.call_tool(params).await
    };
    let text =
        |result: &rmcp::model::CallToolResult| result.content[0].as_text().unwrap().text.clone();
    for (name, arguments) in [
        ("overview", json!({})),
        ("logs", json!({ "since": "1h", "errors": true, "limit": 5 })),
        ("metrics", json!({ "since": "1d" })),
        ("audit", json!({ "since": "1h", "user": "kim@a.example" })),
        ("endpoints", json!({})),
        ("tables", json!({})),
        ("settings", json!({})),
        ("users", json!({})),
    ] {
        let result = call(name, arguments).await.unwrap();
        assert_ne!(result.is_error, Some(true), "{name}: {result:?}");
        assert!(result.structured_content.is_some(), "{name}");
    }
    let users = call("users", json!({})).await.unwrap();
    assert!(text(&users).contains("kim@a.example"), "{users:?}");
    let settings = call("settings", json!({})).await.unwrap();
    assert!(text(&settings).contains("How many"), "{settings:?}");
    let wrong = call("logs", json!({ "since": "soon" })).await.unwrap();
    assert!(text(&wrong).contains("Give a time"), "{wrong:?}");
    assert!(
        call("logs", json!({ "sql": "DELETE FROM users" }))
            .await
            .is_err()
    );
    assert!(call("logs", json!({ "limit": "all" })).await.is_err());
    assert!(
        call("query", json!({})).await.is_err(),
        "there is no such tool"
    );
    assert_eq!(contents(data), before);
    let admins = app_data::Folder::new(data).admins().unwrap();
    assert_eq!(admins.list().unwrap().len(), 3);
    let used = server.get("/api/tokens", &rob).json();
    assert!(used["tokens"][0]["usedMs"].is_number(), "{used}");

    // Ended, it reads no more.
    let id = json!({ "id": made["id"] });
    assert_eq!(server.post("/api/tokens/end", &ann, &id).status, 403);
    let ended = server.post("/api/tokens/end", &rob, &id);
    assert_eq!(ended.json()["done"], "Ended the token laptop");
    assert!(call("overview", json!({})).await.is_err());
    assert_eq!(server.post("/api/tokens/end", &rob, &id).status, 404);

    let all = audit_of(data);
    for expected in [
        "  admin rob  admin.token  token laptop  (30 days)\n",
        "  admin rob  admin.token-end  token laptop\n",
    ] {
        assert!(all.contains(expected), "{expected} in\n{all}");
    }
}

#[test]
fn admins_change_the_theme() {
    let folder = TempDir::new().unwrap();
    let data = folder.path();
    // Without a name, it is production.
    let server = Server::start_app(data, &[], SHOP);
    let [_, ann, sam] = three_admins(data, &server);
    let error = |answer: Answer| (answer.status, answer.json()["error"]["code"].clone());

    let found = server.get("/api/theme", &sam).json();
    assert_eq!(found["theme"], json!({ "light": {}, "dark": {} }));
    assert_eq!(found["defaults"]["follows"]["rowOdd"], "card", "{found}");
    assert_eq!(found["defaults"]["dark"]["onAccent"], "#16161a", "{found}");
    assert_eq!(server.get("/api/theme", "").status, 401);
    assert_eq!(server.get("/api/state", &sam).json()["logo"], false);
    assert_eq!(server.get("/_app/logo", "").status, 404);

    // Larger than other changes may be.
    let png = [&b"\x89PNG\r\n\x1a\n"[..], &[0; 100 * 1024]].concat();
    let logo = |bytes: &[u8]| {
        use base64::Engine as _;
        base64::engine::general_purpose::STANDARD.encode(bytes)
    };
    let theme = json!({
        "light": { "accent": "#aa0000", "cardText": "#112233" },
        "sizes": { "text": 125 },
        "logo": logo(&png),
    });
    let set = json!({ "theme": theme, "confirm": true });
    assert_eq!(server.post("/api/theme/set", &sam, &set).status, 403);
    let unsure = json!({ "theme": theme });
    assert_eq!(
        error(server.post("/api/theme/set", &ann, &unsure)),
        (428, json!("confirm"))
    );
    for wrong in [
        json!({ "light": { "accent": "red" } }),
        json!({ "logo": logo(b"<svg xmlns='http://www.w3.org/2000/svg'/>") }),
        json!({ "logo": logo(&[&png[..], &[0; 101 * 1024]].concat()) }),
    ] {
        let set = json!({ "theme": wrong, "confirm": true });
        let answer = server.post("/api/theme/set", &ann, &set);
        assert_eq!(error(answer), (400, json!("refused")));
    }
    let huge = json!({ "theme": { "logo": "A".repeat(400 * 1024) }, "confirm": true });
    assert_eq!(server.post("/api/theme/set", &ann, &huge).status, 413);

    let saved = server.post("/api/theme/set", &ann, &set);
    assert_eq!(saved.status, 200, "{}", saved.body);
    assert_eq!(
        server.get("/api/theme", &sam).json()["theme"]["light"],
        theme["light"]
    );
    assert_eq!(server.get("/api/state", &sam).json()["logo"], true);
    // The dashboard's own listener has it at once, also before signing in.
    let css = server.get("/_app/theme.css", "");
    assert!(
        css.body.contains("light-dark(#aa0000, #8fa8ff)"),
        "{}",
        css.body
    );
    assert_eq!(css.header("cache-control"), Some("no-cache"));
    assert_eq!(server.get("/_app/theme.js", "").status, 200);

    let reset = json!({ "confirm": true });
    assert_eq!(server.post("/api/theme/reset", &sam, &reset).status, 403);
    assert_eq!(server.post("/api/theme/reset", &ann, &reset).status, 200);
    assert_eq!(server.get("/api/state", &sam).json()["logo"], false);
    let audit = server.get("/api/audit", &sam).body;
    assert!(
        audit.contains("theme.set") && audit.contains("theme.reset"),
        "{audit}"
    );
}

#[test]
fn the_overview_shows_times_and_what_needs_attention() {
    let folder = TempDir::new().unwrap();
    let data = folder.path();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    // Thirty days of five names, one of which fails often.
    {
        let folder = app_data::Folder::new(data);
        let mut telemetry = folder.telemetry().unwrap();
        let mut all = std::collections::BTreeMap::new();
        for ago in 0..30 * 24 * 60 {
            for (name, errors) in [("a", 0), ("b", 1), ("c", 0), ("d", 0), ("e", 0)] {
                let mut took = app_data::telemetry::Times::default();
                took.add(if name == "c" { 80_000 } else { 2_000 });
                let summary = app_data::telemetry::Summary {
                    calls: 2,
                    errors,
                    took,
                    ..Default::default()
                };
                let kind = app_data::telemetry::Kind::Endpoint;
                all.insert((now / 60_000 - ago, kind, name.to_string()), summary);
            }
        }
        telemetry.add_summaries(&all).unwrap();
    }
    let server = Server::start(data, &[]);
    let code = server.code.clone().unwrap();
    let cookie = server.join(&Authenticator::new(1), &code, "rob");

    for (since, steps) in [("1h", 60), ("24h", 96), ("7d", 84), ("30d", 120)] {
        let started = std::time::Instant::now();
        let found = server.get(&format!("/api/overview?since={since}"), &cookie);
        let took = started.elapsed();
        let found = found.json();
        let series = found["charts"]["series"].as_array().unwrap();
        assert_eq!(series.len(), steps, "{since}");
        println!("{since}: {took:?}");
    }
    let found = server.get("/api/overview?since=24h", &cookie).json();
    let top = &found["charts"]["top"];
    assert_eq!(top["errors"].as_array().unwrap().len(), 1, "{top}");
    assert_eq!(top["errors"][0]["name"], "b");
    assert_eq!(top["slow"][0]["name"], "c");
    assert!(top["slow"][0]["value"].as_f64().unwrap() > 70.0, "{top}");
    let attention = &found["attention"];
    assert_eq!(attention[0]["kind"], "errors", "{attention}");
    assert_eq!(attention.as_array().unwrap().len(), 1, "{attention}");
    assert_eq!(server.get("/api/overview?since=2h", &cookie).status, 400);
    // One endpoint's own.
    let of_b = server
        .get("/api/series?endpoint=b&since=24h", &cookie)
        .json();
    let series = of_b["series"].as_array().unwrap();
    assert_eq!(series.len(), 96);
    let sum = |field: &str| -> i64 { series.iter().map(|one| one[field].as_i64().unwrap()).sum() };
    assert!(
        sum("errors") * 2 == sum("calls") && sum("calls") > 0,
        "{}",
        sum("calls")
    );
    assert_eq!(server.get("/api/series?since=24h", &cookie).status, 400);
    assert_eq!(
        server.get("/api/series?endpoint=b&since=24h", "").status,
        401
    );
}

#[test]
fn admins_write_alert_rules() {
    let folder = TempDir::new().unwrap();
    let data = folder.path();
    // Without a name, it is production.
    let server = Server::start_app(data, &[], SHOP);
    let [_, ann, sam] = three_admins(data, &server);
    let error = |answer: Answer| (answer.status, answer.json()["error"]["code"].clone());

    let found = server.get("/api/alerts", &sam).json();
    assert_eq!(found["rules"], json!([]));
    assert!(!data.join("alerts.db").exists(), "reading makes no file");
    assert_eq!(server.get("/api/alerts", "").status, 401);

    let mut rule = json!({
        "name": "Errors", "metric": "error_share", "minutes": 5, "below": false,
        "number": 5, "confirm": true,
    });
    assert_eq!(server.post("/api/alerts/add", &sam, &rule).status, 403);
    let mut unsure = rule.clone();
    unsure["confirm"] = false.into();
    assert_eq!(
        error(server.post("/api/alerts/add", &ann, &unsure)),
        (428, json!("confirm"))
    );
    for (field, wrong) in [
        ("number", json!(101)),
        ("minutes", json!(7)),
        ("name", json!(" ")),
        ("endpoint", json!("nothing")),
    ] {
        let mut wrong_rule = rule.clone();
        wrong_rule[field] = wrong;
        let answer = server.post("/api/alerts/add", &ann, &wrong_rule);
        assert_eq!(error(answer), (400, json!("refused")), "{field}");
    }
    let added = server.post("/api/alerts/add", &ann, &rule);
    assert_eq!(added.status, 200, "{}", added.body);
    let found = server.get("/api/alerts", &sam).json();
    let id = found["rules"][0]["id"].as_str().unwrap().to_string();
    assert_eq!(found["rules"][0]["firing"], Value::Null);

    // As the server's thread does when the rule matches.
    {
        let alerts = app_data::Folder::new(data).alerts().unwrap();
        let stored = alerts.alert_rules().unwrap();
        alerts.fire_alert(&stored[0], 12.0, 1_000).unwrap();
    }
    assert_eq!(server.get("/api/state", &sam).json()["alerts"], 1);
    assert_eq!(server.get("/api/state", "").json()["alerts"], 0);
    let attention = server.get("/api/overview", &sam).json()["attention"].clone();
    assert_eq!(attention[0]["kind"], "alert", "{attention}");
    assert_eq!(attention[0]["name"], "Errors");
    let found = server.get("/api/alerts", &sam).json();
    assert_eq!(found["rules"][0]["firing"]["worst"], 12.0, "{found}");

    // A changed rule ends what it was firing.
    rule["id"] = id.clone().into();
    rule["paused"] = true.into();
    assert_eq!(server.post("/api/alerts/change", &ann, &rule).status, 200);
    assert_eq!(server.get("/api/state", &sam).json()["alerts"], 0);
    let remove = json!({ "id": id, "confirm": true });
    assert_eq!(server.post("/api/alerts/remove", &sam, &remove).status, 403);
    assert_eq!(server.post("/api/alerts/remove", &ann, &remove).status, 200);
    assert_eq!(server.post("/api/alerts/remove", &ann, &remove).status, 404);
    assert_eq!(server.post("/api/alerts/change", &ann, &rule).status, 404);
    let found = server.get("/api/alerts", &sam).json();
    assert_eq!(found["rules"], json!([]));
    assert_eq!(found["history"].as_array().unwrap().len(), 1, "{found}");
    let audit = server.get("/api/audit", &sam).body;
    for action in ["alerts.add", "alerts.change", "alerts.remove"] {
        assert!(audit.contains(action), "{action}: {audit}");
    }
}

#[test]
fn the_card_shows_the_app_to_admins_only() {
    let folder = TempDir::new().unwrap();
    let data = folder.path();
    let app = "export default { config: { name: 'shop', version: '2', repository: 'https://github.com/a/shop' }, endpoints: [] };";
    let mut files = Files::from([(SERVER.to_string(), app.into())]);
    files.insert("screenshots/light.png".into(), b"picture".to_vec());
    let server = Server::start_files(data, &[], files);
    let code = server.code.clone().unwrap();
    let rob = server.join(&Authenticator::new(1), &code, "rob");
    for path in ["/api/card", "/api/card/light.png"] {
        assert_eq!(server.get(path, "").status, 401, "{path}");
    }
    let card = server.get("/api/card", &rob).json();
    assert_eq!(card["repository"], "https://github.com/a/shop");
    assert_eq!(card["pictures"], json!(["light"]));
    assert_eq!(card["onThisComputer"], true);
    let port = server.app.rsplit(':').next().unwrap();
    assert_eq!(card["url"], format!("http://localhost:{port}/"));
    let picture = server.get("/api/card/light.png", &rob);
    assert_eq!(picture.header("content-type"), Some("image/png"));
    assert_eq!(picture.body, "picture");
    assert_eq!(server.get("/api/card/dark.png", &rob).status, 404);
    assert_eq!(server.get("/api/card/../light.png", &rob).status, 404);
}

#[test]
fn page_views_are_counted_apart_from_files() {
    let folder = TempDir::new().unwrap();
    let mut files = Files::from([(SERVER.to_string(), APP.into())]);
    files.insert("client/index.html".into(), "<p>page".into());
    files.insert("client/a.txt".into(), "text".into());
    let server = Server::start_files(folder.path(), &[], files);
    let code = server.code.clone().unwrap();
    let rob = server.join(&Authenticator::new(1), &code, "rob");
    let app = |request: &str| {
        let mut stream = TcpStream::connect(&server.app).unwrap();
        write!(
            stream,
            "{request} HTTP/1.1\r\nhost: localhost\r\nconnection: close\r\n\r\n"
        )
        .unwrap();
        let mut answer = String::new();
        stream.read_to_string(&mut answer).unwrap();
        answer
    };
    for request in [
        "GET /",
        "GET /?theme=dark",
        "GET /a.txt",
        "HEAD /",
        "GET /nothing.js",
    ] {
        app(request);
    }
    // The writer adds them up every few seconds.
    let started = std::time::Instant::now();
    loop {
        let hour = server.get("/api/overview", &rob).json()["lastHour"].clone();
        if hour["views"] == 2 {
            assert_eq!(hour["calls"], 5, "{hour}");
            break;
        }
        assert!(started.elapsed().as_secs() < 20, "{hour}");
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
}

#[test]
fn tables_are_searched_filtered_and_sorted_whole() {
    let migration = r#"CREATE TABLE things (id INTEGER PRIMARY KEY, kind TEXT, "odd""name" TEXT) STRICT;
        WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 10000)
        INSERT INTO things SELECT i, CASE i % 2 WHEN 0 THEN 'even' ELSE 'odd' END,
            CASE i WHEN 9999 THEN 'Needle; DROP TABLE things' ELSE 'hay' END FROM n;"#;
    let files = Files::from([
        (SERVER.to_string(), SHOP.into()),
        (
            "migrations/20261218000000_start.sql".to_string(),
            migration.into(),
        ),
    ]);
    let folder = TempDir::new().unwrap();
    let data = folder.path();
    let server = Server::start_files(data, &[("ENVIRONMENT_NAME", "staging")], files);
    let [rob, _, sam] = three_admins(data, &server);
    let get = |path: &str| {
        let answer = server.get(path, &sam);
        assert_eq!(answer.status, 200, "{path}: {}", answer.body);
        answer.json()
    };
    let ids = |found: &Value| -> Vec<i64> {
        let rows = found["rows"].as_array().unwrap();
        rows.iter().map(|row| row["id"].as_i64().unwrap()).collect()
    };
    // On the last page without searching.
    let found = get("/api/data/rows?table=things&search=needle");
    assert_eq!(ids(&found), [9999], "{found}");
    assert_eq!(found["more"], false);
    // Sorting keeps the filter, and pages are of what was found.
    let found = get("/api/data/rows?table=things&f.kind=EVEN&sort=id&desc=1");
    assert_eq!(ids(&found)[..2], [10000, 9998]);
    let next = get("/api/data/rows?table=things&f.kind=even&sort=id&desc=1&page=1");
    assert_eq!(ids(&next)[0], 9800, "{next}");
    let found = get("/api/data/rows?table=things&f.odd%22name=drop+table&f.kind=odd");
    assert_eq!(ids(&found), [9999]);
    // SQL in a value is a value, and a name must be a column of the table.
    let found = get("/api/data/rows?table=things&search=%27%29+OR+1%3D1+--");
    assert_eq!(ids(&found), [0i64; 0]);
    for wrong in [
        "sort=id%3B+DROP+TABLE+things",
        "f.nothing%22=1",
        "sort=nothing",
    ] {
        let answer = server.get(&format!("/api/data/rows?table=things&{wrong}"), &sam);
        assert_eq!(answer.status, 400, "{wrong}: {}", answer.body);
    }
    assert_eq!(
        get("/api/data/rows?table=things&page=99")["rows"]
            .as_array()
            .unwrap()
            .len(),
        100
    );

    // The audit trail: three admins were made, and people are found by name.
    let invite = json!({ "email": "kim@a.example", "role": "staff" });
    assert_eq!(server.post("/api/users/invite", &rob, &invite).status, 200);
    let entries = |query: &str| get(&format!("/api/audit?{query}"))["entries"].clone();
    let count = |query: &str| entries(query).as_array().unwrap().len();
    assert_eq!(count("search=users.invite"), 1);
    assert_eq!(count("search=KIM"), 1, "{}", entries("sort=time"));
    assert_eq!(count("f.who=rob&f.action=users"), 1);
    assert_eq!(count("f.who=nobody"), 0);
    let actions = entries("sort=action&limit=100");
    let actions: Vec<&str> = actions
        .as_array()
        .unwrap()
        .iter()
        .map(|one| one["action"].as_str().unwrap())
        .collect();
    assert!(
        actions.windows(2).all(|pair| pair[0] <= pair[1]),
        "{actions:?}"
    );
    let first = get("/api/audit?page=0&limit=1");
    assert_eq!(
        (first["entries"].as_array().unwrap().len(), &first["more"]),
        (1, &json!(true))
    );
}

#[test]
fn admins_choose_kpis_a_funnel_and_a_currency() {
    let folder = TempDir::new().unwrap();
    let data = folder.path();
    let app = "export default { config: { name: 'shop', version: '2', metrics: {
        sold: { description: 'Sold' }, spent: { description: 'Spent', unit: 'money' } } }, endpoints: [] };";
    let server = Server::start_app(data, &[("ENVIRONMENT_NAME", "staging")], app);
    let [_, ann, sam] = three_admins(data, &server);
    let found = server.get("/api/kpis", &sam).json();
    assert_eq!(found["metrics"][1]["money"], true, "{found}");
    assert_eq!(
        found["chosen"],
        json!({ "kpis": [], "funnel": [], "currency": "" })
    );
    assert!(!data.join("metrics.db").exists(), "reading makes no file");
    let choice = json!({ "kpis": ["spent"], "funnel": ["page views", "sold"], "currency": "jpy" });
    assert_eq!(server.post("/api/kpis/save", &sam, &choice).status, 403);
    for (field, wrong) in [
        ("kpis", json!(["nothing"])),
        ("funnel", json!(["nothing"])),
        ("funnel", json!(vec!["sold"; 9])),
        ("currency", json!("euro")),
    ] {
        let mut body = choice.clone();
        body[field] = wrong;
        assert_eq!(
            server.post("/api/kpis/save", &ann, &body).status,
            400,
            "{field}"
        );
    }
    let saved = server.post("/api/kpis/save", &ann, &choice);
    assert_eq!(saved.status, 200, "{}", saved.body);
    let chosen = server.get("/api/kpis", &sam).json()["chosen"].clone();
    assert_eq!(chosen["currency"], "JPY");
    assert_eq!(chosen["funnel"], json!(["page views", "sold"]));
    assert!(server.get("/api/audit", &sam).body.contains("kpis.change"));
}

#[test]
fn the_overview_gets_the_apps_own_kpis() {
    let folder = TempDir::new().unwrap();
    let data = folder.path();
    // Another app than the example, with names of its own.
    let app = "export default { config: { name: 'gym', version: '1', metrics: {
        booking: { description: 'Classes booked', by: ['class'] },
        fees: { description: 'Fees', unit: 'money' },
        unused: { description: 'Not a key one' } } }, endpoints: [] };";
    let server = Server::start_app(data, &[("ENVIRONMENT_NAME", "staging")], app);
    let [_, ann, sam] = three_admins(data, &server);
    let report = |since: &str| {
        let answer = server.get(&format!("/api/kpis/report?since={since}"), &sam);
        assert_eq!(answer.status, 200, "{}", answer.body);
        answer.json()
    };
    assert_eq!(report("1h")["kpis"], json!([]));
    let choice = json!({ "kpis": ["booking", "fees"], "funnel": ["page views", "booking"], "currency": "JPY" });
    assert_eq!(server.post("/api/kpis/save", &ann, &choice).status, 200);
    let hour = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
        / 3600;
    let sum = |ago: i64, name: &str, labels: &str, total: i64| app_data::metrics::Sum {
        hour: hour - ago,
        name: name.into(),
        labels: labels.into(),
        count: 1,
        total,
    };
    let sums = [
        sum(0, "booking", r#"{"class":"yoga"}"#, 2),
        sum(30, "booking", r#"{"class":"spin"}"#, 5),
        sum(0, "fees", "{}", 1200),
        sum(0, "unused", "{}", 9),
    ];
    let metrics = app_data::Folder::new(data).metrics().unwrap();
    metrics.add(&sums, &|labels| labels.to_string()).unwrap();
    let day = report("24h");
    assert_eq!(day["currency"], "JPY");
    assert_eq!(day["kpis"].as_array().unwrap().len(), 2, "{day}");
    let booking = &day["kpis"][0];
    assert_eq!(booking["all"], json!({ "count": 1, "total": 2 }), "{day}");
    assert_eq!(booking["series"].as_array().unwrap().len(), 24);
    assert_eq!(booking["labels"][0]["values"][0]["value"], "yoga");
    assert_eq!(day["kpis"][1]["money"], true);
    assert_eq!(
        day["funnel"][1],
        json!({ "step": "booking", "title": "Classes booked", "count": 1 })
    );
    // Two days ago is within a week, and larger.
    let week = report("7d");
    assert_eq!(week["kpis"][0]["all"]["total"], 7);
    assert_eq!(week["kpis"][0]["labels"][0]["values"][0]["value"], "spin");
    assert_eq!(week["kpis"][0]["lastHour"]["total"], 2);
    assert_eq!(server.get("/api/kpis/report?since=2h", &sam).status, 400);
    assert_eq!(server.get("/api/kpis/report", "").status, 401);
}
