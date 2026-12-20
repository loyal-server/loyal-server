//! `loyal-server dev`: builds on every save, and has a development runtime show
//! the result.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use app_build::{Files, Mode};
use app_data::Folder;
use serde::de::DeserializeOwned;
use serde_json::json;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

use crate::runtime::{self, App, DEVELOPMENT};
use crate::{env, project, typescript, watch};

/// Of a project, for its data during development.
pub const DATA: &str = ".data";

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
    /// Returns the ports of the app and the dashboard.
    async fn start(
        port: u16,
        admin: u16,
        data: &Path,
        reloads: bool,
    ) -> Result<(Self, (u16, u16))> {
        let mut command = Command::new(runtime::path(DEVELOPMENT, None)?);
        if !reloads {
            command.env("LOYAL_SERVER_NO_RELOAD", "1");
        }
        let mut process = command
            .arg(port.to_string())
            .arg(admin.to_string())
            .arg(data)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let mut runtime = Self {
            input: process.stdin.take().expect("is a pipe"),
            output: BufReader::new(process.stdout.take().expect("is a pipe")).lines(),
            process,
            folder: tempfile::tempdir()?,
        };
        let ports = runtime.answer().await??;
        Ok((runtime, ports))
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

    /// Closes its input, which stops it, and waits until it has: until then it
    /// holds the data folder, which the next `dev` would find in use.
    async fn stop(self) {
        let Self {
            mut process, input, ..
        } = self;
        drop(input);
        let stopped = tokio::time::timeout(Duration::from_secs(10), process.wait()).await;
        if stopped.is_err() {
            let _ = process.kill().await;
        }
    }

    fn save(&self, name: &str, files: &Files) -> Result<PathBuf> {
        let path = self.folder.path().join(name);
        std::fs::write(&path, app_bundle::pack(files)?)?;
        Ok(path)
    }
}

/// What the runtime loads before the front end.
#[derive(PartialEq)]
struct Half {
    files: Files,
    seed: Option<Files>,
    env: env::Values,
}

struct Dev<'a> {
    project: &'a Path,
    runtime: Runtime,
    /// What the runtime loaded last, so that changes to the front end alone do
    /// not load it again.
    server: Option<(Half, App)>,
}

impl Dev<'_> {
    /// Returns what is wrong with the project, if anything is.
    async fn update(&mut self) -> Result<std::result::Result<(), String>> {
        // The list of endpoints can be different now.
        if let Err(problem) = project::prepare(self.project) {
            return self.problem(problem.to_string()).await;
        }
        let files = match app_build::server(self.project, Mode::Development).await {
            Ok(files) => files,
            Err(problems) => return self.problem(problems.to_string()).await,
        };
        let seed = match app_build::seed(self.project).await {
            Ok(seed) => seed,
            Err(problems) => return self.problem(problems.to_string()).await,
        };
        let env = match env::read(self.project) {
            Ok(env) => env,
            Err(problem) => return self.problem(problem).await,
        };
        let half = Half { files, seed, env };
        if self.server.as_ref().is_none_or(|(last, _)| *last != half) {
            let bundle = self.runtime.save("server", &half.files)?;
            let seed = half.seed.as_ref();
            let seed = seed
                .map(|seed| self.runtime.save("seed", seed))
                .transpose()?;
            let server = json!({ "bundle": bundle, "seed": seed, "env": half.env });
            match self.runtime.ask(json!({ "Server": server })).await? {
                Ok(app) => self.server = Some((half, app)),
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
                let bundle = self.runtime.save("client", &files)?;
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

/// What was said last about types, to say only what is new.
#[derive(Default)]
struct Types(String);

impl Types {
    async fn report(&mut self, project: &Path, has_own_client: bool) {
        let text = match typescript::problems(project, has_own_client).await {
            Ok(problems) if problems.is_empty() => String::new(),
            Ok(problems) => format!("\nType errors:\n{}\n", problems.join("\n")),
            Err(error) => format!("\nTypes are not checked: {error}\n"),
        };
        if text == self.0 {
            return;
        }
        match text.is_empty() {
            true => println!("No more type errors"),
            false => eprintln!("{text}"),
        }
        self.0 = text;
    }
}

/// A project that runs as under `dev`, for as long as this is kept.
pub struct Once {
    runtime: Runtime,
    /// With the database, which goes with it.
    _data: tempfile::TempDir,
}

impl Once {
    pub async fn stop(self) {
        self.runtime.stop().await;
    }
}

/// Builds once and serves, on a port that the system picks, with a new database
/// and the project's seed, so that a `dev` that runs is not in the way.
pub async fn serve_once(project: &Path) -> Result<(Once, u16)> {
    let project = &project.canonicalize()?;
    project::prepare(project)?;
    let data = tempfile::tempdir()?;
    let data_folder = data.path().join(DATA);
    let (runtime, (port, _)) = Runtime::start(0, 0, &data_folder, false).await?;
    let mut dev = Dev {
        project,
        runtime,
        server: None,
    };
    let built = dev.update().await;
    let once = Once {
        runtime: dev.runtime,
        _data: data,
    };
    match built {
        Ok(Ok(())) => Ok((once, port)),
        Ok(Err(problem)) => {
            once.stop().await;
            Err(format!("the app does not build\n\n{problem}").into())
        }
        Err(error) => {
            once.stop().await;
            Err(error)
        }
    }
}

/// Runs until it is interrupted.
pub async fn run(project: &Path, port: u16, admin: u16, reset: bool) -> Result<()> {
    let project = &project
        .canonicalize()
        .map_err(|error| format!("{}: {error}", project.display()))?;
    project::prepare(project)?;
    let data = project.join(DATA);
    if reset {
        Folder::for_development(&data).reset()?;
        println!("Deleted the old database and settings");
    }
    let (runtime, (port, admin)) = Runtime::start(port, admin, &data, true).await?;
    let mut dev = Dev {
        project,
        runtime,
        server: None,
    };
    let ended = tokio::select! {
        ended = serve(&mut dev, port, admin) => ended,
        () = asked_to_stop() => Ok(()),
    };
    dev.runtime.stop().await;
    ended
}

/// Ctrl-C, or another program asking.
async fn asked_to_stop() {
    use tokio::signal::unix::{SignalKind, signal};
    match signal(SignalKind::terminate()) {
        Ok(mut terminate) => {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = terminate.recv() => {}
            }
        }
        Err(_) => {
            let _ = tokio::signal::ctrl_c().await;
        }
    }
}

/// Builds on every save, until the runtime ends.
async fn serve(dev: &mut Dev<'_>, port: u16, admin: u16) -> Result<()> {
    let project = dev.project;
    let mut files = watch::Files::read(project, None, &watch::Files::default());
    let mut reason = "started".to_string();
    let mut listed = String::new();
    let mut types = Types::default();
    loop {
        let start = Instant::now();
        let mut builds = false;
        match dev.update().await? {
            Ok(()) => {
                let (_, app) = dev.server.as_ref().expect("is shown");
                let tools = app.agent_tools(port);
                let list = format!(
                    "\n{app}\n  http://localhost:{port}{tools}\n\nAdmin  http://localhost:{admin} (no sign-in in development)\n"
                );
                if list != listed {
                    println!("{list}");
                    listed = list;
                }
                println!("{reason}: ready in {} ms", start.elapsed().as_millis());
                builds = true;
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
        // Type errors do not stop the app from running, so nobody waits for this.
        // The next save cuts it short.
        let types = async {
            if builds {
                types.report(project, output.is_some()).await;
            }
            std::future::pending::<()>().await;
        };
        let next = tokio::select! {
            () = types => unreachable!("never ends"),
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
