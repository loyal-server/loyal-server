//! The attached app: an index, then the files.
//!
//! `magic, index length (u32), index hash, index (JSON), padding, files`
//!
//! The index holds a hash of every file. Startup checks the index only, and each
//! file is checked the first time it is used. Hashing everything at startup
//! would make startup slower for bigger apps.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Where the app is attached. macOS allows 16 characters.
pub const SECTION: &str = "script_server";
/// The V8 snapshot for this exact runtime build.
pub const SNAPSHOT: &str = "runtime/snapshot";
/// The endpoints.
pub const BUNDLE: &str = "runtime/endpoints.js";

const MAGIC: &[u8; 8] = b"SSAPP\0\0\x01";
const HEADER: usize = 8 + 4 + 32;
/// File offsets in macOS binaries are 32 bits, and `libsui` does not check.
pub const MAX_SIZE: usize = 2 << 30;

#[derive(Serialize, Deserialize)]
pub struct Index {
    pub name: String,
    files: BTreeMap<String, Entry>,
}

#[derive(Serialize, Deserialize)]
struct Entry {
    offset: usize,
    length: usize,
    sha256: String,
    #[serde(skip)]
    checked: AtomicBool,
}

pub struct App {
    pub index: Index,
    files: &'static [u8],
}

fn hash(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// The same files always give the same bytes.
pub fn pack(name: &str, files: BTreeMap<String, Vec<u8>>) -> Result<Vec<u8>, String> {
    let mut data = Vec::new();
    let mut entries = BTreeMap::new();
    for (path, bytes) in files {
        let entry = Entry {
            offset: data.len(),
            length: bytes.len(),
            sha256: hash(&bytes),
            checked: false.into(),
        };
        entries.insert(path, entry);
        data.extend(bytes);
        data.resize(data.len().next_multiple_of(16), 0);
    }
    let index = serde_json::to_vec(&Index {
        name: name.into(),
        files: entries,
    })
    .unwrap();
    let mut out = MAGIC.to_vec();
    out.extend((index.len() as u32).to_le_bytes());
    out.extend(Sha256::digest(&index));
    out.extend(index);
    out.resize(out.len().next_multiple_of(16), 0);
    out.extend(data);
    if out.len() > MAX_SIZE {
        return Err(format!(
            "the app is {} MB; the most is {} MB",
            out.len() >> 20,
            MAX_SIZE >> 20
        ));
    }
    Ok(out)
}

/// Whether a program already has an app. Attaching a second one gives a macOS
/// program that does not start.
pub fn contains_app(program: &[u8]) -> bool {
    let starts = program
        .windows(MAGIC.len())
        .enumerate()
        .filter(|(_, window)| window == MAGIC);
    starts
        .into_iter()
        .any(|(start, _)| read_index(&program[start..]).is_some())
}

/// The index and where the files start, if it is undamaged.
fn read_index(bytes: &[u8]) -> Option<(Index, usize)> {
    if bytes.len() < HEADER || bytes[..8] != *MAGIC {
        return None;
    }
    let length = u32::from_le_bytes(bytes[8..12].try_into().unwrap()) as usize;
    let index = bytes.get(HEADER..HEADER + length)?;
    if Sha256::digest(index)[..] != bytes[12..HEADER] {
        return None;
    }
    Some((
        serde_json::from_slice(index).ok()?,
        (HEADER + length).next_multiple_of(16),
    ))
}

impl App {
    /// The app attached to this program, if there is one. Nothing is copied: the
    /// system reads pages from the file when they are first touched.
    pub fn attached() -> Result<Option<Self>, String> {
        match libsui::find_section(SECTION).map_err(|error| error.to_string())? {
            Some(bytes) => Self::parse(bytes).map(Some),
            None => Ok(None),
        }
    }

    pub fn parse(bytes: &'static [u8]) -> Result<Self, String> {
        let damaged = "the attached app is damaged";
        let (index, start) = read_index(bytes).ok_or(damaged)?;
        let files = bytes.get(start..).ok_or(damaged)?;
        Ok(Self { index, files })
    }

    /// `None` if there is no such file.
    pub fn file(&self, path: &str) -> Option<Result<&'static [u8], String>> {
        let entry = self.index.files.get(path)?;
        let damaged = || format!("{path} is damaged");
        let end = entry.offset.checked_add(entry.length);
        let Some(bytes) = end.and_then(|end| self.files.get(entry.offset..end)) else {
            return Some(Err(damaged()));
        };
        if !entry.checked.load(Ordering::Relaxed) {
            if hash(bytes) != entry.sha256 {
                return Some(Err(damaged()));
            }
            entry.checked.store(true, Ordering::Relaxed);
        }
        Some(Ok(bytes))
    }

    pub fn paths(&self) -> impl Iterator<Item = &String> {
        self.index.files.keys()
    }
}
