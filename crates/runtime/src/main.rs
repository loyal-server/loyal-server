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
use std::path::PathBuf;
use std::process::ExitCode;

use app_bundle::{ABOUT, About, Bundle};
use clap::{CommandFactory, FromArgMatches, Parser, Subcommand};

/// Lets the CLI read our version and system from the file.
#[used]
static NOTE: &str = app_executable::NOTE;

type Result<T> = std::result::Result<T, String>;

#[derive(Parser)]
#[command(name = "script-server-runtime", version)]
struct Args {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Serve the app
    Serve {
        /// The app, if none is attached to this program
        bundle: Option<PathBuf>,
        #[arg(long, default_value = "127.0.0.1")]
        host: IpAddr,
        #[arg(long, default_value_t = 3000)]
        port: u16,
        #[command(flatten)]
        pool: pool::Options,
    },
    /// Load the app and print its config and endpoints as JSON
    Describe {
        /// The app, if none is attached to this program
        bundle: Option<PathBuf>,
    },
    /// Check that no file of the app is damaged
    Verify {
        /// The app, if none is attached to this program
        bundle: Option<PathBuf>,
    },
}

fn main() -> ExitCode {
    // Workers take nothing from the attached app, only what the server sends.
    let arguments: Vec<String> = std::env::args().skip(1).take(2).collect();
    let result = match &arguments[..] {
        [command, given] if command == "load" => worker::load(given),
        [command, given] if command == "work" => worker::work(given),
        _ => main_command(),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn main_command() -> Result<()> {
    let attached = app_executable::attached()?;
    let mut command = Args::command();
    if let Some(app) = &attached {
        let about = about(app)?;
        let runtime = env!("CARGO_PKG_VERSION");
        let content = &app.id()[..12];
        command = command.name(about.name).version(format!(
            "{} (runtime {runtime}, content {content})",
            about.version
        ));
        for name in ["serve", "describe", "verify"] {
            let hide = |command: clap::Command| command.mut_arg("bundle", |arg| arg.hide(true));
            command = command.mut_subcommand(name, hide);
        }
    }
    let args = Args::from_arg_matches(&command.get_matches()).map_err(|error| error.to_string())?;
    match args.command {
        Command::Describe { bundle } => run(describe(open(attached, bundle)?)),
        Command::Verify { bundle } => verify(&open(attached, bundle)?),
        Command::Serve {
            bundle,
            host,
            port,
            pool,
        } => {
            let bundle = open(attached, bundle)?;
            run(serve(bundle, SocketAddr::new(host, port), pool))
        }
    }
}

fn run(future: impl Future<Output = Result<()>>) -> Result<()> {
    let tokio = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build();
    tokio.map_err(|error| error.to_string())?.block_on(future)
}

fn about(app: &Bundle) -> Result<About> {
    let about = app.get(ABOUT).map_err(|error| error.to_string())?;
    let about = about.and_then(|text| serde_json::from_slice(text).ok());
    about.ok_or_else(|| "the attached app does not say what it is".into())
}

/// The attached app, or else the one in `file`.
fn open(attached: Option<Bundle<'static>>, file: Option<PathBuf>) -> Result<Bundle<'static>> {
    let file = match (attached, file) {
        (Some(app), None) => return Ok(app),
        (Some(_), Some(_)) => return Err("this program has its own app, and runs no other".into()),
        (None, Some(file)) => file,
        (None, None) => return Err("no app is attached to this runtime".into()),
    };
    let problem = |error: &dyn std::fmt::Display| format!("{}: {error}", file.display());
    let bytes = std::fs::read(&file).map_err(|error| problem(&error))?;
    // Stays in memory for as long as the program runs.
    Bundle::open(Box::leak(bytes.into())).map_err(|error| problem(&error))
}

fn verify(app: &Bundle) -> Result<()> {
    for path in app.paths() {
        app.get(path).map_err(|error| error.to_string())?;
    }
    println!("all {} files are intact", app.paths().count());
    Ok(())
}

async fn describe(bundle: Bundle<'static>) -> Result<()> {
    let loaded = load::load(&bundle).await?;
    let text = serde_json::to_string_pretty(&loaded.app).expect("is plain data");
    println!("{text}");
    Ok(())
}

async fn serve(bundle: Bundle<'static>, address: SocketAddr, options: pool::Options) -> Result<()> {
    let server = http::Server::start(bundle, options).await?;
    let listener = tokio::net::TcpListener::bind(address)
        .await
        .map_err(|error| format!("cannot listen on {address}: {error}"))?;
    let address = listener.local_addr().map_err(|error| error.to_string())?;
    println!("{}  http://{address}", server.title());
    http::serve(listener, server).await
}
