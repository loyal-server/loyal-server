use axum::http::HeaderMap;

use super::*;

fn site(host: &str, url: Option<&str>) -> Option<Site> {
    let mut headers = HeaderMap::new();
    headers.insert(header::HOST, HeaderValue::from_str(host).unwrap());
    let url = url.map(|url| Url::parse(url).unwrap());
    Site::of(&headers, url.as_ref())
}

#[test]
fn only_names_of_this_computer_and_the_own_address_count() {
    let local = site("localhost:3001", None).unwrap();
    assert_eq!(local.origin, "http://localhost:3001");
    assert_eq!(local.rp_id.as_deref(), Some("localhost"));
    assert_eq!(local.cookie, "admin-3001");
    assert!(!local.is_https);
    assert_eq!(local.on_localhost(), None);
    // Each tunnel has a port, and its own cookie.
    assert_eq!(site("LOCALHOST:4001", None).unwrap().cookie, "admin-4001");
    assert_eq!(site("localhost", None).unwrap().origin, "http://localhost");

    let address = site("127.0.0.1:3001", None).unwrap();
    assert_eq!(address.rp_id, None);
    assert_eq!(
        address.on_localhost().as_deref(),
        Some("http://localhost:3001")
    );
    assert_eq!(
        site("[::1]:3001", None).unwrap().on_localhost().as_deref(),
        Some("http://localhost:3001")
    );

    for wrong in [
        "shop.example",
        "localhost.shop.example:3001",
        "localhost:x",
        "10.0.0.1:3001",
        "[::2]:3001",
    ] {
        assert_eq!(site(wrong, None), None, "{wrong}");
    }

    let url = Some("https://admin.shop.example");
    let own = site("admin.shop.example", url).unwrap();
    assert_eq!(own.origin, "https://admin.shop.example");
    assert_eq!(own.rp_id.as_deref(), Some("admin.shop.example"));
    assert_eq!(own.cookie, "__Host-admin");
    assert!(own.cookie("x").to_str().unwrap().ends_with("; Secure"));
    assert_eq!(site("admin.shop.example:8443", url), None);
    assert!(site("localhost:3001", url).is_some());
    let with_port = site(
        "admin.shop.example:8443",
        Some("https://admin.shop.example:8443"),
    )
    .unwrap();
    assert_eq!(with_port.origin, "https://admin.shop.example:8443");
}

#[test]
fn operators_choose_where_it_listens() {
    let place = Place::parse(None, None).unwrap();
    assert_eq!(place.address, Some(DEFAULT_ADDRESS.parse().unwrap()));
    assert_eq!(Place::parse(Some("off"), None).unwrap().address, None);
    assert_eq!(
        Place::parse(Some("0.0.0.0:4000"), None).unwrap().address,
        Some("0.0.0.0:4000".parse().unwrap())
    );
    assert!(Place::parse(Some("3001"), None).is_err());
    let url = Place::parse(None, Some("https://admin.shop.example"))
        .unwrap()
        .url;
    assert_eq!(url.unwrap().as_str(), "https://admin.shop.example/");
    for wrong in [
        "http://admin.shop.example",
        "https://admin.shop.example/admin",
        "admin.shop.example",
    ] {
        assert!(Place::parse(None, Some(wrong)).is_err(), "{wrong}");
    }
}

#[test]
fn unnamed_environments_are_production() {
    let about = |environment: Option<&str>| About {
        app: "shop".into(),
        version: "1".into(),
        environment: environment.map(String::from),
    };
    assert!(about(None).is_production());
    assert!(about(Some("production")).is_production());
    assert!(!about(Some("staging")).is_production());
}
