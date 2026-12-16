//! What browsers let the app's pages do. A script that gets into a page, or a
//! bad package in the front end, should not be able to send data elsewhere.

use std::collections::BTreeMap;

use axum::http::header::{self, HeaderMap, HeaderValue};
use serde::{Deserialize, Serialize};
use url::Url;

use crate::address::Address;

/// The config's `browser`: other sites that pages can use, such as
/// `https://js.payments.example`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Browser {
    pub scripts: Vec<String>,
    pub styles: Vec<String>,
    pub images: Vec<String>,
    pub fonts: Vec<String>,
    pub media: Vec<String>,
    /// Where scripts can send data.
    pub connect: Vec<String>,
    /// Pages that can be shown inside ours.
    pub frames: Vec<String>,
    /// What pages can ask the user for, such as `camera`.
    pub features: Vec<String>,
}

const FEATURES: &[&str] = &[
    "bluetooth",
    "camera",
    "display-capture",
    "geolocation",
    "hid",
    "microphone",
    "midi",
    "payment",
    "serial",
    "usb",
];

impl Browser {
    /// Everything that is wrong. What passes cannot contain the characters that
    /// separate parts of a header.
    pub fn problems(&self) -> Vec<String> {
        let mut problems = Vec::new();
        let lists = [
            ("scripts", &self.scripts),
            ("styles", &self.styles),
            ("images", &self.images),
            ("fonts", &self.fonts),
            ("media", &self.media),
            ("connect", &self.connect),
            ("frames", &self.frames),
        ];
        for (name, sites) in lists {
            for site in sites {
                let url = Url::parse(site).ok();
                let is_safe = |url: &Url| match url.scheme() {
                    "https" => true,
                    "wss" => name == "connect",
                    _ => false,
                };
                let is_exact = |url: &Url| url.origin().ascii_serialization() == *site;
                if site.contains('*') || !url.is_some_and(|url| is_safe(&url) && is_exact(&url)) {
                    let rule = "must be a site such as \"https://cdn.example.com\", without a path or wildcards";
                    problems.push(format!("browser.{name}: {site:?} {rule}"));
                }
            }
        }
        for feature in &self.features {
            if !FEATURES.contains(&feature.as_str()) {
                let list = FEATURES.join(", ");
                problems.push(format!(
                    "browser.features: {feature:?} must be one of {list}"
                ));
            }
        }
        problems
    }

    /// For every answer, so that nothing depends on what kind it is.
    pub fn headers(&self, address: &Address) -> HeaderMap {
        let mut headers = HeaderMap::new();
        let mut set = |name, value: String| {
            let value = HeaderValue::from_str(&value).expect("the config was checked");
            headers.insert(name, value);
        };
        let rule = |name: &str, own: &str, more: &[String]| {
            let more: String = more.iter().map(|site| format!(" {site}")).collect();
            format!("{name} {own}{more}")
        };
        let rules = [
            rule("default-src", "'self'", &[]),
            // WebAssembly can only do what the app's own scripts can.
            rule("script-src", "'self' 'wasm-unsafe-eval'", &self.scripts),
            // Many frameworks write styles into the page.
            rule("style-src", "'self' 'unsafe-inline'", &self.styles),
            rule("img-src", "'self' data: blob:", &self.images),
            rule("font-src", "'self' data:", &self.fonts),
            rule("media-src", "'self' blob:", &self.media),
            rule("connect-src", "'self'", &self.connect),
            rule("frame-src", "'self'", &self.frames),
            rule("worker-src", "'self' blob:", &[]),
            rule("object-src", "'none'", &[]),
            rule("base-uri", "'self'", &[]),
            rule("form-action", "'self'", &[]),
            rule("frame-ancestors", "'none'", &[]),
        ];
        set(header::CONTENT_SECURITY_POLICY, rules.join("; "));
        set(header::X_FRAME_OPTIONS, "DENY".into());
        // Browsers must not guess that an answer is a script or page.
        set(header::X_CONTENT_TYPE_OPTIONS, "nosniff".into());
        let referrer = "strict-origin-when-cross-origin";
        set(header::REFERRER_POLICY, referrer.into());
        // Signing in with another service opens a window that answers us.
        let opener = "same-origin-allow-popups";
        set(
            "cross-origin-opener-policy".parse().expect("is a name"),
            opener.into(),
        );

        // Pages shown inside ours can use the same features as we do.
        let sites: BTreeMap<_, _> = self.frames.iter().map(|site| (site, ())).collect();
        let sites: String = sites.keys().map(|site| format!(" \"{site}\"")).collect();
        let features = FEATURES.iter().map(|feature| {
            match self.features.iter().any(|allowed| allowed == feature) {
                true => format!("{feature}=(self{sites})"),
                false => format!("{feature}=()"),
            }
        });
        let features = features.collect::<Vec<_>>().join(", ");
        set("permissions-policy".parse().expect("is a name"), features);
        if address.is_https() {
            let year = "max-age=31536000";
            set(header::STRICT_TRANSPORT_SECURITY, year.into());
        }
        headers
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_listed_sites_are_added() {
        let site = || vec!["https://a.example".to_string()];
        let browser = Browser {
            scripts: site(),
            connect: vec!["wss://b.example:8443".into()],
            frames: site(),
            features: vec!["payment".into()],
            ..Browser::default()
        };
        assert!(browser.problems().is_empty(), "{:?}", browser.problems());
        let headers = browser.headers(&Address::Local);
        let policy = headers["content-security-policy"].to_str().unwrap();
        for rule in [
            "script-src 'self' 'wasm-unsafe-eval' https://a.example; ",
            "connect-src 'self' wss://b.example:8443; ",
            "img-src 'self' data: blob:; ",
        ] {
            assert!(policy.contains(rule), "{rule}: {policy}");
        }
        let features = headers["permissions-policy"].to_str().unwrap();
        assert!(features.contains("payment=(self \"https://a.example\")"));
        assert!(features.contains("camera=()"));
        assert!(!headers.contains_key("strict-transport-security"));
        let public = Address::parse(Some("https://c.example")).unwrap();
        assert!(
            browser
                .headers(&public)
                .contains_key("strict-transport-security")
        );
    }

    #[test]
    fn nothing_else_gets_into_a_header() {
        for site in [
            "a.example",
            "*",
            "https:",
            "https://*.a.example",
            "http://a.example",
            "wss://a.example",
            "https://a.example/",
            "https://a.example/b.js",
            "https://a.example; script-src *",
            "https://a.example 'unsafe-inline'",
            "https://a.example\r\nset-cookie: a",
            "https://A.example",
            "data:",
            "'unsafe-inline'",
            "",
        ] {
            let browser = Browser {
                scripts: vec![site.into()],
                ..Browser::default()
            };
            assert_eq!(browser.problems().len(), 1, "{site}");
        }
        let browser = Browser {
            features: vec!["camera=*".into()],
            ..Browser::default()
        };
        assert_eq!(browser.problems().len(), 1);
    }
}
