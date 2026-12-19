//! What the CLI downloads when first needed: the TypeScript compiler, and the
//! runtimes of its own release for other systems. Each is checked against a
//! checksum built into this program, and kept for all projects.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use app_executable::Target;
use sha2::{Digest, Sha256};

mod release {
    include!(concat!(env!("OUT_DIR"), "/release.rs"));
}

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// Runtimes have about 20 MB, compressed.
const LARGEST: u64 = 200 * 1024 * 1024;

/// Where downloads are kept for all projects.
pub fn cache() -> Result<PathBuf> {
    let home = || std::env::home_dir().ok_or("there is no home folder");
    let folder = match std::env::var_os("XDG_CACHE_HOME") {
        Some(folder) if Path::new(&folder).is_absolute() => folder.into(),
        _ if cfg!(target_os = "macos") => home()?.join("Library/Caches"),
        _ => home()?.join(".cache"),
    };
    Ok(folder.join("loyal-server"))
}

pub fn get(url: &str) -> Result<Vec<u8>> {
    let response = ureq::get(url).call()?;
    let mut bytes = Vec::new();
    let mut body = response.into_body().into_reader().take(LARGEST + 1);
    body.read_to_end(&mut bytes)?;
    if bytes.len() as u64 > LARGEST {
        return Err(format!("{url} is larger than expected").into());
    }
    Ok(bytes)
}

/// Whether this build comes from a release, and so can download runtimes.
pub fn is_release() -> bool {
    release::RELEASE.is_some()
}

/// The production runtime for `target`, from this program's own release.
/// `None` if this build is not from a release.
pub fn runtime(name: &str, target: Target) -> Result<Option<PathBuf>> {
    let Some(release) = release::RELEASE else {
        return Ok(None);
    };
    let file = format!("{name}-{}-{target}.gz", env!("CARGO_PKG_VERSION"));
    let Some((_, sum)) = release::SUMS.iter().find(|(known, _)| *known == file) else {
        return Ok(None);
    };
    let folder = cache()?.join("runtimes");
    let path = folder.join(file.trim_end_matches(".gz"));
    if path.is_file() {
        return Ok(Some(path));
    }
    eprintln!("Downloading the runtime for {target}, once");
    fetch(&format!("{release}/{file}"), sum, &path)?;
    Ok(Some(path))
}

/// Downloads a compressed program, checks it, and keeps it unpacked at `path`.
fn fetch(url: &str, sum: &str, path: &Path) -> Result<()> {
    let compressed = get(url).map_err(|error| format!("cannot download {url}: {error}"))?;
    let found: String = Sha256::digest(&compressed)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    if found != sum {
        return Err(format!("{url} is not the file of this release. Nothing was kept").into());
    }
    let mut program = Vec::new();
    flate2::read::GzDecoder::new(&compressed[..])
        .take(4 * LARGEST)
        .read_to_end(&mut program)?;
    let folder = path.parent().ok_or("the cache has no folder")?;
    std::fs::create_dir_all(folder)?;
    // Another process can be doing the same. The first to finish wins.
    let mut unfinished = tempfile::Builder::new()
        .prefix(".unfinished-")
        .tempfile_in(folder)?;
    unfinished.write_all(&program)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let permissions = std::fs::Permissions::from_mode(0o755);
        unfinished.as_file().set_permissions(permissions)?;
    }
    unfinished.persist(path).map_err(|error| error.error)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;

    use super::*;

    /// Serves `body` to every request.
    fn serve(body: Vec<u8>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for mut stream in listener.incoming().map_while(std::result::Result::ok) {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if line.trim().is_empty() {
                        break;
                    }
                }
                let head = format!(
                    "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(&body);
            }
        });
        base
    }

    #[test]
    fn only_the_runtime_of_the_release_is_kept() {
        let mut compressed = Vec::new();
        let mut encoder =
            flate2::write::GzEncoder::new(&mut compressed, flate2::Compression::fast());
        encoder.write_all(b"\x7fELF the runtime").unwrap();
        encoder.finish().unwrap();
        let sum: String = Sha256::digest(&compressed)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        let base = serve(compressed);
        let folder = tempfile::tempdir().unwrap();
        let path = folder
            .path()
            .join("runtimes/loyal-server-runtime-0.1.0-linux-x64");

        let wrong = "0".repeat(64);
        let refused = fetch(&format!("{base}/a.gz"), &wrong, &path).unwrap_err();
        assert!(refused.to_string().contains("not the file of this release"));
        assert!(!path.exists());

        fetch(&format!("{base}/a.gz"), &sum, &path).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"\x7fELF the runtime");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o755);
        }
    }

    #[test]
    fn builds_without_a_release_download_nothing() {
        assert!(!is_release());
        let found = runtime("loyal-server-runtime", Target::LinuxX64).unwrap();
        assert_eq!(found, None);
    }
}
