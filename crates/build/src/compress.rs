//! Makes smaller copies of the public files, for browsers that can unpack them.
//! The server never compresses anything itself.

use std::io::Write;

use app_bundle::{CLIENT, CLIENT_BROTLI, CLIENT_GZIP};

use crate::Files;

/// Files above this are packed a little less well, as they would take minutes.
const LARGE: usize = 4 << 20;
/// What the headers for a packed file take. Saving less is not worth it.
const LEAST: usize = 64;

/// Whether this kind of file gets smaller. Images, video and most fonts are packed
/// already.
fn is_loose(path: &str) -> bool {
    let kind = mime_guess::from_path(path).first_or_octet_stream();
    let (kind, part) = (kind.type_().as_str(), kind.essence_str());
    let ends = ["javascript", "json", "xml", "wasm", "manifest"];
    let fonts = ["font/ttf", "font/otf", "image/x-icon", "image/bmp"];
    kind == "text" || ends.iter().any(|end| part.ends_with(end)) || fonts.contains(&part)
}

fn brotli(bytes: &[u8]) -> Vec<u8> {
    let quality = if bytes.len() > LARGE { 9 } else { 11 };
    let mut packed = Vec::new();
    let mut writer = brotli::CompressorWriter::new(&mut packed, 64 << 10, quality, 22);
    writer.write_all(bytes).expect("only goes to memory");
    drop(writer);
    packed
}

fn gzip(bytes: &[u8]) -> Vec<u8> {
    // Says nothing about when or where it was made.
    let mut writer = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
    writer.write_all(bytes).expect("only goes to memory");
    writer.finish().expect("only goes to memory")
}

/// Adds packed copies where they are smaller.
pub fn compress(files: &mut Files) {
    let wanted = files.iter().filter_map(|(path, bytes)| {
        let name = path.strip_prefix(CLIENT)?;
        (is_loose(name) && bytes.len() > LEAST).then_some((name, bytes.as_slice()))
    });
    let mut wanted: Vec<_> = wanted.collect();
    // The largest take longest, so they must not come last.
    wanted.sort_by_key(|(_, bytes)| bytes.len());
    let wanted = std::sync::Mutex::new(wanted);
    let work = || {
        let mut packed = Vec::new();
        loop {
            let next = wanted.lock().expect("nothing panics with it").pop();
            let Some((name, bytes)) = next else {
                return packed;
            };
            for (folder, copy) in [(CLIENT_BROTLI, brotli(bytes)), (CLIENT_GZIP, gzip(bytes))] {
                if copy.len() + LEAST <= bytes.len() {
                    packed.push((format!("{folder}{name}"), copy));
                }
            }
        }
    };
    let threads = std::thread::available_parallelism().map_or(1, |count| count.get());
    let packed: Vec<_> = std::thread::scope(|scope| {
        let threads: Vec<_> = (0..threads).map(|_| scope.spawn(work)).collect();
        let results = threads.into_iter().map(|thread| thread.join());
        results
            .flat_map(|result| result.expect("does not panic"))
            .collect()
    });
    files.extend(packed);
}

#[cfg(test)]
mod tests {
    use std::io::Read;

    use super::*;

    #[test]
    fn packs_what_gets_smaller() {
        let text = "some text that repeats. ".repeat(500).into_bytes();
        let mut files = Files::new();
        for path in [
            "client/index.html",
            "client/_app/a.js",
            "client/a.css",
            "client/a.svg",
            "client/a.json",
            "client/a.wasm",
            "client/a.webmanifest",
            "client/a.ttf",
            "client/a.mp4",
            "client/a.png",
            "client/a.woff2",
            "client/a.unknown",
            "client-maps/a.js.map",
            "server/app.js",
        ] {
            files.insert(path.into(), text.clone());
        }
        files.insert("client/small.txt".into(), b"aaaaaaaaaaaaaaaaaaaaa".to_vec());
        // Does not repeat, so there is nothing to save.
        let random = (0..20u8).flat_map(|n| <sha2::Sha256 as sha2::Digest>::digest([n]));
        files.insert("client/random.txt".into(), random.collect());
        let before = files.clone();
        compress(&mut files);
        for folder in [CLIENT_BROTLI, CLIENT_GZIP] {
            let names = files.keys().filter_map(|path| path.strip_prefix(folder));
            let names: Vec<_> = names.collect();
            let expected = [
                "_app/a.js",
                "a.css",
                "a.json",
                "a.svg",
                "a.ttf",
                "a.wasm",
                "a.webmanifest",
                "index.html",
            ];
            assert_eq!(names, expected, "{folder}");
        }
        let mut back = Vec::new();
        let packed = &files["client-br/a.css"][..];
        brotli::Decompressor::new(packed, 4096)
            .read_to_end(&mut back)
            .unwrap();
        assert!(back == text && packed.len() < 200);
        back.clear();
        let packed = &files["client-gz/a.css"][..];
        flate2::read::GzDecoder::new(packed)
            .read_to_end(&mut back)
            .unwrap();
        assert!(back == text);
        // Same input, same bytes.
        let mut again = before;
        compress(&mut again);
        assert!(again == files);
    }
}
