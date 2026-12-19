//! The bundle reader, which reads the app out of the program's own file. Packs
//! files, reads them back, then damages the bytes: whatever is read must be the
//! file as it was packed, or refused.
#![no_main]

use std::collections::BTreeMap;

use libfuzzer_sys::fuzz_target;

fuzz_target!(
    |input: (BTreeMap<String, Vec<u8>>, Vec<(u16, u8)>, Vec<u8>)| {
        let (files, damage, raw) = input;
        // Also bytes that never were a bundle.
        if let Ok(bundle) = app_bundle::Bundle::open(raw) {
            let paths: Vec<String> = bundle.paths().map(String::from).collect();
            for path in paths {
                let _ = bundle.get(&path);
            }
        }
        let Ok(packed) = app_bundle::pack(&files) else {
            return;
        };
        let bundle = app_bundle::Bundle::open(packed.clone()).expect("what was packed opens");
        for (path, bytes) in &files {
            let found = bundle.get(path).expect("is whole").expect("is there");
            assert_eq!(&found[..], &bytes[..], "{path}");
        }
        let mut damaged = packed;
        for (at, value) in damage {
            let at = usize::from(at) % damaged.len();
            damaged[at] = value;
        }
        let Ok(bundle) = app_bundle::Bundle::open(damaged) else {
            return;
        };
        let paths: Vec<String> = bundle.paths().map(String::from).collect();
        for path in paths {
            if let Ok(Some(found)) = bundle.get(&path) {
                let original = files.get(&path).expect("no new files appear");
                assert_eq!(&found[..], &original[..], "{path} changed unnoticed");
            }
        }
    }
);
