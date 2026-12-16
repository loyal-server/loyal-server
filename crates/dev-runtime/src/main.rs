//! The runtime that `script-server dev` starts, with the same engine and limits
//! as the one apps ship in. What it adds is in this crate only, so finished apps
//! cannot contain it: replacing the app while running, reloading the browser,
//! and telling it about errors.
//!
//! The CLI sends one command on each line of our input, and gets one line back.

mod page;

use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use app_bundle::Bundle;
use runtime::{Endpoints, Options, Result, Server};
use serde::Deserialize;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::watch;

#[derive(Deserialize)]
enum Command {
    /// Load the config and endpoints in this bundle. The running app stays until
    /// its front end follows.
    Server(PathBuf),
    /// Show this front end, together with the server half loaded last.
    Client(PathBuf),
    /// The project does not build. Keep the running app, and show this text.
    Problem(String),
}

/// What the browser should see now.
#[derive(Clone, Default)]
struct Shown {
    /// `None` until the first build that works.
    server: Option<Server>,
    /// Changes with the app's content, and only then.
    version: String,
    problem: Option<String>,
}

fn main() -> ExitCode {
    // Must come before Tokio starts threads: workers lock themselves down, which
    // is refused once there are several.
    let result = runtime::worker().unwrap_or_else(|| {
        let tokio = tokio::runtime::Runtime::new().map_err(|error| error.to_string())?;
        let result = tokio.block_on(run());
        // Otherwise it would wait for the thread that reads our input.
        tokio.shutdown_background();
        result
    });
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

/// Ends when our input does, because the CLI is gone.
async fn run() -> Result<()> {
    let usage = "`script-server dev` starts this program itself";
    let port = std::env::args().nth(1).and_then(|port| port.parse().ok());
    // Only this computer can connect. Endpoints have no sign-in here.
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port.ok_or(usage)?));
    let listener = runtime::listen(address).await?;
    let address = listener.local_addr().map_err(|error| error.to_string())?;
    reply(&Ok(address.port()));

    let (shown, watching) = watch::channel(Shown::default());
    tokio::spawn(page::serve(listener, watching));
    let mut loaded: Option<(String, Arc<Endpoints>)> = None;
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        let command = serde_json::from_str(&line).map_err(|_| usage)?;
        match command {
            Command::Server(file) => reply(&match load(&file).await {
                Ok((version, endpoints)) => {
                    let app = endpoints.app().clone();
                    loaded = Some((version, endpoints.into()));
                    Ok(app)
                }
                Err(problem) => {
                    shown.send_modify(|shown| shown.problem = Some(problem.clone()));
                    Err(problem)
                }
            }),
            Command::Client(file) => {
                let (version, endpoints) = loaded.as_ref().ok_or(usage)?;
                let site = open(&file)?;
                shown.send_replace(Shown {
                    version: format!("{version}-{}", site.id()),
                    server: Some(Server {
                        endpoints: endpoints.clone(),
                        site: site.into(),
                    }),
                    problem: None,
                });
                reply(&Ok(()));
            }
            Command::Problem(problem) => {
                shown.send_modify(|shown| shown.problem = Some(problem));
                reply(&Ok(()));
            }
        }
    }
    Ok(())
}

fn reply(result: &Result<impl serde::Serialize>) {
    let text = serde_json::to_string(result).expect("is plain data");
    println!("{text}");
}

fn open(file: &Path) -> Result<Bundle> {
    let bytes = std::fs::read(file).map_err(|error| error.to_string())?;
    Bundle::open(bytes).map_err(|error| error.to_string())
}

async fn load(file: &Path) -> Result<(String, Endpoints)> {
    let bundle = open(file)?;
    let endpoints = Endpoints::start(&bundle, &Options::small()).await?;
    Ok((bundle.id().into(), endpoints))
}
