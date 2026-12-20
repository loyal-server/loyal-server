//! A built app as one block of bytes: a file during development, or a section
//! of the finished executable.
//!
//! `magic, index length (u32), index hash, index (JSON), padding, files`
//!
//! The index holds a hash of every file. Opening checks the index only, and each
//! file is checked the first time it is used, so opening a large app is as fast
//! as a small one.
//!
//! The hashes detect damage. They do not prove who made the app.

mod packed;

use std::collections::BTreeMap;
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};

use bytes::Bytes;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub use packed::{brotli, gzip};

/// The app's name and version, readable without running its code. See [`About`].
pub const ABOUT: &str = "app.json";
/// The app's config and endpoints as one JS module.
pub const SERVER: &str = "server/app.js";
/// Its source map.
pub const SERVER_MAP: &str = "server/app.js.map";
/// CSS for the server's own pages, such as the one for signing in.
pub const AUTH_STYLE: &str = "server/auth.css";
/// SQL files that change the app's database when the server starts.
pub const MIGRATIONS: &str = "migrations/";
/// Pictures of the app's landing page, `light.png` and `dark.png`. The same
/// folder in a project and in a bundle.
pub const SCREENSHOTS: &str = "screenshots/";
/// Bytes of one of them.
pub const MOST_SCREENSHOT: usize = 1024 * 1024;
/// How every PNG starts.
pub const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";
/// Files under this are public: `client/a/b.png` is served at `/a/b.png`.
pub const CLIENT: &str = "client/";
/// Source maps of client scripts. Never served.
pub const CLIENT_MAPS: &str = "client-maps/";
/// Copies of files under [`CLIENT`], packed with Brotli and gzip, where that makes
/// them smaller.
pub const CLIENT_BROTLI: &str = "client-br/";
pub const CLIENT_GZIP: &str = "client-gz/";
/// Public files whose names contain a hash of their content, so browsers may
/// keep them forever.
pub const CLIENT_HASHED: &str = "client/_app/";

/// A bundle starts with this. The last byte is the format version.
pub const MAGIC: &[u8; 8] = b"SSAPP\0\0\x01";
const HEADER: usize = 8 + 4 + 32;
const ALIGN: usize = 16;
/// Offsets in macOS executables are 32 bits, and the tool that attaches apps
/// does not check them.
pub const MAX_SIZE: usize = 2 << 30;

#[derive(Debug, PartialEq)]
pub enum Error {
    NotABundle,
    /// Made for another version of this format.
    Version(u8),
    Damaged(String),
    TooLarge(usize),
    BadPath(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotABundle => write!(f, "this is not an app bundle"),
            Self::Version(found) => write!(
                f,
                "this app bundle has format {found}, but this program reads format {}",
                MAGIC[7]
            ),
            Self::Damaged(what) => write!(f, "the app bundle is damaged: {what}"),
            Self::TooLarge(size) => write!(
                f,
                "the app is {} MB, and the most is {} MB",
                size >> 20,
                MAX_SIZE >> 20
            ),
            Self::BadPath(path) => write!(f, "a file in an app cannot be named {path:?}"),
        }
    }
}

impl std::error::Error for Error {}

/// The content of [`ABOUT`].
#[derive(Debug, Serialize, Deserialize)]
pub struct About {
    pub name: String,
    pub version: String,
}

#[derive(Serialize, Deserialize)]
struct Entry {
    offset: usize,
    length: usize,
    sha256: String,
    #[serde(skip)]
    checked: AtomicBool,
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// As [`Bundle::hash`] gives it.
pub fn hash(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

/// Paths are compared with request paths, so each file must have one spelling.
fn is_plain(path: &str) -> bool {
    !path.contains(['\\', '\0']) && path.split('/').all(|part| !matches!(part, "" | "." | ".."))
}

/// The same files always give the same bytes.
pub fn pack(files: &BTreeMap<String, Vec<u8>>) -> Result<Vec<u8>, Error> {
    let mut data = Vec::new();
    let mut entries = BTreeMap::new();
    for (path, bytes) in files {
        if !is_plain(path) {
            return Err(Error::BadPath(path.clone()));
        }
        let entry = Entry {
            offset: data.len(),
            length: bytes.len(),
            sha256: hash(bytes),
            checked: false.into(),
        };
        entries.insert(path, entry);
        data.extend(bytes);
        data.resize(data.len().next_multiple_of(ALIGN), 0);
    }
    let index = serde_json::to_vec(&entries).expect("has only strings and numbers");
    let mut out = MAGIC.to_vec();
    let length = u32::try_from(index.len()).map_err(|_| Error::TooLarge(index.len()))?;
    out.extend(length.to_le_bytes());
    out.extend(Sha256::digest(&index));
    out.extend(index);
    out.resize(out.len().next_multiple_of(ALIGN), 0);
    out.extend(data);
    if out.len() > MAX_SIZE {
        return Err(Error::TooLarge(out.len()));
    }
    Ok(out)
}

/// Copies of its files share its memory.
pub struct Bundle {
    id: String,
    entries: BTreeMap<String, Entry>,
    files: Bytes,
}

impl Bundle {
    pub fn open(bytes: impl Into<Bytes>) -> Result<Self, Error> {
        let bytes = bytes.into();
        let damaged = |what: &str| Error::Damaged(what.into());
        if bytes.len() < HEADER || bytes[..7] != MAGIC[..7] {
            return Err(Error::NotABundle);
        }
        if bytes[7] != MAGIC[7] {
            return Err(Error::Version(bytes[7]));
        }
        let length = u32::from_le_bytes(bytes[8..12].try_into().expect("is 4 bytes")) as usize;
        let hash = &bytes[12..HEADER];
        let index = bytes
            .get(HEADER..HEADER + length)
            .ok_or_else(|| damaged("it ends too early"))?;
        if Sha256::digest(index)[..] != *hash {
            return Err(damaged("its index was changed"));
        }
        let entries = serde_json::from_slice(index).map_err(|_| damaged("unreadable index"))?;
        let start = (HEADER + length).next_multiple_of(ALIGN);
        Ok(Self {
            id: hex(hash),
            entries,
            files: bytes.slice(start.min(bytes.len())..),
        })
    }

    /// Identifies the content of all files.
    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn paths(&self) -> impl Iterator<Item = &str> {
        self.entries.keys().map(String::as_str)
    }

    /// Of a file's content, as hex.
    pub fn hash(&self, path: &str) -> Option<&str> {
        self.entries.get(path).map(|entry| entry.sha256.as_str())
    }

    /// `None` if there is no such file.
    pub fn get(&self, path: &str) -> Result<Option<Bytes>, Error> {
        let Some(entry) = self.entries.get(path) else {
            return Ok(None);
        };
        let end = entry.offset.checked_add(entry.length);
        let bytes = end
            .filter(|end| *end <= self.files.len())
            .map(|end| self.files.slice(entry.offset..end))
            .ok_or_else(|| Error::Damaged(format!("{path} is cut off")))?;
        if !entry.checked.load(Ordering::Relaxed) {
            if hash(&bytes) != entry.sha256 {
                return Err(Error::Damaged(format!("{path} was changed")));
            }
            entry.checked.store(true, Ordering::Relaxed);
        }
        Ok(Some(bytes))
    }
}
