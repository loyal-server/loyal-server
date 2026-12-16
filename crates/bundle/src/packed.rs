//! Smaller forms of files, which browsers can unpack.

use std::io::Write;

/// `quality` is from 0 to 11. The last two take far longer than the others.
pub fn brotli(bytes: &[u8], quality: u32) -> Vec<u8> {
    let mut packed = Vec::new();
    let mut writer = brotli::CompressorWriter::new(&mut packed, 64 << 10, quality, 22);
    writer.write_all(bytes).expect("only goes to memory");
    drop(writer);
    packed
}

/// Says nothing about when or where it was made.
pub fn gzip(bytes: &[u8]) -> Vec<u8> {
    let mut writer = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
    writer.write_all(bytes).expect("only goes to memory");
    writer.finish().expect("only goes to memory")
}
