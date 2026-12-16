//! Things a hostile agent, website or user may try, over plain HTTP.

mod common;

use std::collections::HashMap;
use std::time::Duration;

use common::*;
use reqwest::header::LOCATION;
use serde_json::{Value, json};
use spike_agents::App;
use spike_agents::clients::{Clients, is_public};

const HOUR: Duration = Duration::from_secs(3600);
/// The example pair from RFC 7636.
const VERIFIER: &str = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
const CHALLENGE: &str = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";

fn sign_in_url(app: &App, change: &[(&str, &str)]) -> String {
    let resource = app.resource();
    let mut fields = vec![
        ("response_type", "code"),
        ("client_id", CLAUDE_CODE),
        ("redirect_uri", CODE_CALLBACK),
        ("code_challenge", CHALLENGE),
        ("code_challenge_method", "S256"),
        ("resource", &resource),
        ("scope", "orders:read orders:write"),
        ("state", "s1"),
    ];
    for (name, value) in change {
        fields.retain(|(known, _)| known != name);
        fields.push((name, value));
    }
    url::Url::parse_with_params(&format!("{}/authorize", app.base), fields)
        .unwrap()
        .into()
}

fn field(url: &str, name: &str) -> Option<String> {
    let url = url::Url::parse(url).unwrap();
    url.query_pairs()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.into_owned())
}

async fn token(app: &App, fields: &[(&str, &str)]) -> (u16, Value) {
    let answer = reqwest::Client::new()
        .post(format!("{}/token", app.base))
        .form(fields)
        .send()
        .await
        .unwrap();
    (answer.status().as_u16(), answer.json().await.unwrap())
}

async fn use_code(app: &App, code: &str, change: &[(&str, &str)]) -> (u16, Value) {
    let mut fields = vec![
        ("grant_type", "authorization_code"),
        ("code", code),
        ("client_id", CLAUDE_CODE),
        ("redirect_uri", CODE_CALLBACK),
        ("code_verifier", VERIFIER),
    ];
    for (name, value) in change {
        fields.retain(|(known, _)| known != name);
        fields.push((name, value));
    }
    token(app, &fields).await
}

async fn refresh(app: &App, token_text: &str) -> (u16, Value) {
    let fields = [
        ("grant_type", "refresh_token"),
        ("refresh_token", token_text),
        ("client_id", CLAUDE_CODE),
    ];
    token(app, &fields).await
}

async fn mcp(app: &App, access: &str, body: &str, headers: &[(&str, &str)]) -> (u16, String) {
    let mut request = reqwest::Client::new()
        .post(app.resource())
        .bearer_auth(access)
        .header("content-type", "application/json")
        .header("accept", "application/json, text/event-stream");
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    let answer = request.body(body.to_string()).send().await.unwrap();
    (answer.status().as_u16(), answer.text().await.unwrap())
}

const LIST: &str = r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#;

/// Signs in with read access only.
async fn connect(app: &App, browser: &Browser) -> Value {
    let back = browser
        .consent(&sign_in_url(app, &[]), &["orders:read"], "connect")
        .await;
    let (status, tokens) = use_code(app, &field(&back, "code").unwrap(), &[]).await;
    assert_eq!(status, 200);
    assert_eq!(tokens["scope"], "orders:read");
    tokens
}

#[tokio::test]
async fn bad_agents_are_stopped_before_any_redirect() {
    let app = start(HOUR).await;
    let browser = Browser::sign_in(&app, "sam").await;
    let code = "https://claude.ai/oauth/claude-code-client-metadata";
    for (client, redirect) in [
        // Addresses that were not published, or only look like it.
        (code, "http://localhost:3118/other"),
        (code, "http://localhost.evil.example/callback"),
        (code, "http://localhost:3118@evil.example/callback"),
        (code, "http://x@localhost:3118/callback"),
        (code, "http://localhost:3118/callback#x"),
        (code, "http://localhost:3118/callback?x=1"),
        (code, "https://localhost:3118/callback"),
        (code, "http://127.0.0.2:3118/callback"),
        (code, "javascript:alert(1)"),
        (CLAUDE_APPS, "https://claude.ai:8443/api/mcp/auth_callback"),
        (CLAUDE_APPS, "https://claude.ai/api/mcp/auth_callback/"),
        // Published, but not encrypted.
        (
            "https://evil.example/client",
            "http://evil.example/callback",
        ),
        // Its document says it is Claude.
        ("https://evil.example/claude", CODE_CALLBACK),
        // Client IDs that are not plain https addresses.
        (
            "http://claude.ai/oauth/claude-code-client-metadata",
            CODE_CALLBACK,
        ),
        (
            "https://claude.ai/x/../oauth/claude-code-client-metadata",
            CODE_CALLBACK,
        ),
        (
            "https://claude.ai:8443/oauth/claude-code-client-metadata",
            CODE_CALLBACK,
        ),
        ("https://claude.ai/", CODE_CALLBACK),
        ("claude-code", CODE_CALLBACK),
        // Addresses on the server's own network.
        ("https://127.0.0.1/client", CODE_CALLBACK),
        ("https://[::1]/client", CODE_CALLBACK),
        ("https://localhost/client", CODE_CALLBACK),
        ("https://169.254.169.254/latest/meta-data", CODE_CALLBACK),
        ("https://192.168.1.1/client", CODE_CALLBACK),
    ] {
        let url = sign_in_url(&app, &[("client_id", client), ("redirect_uri", redirect)]);
        let answer = browser.http.get(url).send().await.unwrap();
        assert_eq!(answer.status(), 400, "{client} {redirect}");
        assert!(answer.headers().get(LOCATION).is_none());
        let text = answer.text().await.unwrap();
        assert!(text.contains("Cannot connect"));
        // Refused before connecting, and not because nobody answered.
        let private = [
            "https://127.",
            "https://[",
            "https://localhost",
            "https://169.",
            "https://192.",
        ];
        let private = private.iter().any(|start| client.starts_with(start));
        assert_eq!(
            text.contains("not on the public internet"),
            private,
            "{client}: {text}"
        );
    }
}

#[tokio::test]
async fn good_agents_are_accepted_on_any_local_port() {
    let app = start(HOUR).await;
    let browser = Browser::sign_in(&app, "sam").await;
    for redirect in [
        "http://localhost:3118/callback",
        "http://localhost:50000/callback",
        "http://127.0.0.1:9/callback",
    ] {
        let page = browser
            .read(&sign_in_url(&app, &[("redirect_uri", redirect)]))
            .await;
        assert!(
            page.contains("We can't verify who made this agent"),
            "{page}"
        );
    }
    let hosted = sign_in_url(
        &app,
        &[("client_id", CLAUDE_APPS), ("redirect_uri", APPS_CALLBACK)],
    );
    let page = browser.read(&hosted).await;
    assert!(page.contains("From: <strong>claude.ai</strong>") && !page.contains("can't verify"));
    // Read access starts ticked, write access does not.
    assert!(
        page.contains("value=\"orders:read\" checked>") && page.contains("value=\"orders:write\">")
    );
}

#[tokio::test]
async fn other_mistakes_go_back_to_the_agent_as_errors() {
    let app = start(HOUR).await;
    let browser = Browser::sign_in(&app, "sam").await;
    for (change, error) in [
        (("code_challenge_method", "plain"), "invalid_request"),
        (("code_challenge", ""), "invalid_request"),
        (("response_type", "token"), "unsupported_response_type"),
        (("resource", "https://other.example/mcp"), "invalid_target"),
        (("scope", "admin"), "invalid_scope"),
    ] {
        let answer = browser
            .http
            .get(sign_in_url(&app, &[change]))
            .send()
            .await
            .unwrap();
        let back = answer.headers()[LOCATION].to_str().unwrap();
        assert_eq!(field(back, "error").as_deref(), Some(error), "{change:?}");
        assert_eq!(field(back, "state").as_deref(), Some("s1"));
        assert_eq!(field(back, "iss").as_ref(), Some(&app.base));
    }
    // The same field twice, which two readers could understand differently.
    let twice = format!("{}&scope=orders:write&client_id=x", sign_in_url(&app, &[]));
    assert_eq!(browser.http.get(twice).send().await.unwrap().status(), 400);
}

#[tokio::test]
async fn the_consent_screen_cannot_be_abused() {
    let app = start(HOUR).await;
    let browser = Browser::sign_in(&app, "sam").await;
    let url = sign_in_url(
        &app,
        &[
            ("client_id", "https://evil.example/client"),
            ("redirect_uri", "https://evil.example/callback"),
        ],
    );
    let answer = browser.http.get(&url).send().await.unwrap();
    let policy = answer.headers()["content-security-policy"]
        .to_str()
        .unwrap()
        .to_string();
    assert!(
        policy.contains("frame-ancestors 'none'") && policy.contains("default-src 'none'"),
        "{policy}"
    );
    let page = answer.text().await.unwrap();
    assert!(!page.contains("<script>") && page.contains("evil.example"));

    // Another user cannot submit it, nor the same user twice.
    let key = page
        .split("name=key value=")
        .nth(1)
        .unwrap()
        .split('>')
        .next()
        .unwrap();
    let form = [
        ("key", key),
        ("choice", "connect"),
        ("scope", "orders:read"),
    ];
    let other = Browser::sign_in(&app, "alex").await;
    for (who, status) in [(&other, 400), (&browser, 303), (&browser, 400)] {
        let answer = who
            .http
            .post(format!("{}/consent", app.base))
            .form(&form)
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status(), status);
    }

    // Only what was offered can be granted.
    let narrow = sign_in_url(&app, &[("scope", "orders:read")]);
    let back = browser
        .consent(
            &narrow,
            &["orders:read", "orders:write", "admin"],
            "connect",
        )
        .await;
    let (_, tokens) = use_code(&app, &field(&back, "code").unwrap(), &[]).await;
    assert_eq!(tokens["scope"], "orders:read");

    // Another website cannot press the buttons on the Connected agents page.
    let request = browser
        .http
        .post(format!("{}/agents", app.base))
        .header("origin", "https://evil.example");
    assert_eq!(
        request.form(&[("id", "1")]).send().await.unwrap().status(),
        400
    );
}

#[tokio::test]
async fn codes_work_once_and_only_for_their_agent() {
    let app = start(HOUR).await;
    let browser = Browser::sign_in(&app, "sam").await;
    let back = browser
        .consent(&sign_in_url(&app, &[]), &["orders:read"], "connect")
        .await;
    let code = field(&back, "code").unwrap();
    for change in [
        ("code_verifier", "wrong"),
        ("client_id", CLAUDE_APPS),
        ("redirect_uri", "http://localhost:4/callback"),
        ("code", "wrong"),
    ] {
        let (status, body) = use_code(&app, &code, &[change]).await;
        assert_eq!(
            (status, body["error"].as_str()),
            (400, Some("invalid_grant")),
            "{change:?}"
        );
    }
    let (status, body) = use_code(&app, &code, &[("resource", "https://other.example/mcp")]).await;
    assert_eq!(
        (status, body["error"].as_str()),
        (400, Some("invalid_target"))
    );

    let (status, tokens) = use_code(&app, &code, &[]).await;
    assert_eq!(status, 200);
    let access = tokens["access_token"].as_str().unwrap();
    assert_eq!(mcp(&app, access, LIST, &[]).await.0, 200);
    // A second use means somebody has a copy, so the first one stops too.
    assert_eq!(use_code(&app, &code, &[]).await.0, 400);
    assert_eq!(mcp(&app, access, LIST, &[]).await.0, 401);
}

#[tokio::test]
async fn a_stolen_refresh_token_is_noticed() {
    let app = start(HOUR).await;
    let browser = Browser::sign_in(&app, "sam").await;
    let first = connect(&app, &browser).await;
    let old = first["refresh_token"].as_str().unwrap();
    let (status, second) = refresh(&app, old).await;
    assert_eq!(status, 200);
    assert_ne!(second["refresh_token"], first["refresh_token"]);
    let (status, body) = refresh(&app, old).await;
    assert_eq!(
        (status, body["error"].as_str()),
        (400, Some("invalid_grant"))
    );
    // Both the thief and the agent have to start again.
    assert_eq!(
        refresh(&app, second["refresh_token"].as_str().unwrap())
            .await
            .0,
        400
    );
    assert_eq!(
        mcp(&app, second["access_token"].as_str().unwrap(), LIST, &[])
            .await
            .0,
        401
    );
}

#[tokio::test]
async fn tokens_work_in_one_app_and_one_place() {
    let (app, other) = (start(HOUR).await, start(HOUR).await);
    let browser = Browser::sign_in(&app, "sam").await;
    let tokens = connect(&app, &browser).await;
    let access = tokens["access_token"].as_str().unwrap();
    assert_eq!(mcp(&app, access, LIST, &[]).await.0, 200);
    assert_eq!(mcp(&other, access, LIST, &[]).await.0, 401);
    assert_eq!(
        mcp(&app, tokens["refresh_token"].as_str().unwrap(), LIST, &[])
            .await
            .0,
        401
    );
    // Not in the address, where logs would keep it.
    let url = format!("{}?access_token={access}", app.resource());
    assert_eq!(
        reqwest::Client::new()
            .post(url)
            .body(LIST)
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    // Web pages cannot call the tools, even with a token.
    assert_eq!(
        mcp(&app, access, LIST, &[("origin", "https://evil.example")])
            .await
            .0,
        403
    );
    assert_eq!(
        mcp(&app, access, LIST, &[("host", "evil.example")]).await.0,
        403
    );
    // Revoking.
    let form = [("token", tokens["refresh_token"].as_str().unwrap())];
    reqwest::Client::new()
        .post(format!("{}/revoke", app.base))
        .form(&form)
        .send()
        .await
        .unwrap();
    assert_eq!(mcp(&app, access, LIST, &[]).await.0, 401);
}

#[tokio::test]
async fn the_permission_check_cannot_be_dodged() {
    let app = start(HOUR).await;
    let browser = Browser::sign_in(&app, "sam").await;
    let tokens = connect(&app, &browser).await;
    let access = tokens["access_token"].as_str().unwrap();
    let params = r#""params":{"name":"orders.create","arguments":{"sku":"STOLEN"}}"#;
    for body in [
        format!(r#"{{"jsonrpc":"2.0","id":1,"method":"tools/call",{params}}}"#),
        format!(r#"[{LIST},{{"jsonrpc":"2.0","id":2,"method":"tools/call",{params}}}]"#),
        format!(
            r#"{{"jsonrpc":"2.0","id":1,"method":"tools/call","method":"tools/list",{params}}}"#
        ),
        format!(
            r#"{{"jsonrpc":"2.0","id":1,"method":"tools/list","method":"tools/call",{params}}}"#
        ),
        format!(r#"{{"jsonrpc":"2.0","id":1,"method":"tools/call",{params}}}"#),
        format!(
            r#"{{"jsonrpc":"2.0","id":1,"method":"tools/call",{params},"params":{{"name":"orders.list"}}}}"#
        ),
        format!(
            r#"{{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{{"name":"orders.list"}},{params}}}"#
        ),
        format!("\u{feff}{{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/call\",{params}}}"),
    ] {
        for headers in [
            &[][..],
            &[("mcp-method", "tools/call"), ("mcp-name", "orders.create")],
        ] {
            let (status, text) = mcp(&app, access, &body, headers).await;
            println!(
                "{status} {body} {}",
                text.chars().take(120).collect::<String>()
            );
        }
        assert!(app.tools.orders.lock().unwrap().is_empty(), "{body}");
    }
}

#[tokio::test]
async fn the_newest_protocol_works_without_a_handshake() {
    let app = start(HOUR).await;
    let browser = Browser::sign_in(&app, "sam").await;
    let tokens = connect(&app, &browser).await;
    let access = tokens["access_token"].as_str().unwrap();
    let meta = json!({
        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientInfo": { "name": "test", "version": "1" },
        "io.modelcontextprotocol/clientCapabilities": {},
    });
    let call = |name: &str, arguments: Value| {
        json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": { "name": name, "arguments": arguments, "_meta": meta } })
        .to_string()
    };
    let headers = |name| {
        [
            ("mcp-protocol-version", "2026-07-28"),
            ("mcp-method", "tools/call"),
            ("mcp-name", name),
        ]
    };
    let (status, text) = mcp(
        &app,
        access,
        &call("orders.list", json!({})),
        &headers("orders.list"),
    )
    .await;
    assert!(
        status == 200 && text.contains(r#""isError":false"#),
        "{status} {text}"
    );
    let create = call("orders.create", json!({ "sku": "A1" }));
    assert_eq!(
        mcp(&app, access, &create, &headers("orders.create"))
            .await
            .0,
        403
    );
}

#[test]
fn only_public_addresses_are_public() {
    for address in [
        "0.0.0.0",
        "10.1.2.3",
        "100.64.0.1",
        "127.0.0.1",
        "169.254.169.254",
        "172.16.0.1",
        "192.0.0.1",
        "192.168.0.1",
        "198.18.0.1",
        "203.0.113.1",
        "224.0.0.1",
        "255.255.255.255",
        "::",
        "::1",
        "::ffff:127.0.0.1",
        "::ffff:8.8.8.8",
        "::127.0.0.1",
        "64:ff9b::7f00:1",
        "64:ff9b:1::1",
        "2001::1",
        "2001:db8::1",
        "2002:7f00:1::",
        "2002:c0a8:101::",
        "3fff::1",
        "fc00::1",
        "fd00:ec2::254",
        "fe80::1",
        "fec0::1",
        "ff02::1",
    ] {
        assert!(!is_public(address.parse().unwrap()), "{address}");
    }
    for address in [
        "8.8.8.8",
        "160.79.104.10",
        "172.32.0.1",
        "2607:6bc0::10",
        "2001:4860:4860::8888",
        "64:ff9b::808:808",
    ] {
        assert!(is_public(address.parse().unwrap()), "{address}");
    }
}

#[tokio::test]
#[ignore = "reads two public documents from claude.ai"]
async fn real_documents_can_be_fetched() {
    let clients = Clients::new(HashMap::new());
    assert!(
        clients
            .find(CLAUDE_CODE)
            .await
            .unwrap()
            .allows(CODE_CALLBACK)
    );
    assert!(
        clients
            .find(CLAUDE_APPS)
            .await
            .unwrap()
            .allows(APPS_CALLBACK)
    );
    assert!(
        clients
            .find("https://claude.ai/oauth/no-such-document")
            .await
            .is_err()
    );
    // A public name that points at the reader's own computer.
    let error = clients
        .find("https://localtest.me/client")
        .await
        .unwrap_err();
    assert_eq!(error, "the agent's address is not on the public internet");
}
