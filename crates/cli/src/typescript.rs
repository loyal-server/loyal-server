//! Type checking, with TypeScript's own compiler. It is a native program, which
//! is downloaded when first needed.

use std::path::{Path, PathBuf};
use std::process::Stdio;

use base64::Engine;
use serde_json::{Value, json};
use sha2::{Digest, Sha512};

use crate::project::{FOLDER, TYPES_FOLDER};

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
type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// The compiler, downloaded if it is not there yet.
fn compiler() -> Result<PathBuf> {
    use std::env::consts::{ARCH, OS};
    let package = PACKAGES
        .iter()
        .find(|(os, arch, ..)| (*os, *arch) == (OS, ARCH));
    let (_, _, name, expected) = package.ok_or("type checking does not work on this system")?;
    let cache = crate::download::cache()?;
    let folder = cache.join(format!("typescript-{VERSION}-{name}"));
    let compiler = folder.join("package/lib/tsc");
    if compiler.is_file() {
        return Ok(compiler);
    }
    let url = format!(
        "https://registry.npmjs.org/@typescript/typescript-{name}/-/typescript-{name}-{VERSION}.tgz"
    );
    eprintln!("Downloading TypeScript {VERSION}, once");
    let archive = crate::download::get(&url).map_err(|error| {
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

/// Where app code uses something that `ours` declares as deprecated, such as
/// the types in the project's `.loyal-server` folder. Each is `file:line:column:
/// message`. TypeScript tells only editors, so this asks its language server, as
/// an editor does.
pub async fn deprecated_uses(project: &Path, ours: &Path) -> Result<Vec<String>> {
    let compiler = tokio::task::spawn_blocking(compiler).await??;
    let mut server = Lsp::start(&compiler, project)?;
    let root = file_uri(project);
    server
        .ask(
            "initialize",
            json!({
                "processId": std::process::id(),
                "rootUri": root,
                "workspaceFolders": [{ "uri": root, "name": "app" }],
                "capabilities": { "textDocument": { "diagnostic": {}, "definition": {} } },
            }),
        )
        .await?;
    server.tell("initialized", json!({})).await?;
    let mut found = Vec::new();
    for file in code_files(project) {
        let uri = file_uri(&file);
        let text = std::fs::read_to_string(&file)?;
        let opened = json!({ "textDocument": { "uri": uri, "languageId": "typescript", "version": 1, "text": text } });
        server.tell("textDocument/didOpen", opened).await?;
        let document = json!({ "textDocument": { "uri": uri } });
        let answer = server.ask("textDocument/diagnostic", document).await?;
        let items = answer["items"].as_array().cloned().unwrap_or_default();
        for item in items {
            // "'x' is deprecated", and the same of signatures and overloads.
            if !matches!(item["code"].as_u64(), Some(6385..=6387)) {
                continue;
            }
            let start = &item["range"]["start"];
            let at = json!({ "textDocument": { "uri": uri }, "position": start });
            let declared = server.ask("textDocument/definition", at).await?;
            // What Preact deprecates is not ours to warn of.
            let packages = ours.join(TYPES_FOLDER);
            if !declarations(&declared)
                .iter()
                .any(|path| path.starts_with(ours) && !path.starts_with(&packages))
            {
                continue;
            }
            let place = file.strip_prefix(project).unwrap_or(&file).display();
            let line = start["line"].as_u64().unwrap_or_default() + 1;
            let column = start["character"].as_u64().unwrap_or_default() + 1;
            let message = item["message"].as_str().unwrap_or("this is deprecated");
            found.push(format!("{place}:{line}:{column}: {message}"));
        }
    }
    server.end().await;
    Ok(found)
}

/// The project's own code, without what is made or downloaded.
pub fn code_files(project: &Path) -> Vec<PathBuf> {
    let skipped = ["node_modules", "dist"];
    let mut found = Vec::new();
    let mut folders = vec![project.to_path_buf()];
    while let Some(folder) = folders.pop() {
        let Ok(entries) = std::fs::read_dir(&folder) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name();
            let name = name.to_string_lossy();
            // Such as `.loyal-server` and `.data`.
            if name.starts_with('.') || skipped.contains(&name.as_ref()) {
                continue;
            }
            match entry.file_type() {
                Ok(kind) if kind.is_dir() => folders.push(path),
                Ok(kind) if kind.is_file() => {
                    let is_code = [".ts", ".tsx", ".mts", ".cts"]
                        .iter()
                        .any(|end| name.ends_with(end) && !name.ends_with(&format!(".d{end}")));
                    if is_code {
                        found.push(path);
                    }
                }
                _ => {}
            }
        }
    }
    found.sort();
    found
}

/// The files of a `textDocument/definition` answer, which can be one location,
/// a list of them, or a list of links.
fn declarations(answer: &Value) -> Vec<PathBuf> {
    let all = match answer {
        Value::Array(all) => all.clone(),
        Value::Null => Vec::new(),
        one => vec![one.clone()],
    };
    all.iter()
        .filter_map(|one| one["uri"].as_str().or(one["targetUri"].as_str()))
        .filter_map(file_path)
        .collect()
}

fn file_uri(path: &Path) -> String {
    let mut uri = String::from("file://");
    for byte in path.to_string_lossy().bytes() {
        match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'/' | b'-' | b'.' | b'_' | b'~' => {
                uri.push(byte as char)
            }
            _ => uri += &format!("%{byte:02X}"),
        }
    }
    uri
}

fn file_path(uri: &str) -> Option<PathBuf> {
    let encoded = uri.strip_prefix("file://")?.as_bytes();
    let mut bytes = Vec::with_capacity(encoded.len());
    let mut at = 0;
    while at < encoded.len() {
        if encoded[at] == b'%' && at + 2 < encoded.len() {
            let hex = std::str::from_utf8(&encoded[at + 1..at + 3]).ok()?;
            bytes.push(u8::from_str_radix(hex, 16).ok()?);
            at += 3;
        } else {
            bytes.push(encoded[at]);
            at += 1;
        }
    }
    Some(PathBuf::from(String::from_utf8(bytes).ok()?))
}

/// TypeScript's language server, spoken to as an editor does: JSON with a
/// length before each message.
struct Lsp {
    process: tokio::process::Child,
    input: tokio::process::ChildStdin,
    output: tokio::io::BufReader<tokio::process::ChildStdout>,
    next: u64,
}

impl Lsp {
    fn start(compiler: &Path, project: &Path) -> Result<Self> {
        let mut process = tokio::process::Command::new(compiler)
            .args(["--lsp", "--stdio"])
            .current_dir(project)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()?;
        Ok(Self {
            input: process.stdin.take().expect("is a pipe"),
            output: tokio::io::BufReader::new(process.stdout.take().expect("is a pipe")),
            process,
            next: 0,
        })
    }

    async fn send(&mut self, message: Value) -> Result<()> {
        use tokio::io::AsyncWriteExt;
        let text = message.to_string();
        let framed = format!("Content-Length: {}\r\n\r\n{text}", text.len());
        self.input.write_all(framed.as_bytes()).await?;
        Ok(())
    }

    async fn receive(&mut self) -> Result<Value> {
        use tokio::io::{AsyncBufReadExt, AsyncReadExt};
        let mut length = None;
        loop {
            let mut line = String::new();
            if self.output.read_line(&mut line).await? == 0 {
                return Err("TypeScript's language server stopped".into());
            }
            let line = line.trim_end();
            if line.is_empty() {
                break;
            }
            if let Some(value) = line.strip_prefix("Content-Length: ") {
                length = Some(value.parse::<usize>()?);
            }
        }
        let length = length.ok_or("TypeScript's language server sent no length")?;
        let mut body = vec![0; length];
        self.output.read_exact(&mut body).await?;
        Ok(serde_json::from_slice(&body)?)
    }

    async fn tell(&mut self, method: &str, params: Value) -> Result<()> {
        self.send(json!({ "jsonrpc": "2.0", "method": method, "params": params }))
            .await
    }

    /// Answers what the server asks meanwhile with nothing, as an editor that
    /// can do none of it.
    async fn ask(&mut self, method: &str, params: Value) -> Result<Value> {
        self.next += 1;
        let id = self.next;
        self.send(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))
            .await?;
        loop {
            let message = self.receive().await?;
            match (&message["id"], message.get("method")) {
                (Value::Number(number), None) if number.as_u64() == Some(id) => {
                    if let Some(error) = message.get("error") {
                        return Err(format!("TypeScript's language server: {error}").into());
                    }
                    return Ok(message["result"].clone());
                }
                (asked @ (Value::Number(_) | Value::String(_)), Some(_)) => {
                    let asked = asked.clone();
                    self.send(json!({ "jsonrpc": "2.0", "id": asked, "result": null }))
                        .await?;
                }
                _ => {}
            }
        }
    }

    async fn end(mut self) {
        let polite = async {
            self.ask("shutdown", Value::Null).await?;
            self.tell("exit", Value::Null).await?;
            Result::Ok(())
        };
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), polite).await;
        let _ = self.process.kill().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Only what loyal-server deprecates, not what the app itself does.
    #[tokio::test]
    async fn uses_of_what_is_deprecated_are_found() {
        let folder = tempfile::tempdir().unwrap();
        let project = &folder.path().canonicalize().unwrap();
        let write = |name: &str, text: &str| {
            let path = project.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        write(
            ".loyal-server/loyal-server.d.ts",
            "declare module \"loyal-server\" {\n  /** @deprecated Use `newer`. */\n  export function older(): number;\n  export function newer(): number;\n}\n",
        );
        write(
            "tsconfig.json",
            r#"{ "compilerOptions": { "strict": true, "noEmit": true, "module": "preserve", "target": "esnext" }, "include": ["**/*", ".loyal-server/loyal-server.d.ts"] }"#,
        );
        write(
            "own.ts",
            "/** @deprecated The app's own. */\nexport function mine(): number { return 1; }\n",
        );
        write(
            "endpoints/a b.ts",
            "import { older, newer } from \"loyal-server\";\nimport { mine } from \"../own.ts\";\nexport const x = older() + newer() + mine();\n",
        );
        let found = deprecated_uses(project, &project.join(FOLDER))
            .await
            .unwrap();
        assert_eq!(
            found,
            [
                "endpoints/a b.ts:1:10: 'older' is deprecated.",
                "endpoints/a b.ts:3:18: The signature '(): number' of 'older' is deprecated.",
            ]
        );
    }

    #[test]
    fn file_addresses_go_both_ways() {
        let path = Path::new("/a b/ä%/c.ts");
        assert_eq!(file_uri(path), "file:///a%20b/%C3%A4%25/c.ts");
        assert_eq!(file_path(&file_uri(path)).unwrap(), path);
    }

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
