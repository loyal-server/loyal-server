//! The runtime that `loyal-server dev` and `test` start, with the same engine and limits
//! as the one apps ship in. What it adds is in this crate only, so finished apps
//! cannot contain it: replacing the app while running, reloading the browser,
//! and telling it about errors.
//!
//! The CLI sends one command on each line of our input, and gets one line back.

mod admin;
mod fetches;
mod fresh;
mod page;
mod sign_in;
mod tests;

use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use app_bundle::Bundle;
use app_data::Folder;
use fresh::Fresh;
use runtime::{
    Address, AdminAbout, Dashboard, Declared, Endpoints, KeepTelemetry, Letter, LogLevel, LogStyle,
    Mail, Need, Options, Outside, Proxies, Result, RunningApp, Server,
};
use serde::Deserialize;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::watch;

const USAGE: &str = "`loyal-server` starts this program itself";

#[derive(Deserialize)]
enum Command {
    /// Load the config and endpoints in this bundle. The running app stays until
    /// its front end follows.
    Server {
        bundle: PathBuf,
        /// Fills a new database.
        seed: Option<PathBuf>,
        /// From the project's `.env`.
        env: HashMap<String, String>,
    },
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
        // For the developer, who reads it on a terminal or in the CLI.
        let style = LogStyle {
            json: false,
            least: LogLevel::Debug,
        };
        runtime::set_log_style(style);
        let tokio = tokio::runtime::Runtime::new().map_err(|error| error.to_string())?;
        let arguments: Vec<String> = std::env::args().skip(1).collect();
        let result = tokio.block_on(async {
            match &arguments[..] {
                // The results are printed already.
                [command, app, tests, seed @ ..] if command == "test" && seed.len() < 2 => {
                    // Values from the project's `.env`, which others could read in
                    // our arguments.
                    let env = std::io::read_to_string(std::io::stdin());
                    let env = env.map_err(|error| error.to_string())?;
                    let env = serde_json::from_str(&env).map_err(|_| USAGE)?;
                    let seed = seed.first().map(Path::new);
                    if !tests::run(app.as_ref(), tests.as_ref(), seed, &env).await? {
                        runtime::finish_log();
                        std::process::exit(1);
                    }
                    Ok(())
                }
                [port, admin, data] => run(port, admin, Folder::for_development(data).into()).await,
                _ => Err(USAGE.into()),
            }
        });
        // Otherwise it would wait for the thread that reads our input.
        tokio.shutdown_background();
        runtime::finish_log();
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
async fn run(port: &str, admin: &str, data: Arc<Folder>) -> Result<()> {
    let port = port.parse().map_err(|_| USAGE)?;
    let admin = admin.parse().map_err(|_| USAGE)?;
    // Only this computer can connect. Endpoints have no sign-in here.
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let listener = runtime::listen(runtime::reserve(address)?)?;
    let address = listener.local_addr().map_err(|error| error.to_string())?;
    let admin = SocketAddr::from((Ipv4Addr::LOCALHOST, admin));
    let admin = runtime::listen(runtime::reserve(admin)?)?;
    let admin_address = admin.local_addr().map_err(|error| error.to_string())?;
    reply(&Ok((address.port(), admin_address.port())));
    let about = AdminAbout {
        app: String::new(),
        version: String::new(),
        environment: Some("development".into()),
    };
    let dashboard = Dashboard::new(about, None, Box::new(admin::Developer));
    let dashboard = Arc::new(dashboard.with_data(data.clone()));
    let mut is_recording = false;
    tokio::spawn(runtime::serve_admin(admin, dashboard.clone()));

    let (shown, watching) = watch::channel(Shown::default());
    tokio::spawn(page::serve(listener, watching));
    runtime::start_metrics(data.clone());
    let mut loaded: Option<(String, Arc<Endpoints>)> = None;
    let mut last_seed = None;
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        let command = serde_json::from_str(&line).map_err(|_| USAGE)?;
        match command {
            Command::Server { bundle, seed, env } => {
                let loading = load(&bundle, seed.as_deref(), &env, &data, &mut last_seed);
                reply(&match loading.await {
                    Ok((version, endpoints)) => {
                        let endpoints = Arc::new(endpoints);
                        // For the dashboard's logs, once the app stores something,
                        // so that apps that do not get no folder.
                        if !is_recording && (data.has_data() || data.has(app_data::SYSTEM)) {
                            is_recording = true;
                            let keep = KeepTelemetry::parse(None, None)?;
                            // The app's endpoints change while this runs, so no
                            // rule is taken to name one that is gone.
                            runtime::watch_alerts(data.clone(), None);
                            if let Err(problem) = runtime::start_telemetry(&data, keep) {
                                eprintln!("requests are not recorded: {problem}");
                            }
                        }
                        let app = endpoints.app().clone();
                        dashboard.set_running(RunningApp {
                            declared: Declared::of(&app),
                            roles: app.roles.clone(),
                            address: Address::Local,
                            port: address.port(),
                            endpoints: endpoints.clone(),
                        });
                        dashboard.set_about(AdminAbout {
                            app: app.name.clone(),
                            version: app.version.clone(),
                            environment: Some("development".into()),
                        });
                        loaded = Some((version, endpoints));
                        Ok(app)
                    }
                    Err(problem) => {
                        shown.send_modify(|shown| shown.problem = Some(problem.clone()));
                        Err(problem)
                    }
                });
            }
            Command::Client(file) => {
                let (version, endpoints) = loaded.as_ref().ok_or(USAGE)?;
                let site = open(&file)?;
                let server = Server::new(
                    endpoints.clone(),
                    site.into(),
                    Address::Local.into(),
                    Proxies::default(),
                );
                shown.send_replace(Shown {
                    version: format!("{version}-{}", server.site_id()),
                    server: Some(server),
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

/// Does nothing for an app that stores nothing.
async fn make_data(
    bundle: &Bundle,
    seed: Option<&Bundle>,
    env: &HashMap<String, String>,
    data: &Folder,
) -> Result<()> {
    let migrations = runtime::migrations(bundle)?.len();
    if migrations == 0 && seed.is_none() {
        return Ok(());
    }
    // Other mistakes come first, since a migration must not change once it ran.
    let app = runtime::describe(bundle).await?;
    app.check_environment(env)?;
    let fresh = Fresh::new(bundle, &app.version, seed).await?;
    fresh.data.copy_to(data)?;
    let seed = if seed.is_some() { ", and seed.ts" } else { "" };
    eprintln!("made a new database. Migrations: {migrations}{seed}");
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

/// Letters go to the terminal, whoever they are for.
fn mail() -> Mail {
    let print = |letter: Letter| {
        let Letter { to, subject, text } = letter;
        let text = text.trim_end().replace('\n', "\n    ");
        eprintln!("an email to {to}: {subject}\n    {text}");
        Box::pin(async { Ok(()) }) as _
    };
    Mail {
        post: Some(Arc::new(print)),
        is_needed: false,
    }
}

/// `last_seed` identifies the content of `seed.ts` that was there before.
async fn load(
    file: &Path,
    seed: Option<&Path>,
    env: &HashMap<String, String>,
    data: &Folder,
    last_seed: &mut Option<String>,
) -> Result<(String, Endpoints)> {
    let (bundle, options) = (open(file)?, Options::small());
    let seed = seed.map(open).transpose()?;
    if !data.has_data() {
        make_data(&bundle, seed.as_ref(), env, data).await?;
        *last_seed = None;
    }
    let id = seed.map_or(String::new(), |seed| seed.id().into());
    if last_seed.replace(id.clone()).is_some_and(|last| last != id) {
        eprintln!(
            "seed.ts only fills new databases. To start over with one: loyal-server dev --reset"
        );
    }
    let endpoints = Endpoints::start(
        &bundle,
        &options,
        Outside::network(),
        env,
        Some(data),
        mail(),
        Need::Note,
    )
    .await?;
    Ok((bundle.id().into(), endpoints))
}
