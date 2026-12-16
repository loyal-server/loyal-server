//! Images, fonts and other files that client code refers to.

use std::path::Path;
use std::sync::{Arc, Mutex};

use sha2::{Digest, Sha256};

use crate::Files;

/// What an `import` of a file in client code treats as an asset.
const EXTENSIONS: &[&str] = &[
    "svg", "png", "jpg", "jpeg", "gif", "webp", "avif", "ico", "woff", "woff2", "ttf", "otf",
    "mp3", "mp4", "webm", "ogg", "pdf",
];

/// Collected under their public paths.
#[derive(Debug, Default, Clone)]
pub struct Assets(Arc<Mutex<Files>>);

impl Assets {
    pub fn is_asset(file: &str) -> bool {
        let extension = file.rsplit_once('.').map(|(_, extension)| extension);
        extension.is_some_and(|extension| EXTENSIONS.contains(&extension.to_lowercase().as_str()))
    }

    /// Adds a file from disk and returns its URL.
    pub fn add_file(&self, file: &Path) -> Result<String, String> {
        let bytes = std::fs::read(file).map_err(|error| format!("{}: {error}", file.display()))?;
        let name = file.file_name().unwrap_or_default().to_string_lossy();
        Ok(self.add(&name, bytes))
    }

    /// The URL contains a hash, so it changes whenever the content does.
    pub fn add(&self, name: &str, bytes: Vec<u8>) -> String {
        let (stem, extension) = name.rsplit_once('.').unwrap_or((name, "bin"));
        let safe = |text: &str| -> String {
            let keep = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_');
            text.chars()
                .map(|c| if keep(c) { c } else { '-' })
                .collect()
        };
        let hash = Sha256::digest(&bytes);
        let hash: String = hash.iter().take(5).map(|b| format!("{b:02x}")).collect();
        let name = format!("{}-{hash}.{}", safe(stem), safe(extension));
        let path = format!("{}{name}", app_bundle::CLIENT_HASHED);
        let url = url(&path);
        self.0.lock().unwrap().insert(path, bytes);
        url
    }

    pub fn take(&self) -> Files {
        std::mem::take(&mut *self.0.lock().unwrap())
    }
}

/// Where browsers find a file of the bundle.
pub fn url(path: &str) -> String {
    let public = path.strip_prefix(app_bundle::CLIENT);
    format!("/{}", public.expect("is a public file"))
}

/// Whether a link points to a file of the project, not to a page, another site
/// or embedded data.
pub fn is_relative(link: &str) -> bool {
    let scheme = link.split(['/', '?', '#']).next().unwrap_or_default();
    !link.is_empty() && !link.starts_with(['/', '#', '?']) && !scheme.contains(':')
}

/// `my%20font.eot?#iefix` is the file `my font.eot`, and the rest stays in the
/// URL.
pub fn split(link: &str) -> (String, &str) {
    let (path, rest) = link.split_at(link.find(['?', '#']).unwrap_or(link.len()));
    (decode(path).unwrap_or_else(|| path.into()), rest)
}

/// `None` if it is not valid percent-encoding of UTF-8 text.
fn decode(text: &str) -> Option<String> {
    let mut bytes = Vec::new();
    let mut parts = text.split('%');
    bytes.extend(parts.next()?.bytes());
    for part in parts {
        let digits = part.get(..2)?;
        bytes.push(u8::from_str_radix(digits, 16).ok()?);
        bytes.extend(part[2..].bytes());
    }
    String::from_utf8(bytes).ok()
}
