//! Static files, straight from the bundle.

use app_bundle::{Bundle, CLIENT, CLIENT_BROTLI, CLIENT_GZIP, CLIENT_HASHED};
use axum::body::Body;
use axum::http::header::{self, HeaderMap, HeaderValue};
use axum::http::{Method, Response, StatusCode};
use percent_encoding::percent_decode_str;

use crate::log::log;

/// `None` if there is no such file.
pub fn find(bundle: &Bundle, url: &str) -> Option<String> {
    let path = percent_decode_str(url).decode_utf8().ok()?;
    let path = format!("{CLIENT}{}", path.strip_prefix('/')?);
    let path = match path.ends_with('/') {
        true => format!("{path}index.html"),
        false => path,
    };
    // The bundle holds one spelling of each path, so there is nothing to clean.
    bundle.hash(&path).is_some().then_some(path)
}

pub fn page(bundle: &Bundle) -> Option<String> {
    let page = format!("{CLIENT}index.html");
    bundle.hash(&page).is_some().then_some(page)
}

/// Which packed copy a client prefers: its folder in the bundle, and its name.
fn packed(headers: &HeaderMap) -> Vec<(&'static str, &'static str)> {
    let mut found = Vec::new();
    for (folder, name) in [(CLIENT_BROTLI, "br"), (CLIENT_GZIP, "gzip")] {
        let values = headers.get_all(header::ACCEPT_ENCODING).iter();
        let values = values.filter_map(|value| value.to_str().ok());
        let mut weight = None;
        for part in values.flat_map(|value| value.split(',')) {
            let mut fields = part.split(';').map(str::trim);
            let given = fields.next().unwrap_or_default();
            let is_named = given.eq_ignore_ascii_case(name);
            if !is_named && (given != "*" || weight.is_some()) {
                continue;
            }
            let given = fields.find_map(|field| field.strip_prefix("q="));
            let given = given.map_or(Some(1.0), |text| text.parse::<f32>().ok());
            weight = Some(given.unwrap_or(0.0));
        }
        let weight = weight.unwrap_or(0.0);
        if weight > 0.0 {
            found.push((weight, (folder, name)));
        }
    }
    // Keeps the order of equal ones.
    found.sort_by(|(a, _), (b, _)| b.total_cmp(a));
    found.into_iter().map(|(_, copy)| copy).collect()
}

#[derive(Debug, PartialEq)]
enum Part {
    All,
    /// The first byte, and the one after the last.
    Some(usize, usize),
    /// It asks for something after the end.
    Outside,
}

/// Several parts at once, and anything unclear, count as all of it. The standard
/// allows that, and makes it hard to ask for a lot with little.
fn part(range: &str, length: usize) -> Part {
    let Some((unit, range)) = range.split_once('=') else {
        return Part::All;
    };
    let Some((first, last)) = range.trim().split_once('-') else {
        return Part::All;
    };
    // Digits only, since `parse` also takes a plus sign. Numbers too large for us
    // are also after the end.
    let number = |text: &str| {
        let is_number = !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
        is_number.then(|| text.parse().unwrap_or(usize::MAX))
    };
    if !unit.eq_ignore_ascii_case("bytes") {
        return Part::All;
    }
    let (start, end) = match (first, number(first), last, number(last)) {
        ("", _, _, Some(count)) => (length.saturating_sub(count), length),
        (_, Some(first), "", _) => (first, length),
        (_, Some(first), _, Some(last)) if first <= last => {
            (first, last.saturating_add(1).min(length))
        }
        _ => return Part::All,
    };
    match start < end {
        true => Part::Some(start, end),
        false => Part::Outside,
    }
}

/// `path` must come from [`find`] or [`page`].
pub fn respond(
    bundle: &Bundle,
    path: &str,
    method: &Method,
    headers: &HeaderMap,
) -> Response<Body> {
    let name = path.strip_prefix(CLIENT).unwrap_or(path);
    let copy = |folder: &str| format!("{folder}{name}");
    let has_copies = [CLIENT_BROTLI, CLIENT_GZIP]
        .iter()
        .any(|folder| bundle.hash(&copy(folder)).is_some());
    let range = headers.get(header::RANGE).filter(|_| method == Method::GET);
    // Parts are always of the file itself, so that they fit together.
    let packed = (has_copies && range.is_none()).then(|| packed(headers));
    let packed = packed.unwrap_or_default().into_iter();
    let packed = packed.map(|(folder, name)| (copy(folder), name));
    let packed = packed
        .into_iter()
        .find(|(path, _)| bundle.hash(path).is_some());
    let (file, encoding) = match &packed {
        Some((path, name)) => (path.as_str(), Some(*name)),
        None => (path, None),
    };
    let (Some(hash), Ok(Some(bytes))) = (bundle.hash(file), bundle.get(file)) else {
        log!("{file} cannot be read from the bundle");
        return crate::http::error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal",
            "Internal error",
        );
    };
    // Each copy has its own.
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
    // The rest of a file that has changed would not fit to what the client has.
    let is_same = (headers.get(header::IF_RANGE)).is_none_or(|known| known == tag.as_str());
    let range = range
        .filter(|_| is_same)
        .and_then(|range| range.to_str().ok());
    let length = bytes.len();
    let part = range.map_or(Part::All, |range| part(range, length));
    let mut content_range = None;
    let (status, body) = match part {
        _ if is_known => (StatusCode::NOT_MODIFIED, Body::empty()),
        Part::All => (StatusCode::OK, Body::from(bytes)),
        Part::Some(start, end) => {
            content_range = Some(format!("bytes {start}-{}/{length}", end - 1));
            let part = Body::from(bytes.slice(start..end));
            (StatusCode::PARTIAL_CONTENT, part)
        }
        Part::Outside => {
            content_range = Some(format!("bytes */{length}"));
            (StatusCode::RANGE_NOT_SATISFIABLE, Body::empty())
        }
    };
    let mut response = Response::new(body);
    *response.status_mut() = status;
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
    if has_copies {
        set(header::VARY, "accept-encoding");
    }
    match encoding {
        Some(name) => set(header::CONTENT_ENCODING, name),
        None => set(header::ACCEPT_RANGES, "bytes"),
    }
    if let Some(range) = content_range.filter(|_| !is_known) {
        set(header::CONTENT_RANGE, &range);
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clients_choose_how_files_are_packed() {
        for (accepted, expected) in [
            (&[][..], &[][..]),
            (&["gzip, deflate, br, zstd"], &["br", "gzip"]),
            (&["gzip", "br"], &["br", "gzip"]),
            (&["GZIP"], &["gzip"]),
            (&["br;q=0.5, gzip;q=0.8"], &["gzip", "br"]),
            (&["br; q=0, gzip"], &["gzip"]),
            (&["*"], &["br", "gzip"]),
            (&["br;q=0, *"], &["gzip"]),
            (&["*, br;q=0"], &["gzip"]),
            (&["identity;q=1, *;q=0"], &[]),
            (&["br;q=a, gzip;q="], &[]),
            (&["brotli, x-br, "], &[]),
        ] {
            let mut headers = HeaderMap::new();
            for value in accepted {
                headers.append(header::ACCEPT_ENCODING, value.parse().unwrap());
            }
            let found: Vec<_> = packed(&headers).into_iter().map(|(_, name)| name).collect();
            assert_eq!(found, expected, "{accepted:?}");
        }
    }

    #[test]
    fn ranges_stay_inside_the_file() {
        for (range, expected) in [
            ("bytes=0-1", Part::Some(0, 2)),
            ("bytes=0-", Part::Some(0, 10)),
            ("bytes=9-", Part::Some(9, 10)),
            ("bytes=2-99", Part::Some(2, 10)),
            ("bytes=0-18446744073709551615", Part::Some(0, 10)),
            ("bytes=0-99999999999999999999999", Part::Some(0, 10)),
            ("Bytes=-3", Part::Some(7, 10)),
            ("bytes=-99", Part::Some(0, 10)),
            ("bytes=10-", Part::Outside),
            ("bytes=99999999999999999999999-", Part::Outside),
            ("bytes=-0", Part::Outside),
            ("bytes=0-1,3-4", Part::All),
            ("bytes=3-2", Part::All),
            ("bytes=-", Part::All),
            ("bytes=+1-2", Part::All),
            ("bytes=a-b", Part::All),
            ("bytes", Part::All),
            ("lines=0-1", Part::All),
            ("", Part::All),
        ] {
            assert_eq!(part(range, 10), expected, "{range}");
        }
        assert_eq!(part("bytes=0-", 0), Part::Outside);
        assert_eq!(part("bytes=-1", 0), Part::Outside);
    }
}
