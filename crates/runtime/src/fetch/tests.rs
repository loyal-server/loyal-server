//! Tries to get somewhere that the list does not allow.

use std::net::{IpAddr, Ipv4Addr};
use std::sync::Mutex;
use std::time::Duration;

use serde_json::Value;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;
use tokio_rustls::rustls::crypto::aws_lc_rs;
use tokio_rustls::rustls::pki_types::PrivateKeyDer;
use tokio_rustls::rustls::{RootCertStore, ServerConfig};

use super::hosts::{find, is_public};
use super::*;

fn allowed(entries: &[Value]) -> Vec<Allowed> {
    let parse = |entry| Allowed::parse(entry).unwrap();
    entries.iter().map(parse).collect()
}

#[test]
fn entries_are_exact_hosts() {
    for host in [
        "api.example.com",
        "api.example.com:8443",
        "8.8.8.8",
        "[2606:4700::1111]",
        "xn--bcher-kva.example",
    ] {
        let entry = Allowed::parse(&json!(host)).unwrap();
        assert_eq!((entry.host.as_str(), entry.private), (host, false));
    }
    for host in ["localhost:9000", "10.0.0.5", "[::1]:80", "db.internal"] {
        let entry = json!({ "host": host, "private": true });
        assert!(Allowed::parse(&entry).unwrap().private);
    }
    for (entry, problem) in [
        (json!("https://api.example.com"), "only a host"),
        (json!("api.example.com/v1"), "only a host"),
        (json!("user@api.example.com"), "only a host"),
        (json!("api.example.com "), "only a host"),
        (json!("api.example.com\n"), "only a host"),
        (json!("*.example.com"), "no wildcards"),
        (json!("*"), "no wildcards"),
        (json!("API.example.com"), "as \"api.example.com\""),
        (json!("api.example.com:443"), "as \"api.example.com\""),
        (json!("bücher.example"), "as \"xn--bcher-kva.example\""),
        (json!("%61pi.example.com"), "as \"api.example.com\""),
        (json!("2130706433"), "as \"127.0.0.1\""),
        (json!(""), "must be a host"),
        (json!("a:b"), "must be a host"),
        (json!("api.example.com:99999"), "must be a host"),
        (json!(5), "must be a host"),
        (json!({ "private": true }), "must be a host"),
        (
            json!({ "host": "a.example", "privat": true }),
            "must be a host",
        ),
        (json!("localhost"), "not on the internet"),
        (json!("a.localhost:80"), "not on the internet"),
        (json!("127.0.0.1"), "not on the internet"),
        (json!("169.254.169.254"), "not on the internet"),
        (json!("[::1]"), "not on the internet"),
        (json!("[::ffff:7f00:1]"), "not on the internet"),
    ] {
        let found = Allowed::parse(&entry).unwrap_err();
        assert!(found.contains(problem), "{entry}: {found}");
    }
}

#[test]
fn only_the_exact_host_fits() {
    let list = allowed(&[
        json!("api.example"),
        json!("api.example:8443"),
        json!({ "host": "localhost:9000", "private": true }),
        json!({ "host": "127.0.0.1:80", "private": true }),
    ]);
    let goes_to = |url: &str| {
        let url = Url::parse(url).unwrap();
        find(&list, &url).map(|allowed| allowed.host.clone())
    };
    for (url, host) in [
        ("https://api.example/a?b#c", "api.example"),
        ("https://API.EXAMPLE:443/", "api.example"),
        ("https://api.example:8443/", "api.example:8443"),
        // The same host, written in another way.
        ("https://ap%69.example/", "api.example"),
        ("https:\\\\api.example\\@evil.example/", "api.example"),
        ("https:api.example", "api.example"),
        ("http://localhost:9000/", "localhost:9000"),
        ("https://localhost:9000/", "localhost:9000"),
        ("http://0x7f.1/", "127.0.0.1:80"),
    ] {
        assert_eq!(goes_to(url).as_deref(), Ok(host), "{url}");
    }
    for url in [
        "https://evil.example/",
        "https://api.example.evil.example/",
        "https://evil-api.example/",
        "https://sub.api.example/",
        "https://api.example./",
        "https://api.example:444/",
        "https://evil.example/api.example",
        "https://evil.example#api.example",
        "https://evil.example?@api.example",
        "https://evil.example\\@api.example/",
        "https://api.example@evil.example/",
        "https://api.example:443@evil.example/",
        "https://user@api.example/",
        "https://user:word@api.example/",
        "https://api.example%2eevil.example/",
        "https://api.example\t.evil.example/",
        "http://api.example/",
        "http://api.example:443/",
        "http://api.example:8443/",
        "http://localhost/",
        "http://localhost:9001/",
        "http://127.0.0.1:9000/",
        "http://[::1]:9000/",
        "http://[::ffff:127.0.0.1]/",
        "ftp://api.example/",
        "ws://localhost:9000/",
        "file:///etc/passwd",
        "data:text/plain,a",
        "javascript:1",
    ] {
        assert!(goes_to(url).is_err(), "{url}");
    }
}

#[test]
fn knows_which_addresses_are_public() {
    for ip in [
        "1.1.1.1",
        "100.63.255.255",
        "100.128.0.1",
        "172.15.0.1",
        "172.32.0.1",
        "169.253.0.1",
        "192.0.1.1",
        "198.17.0.1",
        "223.255.255.255",
        "2606:4700::1111",
        "2001:4860:4860::8888",
        "::ffff:1.1.1.1",
        "64:ff9b::1.1.1.1",
    ] {
        assert!(is_public(ip.parse().unwrap()), "{ip}");
    }
    for ip in [
        "0.0.0.0",
        "0.1.2.3",
        "10.0.0.1",
        "100.64.0.1",
        "100.100.100.200",
        "127.0.0.1",
        "127.1.2.3",
        "168.63.129.16",
        "169.254.169.254",
        "172.16.0.1",
        "172.31.255.255",
        "192.0.0.192",
        "192.0.2.1",
        "192.88.99.1",
        "192.168.1.1",
        "198.18.0.1",
        "198.19.255.255",
        "198.51.100.1",
        "203.0.113.1",
        "224.0.0.1",
        "240.0.0.1",
        "255.255.255.255",
        "::",
        "::1",
        "::7f00:1",
        "::ffff:127.0.0.1",
        "::ffff:169.254.169.254",
        "::ffff:0:127.0.0.1",
        "64:ff9b::10.0.0.1",
        "64:ff9b::169.254.169.254",
        "64:ff9b:1::1.1.1.1",
        "100::1",
        "2001::1",
        "2001:db8::1",
        "2002:7f00:1::",
        "2002:101:101::1",
        "3fff::1",
        "5f00::1",
        "fc00::1",
        "fd00:ec2::254",
        "fe80::1",
        "fec0::1",
        "ff02::1",
    ] {
        assert!(!is_public(ip.parse().unwrap()), "{ip}");
    }
}

/// A server that answers by path, and keeps what it was sent.
struct Other {
    port: u16,
    requests: Arc<Mutex<Vec<String>>>,
}

impl Other {
    async fn start(answer: impl Fn(&str) -> String + Send + Sync + 'static) -> Self {
        Self::with(None, answer).await
    }

    async fn with(
        tls: Option<TlsAcceptor>,
        answer: impl Fn(&str) -> String + Send + Sync + 'static,
    ) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let (all, answer) = (requests.clone(), Arc::new(answer));
        tokio::spawn(async move {
            loop {
                let (stream, _) = listener.accept().await.unwrap();
                let (tls, answer, all) = (tls.clone(), answer.clone(), all.clone());
                tokio::spawn(async move {
                    match tls {
                        None => Self::talk(stream, &*answer, &all).await,
                        Some(tls) => {
                            if let Ok(stream) = tls.accept(stream).await {
                                Self::talk(stream, &*answer, &all).await;
                            }
                        }
                    }
                });
            }
        });
        Self { port, requests }
    }

    async fn talk(
        mut stream: impl AsyncRead + AsyncWrite + Unpin,
        answer: &(impl Fn(&str) -> String + ?Sized),
        all: &Mutex<Vec<String>>,
    ) {
        let mut request = Vec::new();
        loop {
            if stream.read_buf(&mut request).await.unwrap_or(0) == 0 {
                return;
            }
            let text = String::from_utf8_lossy(&request);
            let Some((head, body)) = text.split_once("\r\n\r\n") else {
                continue;
            };
            let length = head
                .lines()
                .find_map(|l| l.strip_prefix("content-length: "));
            if body.len() >= length.map_or(0, |length| length.parse().unwrap()) {
                break;
            }
        }
        let text = String::from_utf8_lossy(&request).to_string();
        let path = text.split(' ').nth(1).unwrap().to_string();
        all.lock().unwrap().push(text);
        let _ = stream.write_all(answer(&path).as_bytes()).await;
        // Never ends by itself.
        if path == "/hang" {
            let _ = stream.read_u8().await;
            all.lock().unwrap().push("closed".into());
        }
    }

    fn host(&self, name: &str) -> Value {
        json!({ "host": format!("{name}:{}", self.port), "private": true })
    }

    fn requests(&self) -> Vec<String> {
        self.requests.lock().unwrap().clone()
    }
}

fn ok(body: &str) -> String {
    format!(
        "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nx-a: 1\r\nX-A: 2\r\n\r\n{body}",
        body.len()
    )
}

fn redirect(status: u16, location: &str) -> String {
    format!("HTTP/1.1 {status} x\r\nlocation: {location}\r\ncontent-length: 0\r\n\r\n")
}

/// Looks hosts up in `names`, and counts how often.
struct Names(&'static [(&'static str, &'static [&'static str])]);

impl Names {
    fn network(self, roots: RootCertStore) -> (Network, Arc<Mutex<Vec<String>>>) {
        let lookups = Arc::new(Mutex::new(Vec::new()));
        let seen = lookups.clone();
        let lookup = move |host: String| -> Pending<std::io::Result<Vec<IpAddr>>> {
            let found = self.0.iter().find(|(name, _)| *name == host);
            let found = found.map(|(_, ips)| ips.iter().map(|ip| ip.parse().unwrap()).collect());
            seen.lock().unwrap().push(host);
            Box::pin(async move { found.ok_or(std::io::ErrorKind::NotFound.into()) })
        };
        (Network::with(roots, Box::new(lookup)), lookups)
    }
}

const LOCAL: Names = Names(&[("a.example", &["127.0.0.1"]), ("b.example", &["127.0.0.1"])]);

fn fetcher(entries: &[Value], network: Network) -> Fetcher {
    let agent = "shop/1.0".to_string();
    Fetcher::new(allowed(entries), agent, Outside::Network(network))
}

fn local(entries: &[Value]) -> Fetcher {
    fetcher(entries, LOCAL.network(RootCertStore::empty()).0)
}

async fn ask(fetcher: &Fetcher, question: Value) -> Value {
    let given = fetcher.answer(&question.to_string()).await;
    serde_json::from_str(given.json.get()).unwrap()
}

fn get(url: impl std::fmt::Display) -> Value {
    json!({ "url": url.to_string(), "method": "GET", "headers": {}, "body": "" })
}

/// The error, which must contain `text`.
#[track_caller]
fn refused(answer: &Value, text: &str) {
    let error = answer["error"]
        .as_str()
        .unwrap_or_else(|| panic!("{answer}"));
    assert!(error.contains(text), "{text}: {error}");
}

#[tokio::test]
async fn sends_and_receives() {
    let other = Other::start(|path| match path {
        "/bytes" => {
            "HTTP/1.1 404 x\r\ntransfer-encoding: chunked\r\n\r\n1\r\n\x01\r\n0\r\n\r\n".into()
        }
        _ => ok("h\u{e9}"),
    })
    .await;
    let port = other.port;
    let fetcher = local(&[other.host("a.example")]);
    let question = json!({
        "url": format!("http://a.example:{port}/a%20b?c=d e#f"),
        "method": "POST",
        "headers": { "X-Key": "k", "Content-Type": "text/plain" },
        "body": { "base64": "AGE=" },
    });
    let answer = ask(&fetcher, question).await;
    let headers = json!({ "content-length": "3", "x-a": "1, 2" });
    assert_eq!(
        answer,
        json!({ "status": 200, "headers": headers, "body": "h\u{e9}" })
    );
    let request = &other.requests()[0];
    assert!(
        request.starts_with("POST /a%20b?c=d%20e HTTP/1.1\r\n"),
        "{request}"
    );
    for line in [
        &format!("host: a.example:{port}"),
        "x-key: k",
        "content-type: text/plain",
        "content-length: 2",
        "user-agent: shop/1.0",
        "accept-encoding: identity",
        "connection: close",
    ] {
        assert!(
            request.contains(&format!("\r\n{line}\r\n")),
            "{line}: {request}"
        );
    }
    assert!(request.ends_with("\r\n\r\n\0a"));
    let answer = ask(&fetcher, get(format!("http://a.example:{port}/bytes"))).await;
    assert_eq!(
        (&answer["status"], &answer["body"]),
        (&json!(404), &json!("\u{1}"))
    );
}

#[tokio::test]
async fn refuses_hosts_that_lead_to_private_addresses() {
    let other = Other::start(|_| ok("secret")).await;
    let names = Names(&[
        ("a.example", &["127.0.0.1"]),
        ("b.example", &["::ffff:127.0.0.1", "169.254.169.254"]),
        ("c.example", &[]),
    ]);
    let (network, lookups) = names.network(RootCertStore::empty());
    let host = |name| format!("{name}.example:{}", other.port);
    let entries = ["a", "b", "c", "d"].map(|name| json!(host(name)));
    let fetcher = fetcher(&entries, network);
    for (name, problem) in [
        ("a", "private network"),
        ("b", "private network"),
        ("c", "not found"),
        ("d", "not found"),
    ] {
        let answer = ask(&fetcher, get(format!("https://{}/", host(name)))).await;
        refused(&answer, problem);
        // Says which, but not where it leads.
        refused(&answer, &host(name));
        assert!(!answer.to_string().contains("127.0"), "{answer}");
    }
    // Each was looked up once, so nothing could change between check and use.
    assert_eq!(lookups.lock().unwrap().len(), 4);
    assert_eq!(other.requests(), [""; 0]);
}

#[tokio::test]
async fn checks_every_redirect() {
    let target = Other::start(|_| ok("secret")).await;
    let outside = target.port;
    let other = Other::start(move |path| match path {
        "/elsewhere" => redirect(302, &format!("http://a.example:{outside}/")),
        "/evil" => redirect(307, "//evil.example/"),
        "/metadata" => redirect(301, "http://169.254.169.254/latest/meta-data"),
        "/file" => redirect(302, "file:///etc/passwd"),
        "/user" => redirect(302, "http://user@a.example/"),
        "/broken" => redirect(302, "http://["),
        "/loop" => redirect(302, "/loop"),
        "/5" | "/4" | "/3" | "/2" | "/1" => {
            let left: u8 = path[1..].parse().unwrap();
            redirect(308, &format!("{}", left - 1))
        }
        "/no-location" => "HTTP/1.1 302 x\r\ncontent-length: 2\r\n\r\nhi".into(),
        _ => ok("fine"),
    })
    .await;
    let fetcher = local(&[other.host("a.example")]);
    let start = format!("http://a.example:{}", other.port);
    for (path, problem) in [
        ("elsewhere", "is not in \"fetch.allow\""),
        ("evil", "evil.example:80 is not in"),
        ("metadata", "169.254.169.254:80 is not in"),
        ("file", "must start with https"),
        ("user", "user name"),
        ("broken", "not valid"),
        ("loop", "more than 5 redirects"),
    ] {
        refused(
            &ask(&fetcher, get(format!("{start}/{path}"))).await,
            problem,
        );
    }
    assert_eq!(target.requests(), [""; 0]);
    let answer = ask(&fetcher, get(format!("{start}/5"))).await;
    assert_eq!(answer["body"], "fine");
    let answer = ask(&fetcher, get(format!("{start}/no-location"))).await;
    assert_eq!(
        (&answer["status"], &answer["body"]),
        (&json!(302), &json!("hi"))
    );
}

#[tokio::test]
async fn redirects_do_not_take_secrets_along() {
    let target = Other::start(|_| ok("")).await;
    let port = target.port;
    let other = Other::start(move |path| match path {
        "/" => ok(""),
        "/same/303" => redirect(303, "/"),
        "/same/307" => redirect(307, "/"),
        path => {
            let (_, status) = path.rsplit_once('/').unwrap();
            // Only the port is another.
            redirect(
                status.parse().unwrap(),
                &format!("http://a.example:{port}/"),
            )
        }
    })
    .await;
    let fetcher = local(&[other.host("a.example"), target.host("a.example")]);
    let send = async |method: &str, path: &str| {
        let headers =
            json!({ "Authorization": "s", "cookie": "s", "x-b": "b", "content-type": "t" });
        let url = format!("http://a.example:{}{path}", other.port);
        let question = json!({ "url": url, "method": method, "headers": headers, "body": "data" });
        let answer = ask(&fetcher, question).await;
        assert_eq!(answer["status"], 200, "{answer}");
    };
    for (method, path, expected, keeps_body, keeps_secrets) in [
        ("POST", "/same/303", "GET", false, true),
        ("POST", "/same/307", "POST", true, true),
        ("POST", "/other/301", "GET", false, false),
        ("POST", "/other/302", "GET", false, false),
        ("PUT", "/other/302", "PUT", true, false),
        ("DELETE", "/other/303", "GET", false, false),
        ("POST", "/other/308", "POST", true, false),
    ] {
        send(method, path).await;
        let last = if keeps_secrets { &other } else { &target }.requests();
        let last = last.last().unwrap();
        assert!(
            last.starts_with(&format!("{expected} / ")),
            "{path}: {last}"
        );
        assert!(last.contains("x-b: b"));
        assert_eq!(
            last.contains("authorization: s"),
            keeps_secrets,
            "{path}: {last}"
        );
        assert_eq!(last.contains("cookie: s"), keeps_secrets, "{path}: {last}");
        assert_eq!(last.ends_with("data"), keeps_body, "{path}: {last}");
        assert_eq!(last.contains("content-type"), keeps_body, "{path}: {last}");
    }
}

#[tokio::test]
async fn nothing_can_be_smuggled_into_a_request() {
    let other = Other::start(|_| ok("")).await;
    let fetcher = local(&[other.host("a.example")]);
    let url = format!("http://a.example:{}/", other.port);
    let with = |changes: Value| {
        let mut question = get(&url);
        let changes = changes.as_object().unwrap().clone();
        question.as_object_mut().unwrap().extend(changes);
        question
    };
    for (changes, problem) in [
        (json!({ "method": "get" }), "must be one of"),
        (json!({ "method": "CONNECT" }), "must be one of"),
        (
            json!({ "method": "GET / HTTP/1.1\r\nhost: b\r\n\r\nGET" }),
            "must be one of",
        ),
        (
            json!({ "headers": { "Host": "evil.example" } }),
            "sets the header \"host\" itself",
        ),
        (
            json!({ "headers": { "Transfer-Encoding": "chunked" } }),
            "itself",
        ),
        (json!({ "headers": { "content-length": "0" } }), "itself"),
        (json!({ "headers": { "connection": "x-key" } }), "itself"),
        (
            json!({ "headers": { "a": "b\r\nhost: evil.example" } }),
            "\"a\" is not valid",
        ),
        (json!({ "headers": { "a": "b\nc" } }), "not valid"),
        (json!({ "headers": { "a": "b\0" } }), "not valid"),
        (json!({ "headers": { "a\r\nb": "c" } }), "not valid"),
        (json!({ "headers": { "a: b": "c" } }), "not valid"),
        (json!({ "headers": { "": "c" } }), "not valid"),
        (json!({ "headers": { "A": "b", "a": "c" } }), "twice"),
        (json!({ "headers": { "a": 1 } }), "use fetch("),
        (json!({ "body": "a" }), "cannot have a body"),
        (
            json!({ "body": { "base64": "%" }, "method": "POST" }),
            "not valid base64",
        ),
        (json!({ "redirect": "manual" }), "use fetch("),
        (json!({ "url": "/a" }), "not a full address"),
        (json!({ "url": "undefined" }), "not a full address"),
    ] {
        refused(&ask(&fetcher, with(changes)).await, problem);
    }
    refused(&ask(&fetcher, json!(null)).await, "use fetch(");
    refused(&ask(&fetcher, json!([[[]]])).await, "use fetch(");
    assert_eq!(other.requests(), [""; 0]);
    // Line breaks in an address disappear, as in browsers.
    let answer = ask(&fetcher, get(format!("{url}a\r\nhost: evil.example"))).await;
    assert_eq!(answer["status"], 200, "{answer}");
    let request = other.requests().remove(0);
    assert!(
        request.starts_with("GET /ahost:%20evil.example HTTP/1.1\r\n"),
        "{request}"
    );
    assert_eq!(request.matches("host: ").count(), 1, "{request}");
}

#[tokio::test]
async fn sizes_are_limited() {
    let other = Other::start(|path| match path {
        "/says" => "HTTP/1.1 200 x\r\ncontent-length: 8388609\r\n\r\n".into(),
        "/chunks" => {
            let chunk = format!("100000\r\n{}\r\n", "a".repeat(0x100000));
            format!(
                "HTTP/1.1 200 x\r\ntransfer-encoding: chunked\r\n\r\n{}0\r\n\r\n",
                chunk.repeat(9)
            )
        }
        "/no-length" => format!("HTTP/1.1 200 x\r\n\r\n{}", "a".repeat(9 << 20)),
        "/head" => format!("HTTP/1.1 200 x\r\na: {}\r\n\r\n", "a".repeat(1 << 20)),
        "/most" => ok(&"a".repeat(8 << 20)),
        // As JSON, each would be six characters.
        "/escapes" => ok(&"\u{1}".repeat(4 << 20)),
        "/cut" => "HTTP/1.1 200 x\r\ncontent-length: 5\r\n\r\nabc".into(),
        "/not-http" => "SSH-2.0-OpenSSH\r\n\r\n".into(),
        _ => ok(""),
    })
    .await;
    let fetcher = local(&[other.host("a.example")]);
    let url = |path| format!("http://a.example:{}/{path}", other.port);
    for (path, problem) in [
        ("says", "larger than 8 MB"),
        ("chunks", "larger than 8 MB"),
        ("no-length", "larger than 8 MB"),
        ("escapes", "larger than 8 MB"),
        ("head", "the request failed"),
        ("cut", "cut off"),
        ("not-http", "the request failed"),
    ] {
        refused(&ask(&fetcher, get(url(path))).await, problem);
    }
    let answer = ask(&fetcher, get(url("most"))).await;
    assert_eq!(answer["body"].as_str().unwrap().len(), 8 << 20);

    let post =
        |size| json!({ "url": url(""), "method": "POST", "headers": {}, "body": "a".repeat(size) });
    assert_eq!(ask(&fetcher, post(1 << 20)).await["status"], 200);
    refused(
        &ask(&fetcher, post((1 << 20) + 1)).await,
        "larger than 1 MB",
    );
    // Everything was given back.
    assert_eq!(fetcher.room.available_permits(), MAX_HELD);
}

#[tokio::test]
async fn all_calls_together_are_limited() {
    let other = Other::start(|_| ok(&"a".repeat(4 << 20))).await;
    let fetcher = local(&[other.host("a.example")]);
    let question = get(format!("http://a.example:{}/", other.port)).to_string();
    let taken = fetcher
        .room
        .clone()
        .try_acquire_many_owned((MAX_HELD - (5 << 20)) as u32);
    let first = fetcher.answer(&question).await;
    assert!(first.room.is_some());
    let second = ask(&fetcher, serde_json::from_str(&question).unwrap()).await;
    refused(&second, "too many large answers");
    // The worker has it, so the next fits again.
    drop(first);
    let third = ask(&fetcher, serde_json::from_str(&question).unwrap()).await;
    assert_eq!(third["status"], 200);
    drop(taken);
}

#[tokio::test]
async fn giving_up_closes_the_connection() {
    let other = Other::start(|_| String::new()).await;
    let fetcher = local(&[other.host("a.example")]);
    let question = get(format!("http://a.example:{}/hang", other.port)).to_string();
    let waiting = fetcher.answer(&question);
    let gave_up = tokio::time::timeout(Duration::from_millis(300), waiting).await;
    assert!(gave_up.is_err());
    tokio::time::timeout(Duration::from_secs(5), async {
        while other.requests().last().is_none_or(|last| last != "closed") {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the connection is closed");
    assert_eq!(fetcher.room.available_permits(), MAX_HELD);
}

#[tokio::test]
async fn needs_a_certificate_for_the_right_host() {
    let own = rcgen::generate_simple_self_signed(["a.example".into(), "127.0.0.1".into()]).unwrap();
    let key = PrivateKeyDer::Pkcs8(own.signing_key.serialize_der().into());
    let config = ServerConfig::builder_with_provider(aws_lc_rs::default_provider().into())
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![own.cert.der().clone()], key)
        .unwrap();
    let tls = TlsAcceptor::from(Arc::new(config));
    let other = Other::with(Some(tls), |_| ok("hi")).await;
    let entries = ["a.example", "b.example", "127.0.0.1"].map(|name| other.host(name));
    let mut roots = RootCertStore::empty();
    roots.add(own.cert.der().clone()).unwrap();
    let trusting = fetcher(&entries, LOCAL.network(roots).0);
    let url = |scheme, name| format!("{scheme}://{name}:{}/", other.port);
    assert_eq!(
        ask(&trusting, get(url("https", "a.example"))).await["body"],
        "hi"
    );
    assert_eq!(
        ask(&trusting, get(url("https", "127.0.0.1"))).await["body"],
        "hi"
    );
    let secure = "no secure connection";
    refused(
        &ask(&trusting, get(url("https", "b.example"))).await,
        secure,
    );
    // The usual certificates do not include this one.
    let usual = fetcher(
        &entries,
        Network::with(
            webpki_roots::TLS_SERVER_ROOTS.iter().cloned().collect(),
            Box::new(|_| Box::pin(async { Ok(vec![Ipv4Addr::LOCALHOST.into()]) })),
        ),
    );
    refused(&ask(&usual, get(url("https", "a.example"))).await, secure);
    assert_eq!(other.requests().len(), 2);
}

#[tokio::test]
async fn tries_every_address() {
    let other = Other::start(|_| ok("hi")).await;
    // Nothing listens on the first two.
    let names = Names(&[("a.example", &["::1", "127.0.0.2", "127.0.0.1"])]);
    let network = names.network(RootCertStore::empty()).0;
    let fetcher = fetcher(&[other.host("a.example")], network);
    let url = format!("http://a.example:{}/", other.port);
    assert_eq!(ask(&fetcher, get(url)).await["body"], "hi");
}
