//! Runs the real program with small apps, and talks to it over HTTP.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use app_build::{Files, Mode};
use app_bundle::{SERVER, pack};
use tempfile::{NamedTempFile, TempDir};

const RUNTIME: &str = env!("CARGO_BIN_EXE_loyal-server-runtime");

struct Server {
    child: Child,
    address: String,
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
}

/// With a dashboard on any free port, so that tests can run at the same time.
fn runtime() -> Command {
    let mut command = Command::new(RUNTIME);
    command.env("ADMIN_ADDRESS", "127.0.0.1:0");
    command
}

fn save(files: &Files) -> NamedTempFile {
    let mut file = NamedTempFile::new().unwrap();
    file.write_all(&pack(files).unwrap()).unwrap();
    file
}

impl Server {
    fn start(files: &Files, arguments: &[&str]) -> Self {
        Self::start_with(files, arguments, &[])
    }

    fn start_with(files: &Files, arguments: &[&str], environment: &[(&str, &str)]) -> Self {
        let bundle = save(files);
        let mut child = runtime()
            .args(["serve", "--port", "0"])
            .args(arguments)
            .arg(bundle.path())
            // Tests read the lines as people would. One test reads JSON.
            .env("LOG_FORMAT", "text")
            .envs(environment.iter().copied())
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
        let address = line.trim().rsplit_once("http://");
        let address = address.unwrap_or_else(|| panic!("{}", log.lock().unwrap()));
        Self {
            address: address.1.into(),
            child,
            log,
            _bundle: bundle,
        }
    }

    fn send(&self, request: &str, headers: &str, body: &str) -> Answer {
        let mut stream = TcpStream::connect(&self.address).unwrap();
        let timeout = Some(Duration::from_secs(30));
        stream.set_read_timeout(timeout).unwrap();
        let length = body.len();
        write!(
            stream,
            "{request} HTTP/1.1\r\nhost: localhost\r\nconnection: close\r\ncontent-length: {length}\r\n{headers}\r\n{body}"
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

    fn get(&self, path: &str) -> Answer {
        self.send(&format!("GET {path}"), "", "")
    }

    fn call(&self, name: &str, input: &str) -> Answer {
        let json = "content-type: application/json\r\n";
        self.send(&format!("POST /api/{name}"), json, input)
    }

    /// Waits, since the log can arrive after the answer.
    fn expect_log(&self, text: &str) {
        let start = Instant::now();
        while !self.log.lock().unwrap().contains(text) {
            let log = self.log.lock().unwrap().clone();
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "no {text:?} in:\n{log}"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

/// An app whose endpoints are `POST /api/<name>`. They take nothing and return a
/// number or nothing, as often as a test likes.
fn app(handlers: &[(&str, &str)]) -> Files {
    let output =
        "output: { anyOf: [{ type: 'number' }, { type: 'null' }] }, limits: { perMinute: 1000000 }";
    let handlers = handlers.iter().map(|(name, body)| (*name, output, *body));
    app_with(&handlers.collect::<Vec<_>>())
}

/// Each endpoint is a name, its schemas and the body of its handler.
fn app_with(handlers: &[(&str, &str, &str)]) -> Files {
    let endpoints: String = (handlers.iter())
        .map(|(name, schemas, body)| {
            format!(
                "['{name}.js', {{ name: '{name}', path: '/api/{name}', access: 'public', ...{{ {schemas} }},
                  async handler({{ input, log, sleep }}) {{ {body} }} }}],\n"
            )
        })
        .collect();
    module(&format!(
        "let count = 0; const started = Math.random();
         export default {{ config: {{ name: 'test', version: '1' }}, endpoints: [{endpoints}] }};"
    ))
}

fn module(code: &str) -> Files {
    Files::from([(SERVER.to_string(), code.into())])
}

#[test]
fn serves_static_files() {
    let mut files = app(&[]);
    for (path, text) in [
        ("client/index.html", "<p>page"),
        ("client/docs/index.html", "<p>docs"),
        ("client/a b.txt", "text"),
        ("client/_app/main-123.js", "run()"),
        ("client-maps/_app/main-123.js.map", "secret"),
    ] {
        files.insert(path.into(), text.into());
    }
    let server = Server::start(&files, &[]);

    let page = server.get("/");
    assert_eq!((page.status, page.body.as_str()), (200, "<p>page"));
    assert_eq!(
        page.header("content-type"),
        Some("text/html; charset=utf-8")
    );
    assert_eq!(page.header("x-content-type-options"), Some("nosniff"));
    assert_eq!(page.header("cache-control"), Some("no-cache"));
    let tag = format!(
        "if-none-match: \"x\", W/{}\r\n",
        page.header("etag").unwrap()
    );
    let same = server.send("GET /", &tag, "");
    assert_eq!((same.status, same.body.as_str()), (304, ""));

    let script = server.get("/_app/main-123.js");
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
    assert_eq!(server.get("/docs/").body, "<p>docs");
    assert_eq!(server.get("/a%20b.txt?x=1").body, "text");

    let head = server.send("HEAD /", "", "");
    assert_eq!((head.status, head.body.as_str()), (200, ""));
    assert_eq!(head.header("content-length"), Some("7"));
    let post = server.send("POST /", "", "");
    assert_eq!(
        (post.status, post.header("allow")),
        (405, Some("GET, HEAD"))
    );

    // Views inside the front end get its page. Missing files do not.
    let html = "accept: text/html,*/*\r\n";
    assert_eq!(server.send("GET /orders/5", html, "").body, "<p>page");
    assert_eq!(server.send("GET /_app/old.js", html, "").status, 404);
    for path in [
        "/missing.js",
        "/../server/app.js",
        "/%2e%2e/server/app.js",
        "/..%2fserver%2fapp.js",
        "/_app/main-123.js.map",
        "/%ff",
        "//index.html",
    ] {
        assert_eq!(server.get(path).status, 404, "{path}");
    }
}

#[test]
fn runs_endpoints() {
    let text = "{ type: 'string' }";
    let number = "output: { type: 'number' }";
    let server = Server::start(
        &app_with(&[
            (
                "echo",
                &format!("input: {text}, output: {text}"),
                "return input;",
            ),
            (
                "count",
                "output: { type: 'array', items: { type: 'number' } }",
                "return [++count, started];",
            ),
            ("random", number, "return Math.random();"),
            ("nothing", "", ""),
            (
                "large",
                &format!("output: {text}"),
                "return 'x'.repeat(9e6);",
            ),
            ("wait", number, "await sleep(300); return 1;"),
        ]),
        &["--workers", "1"],
    );
    let echo = server.call("echo", r#""é\u0000""#);
    assert_eq!((echo.status, echo.body.as_str()), (200, r#""é\u0000""#));
    assert_eq!(echo.header("cache-control"), Some("no-store"));
    assert_eq!(server.call("nothing", "").body, "null");

    // Every call starts from the loaded app, and nothing is left of the last.
    let first = server.call("count", "").body;
    assert!(first.starts_with("[1,"), "{first}");
    assert_eq!(server.call("count", "").body, first);
    assert_ne!(
        server.call("random", "").body,
        server.call("random", "").body
    );

    assert_eq!(server.call("large", "").status, 500);
    server.expect_log("large: failed: the result is larger than 8 MB");

    // Calls in one worker run side by side.
    let start = Instant::now();
    std::thread::scope(|scope| {
        for _ in 0..10 {
            scope.spawn(|| assert_eq!(server.call("wait", "").body, "1"));
        }
    });
    assert!(
        start.elapsed() < Duration::from_millis(1500),
        "{:?}",
        start.elapsed()
    );

    let json = "content-type: application/json\r\n";
    assert_eq!(server.call("echo", "{").status, 400);
    assert_eq!(server.call("echo", "1 2").status, 400);
    assert_eq!(server.send("POST /api/echo", "", "{}").status, 415);
    let text = "content-type: text/plain\r\n";
    assert_eq!(server.send("POST /api/echo", text, "{}").status, 415);
    let get = server.get("/api/echo");
    assert_eq!((get.status, get.header("allow")), (405, Some("POST")));
    assert_eq!(server.send("POST /api/other", json, "{}").status, 404);
    let long = format!("\"{}\"", "x".repeat(1024 * 1024));
    assert_eq!(server.call("echo", &long).status, 413);
}

#[test]
fn requests_have_ids_in_answers_errors_and_the_log() {
    let files = app(&[
        (
            "ok",
            "console.debug('hidden'); log('seen'); console.warn('careful'); return 1;",
        ),
        ("bad", "throw new Error('broken');"),
    ]);
    let server = Server::start_with(&files, &[], &[("LOG_FORMAT", "json")]);
    // IDs sort by the millisecond, and in the same one at random.
    let pause = || std::thread::sleep(Duration::from_millis(2));
    let health = server.get("/_app/health");
    let id = |answer: &Answer| answer.header("x-request-id").unwrap().to_string();
    assert_eq!(id(&health).len(), 13);
    pause();
    let ok = server.call("ok", "");
    assert_eq!(ok.status, 200);
    pause();
    let bad = server.call("bad", "");
    assert_eq!(bad.status, 500);
    let body: serde_json::Value = serde_json::from_str(&bad.body).unwrap();
    assert_eq!(body["error"]["requestId"], id(&bad));
    let missing = server.get("/nothing");
    let body: serde_json::Value = serde_json::from_str(&missing.body).unwrap();
    assert_eq!(body["error"]["requestId"], id(&missing));
    assert!(
        id(&health) < id(&ok) && id(&ok) < id(&bad),
        "they grow with time"
    );

    server.expect_log("broken");
    let log = server.log.lock().unwrap().clone();
    let lines: Vec<serde_json::Value> = log
        .lines()
        .map(|line| serde_json::from_str(line).unwrap_or_else(|_| panic!("{line}")))
        .collect();
    let find = |message: &str| {
        let found = lines.iter().find(|line| {
            let text = line["message"].as_str().unwrap();
            text.starts_with(message)
        });
        found
            .unwrap_or_else(|| panic!("no {message:?} in {log}"))
            .clone()
    };
    let seen = find("seen");
    assert_eq!(seen["level"], "info");
    assert_eq!(seen["request"], id(&ok));
    assert_eq!(seen["endpoint"], "ok");
    assert!(seen["time"].as_str().unwrap().ends_with('Z'), "{seen}");
    assert_eq!(find("careful")["level"], "warn");
    let failed = find("failed: Error: broken");
    assert_eq!(failed["level"], "error");
    assert_eq!(failed["request"], id(&bad));
    assert_eq!(failed["endpoint"], "bad");
    assert!(!log.contains("hidden"), "{log}");
    drop(server);

    let server = Server::start_with(&files, &[], &[("LOG_LEVEL", "debug")]);
    let ok = server.call("ok", "");
    server.expect_log(&format!("debug: [{}] ok: hidden\n", id(&ok)));
    server.expect_log(&format!("[{}] ok: seen\n", id(&ok)));
    server.expect_log(&format!("warn: [{}] ok: careful\n", id(&ok)));

    let bundle = save(&files);
    for (name, value) in [("LOG_FORMAT", "yaml"), ("LOG_LEVEL", "loud")] {
        let output = runtime()
            .args(["serve", "--port", "0"])
            .arg(bundle.path())
            .env(name, value)
            .output()
            .unwrap();
        assert!(!output.status.success());
        let error = String::from_utf8(output.stderr).unwrap();
        assert!(error.contains(&format!("{name} must be")), "{error}");
    }
}

/// What `logs` prints, once it has `expected`.
fn logs(data: &Path, arguments: &[&str], expected: &str) -> String {
    let start = Instant::now();
    loop {
        let output = runtime()
            .arg("logs")
            .args(arguments)
            .env("DATA_DIR", data)
            .output()
            .unwrap();
        let text = String::from_utf8(output.stdout).unwrap();
        let problem = String::from_utf8(output.stderr).unwrap();
        if text.contains(expected) {
            assert!(output.status.success(), "{problem}");
            return text;
        }
        let is_late = start.elapsed() > Duration::from_secs(10);
        assert!(!is_late, "no {expected:?} in:\n{text}{problem}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn requests_and_lines_are_recorded() {
    let data = TempDir::new().unwrap();
    let path = data.path().to_str().unwrap();
    let mut files = app(&[
        ("ok", "log('fine'); return 1;"),
        ("bad", "log('trying'); throw new Error('broken');"),
    ]);
    files.insert("client/index.html".into(), "<p>page".into());
    let environment = [("DATA_DIR", path), ("TELEMETRY_DAYS", "3")];
    let server = Server::start_with(&files, &[], &environment);
    let id = |answer: &Answer| answer.header("x-request-id").unwrap().to_string();
    // IDs sort by the millisecond, and in the same one at random.
    let pause = || std::thread::sleep(Duration::from_millis(2));
    let ok = server.call("ok", "");
    pause();
    let bad = server.call("bad", "");
    assert_eq!(server.get("/").status, 200);
    assert_eq!(server.get("/_app/health").status, 200);
    pause();
    let missing = server.get("/missing.js");
    assert_eq!(missing.status, 404);
    pause();
    let proxied = server.send("POST /api/ok", "x-request-id: from-proxy\r\n", "");
    pause();
    let last = server.call("ok", "");

    let all = logs(data.path(), &[], &id(&last));
    let ids: Vec<_> = [&ok, &bad, &missing, &proxied, &last].map(id).into();
    let mut at = 0;
    for id in &ids {
        let found = all[at..]
            .find(id.as_str())
            .unwrap_or_else(|| panic!("{id} in {all}"));
        at += found;
    }
    assert!(all.contains("POST ok  200"), "{all}");
    assert!(all.contains("POST bad  500 internal"), "{all}");
    assert!(
        all.contains("    trying\n    error: failed: Error: broken\n"),
        "{all}"
    );
    assert!(all.contains("GET /missing.js  404 not_found"), "{all}");
    assert!(!all.contains("health") && !all.contains("GET /  "), "{all}");

    let one = logs(
        data.path(),
        &["--request", &id(&bad).to_lowercase()],
        "broken",
    );
    assert!(one.contains("    kind: endpoint"), "{one}");
    assert!(one.contains("at Object.handler"), "{one}");
    let one = logs(data.path(), &["--request", &id(&proxied)], "proxy");
    // Requests from this computer count as from a proxy that we trust.
    assert!(one.contains("    proxy's ID: from-proxy"), "{one}");

    let errors = logs(data.path(), &["--errors", "--since", "1h"], &id(&bad));
    assert!(!errors.contains(&id(&ok)), "{errors}");
    let named = logs(
        data.path(),
        &["--endpoint", "ok", "--limit", "2"],
        &id(&last),
    );
    assert!(
        named.contains(&id(&proxied)) && !named.contains(&id(&ok)),
        "{named}"
    );
    let json = logs(data.path(), &["--json", "--endpoint", "bad"], &id(&bad));
    let json: serde_json::Value = serde_json::from_str(json.trim()).unwrap();
    assert_eq!(json["status"], 500);
    assert_eq!(json["lines"][1]["level"], "error");
    assert_eq!(json["lines"][1]["endpoint"], "bad");

    for wrong in [&["--request", "nonsense!"][..], &["--since", "soon"]] {
        let output = runtime()
            .arg("logs")
            .args(wrong)
            .env("DATA_DIR", data.path())
            .output()
            .unwrap();
        assert!(!output.status.success());
    }
    drop(server);

    let output = runtime()
        .args(["serve", "--port", "0"])
        .arg(save(&files).path())
        .env("DATA_DIR", data.path())
        .env("TELEMETRY_MB", "1")
        .output()
        .unwrap();
    assert!(!output.status.success());
    let error = String::from_utf8(output.stderr).unwrap();
    assert!(error.contains("TELEMETRY_MB must be"), "{error}");
}

#[test]
fn errors_stay_in_the_log_and_name_the_source() {
    let project = TempDir::new().unwrap();
    let write = |name: &str, text: &str| {
        let file = project.path().join(name);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    };
    write(
        "app.config.ts",
        "export default { name: 'a', version: '1' };",
    );
    write(
        "lib/check.ts",
        "type Unused = {\n  a: 1;\n};\nexport function check(x: string): void {\n  throw new Error(`secret ${x}`);\n}\n",
    );
    write(
        "endpoints/a.ts",
        "import { check } from '../lib/check';\n\nexport default {\n  name: 'a', path: '/api/a', access: 'public', input: { type: 'string' },\n  handler({ input, log }: any) {\n    log('one\\ntwo \\u001b[31m');\n    check(input);\n  },\n};\n",
    );
    let files = build(project.path());
    let server = Server::start(&files, &[]);
    let answer = server.call("a", "\"\\u001b[2J\"");
    assert_eq!(answer.status, 500);
    assert!(!answer.body.contains("secret"), "{}", answer.body);
    server.expect_log("a: one\n    two \\u{1b}[31m\n");
    server.expect_log("a: failed: Error: secret \\u{1b}[2J\n");
    server.expect_log("lib/check.ts:5:9");
    server.expect_log("endpoints/a.ts:7:5");
    assert!(!server.log.lock().unwrap().contains("host:setup"));
}

fn build(project: &Path) -> Files {
    let tokio = tokio::runtime::Runtime::new().unwrap();
    tokio
        .block_on(app_build::server(project, Mode::Production))
        .unwrap()
}

#[test]
fn checks_input_and_output() {
    let user = "{ type: 'object', additionalProperties: false, required: ['name'], properties: {
        name: { type: 'string', maxLength: 5 }, role: { type: 'string', default: 'guest' } } }";
    let server = Server::start(
        &app_with(&[
            (
                "user",
                &format!("input: {user}, output: {user}"),
                "return input;",
            ),
            (
                "leak",
                &format!("output: {user}"),
                "return { name: 'Sam', hash: 'secret' };",
            ),
            ("undeclared", "", "return 'secret';"),
            (
                "optional",
                "input: { type: 'object', additionalProperties: { type: 'number' } },
                 output: { type: 'number' }",
                "return Object.keys(input).length;",
            ),
        ]),
        &[],
    );
    let user = server.call("user", r#"{"name":"Sam"}"#);
    assert_eq!(user.body, r#"{"name":"Sam","role":"guest"}"#);

    let wrong = server.call("user", r#"{"name":"secret","admin":1}"#);
    assert_eq!(wrong.status, 400);
    let body: serde_json::Value = serde_json::from_str(&wrong.body).unwrap();
    assert_eq!(body["error"]["code"], "invalid_input");
    let problems = serde_json::json!([
        { "path": "name", "message": "must have at most 5 characters" },
        { "path": "admin", "message": "is not a known field" },
    ]);
    assert_eq!(body["error"]["problems"], problems);
    assert!(!wrong.body.contains("secret"));

    for name in ["leak", "undeclared"] {
        let answer = server.call(name, "");
        assert_eq!(answer.status, 500);
        assert!(!answer.body.contains("secret"), "{}", answer.body);
        assert!(!answer.body.contains("hash"), "{}", answer.body);
    }
    server.expect_log("leak: returned something that its \"output\" schema does not allow:");
    server.expect_log("    hash is not a known field");
    server.expect_log("undeclared: returned something, but has no \"output\" schema");

    assert_eq!(server.call("optional", "").body, "0");
    for (input, status) in [("null", 500), ("{}", 500), ("[]", 400), ("{\"a\":1}", 400)] {
        assert_eq!(server.call("undeclared", input).status, status, "{input}");
    }
}

#[test]
fn declared_errors_and_queries() {
    let find = "{ type: 'object', additionalProperties: false, properties: {
        q: { type: 'string' }, n: { type: 'number' } } }";
    let errors = "errors: { gone: { status: 410, message: 'It is gone' } }";
    let input = format!("input: {find}, output: {find}");
    let server = Server::start(
        &app_with(&[
            ("gone", errors, "throw arguments[0].error('gone');"),
            // The worker's word does not count.
            (
                "forged",
                errors,
                "throw new (arguments[0].error('gone').constructor)('internal secret');",
            ),
            ("find", &format!("method: 'GET', {input}"), "return input;"),
            (
                "remove",
                &format!("method: 'DELETE', {input}"),
                "return input;",
            ),
            ("save", &input, "return input;"),
            ("none", "method: 'GET'", ""),
        ]),
        &[],
    );
    let gone = server.call("gone", "");
    let mut body: serde_json::Value = serde_json::from_str(&gone.body).unwrap();
    let id = body["error"].as_object_mut().unwrap().remove("requestId");
    assert_eq!(
        id.as_ref().and_then(|id| id.as_str()),
        gone.header("x-request-id")
    );
    let expected = serde_json::json!({ "error": { "code": "gone", "message": "It is gone" } });
    assert_eq!((gone.status, body), (410, expected));
    let forged = server.call("forged", "");
    assert_eq!(forged.status, 500);
    assert!(!forged.body.contains("secret"), "{}", forged.body);
    server.expect_log("the worker sent an error that is not declared");
    let log = server.log.lock().unwrap().clone();

    let found = server.get("/api/find?q=a%20b&n=1.5");
    assert_eq!(
        (found.status, found.body.as_str()),
        (200, r#"{"q":"a b","n":1.5}"#)
    );
    assert_eq!(server.get("/api/find").body, "{}");
    assert!(
        server
            .get("/api/find?n=x")
            .body
            .contains("must be a number")
    );
    assert!(
        server
            .get("/api/find?q=%ff")
            .body
            .contains("not valid text")
    );
    assert_eq!(
        server.send("DELETE /api/remove?q=1", "", "").body,
        r#"{"q":"1"}"#
    );

    // Input in the wrong place is not ignored.
    let json = "content-type: application/json\r\n";
    assert_eq!(server.send("GET /api/find", json, "{}").status, 400);
    assert_eq!(server.send("POST /api/save?q=1", json, "{}").status, 400);
    assert_eq!(server.get("/api/none?q=1").status, 400);
    assert_eq!(server.get("/api/none").status, 200);
    // By name, every endpoint takes a POST request with JSON.
    let found = server.send("POST /_app/call/find", json, r#"{"n":1}"#);
    assert_eq!((found.status, found.body.as_str()), (200, r#"{"n":1}"#));
    assert_eq!(server.send("POST /_app/call/find", json, "").body, "{}");
    assert_eq!(
        server
            .send("POST /_app/call/find", json, r#"{"n":"1"}"#)
            .status,
        400
    );
    assert_eq!(
        server.send("POST /_app/call/find?n=1", json, "").status,
        400
    );
    assert_eq!(server.send("POST /_app/call/gone", json, "").status, 410);
    // Other sites can send requests without this header.
    assert_eq!(server.send("POST /_app/call/none", "", "").status, 415);
    assert_eq!(server.get("/_app/call/none").status, 405);
    for name in ["other", "", "find/", "/api/find", "%66ind"] {
        let answer = server.send(&format!("POST /_app/call/{name}"), json, "{}");
        assert_eq!(answer.status, 404, "{name}");
    }
    // None of this is worth a line in the log.
    assert_eq!(*server.log.lock().unwrap(), log);
}

#[test]
fn misbehaving_endpoints_do_not_hurt_others() {
    let server = Server::start(
        &app(&[
            ("ok", "return 1;"),
            ("loop", "while (true) {}"),
            ("memory", "const a = []; while (true) a.push({ a });"),
            // V8 cannot interrupt this one.
            (
                "stuck",
                "return Array.prototype.includes.call({ length: 2 ** 53 - 1 }, 1);",
            ),
        ]),
        &["--workers", "2"],
    );
    std::thread::scope(|scope| {
        let looped = scope.spawn(|| server.call("loop", ""));
        let memory = scope.spawn(|| server.call("memory", ""));
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(2) {
            assert_eq!(server.call("ok", "").body, "1");
        }
        assert_eq!(looped.join().unwrap().status, 504);
        assert_eq!(memory.join().unwrap().status, 500);
    });
    server.expect_log("loop: was stopped: it took too long");
    server.expect_log("memory: was stopped: it used too much memory");

    let start = Instant::now();
    let stuck = server.call("stuck", "");
    assert_eq!(
        (stuck.status, stuck.header("retry-after")),
        (503, Some("1"))
    );
    assert!(
        start.elapsed() < Duration::from_secs(7),
        "{:?}",
        start.elapsed()
    );
    server.expect_log("a worker was replaced: a call could not be stopped in time");
    for _ in 0..50 {
        assert_eq!(server.call("ok", "").body, "1");
    }
}

#[test]
fn finishes_running_requests_before_stopping() {
    let mut server = Server::start(&app(&[("wait", "await sleep(1000); return 1;")]), &[]);
    let id = server.child.id().to_string();
    let answer = std::thread::scope(|scope| {
        let waiting = scope.spawn(|| server.call("wait", ""));
        std::thread::sleep(Duration::from_millis(400));
        assert!(
            Command::new("kill")
                .args(["-INT", &id])
                .status()
                .unwrap()
                .success()
        );
        waiting.join().unwrap()
    });
    assert_eq!((answer.status, answer.body.as_str()), (200, "1"));
    assert!(server.child.wait().unwrap().success());
    assert_eq!(*server.log.lock().unwrap(), "");
}

/// What the program prints when it cannot start.
fn refusal(files: &Files) -> String {
    let bundle = save(files);
    let output: Output = runtime()
        .args(["serve", "--port", "0"])
        .arg(bundle.path())
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty(), "{output:?}");
    String::from_utf8(output.stderr).unwrap()
}

#[test]
fn refuses_to_start_without_a_working_app() {
    assert!(refusal(&Files::new()).contains("no server code"));
    let error = refusal(&module("\nthrow new Error('top');"));
    assert!(
        error.contains("the app did not load: Error: top"),
        "{error}"
    );
    assert!(error.contains("app.js:2:7"), "{error}");
    let error = refusal(&module(
        "export default { config: {}, endpoints: [['a.ts', {}]] };",
    ));
    assert!(error.contains("app.config.ts: \"name\" must be"), "{error}");
    assert!(error.contains("a.ts: \"access\" must be"), "{error}");
    let error = refusal(&module("while (true) {}"));
    assert!(error.contains("did not load within"), "{error}");
}

#[test]
fn describes_an_app() {
    let bundle = save(&app(&[("a", "")]));
    let output = runtime()
        .arg("describe")
        .arg(bundle.path())
        .output()
        .unwrap();
    let app: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(app["endpoints"][0]["path"], "/api/a");
}

#[test]
fn each_endpoint_has_its_own_limits() {
    let number = "output: { type: 'number' }";
    let text = "input: { type: 'string' }, output: { type: 'number' }";
    let fill = "const a = []; for (let i = 0; i < 100; i++) a.push(new Array(131072).fill(i)); return a.length;";
    let server = Server::start(
        &app_with(&[
            (
                "quick",
                &format!("{number}, limits: {{ seconds: 0.3 }}"),
                "while (true) {}",
            ),
            (
                "patient",
                &format!("{number}, limits: {{ seconds: 8 }}"),
                "await sleep(5500); return 1;",
            ),
            // About 100 MB.
            (
                "large",
                &format!("{number}, limits: {{ memoryMB: 256 }}"),
                fill,
            ),
            ("usual", number, fill),
            (
                "small",
                &format!("{text}, limits: {{ bodyKB: 1 }}"),
                "return input.length;",
            ),
            (
                "long",
                &format!("{text}, limits: {{ bodyKB: 4096 }}"),
                "return input.length;",
            ),
        ]),
        &["--workers", "1"],
    );
    std::thread::scope(|scope| {
        let patient = scope.spawn(|| server.call("patient", "").body);
        let start = Instant::now();
        assert_eq!(server.call("quick", "").status, 504);
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "{:?}",
            start.elapsed()
        );
        assert_eq!(server.call("large", "").body, "100");
        let usual = server.call("usual", "");
        assert!(usual.body.contains("memory_limit"), "{}", usual.body);
        assert_eq!(server.call("large", "").body, "100");
        assert_eq!(patient.join().unwrap(), "1");
    });
    let long = |length| format!("\"{}\"", "x".repeat(length));
    assert_eq!(server.call("small", &long(1000)).body, "1000");
    let refused = server.call("small", &long(1100));
    assert_eq!(refused.status, 413);
    assert!(
        refused.body.contains("larger than 1 kB"),
        "{}",
        refused.body
    );
    assert_eq!(server.call("long", &long(3_000_000)).body, "3000000");
}

#[test]
fn one_endpoint_cannot_take_every_runtime() {
    let wait = "await sleep(1500); return 1;";
    let server = Server::start(
        &app_with(&[
            (
                "one",
                "output: { type: 'number' }, limits: { atOnce: 1 }",
                wait,
            ),
            ("half", "output: { type: 'number' }", wait),
            ("ok", "", ""),
        ]),
        &["--workers", "1", "--calls-per-worker", "4"],
    );
    // Two run and four wait, while two runtimes are left for others.
    std::thread::scope(|scope| {
        let start = Instant::now();
        let calls: Vec<_> = (0..6)
            .map(|_| scope.spawn(|| server.call("half", "").status))
            .collect();
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(server.call("ok", "").status, 200);
        assert!(
            start.elapsed() < Duration::from_millis(1200),
            "{:?}",
            start.elapsed()
        );
        for call in calls {
            assert_eq!(call.join().unwrap(), 200);
        }
        assert!(
            start.elapsed() > Duration::from_millis(4400),
            "{:?}",
            start.elapsed()
        );
    });
    // Leaving does not free the place, since the call still runs.
    let mut stream = TcpStream::connect(&server.address).unwrap();
    write!(
        stream,
        "POST /api/one HTTP/1.1\r\nhost: localhost\r\ncontent-length: 0\r\n\r\n"
    )
    .unwrap();
    std::thread::sleep(Duration::from_millis(300));
    drop(stream);
    std::thread::sleep(Duration::from_millis(100));
    let start = Instant::now();
    assert_eq!(server.call("one", "").status, 200);
    assert!(
        start.elapsed() > Duration::from_millis(2300),
        "{:?}",
        start.elapsed()
    );
}

#[test]
fn only_endpoints_that_ask_for_it_share_a_runtime() {
    let count = "return ++count;";
    let number = "output: { type: 'number' }, limits: { perMinute: 1000000 }";
    let reuse = format!("{number}, reuse: true");
    let server = Server::start(
        &app_with(&[
            ("a", &reuse, count),
            ("b", &reuse, count),
            ("fresh", number, count),
            (
                "large",
                &format!("{reuse}, limits: {{ memoryMB: 100 }}"),
                count,
            ),
            (
                "late",
                &reuse,
                "sleep(60).then(() => count = 100); return ++count;",
            ),
        ]),
        &["--workers", "1", "--calls-per-worker", "1"],
    );
    let call = |name: &str| server.call(name, "").body;
    for (name, expected) in [
        ("a", "1"),
        ("a", "2"),
        ("a", "3"),
        // Nobody sees what another endpoint left behind.
        ("fresh", "1"),
        ("fresh", "1"),
        ("a", "1"),
        ("a", "2"),
        ("b", "1"),
        ("large", "1"),
        ("large", "2"),
        ("a", "1"),
        // Not kept, because something was still running.
        ("late", "1"),
        ("late", "1"),
    ] {
        assert_eq!(call(name), expected, "{name}");
    }
    // Replaced now and then.
    let mut last = 0;
    let most = (0..1200).map(|_| {
        let count: u32 = call("a").parse().unwrap();
        assert!(count == last + 1 || count == 1, "{count} after {last}");
        last = count;
        count
    });
    assert_eq!(most.max(), Some(1000));
}

/// Answers every request with what it was sent.
fn echo() -> (u16, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let all = requests.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let (mut stream, all) = (stream.unwrap(), all.clone());
            std::thread::spawn(move || {
                let mut request = vec![0; 64 * 1024];
                let length = stream.read(&mut request).unwrap();
                request.truncate(length);
                let text = String::from_utf8_lossy(&request).to_string();
                all.lock().unwrap().push(text.clone());
                if text.starts_with("GET /hang") {
                    let _ = stream.read(&mut [0]);
                    all.lock().unwrap().push("closed".into());
                }
                let body = request.windows(4).position(|end| end == b"\r\n\r\n");
                let body = &request[body.unwrap() + 4..];
                let length = body.len();
                let _ = write!(
                    stream,
                    "HTTP/1.1 201 x\r\nx-a: b\r\ncontent-length: {length}\r\n\r\n"
                );
                let _ = stream.write_all(body);
            });
        }
    });
    (port, requests)
}

#[test]
fn endpoints_fetch_only_from_listed_hosts() {
    let (port, requests) = echo();
    let cases = [
        (
            "text",
            "const answer = await fetch(url, { method: 'POST', body: 'h\u{e9}\u{20ac}\u{1f600}', headers: { 'X-N': 5 } });
             const bytes = await answer.bytes();
             return [answer.status, answer.ok, answer.headers['x-a'], answer.headers.constructor === undefined,
               await answer.text(), bytes.toHex(), Object.isFrozen(answer)].join()",
            "201,true,b,true,h\u{e9}\u{20ac}\u{1f600},68c3a9e282acf09f9880,true",
        ),
        (
            "json",
            "return (await (await fetch(url, { method: 'PUT', body: '\\ufeff{\"a\":[1]}' })).json()).a.join()",
            "1",
        ),
        (
            "bytes",
            "const answer = await fetch(url, { method: 'POST', body: new Uint8Array([9, 255, 0, 9]).subarray(1, 3) });
             const text = await answer.text().catch((error) => error.message);
             return [(await answer.bytes()).join(), text].join()",
            "255,0,the answer is not UTF-8 text. Use bytes()",
        ),
        (
            "at_once",
            "const all = await Promise.allSettled(Array.from({ length: 17 }, () => fetch(url)));
             return all.filter((one) => one.status === 'fulfilled').length + ': ' + all[16].reason.message",
            "16: too many requests at the same time",
        ),
        (
            "unlisted",
            "return (await fetch('http://localhost:1/').catch((error) => error)).message",
            "fetch failed: localhost:1 is not in \"fetch.allow\" of app.config.ts",
        ),
        (
            "option",
            "return (await fetch(url, { signal: 1 }).catch((error) => error)).message",
            "fetch does not support \"signal\"",
        ),
        (
            "headers",
            "return (await fetch(url, { headers: new Map() }).catch((error) => error)).message",
            "the headers must be a plain object",
        ),
        (
            "body",
            "return (await fetch(url, { method: 'POST', body: {} }).catch((error) => error)).message",
            "the body must be text or bytes. Use JSON.stringify for JSON",
        ),
        (
            "large",
            "return (await fetch(url, { method: 'POST', body: 'a'.repeat(3e6) }).catch((error) => error)).message",
            "the request is too large",
        ),
    ];
    let endpoints: String = cases
        .iter()
        .chain(&[
            ("hang", "await fetch(url + 'hang')", ""),
            ("fails", "await fetch('nonsense')", ""),
        ])
        .map(|(name, body, _)| {
            format!(
                "['{name}.js', {{ name: '{name}', path: '/api/{name}', access: 'public', limits: {{ seconds: 1 }},
                  output: {{ type: 'string' }}, async handler({{ fetch, request }}) {{
                    if (request) return 'raw requests are for tests';
                    const url = 'http://127.0.0.1:{port}/'; {body} }} }}],"
            )
        })
        .collect();
    let app = |fetch: &str| {
        module(&format!(
            "export default {{ config: {{ name: 'test', version: '1' {fetch} }}, endpoints: [{endpoints}] }};"
        ))
    };
    let allow = format!(", fetch: {{ allow: [{{ host: '127.0.0.1:{port}', private: true }}] }}");
    // Proxies would get to see everything, and choose the address.
    let dead = "http://127.0.0.1:9";
    let proxies = [
        "HTTP_PROXY",
        "http_proxy",
        "HTTPS_PROXY",
        "ALL_PROXY",
        "all_proxy",
    ];
    let server = Server::start_with(&app(&allow), &[], &proxies.map(|name| (name, dead)));
    for (name, _, expected) in &cases {
        let answer = server.call(name, "");
        assert_eq!(answer.status, 200, "{name}: {}", server.log.lock().unwrap());
        let found: String = serde_json::from_str(&answer.body).unwrap();
        assert_eq!(&found, expected, "{name}");
    }

    // The request ends with the call, and the worker goes on.
    assert_eq!(server.call("hang", "").status, 504);
    let start = Instant::now();
    while requests.lock().unwrap().last().unwrap() != "closed" {
        assert!(start.elapsed() < Duration::from_secs(5), "still open");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(server.call("fails", "").status, 500);
    server.expect_log("fetch failed: \"nonsense\" is not a full address");
    server.expect_log("at async Object.handler");
    assert!(!server.log.lock().unwrap().contains("host:setup"));
    assert!(!server.log.lock().unwrap().contains("replaced"));

    let closed = Server::start(&app(""), &[]);
    assert_eq!(closed.call("text", "").status, 500);
    closed.expect_log("fetch can reach nothing: app.config.ts has no hosts");
}

/// An app with these environment values and endpoints that return text.
fn app_with_env(env: &str, handlers: &[(&str, &str)]) -> Files {
    let endpoints = handlers.iter().map(|(name, body)| {
        format!(
            "['{name}.js', {{ name: '{name}', path: '/api/{name}', access: 'public', output: {{ type: 'string' }},
              async handler({{ crypto, env, log }}) {{ {body} }} }}],"
        )
    });
    let endpoints: String = endpoints.collect();
    module(&format!(
        "export default {{ config: {{ name: 'test', version: '1', env: {env} }}, endpoints: [{endpoints}] }};"
    ))
}

fn text(server: &Server, name: &str) -> String {
    let answer = server.call(name, "");
    assert_eq!(answer.status, 200, "{name}: {}", server.log.lock().unwrap());
    serde_json::from_str(&answer.body).unwrap()
}

#[test]
fn environment_values_reach_only_handlers() {
    let files = app_with_env(
        "{ API_KEY: { secret: true }, PLACE: {} }",
        &[
            (
                "get",
                "return JSON.stringify([env, Object.isFrozen(env), env.constructor === undefined, env.OTHER === undefined])",
            ),
            (
                "log",
                "log('key', { key: env.API_KEY }, env.PLACE); return ''",
            ),
            ("throw", "throw new Error('cannot use ' + env.API_KEY)"),
        ],
    );
    let refused = refusal(&files);
    assert!(refused.contains("not set: API_KEY, PLACE"), "{refused}");
    // `check` and `build` do not need them.
    let bundle = save(&files);
    let output = runtime()
        .arg("describe")
        .arg(bundle.path())
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");

    let values = [
        ("API_KEY", "sk-\"1234\u{e9}"),
        ("PLACE", "here"),
        ("OTHER", "undeclared"),
    ];
    let server = Server::start_with(&files, &[], &values);
    assert_eq!(
        text(&server, "get"),
        r#"[{"API_KEY":"sk-\"1234\u{e9}","PLACE":"here"},true,true,true]"#
            .replace("\\u{e9}", "\u{e9}")
    );
    text(&server, "log");
    server.expect_log("[API_KEY]");
    let answer = server.call("throw", "");
    assert_eq!(answer.status, 500);
    server.expect_log("cannot use [API_KEY]");
    server.expect_log("here");
    assert!(!server.log.lock().unwrap().contains("1234"));
}

#[test]
fn crypto_gives_the_right_results() {
    let server = Server::start(
        &app_with_env(
            "{}",
            &[
                (
                    "hash",
                    "const empty = crypto.sha256(''); const bytes = new Uint8Array([0, 97, 98, 99, 0]).subarray(1, 4);
                     if (crypto.sha256(bytes).toHex() !== crypto.sha256('abc').toHex()) return 'view';
                     if (crypto.sha256(bytes.slice().buffer).toHex() !== crypto.sha256('abc').toHex()) return 'buffer';
                     return [empty.toHex().slice(0, 16), crypto.sha256('abc').toHex().slice(0, 16), crypto.sha512('abc').toHex().slice(0, 16),
                       crypto.sha256('\u{e9}\u{1f600}').toHex().slice(0, 16), crypto.sha256('\\ud800').toHex() === crypto.sha256('\\ufffd').toHex()].join()",
                ),
                (
                    "hmac",
                    "const data = 'what do ya want for nothing?';
                     return crypto.hmacSha256('Jefe', data).toHex().slice(0, 16) + ',' + crypto.hmacSha512('Jefe', data).toHex().slice(0, 16)",
                ),
                (
                    "equal",
                    "return [['a', 'a'], ['a', 'b'], ['a', 'aa'], ['', ''], ['a', new Uint8Array([97])]].map(([a, b]) => crypto.timingSafeEqual(a, b)).join()",
                ),
                (
                    "random",
                    "const ids = new Set(Array.from({ length: 1000 }, crypto.randomUUID));
                     const good = [...ids].every((id) => /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/.test(id));
                     const bytes = crypto.randomBytes(65536);
                     return [ids.size, good, new Set(bytes).size, crypto.randomBytes(0).length].join()",
                ),
                ("bytes", "return crypto.randomBytes(16).toHex()"),
                (
                    "wrong",
                    "const calls = [() => crypto.randomBytes(-1), () => crypto.randomBytes(1.5), () => crypto.randomBytes(65537), () => crypto.randomBytes('a'),
                       () => crypto.sha256(), () => crypto.sha256({}), () => crypto.hmacSha256(undefined, 'a'), () => crypto.hmacSha256('', 'a'),
                       () => crypto.timingSafeEqual(undefined, undefined), () => { crypto.sha256 = 1; }];
                     return calls.map((call) => { try { call(); return 'fine'; } catch (error) { return error.name; } }).join()",
                ),
            ],
        ),
        &[],
    );
    for (name, expected) in [
        // Checked with `shasum`, and RFC 4231 for HMAC.
        (
            "hash",
            "e3b0c44298fc1c14,ba7816bf8f01cfea,ddaf35a193617aba,1184d1f608158eea,true",
        ),
        ("hmac", "5bdcc146bf60754e,164b7a7bfcf819e2"),
        ("equal", "true,false,false,true,true"),
        ("random", "1000,true,256,0"),
        (
            "wrong",
            "RangeError,RangeError,RangeError,RangeError,TypeError,TypeError,TypeError,TypeError,TypeError,TypeError",
        ),
    ] {
        assert_eq!(text(&server, name), expected, "{name}");
    }
    // Each runtime starts from the same snapshot, but not with the same numbers.
    assert_ne!(text(&server, "bytes"), text(&server, "bytes"));
}

#[test]
fn answers_only_its_own_address_and_pages() {
    let mut files = module(
        "const endpoint = { name: 'a', path: '/api/a', access: 'public', handler() { console.log('ran'); } };
         export default { config: { name: 'test', version: '1', browser: { scripts: ['https://cdn.example'] } }, endpoints: [['a.js', endpoint]] };",
    );
    files.insert("client/index.html".into(), "<p>hi".into());
    let server = Server::start_with(&files, &[], &[("PUBLIC_URL", "https://a.example")]);
    let send = |line: &str, headers: &str| {
        let mut stream = TcpStream::connect(&server.address).unwrap();
        let end = "content-length: 0\r\nconnection: close\r\n\r\n";
        write!(stream, "{line} HTTP/1.1\r\n{headers}{end}").unwrap();
        let mut answer = String::new();
        stream.read_to_string(&mut answer).unwrap();
        answer
    };
    let own = "host: a.example\r\n";
    for (line, headers, expected) in [
        ("GET /", own, "200"),
        ("GET /", "host: localhost\r\n", "403"),
        ("GET /", "", "403"),
        ("POST /api/a", "host: evil.example\r\n", "403"),
        (
            "POST /api/a",
            "host: a.example\r\norigin: https://evil.example\r\n",
            "403",
        ),
        (
            "POST /_app/call/a",
            "host: a.example\r\norigin: null\r\n",
            "403",
        ),
        (
            "POST /api/a",
            "host: a.example\r\nsec-fetch-site: cross-site\r\n",
            "403",
        ),
    ] {
        let answer = send(line, headers);
        let status = answer.split(' ').nth(1).unwrap();
        assert_eq!(status, expected, "{line} {headers}: {answer}");
        // Every answer has the rules, also refusals.
        for header in [
            "content-security-policy: default-src 'self'; script-src 'self' 'wasm-unsafe-eval' https://cdn.example; ",
            "x-frame-options: DENY\r\n",
            "x-content-type-options: nosniff\r\n",
            "strict-transport-security: max-age=",
            "permissions-policy: bluetooth=(), camera=(), ",
        ] {
            assert!(answer.contains(header), "{header}: {answer}");
        }
    }
    server.expect_log("The app answers only at https://a.example/.");
    assert!(!server.log.lock().unwrap().contains("ran"));
    assert!(!server.log.lock().unwrap().contains("evil"));
    let answer = send(
        "POST /api/a",
        "host: a.example\r\norigin: https://a.example\r\n",
    );
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");

    let bundle = save(&files);
    let output = runtime()
        .args(["serve", "--port", "0"])
        .arg(bundle.path())
        .env("PUBLIC_URL", "a.example")
        .output()
        .unwrap();
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(
        !output.status.success() && error.contains("PUBLIC_URL must be"),
        "{error}"
    );
}

/// The log belongs to whoever started the program, and can go wrong in its own ways.
#[test]
fn goes_on_when_nobody_reads_the_log() {
    let files = app(&[
        ("fine", "return 1;"),
        ("talks", "log('a'.repeat(200000)); return 1;"),
        // Cannot be stopped from inside, so its worker is killed and replaced.
        (
            "stuck",
            "return Array.prototype.includes.call({ length: 2 ** 53 - 1 }, 1);",
        ),
    ]);
    let bundle = save(&files);
    for is_closed in [true, false] {
        let mut child = runtime()
            .args(["serve", "--port", "0", "--workers", "1"])
            .arg(bundle.path())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        let mut stdout = BufReader::new(child.stdout.take().unwrap());
        stdout.read_line(&mut line).unwrap();
        // Otherwise it stays open, with nobody reading.
        let stderr = child.stderr.take().filter(|_| !is_closed);
        let server = Server {
            address: line.trim().rsplit_once("http://").unwrap().1.into(),
            child,
            log: Arc::default(),
            _bundle: save(&files),
        };
        for _ in 0..2 {
            assert_eq!(server.call("stuck", "").status, 503);
            assert_eq!(server.call("fine", "").body, "1", "{is_closed}");
        }
        // Far more than the system and the server keep for a reader.
        for _ in 0..120 {
            assert_eq!(server.call("talks", "").body, "1", "{is_closed}");
        }
        let id = server.child.id().to_string();
        let start = Instant::now();
        assert!(Command::new("kill").arg(&id).status().unwrap().success());
        let mut server = server;
        assert!(server.child.wait().unwrap().success());
        assert!(
            start.elapsed() < Duration::from_secs(3),
            "{:?}",
            start.elapsed()
        );
        drop(stderr);
    }
}

#[test]
fn bodies_must_arrive_complete_and_fit() {
    let fields = "input: { type: 'string' }, output: { type: 'string' }, limits: { bodyKB: 100 }";
    let server = Server::start(&app_with(&[("a", fields, "return input;")]), &[]);
    let send = |head: &str, body: &str, is_cut_off: bool| {
        let mut stream = TcpStream::connect(&server.address).unwrap();
        let json = "content-type: application/json\r\nconnection: close";
        let _ = write!(
            stream,
            "POST /api/a HTTP/1.1\r\nhost: localhost\r\n{json}\r\n{head}\r\n\r\n{body}"
        );
        if is_cut_off {
            stream.shutdown(std::net::Shutdown::Write).unwrap();
        }
        let mut answer = Vec::new();
        let _ = stream.read_to_end(&mut answer);
        String::from_utf8(answer).unwrap()
    };
    let chunked = "transfer-encoding: chunked";
    let large = format!("{:x}\r\n{}\r\n0\r\n\r\n", 200_000, "a".repeat(200_000));
    for (head, body, expected) in [
        ("content-length: 3", "\"a\"", "200"),
        (chunked, "3\r\n\"a\"\r\n0\r\n\r\n", "200"),
        // The client still sends when it is refused.
        ("content-length: 5000000", &"a".repeat(5_000_000), "413"),
        // Refused for what it says, before anything arrives.
        ("content-length: 200000", "", "413"),
        (chunked, &large, "413"),
    ] {
        let answer = send(head, body, false);
        let status = answer.split(' ').nth(1).unwrap_or_default();
        assert_eq!(status, expected, "{head}: {answer}");
    }
    // Nobody is left to get an answer, and the handler must not run.
    send("content-length: 10", "\"a\"", true);
    send(chunked, "3\r\n\"a", true);
    assert_eq!(server.call("a", "\"b\"").body, "\"b\"");
}

#[test]
fn each_client_has_its_own_limit() {
    let output = "output: { type: 'number' }";
    let few = format!("{output}, limits: {{ perMinute: 3 }}");
    let files = app_with(&[("a", &few, "return 1;"), ("b", output, "return 1;")]);
    let json = "content-type: application/json\r\n";
    let call = |server: &Server, name: &str, headers: &str| {
        server.send(
            &format!("POST /api/{name}"),
            &format!("{json}{headers}"),
            "",
        )
    };
    let statuses = |server: &Server, headers: &str| -> Vec<u16> {
        (0..5).map(|_| call(server, "a", headers).status).collect()
    };
    let limited = [200, 200, 200, 429, 429];

    // Nothing in between: this computer is the client.
    let server = Server::start(&files, &["--workers", "1"]);
    assert_eq!(statuses(&server, ""), limited);
    let refused = server.send("POST /_app/call/a", json, "");
    assert_eq!(refused.status, 429);
    let wait: u64 = refused.header("retry-after").unwrap().parse().unwrap();
    assert!((1..=20).contains(&wait), "{wait}");
    assert!(refused.body.contains("too_many"), "{}", refused.body);
    // Too large as well, but that is not even looked at.
    let large = "x".repeat(2_000_000);
    assert_eq!(server.call("a", &large).status, 429);
    assert_eq!(call(&server, "b", "").status, 200);
    server.expect_log("a refused a client that called more than 3 times a minute");
    let log = server.log.lock().unwrap().clone();
    assert_eq!(log.matches("refused a client").count(), 1, "{log}");

    // Behind a proxy on this computer.
    let public = ("PUBLIC_URL", "http://localhost");
    let server = Server::start_with(&files, &["--workers", "1"], &[public]);
    let from = |ip: &str| format!("x-forwarded-for: {ip}\r\n");
    assert_eq!(statuses(&server, &from("1.1.1.1")), limited);
    assert_eq!(statuses(&server, &from("1.1.1.2")), limited);
    assert_eq!(statuses(&server, &from("9.9.9.9, 1.1.1.2")), [429; 5]);
    assert_eq!(statuses(&server, &from("1.1.1.1, 10.0.0.5")), limited);
    // One that says nothing must not make all visitors share a limit.
    assert_eq!(statuses(&server, ""), [200; 5]);
    server.expect_log("It must set the X-Forwarded-For header");

    let proxies = ("TRUSTED_PROXIES", "10.0.0.0/8");
    let server = Server::start_with(&files, &["--workers", "1"], &[public, proxies]);
    assert_eq!(statuses(&server, &from("1.1.1.1, 10.0.0.5")), limited);
    assert_eq!(statuses(&server, &from("1.1.1.2, 10.0.0.5")), limited);
}

#[test]
fn sends_packed_files_and_parts() {
    let mut files = app(&[]);
    for (path, text) in [
        ("client/index.html", "0123456789"),
        ("client-br/index.html", "brotli"),
        ("client-gz/index.html", "gzip"),
        ("client/a.mp4", "0123456789"),
    ] {
        files.insert(path.into(), text.into());
    }
    let server = Server::start(&files, &[]);
    let get = |headers: &str| server.send("GET /", headers, "");
    let tag = |answer: &Answer| answer.header("etag").unwrap().to_string();

    let plain = get("");
    assert_eq!(plain.body, "0123456789");
    assert_eq!(plain.header("vary"), Some("accept-encoding"));
    assert_eq!(plain.header("content-encoding"), None);
    let brotli = get("accept-encoding: gzip, deflate, br\r\n");
    assert_eq!(brotli.body, "brotli");
    assert_eq!(brotli.header("content-encoding"), Some("br"));
    assert_eq!(brotli.header("vary"), Some("accept-encoding"));
    assert_eq!(
        brotli.header("content-type"),
        Some("text/html; charset=utf-8")
    );
    let gzip = get("accept-encoding: gzip\r\n");
    assert_eq!(gzip.body, "gzip");
    assert!(tag(&plain) != tag(&brotli) && tag(&brotli) != tag(&gzip));
    let known = format!("accept-encoding: br\r\nif-none-match: {}\r\n", tag(&brotli));
    assert_eq!(get(&known).status, 304);
    let other = format!("if-none-match: {}\r\n", tag(&brotli));
    assert_eq!(get(&other).body, "0123456789");
    assert_eq!(server.get("/a.mp4").header("vary"), None);
    assert_eq!(server.get("/a.mp4").header("accept-ranges"), Some("bytes"));
    for path in ["/client-br/index.html", "/../client-br/index.html"] {
        assert_eq!(server.get(path).status, 404);
    }

    // As Safari asks before it plays a video.
    let part = server.send("GET /a.mp4", "range: bytes=0-1\r\n", "");
    assert_eq!((part.status, part.body.as_str()), (206, "01"));
    assert_eq!(part.header("content-range"), Some("bytes 0-1/10"));
    assert_eq!(part.header("content-length"), Some("2"));
    let outside = server.send("GET /a.mp4", "range: bytes=10-\r\n", "");
    assert_eq!((outside.status, outside.body.as_str()), (416, ""));
    assert_eq!(outside.header("content-range"), Some("bytes */10"));
    let head = server.send("HEAD /a.mp4", "range: bytes=0-1\r\n", "");
    assert_eq!(
        (head.status, head.header("content-length")),
        (200, Some("10"))
    );
    // Parts are of the file itself, and only while it is the same.
    let rest = "accept-encoding: br\r\nrange: bytes=8-\r\n";
    assert_eq!(get(rest).body, "89");
    let same = format!("{rest}if-range: {}\r\n", tag(&plain));
    assert_eq!((get(&same).status, get(&same).body.as_str()), (206, "89"));
    let changed = format!("{rest}if-range: {}\r\n", tag(&brotli));
    let all = get(&changed);
    assert_eq!((all.status, all.body.as_str()), (200, "0123456789"));
    let known = format!("{rest}if-none-match: {}\r\n", tag(&plain));
    let known = get(&known);
    assert_eq!((known.status, known.header("content-range")), (304, None));
}

#[test]
fn pages_have_the_public_values() {
    let mut files = app_with_env(
        "{ PLACE: { public: true }, MODE: {}, API_KEY: { secret: true } }",
        &[],
    );
    for (path, text) in [
        ("client/index.html", "<head></head>"),
        ("client-br/index.html", "old"),
        ("client-gz/index.html", "old"),
        ("client/a/b.html", "<p>"),
        ("client/a.js", "<head></head>"),
    ] {
        files.insert(path.into(), text.into());
    }
    let start = |place: &str| {
        let values = [("PLACE", place), ("MODE", "mode"), ("API_KEY", "a secret")];
        Server::start_with(&files, &[], &values)
    };
    let server = start("</script>\u{e9}");
    let element = |value: &str| {
        format!(
            "<script type=\"application/json\" id=\"loyal-server-env\">{{\"PLACE\":\"{value}\"}}</script>"
        )
    };
    let escaped = element("\\u003c/script>\\u00e9");
    let page = server.get("/");
    assert_eq!(page.body, format!("<head>{escaped}</head>"));
    assert_eq!(server.get("/a/b.html").body, format!("<p>{escaped}"));
    assert_eq!(server.get("/a.js").body, "<head></head>");

    // The packed copies belong to the new page, and all change with the values.
    let gzip = |server: &Server| {
        let mut stream = TcpStream::connect(&server.address).unwrap();
        let head = "GET / HTTP/1.1\r\nhost: localhost\r\naccept-encoding: gzip\r\nconnection: close\r\n\r\n";
        stream.write_all(head.as_bytes()).unwrap();
        let mut answer = Vec::new();
        stream.read_to_end(&mut answer).unwrap();
        let end = answer
            .windows(4)
            .position(|end| end == b"\r\n\r\n")
            .unwrap();
        let mut page = String::new();
        let mut reader = flate2::read::GzDecoder::new(&answer[end + 4..]);
        reader.read_to_string(&mut page).unwrap();
        page
    };
    assert_eq!(gzip(&server), page.body);
    let other = start("there");
    assert_eq!(gzip(&other), format!("<head>{}</head>", element("there")));
    let tag = page.header("etag").unwrap();
    let known = format!("if-none-match: {tag}\r\n");
    assert_eq!(server.send("GET /", &known, "").status, 304);
    assert_eq!(other.send("GET /", &known, "").status, 200);
    // The same, but for the ID of the request and the time.
    let head = |answer: Answer| {
        let lines = answer
            .head
            .lines()
            .filter(|line| !line.starts_with("x-request-id:") && !line.starts_with("date:"));
        lines.collect::<Vec<_>>().join("\n")
    };
    assert_eq!(head(start("there").get("/")), head(other.get("/")));
}

#[test]
fn says_whether_it_works() {
    // Deleting the program keeps it from starting more workers, but only on macOS.
    let folder = tempfile::TempDir::new().unwrap();
    let program = folder.path().join("program");
    std::fs::copy(RUNTIME, &program).unwrap();
    let bundle = save(&app(&[("a", "return 1;")]));
    let mut child = Command::new(&program)
        .args(["serve", "--port", "0", "--workers", "2"])
        .arg(bundle.path())
        .env("PUBLIC_URL", "https://a.example")
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut line = String::new();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    stdout.read_line(&mut line).unwrap();
    let server = Server {
        address: line.trim().rsplit_once("http://").unwrap().1.into(),
        child,
        log: Arc::default(),
        _bundle: bundle,
    };
    // Not at the public address, as a container's host would ask.
    assert_eq!(server.get("/").status, 403);
    for path in ["/_app/health", "/_app/ready"] {
        let answer = server.get(path);
        assert_eq!(
            (answer.status, answer.body.as_str()),
            (200, "{\"ok\":true}")
        );
        assert_eq!(answer.header("cache-control"), Some("no-store"));
        assert_eq!(server.send(&format!("POST {path}"), "", "").status, 405);
    }
    let kill_workers = || {
        let id = server.child.id().to_string();
        let _ = Command::new("pkill").args(["-9", "-P", &id]).status();
    };
    // Replaced so fast that nobody who watches needs to know.
    kill_workers();
    assert_eq!(server.get("/_app/ready").status, 200);
    if cfg!(target_os = "macos") {
        std::fs::remove_file(&program).unwrap();
        kill_workers();
        std::thread::sleep(Duration::from_millis(200));
        kill_workers();
        assert_eq!(server.get("/_app/ready").status, 503);
        assert_eq!(server.get("/_app/health").status, 200);
    }
}

/// Runs a command that ends by itself. Returns whether it succeeded, and all
/// that it printed.
fn run(command: &str, files: &Files, data: Option<&Path>, port: &str) -> (bool, String) {
    let bundle = save(files);
    let mut program = runtime();
    program.arg(command).arg(bundle.path());
    if command == "serve" {
        program.args(["--port", port]);
    }
    if let Some(data) = data {
        program.env("DATA_DIR", data);
    }
    let output = program.output().unwrap();
    let text = [output.stdout, output.stderr].concat();
    (output.status.success(), String::from_utf8(text).unwrap())
}

#[test]
fn migrations_run_before_the_app_does() {
    let version = |migrations: &[(&str, &str)]| {
        let mut files = app(&[("a", "return 1;")]);
        for (name, sql) in migrations {
            files.insert(format!("migrations/{name}.sql"), (*sql).into());
        }
        files
    };
    let first = ("20260101000000_first", "CREATE TABLE a (b TEXT) STRICT;");
    let safe = (
        "20260102000000_safe",
        "-- rollback: safe\nALTER TABLE a ADD COLUMN c TEXT;",
    );
    let last = ("20260103000000_last", "ALTER TABLE a DROP COLUMN b;");
    let (one, two) = (version(&[first]), version(&[first, safe]));
    let folder = TempDir::new().unwrap();
    let data = folder.path().join("data");
    let path = data.to_str().unwrap();
    let start = |files: &Files| Server::start_with(files, &[], &[("DATA_DIR", path)]);

    for command in ["serve", "check"] {
        let (is_ok, text) = run(command, &one, None, "0");
        assert!(!is_ok && text.contains("set DATA_DIR"), "{command}: {text}");
    }
    let (is_ok, text) = run("check", &one, Some(&data), "0");
    let expected = "New migrations: 1\n          20260101000000_first.sql\n";
    assert!(is_ok && text.ends_with(expected), "{text}");
    assert!(!data.exists());

    let server = start(&one);
    server.expect_log("running the migration 20260101000000_first.sql");
    server.expect_log("up to date. New migrations: 1");
    assert_eq!(server.call("a", "").body, "1");
    // While that one runs, others can look but not use the folder.
    let (is_ok, text) = run("check", &two, Some(&data), "0");
    assert!(
        is_ok && text.contains("will still work afterwards"),
        "{text}"
    );
    let (is_ok, text) = run("check", &version(&[first, last]), Some(&data), "0");
    assert!(is_ok && text.contains("will NOT work afterwards"), "{text}");
    let (is_ok, text) = run("serve", &two, Some(&data), "0");
    assert!(
        !is_ok && text.contains("another server is using it"),
        "{text}"
    );
    drop(server);

    // This would work, but nobody could reach the app.
    let taken = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = taken.local_addr().unwrap().port().to_string();
    let (is_ok, text) = run("serve", &two, Some(&data), &port);
    assert!(!is_ok && text.contains("cannot listen"), "{text}");
    assert!(!text.contains("running"), "{text}");
    // That one passes, so systemd tries again.
    let bundle = save(&two);
    let busy = runtime()
        .args(["serve", "--port", &port])
        .arg(bundle.path())
        .env("DATA_DIR", &data)
        .output()
        .unwrap();
    assert_eq!(busy.status.code(), Some(1));

    let broken = version(&[
        first,
        safe,
        ("20260103000000_bad", "SELECT 1;\nDROP TABLE z;"),
    ]);
    let (is_ok, text) = run("serve", &broken, Some(&data), "0");
    let expected = "migrations/20260103000000_bad.sql:2:1: no such table: z";
    assert!(!is_ok && text.contains(expected), "{text}");
    let (_, text) = run("check", &two, Some(&data), "0");
    assert!(
        text.contains("\n  ok    sandbox: the app's code cannot open files, use the network or start programs\n"),
        "{text}"
    );
    assert!(
        text.contains("New migrations: 1"),
        "the safe one is undone too: {text}"
    );

    // Back and forth, until the old version cannot work any more.
    let server = start(&two);
    server.expect_log("up to date. New migrations: 1");
    drop(server);
    assert_eq!(start(&one).call("a", "").body, "1");
    drop(start(&version(&[first, safe, last])));
    for command in ["serve", "check"] {
        let (is_ok, text) = run(command, &two, Some(&data), "0");
        let expected = "does not work with: 20260103000000_last.sql";
        assert!(!is_ok && text.contains(expected), "{command}: {text}");
    }
    // Starting again would not help, so systemd is told not to.
    let bundle = save(&two);
    let refused = runtime()
        .args(["serve", "--port", "0"])
        .arg(bundle.path())
        .env("DATA_DIR", &data)
        .output()
        .unwrap();
    assert_eq!(refused.status.code(), Some(78));
}

#[test]
fn a_server_killed_during_a_migration_leaves_no_half_of_it() {
    let slow = "CREATE TABLE a (b INTEGER) STRICT;
        INSERT INTO a WITH RECURSIVE n (i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n)
            SELECT i FROM n LIMIT 1000000000;";
    let mut files = app(&[("a", "return 1;")]);
    let name = "migrations/20260101000000_a.sql";
    files.insert(name.into(), slow.into());
    let (bundle, data) = (save(&files), TempDir::new().unwrap());
    let mut child = runtime()
        .args(["serve", "--port", "0"])
        .arg(bundle.path())
        .env("DATA_DIR", data.path())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // Wait until it has written more than fits in memory.
    let written = || std::fs::metadata(data.path().join("app.db-wal")).map_or(0, |file| file.len());
    let start = Instant::now();
    while written() < 10_000_000 {
        assert!(start.elapsed() < Duration::from_secs(30));
        std::thread::sleep(Duration::from_millis(10));
    }
    child.kill().unwrap();
    child.wait().unwrap();

    // Fails if the table is there already.
    files.insert(name.into(), "CREATE TABLE a (b TEXT) STRICT;".into());
    let path = data.path().to_str().unwrap();
    let server = Server::start_with(&files, &[], &[("DATA_DIR", path)]);
    assert_eq!(server.call("a", "").body, "1");
}

/// Each endpoint is a name, its `db` and the body of its handler.
fn app_with_data(endpoints: &[(&str, &str, &str)]) -> Files {
    let project = TempDir::new().unwrap();
    let save = |name: &str, text: &str| {
        let path = project.path().join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    save(
        "app.config.ts",
        "export default { name: 'test', version: '1', features: { gate: 'Opens the gate' } };",
    );
    save(
        "migrations/20260101000000_a.sql",
        "CREATE TABLE a (id INTEGER PRIMARY KEY, name TEXT UNIQUE, data BLOB, size REAL) STRICT;
         CREATE TABLE secrets (secret TEXT) STRICT;
         INSERT INTO secrets VALUES ('hunter2');
         CREATE TABLE counter (n INTEGER) STRICT;
         INSERT INTO counter VALUES (0);",
    );
    for (name, db, body) in endpoints {
        let text = format!(
            "import {{ schema, sql }} from 'loyal-server';
export default {{ name: '{name}', path: '/api/{name}', access: 'public', {db}
  limits: {{ seconds: 2, perMinute: 1000000 }}, input: schema.record(schema.string()), output: schema.string(),
  handler: async ({{ db, input, features }}) => {{
{body}
  }} }};"
        );
        save(&format!("endpoints/{name}.ts"), &text);
    }
    build(project.path())
}

#[test]
fn stats_add_up_calls_waits_and_memory() {
    let data = TempDir::new().unwrap();
    let path = data.path().to_str().unwrap();
    let files = app_with_data(&[
        (
            "add",
            "db: { write: ['counter'] },",
            "await db.run(sql`UPDATE counter SET n = n + 1`); return 'ok';",
        ),
        (
            "read",
            "db: { read: ['counter'] },",
            "await db.all(sql`SELECT n FROM counter`); return 'ok';",
        ),
    ]);
    let server = Server::start_with(&files, &[], &[("DATA_DIR", path)]);
    let json = "content-type: application/json\r\n";
    let mut last = None;
    for _ in 0..20 {
        let answer = server.send("POST /api/add", json, "{}");
        assert_eq!(answer.status, 200, "{}", answer.body);
        last = Some(answer);
    }
    assert_eq!(server.send("POST /api/read", json, "{}").status, 200);
    assert_eq!(server.send("POST /api/read", json, "[]").status, 400);
    assert_eq!(server.get("/missing.js").status, 404);
    let id = last.unwrap().header("x-request-id").unwrap().to_string();

    let one = logs(data.path(), &["--request", &id, "--json"], &id);
    let one: serde_json::Value = serde_json::from_str(one.trim()).unwrap();
    assert!(one["writingMs"].as_f64().unwrap() > 0.0, "{one}");
    assert!(one["waitedMs"].as_f64().is_some(), "{one}");
    assert!(one["memoryBytes"].as_i64().unwrap() > 100_000, "{one}");

    // Summaries are written every few seconds.
    let start = Instant::now();
    let rows = loop {
        let output = runtime()
            .args(["stats", "--json", "--since", "10m"])
            .env("DATA_DIR", data.path())
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let text = String::from_utf8(output.stdout).unwrap();
        let rows: Vec<serde_json::Value> = text
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        if rows.len() >= 3 {
            break rows;
        }
        assert!(start.elapsed() < Duration::from_secs(20), "{text}");
        std::thread::sleep(Duration::from_millis(200));
    };
    let find = |name: &str| rows.iter().find(|row| row["name"] == name).unwrap().clone();
    let add = find("add");
    assert_eq!(
        (add["calls"].as_i64(), add["errors"].as_i64()),
        (Some(20), Some(0))
    );
    assert!(
        add["p50Ms"].as_f64().unwrap() <= add["p99Ms"].as_f64().unwrap(),
        "{add}"
    );
    assert!(add["writingMs"].as_f64().unwrap() > 0.0, "{add}");
    let read = find("read");
    assert_eq!(
        (read["calls"].as_i64(), read["refused"].as_i64()),
        (Some(2), Some(1))
    );
    assert_eq!(read["writingMs"].as_f64(), Some(0.0));
    let files = rows.iter().find(|row| row["kind"] == "file").unwrap();
    assert_eq!(files["refused"].as_i64(), Some(1));

    let output = runtime()
        .arg("stats")
        .env("DATA_DIR", data.path())
        .output()
        .unwrap();
    let table = String::from_utf8(output.stdout).unwrap();
    assert!(
        table
            .lines()
            .next()
            .unwrap()
            .contains("calls  errors  refused"),
        "{table}"
    );
    assert!(table.contains("\nadd "), "{table}");
    assert!(table.contains("(files)"), "{table}");
}

#[test]
fn endpoints_use_the_database() {
    let write = "db: { write: ['a'] },";
    let files = app_with_data(&[
        (
            "values",
            write,
            r#"const bytes = new Uint8Array([0, 255, 128]);
    const name = "it's \"é\" \u0000 😀; DROP TABLE a";
    const one = await db.run(sql`INSERT INTO a (name, data, size) VALUES (${name}, ${bytes}, ${0.1})`);
    const found = await db.first(sql`SELECT * FROM a WHERE name = ${name} AND ${true} = 1 AND ${null} IS NULL`);
    const none = await db.first(sql`SELECT * FROM a WHERE id = ${99}`);
    const isSame = found.data instanceof Uint8Array && found.data.toHex() === "00ff80" && found.name === name;
    return JSON.stringify([one, isSame, found.size, none, await db.run(sql`DELETE FROM a`)]);"#,
        ),
        (
            "parts",
            write,
            r#"const some = sql`name IN (${"x"}, ${"z"})`;
    const order = sql.name('na"me');
    const results = await db.batch([
      sql`INSERT INTO a (name) VALUES ('x'), ('y'), ('z')`,
      sql`SELECT name AS ${order} FROM a WHERE ${some} AND id > ${0} ORDER BY ${order} DESC`,
      sql.text("SELECT ? AS n, '\\_' AS raw", [5]),
      sql`SELECT '\_' AS raw`,
      sql`DELETE FROM a`,
    ]);
    return JSON.stringify(results) + JSON.stringify(await db.batch([]));"#,
        ),
        (
            "wrong",
            write,
            r#"const text = async (run) => { try { return String(await run()); } catch (error) { return `${error.name}: ${error.code ?? ""} ${error.message}`; } };
    return JSON.stringify([
      await text(() => db.all("SELECT 1")),
      await text(() => db.all({ text: "SELECT 1", values: [] })),
      await text(() => db.all(input)),
      await text(() => db.all(sql`SELECT ${undefined}`)),
      await text(() => db.all(sql`SELECT ${NaN}`)),
      await text(() => db.all(sql`SELECT ${[1]}`)),
      await text(() => db.all(sql`SELECT ${new Date()}`)),
      await text(() => db.all(sql`SELECT ${5n}`)),
      await text(() => db.batch([sql`INSERT INTO a (name) VALUES ('q')`, sql`INSERT INTO a (name) VALUES ('q')`])),
      await text(() => db.all(sql`SELECT * FROM a`)),
      await text(() => db.all(sql`SELECT * FROM secrets`)),
    ]);"#,
        ),
        // The error has to name this line, though nothing waits for it here.
        (
            "returns",
            write,
            "    return db.first(sql`SELECT nam FROM a`);",
        ),
        ("none", "", "return String(await db.all(sql`SELECT 1`));"),
        (
            "slow",
            "db: {},",
            "return String(await db.first(sql`WITH RECURSIVE n (i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n) SELECT count(*) FROM n`));",
        ),
        (
            "large",
            "db: {},",
            "const { a } = await db.first(sql`SELECT hex(zeroblob(3000000)) AS a`); return String(a.length);",
        ),
        (
            "count",
            "db: { write: ['counter'] },",
            "return String((await db.first(sql`UPDATE counter SET n = n + 1 RETURNING n`)).n);",
        ),
    ]);
    let data = TempDir::new().unwrap();
    let path = data.path().to_str().unwrap();
    let start = || Server::start_with(&files, &[], &[("DATA_DIR", path)]);
    let server = start();
    let call = |name: &str| {
        let answer = server.call(name, r#"{"text":"SELECT 1","values":""}"#);
        let text = serde_json::from_str::<serde_json::Value>(&answer.body).unwrap();
        let text = text
            .as_str()
            .unwrap_or_else(|| panic!("{}\n{}", answer.body, server.log.lock().unwrap()));
        text.to_string()
    };
    let parsed = |name: &str| serde_json::from_str::<serde_json::Value>(&call(name)).unwrap();
    assert_eq!(call("values"), "[1,true,0.1,null,1]");
    let expected =
        r#"[[],[{"na\"me":"z"},{"na\"me":"x"}],[{"n":5,"raw":"\\_"}],[{"raw":"\\_"}],[]][]"#;
    assert_eq!(call("parts"), expected);

    let wrong = parsed("wrong");
    let wrong: Vec<_> = (wrong.as_array().unwrap().iter())
        .map(|text| text.as_str().unwrap())
        .collect();
    for text in &wrong[..3] {
        assert!(
            text.contains("queries must be made with sql`...`"),
            "{text}"
        );
    }
    for (text, expected) in wrong[3..].iter().zip([
        "TypeError:  a value in the query is undefined",
        "TypeError:  a query cannot contain NaN",
        "TypeError:  a query can contain text",
        "TypeError:  a query cannot contain a Date",
        "TypeError:  a query cannot contain a bigint",
        "DatabaseError: unique UNIQUE constraint failed: a.name",
        "",
        "DatabaseError: other this endpoint cannot read \"secrets\"",
    ]) {
        assert!(text.starts_with(expected), "{text}");
        assert_eq!(text.is_empty(), expected.is_empty(), "{text}");
    }
    assert_eq!(server.call("returns", "{}").status, 500);
    server.expect_log("returns: failed: DatabaseError: no such column: nam");
    server.expect_log("endpoints/returns.ts:5:15");
    assert_eq!(server.call("none", "{}").status, 500);
    server.expect_log("this endpoint has no \"db\"");
    assert_eq!(server.call("slow", "{}").status, 504);
    assert_eq!(call("large"), "6000000");

    let numbers: Vec<u32> = std::thread::scope(|scope| {
        let callers = (0..8).map(|_| scope.spawn(|| (0..25).map(|_| call("count")).collect()));
        let callers: Vec<_> = callers.collect();
        let numbers = callers.into_iter().flat_map(|one| {
            let numbers: Vec<String> = one.join().unwrap();
            numbers
        });
        numbers.map(|number| number.parse().unwrap()).collect()
    });
    let different: std::collections::BTreeSet<_> = numbers.iter().collect();
    assert_eq!((different.len(), numbers.iter().max()), (200, Some(&200)));
    // Killed, so nothing has been tidied up.
    drop(server);
    assert_eq!(start().call("count", "{}").body, "\"201\"");

    let files = app_with_data(&[("a", "db: { read: ['b'] },", "return '';")]);
    let (is_ok, text) = run("serve", &files, Some(data.path()), "0");
    let expected = "endpoints/a.ts: db.read: no migration makes a table called \"b\"";
    assert!(!is_ok && text.contains(expected), "{text}");
}

#[test]
fn transactions_are_done_or_undone() {
    let write = "db: { write: ['counter', 'a'] },";
    let reused = "reuse: true, db: { write: ['counter'] },";
    let files = app_with_data(&[
        (
            "count",
            write,
            "    return await db.transaction(async (tx) => {
      const { n } = await tx.first(sql`SELECT n FROM counter`);
      const next = n + 1.5;
      await tx.run(sql`UPDATE counter SET n = ${next - 0.5}`);
      return String(n + 1);
    });",
        ),
        (
            "read",
            write,
            "return String((await db.first(sql`SELECT n FROM counter`)).n);",
        ),
        (
            "reads",
            "db: { read: ['counter'] },",
            "await db.transaction((tx) => tx.all(sql`SELECT 1`)); return '';",
        ),
        (
            "none",
            "",
            "await db.transaction(async () => {}); return '';",
        ),
        (
            "wrong",
            write,
            r#"    const add = sql`UPDATE counter SET n = n + 1000`;
    const text = async (run) => { try { return String(await run()); } catch (error) { return `${error.name}: ${error.message}`; } };
    let late;
    const results = [
      await text(() => db.transaction(async (tx) => { await tx.run(add); throw new Error("mine"); })),
      await text(() => db.transaction(async (tx) => { await tx.run(add); await db.run(add); })),
      await text(() => db.transaction(async (tx) => { await tx.run(add); await db.transaction(async () => {}); })),
      await text(() => db.transaction(async (tx) => { await tx.run(add); tx.run(add); })),
      await text(() => db.transaction(async (tx) => { await tx.run(add); await tx.run(sql`UPDATE secrets SET secret = ''`); })),
      await text(() => db.transaction(async (tx) => { late = tx; })),
      await text(() => late.run(add)),
      await text(() => db.transaction()),
      await text(() => db.transaction(async (tx) => { await tx.run(add); for (const end = Date.now() + 1100; Date.now() < end;); await tx.run(add); })),
      // A failed step is undone alone.
      await text(() => db.transaction(async (tx) => {
        await Promise.all([tx.run(sql`INSERT INTO a (name) VALUES ('x')`), tx.run(sql`UPDATE a SET name = 'y'`)]);
        const failed = await text(() => tx.batch([sql`DELETE FROM a`, sql`SELECT missing`]));
        return failed.slice(0, 13) + (await tx.first(sql`SELECT name FROM a`)).name;
      })),
    ];
    return JSON.stringify(results);"#,
        ),
        // Leaves one open, with a runtime that the next call gets too.
        (
            "leaves",
            reused,
            "db.transaction(async () => { await new Promise(() => {}); }); return '';",
        ),
        (
            "abandons",
            write,
            "db.transaction(async (tx) => { await tx.run(sql`UPDATE counter SET n = 5000`); await new Promise(() => {}); }); await db.all(sql`SELECT 1`).catch(() => {}); while (Math.random() >= 0) await null; return '';",
        ),
    ]);
    let data = TempDir::new().unwrap();
    let path = data.path().to_str().unwrap();
    let server = Server::start_with(&files, &[], &[("DATA_DIR", path)]);
    let text = |name: &str| {
        let answer = server.call(name, "{}");
        let text = serde_json::from_str::<String>(&answer.body);
        text.unwrap_or_else(|_| panic!("{}\n{}", answer.body, server.log.lock().unwrap()))
    };
    let wrong: Vec<String> = serde_json::from_str(&text("wrong")).unwrap();
    for (text, expected) in wrong.iter().zip([
        "Error: mine",
        "Error: db cannot be used during a transaction",
        "Error: another transaction cannot be used",
        "Error: the transaction was undone, because",
        "DatabaseError: this endpoint cannot",
        "undefined",
        "Error: the transaction is over",
        "TypeError: a transaction needs a function",
        "DatabaseError: the transaction is over, and has changed nothing",
        "DatabaseErrory",
    ]) {
        assert!(text.starts_with(expected), "{expected}: {text}");
    }
    assert_eq!(wrong.len(), 10);
    assert_eq!(text("read"), "0");
    assert_eq!(server.call("none", "{}").status, 500);
    server.expect_log("this endpoint has no \"db\"");
    assert_eq!(server.call("reads", "{}").status, 500);
    server.expect_log("has nothing under \"db.write\"");
    for _ in 0..5 {
        assert_eq!(text("leaves"), "");
    }
    assert_eq!(server.call("abandons", "{}").status, 504);
    assert_eq!(text("read"), "0");

    // None of them writes over what another has read.
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| (0..25).for_each(|_| drop(text("count"))));
        }
    });
    assert_eq!(text("read"), "200");
}

/// Whether the call went well, if the server can be gone at any moment.
fn is_answered(address: &str, name: &str, id: &str) -> bool {
    let body = format!(r#"{{"name":"{id}"}}"#);
    let length = body.len();
    let ask = || -> std::io::Result<String> {
        let mut stream = TcpStream::connect(address)?;
        write!(
            stream,
            "POST /api/{name} HTTP/1.1\r\nhost: localhost\r\nconnection: close\r\ncontent-type: application/json\r\ncontent-length: {length}\r\n\r\n{body}"
        )?;
        let mut answer = String::new();
        stream.read_to_string(&mut answer)?;
        Ok(answer)
    };
    let answer = ask().unwrap_or_default();
    assert!(answer.is_empty() || answer.contains(" 200 "), "{answer}");
    answer.ends_with("\"\"")
}

/// What was answered must be there, and nothing must be there by half.
#[test]
fn a_server_killed_during_writes_loses_nothing_it_has_answered() {
    let write = "db: { write: ['a', 'counter'] },";
    let files = app_with_data(&[
        (
            "one",
            write,
            "await db.run(sql`INSERT INTO a (name) VALUES (${input.name})`); return '';",
        ),
        (
            "two",
            write,
            "await db.transaction(async (tx) => {
      await tx.run(sql`INSERT INTO a (name) VALUES (${input.name})`);
      await tx.run(sql`INSERT INTO a (name) VALUES (${input.name + '+'})`);
    }); return '';",
        ),
        (
            "all",
            "db: { read: ['a'] },",
            "return JSON.stringify((await db.all(sql`SELECT name FROM a`)).map((row) => row.name));",
        ),
    ]);
    let data = TempDir::new().unwrap();
    let path = data.path().to_str().unwrap();
    for round in 0..3 {
        let mut server = Server::start_with(&files, &[], &[("DATA_DIR", path)]);
        let answered = std::sync::Mutex::new(Vec::new());
        let address = server.address.clone();
        std::thread::scope(|scope| {
            for client in 0..16 {
                let (answered, address) = (&answered, &address);
                scope.spawn(move || {
                    let name = if client % 2 == 0 { "one" } else { "two" };
                    for number in 0.. {
                        let id = format!("{name}-{round}-{client}-{number}");
                        if !is_answered(address, name, &id) {
                            return;
                        }
                        answered.lock().unwrap().push(id);
                    }
                });
            }
            std::thread::sleep(Duration::from_millis(700 + round * 130));
            server.child.kill().unwrap();
            // Clients can see its socket close before it lets go of the data
            // folder. systemd waits too.
            server.child.wait().unwrap();
        });
        let server = Server::start_with(&files, &[], &[("DATA_DIR", path)]);
        let body = server.call("all", "{}").body;
        let names: String = serde_json::from_str(&body).unwrap();
        let names: std::collections::HashSet<String> = serde_json::from_str(&names).unwrap();
        let answered = answered.into_inner().unwrap();
        assert!(answered.len() > 20, "{}", answered.len());
        for id in &answered {
            assert!(names.contains(id), "{id} is lost");
        }
        for id in names.iter().filter(|id| id.starts_with("two")) {
            let other = match id.strip_suffix('+') {
                Some(id) => id.to_string(),
                None => format!("{id}+"),
            };
            assert!(names.contains(&other), "{id} is there by half");
        }
    }
}

/// Runs `snapshot` with these arguments, and types `input`.
fn snapshot(arguments: &[&str], data: &Path, input: &str) -> (bool, String) {
    let mut child = runtime()
        .arg("snapshot")
        .args(arguments)
        .env("DATA_DIR", data)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // It can end without reading this.
    let _ = child.stdin.take().unwrap().write_all(input.as_bytes());
    let output = child.wait_with_output().unwrap();
    let text = [output.stdout, output.stderr].concat();
    (output.status.success(), String::from_utf8(text).unwrap())
}

#[test]
fn an_upgrade_can_be_undone() {
    let names = (
        "names",
        "db: { write: ['a'] },",
        "if (input.name) await db.run(sql`INSERT INTO a (name) VALUES (${input.name})`);
         return (await db.all(sql`SELECT name FROM a ORDER BY id`)).map((row) => row.name).join();",
    );
    let old = app_with_data(&[names]);
    let mut new = old.clone();
    let sql = "ALTER TABLE a DROP COLUMN size;";
    new.insert("migrations/20260102000000_b.sql".into(), sql.into());
    let folder = TempDir::new().unwrap();
    let data = folder.path();
    let path = data.to_str().unwrap();
    let start = |files: &Files| Server::start_with(files, &[], &[("DATA_DIR", path)]);
    let add = |server: &Server, name: &str| {
        let answer = server.call("names", &format!(r#"{{"name":"{name}"}}"#));
        serde_json::from_str::<String>(&answer.body).unwrap()
    };

    let (is_ok, text) = snapshot(&["create"], data, "");
    assert!(!is_ok && text.contains("no data in it yet"), "{text}");
    let server = start(&old);
    server.expect_log("made the snapshot daily-");
    add(&server, "one");
    let (is_ok, text) = snapshot(&["create"], data, "");
    assert!(
        is_ok && text.contains("made the snapshot manual-"),
        "{text}"
    );
    let (_, text) = run("check", &new, Some(data), "0");
    assert!(
        text.contains("restoring the snapshot that is made"),
        "{text}"
    );
    let old_bundle = save(&old);
    let old_bundle = old_bundle.path().to_str().unwrap();
    let restore = ["restore", "before-1", old_bundle];
    let (is_ok, text) = snapshot(&restore, data, "test\n");
    assert!(!is_ok && text.contains("there is no snapshot"), "{text}");
    drop(server);

    let server = start(&new);
    server.expect_log("making a snapshot");
    assert_eq!(add(&server, "two"), "one,two");
    let (is_ok, text) = snapshot(&restore, data, "test\n");
    assert!(
        !is_ok && text.contains("another server is using it"),
        "{text}"
    );
    drop(server);

    let (is_ok, text) = run("serve", &old, Some(data), "0");
    assert!(
        !is_ok && text.contains("snapshot restore before-1"),
        "{text}"
    );
    for input in ["", "yes\n"] {
        let (is_ok, text) = snapshot(&restore, data, input);
        assert!(!is_ok && text.contains("nothing was changed"), "{text}");
        assert!(text.contains("(less than a minute) will be lost"), "{text}");
    }
    let (is_ok, text) = snapshot(&restore, data, "test\n");
    assert!(is_ok, "{text}");
    let kept = text.trim().rsplit(' ').next().unwrap();
    assert!(kept.starts_with("replaced-"), "{text}");
    let server = start(&old);
    assert_eq!(add(&server, "three"), "one,three");
    drop(server);

    let new_bundle = save(&new);
    let restore = [
        "restore",
        kept,
        new_bundle.path().to_str().unwrap(),
        "--yes",
    ];
    let (is_ok, text) = snapshot(&restore, data, "");
    assert!(is_ok, "{text}");
    assert_eq!(add(&start(&new), "four"), "one,two,four");
    let (_, text) = snapshot(&["list"], data, "");
    for name in ["daily-", "manual-", "before-1 ", "replaced-"] {
        assert!(text.contains(name), "{text}");
    }

    // The audit trail has all of it. Restores leave it as it was.
    let output = runtime()
        .arg("audit")
        .env("DATA_DIR", path)
        .output()
        .unwrap();
    let all = String::from_utf8(output.stdout).unwrap();
    let mut at = 0;
    for expected in [
        "  snapshot.create  FAILED\n",
        "  migrations.run  version 1  (20260101000000_a.sql)\n",
        "  snapshot.create  manual-",
        "  migrations.run  version 1  (20260102000000_b.sql)\n",
        "  snapshot.restore  before-1\n",
        "  snapshot.restore  replaced-",
    ] {
        let found = all[at..].find(expected);
        at += found.unwrap_or_else(|| panic!("no {expected:?} after {at} in:\n{all}"));
    }

    let files = [&old, &new].map(save);
    for value in ["off", "never"] {
        let output = runtime()
            .arg("check")
            .arg(files[1].path())
            .envs([("DATA_DIR", path), ("SNAPSHOTS", value)])
            .output()
            .unwrap();
        assert_eq!(output.status.success(), value == "off", "{output:?}");
    }
}

/// Whatever the moment, either the old or the new data is there.
#[test]
fn restoring_can_be_killed_at_any_moment() {
    let files = app_with_data(&[(
        "state",
        "db: { write: ['a', 'counter'] },",
        "if (input.fill) {
      await db.run(sql`WITH RECURSIVE n (i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n LIMIT 3000) INSERT INTO a (data) SELECT zeroblob(5000) FROM n`);
    }
    if (input.n) await db.run(sql`UPDATE counter SET n = ${Number(input.n)}`);
    const { c } = await db.first(sql`SELECT count(*) AS c, sum(length(data)) FROM a`);
    return `${(await db.first(sql`SELECT n FROM counter`)).n} ${c} ${features.gate}`;",
    )]);
    let folder = TempDir::new().unwrap();
    let data = folder.path();
    let path = data.to_str().unwrap();
    let start = || Server::start_with(&files, &[], &[("DATA_DIR", path), ("SNAPSHOTS", "off")]);
    let state = |input: &str| {
        let body = start().call("state", input).body;
        serde_json::from_str::<String>(&body).unwrap_or_else(|_| panic!("{body}"))
    };
    // It is in the other database, and the two must always belong together.
    let gate = |value: &str| assert!(settings(&files, data, &["set", "gate", value]).0);
    gate("on");
    assert_eq!(state(r#"{"fill":"1","n":"1"}"#), "1 3000 true");
    let (_, text) = snapshot(&["create"], data, "");
    let name = text.trim().rsplit(' ').next().unwrap().to_string();
    let bundle = save(&files);
    let restore = || {
        let mut command = runtime();
        command.args(["snapshot", "restore", &name, "--yes"]);
        command.arg(bundle.path()).env("DATA_DIR", data);
        command.stdout(Stdio::null());
        command
    };
    gate("off");
    assert_eq!(state(r#"{"fill":"1","n":"2"}"#), "2 6000 false");
    let begun = Instant::now();
    assert!(restore().status().unwrap().success());
    let whole = begun.elapsed();
    assert_eq!(state("{}"), "1 3000 true");
    let mut seen = [0, 0];
    for step in 0..16 {
        gate("off");
        assert_eq!(state(r#"{"n":"2"}"#), "2 3000 false");
        let mut child = restore().spawn().unwrap();
        // The last ones have twice the time, since other tests can slow them down.
        std::thread::sleep(whole * step / 8);
        let _ = child.kill();
        child.wait().unwrap();
        match state("{}").as_str() {
            "1 3000 true" => seen[0] += 1,
            "2 3000 false" => seen[1] += 1,
            other => panic!("{other}"),
        }
    }
    assert!(seen[0] > 0 && seen[1] > 0, "{seen:?}");
}

/// Runs `settings` with these arguments.
fn settings(files: &Files, data: &Path, arguments: &[&str]) -> (bool, String) {
    let output = runtime()
        .args(["settings", "--bundle"])
        .arg(save(files).path())
        .args(arguments)
        .env("DATA_DIR", data)
        .output()
        .unwrap();
    let text = [output.stdout, output.stderr].concat();
    (output.status.success(), String::from_utf8(text).unwrap())
}

#[test]
fn settings_change_while_the_app_runs() {
    let app = |config: &str| {
        module(&format!(
            "const reply = (reuse) => ({{ name: 'get' + reuse, path: '/api/get' + reuse, access: 'public', reuse, output: {{ type: 'string' }},
               handler: ({{ settings, features }}) => JSON.stringify([settings, features, Object.isFrozen(settings) && Object.isFrozen(features), settings.constructor === undefined]) }});
             export default {{ config: {{ name: 'test', version: '1', {config} }}, endpoints: [['a.js', reply(true)], ['b.js', reply(false)]] }};"
        ))
    };
    let files = app(
        "settings: { banner: { type: 'string', maxLength: 9, default: '' }, many: { type: 'number', default: 1 } }, features: { gate: 'Opens the gate' }",
    );
    for command in ["serve", "check"] {
        let (is_ok, said) = run(command, &files, None, "0");
        assert!(!is_ok && said.contains("set DATA_DIR"), "{command}: {said}");
    }
    let folder = TempDir::new().unwrap();
    let data = folder.path().join("data");
    let path = data.to_str().unwrap();
    // Looking makes nothing.
    let (is_ok, said) = settings(&files, &data, &[]);
    assert!(is_ok && said.contains("  banner = \"\"\n"), "{said}");
    assert!(said.contains("  gate = off\n"), "{said}");
    let (is_ok, said) = run("check", &files, Some(&data), "0");
    assert!(is_ok && !data.exists(), "{said}");

    let server = Server::start_with(&files, &[], &[("DATA_DIR", path)]);
    let first = r#"[{"banner":"","many":1},{"gate":false},true,true]"#;
    for name in ["gettrue", "getfalse"] {
        assert_eq!(text(&server, name), first);
    }
    // Even without a database, the folder belongs to this server.
    let (is_ok, said) = run("serve", &files, Some(&data), "0");
    assert!(
        !is_ok && said.contains("another server is using it"),
        "{said}"
    );
    let wait_for = |expected: &str| {
        let start = Instant::now();
        while ["gettrue", "getfalse"]
            .iter()
            .any(|name| text(&server, name) != expected)
        {
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "{}",
                text(&server, "gettrue")
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    for (arguments, expected) in [
        (
            ["set", "banner", "Closed"].as_slice(),
            r#"[{"banner":"Closed","many":1},{"gate":false},true,true]"#,
        ),
        (
            &["set", "gate", "on"],
            r#"[{"banner":"Closed","many":1},{"gate":true},true,true]"#,
        ),
        (
            &["set", "many", "-2.5"],
            r#"[{"banner":"Closed","many":-2.5},{"gate":true},true,true]"#,
        ),
        (
            &["reset", "banner"],
            r#"[{"banner":"","many":-2.5},{"gate":true},true,true]"#,
        ),
    ] {
        let (is_ok, said) = settings(&files, &data, arguments);
        assert!(is_ok, "{said}");
        wait_for(expected);
    }
    server.expect_log("banner was changed");
    for arguments in [
        ["set", "banner", "far too long"],
        ["set", "gate", "maybe"],
        ["set", "other", "1"],
    ] {
        let (is_ok, said) = settings(&files, &data, &arguments);
        assert!(!is_ok, "{said}");
    }
    let last = r#"[{"banner":"","many":-2.5},{"gate":true},true,true]"#;
    wait_for(last);
    drop(server);

    // They are still there, but a version that accepts less uses its default.
    let newer = app(
        "settings: { many: { type: 'number', minimum: 0, default: 3 } }, features: { gate: 'Opens the gate' }",
    );
    let (is_ok, said) = run("check", &newer, Some(&data), "0");
    assert!(
        is_ok && said.contains("the stored value of many is not used"),
        "{said}"
    );
    let server = Server::start_with(&newer, &[], &[("DATA_DIR", path)]);
    server.expect_log("the stored value of many is not used");
    let expected = r#"[{"many":3},{"gate":true},true,true]"#;
    assert_eq!(text(&server, "gettrue"), expected);
    drop(server);

    // Snapshots have them too.
    let (is_ok, said) = snapshot(&["create"], &data, "");
    assert!(is_ok, "{said}");
    let name = said.trim().rsplit(' ').next().unwrap().to_string();
    assert!(settings(&files, &data, &["reset", "gate"]).0);
    let bundle = save(&files);
    let arguments = ["restore", &name, bundle.path().to_str().unwrap(), "--yes"];
    let (is_ok, said) = snapshot(&arguments, &data, "");
    assert!(is_ok, "{said}");
    let server = Server::start_with(&files, &[], &[("DATA_DIR", path)]);
    assert_eq!(text(&server, "gettrue"), last);

    // Each change, also those that failed, and those after the snapshot.
    let output = runtime()
        .args(["audit", "--since", "1h"])
        .env("DATA_DIR", path)
        .output()
        .unwrap();
    let all = String::from_utf8(output.stdout).unwrap();
    let mut at = 0;
    for expected in [
        "  settings.set  banner  (Closed)\n",
        "  settings.set  gate  (on)\n",
        "  settings.set  many  (-2.5)\n",
        "  settings.reset  banner\n",
        "  settings.set  banner  (far too long)  FAILED\n",
        "  settings.set  gate  (maybe)  FAILED\n",
        "  settings.set  other  (1)  FAILED\n",
        "  snapshot.create  manual-",
        "  settings.reset  gate\n",
        "  snapshot.restore  manual-",
    ] {
        let found = all[at..].find(expected);
        at += found.unwrap_or_else(|| panic!("no {expected:?} after {at} in:\n{all}"));
    }
}

/// Of a form on one of the server's own pages.
const FORM: &str = "host: a.example\r\norigin: https://a.example\r\nuser-agent: Mozilla/5.0 (X11; Linux x86_64; rv:140.0) Gecko/20100101 Firefox/140.0\r\ncontent-type: application/x-www-form-urlencoded\r\n";

/// Adds no host of its own.
fn raw(server: &Server, request: &str, headers: &str, body: &str) -> Answer {
    let mut stream = TcpStream::connect(&server.address).unwrap();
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

/// Runs `users` with these arguments.
fn users(files: &Files, data: &Path, arguments: &[&str]) -> (bool, String) {
    let output = runtime()
        .args(["users", "--bundle"])
        .arg(save(files).path())
        .args(arguments)
        .env("DATA_DIR", data)
        .env("PUBLIC_URL", "https://a.example")
        .output()
        .unwrap();
    let text = [output.stdout, output.stderr].concat();
    (output.status.success(), String::from_utf8(text).unwrap())
}

#[test]
fn only_the_right_users_get_in() {
    let endpoint = |name: &str, more: &str| {
        format!(
            "['{name}.js', {{ name: '{name}', path: '/api/{name}', {more}, output: {{ type: 'string' }},
              handler: ({{ user }}) => JSON.stringify(user && [user.email, user.role, Object.isFrozen(user)]) }}],"
        )
    };
    let app = |roles: &str| {
        let endpoints = [
            endpoint("public", "access: 'public', reuse: true"),
            endpoint("user", "access: 'user'"),
            endpoint("staff", "access: ['staff']"),
            endpoint("read", "access: 'user', method: 'GET'"),
            "['gate.js', { name: 'gate', path: '/api/gate', access: 'public', output: { type: 'boolean' }, handler: ({ features }) => features.gate }]".into(),
        ];
        module(&format!(
            "export default {{ config: {{ name: 'test', version: '1', roles: {roles}, signIn: {{ signUp: 'invited', password: true }}, features: {{ gate: 'Opens the gate' }} }}, endpoints: [{}] }};",
            endpoints.concat()
        ))
    };
    let files = app("['customer', 'staff']");
    for command in ["serve", "check"] {
        let (is_ok, said) = run(command, &files, None, "0");
        assert!(!is_ok && said.contains("set DATA_DIR"), "{command}: {said}");
    }
    let folder = TempDir::new().unwrap();
    let data = folder.path();
    let start = |files: &Files| {
        let values = [
            ("DATA_DIR", data.to_str().unwrap()),
            ("PUBLIC_URL", "https://a.example"),
        ];
        Server::start_with(files, &[], &values)
    };
    let server = start(&files);
    let site = "host: a.example\r\norigin: https://a.example\r\ncontent-type: application/json\r\n";
    let send = |server: &Server, request: &str, headers: &str| raw(server, request, headers, "");
    let choose = |server: &Server, link: &str| {
        let password = "new=kettle-lamp-orbit&again=kettle-lamp-orbit";
        raw(server, &format!("POST {link}"), FORM, password)
    };
    let call = |name: &str, cookie: &str| {
        let headers = format!("{site}cookie: a=b; {cookie}\r\n");
        let answer = send(&server, &format!("POST /api/{name}"), &headers);
        (answer.status, answer.body)
    };
    let invite = |email: &str, role: &[&str]| {
        let (is_ok, said) = users(&files, data, &[&["invite", email], role].concat());
        assert!(is_ok, "{said}");
        let link = said
            .trim()
            .strip_prefix("https://a.example")
            .expect("a link");
        link.to_string()
    };
    let cookie_of = |answer: &Answer| {
        assert_eq!(answer.status, 303, "{}", answer.body);
        let line = answer
            .head
            .lines()
            .find_map(|line| line.strip_prefix("set-cookie: "));
        let line = line.expect("a cookie").to_string();
        assert!(
            line.starts_with("__Host-session=")
                && line.ends_with("; HttpOnly; SameSite=Lax; Secure"),
            "{line}"
        );
        line.split(';').next().unwrap().to_string()
    };

    // Visitors, also with a cookie that somebody has made up.
    for cookie in ["", "__Host-session=x", "__Host-session=", "session-test=x"] {
        assert_eq!(call("public", cookie), (200, "\"null\"".into()));
        for name in ["user", "staff"] {
            let (status, body) = call(name, cookie);
            assert!(status == 401 && body.contains("sign_in_required"), "{body}");
        }
    }

    // Looking at a link does not use it up, and using it does.
    let link = invite("Sam@a.example", &["--role", "staff"]);
    let (_, said) = users(&files, data, &[]);
    assert!(
        said.starts_with("sam@a.example  staff  invited until "),
        "{said}"
    );
    for _ in 0..2 {
        let page = send(&server, &format!("GET {link}"), site);
        assert_eq!(page.status, 200);
        assert!(
            page.body.contains("<strong>sam@a.example</strong>"),
            "{}",
            page.body
        );
        assert!(page.head.contains("cache-control: no-store"));
        assert!(!page.head.contains("set-cookie"));
    }
    let other = "host: a.example\r\norigin: https://b.example\r\n";
    assert_eq!(send(&server, &format!("POST {link}"), other).status, 403);
    let answer = choose(&server, &link);
    assert_eq!(answer.status, 303);
    let sam = cookie_of(&answer);
    assert_eq!(choose(&server, &link).status, 410);
    assert_eq!(send(&server, &format!("GET {link}"), site).status, 410);
    let expected = (200, r#""[\"sam@a.example\",\"staff\",true]""#.to_string());
    for name in ["public", "user", "staff"] {
        assert_eq!(call(name, &sam), expected, "{name}");
    }
    let who = |cookie: &str| {
        let headers = format!("host: a.example\r\ncookie: {cookie}\r\n");
        send(&server, "GET /auth/user", &headers).body
    };
    assert!(
        who(&sam).contains(r#""email":"sam@a.example","role":"staff""#),
        "{}",
        who(&sam)
    );
    assert_eq!(who("a=b"), "null");

    // A request that changes something must say which page it is from.
    let silent = format!("host: a.example\r\ncookie: {sam}\r\n");
    for name in ["/api/user", "/api/public", "/auth/sign-out"] {
        let answer = send(&server, &format!("POST {name}"), &silent);
        assert!(
            answer.status == 403 && answer.body.contains("wrong_origin"),
            "{}",
            answer.body
        );
    }
    assert_eq!(send(&server, "GET /api/read", &silent).status, 200);

    // Everything that the operator does applies to the next request.
    let alex = cookie_of(&choose(&server, &invite("alex@a.example", &[])));
    assert_eq!(call("user", &alex).0, 200);
    let (status, body) = call("staff", &alex);
    assert!(status == 403 && body.contains("not_allowed"), "{body}");
    let change = |arguments: &[&str]| {
        let (is_ok, said) = users(&files, data, arguments);
        assert!(is_ok, "{said}");
        said
    };
    // Features can be on for one role.
    let path = data.to_path_buf();
    let (is_ok, said) = settings(&files, &path, &["set", "gate", "staff"]);
    assert!(
        is_ok && said.contains("gate is now on for the role staff"),
        "{said}"
    );
    let since = Instant::now();
    while call("gate", &sam).1 != "true" {
        assert!(since.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(50));
    }
    for cookie in ["", alex.as_str()] {
        assert_eq!(call("gate", cookie).1, "false");
    }
    change(&["role", "alex@a.example", "staff"]);
    assert_eq!(call("gate", &alex).1, "true");
    assert_eq!(call("staff", &alex).0, 200);
    change(&["sign-out", "alex@a.example"]);
    assert_eq!(call("staff", &alex).0, 401);
    let link = change(&["link", "alex@a.example"]);
    let link = link.trim().strip_prefix("https://a.example").unwrap();
    let alex = cookie_of(&choose(&server, link));
    assert_eq!(call("staff", &alex).0, 200);
    change(&["disable", "alex@a.example"]);
    assert_eq!(call("staff", &alex).0, 401);
    for (arguments, expected) in [
        (["link", "alex@a.example"].as_slice(), "is disabled"),
        (&["invite", "SAM@a.example"], "has an account already"),
        (&["invite", "nonsense"], "is not an email address"),
        (
            &["invite", "b@a.example", "--role", "boss"],
            "no role \"boss\". There are: customer, staff",
        ),
        (
            &["role", "b@a.example", "staff"],
            "there is no user b@a.example",
        ),
    ] {
        let (is_ok, said) = users(&files, data, arguments);
        assert!(!is_ok && said.contains(expected), "{said}");
    }

    let signed = format!("{site}cookie: {sam}\r\n");
    let answer = send(&server, "POST /auth/sign-out", &signed);
    assert!(answer.status == 200 && answer.head.contains("__Host-session=; Path=/; Max-Age=0"));
    assert_eq!(call("user", &sam).0, 401);
    let log = server.log.lock().unwrap().clone();
    assert!(
        !log.contains("session") && !log.contains("@a.example"),
        "{log}"
    );

    // A version without the role gives its users no rights.
    let link = change(&["link", "sam@a.example"]);
    drop(server);
    let newer = app("['customer', 'staff', 'boss']");
    let older = {
        let text = String::from_utf8(newer.values().next().unwrap().to_vec()).unwrap();
        module(
            &text
                .replace("['customer', 'staff', 'boss']", "['customer', 'boss']")
                .replace("['staff']", "['boss']"),
        )
    };
    let server = start(&older);
    let link = link.trim().strip_prefix("https://a.example").unwrap();
    let sam = cookie_of(&choose(&server, link));
    let signed = format!("{site}cookie: {sam}\r\n");
    assert_eq!(send(&server, "POST /api/user", &signed).status, 403);
    assert_eq!(send(&server, "POST /api/public", &signed).body, "\"null\"");
    let (_, said) = settings(&older, data, &[]);
    assert!(
        said.contains("the stored value of gate is not used"),
        "{said}"
    );
    let (_, said) = users(&older, data, &[]);
    assert!(
        said.contains("signed in. This version of the app does not have the role"),
        "{said}"
    );
    drop(server);

    // Without roles, there is nothing of this.
    let plain = Server::start(
        &module("export default { config: { name: 'test', version: '1' }, endpoints: [] };"),
        &[],
    );
    for page in ["/auth/user", "/auth/sign-in", "/auth/link/x"] {
        assert_eq!(plain.get(page).status, 404);
    }
}

/// Takes letters like a real mail server. Returns its address.
fn mail_server() -> (String, Receiver<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("smtp://me:pa%40ss@{}", listener.local_addr().unwrap());
    let (send, letters) = channel();
    std::thread::spawn(move || {
        for stream in listener.incoming().map_while(Result::ok) {
            let mut answer = stream.try_clone().unwrap();
            let mut say = |text: &str| write!(answer, "{text}\r\n").unwrap();
            let mut lines = BufReader::new(stream).lines().map_while(Result::ok);
            say("220 test");
            while let Some(line) = lines.next() {
                match line.split([' ', ':']).next().unwrap() {
                    "EHLO" => say("250-test\r\n250 AUTH PLAIN"),
                    // me, and pa@ss
                    "AUTH" if line.ends_with(" AG1lAHBhQHNz") => say("235 ok"),
                    "AUTH" => say("535 no"),
                    "RCPT" if line.contains("<refused@") => say("550 no refused@a.example"),
                    "DATA" => {
                        say("354 go on");
                        let letter = lines.by_ref().take_while(|line| line != ".");
                        let _ = send.send(letter.collect::<Vec<_>>().join("\n"));
                        say("250 ok");
                    }
                    "QUIT" => say("221 bye"),
                    _ => say("250 ok"),
                }
            }
        }
    });
    (address, letters)
}

#[test]
fn people_sign_up_and_sign_in_with_passwords() {
    let mut files = module(
        "export default { config: { name: 'test', version: '1', roles: ['customer', 'staff'], signIn: { signUp: 'open', password: true } }, endpoints: [] };",
    );
    files.insert("server/auth.css".into(), "a{}</style><b>".into());
    let folder = TempDir::new().unwrap();
    let data = folder.path().to_str().unwrap();
    let (smtp, letters) = mail_server();
    let run = |command: &str, smtp: &str| {
        let output = runtime()
            .arg(command)
            // Somebody else may use the usual port.
            .args((command == "serve").then_some("--port=0"))
            .arg(save(&files).path())
            .env("DATA_DIR", data)
            .env("PUBLIC_URL", "https://a.example")
            .env("SMTP_URL", smtp)
            .env(
                "MAIL_FROM",
                if smtp.is_empty() {
                    ""
                } else {
                    "shop@a.example"
                },
            )
            .output()
            .unwrap();
        let text = [output.stdout, output.stderr].concat();
        (output.status.success(), String::from_utf8(text).unwrap())
    };
    for command in ["check", "serve"] {
        let (is_ok, said) = run(command, "");
        assert!(!is_ok && said.contains("set SMTP_URL"), "{said}");
    }
    let (is_ok, said) = run("check", &smtp);
    assert!(is_ok && said.contains("ok    mail server"), "{said}");
    let (is_ok, said) = run("check", &smtp.replace("pa%40ss", "other"));
    assert!(!is_ok && said.contains("cannot be used"), "{said}");
    assert!(!said.contains("other"), "{said}");

    let server = Server::start_with(
        &files,
        &[],
        &[
            ("DATA_DIR", data),
            ("PUBLIC_URL", "https://a.example"),
            ("SMTP_URL", &smtp),
            ("MAIL_FROM", "Shop <shop@a.example>"),
        ],
    );
    // Each client has its own limits.
    let post = |path: &str, client: &str, more: &str, body: &str| {
        let headers = format!("{FORM}x-forwarded-for: {client}\r\n{more}");
        raw(&server, &format!("POST {path}"), &headers, body)
    };
    let get = |path: &str, cookie: &str| {
        let headers = format!("host: a.example\r\ncookie: {cookie}\r\n");
        raw(&server, &format!("GET {path}"), &headers, "")
    };
    let cookie_of = |answer: &Answer| {
        assert_eq!(answer.status, 303, "{}", answer.body);
        let cookie = answer.header("set-cookie").expect("a cookie");
        cookie.split(';').next().unwrap().to_string()
    };
    let who = |cookie: &str| get("/auth/user", cookie).body;
    let wait = Duration::from_secs(20);

    let page = get("/auth/sign-in?next=/%22%3E%3Cb%3E", "");
    assert!(
        page.status == 200 && page.body.contains("a{}<\\/style>"),
        "{}",
        page.body
    );
    assert!(
        page.body.contains("value=\"/%22%3E%3Cb%3E\""),
        "{}",
        page.body
    );
    // Without a theme, a page has only our own colors and the app's.
    assert!(!page.body.contains("--theme-accent:"), "{}", page.body);
    assert!(!page.body.contains("<img"), "{}", page.body);
    assert!(
        page.body
            .contains("<script src=\"/_app/theme.js\"></script>")
    );
    let theme = NamedTempFile::new().unwrap();
    let chosen = r##"{"light":{"accent":"#aa0000"},"logo":"iVBORw0KGgo="}"##;
    std::fs::write(theme.path(), chosen).unwrap();
    let imported = runtime()
        .args(["theme", "import"])
        .arg(theme.path())
        .env("DATA_DIR", data)
        .output()
        .unwrap();
    assert!(imported.status.success());
    server.expect_log("the theme was changed");
    let themed = get("/auth/sign-in", "").body;
    let color = "--theme-accent: light-dark(#aa0000, #1d5fd1);";
    assert!(
        themed.contains("<img class=\"logo\" src=\"/_app/logo\""),
        "{themed}"
    );
    // The app's own style comes last, so it wins.
    let at = |text: &str| themed.find(text).unwrap_or_else(|| panic!("{themed}"));
    assert!(at(color) < at("a{}<\\/style>"), "{themed}");

    let wrong = post("/auth/email", "1.1.1.1", "", "email=%22%3E%3Cb%3E");
    assert!(wrong.status == 422 && wrong.body.contains("value=\"&quot;&gt;&lt;b&gt;\""));

    // Nobody learns who has an account.
    let ask = |email: &str, client: &str| {
        let answer = post("/auth/email", client, "", &format!("email={email}"));
        assert_eq!(answer.status, 200, "{}", answer.body);
        answer.body.replace(&email.to_lowercase(), "")
    };
    let first = ask("Sam@a.example", "1.1.1.1");
    let letter = letters.recv_timeout(wait).unwrap();
    assert!(letter.contains("To: sam@a.example"), "{letter}");
    assert!(
        letter.contains("Subject: Create your account for test"),
        "{letter}"
    );
    let link_in = |letter: &str| {
        let link = letter.split("https://a.example").nth(1).expect("a link");
        link.split_whitespace().next().unwrap().to_string()
    };
    let link = link_in(&letter);
    for (body, expected) in [
        ("new=kettle-lamp-orbit&again=kettle-lamp", "not the same"),
        ("new=kettle&again=kettle", "at least 12"),
        (
            "new=sam%40a.example1&again=sam%40a.example1",
            "easy to guess",
        ),
    ] {
        let answer = post(&link, "1.1.1.1", "", body);
        assert!(
            answer.status == 422 && answer.body.contains(expected),
            "{}",
            answer.body
        );
        assert!(!answer.body.contains("kettle"));
    }
    let good = "new=kettle-lamp-orbit&again=kettle-lamp-orbit";
    let sam = cookie_of(&post(&link, "1.1.1.1", "", good));
    assert!(who(&sam).contains("\"role\":\"customer\""), "{}", who(&sam));
    assert_eq!(ask("sam@a.example", "1.1.1.2"), first);
    let letter = letters.recv_timeout(wait).unwrap();
    assert!(
        letter.contains("Subject: Choose a new password"),
        "{letter}"
    );
    let reset = link_in(&letter);

    let sign_in = |client: &str, email: &str, password: &str, more: &str| {
        let body = format!("email={email}&password={password}&{more}");
        post("/auth/sign-in", client, "", &body)
    };
    let right = "kettle-lamp-orbit";
    let wrong = sign_in("2.0.0.1", "sam@a.example", "x", "");
    let unknown = sign_in("2.0.0.1", "nobody@a.example", right, "");
    assert_eq!((wrong.status, unknown.status), (401, 401));
    let same = unknown.body.replace("nobody@", "sam@");
    assert_eq!(wrong.body, same);
    let answer = sign_in("2.0.0.1", "SAM@a.example", right, "next=%2Forders%3Fa");
    assert_eq!(answer.header("location"), Some("/orders?a"));
    let second = cookie_of(&answer);
    let answer = sign_in("2.0.0.1", "sam@a.example", right, "next=%2F%2Fevil.example");
    assert_eq!(answer.header("location"), Some("/"));
    let third = cookie_of(&answer);
    // Signing in again leaves nothing of the old session.
    let more = format!("cookie: {third}\r\n");
    let body = format!("email=sam@a.example&password={right}");
    let fourth = cookie_of(&post("/auth/sign-in", "2.0.0.1", &more, &body));
    assert_eq!(who(&third), "null");
    assert_ne!(who(&fourth), "null");
    let other = FORM.replace("https://a", "https://b");
    assert_eq!(
        raw(&server, "POST /auth/sign-in", &other, &body).status,
        403
    );
    let json = FORM.replace("x-www-form-urlencoded", "json");
    assert_eq!(raw(&server, "POST /auth/sign-in", &json, &body).status, 415);
    let long = "x".repeat(9000);
    assert_eq!(sign_in("2.0.0.1", "a@a.example", &long, "").status, 413);

    // Guessing ends soon, but only for who does it.
    for _ in 0..5 {
        assert_eq!(sign_in("3.0.0.1", "sam@a.example", "x", "").status, 401);
    }
    let refused = sign_in("3.0.0.1", "sam@a.example", right, "");
    assert!(
        refused.status == 429 && refused.body.contains("3 minutes"),
        "{}",
        refused.body
    );
    assert_eq!(sign_in("3.0.0.2", "sam@a.example", right, "").status, 303);

    // The account page.
    let answer = get("/auth/account", "");
    assert_eq!(
        answer.header("location"),
        Some("/auth/sign-in?next=/auth/account")
    );
    let page = get("/auth/account", &sam).body;
    assert_eq!(page.matches("Firefox on Linux").count(), 4, "{page}");
    let change = |cookie: &str, body: &str| {
        let more = format!("cookie: {cookie}\r\n");
        post("/auth/account", "4.0.0.1", &more, body)
    };
    let hash = page.split("name=\"id\" value=\"").nth(2).unwrap();
    let hash = hash.split('"').next().unwrap();
    assert_eq!(change(&sam, &format!("action=end&id={hash}")).status, 303);
    let page = get("/auth/account", &sam).body;
    assert_eq!(page.matches("Firefox on Linux").count(), 3, "{page}");
    let new = "new=seven+green+teapots&again=seven+green+teapots";
    let answer = change(&sam, &format!("action=password&password=x&{new}"));
    assert_eq!(answer.status, 401);
    let answer = change(&sam, &format!("action=password&password={right}&{new}"));
    assert_eq!(answer.header("location"), Some("/auth/account?changed"));
    assert_ne!(who(&sam), "null");
    for ended in [&second, &fourth] {
        assert_eq!(who(ended), "null");
    }
    assert_eq!(
        post(&reset, "1.1.1.1", "", good).status,
        410,
        "links end too"
    );
    assert_eq!(sign_in("5.0.0.1", "sam@a.example", right, "").status, 401);
    let fifth = cookie_of(&sign_in(
        "5.0.0.1",
        "sam@a.example",
        "seven+green+teapots",
        "",
    ));
    assert_eq!(change(&sam, "action=end-others").status, 303);
    assert_eq!(who(&fifth), "null");
    let answer = change(&sam, "action=sign-out");
    assert!(answer.header("set-cookie").unwrap().contains("Max-Age=0"));
    assert_eq!(who(&sam), "null");

    // Disabled users get no letters, and others only a few.
    assert!(users(&files, folder.path(), &["disable", "sam@a.example"]).0);
    assert_eq!(
        sign_in("6.0.0.1", "sam@a.example", "seven+green+teapots", "").status,
        401
    );
    ask("sam@a.example", "6.0.0.1");
    let again = post("/auth/email", "6.0.0.2", "", "email=sam@a.example");
    assert_eq!(again.status, 429);
    ask("refused@a.example", "6.0.0.2");
    server.expect_log("an email could not be sent: ");
    assert!(letters.try_recv().is_err());
    let log = server.log.lock().unwrap().clone();
    for secret in [
        "@a.example",
        "teapots",
        "kettle",
        "pa%40ss",
        "pa@ss",
        "/auth/link",
    ] {
        assert!(!log.contains(secret), "{log}");
    }
}

#[test]
fn programs_use_tokens() {
    let endpoint = |name: &str, more: &str| {
        format!(
            "['{name}.js', {{ name: '{name}', path: '/api/{name}', {more}, output: {{ type: 'string' }},
              handler: ({{ user, via }}) => `${{via}} ${{user?.email}}` }}],"
        )
    };
    let endpoints = [
        endpoint("read", "access: 'user', scope: 'a:read'"),
        endpoint("write", "access: 'user', scope: 'a:write'"),
        endpoint("staff", "access: ['staff'], scope: 'a:staff'"),
        endpoint("none", "access: 'public'"),
    ];
    let app = |tokens: bool| {
        module(&format!(
            "const scope = (description) => ({{ access: 'write', description }});
             export default {{ config: {{ name: 'test', version: '1', roles: ['customer', 'staff'],
             signIn: {{ signUp: 'invited', password: true, tokens: {tokens} }},
             scopes: {{ 'a:read': scope('See <it>'), 'a:write': scope('Change it'), 'a:staff': scope('All'), 'a:unused': scope('-') }} }},
             endpoints: [{}] }};",
            endpoints.concat()
        ))
    };
    let files = app(true);
    let folder = TempDir::new().unwrap();
    let data = folder.path();
    let start = |files: &Files| {
        let values = [
            ("DATA_DIR", data.to_str().unwrap()),
            ("PUBLIC_URL", "https://a.example"),
        ];
        Server::start_with(files, &[], &values)
    };
    let server = start(&files);
    let (is_ok, link) = users(&files, data, &["invite", "sam@a.example"]);
    assert!(is_ok, "{link}");
    let link = link.trim().strip_prefix("https://a.example").unwrap();
    let password = "new=kettle-lamp-orbit&again=kettle-lamp-orbit";
    let answer = raw(&server, &format!("POST {link}"), FORM, password);
    let cookie = answer.header("set-cookie").expect("a cookie");
    let cookie = cookie.split(';').next().unwrap().to_string();

    let page = "/auth/account/token";
    let get = |path: &str, more: &str| {
        let headers = format!("host: a.example\r\n{more}\r\n");
        raw(&server, &format!("GET {path}"), &headers, "")
    };
    let post = |path: &str, cookie: &str, body: &str| {
        let headers = format!("{FORM}cookie: {cookie}\r\n");
        raw(&server, &format!("POST {path}"), &headers, body)
    };
    let signed = format!("cookie: {cookie}");
    let visitor = get(page, "cookie: a=b");
    assert_eq!(
        visitor.header("location"),
        Some("/auth/sign-in?next=/auth/account/token")
    );
    // Only what this user could do is there to choose.
    let form = get(page, &signed).body;
    assert!(
        form.contains("See &lt;it&gt;") && form.contains("a:write"),
        "{form}"
    );
    assert!(
        !form.contains("a:staff") && !form.contains("a:unused"),
        "{form}"
    );
    assert!(!form.contains("type=\"password\""), "{form}");
    for (body, expected) in [
        ("scope=a:read&days=90", "a name"),
        ("name=x%0Ay&scope=a:read&days=90", "a name"),
        ("name=x&days=90", "what the token can do"),
        ("name=x&scope=a:staff&days=90", "what the token can do"),
        ("name=x&scope=a:read&days=9000", "when the token ends"),
        ("name=x&scope=a:read", "when the token ends"),
    ] {
        let answer = post(page, &cookie, body);
        assert!(
            answer.status == 422 && answer.body.contains(expected),
            "{}",
            answer.body
        );
    }
    let token_in = |answer: &Answer| {
        assert_eq!(answer.status, 200, "{}", answer.body);
        let token = answer.body.split("<code>").nth(1).expect("a token");
        token.split('<').next().unwrap().to_string()
    };
    let make = |name: &str, scopes: &str| {
        token_in(&post(
            page,
            &cookie,
            &format!("name={name}&{scopes}&days=30"),
        ))
    };
    let reads = make("%3Cb%3Ebackup", "scope=a:read");
    assert!(reads.starts_with("test_") && reads.len() == 48, "{reads}");

    // Programs do not say which page they are from, and need no cookie.
    let call = |server: &Server, name: &str, token: &str, more: &str| {
        let headers = format!(
            "host: a.example\r\nauthorization: Bearer {token}\r\ncontent-type: application/json\r\n{more}"
        );
        raw(server, &format!("POST /api/{name}"), &headers, "")
    };
    let answer = call(&server, "read", &reads, "");
    assert_eq!(
        (answer.status, answer.body.as_str()),
        (200, "\"token sam@a.example\"")
    );
    let answer = call(&server, "write", &reads, "");
    assert!(
        answer.status == 403 && answer.body.contains("missing_scope"),
        "{}",
        answer.body
    );
    assert!(
        answer
            .header("www-authenticate")
            .unwrap()
            .contains("scope=\"a:write\"")
    );
    let answer = call(&server, "none", &reads, "");
    assert!(
        answer.status == 403 && answer.body.contains("not_allowed"),
        "{}",
        answer.body
    );
    // A bad token does not fall back to the cookie.
    let more = format!("{signed}\r\norigin: https://a.example\r\n");
    let answer = call(&server, "read", "test_nonsense", &more);
    assert!(
        answer.status == 401 && answer.body.contains("invalid_token"),
        "{}",
        answer.body
    );
    let more = "origin: https://b.example\r\n";
    assert_eq!(call(&server, "read", &reads, more).status, 403);
    // Tokens reach nothing of the account, or they could make others.
    let bearer = format!("authorization: Bearer {reads}");
    assert_eq!(get("/auth/user", &bearer).body, "null");
    for path in ["/auth/account", page] {
        assert_eq!(get(path, &bearer).status, 303);
    }

    let account = get("/auth/account", &signed).body;
    assert!(
        account.contains("&lt;b&gt;backup<br><small>a:read<br>"),
        "{account}"
    );
    assert!(account.contains("Also end my API tokens (1)"), "{account}");
    assert!(!account.contains(&reads));
    let id = account.split("name=\"id\" value=\"").last().unwrap();
    let id = id.split('"').next().unwrap();
    assert_eq!(
        post(
            "/auth/account",
            &cookie,
            &format!("action=end-token&id={id}")
        )
        .status,
        303
    );
    assert_eq!(call(&server, "read", &reads, "").status, 401);

    // The user's role counts at the moment of the call.
    assert!(users(&files, data, &["role", "sam@a.example", "staff"]).0);
    let all = make("all", "scope=a:read&scope=a:staff");
    assert_eq!(call(&server, "staff", &all, "").status, 200);
    assert!(users(&files, data, &["role", "sam@a.example", "customer"]).0);
    let answer = call(&server, "staff", &all, "");
    assert!(
        answer.status == 403 && answer.body.contains("not_allowed"),
        "{}",
        answer.body
    );

    // Some time after signing in, the password is needed again.
    let store = app_data::Folder::new(data).users().unwrap();
    let sam = store.find("sam@a.example").unwrap().unwrap();
    let old = app_data::NewSession {
        hash: runtime::hash("old"),
        browser: String::new(),
    };
    assert!(
        store
            .add_session(&old, &sam.id, runtime::now() - 3600)
            .unwrap()
    );
    let old = "__Host-session=old";
    let ask = "name=x&scope=a:read&days=7";
    let answer = post(page, old, ask);
    assert!(
        answer.status == 401 && answer.body.contains("type=\"password\""),
        "{}",
        answer.body
    );
    let answer = post(page, old, &format!("{ask}&password=kettle-lamp-orbit"));
    let late = token_in(&answer);
    assert_eq!(call(&server, "read", &late, "").status, 200);

    // A new password ends them if the user says so, and the operator can too.
    let new = "action=password&password=kettle-lamp-orbit&new=seven+green+teapots&again=seven+green+teapots";
    assert_eq!(post("/auth/account", &cookie, new).status, 303);
    assert_eq!(call(&server, "read", &late, "").status, 200);
    let (is_ok, said) = users(&files, data, &["sign-out", "sam@a.example"]);
    assert!(is_ok && said.contains("ended all sessions of"), "{said}");
    assert_eq!(call(&server, "read", &late, "").status, 200);
    let (_, said) = users(&files, data, &["sign-out", "sam@a.example", "--tokens"]);
    assert!(
        said.contains("ended all sessions and API tokens of"),
        "{said}"
    );
    assert_eq!(call(&server, "read", &late, "").status, 401);
    let log = server.log.lock().unwrap().clone();
    assert!(!log.contains("test_"), "{log}");

    // Each change is in the audit trail, with users' IDs and not their addresses.
    let audit = |arguments: &[&str]| {
        let output = runtime()
            .arg("audit")
            .args(arguments)
            .env("DATA_DIR", data)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap()
    };
    let all = audit(&[]);
    let mut at = 0;
    for expected in [
        "  operator ",
        "  users.invite  email ",
        "Z  sam@a.example  link.use  (with a new password)\n",
        "Z  sam@a.example  token.add  (x)\n",
        "Z  sam@a.example  password.change\n",
        "  users.sign-out  sam@a.example\n",
        "  users.sign-out  sam@a.example  (and API tokens)\n",
    ] {
        let found = all[at..].find(expected);
        at += found.unwrap_or_else(|| panic!("no {expected:?} after {at} in:\n{all}"));
    }
    assert!(!all.contains("FAILED") && !all.contains("CUT OFF"), "{all}");
    let stored = std::fs::read(data.join("audit.db")).unwrap();
    let stored = String::from_utf8_lossy(&stored);
    assert!(!stored.to_lowercase().contains("sam@a.example"));
    let of_sam = audit(&["--user", "SAM@a.example", "--json"]);
    let of_sam: Vec<serde_json::Value> = of_sam
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(of_sam[0]["action"], "users.invite", "the invitation counts");
    let changed = of_sam
        .iter()
        .find(|one| one["action"] == "password.change")
        .unwrap();
    assert_eq!(changed["actor"]["kind"], "user");
    assert_eq!(changed["request"].as_str().unwrap().len(), 13);
    assert!(audit(&["--user", "nobody@a.example"]).contains("nothing was recorded"));

    // A version of the app without tokens accepts none.
    let new = app_data::NewToken {
        hash: runtime::hash("kept"),
        name: "a".into(),
        scopes: vec!["a:read".into()],
        ends: runtime::now() + 1000,
    };
    assert!(store.add_token(&new, &sam.id, runtime::now()).unwrap());
    assert_eq!(call(&server, "read", "kept", "").status, 200);
    drop(server);
    let server = start(&app(false));
    assert_eq!(call(&server, "read", "kept", "").status, 401);
    assert_eq!(
        raw(&server, &format!("GET {page}"), "host: a.example\r\n", "").status,
        404
    );
}

/// A provider with OpenID Connect on this computer. Its codes say which account
/// signs in: `subject~email~verified~nonce`, as the test chooses them. Each works once.
fn open_id_provider() -> String {
    use base64::Engine;
    use base64::prelude::BASE64_URL_SAFE_NO_PAD;
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let issuer = format!("http://{}", listener.local_addr().unwrap());
    let own = issuer.clone();
    std::thread::spawn(move || {
        let mut used = Vec::new();
        for stream in listener.incoming().map_while(Result::ok) {
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let (mut first, mut length) = (String::new(), 0);
            reader.read_line(&mut first).unwrap();
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line.trim().is_empty() {
                    break;
                }
                if let Some((name, value)) = line.split_once(':')
                    && name.eq_ignore_ascii_case("content-length")
                {
                    length = value.trim().parse().unwrap();
                }
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            let form: std::collections::HashMap<String, String> =
                url::form_urlencoded::parse(&body).into_owned().collect();
            let (status, json) = match first.split(' ').nth(1).unwrap() {
                "/.well-known/openid-configuration" => (
                    200,
                    serde_json::json!({
                        "issuer": own,
                        "authorization_endpoint": format!("{own}/authorize"),
                        "token_endpoint": format!("{own}/token"),
                        "token_endpoint_auth_methods_supported": ["client_secret_post"],
                    }),
                ),
                "/token" if form["client_secret"] != "s3cret" => {
                    (401, serde_json::json!({ "error": "invalid_client" }))
                }
                "/token" if used.contains(&form["code"]) => {
                    (400, serde_json::json!({ "error": "invalid_grant" }))
                }
                "/token" => {
                    used.push(form["code"].clone());
                    let parts: Vec<&str> = form["code"].split('~').collect();
                    let claims = serde_json::json!({
                        "iss": own, "aud": "acme-app", "sub": parts[0], "exp": 4_000_000_000u64,
                        "email": parts[1], "email_verified": parts[2] == "true", "nonce": parts[3],
                    });
                    let claims = BASE64_URL_SAFE_NO_PAD.encode(claims.to_string());
                    let token = format!("e30.{claims}.c2ln");
                    (
                        200,
                        serde_json::json!({ "id_token": token, "access_token": "x" }),
                    )
                }
                _ => (404, serde_json::json!({})),
            };
            let json = json.to_string();
            let mut stream = stream;
            let _ = write!(
                stream,
                "HTTP/1.1 {status} x\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{json}",
                json.len()
            );
        }
    });
    issuer
}

#[test]
fn people_sign_in_with_other_providers() {
    let issuer = open_id_provider();
    let files = module(&format!(
        "export default {{ config: {{ name: 'test', version: '1', roles: ['customer', 'staff'], signIn: {{ signUp: 'open', password: true, providers: {{ acme: {{ name: 'Acme <Co>', issuer: '{issuer}', private: true }} }} }} }}, endpoints: [] }};"
    ));
    let folder = TempDir::new().unwrap();
    let data = folder.path().to_str().unwrap();
    let (smtp, letters) = mail_server();
    let mut environment = vec![
        ("DATA_DIR", data),
        ("PUBLIC_URL", "https://a.example"),
        ("SMTP_URL", &smtp),
        ("MAIL_FROM", "shop@a.example"),
    ];
    let run = |command: &str, environment: &[(&str, &str)]| {
        let output = runtime()
            .arg(command)
            .args((command == "serve").then_some("--port=0"))
            .arg(save(&files).path())
            .envs(environment.iter().copied())
            .output()
            .unwrap();
        let text = [output.stdout, output.stderr].concat();
        (output.status.success(), String::from_utf8(text).unwrap())
    };
    for command in ["check", "serve"] {
        let (is_ok, said) = run(command, &environment);
        assert!(!is_ok && said.contains("ACME_CLIENT_ID"), "{said}");
    }
    environment.extend([
        ("ACME_CLIENT_ID", "acme-app"),
        ("ACME_CLIENT_SECRET", "s3cret"),
    ]);
    let (is_ok, said) = run("check", &environment);
    assert!(
        is_ok && said.contains("https://a.example/auth/with/acme/back"),
        "{said}"
    );
    let server = Server::start_with(&files, &[], &environment);

    let get = |path: &str, more: &str| {
        let headers = format!("host: a.example\r\n{more}");
        raw(&server, &format!("GET {path}"), &headers, "")
    };
    let cookie_of = |answer: &Answer, name: &str| {
        let all = answer
            .head
            .lines()
            .filter_map(|line| line.strip_prefix("set-cookie: "));
        let mut found = all.filter(|cookie| cookie.starts_with(&format!("{name}=")));
        let cookie = found.next().unwrap_or_else(|| panic!("{}", answer.head));
        cookie.split(';').next().unwrap().to_string()
    };
    // Returns the cookie and what the provider is asked to put into its token.
    let start = |query: &str, more: &str| {
        let answer = get(&format!("/auth/with/acme?{query}"), more);
        assert_eq!(answer.status, 303, "{}", answer.body);
        let location = url::Url::parse(answer.header("location").unwrap()).unwrap();
        assert!(
            location
                .as_str()
                .starts_with(&format!("{issuer}/authorize?"))
        );
        let pairs: std::collections::HashMap<_, _> = location.query_pairs().into_owned().collect();
        assert_eq!(
            pairs["redirect_uri"],
            "https://a.example/auth/with/acme/back"
        );
        let cookie = cookie_of(&answer, "__Host-with");
        (cookie, pairs["state"].clone(), pairs["nonce"].clone())
    };
    let back = |cookie: &str, state: &str, code: &str, more: &str| {
        let code: String = url::form_urlencoded::byte_serialize(code.as_bytes()).collect();
        let path = format!("/auth/with/acme/back?state={state}&code={code}");
        get(&path, &format!("cookie: {cookie}\r\n{more}"))
    };
    let who = |session: &str| get("/auth/user", &format!("cookie: {session}\r\n")).body;
    let wait = Duration::from_secs(20);

    let page = get("/auth/sign-in?next=/orders", "");
    assert!(
        page.body
            .contains("href=\"/auth/with/acme?next=%2Forders\">Continue with Acme &lt;Co&gt;</a>"),
        "{}",
        page.body
    );

    // A new account, whose address the provider vouches for.
    let (cookie, state, nonce) = start("next=/orders", "");
    let code = format!("s1~Sam@a.example~true~{nonce}");
    let answer = back(&cookie, &state, &code, "");
    assert_eq!(
        answer.header("location"),
        Some("/orders"),
        "{}",
        answer.body
    );
    assert!(
        answer
            .head
            .contains("set-cookie: __Host-with=; Path=/; Max-Age=0")
    );
    let sam = cookie_of(&answer, "__Host-session");
    assert!(
        who(&sam).contains("\"email\":\"sam@a.example\",\"role\":\"customer\""),
        "{}",
        who(&sam)
    );
    // The code works once, and the browser's cookie is needed to use it.
    let again = back(&cookie, &state, &code, "");
    assert_eq!(again.status, 502, "{}", again.body);
    let (_, state, nonce) = start("next=/", "");
    for (cookie, state) in [
        ("", state.as_str()),
        (&cookie, state.as_str()),
        (&cookie, "x"),
    ] {
        let answer = back(cookie, state, &format!("s1~sam@a.example~true~{nonce}"), "");
        assert_eq!(answer.status, 400, "{}", answer.body);
    }
    let (cookie, state, _) = start("next=/", "");
    let wrong = back(&cookie, &state, "s1~sam@a.example~true~other", "");
    assert_eq!(wrong.status, 502, "{}", wrong.body);
    let (cookie, state, _) = start("next=/", "");
    let cancelled = get(
        &format!("/auth/with/acme/back?state={state}&error=access_denied"),
        &format!("cookie: {cookie}\r\n"),
    );
    assert_eq!(cancelled.status, 401, "{}", cancelled.body);

    // Another account of the provider with the same address is not let in.
    let (cookie, state, nonce) = start("next=/", "");
    let answer = back(
        &cookie,
        &state,
        &format!("s9~sam@a.example~true~{nonce}"),
        "",
    );
    assert!(
        answer.status == 409 && answer.body.contains("There is an account"),
        "{}",
        answer.body
    );

    // An address that it does not vouch for gets a link first.
    let (cookie, state, nonce) = start("next=/", "");
    let answer = back(
        &cookie,
        &state,
        &format!("s2~kim@a.example~false~{nonce}"),
        "",
    );
    assert!(
        answer.status == 200 && answer.body.contains("we have sent a link"),
        "{}",
        answer.body
    );
    let letter = letters.recv_timeout(wait).unwrap();
    let link = letter
        .lines()
        .find(|line| line.starts_with("https://a.example/auth/link/"));
    let secret = link.unwrap().rsplit('/').next().unwrap().to_string();
    let page = get(&format!("/auth/link/{secret}"), "");
    assert!(
        page.body
            .contains(&format!("/auth/with/acme?link={secret}")),
        "{}",
        page.body
    );
    // Only from that page, so that nobody can link their account to someone else's.
    let answer = get(
        &format!("/auth/with/acme?link={secret}"),
        "sec-fetch-site: cross-site\r\n",
    );
    assert_eq!(answer.status, 403, "{}", answer.body);
    let (cookie, state, nonce) =
        start(&format!("link={secret}"), "sec-fetch-site: same-origin\r\n");
    let answer = back(
        &cookie,
        &state,
        &format!("s2~kim@a.example~false~{nonce}"),
        "",
    );
    assert_eq!(answer.status, 303, "{}", answer.body);
    let kim = cookie_of(&answer, "__Host-session");
    assert!(who(&kim).contains("kim@a.example"));
    let (cookie, state, nonce) = start("next=/", "");
    let answer = back(
        &cookie,
        &state,
        &format!("s2~other@a.example~false~{nonce}"),
        "",
    );
    assert_eq!(
        answer.status, 303,
        "known accounts need no address: {}",
        answer.body
    );

    // The account page adds and removes them, but never the last way in.
    let account = get("/auth/account", &format!("cookie: {sam}\r\n"));
    assert!(
        account.body.contains("Sam@a.example</small>"),
        "{}",
        account.body
    );
    let remove = |session: &str| {
        let headers = format!("{FORM}cookie: {session}\r\n");
        let body = format!("action=remove-linked&id={issuer}");
        raw(&server, "POST /auth/account", &headers, &body)
    };
    let refused = remove(&sam);
    assert!(
        refused.status == 409 && refused.body.contains("only way"),
        "{}",
        refused.body
    );
    assert_eq!(remove(&kim).status, 409);
    // Kim now has a password, and so can remove it.
    let letter = {
        let email = "email=kim@a.example";
        let headers = format!("{FORM}x-forwarded-for: 5.5.5.5\r\n");
        raw(&server, "POST /auth/email", &headers, email);
        letters.recv_timeout(wait).unwrap()
    };
    let link = letter
        .lines()
        .find(|line| line.starts_with("https://a.example/auth/link/"));
    let path = link
        .unwrap()
        .trim_start_matches("https://a.example")
        .to_string();
    let password = "new=correct+horse+battery&again=correct+horse+battery";
    let answer = raw(&server, &format!("POST {path}"), FORM, password);
    let kim = cookie_of(&answer, "__Host-session");
    assert_eq!(remove(&kim).status, 303);
    let account = get("/auth/account", &format!("cookie: {kim}\r\n"));
    let add = account
        .body
        .split("href=\"/auth/with/acme?add=")
        .nth(1)
        .expect("a link to add");
    let add = add.split('"').next().unwrap().to_string();
    let wrong = get("/auth/with/acme?add=x", &format!("cookie: {kim}\r\n"));
    assert_eq!(wrong.status, 403, "{}", wrong.body);
    let (cookie, state, nonce) = start(&format!("add={add}"), &format!("cookie: {kim}\r\n"));
    let both = format!("{kim}; {cookie}");
    // Sam's account stays Sam's.
    let taken = back(&both, &state, &format!("s1~kim@a.example~true~{nonce}"), "");
    assert_eq!(taken.status, 409, "{}", taken.body);
    let (cookie, state, nonce) = start(&format!("add={add}"), &format!("cookie: {kim}\r\n"));
    let both = format!("{kim}; {cookie}");
    let added = back(
        &both,
        &state,
        &format!("s3~kim@b.example~false~{nonce}"),
        "",
    );
    assert_eq!(
        added.header("location"),
        Some("/auth/account?added"),
        "{}",
        added.body
    );
    let (cookie, state, nonce) = start("next=/", "");
    let answer = back(
        &cookie,
        &state,
        &format!("s3~kim@b.example~false~{nonce}"),
        "",
    );
    assert!(who(&cookie_of(&answer, "__Host-session")).contains("kim@a.example"));
    let all = audit_of(Path::new(data));
    for expected in [
        "  linked.remove  (http://127.0.0.1:",
        "  linked.add  (http://127.0.0.1:",
    ] {
        assert!(all.contains(expected), "{expected} in {all}");
    }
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

    fn auth_data(rp: &str, count: u32, attested: &[u8]) -> Vec<u8> {
        let flags = if attested.is_empty() { 0x05 } else { 0x45 };
        [
            sha256(rp.as_bytes()),
            vec![flags],
            count.to_be_bytes().to_vec(),
            attested.to_vec(),
        ]
        .concat()
    }

    fn client_data(kind: &str, challenge: &str, origin: &str) -> Vec<u8> {
        let data = serde_json::json!({ "type": kind, "challenge": challenge, "origin": origin });
        data.to_string().into_bytes()
    }

    /// What `navigator.credentials.create` gives, as our script sends it.
    fn create(&self, challenge: &str, origin: &str) -> String {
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
        let auth = Self::auth_data("a.example", 0, &attested);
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
        serde_json::json!({
            "clientDataJson": base64url(&data),
            "attestationObject": base64url(&attestation),
        })
        .to_string()
    }

    /// What `navigator.credentials.get` gives.
    fn get(&self, challenge: &str, origin: &str, user: &str, count: u32) -> String {
        let data = Self::client_data("webauthn.get", challenge, origin);
        let auth = Self::auth_data("a.example", count, &[]);
        let message = [auth.clone(), sha256(&data)].concat();
        let random = aws_lc_rs::rand::SystemRandom::new();
        let signature = self.key.sign(&random, &message).unwrap();
        serde_json::json!({
            "id": base64url(&self.id),
            "clientDataJson": base64url(&data),
            "authenticatorData": base64url(&auth),
            "signature": base64url(signature.as_ref()),
            "userHandle": base64url(user.as_bytes()),
            "next": "/orders",
        })
        .to_string()
    }
}

#[test]
fn passkeys_are_not_offered_without_https() {
    let files = module(
        "export default { config: { name: 'test', version: '1', roles: ['customer'], signIn: { signUp: 'invited', password: true, passkeys: true } }, endpoints: [] };",
    );
    let folder = TempDir::new().unwrap();
    let data = folder.path().to_str().unwrap();
    let values = [("DATA_DIR", data), ("PUBLIC_URL", "http://a.example")];
    let server = Server::start_with(&files, &[], &values);
    let host = "host: a.example\r\n";
    let page = raw(&server, "GET /auth/sign-in", host, "");
    assert_eq!(page.status, 200, "{}", page.body);
    assert!(!page.body.contains("data-passkey"), "{}", page.body);
    assert_eq!(raw(&server, "GET /auth/passkey.js", host, "").status, 404);

    let bundle = save(&files);
    let output = runtime()
        .arg("check")
        .arg(bundle.path())
        .envs(values)
        .env("UPDATE_CHECK", "off")
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "{text}");
    assert!(
        text.contains(
            "note  Passkeys are off: browsers have them only where PUBLIC_URL begins with https://"
        ),
        "{text}"
    );
}

#[test]
fn people_sign_in_with_passkeys() {
    let files = module(
        "export default { config: { name: 'test', version: '1', roles: ['customer'], signIn: { signUp: 'invited', password: true, passkeys: true } }, endpoints: [] };",
    );
    let folder = TempDir::new().unwrap();
    let data = folder.path();
    let values = [
        ("DATA_DIR", data.to_str().unwrap()),
        ("PUBLIC_URL", "https://a.example"),
    ];
    let server = Server::start_with(&files, &[], &values);
    let (is_ok, link) = users(&files, data, &["invite", "sam@a.example"]);
    assert!(is_ok, "{link}");
    let link = link.trim().strip_prefix("https://a.example").unwrap();
    let page = raw(&server, &format!("GET {link}"), "host: a.example\r\n", "");
    assert!(
        page.body.contains("This creates your account."),
        "{}",
        page.body
    );
    let password = "new=kettle-lamp-orbit&again=kettle-lamp-orbit";
    let answer = raw(&server, &format!("POST {link}"), FORM, password);
    let (is_ok, again) = users(&files, data, &["link", "sam@a.example"]);
    assert!(is_ok, "{again}");
    let again = again.trim().strip_prefix("https://a.example").unwrap();
    let page = raw(&server, &format!("GET {again}"), "host: a.example\r\n", "");
    assert!(
        page.body
            .contains("You will be signed out everywhere else."),
        "{}",
        page.body
    );
    let sam = answer
        .header("set-cookie")
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();
    let id = {
        let headers = format!("host: a.example\r\ncookie: {sam}\r\n");
        let who = raw(&server, "GET /auth/user", &headers, "").body;
        let who: serde_json::Value = serde_json::from_str(&who).unwrap();
        who["id"].as_str().unwrap().to_string()
    };

    const JSON: &str = "host: a.example\r\norigin: https://a.example\r\ncontent-type: application/json\r\nuser-agent: Mozilla/5.0 (Macintosh) Chrome/150.0 Safari/537.36\r\n";
    let post = |path: &str, cookie: &str, body: &str| {
        let headers = format!("{JSON}cookie: {cookie}\r\n");
        raw(&server, &format!("POST {path}"), &headers, body)
    };
    let challenge = |purpose: &str, cookie: &str| {
        let answer = post(
            "/auth/passkey/options",
            cookie,
            &format!("{{\"for\":\"{purpose}\"}}"),
        );
        assert_eq!(answer.status, 200, "{}", answer.body);
        let options: serde_json::Value = serde_json::from_str(&answer.body).unwrap();
        options["publicKey"]["challenge"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let page = raw(&server, "GET /auth/sign-in", "host: a.example\r\n", "");
    assert!(
        page.body.contains("data-passkey=\"sign-in\""),
        "{}",
        page.body
    );
    let script = raw(&server, "GET /auth/passkey.js", "host: a.example\r\n", "");
    assert!(script.status == 200 && script.body.contains("navigator.credentials.get"));

    // Adding one needs a user who has just signed in.
    let device = Authenticator::new(1);
    let refused = post("/auth/passkey/options", "", "{\"for\":\"add\"}");
    assert_eq!(refused.status, 401, "{}", refused.body);
    let asked = challenge("add", &sam);
    let wrong = post(
        "/auth/passkey/add",
        &sam,
        &device.create(&asked, "https://evil.example"),
    );
    assert_eq!(wrong.status, 400, "{}", wrong.body);
    // Each challenge works once.
    let again = post(
        "/auth/passkey/add",
        &sam,
        &device.create(&asked, "https://a.example"),
    );
    assert_eq!(again.status, 400, "{}", again.body);
    let asked = challenge("add", &sam);
    let added = post(
        "/auth/passkey/add",
        &sam,
        &device.create(&asked, "https://a.example"),
    );
    assert_eq!(added.status, 200, "{}", added.body);
    let account = raw(
        &server,
        "GET /auth/account",
        &format!("host: a.example\r\ncookie: {sam}\r\n"),
        "",
    );
    assert!(
        account.body.contains("Chrome on Mac<br><small>Added"),
        "{}",
        account.body
    );
    let asked = challenge("add", &sam);
    let twice = post(
        "/auth/passkey/add",
        &sam,
        &device.create(&asked, "https://a.example"),
    );
    assert_eq!(twice.status, 409, "{}", twice.body);

    // Signing in.
    let asked = challenge("sign-in", "");
    let answer = post(
        "/auth/passkey/sign-in",
        "",
        &device.get(&asked, "https://a.example", &id, 0),
    );
    assert_eq!(answer.status, 200, "{}", answer.body);
    assert_eq!(answer.body, "{\"next\":\"/orders\"}");
    let session = answer
        .header("set-cookie")
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();
    let who = raw(
        &server,
        "GET /auth/user",
        &format!("host: a.example\r\ncookie: {session}\r\n"),
        "",
    );
    assert!(who.body.contains("sam@a.example"), "{}", who.body);
    let replayed = post(
        "/auth/passkey/sign-in",
        "",
        &device.get(&asked, "https://a.example", &id, 0),
    );
    assert_eq!(replayed.status, 400, "{}", replayed.body);
    for (answer, status) in [
        (
            device.get(&challenge("sign-in", ""), "https://evil.example", &id, 0),
            401,
        ),
        (
            device.get(&challenge("sign-in", ""), "https://a.example", "other", 0),
            401,
        ),
        (
            Authenticator::new(2).get(&challenge("sign-in", ""), "https://a.example", &id, 0),
            401,
        ),
        (device.get("made-up", "https://a.example", &id, 0), 400),
    ] {
        let refused = post("/auth/passkey/sign-in", "", &answer);
        assert_eq!(refused.status, status, "{}", refused.body);
    }
    // A challenge for adding does not sign in.
    let asked = challenge("add", &sam);
    let refused = post(
        "/auth/passkey/sign-in",
        "",
        &device.get(&asked, "https://a.example", &id, 0),
    );
    assert_eq!(refused.status, 400, "{}", refused.body);
    // Other sites cannot use them for their visitors.
    let headers =
        "host: a.example\r\norigin: https://evil.example\r\ncontent-type: application/json\r\n";
    let foreign = raw(
        &server,
        "POST /auth/passkey/options",
        headers,
        "{\"for\":\"sign-in\"}",
    );
    assert_eq!(foreign.status, 403, "{}", foreign.body);

    // A disabled user's passkey does not work, and a removed one neither.
    let (is_ok, said) = users(&files, data, &["disable", "sam@a.example"]);
    assert!(is_ok, "{said}");
    let asked = challenge("sign-in", "");
    let refused = post(
        "/auth/passkey/sign-in",
        "",
        &device.get(&asked, "https://a.example", &id, 0),
    );
    assert_eq!(refused.status, 401, "{}", refused.body);
    let all = audit_of(data);
    assert!(all.contains("Z  sam@a.example  passkey.add\n"), "{all}");
}

/// What `audit` prints.
fn audit_of(data: &Path) -> String {
    let output = runtime()
        .arg("audit")
        .env("DATA_DIR", data)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn serves_the_theme_and_follows_changes() {
    let data = TempDir::new().unwrap();
    let path = data.path().to_str().unwrap();
    let mut files = app(&[("ok", "return 1;")]);
    files.insert("client/index.html".into(), "<p>page".into());
    let server = Server::start_with(&files, &[], &[("DATA_DIR", path)]);

    let css = server.get("/_app/theme.css");
    assert_eq!(css.status, 200);
    assert_eq!(css.header("content-type"), Some("text/css; charset=utf-8"));
    assert!(
        css.body
            .contains("--theme-accent: light-dark(#2950c7, #8fa8ff);"),
        "{}",
        css.body
    );
    let script = server.get("/_app/theme.js");
    assert!(
        script.body.contains("loyal-server-theme"),
        "{}",
        script.body
    );
    assert_eq!(server.get("/_app/logo").status, 404);
    let tag = css.header("etag").unwrap().to_string();
    let condition = format!("if-none-match: {tag}\r\n");
    let same = server.send("GET /_app/theme.css", &condition, "");
    assert_eq!(same.status, 304);

    // Apps that store nothing have no database, and reading makes none.
    let theme = |arguments: &[&str]| {
        let mut command = runtime();
        command.arg("theme").args(arguments).env("DATA_DIR", path);
        command.output().unwrap()
    };
    assert_eq!(
        String::from_utf8_lossy(&theme(&["export"]).stdout).trim(),
        "{\n  \"light\": {},\n  \"dark\": {}\n}"
    );
    assert!(!data.path().join("system.db").exists());

    let file = NamedTempFile::new().unwrap();
    // The first bytes of a PNG.
    let chosen = r##"{"light":{"accent":"#aa0000"},"logo":"iVBORw0KGgo="}"##;
    std::fs::write(file.path(), chosen).unwrap();
    let imported = theme(&["import", file.path().to_str().unwrap()]);
    assert!(
        imported.status.success(),
        "{}",
        String::from_utf8_lossy(&imported.stderr)
    );
    server.expect_log("the theme was changed");
    let changed = server.send("GET /_app/theme.css", &condition, "");
    assert_eq!(changed.status, 200);
    assert!(
        changed.body.contains("light-dark(#aa0000, #8fa8ff)"),
        "{}",
        changed.body
    );
    let logo = server.send("HEAD /_app/logo", "", "");
    assert_eq!(logo.status, 200);
    assert_eq!(logo.header("content-type"), Some("image/png"));
    let exported = String::from_utf8(theme(&["export"]).stdout).unwrap();
    assert!(
        exported.contains("#aa0000") && exported.contains("iVBORw0KGgo="),
        "{exported}"
    );

    // A wrong one changes nothing.
    std::fs::write(file.path(), r#"{"light":{"accent":"red"}}"#).unwrap();
    let refused = theme(&["import", file.path().to_str().unwrap()]);
    assert!(!refused.status.success());
    assert_eq!(
        String::from_utf8(theme(&["export"]).stdout).unwrap(),
        exported
    );

    assert!(theme(&["reset"]).status.success());
    let start = Instant::now();
    while server.send("HEAD /_app/logo", "", "").status != 404 {
        assert!(start.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(50));
    }
    let audit = runtime()
        .arg("audit")
        .env("DATA_DIR", path)
        .output()
        .unwrap();
    let audit = String::from_utf8_lossy(&audit.stdout).into_owned();
    assert!(
        audit.contains("theme.import") && audit.contains("theme.reset"),
        "{audit}"
    );
}

#[test]
fn metrics_are_stored_for_calls_that_succeed_and_name_nobody() {
    let data = TempDir::new().unwrap();
    let path = data.path().to_str().unwrap();
    let files = module(
        "export default { config: { name: 'test', version: '1', metrics: {
             sold: { description: 'Sold', by: ['who'] },
             seen: { description: 'Seen', from: 'page' } } },
           endpoints: [
             ['ok.js', { name: 'ok', path: '/api/ok', access: 'public', handler({ track }) {
                 track('sold', 5, { who: 'kim@a.example', email: 'sam@a.example' }); } }],
             ['bad.js', { name: 'bad', path: '/api/bad', access: 'public', handler({ track }) {
                 track('sold', 100); throw new Error('broken'); } }],
           ] };",
    );
    let server = Server::start_with(&files, &[], &[("DATA_DIR", path)]);
    assert_eq!(server.call("ok", "").status, 200);
    assert_eq!(server.call("bad", "").status, 500);
    let json = "content-type: application/json\r\n";
    for (body, status) in [
        (r#"{"name":"seen"}"#, 204),
        (r#"{"name":"sold"}"#, 400),
        (r#"{"name":"seen","value":7}"#, 400),
    ] {
        let answer = server.send("POST /_app/track", json, body);
        assert_eq!(answer.status, status, "{body}: {}", answer.body);
    }
    assert_eq!(server.get("/_app/track").status, 405);
    // Stored every few seconds, by a thread of its own.
    let metrics = app_data::Folder::new(data.path());
    let started = Instant::now();
    let found = loop {
        let found = match data.path().join("metrics.db").exists() {
            true => metrics.metrics().and_then(|metrics| metrics.since(0)),
            false => Ok(Vec::new()),
        };
        let found = found.unwrap_or_default();
        if found.len() == 2 {
            break found;
        }
        assert!(started.elapsed() < Duration::from_secs(30), "{found:?}");
        std::thread::sleep(Duration::from_millis(200));
    };
    let rows: Vec<_> = found
        .iter()
        .map(|one| (one.name.as_str(), one.labels.as_str(), one.count, one.total))
        .collect();
    assert_eq!(
        rows,
        [("seen", "{}", 1, 1), ("sold", r#"{"who":"other"}"#, 1, 5)]
    );
    for file in ["metrics.db", "metrics.db-wal"] {
        let bytes = std::fs::read(data.path().join(file)).unwrap_or_default();
        assert!(!bytes.windows(9).any(|part| part == b"a.example"), "{file}");
    }
}
