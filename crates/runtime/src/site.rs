//! Static files, straight from the bundle.

use app_bundle::{Bundle, CLIENT, CLIENT_HASHED};
use axum::body::Body;
use axum::http::header::{self, HeaderMap, HeaderValue};
use axum::http::{Response, StatusCode};
use percent_encoding::percent_decode_str;

/// `None` if there is no such file.
pub fn find(bundle: &Bundle<'static>, url: &str) -> Option<String> {
    let path = percent_decode_str(url).decode_utf8().ok()?;
    let path = format!("{CLIENT}{}", path.strip_prefix('/')?);
    let path = match path.ends_with('/') {
        true => format!("{path}index.html"),
        false => path,
    };
    // The bundle holds one spelling of each path, so there is nothing to clean.
    bundle.hash(&path).is_some().then_some(path)
}

pub fn page(bundle: &Bundle<'static>) -> Option<String> {
    let page = format!("{CLIENT}index.html");
    bundle.hash(&page).is_some().then_some(page)
}

/// `path` must come from [`find`] or [`page`].
pub fn respond(bundle: &Bundle<'static>, path: &str, headers: &HeaderMap) -> Response<Body> {
    let (Some(hash), Ok(Some(bytes))) = (bundle.hash(path), bundle.get(path)) else {
        eprintln!("{path} cannot be read from the bundle");
        return crate::http::error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal",
            "Internal error",
        );
    };
    let tag = format!("\"{}\"", &hash[..32]);
    let cache = match path.starts_with(CLIENT_HASHED) {
        true => "public, max-age=31536000, immutable",
        // Browsers may keep it, but must ask whether it changed.
        false => "no-cache",
    };
    let known = headers.get(header::IF_NONE_MATCH);
    let known = known.and_then(|tags| tags.to_str().ok());
    let is_known = known.is_some_and(|tags| {
        let same = |known: &str| {
            matches!(known.trim().trim_start_matches("W/"), "*")
                || known.trim().trim_start_matches("W/") == tag
        };
        tags.split(',').any(same)
    });
    let mut response = Response::new(match is_known {
        true => Body::empty(),
        false => Body::from(bytes),
    });
    if is_known {
        *response.status_mut() = StatusCode::NOT_MODIFIED;
    }
    let mut kind = mime_guess::from_path(path)
        .first_or_octet_stream()
        .to_string();
    if kind.starts_with("text/") || kind.ends_with("javascript") {
        kind += "; charset=utf-8";
    }
    let headers = response.headers_mut();
    let mut set = |name, value: &str| {
        headers.insert(name, HeaderValue::from_str(value).expect("is plain text"));
    };
    set(header::CONTENT_TYPE, &kind);
    set(header::ETAG, &tag);
    set(header::CACHE_CONTROL, cache);
    response
}
