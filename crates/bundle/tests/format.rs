use std::collections::BTreeMap;

use app_bundle::{Bundle, Error, pack};

fn sample() -> BTreeMap<String, Vec<u8>> {
    [
        ("client/a.txt", "first"),
        ("client/empty", ""),
        ("server/app.js", "second"),
    ]
    .map(|(path, text)| (path.to_string(), text.as_bytes().to_vec()))
    .into()
}

#[test]
fn gives_back_what_was_packed() {
    let bytes = pack(&sample()).unwrap();
    let bundle = Bundle::open(bytes.clone()).unwrap();
    assert!(bundle.paths().eq(sample().keys()));
    for (path, content) in sample() {
        assert_eq!(bundle.get(&path), Ok(Some(content.into())));
    }
    assert_eq!(bundle.get("client/missing"), Ok(None));
    assert_eq!(bytes, pack(&sample()).unwrap());
}

#[test]
fn the_id_follows_the_content() {
    let id = |files| {
        let bytes = pack(&files).unwrap();
        Bundle::open(bytes).unwrap().id().to_string()
    };
    let mut changed = sample();
    changed.insert("client/a.txt".into(), b"other".to_vec());
    assert_eq!(id(sample()), id(sample()));
    assert_ne!(id(sample()), id(changed));
}

#[test]
fn an_empty_app_can_be_opened() {
    let bytes = pack(&BTreeMap::new()).unwrap();
    assert_eq!(Bundle::open(bytes).unwrap().paths().count(), 0);
}

/// Changes or removes every byte in turn. Nothing may panic, and no file may
/// come back with other content.
#[test]
fn damage_is_noticed() {
    let good = pack(&sample()).unwrap();
    let check = |bytes: &[u8]| {
        let Ok(bundle) = Bundle::open(bytes.to_vec()) else {
            return;
        };
        for (path, content) in sample() {
            if let Ok(found) = bundle.get(&path) {
                assert_eq!(found, Some(content.into()));
            }
        }
    };
    for at in 0..good.len() {
        check(&good[..at]);
        let mut bad = good.clone();
        bad[at] ^= 0xff;
        check(&bad);
    }
    let last = good.windows(6).position(|part| part == b"second").unwrap();
    let mut bad = good.clone();
    bad[last] = b'S';
    let bundle = Bundle::open(bad).unwrap();
    assert!(matches!(
        bundle.get("server/app.js"),
        Err(Error::Damaged(_))
    ));
}

#[test]
fn other_files_and_versions_are_refused() {
    assert_eq!(Bundle::open("").err(), Some(Error::NotABundle));
    assert_eq!(Bundle::open(vec![7; 100]).err(), Some(Error::NotABundle));
    let mut newer = pack(&sample()).unwrap();
    newer[7] = 9;
    assert_eq!(Bundle::open(newer).err(), Some(Error::Version(9)));
}

#[test]
fn every_file_has_one_spelling() {
    for path in ["", "/a", "a/", "a//b", "./a", "a/../b", "a\\b", "a\0"] {
        let files = BTreeMap::from([(path.to_string(), Vec::new())]);
        assert_eq!(pack(&files), Err(Error::BadPath(path.into())), "{path:?}");
    }
}
