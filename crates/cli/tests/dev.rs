//! Runs `loyal-server dev` and edits the project meanwhile. The development
//! runtime must be next to the CLI, as it is after building the workspace.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::Value;
use tempfile::TempDir;

const ENDPOINT: &str = "const started = Math.random();
    export default { name: 'a', path: '/a', access: 'public', output: { type: 'array', items: { type: 'number' } }, handler: () => [ANSWER, started] };";

struct Dev {
    child: Child,
    project: TempDir,
    output: Arc<Mutex<String>>,
    port: u16,
}

/// As Ctrl-C does. `dev` ends once its runtime has, which frees the data folder.
impl Drop for Dev {
    fn drop(&mut self) {
        let pid = self.child.id().to_string();
        let _ = Command::new("kill").args(["-INT", &pid]).status();
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(15) {
            if let Ok(Some(_)) = self.child.try_wait() {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
        if !std::thread::panicking() {
            panic!("dev did not stop on Ctrl-C");
        }
    }
}

/// Below those that systems give to any connection, which could take it before
/// the command does. Port 0 would do, but is only printed once it works.
fn free_port() -> u16 {
    static NEXT: AtomicU16 = AtomicU16::new(0);
    let first = 20_000 + (std::process::id() % 10_000) as u16;
    loop {
        let port = first + NEXT.fetch_add(1, Ordering::Relaxed);
        if std::net::TcpListener::bind(("127.0.0.1", port)).is_ok() {
            return port;
        }
    }
}

/// `dev` on `port`, with what it says in the output.
fn start(
    base: &Command,
    port: u16,
    project: &TempDir,
    arguments: &[&str],
) -> (Child, Arc<Mutex<String>>) {
    let mut command = Command::new(base.get_program());
    command.args(base.get_args());
    for (name, value) in base.get_envs() {
        match value {
            Some(value) => command.env(name, value),
            None => command.env_remove(name),
        };
    }
    if let Some(folder) = base.get_current_dir() {
        command.current_dir(folder);
    }
    let mut child = command
        .args(["dev", "--port", &port.to_string(), "--admin-port", "0"])
        .args(arguments)
        .arg(project.path())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let output = Arc::new(Mutex::new(String::new()));
    let pipes: [Box<dyn Read + Send>; 2] = [
        Box::new(child.stdout.take().unwrap()),
        Box::new(child.stderr.take().unwrap()),
    ];
    for pipe in pipes {
        let output = output.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(pipe).lines().map_while(Result::ok) {
                *output.lock().unwrap() += &format!("{line}\n");
            }
        });
    }
    (child, output)
}

/// Waits for `dev` to start or stop, and is false if the port was taken. A
/// program listening there is no proof that `dev` does. After a while it gives
/// up, and the test's own waiting says what went wrong.
fn listens(child: &mut Child, output: &Mutex<String>, port: u16) -> bool {
    let start = Instant::now();
    let taken = format!("cannot listen on 127.0.0.1:{port}");
    while start.elapsed() < Duration::from_secs(20) {
        let said = output.lock().unwrap().clone();
        if said.contains(&taken) {
            return false;
        }
        if child.try_wait().unwrap().is_some() {
            // What it said last may still be on its way.
            std::thread::sleep(Duration::from_millis(200));
            return !output.lock().unwrap().contains(&taken);
        }
        if said.contains("ready in") || said.contains("does not build") {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    true
}

impl Dev {
    fn start(files: &[(&str, &str)]) -> Self {
        let project = TempDir::new().unwrap();
        for (name, text) in files {
            save(&project, name, text);
        }
        Self::start_in(project, &[])
    }

    fn start_in(project: TempDir, arguments: &[&str]) -> Self {
        let command = Command::new(env!("CARGO_BIN_EXE_loyal-server"));
        Self::start_with(command, project, arguments)
    }

    /// Another program can take the port between `free_port` and `dev`, so
    /// that happens again on another port.
    fn start_with(command: Command, project: TempDir, arguments: &[&str]) -> Self {
        for _ in 0..5 {
            let port = free_port();
            let (mut child, output) = start(&command, port, &project, arguments);
            if listens(&mut child, &output, port) {
                return Self {
                    child,
                    project,
                    output,
                    port,
                };
            }
            let _ = child.kill();
            let _ = child.wait();
        }
        panic!("no port to listen on");
    }

    fn save(&self, name: &str, text: &str) {
        save(&self.project, name, text);
    }

    /// Waits for `text` in the terminal, and forgets everything up to it.
    fn expect(&self, text: &str) {
        let start = Instant::now();
        loop {
            let mut output = self.output.lock().unwrap();
            if let Some(at) = output.find(text) {
                output.drain(..at + text.len());
                return;
            }
            let is_late = start.elapsed() > Duration::from_secs(20);
            assert!(!is_late, "no {text:?} in:\n{output}");
            drop(output);
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn connect(&self, request: &str, host: &str) -> BufReader<TcpStream> {
        let mut stream = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        let timeout = Some(Duration::from_secs(20));
        stream.set_read_timeout(timeout).unwrap();
        let head = format!("{request} HTTP/1.1\r\nhost: {host}\r\nconnection: close\r\n\r\n");
        stream.write_all(head.as_bytes()).unwrap();
        BufReader::new(stream)
    }

    fn send(&self, request: &str) -> String {
        let mut answer = String::new();
        let mut stream = self.connect(request, "localhost");
        stream.read_to_string(&mut answer).unwrap();
        answer
    }

    fn call(&self) -> Value {
        let answer = self.send("POST /a");
        serde_json::from_str(answer.split_once("\r\n\r\n").unwrap().1).unwrap()
    }

    /// What an open page is told first: the version and the problem.
    fn state(&self) -> (String, Option<String>) {
        let stream = self.connect("GET /_app/_dev/events", "localhost");
        let line = stream.lines().map_while(Result::ok);
        let line = line.into_iter().find(|line| line.starts_with("data: "));
        let state: Value = serde_json::from_str(&line.unwrap()[6..]).unwrap();
        let text = |name: &str| state[name].as_str().map(String::from);
        (text("version").unwrap(), text("problem"))
    }
}

fn save(project: &TempDir, name: &str, text: &str) {
    let path = project.path().join(name);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

/// Releases sign the development runtime with the hardened runtime, under which
/// V8 runs only with the entitlement in release/entitlements.plist.
#[cfg(target_os = "macos")]
#[test]
fn the_development_runtime_of_releases_runs_apps() {
    let cli = std::path::Path::new(env!("CARGO_BIN_EXE_loyal-server"));
    let runtimes = TempDir::new().unwrap();
    let runtime = runtimes.path().join("loyal-server-dev-runtime");
    std::fs::copy(cli.with_file_name("loyal-server-dev-runtime"), &runtime).unwrap();
    let make = concat!(env!("CARGO_MANIFEST_DIR"), "/../../release/make.sh");
    let signed = Command::new(make)
        .arg("sign")
        .arg(&runtime)
        .output()
        .unwrap();
    assert!(signed.status.success(), "{signed:?}");
    let shown = Command::new("codesign")
        .args(["--display", "--verbose"])
        .arg(&runtime)
        .output()
        .unwrap();
    let shown = String::from_utf8_lossy(&shown.stderr);
    assert!(shown.contains("runtime"), "not hardened: {shown}");

    let project = TempDir::new().unwrap();
    save(
        &project,
        "app.config.ts",
        "export default { name: 'a', version: '1' }",
    );
    save(&project, "endpoints/a.ts", &ENDPOINT.replace("ANSWER", "1"));
    let mut command = Command::new(cli);
    command.env("LOYAL_SERVER_RUNTIMES", runtimes.path());
    let dev = Dev::start_with(command, project, &[]);
    dev.expect("  POST   /a\n");
    assert_eq!(dev.call()[0], 1);
}

#[test]
fn saving_updates_the_app() {
    let dev = Dev::start(&[
        ("app.config.ts", "export default {"),
        ("endpoints/a.ts", &ENDPOINT.replace("ANSWER", "1")),
        ("client/index.html", "<head></head><p>one"),
    ]);
    // Nothing works yet, but the browser can wait here for the first version.
    dev.expect("started: this does not build");
    let page = dev.send("GET /");
    assert!(page.starts_with("HTTP/1.1 503"), "{page}");
    assert!(page.contains("/_app/_dev/page.js"), "{page}");
    let (version, problem) = dev.state();
    assert_eq!(version, "");
    assert!(problem.unwrap().contains("app.config.ts"));

    dev.save(
        "app.config.ts",
        "export default { name: 'a', version: '1' }",
    );
    dev.expect("  POST   /a\n");
    dev.expect("app.config.ts: ready in");
    let (first, problem) = dev.state();
    assert_eq!(problem, None);
    let page = dev.send("GET /");
    assert!(page.contains("<p>one"), "{page}");
    assert!(
        page.contains(&format!("data-version=\"{first}\"")),
        "{page}"
    );
    let loaded = dev.call();
    assert_eq!(loaded[0], 1);

    // The front end changes, and the loaded endpoints stay.
    dev.save("client/index.html", "<head></head><p>two");
    dev.expect("client/index.html: ready in");
    assert!(dev.send("GET /").contains("<p>two"));
    assert_eq!(dev.call(), loaded);
    let (second, _) = dev.state();
    assert_ne!(first, second);

    dev.save("endpoints/a.ts", &ENDPOINT.replace("ANSWER", "2"));
    dev.expect("endpoints/a.ts: ready in");
    assert_eq!(dev.call()[0], 2);
    let list = || {
        let list = dev.project.path().join(".loyal-server/endpoints.d.ts");
        std::fs::read_to_string(list).unwrap()
    };
    assert!(!list().contains("endpoints/b.js"));
    dev.save(
        "endpoints/b.ts",
        "export default { name: 'b', path: '/b', access: 'public', handler() {} }",
    );
    dev.expect("endpoints/b.ts: ready in");
    assert!(list().contains("endpoints/b.js"), "{}", list());
    let (third, _) = dev.state();

    // One problem from the bundler, two from loading, and one in the page. Each
    // leaves the last version running.
    for (file, text, expected) in [
        (
            "endpoints/a.ts",
            "import 'fs'; export default {}",
            "which endpoints cannot use",
        ),
        (
            "endpoints/a.ts",
            "",
            "the default export must be an endpoint",
        ),
        ("endpoints/a.ts", "throw new Error('top')", "Error: top"),
        (
            "client/index.html",
            "<head></head><script type=module src=x.js></script>",
            "x.js",
        ),
    ] {
        dev.save(file, text);
        dev.expect("this does not build");
        dev.expect("is still running");
        let (version, problem) = dev.state();
        assert_eq!(version, third);
        let problem = problem.unwrap();
        assert!(problem.contains(expected), "{problem}");
        assert_eq!(dev.call()[0], 2);
        assert!(dev.send("GET /").contains("<p>two"));
        dev.save("endpoints/a.ts", &ENDPOINT.replace("ANSWER", "2"));
        dev.save("client/index.html", "<head></head><p>two");
        dev.expect("ready in");
        assert_eq!(dev.state(), (third.clone(), None));
    }
}

#[test]
fn migrations_run_when_they_are_saved() {
    let config = "export default { name: 'shop', version: '1' };";
    let mut dev = Dev::start(&[("app.config.ts", config), ("endpoints/a.ts", ENDPOINT)]);
    dev.expect("ready in");
    let data = dev.project.path().join(".data");
    assert!(!data.exists(), "there is nothing to store");

    let file = "migrations/20260101000000_a.sql";
    dev.save(file, "-- TODO");
    dev.expect("there is no SQL in it yet");
    dev.save(file, "CREATE TABLE a (b TEXT) STRICT");
    dev.expect("made a new database. Migrations: 1\n");
    dev.expect("ready in");
    assert!(data.join("app.db").exists());
    dev.save("migrations/20260102000000_b.sql", "DROP TABLE c;");
    dev.expect("20260102000000_b.sql:1:1: no such table: c");
    dev.save("migrations/20260102000000_b.sql", "DROP TABLE a;");
    dev.expect("running the migration 20260102000000_b.sql");
    dev.expect("ready in");
    dev.save(file, "CREATE TABLE a (c TEXT) STRICT");
    dev.expect("has changed since it ran");
    dev.expect("loyal-server dev --reset");

    let (empty, other) = (TempDir::new().unwrap(), TempDir::new().unwrap());
    let project = std::mem::replace(&mut dev.project, empty);
    let link = other.path().join("project");
    std::os::unix::fs::symlink(project.path(), &link).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_loyal-server"))
        .args(["dev", "--reset", "--port", "0", "--admin-port", "0"])
        .arg(&link)
        .output()
        .unwrap();
    let error = String::from_utf8(output.stderr).unwrap();
    assert!(error.contains("another server is using it"), "{error}");
    drop(dev);
    let dev = Dev::start_in(project, &["--reset"]);
    dev.expect("Deleted the old database");
    dev.expect("made a new database. Migrations: 2\n");
    dev.expect("ready in");
}

#[test]
fn a_seed_fills_only_new_databases() {
    let endpoint = "import { sql } from 'loyal-server';
    export default { name: 'a', path: '/a', access: 'public', db: { read: ['a'] }, output: { type: 'array', items: { type: 'number' } },
      handler: async ({ db }) => (await db.all(sql`SELECT n FROM a ORDER BY n`)).map((row) => row.n) };";
    let seed = |body: &str| {
        format!(
            "import {{ defineSeed, sql }} from 'loyal-server';
export default defineSeed(async ({{ db }}) => {{
  await db.run(sql`INSERT INTO a VALUES (1)`);
  {body}
}});"
        )
    };
    let mut dev = Dev::start(&[
        (
            "app.config.ts",
            "export default { name: 'shop', version: '1' };",
        ),
        ("endpoints/a.ts", endpoint),
        (
            "migrations/20260101000000_a.sql",
            "CREATE TABLE a (n INTEGER) STRICT",
        ),
        ("seed.ts", &seed("throw new Error('why');")),
    ]);
    // Nothing is kept, or the next attempt would add its rows to those of this one.
    dev.expect("seed.ts failed: Error: why\n        at Object.handler (seed.ts:4:9)");
    assert!(!dev.project.path().join(".data/app.db").exists());
    let problem = "seed.ts must have a function as its default export";
    dev.save("seed.ts", "export const a = 1;");
    dev.expect(problem);
    dev.save("seed.ts", &seed(""));
    dev.expect("made a new database. Migrations: 1, and seed.ts");
    dev.expect("ready in");
    assert_eq!(dev.call(), serde_json::json!([1]));
    dev.save(
        "seed.ts",
        &seed("await db.run(sql`INSERT INTO a VALUES (2)`);"),
    );
    dev.expect("seed.ts only fills new databases");
    dev.expect("ready in");
    assert_eq!(dev.call(), serde_json::json!([1]));

    let project = std::mem::replace(&mut dev.project, TempDir::new().unwrap());
    drop(dev);
    let dev = Dev::start_in(project, &[]);
    dev.expect("ready in");
    assert_eq!(dev.call(), serde_json::json!([1]));
    let mut dev = dev;
    let project = std::mem::replace(&mut dev.project, TempDir::new().unwrap());
    drop(dev);
    let dev = Dev::start_in(project, &["--reset"]);
    dev.expect("ready in");
    assert_eq!(dev.call(), serde_json::json!([1, 2]));
}

#[test]
fn failed_calls_are_explained() {
    let dev = Dev::start(&[
        (
            "app.config.ts",
            "export default { name: 'a', version: '1' }",
        ),
        (
            "endpoints/a.ts",
            "export default { name: 'a', path: '/a', access: 'public',\n  handler() { throw new Error('why') } }",
        ),
    ]);
    dev.expect("started: ready in");
    let error = &dev.call()["error"];
    assert_eq!(error["message"], "Internal error");
    let detail = error["detail"].as_str().unwrap();
    assert!(detail.contains("Error: why"), "{detail}");
    assert!(detail.contains("endpoints/a.ts:2:21"), "{detail}");
    dev.expect("a: failed: Error: why");

    let mut answer = String::new();
    let mut stream = dev.connect("POST /a", "evil.example");
    stream.read_to_string(&mut answer).unwrap();
    assert!(answer.starts_with("HTTP/1.1 403"), "{answer}");
}

#[test]
fn environment_values_can_change() {
    let dev = Dev::start(&[
        (
            "app.config.ts",
            "export default { name: 'a', version: '1', env: { KEY: {} } }",
        ),
        (
            "endpoints/a.ts",
            "export default { name: 'a', path: '/a', access: 'public', output: { type: 'string' }, handler: ({ env }) => env.KEY }",
        ),
    ]);
    dev.expect("started: this does not build");
    dev.expect("not set: KEY");
    dev.save(".env", "KEY=one");
    dev.expect(".env: ready in");
    assert_eq!(dev.call(), "one");
    dev.save(".env", "KEY='two");
    dev.expect(".env:1: the quotes do not match");
    assert_eq!(dev.call(), "one");
    dev.save(".env", "KEY='two'");
    while dev.call() != "two" {
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn settings_change_without_a_new_build() {
    let dev = Dev::start(&[
        (
            "app.config.ts",
            "import { schema } from 'loyal-server';
             export default { name: 'a', version: '1', settings: { text: schema.string().default('one') }, features: { gate: 'Opens it' } }",
        ),
        (
            "endpoints/a.ts",
            "export default { name: 'a', path: '/a', access: 'public', output: { type: 'string' }, handler: ({ settings, features }) => settings.text + features.gate }",
        ),
    ]);
    dev.expect("started: ready in");
    assert_eq!(dev.call(), "onefalse");
    let settings = |arguments: &[&str]| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_loyal-server"));
        command.arg("settings").args(arguments).arg("--project");
        let output = command.arg(dev.project.path()).output().unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap()
    };
    assert_eq!(settings(&["set", "text", "two"]), "text is now \"two\"\n");
    settings(&["set", "gate", "on"]);
    let start = Instant::now();
    while dev.call() != "twotrue" {
        assert!(start.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(50));
    }
    let text = settings(&[]);
    assert!(
        text.contains("text = \"two\"  (default: \"one\")"),
        "{text}"
    );
}

#[test]
fn signing_in_takes_one_click() {
    let dev = Dev::start(&[
        (
            "app.config.ts",
            "export default { name: 'a', version: '1', roles: ['customer', 'staff'], signIn: { signUp: 'open', password: true } }",
        ),
        (
            "endpoints/a.ts",
            "export default { name: 'a', path: '/a', access: ['staff'], output: { type: 'string' }, handler: ({ user }) => user.id }",
        ),
    ]);
    dev.expect("started: ready in");
    assert_eq!(dev.call()["error"]["code"], "sign_in_required");
    let page = dev.send("GET /auth/sign-in?next=/b%3Fc=1");
    let action = "/auth/sign-in?role=staff&amp;next=%2Fb%3Fc%3D1";
    assert!(
        page.contains(action) && page.contains("staff@dev.test"),
        "{page}"
    );
    let answer = dev.send(&format!("POST {}", action.replace("&amp;", "&")));
    assert!(answer.contains("location: /b?c=1\r\n"), "{answer}");
    let cookie = answer.split("set-cookie: ").nth(1).expect("a cookie");
    let cookie = cookie.split(';').next().unwrap();
    assert!(cookie.starts_with("session-a="), "{cookie}");
    let origin = format!("http://localhost:{}", dev.port);
    let headers = format!(
        "localhost:{}\r\norigin: {origin}\r\ncookie: {cookie}",
        dev.port
    );
    let mut answer = String::new();
    let mut reader = dev.connect("POST /a", &headers);
    reader.read_to_string(&mut answer).unwrap();
    assert!(answer.ends_with("\"dev-staff\""), "{answer}");
    assert!(dev.send("POST /auth/sign-in?role=boss").contains("400"));

    // The form of finished apps works too, with letters in the terminal.
    assert!(page.contains("name=\"password\""), "{page}");
    assert!(page.contains("name=\"next\" value=\"/b?c=1\""), "{page}");
    let form = |path: &str, body: &str| {
        let headers = format!(
            "localhost:{}\r\norigin: {origin}\r\nconnection: close\r\ncontent-type: application/x-www-form-urlencoded\r\ncontent-length: {}\r\n\r\n{body}",
            dev.port,
            body.len()
        );
        let mut answer = String::new();
        let mut reader = dev.connect(&format!("POST {path}"), &headers);
        reader.read_to_string(&mut answer).unwrap();
        answer
    };
    assert!(form("/auth/email", "email=sam@a.example").contains("Look at your email"));
    dev.expect("an email to sam@a.example: Create your account for a");
    dev.expect(&format!("http://localhost:{}/auth/link/", dev.port));
    let start = Instant::now();
    let secret = loop {
        let output = dev.output.lock().unwrap().clone();
        if let Some((secret, _)) = output.split_once('\n') {
            break secret.to_string();
        }
        assert!(start.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(20));
    };
    let new = "new=kettle-lamp-orbit&again=kettle-lamp-orbit";
    let answer = form(&format!("/auth/link/{secret}"), new);
    assert!(answer.contains("set-cookie: session-a="), "{answer}");
    let right = "email=sam@a.example&password=kettle-lamp-orbit&next=/b";
    assert!(form("/auth/sign-in", right).contains("location: /b\r\n"));
    let mut answer = String::new();
    let other = "localhost\r\norigin: https://evil.example";
    let mut reader = dev.connect("POST /auth/sign-in?role=staff", other);
    reader.read_to_string(&mut answer).unwrap();
    assert!(answer.contains(" 403 "), "{answer}");
}

#[test]
fn type_errors_do_not_hold_up_the_app() {
    let dev = Dev::start(&[
        (
            "app.config.ts",
            "export default { name: 'a', version: '1' }",
        ),
        ("endpoints/a.ts", &ENDPOINT.replace("ANSWER", "1")),
        ("lib/b.ts", "export const b: string = 1;"),
    ]);
    dev.expect("started: ready in");
    dev.expect("Type errors:\nlib/b.ts:1:14: ");
    assert_eq!(dev.call()[0], 1);
    dev.save("lib/b.ts", "export const b: string = '';");
    dev.expect("No more type errors");
}

/// The command writes inside the project, which must not start another build.
#[test]
fn a_front_end_with_its_own_build_does_not_build_forever() {
    let dev = Dev::start(&[
        (
            "app.config.ts",
            "export default { name: 'a', version: '1', client: { output: 'web/out',
               command: 'mkdir -p web/out; date > web/out/time; cp web/in.html web/out/index.html; cp web/in.html web/copy' } }",
        ),
        ("web/in.html", "one"),
    ]);
    dev.expect("started: ready in");
    assert!(dev.send("GET /").contains("one"));
    // It is outside the output folder, so it leads to one more build.
    dev.expect("web/copy: ready in");
    dev.save("web/in.html", "two");
    dev.expect("web/in.html: ready in");
    assert!(dev.send("GET /").contains("two"));
    std::thread::sleep(Duration::from_secs(2));
    let output = dev.output.lock().unwrap().clone();
    assert!(output.matches("ready in").count() <= 1, "{output}");
}

#[test]
fn nothing_stays_behind() {
    let mut dev = Dev::start(&[(
        "app.config.ts",
        "export default { name: 'a', version: '1' }",
    )]);
    dev.expect("started: ready in");
    dev.child.kill().unwrap();
    dev.child.wait().unwrap();
    let start = Instant::now();
    while TcpStream::connect(("127.0.0.1", dev.port)).is_ok() {
        assert!(start.elapsed() < Duration::from_secs(5), "it still answers");
        std::thread::sleep(Duration::from_millis(50));
    }
}
