mod dev;
mod download;
mod env;
mod project;
mod runtime;
mod screenshot;
mod typescript;
mod updates;
mod watch;

use std::fs::Permissions;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

use app_build::{Files, Mode, Need, Problems};
use app_bundle::{ABOUT, About, Bundle, CLIENT, CLIENT_BROTLI, CLIENT_GZIP};
use app_executable::Target;
use clap::{Parser, Subcommand};

use crate::runtime::App;

/// Builds an app server from a folder of JavaScript or TypeScript.
#[derive(Parser)]
#[command(name = "loyal-server", version)]
struct Args {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Create a project in a new folder
    New {
        /// The folder, which also names the app
        project: PathBuf,
    },
    /// Run a project on this computer, and update it on every save
    Dev {
        /// The project's folder
        #[arg(default_value = ".")]
        project: PathBuf,
        #[arg(long, default_value_t = 3000)]
        port: u16,
        /// For the admin dashboard
        #[arg(long, default_value_t = 3001)]
        admin_port: u16,
        /// Start with a new database. Deletes what is in the current one
        #[arg(long)]
        reset: bool,
    },
    /// Take pictures of the app's landing page, light and dark, for the dashboard.
    /// Needs Chrome or Chromium, which CHROME can name
    Screenshot {
        /// The project's folder
        #[arg(default_value = ".")]
        project: PathBuf,
        /// Of a running site to take them of, such as staging [default: run the
        /// project with its seed]
        #[arg(long)]
        url: Option<String>,
    },
    /// Add a file with SQL that changes the app's database
    Migration {
        /// What it does, such as add_orders
        title: String,
        /// The project's folder
        #[arg(default_value = ".")]
        project: PathBuf,
    },
    /// Show the settings and features of the app that `dev` runs, or change them
    Settings {
        /// The project's folder
        #[arg(long, default_value = ".", global = true)]
        project: PathBuf,
        #[command(subcommand)]
        change: Option<Change>,
    },
    /// Look for mistakes: types, config, endpoints and packages
    Check {
        /// The project's folder
        #[arg(default_value = ".")]
        project: PathBuf,
        /// Print the app's config and endpoints as JSON
        #[arg(long)]
        json: bool,
    },
    /// Run the tests of a project, in files named like tests/orders.test.ts
    Test {
        /// The project's folder
        #[arg(default_value = ".")]
        project: PathBuf,
    },
    /// Check a project and build it into one executable, in dist/
    Build {
        /// The project's folder
        #[arg(default_value = ".")]
        project: PathBuf,
        /// The system it is for: linux-x64, linux-arm64 or macos-arm64. Can be
        /// given several times [default: this one]
        #[arg(long)]
        target: Vec<Target>,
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

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[tokio::main]
async fn main() -> ExitCode {
    match run(Args::parse().command).await {
        Ok(code) => code,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

async fn run(command: Command) -> Result<ExitCode> {
    match command {
        Command::New { project } => {
            // So that `new .` is named after the folder it is in.
            let folder = std::path::absolute(&project)?;
            project::create(&folder)?;
            println!("Created {}. Next:\n", project.display());
            println!("  cd {}\n  loyal-server dev", project.display());
        }
        Command::Dev {
            project,
            port,
            admin_port,
            reset,
        } => dev::run(&project, port, admin_port, reset).await?,
        Command::Screenshot { project, url } => screenshot::run(&project, url).await?,
        Command::Migration { title, project } => {
            println!("{}", project::add_migration(&project, &title)?.display());
        }
        Command::Settings { project, change } => {
            let files = app_build::server(&project, Mode::Development).await?;
            let change = match &change {
                None => vec![],
                Some(Change::Set { name, value }) => vec!["set", name, value],
                Some(Change::Reset { name }) => vec!["reset", name],
            };
            return runtime::settings(&files, &project.join(dev::DATA), &change);
        }
        Command::Check { project, json } => {
            let Checked { app, declared, .. } = check(&project).await?;
            match json {
                true => print!("{declared}"),
                false if app.warnings.is_empty() => println!("{app}\n\nno problems"),
                false => println!(
                    "{app}\n\nno problems, but look at this:\n  {}",
                    app.warnings.join("\n  ")
                ),
            }
            updates::warn();
        }
        Command::Test { project } => return test(&project).await,
        Command::Build { project, target } => {
            build(&project, target).await?;
            updates::warn();
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// Where the app's own code makes HTML from text, which lets text from users
/// become elements of the page. Comments may name it.
fn text_as_html(project: &Path) -> Vec<String> {
    let mut found = Vec::new();
    for file in typescript::code_files(project) {
        let Ok(code) = std::fs::read_to_string(&file) else {
            continue;
        };
        let place = file.strip_prefix(project).unwrap_or(&file).display();
        for (at, line) in code.lines().enumerate() {
            let line = line.trim_start();
            let is_comment = line.starts_with("//") || line.starts_with('*');
            if !is_comment && line.contains("dangerouslySetInnerHTML") {
                found.push(format!(
                    "{place}:{}: dangerouslySetInnerHTML makes HTML from text, so text that others wrote can change the page",
                    at + 1
                ));
            }
        }
    }
    found
}

struct Checked {
    files: Files,
    app: App,
    /// Everything the app declares, as JSON.
    declared: String,
}

/// Builds everything, and reports all that is wrong at once.
async fn check(project: &Path) -> Result<Checked> {
    project::prepare(project)?;
    let migrations = project::check_migrations(project).map_err(|error| error.to_string());
    let checked = check_code(project).await;
    match (migrations, checked) {
        (Ok(data), Ok(mut checked)) => {
            let problems = checked.app.endpoints.iter().flat_map(|endpoint| {
                let missing = endpoint.db.as_ref().map(|rights| data.missing(rights));
                let file = &endpoint.file;
                (missing.unwrap_or_default().into_iter()).map(move |text| format!("{file}: {text}"))
            });
            let problems: Vec<_> = problems.collect();
            if !problems.is_empty() {
                return Err(problems.join("\n").into());
            }
            checked.app.warnings.extend(data.warnings);
            Ok(checked)
        }
        (Err(problem), Ok(_)) => Err(problem.into()),
        (Ok(_), Err(error)) => Err(error),
        (Err(problem), Err(error)) => Err(format!("{error}\n\n{problem}").into()),
    }
}

async fn check_code(project: &Path) -> Result<Checked> {
    let project = &project.canonicalize()?;
    let build = async {
        let mut files = app_build::server(project, Mode::Production).await?;
        // Whether the front end has a build of its own is up to the app's config.
        let (mut app, declared) = runtime::describe(&files)?;
        files.extend(match &app.client {
            Some(client) => app_build::own_client(project, &client.command, &client.output)?,
            None => app_build::client(project, Mode::Production).await?,
        });
        app.warnings.extend(refused_by_browsers(&app, &files));
        app.warnings.extend(text_as_html(project));
        if let Some(leak) = env::find_leak(&app, &env::read(project)?, &files) {
            return Err(leak.into());
        }
        Result::Ok(Checked {
            files,
            app,
            declared,
        })
    };
    let built = build.await;
    let has_own_client = built.as_ref().is_ok_and(|built| built.app.client.is_some());
    let types = typescript::problems(project, has_own_client).await;
    let types = types.map_err(|error| error.to_string())?.join("\n");
    match built {
        Ok(mut built) if types.is_empty() => {
            built.app.warnings.extend(deprecated(project).await);
            Ok(built)
        }
        Ok(_) => Err(types.into()),
        // TypeScript has its own words for what the bundler found.
        Err(error) if types.is_empty() || error.is::<Problems>() => Err(error),
        Err(error) => Err(format!("{error}\n\n{types}").into()),
    }
}

/// Where the app uses what loyal-server has deprecated. Not a reason to stop.
async fn deprecated(project: &Path) -> Vec<String> {
    let ours = project.join(project::FOLDER);
    let uses = typescript::deprecated_uses(project, &ours);
    match tokio::time::timeout(std::time::Duration::from_secs(60), uses).await {
        Ok(Ok(uses)) => uses
            .into_iter()
            .map(|place| format!("{place} It still works, until a major version removes it. Your editor shows what replaces it"))
            .collect(),
        Ok(Err(error)) => vec![format!("uses of deprecated parts of loyal-server are not checked: {error}")],
        Err(_) => vec!["uses of deprecated parts of loyal-server are not checked: TypeScript took more than a minute".into()],
    }
}

/// What in the app's pages will not work, because of the rules that the server
/// gives to browsers.
fn refused_by_browsers(app: &App, files: &Files) -> Vec<String> {
    let mut warnings = Vec::new();
    let pages = files.iter().filter_map(|(path, bytes)| {
        let page = path.strip_prefix("client/")?;
        let html = page
            .ends_with(".html")
            .then(|| std::str::from_utf8(bytes).ok())?;
        Some((page, app_build::needs(html?).ok()?))
    });
    for (page, needs) in pages {
        for need in needs {
            let warning = match need {
                Need::Inline(what) => format!(
                    "{page}: browsers will not run {what}. Move the code to a file of the front end"
                ),
                Need::Site(list, site) if !app.browser[list].contains(&site) => format!(
                    "{page}: browsers will not load anything from {site}. To allow it, add it to browser.{list} in app.config.ts"
                ),
                Need::Site(..) => continue,
            };
            if !warnings.contains(&warning) {
                warnings.push(warning);
            }
        }
    }
    warnings
}

async fn test(project: &Path) -> Result<ExitCode> {
    project::prepare(project)?;
    let app = app_build::server(project, Mode::Development).await?;
    let tests = app_build::tests(project).await?;
    let tests = tests.ok_or("there are no tests. Add one, such as tests/orders.test.ts")?;
    let seed = app_build::seed(project).await?;
    runtime::test(&app, &tests, seed.as_ref(), &env::read(project)?)
}

async fn build(project: &Path, mut targets: Vec<Target>) -> Result<()> {
    let start = Instant::now();
    if targets.is_empty() {
        targets.push(Target::own().ok_or("apps cannot run on this system, so name a --target")?);
    }
    let Checked { mut files, app, .. } = check(project).await?;
    let about = About {
        name: app.name.clone(),
        version: app.version.clone(),
    };
    files.insert(ABOUT.into(), serde_json::to_vec(&about)?);
    app_build::compress(&mut files);
    let bundle = app_bundle::pack(&files)?;
    let id = Bundle::open(bundle.clone())?.id()[..12].to_string();

    for (path, bytes) in &files {
        if path.starts_with(CLIENT_BROTLI) || path.starts_with(CLIENT_GZIP) {
            continue;
        }
        let packed = path.strip_prefix(CLIENT);
        let packed = packed.and_then(|name| files.get(&format!("{CLIENT_BROTLI}{name}")));
        let packed = packed.map(|bytes| format!("  {:>10} compressed", size(bytes.len())));
        let (length, packed) = (size(bytes.len()), packed.unwrap_or_default());
        println!("  {path:<44} {length:>10}{packed}");
    }
    println!();
    println!("{app}\n");
    for warning in &app.warnings {
        println!("warning: {warning}\n");
    }
    for target in targets {
        let program = runtime::attach(bundle.clone(), target)?;
        let name = format!("{}-{}-{target}", app.name, app.version);
        let output = project.join("dist").join(name);
        write(&output, &program).map_err(|error| format!("{}: {error}", output.display()))?;
        println!("{}  {}", output.display(), size(program.len()));
    }
    println!("content {id}, built in {} ms", start.elapsed().as_millis());
    Ok(())
}

/// Replaces the file in one step, so it is never half written. macOS also needs
/// a new file each time: it kills programs whose file was changed in place.
fn write(output: &Path, program: &[u8]) -> std::io::Result<()> {
    let folder = output.parent().expect("is in dist/");
    std::fs::create_dir_all(folder)?;
    let mut file = tempfile::Builder::new()
        .prefix(".unfinished-")
        .permissions(Permissions::from_mode(0o755))
        .tempfile_in(folder)?;
    file.write_all(program)?;
    file.persist(output)?;
    Ok(())
}

fn size(bytes: usize) -> String {
    match bytes {
        0..1_000 => format!("{bytes} B"),
        1_000..1_000_000 => format!("{:.1} kB", bytes as f64 / 1e3),
        _ => format!("{:.1} MB", bytes as f64 / 1e6),
    }
}
