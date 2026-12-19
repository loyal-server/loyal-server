//! Runs the quick start and the deployment guide, block by block, so that what
//! they say stays true. A comment before each block says what to do with it:
//!
//! - `<!-- run -->`: commands, which must succeed, in one shell. Its `cd` counts
//!   for the blocks after it.
//! - `<!-- run in the background, until "TEXT" -->`: one command that keeps
//!   running, such as `dev`, until TEXT appears in its output.
//! - `<!-- wait for "TEXT" -->`, without a block: until the command in the
//!   background says TEXT, after what it said before.
//! - `<!-- stop -->`, without a block: ends the commands in the background.
//! - `<!-- file PATH -->`: what to write into PATH. A `*` in it finds one file.
//! - `<!-- output -->`: lines of what the command before said, in order. `…`
//!   stands for anything.
//! - `<!-- run on a test server -->`: commands that change the system, run only
//!   where `LOYAL_SERVER_DOCS_SERVER=1`, such as in a disposable VM.
//! - `<!-- run where Docker is -->`: run only where `LOYAL_SERVER_DOCS_DOCKER=1`,
//!   since it builds an image and starts a container.
//! - `<!-- instead: COMMAND -->`: run COMMAND, which does what the block does
//!   without what tests do not have, such as another computer.
//! - `<!-- not run: REASON -->`.
//! - `<!-- in tests: this system for linux-x64 -->`, without a block: tests use
//!   the system that they run on wherever later blocks say linux-x64.
//! - `<!-- in tests: "TEXT" becomes "OTHER" -->`, without a block: in later
//!   blocks, such as to spell out a default that the next comment changes.
//! - `<!-- in tests: free ports for 3000 and 3001 -->`, without a block: later
//!   blocks get ports that nothing else uses, since a developer may be running
//!   an app on the usual ones.
//!
//! A block without a comment fails the test, so that nothing goes unchecked.

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The guides use the usual ports, so they take turns.
static PORTS: Mutex<()> = Mutex::new(());

#[derive(Debug, PartialEq)]
enum Step {
    Run(String),
    Background { command: String, until: String },
    Wait(String),
    Stop,
    File { path: String, text: String },
    Output(String),
    Server(String),
    Docker(String),
    Instead(String),
    NotRun,
    ThisSystemFor(String),
    Becomes(String, String),
    FreePorts(Vec<String>),
}

struct Line {
    number: usize,
    step: Step,
}

fn quoted(text: &str) -> Option<String> {
    let text = text.trim();
    let inner = text.strip_prefix('"')?.strip_suffix('"')?;
    Some(inner.to_string())
}

/// What a comment asks for. `block` is the text of the block after it.
fn step(comment: &str, block: Option<String>) -> Result<Step, String> {
    let need = |block: Option<String>| block.ok_or(format!("<!-- {comment} --> needs a block"));
    let no = |step: Step, block: &Option<String>| match block {
        None => Ok(step),
        Some(_) => Err(format!("<!-- {comment} --> is for no block")),
    };
    if comment == "run" {
        return Ok(Step::Run(need(block)?));
    }
    if let Some(until) = comment.strip_prefix("run in the background, until ") {
        let until = quoted(until).ok_or("the text to wait for is in quotes")?;
        return Ok(Step::Background {
            command: need(block)?,
            until,
        });
    }
    if let Some(text) = comment.strip_prefix("wait for ") {
        return no(
            Step::Wait(quoted(text).ok_or("the text is in quotes")?),
            &block,
        );
    }
    if comment == "stop" {
        return no(Step::Stop, &block);
    }
    if let Some(path) = comment.strip_prefix("file ") {
        return Ok(Step::File {
            path: path.trim().into(),
            text: need(block)?,
        });
    }
    if comment == "output" {
        return Ok(Step::Output(need(block)?));
    }
    if comment == "run on a test server" {
        return Ok(Step::Server(need(block)?));
    }
    if comment == "run where Docker is" {
        return Ok(Step::Docker(need(block)?));
    }
    if let Some(command) = comment.strip_prefix("instead: ") {
        need(block)?;
        return Ok(Step::Instead(command.trim().into()));
    }
    if let Some(reason) = comment.strip_prefix("not run: ") {
        need(block)?;
        return match reason.trim().is_empty() {
            true => Err("say why it is not run".into()),
            false => Ok(Step::NotRun),
        };
    }
    if let Some(name) = comment.strip_prefix("in tests: this system for ") {
        return no(Step::ThisSystemFor(name.trim().into()), &block);
    }
    if let Some(change) = comment.strip_prefix("in tests: ")
        && let Some((from, to)) = change.split_once(" becomes ")
    {
        let (from, to) = quoted(from)
            .zip(quoted(to))
            .ok_or("both texts are in quotes")?;
        return no(Step::Becomes(from, to), &block);
    }
    if let Some(ports) = comment.strip_prefix("in tests: free ports for ") {
        let ports: Vec<String> = ports
            .split(" and ")
            .map(|port| port.trim().to_string())
            .collect();
        if !ports.iter().all(|port| port.parse::<u16>().is_ok()) {
            return Err("ports are numbers, such as 3000 and 3001".into());
        }
        return no(Step::FreePorts(ports), &block);
    }
    Err(format!("<!-- {comment} --> is not something tests know"))
}

/// Every block, with what to do with it. Comments that are not about tests,
/// such as `<!-- prettier-ignore -->`, are not allowed either.
fn steps(markdown: &str) -> Vec<Line> {
    let lines: Vec<&str> = markdown.lines().collect();
    let mut steps = Vec::new();
    let mut comment: Option<(usize, String)> = None;
    let mut at = 0;
    while at < lines.len() {
        let line = lines[at];
        let number = at + 1;
        at += 1;
        let trimmed = line.trim();
        if let Some(inner) = trimmed
            .strip_prefix("<!--")
            .and_then(|rest| rest.strip_suffix("-->"))
        {
            let inner = inner.trim().to_string();
            if let Some((before, text)) = comment.replace((number, inner)) {
                let step =
                    step(&text, None).unwrap_or_else(|problem| panic!("line {before}: {problem}"));
                steps.push(Line {
                    number: before,
                    step,
                });
            }
            continue;
        }
        if let Some(language) = trimmed.strip_prefix("```") {
            let indent = line.len() - line.trim_start().len();
            let mut text = String::new();
            loop {
                let Some(inside) = lines.get(at) else {
                    panic!("line {number}: the block does not end");
                };
                at += 1;
                if inside.trim() == "```" {
                    break;
                }
                text += inside.get(indent..).unwrap_or(inside.trim_start());
                text += "\n";
            }
            let Some((_, about)) = comment.take() else {
                panic!(
                    "line {number}: a ```{language} block without a comment that says what tests do with it"
                );
            };
            let step = step(&about, Some(text))
                .unwrap_or_else(|problem| panic!("line {number}: {problem}"));
            steps.push(Line { number, step });
            continue;
        }
        if !trimmed.is_empty()
            && let Some((before, text)) = comment.take()
        {
            let step =
                step(&text, None).unwrap_or_else(|problem| panic!("line {before}: {problem}"));
            steps.push(Line {
                number: before,
                step,
            });
        }
    }
    if let Some((before, text)) = comment {
        let step = step(&text, None).unwrap_or_else(|problem| panic!("line {before}: {problem}"));
        steps.push(Line {
            number: before,
            step,
        });
    }
    steps
}

/// Whether `expected` describes `actual`: each line of it, in order, with `…`
/// for anything.
fn describes(expected: &str, actual: &str) -> Result<(), String> {
    let mut actual_lines = actual.lines();
    for wanted in expected
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
    {
        let parts: Vec<&str> = wanted.split('…').collect();
        let matches = |line: &str| {
            let line = line.trim();
            let mut rest = line;
            for (place, part) in parts.iter().enumerate() {
                let found = if place == 0 {
                    rest.starts_with(part).then_some(0)
                } else {
                    rest.find(part)
                };
                let Some(found) = found else {
                    return false;
                };
                rest = &rest[found + part.len()..];
            }
            parts.len() > 1 && parts.last().is_some_and(|last| last.is_empty()) || rest.is_empty()
        };
        if !actual_lines.by_ref().any(matches) {
            return Err(format!(
                "no line like {wanted:?}, in this order, in:\n{actual}"
            ));
        }
    }
    Ok(())
}

/// Below the ports that systems give to connections, which could take it
/// before the command does.
fn free_port() -> u16 {
    static NEXT: std::sync::atomic::AtomicU16 = std::sync::atomic::AtomicU16::new(0);
    let first = 30_000 + (std::process::id() % 10_000) as u16;
    loop {
        let port = first + NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if std::net::TcpListener::bind(("127.0.0.1", port)).is_ok() {
            return port;
        }
    }
}

fn this_system() -> &'static str {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => "linux-x64",
        ("linux", "aarch64") => "linux-arm64",
        ("macos", "aarch64") => "macos-arm64",
        other => panic!("no runtime for {other:?}"),
    }
}

struct Background {
    child: Child,
    output: Arc<Mutex<String>>,
    /// How much of the output the last wait used.
    seen: usize,
}

struct Guide {
    folder: tempfile::TempDir,
    here: PathBuf,
    path: String,
    background: Vec<Background>,
    /// What the last command said.
    said: String,
    /// What later blocks say differently in tests, in this order.
    changes: Vec<(String, String)>,
    /// Whole numbers, so that one new port cannot contain another old one.
    ports: Vec<(String, String)>,
}

impl Drop for Guide {
    fn drop(&mut self) {
        self.stop();
    }
}

impl Guide {
    fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        let here = folder.path().canonicalize().unwrap();
        let programs = Path::new(env!("CARGO_BIN_EXE_loyal-server"))
            .parent()
            .unwrap();
        let path = format!(
            "{}:{}",
            programs.display(),
            std::env::var("PATH").unwrap_or_default()
        );
        Self {
            folder,
            here,
            path,
            background: Vec::new(),
            said: String::new(),
            changes: Vec::new(),
            ports: Vec::new(),
        }
    }

    fn text(&self, text: &str) -> String {
        let mut text = text.to_string();
        for (from, to) in &self.changes {
            text = text.replace(from.as_str(), to);
        }
        let mut changed = String::new();
        let mut digits = String::new();
        for c in text.chars().chain(['\n']) {
            if c.is_ascii_digit() {
                digits.push(c);
                continue;
            }
            let port = self.ports.iter().find(|(from, _)| *from == digits);
            changed += port.map_or(digits.as_str(), |(_, to)| to.as_str());
            digits.clear();
            changed.push(c);
        }
        changed.pop();
        changed
    }

    fn shell(&self) -> Command {
        let mut command = Command::new("sh");
        command
            .current_dir(&self.here)
            .env("PATH", &self.path)
            .env("UPDATE_CHECK", "off")
            .env_remove("DATA_DIR")
            .env_remove("PUBLIC_URL");
        command
    }

    fn run(&mut self, script: &str, at: &str) {
        let marker = self.folder.path().join(".here");
        let script = format!(
            "exec 2>&1\n{}\npwd > '{}'\n",
            self.text(script),
            marker.display()
        );
        let output = self.shell().args(["-ec", &script]).output().unwrap();
        self.said = String::from_utf8_lossy(&output.stdout).into_owned();
        assert!(output.status.success(), "{at} failed:\n{}", self.said);
        let here = std::fs::read_to_string(&marker).unwrap();
        self.here = PathBuf::from(here.trim());
    }

    fn start(&mut self, command: &str, until: &str, at: &str) {
        let command = self.text(command);
        assert_eq!(command.trim().lines().count(), 1, "{at}: one command");
        // `env` takes values before the command, as the shell does, and becomes it.
        let script = format!("exec 2>&1\nexec env {}", command.trim());
        let mut child = self
            .shell()
            .args(["-ec", &script])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let output = Arc::new(Mutex::new(String::new()));
        let (copy, pipe) = (output.clone(), child.stdout.take().unwrap());
        std::thread::spawn(move || {
            for line in BufReader::new(pipe).lines().map_while(Result::ok) {
                *copy.lock().unwrap() += &format!("{line}\n");
            }
        });
        self.background.push(Background {
            child,
            output,
            seen: 0,
        });
        self.wait(until, at);
    }

    /// For TEXT in what the last command in the background said since the last wait.
    fn wait(&mut self, text: &str, at: &str) {
        let text = self.text(text);
        let start = Instant::now();
        let last = self
            .background
            .last_mut()
            .unwrap_or_else(|| panic!("{at}: nothing runs in the background"));
        loop {
            let output = last.output.lock().unwrap().clone();
            if let Some(at) = output[last.seen..].find(&text) {
                self.said = output[last.seen..].to_string();
                last.seen += at + text.len();
                return;
            }
            if let Some(status) = last.child.try_wait().unwrap() {
                std::thread::sleep(Duration::from_millis(200));
                let output = last.output.lock().unwrap().clone();
                panic!("{at}: it ended ({status}) without {text:?}:\n{output}");
            }
            // The first `dev` downloads the TypeScript compiler.
            assert!(
                start.elapsed() < Duration::from_secs(180),
                "{at}: no {text:?} in:\n{output}"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn stop(&mut self) {
        for mut background in self.background.drain(..) {
            let _ = background.child.kill();
            let _ = background.child.wait();
        }
    }

    fn write(&self, path: &str, text: &str, at: &str) {
        let path = if path.contains('*') {
            let (folder, pattern) = path.rsplit_once('/').unwrap_or((".", path));
            let (start, end) = pattern.split_once('*').unwrap();
            let found: Vec<PathBuf> = std::fs::read_dir(self.here.join(folder))
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .filter(|path| {
                    let name = path.file_name().unwrap().to_string_lossy();
                    name.starts_with(start) && name.ends_with(end)
                })
                .collect();
            assert_eq!(found.len(), 1, "{at}: {path} is not one file: {found:?}");
            found.into_iter().next().unwrap()
        } else {
            self.here.join(path)
        };
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, self.text(text)).unwrap();
    }

    fn follow(&mut self, name: &str) {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../docs")
            .join(name);
        let markdown = std::fs::read_to_string(&path).unwrap();
        // What a guide says differently in tests is for that guide only.
        self.changes.clear();
        self.ports.clear();
        let on_server = std::env::var("LOYAL_SERVER_DOCS_SERVER").as_deref() == Ok("1");
        let has_docker = std::env::var("LOYAL_SERVER_DOCS_DOCKER").as_deref() == Ok("1")
            && Command::new("docker")
                .arg("info")
                .output()
                .is_ok_and(|output| output.status.success());
        // The output of what was not run is not checked either.
        let mut ran = true;
        for Line { number, step } in steps(&markdown) {
            let at = &format!("{name}:{number}");
            match step {
                Step::Run(script) => self.run(&script, at),
                Step::Background { command, until } => self.start(&command, &until, at),
                Step::Wait(text) => self.wait(&text, at),
                Step::Stop => self.stop(),
                Step::File { path, text } => self.write(&path, &text, at),
                Step::Output(expected) => {
                    if ran {
                        let expected = self.text(&expected);
                        if let Err(problem) = describes(&expected, &self.said) {
                            panic!("{at}: the output above is not this: {problem}");
                        }
                    }
                    continue;
                }
                Step::Server(script) if on_server => self.run(&script, at),
                Step::Docker(script) if has_docker => self.run(&script, at),
                Step::Instead(command) => self.run(&command, at),
                Step::Server(_) | Step::Docker(_) | Step::NotRun => {
                    ran = false;
                    continue;
                }
                Step::ThisSystemFor(name) => self.changes.push((name, this_system().into())),
                Step::Becomes(from, to) => self.changes.push((from, to)),
                Step::FreePorts(ports) => {
                    for port in ports {
                        self.ports.push((port, free_port().to_string()));
                    }
                }
            }
            ran = true;
        }
    }
}

#[test]
fn the_quick_start_works() {
    let _turn = PORTS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    Guide::new().follow("quick-start.md");
}

#[test]
fn the_deployment_guide_works() {
    let _turn = PORTS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    // It deploys the quick start's app, which stores data, as the guide says.
    let mut guide = Guide::new();
    guide.follow("quick-start.md");
    guide.follow("deploying.md");
}

#[test]
fn blocks_need_a_comment() {
    let found = steps("<!-- run -->\n```sh\nls\n```\n\n<!-- stop -->\n\nText.\n");
    let found: Vec<Step> = found.into_iter().map(|line| line.step).collect();
    assert_eq!(found, [Step::Run("ls\n".into()), Step::Stop]);
    let without = std::panic::catch_unwind(|| steps("Text.\n\n```sh\nls\n```\n"));
    assert!(without.is_err());
}

#[test]
fn output_is_described_line_by_line() {
    let actual = "hello 0.1.0\n  POST   /api/greet\n\nstarted: ready in 66 ms\n";
    assert!(describes("hello 0.1.0\nstarted: ready in … ms", actual).is_ok());
    assert!(
        describes("POST   /api/greet\nhello 0.1.0", actual).is_err(),
        "in order"
    );
    assert!(describes("started: ready in … s", actual).is_err());
    assert!(describes("started: …", actual).is_ok());
    assert!(describes("hello", actual).is_err(), "whole lines");
}

/// The help of `program` and of each of its commands, as Markdown. `name` is
/// what the reference calls the program.
fn help_reference(program: &Path, name: &str, words: &[String], level: usize) -> String {
    let output = Command::new(program)
        .args(words)
        .arg("--help")
        .output()
        .unwrap();
    assert!(output.status.success(), "{words:?}");
    let program_name = program.file_name().unwrap().to_string_lossy();
    let help = String::from_utf8(output.stdout)
        .unwrap()
        .replace(program_name.as_ref(), name);
    let title = [name.to_string()]
        .into_iter()
        .chain(words.iter().cloned())
        .collect::<Vec<_>>()
        .join(" ");
    let mut text = format!(
        "{} `{title}`\n\n```text\n{}\n```\n\n",
        "#".repeat(level),
        help.trim_end()
    );
    let commands = help
        .split("\nCommands:\n")
        .nth(1)
        .map(|rest| rest.split("\n\n").next().unwrap_or_default())
        .unwrap_or_default();
    for line in commands.lines() {
        let command = line.split_whitespace().next().unwrap_or_default();
        if command.is_empty() || command == "help" {
            continue;
        }
        let words: Vec<String> = words.iter().cloned().chain([command.to_string()]).collect();
        text += &help_reference(program, name, &words, (level + 1).min(4));
    }
    text
}

/// From the module's declarations: each export, with its comment, under the
/// module that has it.
fn module_reference(declarations: &str) -> String {
    let mut text = String::new();
    let mut lines = declarations.lines();
    while let Some(line) = lines.next() {
        let Some(module) = line
            .strip_prefix("declare module \"")
            .and_then(|rest| rest.strip_suffix("\" {"))
        else {
            continue;
        };
        text += &format!("## `{module}`\n\n");
        // Items begin at two spaces, after their comment.
        let mut items: Vec<(Vec<String>, Vec<String>)> = Vec::new();
        let mut comment: Vec<String> = Vec::new();
        let mut in_comment = false;
        for line in lines.by_ref() {
            if line == "}" {
                break;
            }
            let at_top = line.starts_with("  ") && !line.starts_with("   ");
            let trimmed = line.trim_start();
            if at_top && trimmed.starts_with("/**") || in_comment {
                in_comment = !line.contains("*/");
                comment.push(line.to_string());
            } else if at_top
                && ["export ", "type ", "const ", "interface ", "function "]
                    .iter()
                    .any(|start| trimmed.starts_with(start))
            {
                items.push((std::mem::take(&mut comment), vec![line.to_string()]));
            } else if at_top && trimmed.starts_with("//") {
                comment.clear();
            } else if let Some((_, body)) = items.last_mut() {
                body.push(line.to_string());
                comment.clear();
            }
        }
        for (comment, body) in items {
            let first = body[0].trim();
            let Some(declaration) = first.strip_prefix("export ") else {
                continue;
            };
            if declaration.starts_with("import") {
                continue;
            }
            let name: String = declaration
                .split_whitespace()
                .nth(1)
                .unwrap_or_default()
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            text += &format!("### `{name}`\n\n");
            let about: Vec<String> = comment
                .iter()
                .map(|line| {
                    let line = line.trim();
                    let line = line.strip_prefix("/**").unwrap_or(line);
                    let line = line.strip_suffix("*/").unwrap_or(line);
                    line.trim()
                        .strip_prefix('*')
                        .unwrap_or(line.trim())
                        .trim()
                        .to_string()
                })
                .filter(|line| !line.is_empty())
                .collect();
            if !about.is_empty() {
                text += &format!("{}\n\n", about.join(" "));
            }
            let code: Vec<&str> = body
                .iter()
                .map(|line| line.get(2..).unwrap_or(""))
                .collect();
            text += &format!("```ts\n{}\n```\n\n", code.join("\n").trim_end());
        }
    }
    text
}

/// What the files in docs/reference say. `LOYAL_SERVER_WRITE_DOCS=1` writes
/// them.
#[test]
fn the_reference_is_current() {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/reference");
    let cli = Path::new(env!("CARGO_BIN_EXE_loyal-server"));
    let mut files = vec![
        (
            "cli.md",
            format!(
                "# The CLI\n\nWritten by a test from what `loyal-server` says about itself. Do not change it here.\n\n{}",
                help_reference(cli, "loyal-server", &[], 2)
            ),
        ),
        (
            "module.md",
            format!(
                "# The `loyal-server` module\n\nWhat app code imports, from its declarations, which your editor shows too. Written by a test. Do not change it here.\n\n{}",
                module_reference(include_str!("../files/generated/loyal-server.d.ts"))
            ),
        ),
    ];
    // Some options are only for Linux, where apps run in production.
    if cfg!(target_os = "linux") {
        let program = cli.with_file_name("loyal-server-runtime");
        files.push((
            "program.md",
            format!(
                "# The app's program\n\nWhat `build` makes, here called `my-app`, as it is on Linux. Written by a test from what the program says about itself. Do not change it here.\n\n{}",
                help_reference(&program, "my-app", &[], 2)
            ),
        ));
    }
    let write = std::env::var("LOYAL_SERVER_WRITE_DOCS").as_deref() == Ok("1");
    for (name, text) in files {
        let path = folder.join(name);
        if write {
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(&path, &text).unwrap();
            continue;
        }
        let written = std::fs::read_to_string(&path).unwrap_or_default();
        assert!(
            written == text,
            "docs/reference/{name} is not current. Write it with LOYAL_SERVER_WRITE_DOCS=1 cargo test -p loyal-server --test docs the_reference"
        );
    }
}

/// As GitHub makes the anchor of a heading.
fn anchor(heading: &str) -> String {
    let text = heading.trim_start_matches('#').trim().to_lowercase();
    text.chars()
        .filter_map(|c| match c {
            ' ' => Some('-'),
            c if c.is_alphanumeric() || c == '-' || c == '_' => Some(c),
            _ => None,
        })
        .collect()
}

/// Every link from one of the docs to another, or to a file of the
/// repository, leads to something there, down to its heading.
#[test]
fn links_lead_somewhere() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap();
    let mut pages: Vec<PathBuf> = ["README.md", "SECURITY.md", "CONTRIBUTING.md"]
        .iter()
        .map(|page| root.join(page))
        .collect();
    for folder in ["docs", "docs/reference", "release"] {
        for entry in std::fs::read_dir(root.join(folder)).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_some_and(|extension| extension == "md") {
                pages.push(path);
            }
        }
    }
    let anchors = |path: &Path| -> Vec<String> {
        let text = std::fs::read_to_string(path).unwrap_or_default();
        let mut in_block = false;
        text.lines()
            .filter(|line| {
                if line.trim_start().starts_with("```") {
                    in_block = !in_block;
                }
                !in_block && line.starts_with('#')
            })
            .map(anchor)
            .collect()
    };
    let mut broken = Vec::new();
    for page in &pages {
        let text = std::fs::read_to_string(page).unwrap();
        for (at, _) in text.match_indices("](") {
            let rest = &text[at + 2..];
            let Some(end) = rest.find(')') else { continue };
            let link = &rest[..end];
            if link.contains("://") || link.starts_with("mailto:") {
                continue;
            }
            let (file, heading) = link.split_once('#').unwrap_or((link, ""));
            let target = match file {
                "" => page.clone(),
                file => page.parent().unwrap().join(file),
            };
            if !target.exists() {
                broken.push(format!("{}: {link}", page.display()));
            } else if !heading.is_empty() && !anchors(&target).contains(&heading.to_string()) {
                broken.push(format!(
                    "{}: {link}, which has no such heading",
                    page.display()
                ));
            }
        }
    }
    assert!(broken.is_empty(), "{}", broken.join("\n"));
}

#[test]
fn ports_change_as_whole_numbers() {
    let mut guide = Guide::new();
    guide.changes.push(("dev".into(), "dev --port 3000".into()));
    guide.ports = vec![
        ("3000".into(), "33001".into()),
        ("3001".into(), "30000".into()),
    ];
    assert_eq!(
        guide.text("loyal-server dev\nlocalhost:3000 and :3001, not 30001 or 13000"),
        "loyal-server dev --port 33001\nlocalhost:33001 and :30000, not 30001 or 13000"
    );
}
