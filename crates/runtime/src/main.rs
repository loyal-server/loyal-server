//! The program that apps ship in.

mod admins;
mod audit;
mod logs;
mod stats;
mod users;

use std::collections::HashMap;
use std::io::{IsTerminal, Write};
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use app_bundle::{ABOUT, About, Bundle};
use app_data::audit::{Actor, NewEntry, operator};
use app_data::{Folder, Status};
use clap::{CommandFactory, FromArgMatches, Parser, Subcommand};
use runtime::systemd;
use runtime::{
    ADMIN_ADDRESS, ADMIN_URL, Address, AdminAbout, AdminPlace, App, DATA_DIR, Dashboard, Declared,
    ENVIRONMENT_NAME, Endpoints, KeepTelemetry, LOG_FORMAT, LOG_LEVEL, LogStyle, MAIL_FROM, Mail,
    Need, Options, Outside, PASSKEYS_OFF, PUBLIC_URL, Passkeys, Proxies, Result, RunningApp,
    SMTP_URL, SNAPSHOTS, Server, Smtp, TELEMETRY_DAYS, TELEMETRY_MB, TRUSTED_PROXIES, Theme,
    Updates,
};

const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Lets the CLI read our version and system from the file.
#[used]
static NOTE: &str = app_executable::NOTE;

#[derive(Parser)]
#[command(name = "loyal-server-runtime", version)]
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
        pool: Options,
    },
    /// Check the environment and the data folder, and change nothing. Also works
    /// while another version of the app uses them
    Check {
        /// The app, if none is attached to this program
        bundle: Option<PathBuf>,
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
    /// Copies of all data, kept in the data folder
    #[command(subcommand)]
    Snapshot(SnapshotCommand),
    /// Show settings and features, or change them. Also works while the app runs
    Settings {
        /// The app, if none is attached to this program
        #[arg(long, value_name = "FILE")]
        bundle: Option<PathBuf>,
        #[command(subcommand)]
        change: Option<Change>,
    },
    /// The colors and logo: print, replace or reset them. Also works while the app
    /// runs
    #[command(subcommand)]
    Theme(ThemeCommand),
    /// Show all users, or change one. Also works while the app runs
    Users {
        /// The app, if none is attached to this program
        #[arg(long, value_name = "FILE")]
        bundle: Option<PathBuf>,
        #[command(subcommand)]
        change: Option<users::Change>,
    },
    /// Show the last requests and log lines. Also works while the app runs
    Logs(logs::Asked),
    /// Show calls, errors and times of each endpoint. Also works while the app runs
    Stats(stats::Asked),
    /// Show who changed what: the operator, users their own accounts, and admins
    Audit(audit::Asked),
    /// Show the admins of the dashboard, or change one. Also works while the app runs
    Admin {
        #[command(subcommand)]
        change: Option<admins::Change>,
    },
    /// Print a systemd unit that runs this program as a service, with how to
    /// install it
    Systemd {
        /// Of the service, its user and its folders [default: from the app's name]
        #[arg(long)]
        name: Option<String>,
        #[arg(long, default_value = "127.0.0.1")]
        host: IpAddr,
        #[arg(long, default_value_t = 3000)]
        port: u16,
        /// Worker processes [default: one per processor, at most 8]
        #[arg(long)]
        workers: Option<usize>,
        /// Calls that each worker can run at the same time
        #[arg(long, default_value_t = 16)]
        calls_per_worker: usize,
        /// Most memory one worker may use, in MB
        #[arg(long, default_value_t = systemd::WORKER_MEMORY_MB)]
        worker_memory: u64,
    },
}

#[derive(Subcommand)]
enum Change {
    /// Give a setting another value, or turn a feature on or off
    Set {
        name: String,
        /// Text without quotes, a number, true or false, or JSON. For features, on,
        /// off, a role such as staff, or a share of users such as 20%
        #[arg(allow_hyphen_values = true)]
        value: String,
    },
    /// Go back to the default
    Reset { name: String },
}

#[derive(Subcommand)]
enum ThemeCommand {
    /// Print the theme as JSON, to import it elsewhere
    Export,
    /// Replace the whole theme with one that was exported
    Import {
        /// What export printed
        file: PathBuf,
    },
    /// Go back to the default colors, without a logo
    Reset,
}

#[derive(Subcommand)]
enum SnapshotCommand {
    /// Make one now. Also works while the app runs
    Create,
    /// Show all, the newest first
    List,
    /// Replace all data with a snapshot. The app must be stopped
    Restore {
        name: String,
        /// The app, if none is attached to this program
        bundle: Option<PathBuf>,
        /// Do not ask before replacing the data
        #[arg(long)]
        yes: bool,
    },
}

/// What `check` says when workers lock down and are refused what they try.
const SANDBOX: &str =
    "sandbox: the app's code cannot open files, use the network or start programs";

/// Set when the server refuses to start until something changes, such as a
/// value or the database. Starting again would not help, so the exit code says
/// so, and the systemd unit does not restart on it.
static REFUSED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn refused(problem: String) -> String {
    REFUSED.store(true, std::sync::atomic::Ordering::Relaxed);
    problem
}

fn main() -> ExitCode {
    // Workers take nothing from the attached app, only what the server sends.
    let result = runtime::worker().unwrap_or_else(|| {
        let result = main_command();
        runtime::flush_metrics();
        runtime::finish_log();
        result
    });
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            match REFUSED.load(std::sync::atomic::Ordering::Relaxed) {
                true => ExitCode::from(systemd::REFUSED),
                false => ExitCode::FAILURE,
            }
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
        for name in ["serve", "check", "describe", "verify", "settings", "users"] {
            let hide = |command: clap::Command| command.mut_arg("bundle", |arg| arg.hide(true));
            command = command.mut_subcommand(name, hide);
        }
        command = command.mut_subcommand("snapshot", |snapshot| {
            snapshot.mut_subcommand("restore", |restore| {
                restore.mut_arg("bundle", |arg| arg.hide(true))
            })
        });
    }
    let args = Args::from_arg_matches(&command.get_matches()).map_err(|error| error.to_string())?;
    match args.command {
        Command::Describe { bundle } => run(describe(open(attached, bundle)?)),
        Command::Check { bundle } => run(check(open(attached, bundle)?)),
        Command::Verify { bundle } => verify(&open(attached, bundle)?),
        Command::Snapshot(SnapshotCommand::Create) => {
            let data = data_folder()?;
            let audit = data.audit()?;
            let id = audit.begin(&by_operator("snapshot.create", None, None), app_data::now())?;
            let made = data.create_snapshot();
            let _ = match &made {
                Ok(name) => audit.end_about(id, true, name),
                Err(_) => audit.end(id, false),
            };
            println!("made the snapshot {}", made?);
            Ok(())
        }
        Command::Snapshot(SnapshotCommand::List) => list_snapshots(&data_folder()?),
        Command::Snapshot(SnapshotCommand::Restore { name, bundle, yes }) => {
            let bundle = open(attached, bundle)?;
            run(restore(&bundle, &data_folder()?, &name, yes))
        }
        Command::Settings { bundle, change } => {
            run(settings(&open(attached, bundle)?, &data_folder()?, change))
        }
        Command::Theme(command) => theme(&data_folder()?, command),
        Command::Logs(asked) => logs::run(&data_folder()?, asked),
        Command::Stats(asked) => stats::run(&data_folder()?, asked),
        Command::Audit(asked) => audit::run(&data_folder()?, asked),
        Command::Admin { change } => admins::run(&data_folder()?, change),
        Command::Systemd {
            name,
            host,
            port,
            workers,
            calls_per_worker,
            worker_memory,
        } => {
            let Some(app) = &attached else {
                return Err("only the program of an app prints a unit for it".into());
            };
            let about = about(app)?;
            let name =
                match name {
                    None => systemd::name(&about.name),
                    Some(name) if systemd::is_name(&name) => name,
                    Some(_) => return Err(
                        "the name must be lowercase letters, digits, \"-\" or \"_\", at most 32"
                            .into(),
                    ),
                };
            let program = std::env::current_exe().and_then(|path| path.canonicalize());
            let program = program.map_err(|error| error.to_string())?;
            if systemd::is_hidden(&program) {
                eprintln!(
                    "Move this program first, such as to /opt/{name}/: services cannot run programs in home folders or /tmp with this unit"
                );
            }
            let service = systemd::Service {
                app: &about.name,
                version: &about.version,
                name: &name,
                program: &program,
                host,
                port,
                workers,
                calls_per_worker,
                worker_memory,
            };
            print!("{}", service.unit());
            Ok(())
        }
        Command::Users { bundle, change } => {
            let (bundle, data) = (open(attached, bundle)?, data_folder()?);
            let address = Environment::read()?.public;
            run(users::run(&bundle, &data, &address, change))
        }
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
    let about = about.and_then(|text| serde_json::from_slice(&text).ok());
    about.ok_or_else(|| "the attached app does not say what it is".into())
}

/// The attached app, or else the one in `file`.
fn open(attached: Option<Bundle>, file: Option<PathBuf>) -> Result<Bundle> {
    let file = match (attached, file) {
        (Some(app), None) => return Ok(app),
        (Some(_), Some(_)) => return Err("this program has its own app, and runs no other".into()),
        (None, Some(file)) => file,
        (None, None) => return Err("no app is attached to this runtime".into()),
    };
    let problem = |error: &dyn std::fmt::Display| format!("{}: {error}", file.display());
    let bytes = std::fs::read(&file).map_err(|error| problem(&error))?;
    Bundle::open(bytes).map_err(|error| problem(&error))
}

fn verify(app: &Bundle) -> Result<()> {
    for path in app.paths() {
        app.get(path).map_err(|error| error.to_string())?;
    }
    println!("all {} files are intact", app.paths().count());
    Ok(())
}

async fn describe(bundle: Bundle) -> Result<()> {
    let app = runtime::describe(&bundle).await?;
    let text = serde_json::to_string_pretty(&app).expect("is plain data");
    println!("{text}");
    Ok(())
}

/// What the operator sets in the environment.
struct Environment {
    public: Address,
    proxies: Proxies,
    data: Option<Folder>,
    mail: Option<Smtp>,
    keep: KeepTelemetry,
    /// How long audit entries are kept.
    audit_days: u32,
    admin: AdminPlace,
    /// Such as "staging".
    name: Option<String>,
    /// Whether the server reads the advisory file of the newest release.
    updates: bool,
}

impl Environment {
    fn read() -> Result<Self> {
        let value = |name| match std::env::var(name) {
            Err(std::env::VarError::NotUnicode(_)) => Err(format!("{name} is not valid text")),
            value => Ok(value.ok()),
        };
        let data = std::env::var_os(DATA_DIR).filter(|path| !path.is_empty());
        let data = data.map(Folder::new);
        let data = match value(SNAPSHOTS)?.as_deref() {
            None | Some("" | "on") => data,
            Some("off") => data.map(Folder::without_snapshots),
            Some(_) => return Err(format!("{SNAPSHOTS} can only be \"on\" or \"off\"")),
        };
        let format = value(LOG_FORMAT)?;
        let terminal = std::io::stderr().is_terminal();
        let style = LogStyle::from_env(format.as_deref(), value(LOG_LEVEL)?.as_deref(), terminal);
        runtime::set_log_style(style?);
        Ok(Self {
            public: Address::parse(value(PUBLIC_URL)?.as_deref())?,
            proxies: Proxies::parse(value(TRUSTED_PROXIES)?.as_deref())?,
            data,
            mail: Smtp::parse(value(SMTP_URL)?.as_deref(), value(MAIL_FROM)?.as_deref())?,
            audit_days: audit::days(value(audit::AUDIT_DAYS)?.as_deref())?,
            admin: AdminPlace::parse(
                value(ADMIN_ADDRESS)?.as_deref(),
                value(ADMIN_URL)?.as_deref(),
            )?,
            name: value(ENVIRONMENT_NAME)?.filter(|name| !name.is_empty()),
            updates: app_updates::is_on(value(app_updates::UPDATE_CHECK)?.as_deref())?,
            keep: KeepTelemetry::parse(
                value(TELEMETRY_DAYS)?.as_deref(),
                value(TELEMETRY_MB)?.as_deref(),
            )?,
        })
    }

    /// An app that others use must offer every provider that it names.
    fn need(&self) -> Need {
        match self.public {
            Address::Local => Need::Note,
            Address::Public(_) => Need::Fail,
        }
    }

    /// An app that others use must do what it says.
    fn mail(&self) -> Mail {
        Mail {
            post: self.mail.clone().map(Smtp::post),
            is_needed: self.public != Address::Local,
        }
    }
}

fn data_folder() -> Result<Folder> {
    let path = std::env::var_os(DATA_DIR).filter(|path| !path.is_empty());
    let path = path.ok_or_else(|| format!("set {DATA_DIR} to the folder with the app's data"))?;
    Ok(Folder::new(path))
}

fn list_snapshots(data: &Folder) -> Result<()> {
    let all = data.snapshots()?;
    if all.is_empty() {
        println!("there are no snapshots yet");
    }
    for one in all {
        let size = one.size as f64 / 1e6;
        println!("{:<32} {}  {size:>9.1} MB", one.name, one.time()?);
    }
    Ok(())
}

async fn settings(bundle: &Bundle, data: &Folder, change: Option<Change>) -> Result<()> {
    let declared = Declared::of(&runtime::describe(bundle).await?);
    let text = match change {
        None => declared.list(&data.settings()?),
        Some(Change::Set { name, value }) => {
            // Settings are not secret: whoever can read the data folder sees them.
            let shown = value.chars().take(200).collect();
            let entry = by_operator("settings.set", Some(name.clone()), Some(shown));
            let change = || declared.change(data, &name, Some(&value));
            data.audit()?.record(&entry, change)? + "\n"
        }
        Some(Change::Reset { name }) => {
            let entry = by_operator("settings.reset", Some(name.clone()), None);
            let change = || declared.change(data, &name, None);
            data.audit()?.record(&entry, change)? + "\n"
        }
    };
    print!("{text}");
    Ok(())
}

fn theme(data: &Folder, command: ThemeCommand) -> Result<()> {
    let (theme, action, said) = match command {
        ThemeCommand::Export => {
            println!("{}", Theme::load(data)?.json());
            return Ok(());
        }
        ThemeCommand::Import { file } => {
            let json =
                std::fs::read(&file).map_err(|error| format!("{}: {error}", file.display()))?;
            (
                Theme::parse(&json)?,
                "theme.import",
                "the theme was imported",
            )
        }
        ThemeCommand::Reset => (
            Theme::default(),
            "theme.reset",
            "the theme is the default again",
        ),
    };
    let entry = by_operator(action, None, None);
    data.audit()?.record(&entry, || theme.save(data))?;
    println!("{said}");
    Ok(())
}

/// For the audit trail.
fn by_operator(action: &'static str, subject: Option<String>, detail: Option<String>) -> NewEntry {
    NewEntry {
        actor: Actor::Operator(operator()),
        action,
        subject,
        detail,
        request: None,
    }
}

/// Such as "2 hours 10 minutes".
fn duration(seconds: i64) -> String {
    let minutes = seconds.max(0) / 60;
    let (days, hours, minutes) = (minutes / 60 / 24, minutes / 60 % 24, minutes % 60);
    let units = [(days, "day"), (hours, "hour"), (minutes, "minute")];
    let units = units.iter().filter(|(count, _)| *count > 0).take(2);
    let parts = units.map(|(count, unit)| match count {
        1 => format!("1 {unit}"),
        _ => format!("{count} {unit}s"),
    });
    match parts.collect::<Vec<_>>().join(" ") {
        text if text.is_empty() => "less than a minute".into(),
        text => text,
    }
}

async fn restore(bundle: &Bundle, data: &Folder, name: &str, yes: bool) -> Result<()> {
    let app = runtime::describe(bundle).await?.name;
    let restore = data.prepare_restore(name, &runtime::migrations(bundle)?)?;
    let snapshot = &restore.snapshot;
    println!(
        "This replaces all data with the snapshot {name} from {}.
Anything saved since then ({}) will be lost.
Roles, and accounts that were disabled or deleted, go back to that time too.
Everyone will be signed out, and links to sign in and API tokens will stop working.
The current data will be kept as another snapshot.",
        snapshot.time()?,
        duration((app_data::now() - snapshot.created) / 1000)
    );
    if !yes {
        print!("Type the name of the app, {app}, to continue: ");
        let mut answer = String::new();
        let asked = std::io::stdout().flush();
        let read = asked.and_then(|()| std::io::stdin().read_line(&mut answer));
        read.map_err(|error| error.to_string())?;
        if answer.trim() != app {
            return Err("\nnothing was changed".into());
        }
    }
    let entry = by_operator("snapshot.restore", Some(name.into()), None);
    match data.audit()?.record(&entry, || restore.run())? {
        Some(kept) => println!("restored. The data from before is the snapshot {kept}"),
        None => println!("restored"),
    }
    Ok(())
}

/// Reports everything that would stop the app from starting.
async fn check(bundle: Bundle) -> Result<()> {
    // The app is loaded in a worker too, which needs the sandbox.
    if let Err(problem) = runtime::test_sandbox().await {
        println!("  FAIL  the sandbox for the app's code: {problem}");
        return Err("\nthe app would not start".into());
    }
    let app = runtime::describe(&bundle).await?;
    let environment = Environment::read();
    let data = match &environment {
        Ok(environment) => environment.data.as_ref(),
        Err(_) => None,
    };
    let data = check_data(data, &bundle, &app);
    let mail = match &environment {
        Ok(environment) => check_mail(environment, &app).await,
        Err(_) => Ok(None),
    };
    let providers = match &environment {
        Ok(environment) => check_providers(&app, &environment.public),
        Err(_) => Ok(None),
    };
    let updates = match &environment {
        Ok(environment) => check_updates(environment.updates).await,
        Err(_) => None,
    };
    let has_passkeys = app.sign_in.as_ref().is_some_and(|rules| rules.passkeys);
    let passkeys_off = match &environment {
        Ok(environment) => has_passkeys && !runtime::passkeys_work(&environment.public),
        Err(_) => false,
    };
    let environment = environment.and_then(|_| app.check_environment(&HashMap::new()));
    let results = [
        Ok(Some(SANDBOX.to_string())),
        environment.map(|()| Some("environment values".to_string())),
        data,
        mail,
        providers,
    ];
    println!("{} {}", app.name, app.version);
    let mut is_ready = true;
    for result in results {
        match result {
            Ok(Some(text)) => println!("  ok    {}", text.replace('\n', "\n        ")),
            Ok(None) => {}
            Err(problem) => {
                is_ready = false;
                println!("  FAIL  {}", problem.replace('\n', "\n        "));
            }
        }
    }
    // Not reasons to stop the app, which would not fix them.
    if passkeys_off {
        println!("  note  {PASSKEYS_OFF}");
    }
    if let Some(text) = updates {
        println!("  {}", text.replace('\n', "\n        "));
    }
    match is_ready {
        true => Ok(()),
        false => Err("\nthe app would not start".into()),
    }
}

/// Nothing if this build is not from a release, or the operator turned it off.
async fn check_updates(is_on: bool) -> Option<String> {
    let updates = Updates::of_release(is_on, Outside::network())?;
    let read = tokio::time::timeout(std::time::Duration::from_secs(10), updates.read()).await;
    let read = read.unwrap_or_else(|_| Err("no answer in 10 seconds".into()));
    Some(match read {
        Ok(news) => match runtime::update_warning(&news) {
            Some(text) => format!("WARN  {text}"),
            None => match news.newer {
                Some(newer) => format!("note  runtime {VERSION}. Version {newer} is out"),
                None => format!("ok    runtime {VERSION}, the newest"),
            },
        },
        Err(problem) => format!(
            "note  security advisories cannot be read: {problem}. Set {} to off to not try",
            app_updates::UPDATE_CHECK
        ),
    })
}

async fn check_mail(environment: &Environment, app: &App) -> Result<Option<String>> {
    if app.roles.is_empty() {
        return Ok(None);
    }
    match &environment.mail {
        Some(smtp) => smtp.test().await.map(|()| Some("mail server".into())),
        None => environment.mail().check(app),
    }
}

/// Also names the addresses that each provider must know.
fn check_providers(app: &App, public: &Address) -> Result<Option<String>> {
    let names = app.sign_in.as_ref().map(|rules| rules.provider_names());
    let names = names.unwrap_or_default();
    if names.is_empty() {
        return Ok(None);
    }
    let origin = match public {
        Address::Local => "http://localhost:PORT".into(),
        Address::Public(url) => url.origin().ascii_serialization(),
    };
    let mut missing = Vec::new();
    let mut text = String::from("sign-in with other providers. They send people back to");
    for name in &names {
        for value in runtime::credentials(name) {
            if std::env::var(&value).unwrap_or_default().is_empty() {
                missing.push(value);
            }
        }
        text += &format!("\n  {origin}/auth/with/{name}/back");
    }
    match missing.is_empty() {
        true => Ok(Some(text)),
        false => Err(format!(
            "signing in with other providers needs these environment values: {}",
            missing.join(", ")
        )),
    }
}

/// Nothing to say if the app stores no data.
fn check_data(data: Option<&Folder>, bundle: &Bundle, app: &App) -> Result<Option<String>> {
    let migrations = runtime::migrations(bundle)?;
    let declared = Declared::of(app);
    let Some(data) = data else {
        if !declared.is_empty() || !app.roles.is_empty() {
            return Err(runtime::needs_data());
        }
        return runtime::needs_no_data(&migrations).map(|()| None);
    };
    let Status {
        pending,
        is_rollback_safe,
        has_snapshot,
        is_new,
        updates_server,
    } = data.status(&migrations)?;
    let ignored = declared.ignored(&data.settings()?);
    let mut notes: String = ignored.iter().map(|one| format!("\n{one}")).collect();
    if updates_server {
        notes += "\nThe server's own database will change too. Versions of the app that were built with an older loyal-server will NOT work afterwards";
    }
    if pending.is_empty() {
        let text = format!("data folder. New migrations: none{notes}");
        return Ok(Some(text));
    }
    let after = match (is_new, is_rollback_safe, has_snapshot) {
        (true, ..) => "",
        (_, true, _) => "\nThe version that runs now will still work afterwards",
        (_, false, true) => {
            "\nThe version that runs now will NOT work afterwards. Going back to it means restoring the snapshot that is made before the migrations"
        }
        (_, false, false) => {
            "\nThe version that runs now will NOT work afterwards, and SNAPSHOTS is off. Make sure that you have a copy of the data"
        }
    };
    let (count, names) = (pending.len(), pending.join("\n  "));
    let text = format!("data folder. New migrations: {count}\n  {names}{after}{notes}");
    Ok(Some(text))
}

async fn serve(bundle: Bundle, address: SocketAddr, options: Options) -> Result<()> {
    let environment = Environment::read().map_err(refused)?;
    let mail = environment.mail();
    let need = environment.need();
    let Environment {
        public,
        proxies,
        data,
        keep,
        audit_days,
        admin,
        name,
        updates,
        ..
    } = environment;
    let updates = Updates::of_release(updates, Outside::network());
    if let Some(updates) = &updates {
        updates.clone().watch();
    }
    let data = data.map(Arc::new);
    // Before anything in the database changes, since this fails often.
    let socket = runtime::reserve(address)?;
    // Admins are kept in the data folder.
    let admin_socket = match (admin.address, &data) {
        (Some(address), Some(_)) => Some(runtime::reserve(address)?),
        _ => None,
    };
    if let Some(data) = &data {
        data.claim()?;
        // The app works without it.
        if let Err(problem) = runtime::start_telemetry(data, keep) {
            eprintln!("requests are not recorded: {problem}");
        }
        // Users' changes need it, so it must work from the start.
        let audit = data.audit()?;
        std::thread::spawn(move || {
            loop {
                let oldest = app_data::now() - i64::from(audit_days) * 86_400_000;
                if let Err(problem) = audit.trim(oldest) {
                    eprintln!("old audit entries cannot be deleted: {problem}");
                }
                std::thread::sleep(std::time::Duration::from_secs(24 * 60 * 60));
            }
        });
    }
    let endpoints = Endpoints::start(
        &bundle,
        &options,
        Outside::network(),
        &HashMap::new(),
        data.as_deref(),
        mail,
        need,
    )
    .await
    .map_err(refused)?;
    let title = format!("{} {}", endpoints.app().name, endpoints.app().version);
    let about = AdminAbout {
        app: endpoints.app().name.clone(),
        version: endpoints.app().version.clone(),
        environment: name,
    };
    let (at, hint) = match &public {
        Address::Local => (
            String::new(),
            format!(
                "\nOnly this computer can use the app. For others, set {PUBLIC_URL}, such as https://my-app.example"
            ),
        ),
        Address::Public(url) => (format!("  {url} at"), String::new()),
    };
    let has_passkeys = endpoints
        .app()
        .sign_in
        .as_ref()
        .is_some_and(|rules| rules.passkeys);
    let hint = match has_passkeys && !runtime::passkeys_work(&public) {
        true => format!("{hint}\n{PASSKEYS_OFF}"),
        false => hint,
    };
    let declared = Declared::of(endpoints.app());
    let roles = endpoints.app().roles.clone();
    let endpoints = Arc::new(endpoints);
    let server = Server::new(
        endpoints.clone(),
        bundle.into(),
        public.clone().into(),
        proxies,
    );
    let listener = runtime::listen(socket)?;
    if let Some(data) = &data {
        runtime::snapshot_daily(data.clone());
        let names = endpoints.app().endpoints.iter();
        let names = names.map(|endpoint| endpoint.name.clone()).collect();
        runtime::watch_alerts(data.clone(), Some(names));
        if !endpoints.app().metrics.is_empty() {
            runtime::start_metrics(data.clone());
        }
    }
    let address = listener.local_addr().map_err(|error| error.to_string())?;
    let space = if at.is_empty() { "  " } else { " " };
    let mut text = format!("{title}{at}{space}http://{address}{hint}\n");
    if let (Some(socket), Some(data)) = (admin_socket, &data) {
        let passkeys = Passkeys::new(data.admins()?.into(), data.audit()?.into());
        let first = passkeys.first_code()?;
        let mut dashboard =
            Dashboard::new(about, admin.url.clone(), Box::new(passkeys)).with_data(data.clone());
        if let Some(updates) = updates {
            dashboard = dashboard.with_updates(updates);
        }
        dashboard.set_running(RunningApp {
            declared,
            roles,
            address: public,
            port: address.port(),
            endpoints,
        });
        let listener = runtime::listen(socket)?;
        let address = listener.local_addr().map_err(|error| error.to_string())?;
        text += &admin_lines(address, admin.url.as_ref(), first.as_deref());
        tokio::spawn(runtime::serve_admin(listener, dashboard.into()));
    }
    // A script may read only the first line and go. `println!` would then end this
    // program.
    let _ = std::io::stdout().write_all(text.as_bytes());
    runtime::serve(listener, server).await;
    Ok(())
}

/// Where the dashboard is, and how to make the first admin.
fn admin_lines(address: SocketAddr, url: Option<&url::Url>, first: Option<&str>) -> String {
    let port = address.port();
    let mut text = match address.ip().is_loopback() {
        true => format!(
            "Admin  http://localhost:{port} (this machine only. From another: ssh -L {port}:localhost:{port} THIS-SERVER)\n"
        ),
        false => format!("Admin  http://{address}\n"),
    };
    if let Some(url) = url {
        text += &format!("Admin  {url}\n");
    }
    if let Some(code) = first {
        text +=
            &format!("First admin  open the dashboard and enter the code {code} (valid 1 hour)\n");
    }
    text
}
