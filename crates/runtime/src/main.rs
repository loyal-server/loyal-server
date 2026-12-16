//! Serves an app. It starts itself again as `load` and `work`, the processes
//! that run app code.

mod app;
mod http;
mod load;
mod pool;
mod positions;
mod site;
mod text;
mod wire;
mod worker;

use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use app_bundle::Bundle;
use clap::{Parser, Subcommand};

type Result<T> = std::result::Result<T, String>;

#[derive(Parser)]
#[command(name = "script-server-runtime", version)]
struct Args {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Serve an app bundle
    Serve {
        bundle: PathBuf,
        #[arg(long, default_value = "127.0.0.1")]
        host: IpAddr,
        #[arg(long, default_value_t = 3000)]
        port: u16,
        #[command(flatten)]
        pool: pool::Options,
    },
    /// Load an app and print its config and endpoints as JSON
    Describe { bundle: PathBuf },
    /// Started by the server: loads the app and saves the result
    #[command(hide = true)]
    Load { given: String },
    /// Started by the server: runs endpoints
    #[command(hide = true)]
    Work { given: String },
}

fn main() -> ExitCode {
    let result = match Args::parse().command {
        Command::Load { given } => worker::load(&given),
        Command::Work { given } => worker::work(&given),
        Command::Describe { bundle } => run(describe(&bundle)),
        Command::Serve {
            bundle,
            host,
            port,
            pool,
        } => run(serve(&bundle, SocketAddr::new(host, port), pool)),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn run(future: impl Future<Output = Result<()>>) -> Result<()> {
    let tokio = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build();
    tokio.map_err(|error| error.to_string())?.block_on(future)
}

/// Stays in memory for as long as the program runs.
fn open(file: &Path) -> Result<Bundle<'static>> {
    let problem = |error: &dyn std::fmt::Display| format!("{}: {error}", file.display());
    let bytes = std::fs::read(file).map_err(|error| problem(&error))?;
    Bundle::open(Box::leak(bytes.into())).map_err(|error| problem(&error))
}

async fn describe(file: &Path) -> Result<()> {
    let loaded = load::load(&open(file)?).await?;
    let text = serde_json::to_string_pretty(&loaded.app).expect("is plain data");
    println!("{text}");
    Ok(())
}

async fn serve(file: &Path, address: SocketAddr, options: pool::Options) -> Result<()> {
    let server = http::Server::start(open(file)?, options).await?;
    let listener = tokio::net::TcpListener::bind(address)
        .await
        .map_err(|error| format!("cannot listen on {address}: {error}"))?;
    let address = listener.local_addr().map_err(|error| error.to_string())?;
    println!("{}  http://{address}", server.title());
    http::serve(listener, server).await
}
