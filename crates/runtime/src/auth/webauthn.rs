//! Checks what browsers send for passkeys, as WebAuthn describes it. Only what
//! passkeys need: no attestation, since we do not ask which device made a key.

use aws_lc_rs::digest;
use aws_lc_rs::signature::{
    ECDSA_P256_SHA256_ASN1, ED25519, ParsedPublicKey, RSA_PKCS1_2048_8192_SHA256,
    RsaPublicKeyComponents, UnparsedPublicKey,
};
use base64::Engine;
use base64::prelude::BASE64_URL_SAFE_NO_PAD;
use serde_json::Value;

/// The kinds of keys that we accept, as COSE numbers them, in the order we prefer.
pub const ALGORITHMS: [i64; 3] = [ES256, EDDSA, RS256];
const ES256: i64 = -7;
const EDDSA: i64 = -8;
const RS256: i64 = -257;

/// The authenticator saw a person.
const PRESENT: u8 = 0x01;
/// And checked who it is, such as with a fingerprint or a PIN.
const VERIFIED: u8 = 0x04;
const HAS_KEY: u8 = 0x40;
const LONGEST_ID: usize = 1023;
const DEEPEST: usize = 16;

pub type Result<T> = std::result::Result<T, String>;

/// A value in CBOR, which authenticators use.
#[derive(Debug, Clone, PartialEq)]
pub enum Cbor {
    Int(i128),
    Bytes(Vec<u8>),
    Text(String),
    Array(Vec<Cbor>),
    Map(Vec<(Cbor, Cbor)>),
    Bool(bool),
    Null,
    /// Such as a number with a fraction, which nothing here needs.
    Other,
}

impl Cbor {
    fn get(&self, key: &Cbor) -> Option<&Cbor> {
        let Self::Map(pairs) = self else {
            return None;
        };
        pairs
            .iter()
            .find(|(given, _)| given == key)
            .map(|(_, value)| value)
    }

    fn at(&self, key: i128) -> Option<&Cbor> {
        self.get(&Self::Int(key))
    }

    fn field(&self, name: &str) -> Option<&Cbor> {
        self.get(&Self::Text(name.into()))
    }

    fn bytes(&self) -> Option<&[u8]> {
        match self {
            Self::Bytes(bytes) => Some(bytes),
            _ => None,
        }
    }

    fn int(&self) -> Option<i128> {
        match self {
            Self::Int(int) => Some(*int),
            _ => None,
        }
    }
}

/// Reads one value from the start, and says how many bytes it took. Only values of
/// a known length, as authenticators must send them.
pub fn read_cbor(bytes: &[u8]) -> Result<(Cbor, usize)> {
    let mut reader = Reader { bytes, at: 0 };
    let value = reader.value(0)?;
    Ok((value, reader.at))
}

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl Reader<'_> {
    fn take(&mut self, count: usize) -> Result<&[u8]> {
        let end = self
            .at
            .checked_add(count)
            .filter(|end| *end <= self.bytes.len());
        let end = end.ok_or("the CBOR ends too early")?;
        let taken = &self.bytes[self.at..end];
        self.at = end;
        Ok(taken)
    }

    /// The number that follows the first byte.
    fn number(&mut self, extra: u8) -> Result<u64> {
        let size = match extra {
            0..=23 => return Ok(extra.into()),
            24 => 1,
            25 => 2,
            26 => 4,
            27 => 8,
            _ => return Err("the CBOR has a length that it does not say in advance".into()),
        };
        let bytes = self.take(size)?;
        Ok(bytes
            .iter()
            .fold(0, |number, byte| number << 8 | u64::from(*byte)))
    }

    /// Never more items than bytes are left, so that no length can take all memory.
    fn count(&mut self, extra: u8) -> Result<usize> {
        let count = self.number(extra)?;
        match usize::try_from(count) {
            Ok(count) if count <= self.bytes.len() - self.at => Ok(count),
            _ => Err("the CBOR is longer than what was sent".into()),
        }
    }

    fn value(&mut self, depth: usize) -> Result<Cbor> {
        if depth > DEEPEST {
            return Err("the CBOR is nested too deeply".into());
        }
        let first = self.take(1)?[0];
        let (kind, extra) = (first >> 5, first & 0x1f);
        Ok(match kind {
            0 => Cbor::Int(self.number(extra)?.into()),
            1 => Cbor::Int(-1 - i128::from(self.number(extra)?)),
            2 => {
                let count = self.count(extra)?;
                Cbor::Bytes(self.take(count)?.to_vec())
            }
            3 => {
                let count = self.count(extra)?;
                let text = std::str::from_utf8(self.take(count)?);
                Cbor::Text(
                    text.map_err(|_| "the CBOR has text that is not UTF-8")?
                        .into(),
                )
            }
            4 => {
                let count = self.count(extra)?;
                let items = (0..count).map(|_| self.value(depth + 1));
                Cbor::Array(items.collect::<Result<_>>()?)
            }
            5 => {
                let count = self.count(extra)?;
                let mut pairs = Vec::with_capacity(count);
                for _ in 0..count {
                    pairs.push((self.value(depth + 1)?, self.value(depth + 1)?));
                }
                Cbor::Map(pairs)
            }
            // A tag, which says what the next value means.
            6 => {
                self.number(extra)?;
                self.value(depth + 1)?
            }
            _ => match extra {
                20 => Cbor::Bool(false),
                21 => Cbor::Bool(true),
                22 | 23 => Cbor::Null,
                24..=27 => {
                    self.number(extra)?;
                    Cbor::Other
                }
                0..=19 => Cbor::Other,
                _ => return Err("the CBOR has a value that is not allowed".into()),
            },
        })
    }
}

/// What a browser must have signed. `origin` is the page's, such as
/// `https://shop.example`, and `rp_id` its host.
pub struct Expected<'a> {
    pub challenge: &'a str,
    pub origin: &'a str,
    pub rp_id: &'a str,
}

/// The challenge that the browser says it answers, to find what we asked.
pub fn challenge_of(client_data: &[u8]) -> Option<String> {
    let data: Value = serde_json::from_slice(client_data).ok()?;
    data.get("challenge")?.as_str().map(String::from)
}

fn check_client_data(client_data: &[u8], kind: &str, expected: &Expected) -> Result<()> {
    let data: Value =
        serde_json::from_slice(client_data).map_err(|_| "the client data is not JSON")?;
    let text = |name: &str| data.get(name).and_then(Value::as_str);
    if text("type") != Some(kind) {
        return Err(format!("the client data is not for {kind}"));
    }
    if text("challenge") != Some(expected.challenge) {
        return Err("the client data answers another challenge".into());
    }
    if text("origin") != Some(expected.origin) {
        return Err("the client data comes from another site".into());
    }
    // From a frame inside another site.
    if data.get("crossOrigin") == Some(&Value::Bool(true)) {
        return Err("the client data comes from a frame".into());
    }
    Ok(())
}

/// The fixed part of the authenticator data, and what follows it.
struct AuthData<'a> {
    flags: u8,
    count: u32,
    rest: &'a [u8],
}

fn auth_data<'a>(bytes: &'a [u8], expected: &Expected) -> Result<AuthData<'a>> {
    if bytes.len() < 37 {
        return Err("the authenticator data is too short".into());
    }
    let rp_hash = digest::digest(&digest::SHA256, expected.rp_id.as_bytes());
    if bytes[..32] != *rp_hash.as_ref() {
        return Err("the passkey belongs to another site".into());
    }
    let flags = bytes[32];
    if flags & PRESENT == 0 || flags & VERIFIED == 0 {
        return Err("the authenticator did not check who uses it".into());
    }
    let count = u32::from_be_bytes(bytes[33..37].try_into().expect("has 4 bytes"));
    Ok(AuthData {
        flags,
        count,
        rest: &bytes[37..],
    })
}

/// A public key in COSE, as stored.
enum Key {
    /// The point, uncompressed.
    Es256(Vec<u8>),
    Ed25519(Vec<u8>),
    Rs256 {
        n: Vec<u8>,
        e: Vec<u8>,
    },
}

fn key(cose: &[u8]) -> Result<Key> {
    let wrong = || "the public key is not one that we accept".to_string();
    let (key, _) = read_cbor(cose)?;
    let bytes = |label| key.at(label).and_then(Cbor::bytes).map(<[u8]>::to_vec);
    let (kind, algorithm) = (key.at(1).and_then(Cbor::int), key.at(3).and_then(Cbor::int));
    let parsed = match (kind, algorithm.map(|one| one as i64)) {
        // EC2 with P-256.
        (Some(2), Some(ES256)) if key.at(-1).and_then(Cbor::int) == Some(1) => {
            let (x, y) = bytes(-2).zip(bytes(-3)).ok_or_else(wrong)?;
            if x.len() != 32 || y.len() != 32 {
                return Err(wrong());
            }
            Key::Es256([&[4][..], &x, &y].concat())
        }
        // OKP with Ed25519.
        (Some(1), Some(EDDSA)) if key.at(-1).and_then(Cbor::int) == Some(6) => {
            let x = bytes(-2).filter(|x| x.len() == 32).ok_or_else(wrong)?;
            Key::Ed25519(x)
        }
        (Some(3), Some(RS256)) => {
            let (n, e) = bytes(-1).zip(bytes(-2)).ok_or_else(wrong)?;
            // Some write a zero first, which the check does not accept.
            let plain = |number: Vec<u8>| -> Vec<u8> {
                number.into_iter().skip_while(|byte| *byte == 0).collect()
            };
            let (n, e) = (plain(n), plain(e));
            if !(256..=1024).contains(&n.len()) || e.is_empty() {
                return Err("the RSA key must have 2048 to 8192 bits".into());
            }
            Key::Rs256 { n, e }
        }
        _ => return Err(wrong()),
    };
    Ok(parsed)
}

fn verify(key: &Key, message: &[u8], signature: &[u8]) -> Result<()> {
    let checked = match key {
        Key::Es256(point) => {
            UnparsedPublicKey::new(&ECDSA_P256_SHA256_ASN1, point).verify(message, signature)
        }
        Key::Ed25519(x) => UnparsedPublicKey::new(&ED25519, x).verify(message, signature),
        Key::Rs256 { n, e } => {
            RsaPublicKeyComponents { n, e }.verify(&RSA_PKCS1_2048_8192_SHA256, message, signature)
        }
    };
    checked.map_err(|_| "the signature is wrong".into())
}

/// A passkey that a browser has just made.
#[derive(Debug)]
pub struct Made {
    pub id: Vec<u8>,
    /// As COSE.
    pub key: Vec<u8>,
    pub count: u32,
}

/// Checks what `navigator.credentials.create` gave.
pub fn check_new(client_data: &[u8], attestation: &[u8], expected: &Expected) -> Result<Made> {
    check_client_data(client_data, "webauthn.create", expected)?;
    let (object, _) = read_cbor(attestation)?;
    let data = object.field("authData").and_then(Cbor::bytes);
    let data = data.ok_or("the attestation has no authenticator data")?;
    let data = auth_data(data, expected)?;
    if data.flags & HAS_KEY == 0 || data.rest.len() < 18 {
        return Err("the authenticator sent no key".into());
    }
    // After the device's model, which we do not ask for.
    let length = usize::from(u16::from_be_bytes([data.rest[16], data.rest[17]]));
    let rest = &data.rest[18..];
    if length == 0 || length > LONGEST_ID || rest.len() < length {
        return Err("the passkey's id is not valid".into());
    }
    let (id, rest) = rest.split_at(length);
    let (_, used) = read_cbor(rest)?;
    let cose = rest[..used].to_vec();
    // So that a key that can never work is not stored.
    match key(&cose)? {
        Key::Es256(point) => {
            ParsedPublicKey::new(&ECDSA_P256_SHA256_ASN1, &point)
                .map_err(|_| "the public key is not a point on the curve")?;
        }
        Key::Ed25519(_) | Key::Rs256 { .. } => {}
    }
    Ok(Made {
        id: id.to_vec(),
        key: cose,
        count: data.count,
    })
}

/// Checks what `navigator.credentials.get` gave, and returns the authenticator's
/// count.
pub fn check_use(
    client_data: &[u8],
    auth: &[u8],
    signature: &[u8],
    cose: &[u8],
    expected: &Expected,
) -> Result<u32> {
    check_client_data(client_data, "webauthn.get", expected)?;
    let data = auth_data(auth, expected)?;
    let hash = digest::digest(&digest::SHA256, client_data);
    let message = [auth, hash.as_ref()].concat();
    verify(&key(cose)?, &message, signature)?;
    Ok(data.count)
}

/// Base64url, as browsers send binary values in JSON.
pub fn decode(text: &str) -> Option<Vec<u8>> {
    BASE64_URL_SAFE_NO_PAD
        .decode(text.trim_end_matches('='))
        .ok()
}

pub fn encode(bytes: &[u8]) -> String {
    BASE64_URL_SAFE_NO_PAD.encode(bytes)
}

#[cfg(test)]
mod tests;
