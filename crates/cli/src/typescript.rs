//! Type checking, with TypeScript's own compiler. It is a native program, which
//! is downloaded when first needed.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use base64::Engine;
use sha2::{Digest, Sha512};

use crate::project::FOLDER;

const VERSION: &str = "7.0.2";
/// Of the package for each system, as listed by the npm registry. Nothing that
/// differs from this is ever unpacked or run.
const PACKAGES: &[(&str, &str, &str, &str)] = &[
    (
        "macos",
        "aarch64",
        "darwin-arm64",
        "gowzar9MwS/aRWp6f3a4KUqzRjAZjOsmGNCM6LcTgXum+dBfgsBVMN+AgvOCCbguXyick6LJhpBszxMebJ8syA==",
    ),
    (
        "linux",
        "x86_64",
        "linux-x64",
        "EYdf2cNg7rgCWJnxCdJ+F3V39O8ihb37eHAu1LK8oAFizgTQbPOK7zHHXbPt8rX24COqODXeI3sIf0fCXG7H/A==",
    ),
    (
        "linux",
        "aarch64",
        "linux-arm64",
        "Qh4eU4/y3yDjnfjjyPYihMj5/ODIlmt+Bzu17OI+fiSRDW57QmU5SiN63exPRNJPKUzcc1INa1NXdrJ+MqHjUQ==",
    ),
];
/// The packages have 10 MB.
const LARGEST: u64 = 100 * 1024 * 1024;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// Where downloads are kept for all projects.
fn cache() -> Result<PathBuf> {
    let home = || std::env::home_dir().ok_or("there is no home folder");
    let folder = match std::env::var_os("XDG_CACHE_HOME") {
        Some(folder) if Path::new(&folder).is_absolute() => folder.into(),
        _ if cfg!(target_os = "macos") => home()?.join("Library/Caches"),
        _ => home()?.join(".cache"),
    };
    Ok(folder.join("script-server"))
}

/// The compiler, downloaded if it is not there yet.
fn compiler() -> Result<PathBuf> {
    use std::env::consts::{ARCH, OS};
    let package = PACKAGES
        .iter()
        .find(|(os, arch, ..)| (*os, *arch) == (OS, ARCH));
    let (_, _, name, expected) = package.ok_or("type checking does not work on this system")?;
    let cache = cache()?;
    let folder = cache.join(format!("typescript-{VERSION}-{name}"));
    let compiler = folder.join("package/lib/tsc");
    if compiler.is_file() {
        return Ok(compiler);
    }
    let url = format!(
        "https://registry.npmjs.org/@typescript/typescript-{name}/-/typescript-{name}-{VERSION}.tgz"
    );
    eprintln!("Downloading TypeScript {VERSION}, once");
    let archive = download(&url).map_err(|error| {
        format!("cannot download TypeScript, which checks types: {error}\n  {url}")
    })?;
    check(&archive, expected).map_err(|error| format!("{error}\n  {url}"))?;

    // Another process can be doing the same. Each unpacks its own copy, and the
    // first to finish wins.
    std::fs::create_dir_all(&cache)?;
    let unfinished = tempfile::Builder::new()
        .prefix(".unfinished-")
        .tempdir_in(&cache)?;
    tar::Archive::new(flate2::read::GzDecoder::new(&archive[..])).unpack(unfinished.path())?;
    if let Err(error) = std::fs::rename(unfinished.path(), &folder)
        && !compiler.is_file()
    {
        return Err(format!("{}: {error}", folder.display()).into());
    }
    Ok(compiler)
}

fn download(url: &str) -> Result<Vec<u8>> {
    let response = ureq::get(url).call()?;
    let mut bytes = Vec::new();
    let mut body = response.into_body().into_reader().take(LARGEST);
    body.read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn check(archive: &[u8], expected: &str) -> Result<()> {
    let found = base64::prelude::BASE64_STANDARD.encode(Sha512::digest(archive));
    match found == expected {
        true => Ok(()),
        false => Err("the downloaded TypeScript is not the expected one".into()),
    }
}

/// Checks a project, whose front end is left out if it has a build of its own.
/// Returns the problems, which can be none.
pub async fn problems(project: &Path, has_own_client: bool) -> Result<Vec<String>> {
    let compiler = tokio::task::spawn_blocking(compiler).await??;
    // The project's settings win. Ours are for projects without any.
    let settings = |own: &str, ours: &str| {
        let own = project.join(own);
        match own.is_file() {
            true => own,
            false => project.join(FOLDER).join(ours),
        }
    };
    let server = settings("tsconfig.json", "server.json");
    let mut found = run(&compiler, project, &server).await?;
    if !has_own_client && project.join("client").is_dir() {
        let client = settings("client/tsconfig.json", "client.json");
        for problem in run(&compiler, project, &client).await? {
            // Seen here only for their types, with a browser's globals. The other
            // half of this check has the right ones.
            if problem.starts_with("endpoints/") {
                continue;
            }
            // Code that both halves use is checked twice.
            if !found.contains(&problem) {
                found.push(problem);
            }
        }
    }
    Ok(found)
}

async fn run(compiler: &Path, project: &Path, settings: &Path) -> Result<Vec<String>> {
    let output = tokio::process::Command::new(compiler)
        .args(["--noEmit", "--pretty", "false", "-p"])
        .arg(settings)
        .current_dir(project)
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .output()
        .await?;
    let text = String::from_utf8_lossy(&output.stdout);
    let problems = parse(&text);
    if !output.status.success() && problems.is_empty() {
        let error = String::from_utf8_lossy(&output.stderr);
        return Err(format!("TypeScript ended with {}\n{text}{error}", output.status).into());
    }
    Ok(problems)
}

/// Turns `a.ts(3,7): error TS2322: Text` into `a.ts:3:7: Text (TS2322)`, which
/// terminals and editors can open. Indented lines belong to the one before.
fn parse(text: &str) -> Vec<String> {
    let mut problems: Vec<String> = Vec::new();
    for line in text.lines().filter(|line| !line.is_empty()) {
        match problems.last_mut() {
            Some(last) if line.starts_with(' ') => *last += &format!("\n  {line}"),
            _ => problems.push(rewrite(line).unwrap_or_else(|| line.into())),
        }
    }
    problems
}

fn rewrite(line: &str) -> Option<String> {
    let (place, rest) = line.split_once("): error ")?;
    let (file, position) = place.rsplit_once('(')?;
    let (line, column) = position.split_once(',')?;
    let (code, message) = rest.split_once(": ")?;
    Some(format!("{file}:{line}:{column}: {message} ({code})"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_expected_download_is_accepted() {
        let empty = "z4PhNX7vuL3xVChQ1m2AB9Yg5AULVxXcg/SpIdNs6c5H0NE8XYXysP+DGNKHfuwvY7kxvUdBeoGlODJ6+SfaPg==";
        assert!(check(b"", empty).is_ok());
        assert!(check(b"x", empty).is_err());
    }

    #[test]
    fn problems_have_a_position_that_editors_can_open() {
        let text = "a (1).ts(3,7): error TS2322: Type 'A' is wrong.\n  Because: of B.\n\
                    error TS18003: No inputs.\n";
        let expected = [
            "a (1).ts:3:7: Type 'A' is wrong. (TS2322)\n    Because: of B.",
            "error TS18003: No inputs.",
        ];
        assert_eq!(parse(text), expected);
    }
}
