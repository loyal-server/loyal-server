//! `script-server dev`: builds on every save, and has a development runtime show
//! the result.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Instant;

use app_build::{Files, Mode};
use serde::de::DeserializeOwned;
use serde_json::json;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

use crate::runtime::{self, App, DEVELOPMENT};
use crate::watch;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

struct Runtime {
    /// Ends with us: it stops when its input does.
    process: Child,
    input: ChildStdin,
    output: Lines<BufReader<ChildStdout>>,
    /// For the bundles we hand over.
    folder: tempfile::TempDir,
}

impl Runtime {
    /// Also returns the port, which the system picks if it was 0.
    async fn start(port: u16) -> Result<(Self, u16)> {
        let mut process = Command::new(runtime::path(DEVELOPMENT, None)?)
            .arg(port.to_string())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let mut runtime = Self {
            input: process.stdin.take().expect("is a pipe"),
            output: BufReader::new(process.stdout.take().expect("is a pipe")).lines(),
            process,
            folder: tempfile::tempdir()?,
        };
        let port = runtime.answer().await??;
        Ok((runtime, port))
    }

    /// The outer error means that the runtime itself is gone. It has told the
    /// terminal why.
    async fn answer<T: DeserializeOwned>(&mut self) -> Result<std::result::Result<T, String>> {
        let line = self.output.next_line().await?;
        let line = line.ok_or("the development runtime stopped")?;
        Ok(serde_json::from_str(&line)?)
    }

    async fn ask<T: DeserializeOwned>(
        &mut self,
        command: serde_json::Value,
    ) -> Result<std::result::Result<T, String>> {
        self.input
            .write_all(format!("{command}\n").as_bytes())
            .await?;
        self.answer().await
    }

    fn save(&self, files: &Files) -> Result<PathBuf> {
        let path = self.folder.path().join("bundle");
        std::fs::write(&path, app_bundle::pack(files)?)?;
        Ok(path)
    }
}

struct Dev<'a> {
    project: &'a Path,
    runtime: Runtime,
    /// What the runtime loaded last, so that changes to the front end alone do
    /// not load it again.
    server: Option<(Files, App)>,
}

impl Dev<'_> {
    /// Returns what is wrong with the project, if anything is.
    async fn update(&mut self) -> Result<std::result::Result<(), String>> {
        let files = match app_build::server(self.project, Mode::Development).await {
            Ok(files) => files,
            Err(problems) => return self.problem(problems.to_string()).await,
        };
        if self.server.as_ref().is_none_or(|(last, _)| *last != files) {
            let bundle = self.runtime.save(&files)?;
            match self.runtime.ask(json!({ "Server": bundle })).await? {
                Ok(app) => self.server = Some((files, app)),
                // The runtime shows this one itself.
                Err(problem) => return Ok(Err(problem)),
            }
        }
        let (_, app) = self.server.as_ref().expect("was just loaded");
        let client = match &app.client {
            Some(client) => app_build::own_client(self.project, &client.command, &client.output),
            None => app_build::client(self.project, Mode::Development).await,
        };
        match client {
            Ok(files) => {
                let bundle = self.runtime.save(&files)?;
                self.runtime.ask(json!({ "Client": bundle })).await
            }
            Err(problems) => self.problem(problems.to_string()).await,
        }
    }

    async fn problem(&mut self, problem: String) -> Result<std::result::Result<(), String>> {
        let shown = json!({ "Problem": problem });
        self.runtime.ask::<()>(shown).await??;
        Ok(Err(problem))
    }

    /// The folder that a front end's own build writes to.
    fn output(&self) -> Option<PathBuf> {
        let (_, app) = self.server.as_ref()?;
        let client = app.client.as_ref()?;
        Some(self.project.join(client.output.trim_end_matches('/')))
    }
}

/// Runs until it is interrupted.
pub async fn run(project: &Path, port: u16) -> Result<()> {
    let project = &project
        .canonicalize()
        .map_err(|error| format!("{}: {error}", project.display()))?;
    let (runtime, port) = Runtime::start(port).await?;
    let mut dev = Dev {
        project,
        runtime,
        server: None,
    };
    let mut files = watch::Files::read(project, None, &watch::Files::default());
    let mut reason = "started".to_string();
    let mut listed = String::new();
    loop {
        let start = Instant::now();
        match dev.update().await? {
            Ok(()) => {
                let (_, app) = dev.server.as_ref().expect("is shown");
                let list = format!("\n{app}\n  http://localhost:{port}\n");
                if list != listed {
                    println!("{list}");
                    listed = list;
                }
                println!("{reason}: ready in {} ms", start.elapsed().as_millis());
            }
            Err(problem) => {
                let kept = match listed.is_empty() {
                    true => "",
                    false => "\n\nThe last version that worked is still running.",
                };
                eprintln!("\n{reason}: this does not build\n\n{problem}{kept}\n");
            }
        }
        let output = dev.output();
        if let Some(output) = &output {
            files.leave_out(output);
        }
        let next = tokio::select! {
            next = watch::change(project, output.as_deref(), &files) => next,
            status = dev.runtime.process.wait() => {
                return Err(format!("the development runtime ended with {}", status?).into());
            }
        };
        reason = describe(project, &next.changed(&files));
        files = next;
    }
}

fn describe(project: &Path, changed: &[&Path]) -> String {
    let first = changed.first().expect("something changed");
    let first = first.strip_prefix(project).unwrap_or(first).display();
    match changed.len() {
        1 => first.to_string(),
        count => format!("{first} and {} more", count - 1),
    }
}
