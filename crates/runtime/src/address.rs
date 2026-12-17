//! The address people use for the app, and which requests belong to it.

use axum::extract::Request;
use axum::http::header::{self, HeaderMap, HeaderName};
use axum::http::{Method, Uri};
use url::{Origin, Url};

use crate::Result;
use crate::auth::LINK;

/// The environment value that holds it.
pub const PUBLIC_URL: &str = "PUBLIC_URL";
const FETCH_SITE: HeaderName = HeaderName::from_static("sec-fetch-site");

#[derive(Debug, Clone, PartialEq)]
pub enum Address {
    /// Any port of `localhost`, for trying an app.
    Local,
    Public(Url),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Foreign {
    /// For another host name.
    Host,
    /// Made by a page of another site.
    Site,
}

fn only<'a>(headers: &'a HeaderMap, name: &HeaderName) -> Option<&'a str> {
    let mut values = headers.get_all(name).iter();
    let value = values.next()?;
    values.next().is_none().then(|| value.to_str().ok())?
}

fn is_local(host: &str) -> bool {
    let name = match host.rsplit_once(':') {
        Some((name, port)) if port.bytes().all(|byte| byte.is_ascii_digit()) => name,
        _ => host,
    };
    let name = name.to_ascii_lowercase();
    matches!(name.as_str(), "localhost" | "127.0.0.1" | "[::1]") || name.ends_with(".localhost")
}

/// Of text that must be nothing but an origin.
fn origin(text: &str) -> Option<Origin> {
    let url = Url::parse(text).ok()?;
    let is_web = matches!(url.scheme(), "http" | "https");
    (is_web && url.origin().ascii_serialization() == text.to_ascii_lowercase())
        .then(|| url.origin())
}

/// Whether a request says which page has sent it. Browsers always do, at least for
/// those that can change something.
pub fn names_its_page(headers: &HeaderMap) -> bool {
    headers.contains_key(header::ORIGIN) || headers.contains_key(FETCH_SITE)
}

impl Address {
    /// What somebody opens to choose a password. `port` is only for an app without a
    /// public address.
    pub fn link(&self, secret: &str, port: u16) -> String {
        match self {
            Self::Public(url) => format!("{}{LINK}{secret}", url.origin().ascii_serialization()),
            Self::Local => format!("http://localhost:{port}{LINK}{secret}"),
        }
    }

    /// The one that a request names. Nothing else of what it says about the host may
    /// become part of a link, since whoever sends it can write anything.
    pub fn port(&self, headers: &HeaderMap) -> u16 {
        let host = only(headers, &header::HOST);
        let port = host.and_then(|host| host.rsplit_once(':')?.1.parse().ok());
        port.unwrap_or(80)
    }

    /// `value` is that of [`PUBLIC_URL`].
    pub fn parse(value: Option<&str>) -> Result<Self> {
        let Some(text) = value.filter(|text| !text.is_empty()) else {
            return Ok(Self::Local);
        };
        let wrong = || {
            format!("{PUBLIC_URL} must be an address such as https://my-app.example, not {text:?}")
        };
        let url = Url::parse(text).map_err(|_| wrong())?;
        let is_web = matches!(url.scheme(), "http" | "https");
        // Nothing may follow the host: an app always has a whole host for itself.
        let is_plain = url.as_str() == format!("{}/", url.origin().ascii_serialization());
        match is_web && is_plain {
            true => Ok(Self::Public(url)),
            false => Err(wrong()),
        }
    }

    pub fn is_https(&self) -> bool {
        matches!(self, Self::Public(url) if url.scheme() == "https")
    }

    fn has_host(&self, host: &str) -> bool {
        let Self::Public(url) = self else {
            return is_local(host);
        };
        let port = url.port_or_known_default();
        let name = url.host_str().unwrap_or_default();
        match host.rsplit_once(':') {
            Some((given, digits)) if !digits.ends_with(']') => {
                given.eq_ignore_ascii_case(name) && digits.parse().ok() == port
            }
            _ => host.eq_ignore_ascii_case(name) && url.port().is_none(),
        }
    }

    /// Looks only at what browsers do not let a page change.
    pub fn check(&self, request: &Request) -> std::result::Result<(), Foreign> {
        self.check_parts(request.method(), request.uri(), request.headers())
    }

    fn check_parts(
        &self,
        method: &Method,
        uri: &Uri,
        headers: &HeaderMap,
    ) -> std::result::Result<(), Foreign> {
        let host = only(headers, &header::HOST).ok_or(Foreign::Host)?;
        // Requests can also name a host in their first line.
        let in_uri = uri
            .authority()
            .is_none_or(|name| self.has_host(name.as_str()));
        if !self.has_host(host) || !in_uri {
            return Err(Foreign::Host);
        }
        // These must not change anything, and other sites cannot read the answer.
        if matches!(*method, Method::GET | Method::HEAD) {
            return Ok(());
        }
        let is_own = if headers.contains_key(header::ORIGIN) {
            let given = only(headers, &header::ORIGIN).and_then(origin);
            given.is_some_and(|given| match self {
                Self::Public(url) => given == url.origin(),
                Self::Local => {
                    let own = |scheme| origin(&format!("{scheme}://{host}"));
                    [own("http"), own("https")].contains(&Some(given))
                }
            })
        } else if headers.contains_key(FETCH_SITE) {
            // Another subdomain ("same-site") can belong to someone else.
            matches!(only(headers, &FETCH_SITE), Some("same-origin" | "none"))
        } else {
            // Not from a browser.
            true
        };
        is_own.then_some(()).ok_or(Foreign::Site)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(address: &Address, line: &str, headers: &[(&str, &str)]) -> Option<Foreign> {
        let (method, uri) = line.split_once(' ').unwrap();
        let mut map = HeaderMap::new();
        for (name, value) in headers {
            let name = HeaderName::from_bytes(name.as_bytes()).unwrap();
            map.append(name, value.parse().unwrap());
        }
        let method = method.parse().unwrap();
        address
            .check_parts(&method, &uri.parse().unwrap(), &map)
            .err()
    }

    #[test]
    fn public_addresses_are_only_a_host() {
        assert_eq!(Address::parse(None), Ok(Address::Local));
        assert_eq!(Address::parse(Some("")), Ok(Address::Local));
        for text in [
            "https://a.example",
            "https://a.example/",
            "https://A.example:443",
            "http://10.0.0.1:8080",
        ] {
            assert!(Address::parse(Some(text)).is_ok(), "{text}");
        }
        for text in [
            "a.example",
            "//a.example",
            "ftp://a.example",
            "https://a.example/shop",
            "https://a.example/?a",
            "https://a.example/#a",
            "https://user@a.example",
            "https://",
            "data:a",
        ] {
            let error = Address::parse(Some(text)).unwrap_err();
            assert!(error.contains("PUBLIC_URL must be"), "{text}: {error}");
        }
    }

    #[test]
    fn only_own_host_names_are_answered() {
        let public = Address::parse(Some("https://a.example")).unwrap();
        let odd = Address::parse(Some("http://a.example:8080")).unwrap();
        for (address, host, is_own) in [
            (&Address::Local, "localhost", true),
            (&Address::Local, "LOCALHOST:3000", true),
            (&Address::Local, "127.0.0.1:3000", true),
            (&Address::Local, "[::1]:3000", true),
            (&Address::Local, "[::1]", true),
            (&Address::Local, "shop.localhost:3000", true),
            (&Address::Local, "", false),
            (&Address::Local, "a.example:3000", false),
            (&Address::Local, "localhost.a.example", false),
            (&Address::Local, "a-localhost", false),
            (&Address::Local, "127.0.0.1.a.example:3000", false),
            (&Address::Local, "localhost:a", false),
            (&Address::Local, "192.168.1.5:3000", false),
            (&public, "a.example", true),
            (&public, "A.EXAMPLE:443", true),
            (&public, "a.example:80", false),
            (&public, "a.example:", false),
            (&public, "a.example.", false),
            (&public, "b.a.example", false),
            (&public, "localhost", false),
            (&odd, "a.example:8080", true),
            (&odd, "a.example", false),
        ] {
            let expected = (!is_own).then_some(Foreign::Host);
            assert_eq!(
                check(address, "GET /", &[("host", host)]),
                expected,
                "{host}"
            );
        }
        let foreign = Some(Foreign::Host);
        assert_eq!(check(&public, "GET /", &[]), foreign);
        let twice = [("host", "a.example"), ("host", "b.example")];
        assert_eq!(check(&public, "GET /", &twice), foreign);
        let host = [("host", "a.example")];
        assert_eq!(check(&public, "GET http://b.example/", &host), foreign);
        assert_eq!(check(&public, "GET http://a.example/", &host), None);
    }

    #[test]
    fn other_sites_cannot_change_anything() {
        let public = Address::parse(Some("https://a.example")).unwrap();
        let foreign = Some(Foreign::Site);
        for (address, host, name, value, expected) in [
            (&public, "a.example", "origin", "https://a.example", None),
            (&public, "a.example", "origin", "https://b.example", foreign),
            (&public, "a.example", "origin", "http://a.example", foreign),
            (
                &public,
                "a.example",
                "origin",
                "https://a.example:8443",
                foreign,
            ),
            (
                &public,
                "a.example",
                "origin",
                "https://b.a.example",
                foreign,
            ),
            (
                &public,
                "a.example",
                "origin",
                "https://a.example/",
                foreign,
            ),
            (&public, "a.example", "origin", "null", foreign),
            (&public, "a.example", "origin", "", foreign),
            (&public, "a.example", "sec-fetch-site", "same-origin", None),
            (&public, "a.example", "sec-fetch-site", "none", None),
            (&public, "a.example", "sec-fetch-site", "same-site", foreign),
            (
                &public,
                "a.example",
                "sec-fetch-site",
                "cross-site",
                foreign,
            ),
            (&public, "a.example", "x-other", "", None),
            (
                &Address::Local,
                "localhost:3000",
                "origin",
                "http://localhost:3000",
                None,
            ),
            (
                &Address::Local,
                "localhost:3000",
                "origin",
                "http://localhost:4000",
                foreign,
            ),
            (
                &Address::Local,
                "localhost:3000",
                "origin",
                "http://127.0.0.1:3000",
                foreign,
            ),
            (&Address::Local, "localhost:3000", "origin", "null", foreign),
        ] {
            let headers = [("host", host), (name, value)];
            for method in ["POST", "PUT", "PATCH", "DELETE", "OPTIONS"] {
                let line = format!("{method} /");
                assert_eq!(check(address, &line, &headers), expected, "{name}: {value}");
            }
            assert_eq!(check(address, "GET /", &headers), None);
        }
        // The headers must agree with each other, or there is something wrong.
        let twice = [
            ("host", "a.example"),
            ("origin", "https://a.example"),
            ("origin", "https://b.example"),
        ];
        assert_eq!(check(&public, "POST /", &twice), foreign);
    }
}
