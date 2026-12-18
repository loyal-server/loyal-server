use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::rsa::KeySize;
use aws_lc_rs::signature::{
    ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, Ed25519KeyPair, KeyPair, RSA_PKCS1_SHA256,
    RsaKeyPair,
};
use serde_json::json;

use super::*;

fn hex(text: &str) -> Vec<u8> {
    let digits: Vec<u8> = text.bytes().filter(u8::is_ascii_hexdigit).collect();
    let pair = |pair: &[u8]| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap();
    digits.chunks(2).map(pair).collect()
}

#[test]
fn reads_the_examples_of_the_cbor_standard() {
    let read = |text: &str| read_cbor(&hex(text)).map(|(value, _)| value);
    for (text, expected) in [
        ("00", Cbor::Int(0)),
        ("17", Cbor::Int(23)),
        ("1818", Cbor::Int(24)),
        ("1b000000e8d4a51000", Cbor::Int(1_000_000_000_000)),
        ("20", Cbor::Int(-1)),
        ("3863", Cbor::Int(-100)),
        ("3bffffffffffffffff", Cbor::Int(-18_446_744_073_709_551_616)),
        ("4401020304", Cbor::Bytes(vec![1, 2, 3, 4])),
        ("6449455446", Cbor::Text("IETF".into())),
        ("62c3bc", Cbor::Text("ü".into())),
        (
            "83010203",
            Cbor::Array(vec![Cbor::Int(1), Cbor::Int(2), Cbor::Int(3)]),
        ),
        (
            "a201020304",
            Cbor::Map(vec![
                (Cbor::Int(1), Cbor::Int(2)),
                (Cbor::Int(3), Cbor::Int(4)),
            ]),
        ),
        ("f4", Cbor::Bool(false)),
        ("f5", Cbor::Bool(true)),
        ("f6", Cbor::Null),
        ("f93c00", Cbor::Other),
        ("c11a514b67b0", Cbor::Int(1_363_896_240)),
    ] {
        assert_eq!(read(text), Ok(expected), "{text}");
    }
    assert_eq!(
        read_cbor(&hex("0102")).unwrap().1,
        1,
        "only the first value"
    );
    for wrong in [
        "",
        "18",
        "4401",
        "5f42010243030405ff",
        "5bffffffffffffffff",
        "9bffffffffffffffff",
        "62c328",
        "ff",
        &"81".repeat(40),
    ] {
        assert!(read(wrong).is_err(), "{wrong}");
    }
}

/// Writes CBOR for the tests.
enum W {
    I(i64),
    B(Vec<u8>),
    T(&'static str),
    M(Vec<(W, W)>),
}

fn head(kind: u8, number: u64) -> Vec<u8> {
    let kind = kind << 5;
    match number {
        0..=23 => vec![kind | number as u8],
        24..=0xff => vec![kind | 24, number as u8],
        0x100..=0xffff => [&[kind | 25][..], &(number as u16).to_be_bytes()].concat(),
        _ => [&[kind | 26][..], &(number as u32).to_be_bytes()].concat(),
    }
}

impl W {
    fn write(&self) -> Vec<u8> {
        match self {
            Self::I(int) if *int >= 0 => head(0, *int as u64),
            Self::I(int) => head(1, (-1 - int) as u64),
            Self::B(bytes) => [head(2, bytes.len() as u64), bytes.clone()].concat(),
            Self::T(text) => [head(3, text.len() as u64), text.as_bytes().to_vec()].concat(),
            Self::M(pairs) => {
                let mut all = head(5, pairs.len() as u64);
                for (key, value) in pairs {
                    all.extend(key.write());
                    all.extend(value.write());
                }
                all
            }
        }
    }
}

/// Plays the part of an authenticator.
enum Signer {
    Ec(EcdsaKeyPair),
    Ed(Ed25519KeyPair),
    Rsa(RsaKeyPair),
}

/// Reads `n` and `e` from an RSAPublicKey in DER, which only needs lengths.
fn rsa_parts(der: &[u8]) -> (Vec<u8>, Vec<u8>) {
    fn item(der: &[u8]) -> (&[u8], &[u8]) {
        let (length, start) = match der[1] {
            short @ 0..=0x7f => (usize::from(short), 2),
            long => {
                let count = usize::from(long & 0x7f);
                let length = der[2..2 + count]
                    .iter()
                    .fold(0, |all, byte| all << 8 | usize::from(*byte));
                (length, 2 + count)
            }
        };
        (&der[start..start + length], &der[start + length..])
    }
    let (sequence, _) = item(der);
    let (n, rest) = item(sequence);
    let (e, _) = item(rest);
    (n.to_vec(), e.to_vec())
}

impl Signer {
    fn cose(&self) -> Vec<u8> {
        match self {
            Self::Ec(pair) => {
                let point = pair.public_key().as_ref();
                W::M(vec![
                    (W::I(1), W::I(2)),
                    (W::I(3), W::I(-7)),
                    (W::I(-1), W::I(1)),
                    (W::I(-2), W::B(point[1..33].to_vec())),
                    (W::I(-3), W::B(point[33..].to_vec())),
                ])
            }
            Self::Ed(pair) => W::M(vec![
                (W::I(1), W::I(1)),
                (W::I(3), W::I(-8)),
                (W::I(-1), W::I(6)),
                (W::I(-2), W::B(pair.public_key().as_ref().to_vec())),
            ]),
            Self::Rsa(pair) => {
                let (n, e) = rsa_parts(pair.public_key().as_ref());
                W::M(vec![
                    (W::I(1), W::I(3)),
                    (W::I(3), W::I(-257)),
                    (W::I(-1), W::B(n)),
                    (W::I(-2), W::B(e)),
                ])
            }
        }
        .write()
    }

    fn sign(&self, message: &[u8]) -> Vec<u8> {
        let random = SystemRandom::new();
        match self {
            Self::Ec(pair) => pair.sign(&random, message).unwrap().as_ref().to_vec(),
            Self::Ed(pair) => pair.sign(message).as_ref().to_vec(),
            Self::Rsa(pair) => {
                let mut signature = vec![0; pair.public_modulus_len()];
                pair.sign(&RSA_PKCS1_SHA256, &random, message, &mut signature)
                    .unwrap();
                signature
            }
        }
    }
}

const ORIGIN: &str = "https://shop.example";
const RP: &str = "shop.example";

fn expected(challenge: &str) -> Expected<'_> {
    Expected {
        challenge,
        origin: ORIGIN,
        rp_id: RP,
    }
}

fn client_data(kind: &str, challenge: &str, origin: &str) -> Vec<u8> {
    let data =
        json!({ "type": kind, "challenge": challenge, "origin": origin, "crossOrigin": false });
    data.to_string().into_bytes()
}

fn auth(rp: &str, flags: u8, count: u32, attested: &[u8]) -> Vec<u8> {
    let hash = digest::digest(&digest::SHA256, rp.as_bytes());
    [hash.as_ref(), &[flags], &count.to_be_bytes(), attested].concat()
}

fn attested(id: &[u8], cose: &[u8]) -> Vec<u8> {
    [&[0; 16][..], &(id.len() as u16).to_be_bytes(), id, cose].concat()
}

fn attestation(auth: Vec<u8>) -> Vec<u8> {
    W::M(vec![
        (W::T("fmt"), W::T("none")),
        (W::T("attStmt"), W::M(Vec::new())),
        (W::T("authData"), W::B(auth)),
    ])
    .write()
}

fn signers() -> Vec<Signer> {
    let ec = EcdsaKeyPair::generate(&ECDSA_P256_SHA256_ASN1_SIGNING).unwrap();
    let rsa = RsaKeyPair::generate(KeySize::Rsa2048).unwrap();
    vec![
        Signer::Ec(ec),
        Signer::Ed(Ed25519KeyPair::generate().unwrap()),
        Signer::Rsa(rsa),
    ]
}

#[test]
fn passkeys_of_each_kind_are_made_and_used() {
    for signer in signers() {
        let cose = signer.cose();
        let made = check_new(
            &client_data("webauthn.create", "c1", ORIGIN),
            &attestation(auth(RP, 0x45, 0, &attested(&[7; 20], &cose))),
            &expected("c1"),
        )
        .unwrap();
        assert_eq!((made.id, &made.key, made.count), (vec![7; 20], &cose, 0));

        let data = client_data("webauthn.get", "c2", ORIGIN);
        let auth = auth(RP, 0x05, 3, &[]);
        let signed = |auth: &[u8], data: &[u8]| {
            let hash = digest::digest(&digest::SHA256, data);
            signer.sign(&[auth, hash.as_ref()].concat())
        };
        let signature = signed(&auth, &data);
        let used = check_use(&data, &auth, &signature, &made.key, &expected("c2"));
        assert_eq!(used, Ok(3));

        let refused = |data: &[u8], auth: &[u8], signature: &[u8], problem: &str| {
            let found = check_use(data, auth, signature, &made.key, &expected("c2"));
            assert!(
                found.as_ref().is_err_and(|error| error.contains(problem)),
                "{found:?}"
            );
        };
        // What another page, site or challenge has.
        let other = client_data("webauthn.get", "c3", ORIGIN);
        refused(&other, &auth, &signed(&auth, &other), "another challenge");
        let other = client_data("webauthn.get", "c2", "https://evil.example");
        refused(&other, &auth, &signed(&auth, &other), "another site");
        let other = client_data("webauthn.create", "c2", ORIGIN);
        refused(
            &other,
            &auth,
            &signed(&auth, &other),
            "not for webauthn.get",
        );
        let mut framed: Value = serde_json::from_slice(&data).unwrap();
        framed["crossOrigin"] = Value::Bool(true);
        let framed = framed.to_string().into_bytes();
        refused(&framed, &auth, &signed(&auth, &framed), "a frame");
        let other = super::tests::auth("evil.example", 0x05, 3, &[]);
        refused(&data, &other, &signed(&other, &data), "another site");
        // Without a check of who uses it.
        let other = super::tests::auth(RP, 0x01, 3, &[]);
        refused(&data, &other, &signed(&other, &data), "did not check");
        // Changed after signing.
        let other = super::tests::auth(RP, 0x05, 4, &[]);
        refused(&data, &other, &signature, "signature is wrong");
        refused(&data, &auth, &signature[1..], "signature is wrong");
        refused(&data, &auth[..36], &signature, "too short");
    }
}

#[test]
fn only_keys_that_can_work_are_stored() {
    let make = |cose: &[u8], flags: u8| {
        check_new(
            &client_data("webauthn.create", "c1", ORIGIN),
            &attestation(auth(RP, flags, 0, &attested(&[7; 20], cose))),
            &expected("c1"),
        )
    };
    let good = signers().remove(0).cose();
    assert!(make(&good, 0x45).is_ok());
    assert!(make(&good, 0x05).is_err_and(|error| error.contains("no key")));
    assert!(make(&good, 0x41).is_err_and(|error| error.contains("did not check")));
    let other = |pairs: Vec<(W, W)>| make(&W::M(pairs).write(), 0x45);
    let point = |byte: u8| W::B(vec![byte; 32]);
    for (pairs, problem) in [
        (
            vec![
                (W::I(1), W::I(2)),
                (W::I(3), W::I(-7)),
                (W::I(-1), W::I(1)),
                (W::I(-2), point(1)),
                (W::I(-3), point(2)),
            ],
            "not a point",
        ),
        (
            vec![
                (W::I(1), W::I(2)),
                (W::I(3), W::I(-35)),
                (W::I(-1), W::I(2)),
                (W::I(-2), point(1)),
                (W::I(-3), point(2)),
            ],
            "not one that we accept",
        ),
        (
            vec![
                (W::I(1), W::I(3)),
                (W::I(3), W::I(-257)),
                (W::I(-1), W::B(vec![1; 128])),
                (W::I(-2), W::B(vec![1, 0, 1])),
            ],
            "2048 to 8192 bits",
        ),
        (
            vec![(W::I(1), W::I(1)), (W::I(3), W::I(-8)), (W::I(-1), W::I(6))],
            "not one that we accept",
        ),
    ] {
        let found = other(pairs);
        assert!(
            found.as_ref().is_err_and(|error| error.contains(problem)),
            "{found:?}"
        );
    }
    // An id of no length, or longer than allowed.
    for id in [vec![], vec![1; 1024]] {
        let auth = auth(RP, 0x45, 0, &attested(&id, &good));
        let found = check_new(
            &client_data("webauthn.create", "c1", ORIGIN),
            &attestation(auth),
            &expected("c1"),
        );
        assert!(found.is_err_and(|error| error.contains("id is not valid")));
    }
    assert_eq!(
        challenge_of(&client_data("webauthn.get", "c9", ORIGIN)).as_deref(),
        Some("c9")
    );
}
