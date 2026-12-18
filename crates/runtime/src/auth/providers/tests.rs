use std::sync::Mutex;

use serde_json::json;

use super::*;
use crate::fetch::Answer;

const NOW: f64 = 1_800_000_000.0;

/// What the fake provider answers, and what it was asked.
#[derive(Default)]
struct Fake {
    discovery: Value,
    tokens: Value,
    user: Value,
    emails: Value,
    asked: Vec<Question>,
}

fn fetcher(fake: &Arc<Mutex<Fake>>) -> Fetcher {
    let fake = fake.clone();
    let outside = Outside::Test(Box::new(move |question: Question| {
        let mut fake = fake.lock().unwrap();
        let path = Url::parse(&question.url).unwrap().path().to_string();
        let body = match path.as_str() {
            "/.well-known/openid-configuration" => fake.discovery.clone(),
            "/token" | "/login/oauth/access_token" => fake.tokens.clone(),
            "/userinfo" | "/v1/userinfo" | "/user" => fake.user.clone(),
            "/user/emails" => fake.emails.clone(),
            _ => Value::Null,
        };
        fake.asked.push(question);
        let status = if body.is_null() { 404 } else { 200 };
        Box::pin(async move {
            Ok(Answer {
                status,
                headers: BTreeMap::new(),
                body: Content::Text(body.to_string()),
            })
        })
    }));
    Fetcher::new(Vec::new(), "test/1".into(), outside)
}

fn jwt(claims: &Value) -> String {
    let part = |value: &Value| BASE64_URL_SAFE_NO_PAD.encode(value.to_string());
    format!("{}.{}.c2ln", part(&json!({ "alg": "RS256" })), part(claims))
}

fn credentials() -> [String; 2] {
    ["client".into(), "secret".into()]
}

fn acme() -> Provider {
    let kind = Kind::Oidc { private: false };
    Provider::new("acme", "Acme", "https://id.example", kind, credentials())
}

fn discovery() -> Value {
    json!({
        "issuer": "https://id.example",
        "authorization_endpoint": "https://id.example/authorize",
        "token_endpoint": "https://id.example/token",
        "userinfo_endpoint": "https://id.example/userinfo",
    })
}

fn claims(proof: &Proof) -> Value {
    json!({
        "iss": "https://id.example", "aud": "client", "sub": "a1", "exp": NOW + 60.0,
        "nonce": proof.nonce, "email": "sam@a.example", "email_verified": true,
    })
}

fn run<T>(future: impl Future<Output = T>) -> T {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build();
    runtime.unwrap().block_on(future)
}

#[test]
fn open_id_connect_needs_everything_to_fit() {
    let proof = Proof::of("cookie");
    let fake = Arc::new(Mutex::new(Fake {
        discovery: discovery(),
        ..Fake::default()
    }));
    let fetcher = fetcher(&fake);
    let provider = acme();
    let back = "https://shop.example/auth/with/acme/back";
    let address = run(provider.authorize(&fetcher, back, &proof)).unwrap();
    let address = Url::parse(&address).unwrap();
    let pairs: HashMap<_, _> = address.query_pairs().into_owned().collect();
    assert_eq!(address.path(), "/authorize");
    assert_eq!(pairs["state"], proof.state);
    assert_eq!(pairs["nonce"], proof.nonce);
    assert_eq!(pairs["code_challenge"], proof.challenge());
    assert_eq!(pairs["redirect_uri"], back);
    assert!(!pairs.contains_key("prompt"));

    let claims_with = |change: Value| {
        let mut claims = claims(&proof);
        claims
            .as_object_mut()
            .unwrap()
            .extend(change.as_object().unwrap().clone());
        let tokens = json!({ "id_token": jwt(&claims), "access_token": "at" });
        fake.lock().unwrap().tokens = tokens;
        let claims = run(async {
            let places = provider.places(&fetcher).await?;
            let tokens = provider
                .tokens(&fetcher, &places, back, "code", &proof)
                .await?;
            let token = text(&tokens, "id_token").unwrap();
            provider.check(&id_token(token)?, &proof.nonce, NOW)?;
            provider.open_id(&fetcher, &places, &tokens, &proof).await
        });
        claims.map(|claims| (claims.subject, claims.email, claims.vouches))
    };
    let sam = Some("sam@a.example".to_string());
    assert_eq!(claims_with(json!({})), Ok(("a1".into(), sam.clone(), true)));
    // The code and the verifier went to the provider, in a header by default.
    let asked = fake.lock().unwrap().asked.last().unwrap().clone();
    let body = asked.body.text();
    assert!(
        body.contains("code=code") && body.contains(&proof.verifier),
        "{body}"
    );
    assert!(!body.contains("secret"));
    assert_eq!(asked.headers["authorization"], "Basic Y2xpZW50OnNlY3JldA==");

    for (change, problem) in [
        (json!({ "iss": "https://other.example" }), "another issuer"),
        (json!({ "aud": "other" }), "another app"),
        (json!({ "aud": ["client", "other"] }), "another app"),
        (
            json!({ "aud": ["client", "other"], "azp": "other" }),
            "another app",
        ),
        (json!({ "exp": NOW - 400.0 }), "has ended"),
        (json!({ "nonce": "other" }), "another sign-in"),
        (json!({ "sub": "" }), "names no account"),
    ] {
        let found = claims_with(change.clone());
        assert!(
            found.as_ref().is_err_and(|error| error.contains(problem)),
            "{change}: {found:?}"
        );
    }
    let both = json!({ "aud": ["client", "other"], "azp": "client" });
    assert!(claims_with(both).is_ok());
    // Only an address that it says it has checked.
    let unverified = json!({ "email_verified": false });
    assert_eq!(
        claims_with(unverified),
        Ok(("a1".into(), sam.clone(), false))
    );
    let as_text = json!({ "email_verified": "true" });
    assert_eq!(claims_with(as_text), Ok(("a1".into(), sam.clone(), true)));
    let wrong = json!({ "email": "not an address" });
    assert_eq!(claims_with(wrong), Ok(("a1".into(), None, false)));

    // Without an address in the ID token, its user info must be about the same account.
    let without = json!({ "email": null, "email_verified": null });
    fake.lock().unwrap().user =
        json!({ "sub": "a1", "email": "kim@a.example", "email_verified": true });
    let kim = Some("kim@a.example".to_string());
    assert_eq!(claims_with(without.clone()), Ok(("a1".into(), kim, true)));
    fake.lock().unwrap().user = json!({ "sub": "b2", "email": "kim@a.example" });
    assert!(claims_with(without).is_err());

    // The provider's own errors.
    fake.lock().unwrap().tokens = json!({ "error": "invalid_grant" });
    let refused = run(provider.claims(&fetcher, back, "code", &proof));
    assert!(refused.is_err_and(|error| error.contains("invalid_grant")));
}

#[test]
fn what_a_provider_publishes_is_checked() {
    let proof = Proof::of("cookie");
    let back = "https://shop.example/auth/with/acme/back";
    for (change, problem) in [
        (
            json!({ "issuer": "https://evil.example" }),
            "another issuer",
        ),
        (
            json!({ "token_endpoint": "http://id.example/token" }),
            "token_endpoint",
        ),
        (
            json!({ "token_endpoint": "https://10.0.0.1/token" }),
            "token_endpoint",
        ),
        (
            json!({ "authorization_endpoint": null }),
            "authorization_endpoint",
        ),
    ] {
        let mut discovery = discovery();
        discovery
            .as_object_mut()
            .unwrap()
            .extend(change.as_object().unwrap().clone());
        let fake = Arc::new(Mutex::new(Fake {
            discovery,
            ..Fake::default()
        }));
        let found = run(acme().authorize(&fetcher(&fake), back, &proof));
        assert!(
            found.as_ref().is_err_and(|error| error.contains(problem)),
            "{change}: {found:?}"
        );
    }
    // Credentials go in the body if only that is offered.
    let mut discovery = discovery();
    let methods = json!(["client_secret_post"]);
    discovery["token_endpoint_auth_methods_supported"] = methods;
    let fake = Arc::new(Mutex::new(Fake {
        discovery,
        tokens: json!({ "error": "x" }),
        ..Fake::default()
    }));
    let _ = run(acme().claims(&fetcher(&fake), back, "code", &proof));
    let asked = fake.lock().unwrap().asked.last().unwrap().clone();
    assert!(asked.body.text().contains("client_secret=secret"));
    assert!(!asked.headers.contains_key("authorization"));
}

#[test]
fn google_vouches_only_for_some_addresses() {
    let proof = Proof::of("cookie");
    let google = Provider::new("google", "Google", GOOGLE, Kind::Google, credentials());
    let back = "https://shop.example/auth/with/google/back";
    let fake = Arc::new(Mutex::new(Fake::default()));
    let fetcher = fetcher(&fake);
    let address = run(google.authorize(&fetcher, back, &proof)).unwrap();
    assert!(address.starts_with("https://accounts.google.com/o/oauth2/v2/auth?"));
    assert!(address.contains("prompt=select_account"));
    let vouches = |email: &str, more: Value| {
        let mut claims = json!({
            "iss": "accounts.google.com", "aud": "client", "sub": "g1", "exp": NOW + 60.0,
            "nonce": proof.nonce, "email": email, "email_verified": true,
        });
        claims
            .as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        fake.lock().unwrap().tokens = json!({ "id_token": jwt(&claims) });
        let places = google.kind.places().unwrap();
        let tokens = run(google.tokens(&fetcher, &places, back, "code", &proof)).unwrap();
        google
            .check(&claims.as_object().unwrap().clone(), &proof.nonce, NOW)
            .unwrap();
        run(google.open_id(&fetcher, &places, &tokens, &proof))
            .unwrap()
            .vouches
    };
    assert!(vouches("Sam@Gmail.com", json!({})));
    assert!(!vouches("sam@a.example", json!({})));
    assert!(vouches("sam@a.example", json!({ "hd": "a.example" })));
    assert!(!vouches(
        "sam@gmail.com",
        json!({ "email_verified": false })
    ));
    let asked = fake.lock().unwrap().asked.last().unwrap().clone();
    assert!(asked.body.text().contains("client_secret=secret"));
}

#[test]
fn github_gives_its_primary_confirmed_address() {
    let proof = Proof::of("cookie");
    let github = Provider::new("github", "GitHub", GITHUB, Kind::GitHub, credentials());
    let back = "https://shop.example/auth/with/github/back";
    let fake = Arc::new(Mutex::new(Fake {
        tokens: json!({ "access_token": "gho_x" }),
        user: json!({ "id": 583231, "login": "octocat" }),
        ..Fake::default()
    }));
    let fetcher = fetcher(&fake);
    let address = run(github.authorize(&fetcher, back, &proof)).unwrap();
    assert!(address.contains("scope=user%3Aemail") && !address.contains("nonce"));
    let claims = |emails: Value| {
        fake.lock().unwrap().emails = emails;
        run(github.claims(&fetcher, back, "code", &proof))
    };
    let emails = json!([
        { "email": "old@a.example", "primary": false, "verified": true },
        { "email": "sam@a.example", "primary": true, "verified": true },
    ]);
    let expected = Claims {
        subject: "583231".into(),
        email: Some("sam@a.example".into()),
        vouches: true,
    };
    assert_eq!(claims(emails), Ok(expected));
    let asked = fake.lock().unwrap().asked.last().unwrap().clone();
    assert_eq!(asked.headers["authorization"], "Bearer gho_x");
    for emails in [
        json!([{ "email": "sam@a.example", "primary": true, "verified": false }]),
        json!([{ "email": "1+sam@users.noreply.github.com", "primary": true, "verified": true }]),
        json!([]),
    ] {
        let found = claims(emails).unwrap();
        assert_eq!((found.email, found.vouches), (None, false));
    }
    // It says what went wrong with 200.
    fake.lock().unwrap().tokens = json!({ "error": "bad_verification_code" });
    let refused = claims(json!([]));
    assert!(refused.is_err_and(|error| error.contains("bad_verification_code")));
}

#[test]
fn only_the_same_cookie_gives_the_same_proof() {
    let (one, two) = (Proof::of("a"), Proof::of("b"));
    assert_ne!(one.state, two.state);
    assert_ne!(one.state, one.nonce);
    assert_ne!(one.verifier, one.state);
    assert_eq!(Proof::of("a").state, one.state);
    assert_eq!(one.verifier.len(), 43, "as long as PKCE wants");
}

#[test]
fn the_challenge_is_as_pkce_says() {
    // From RFC 7636.
    let proof = Proof {
        state: String::new(),
        nonce: String::new(),
        verifier: "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk".into(),
    };
    assert_eq!(
        proof.challenge(),
        "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
    );
}
