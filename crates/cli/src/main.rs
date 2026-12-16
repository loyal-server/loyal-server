mod dev;
mod runtime;
mod watch;

use std::fs::Permissions;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

use app_build::Mode;
use app_bundle::{ABOUT, About, Bundle};
use app_executable::Target;
use clap::{Parser, Subcommand};

/// Builds an app server from a folder of JavaScript or TypeScript.
#[derive(Parser)]
#[command(name = "script-server", version)]
struct Args {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run a project on this computer, and update it on every save
    Dev {
        /// The project's folder
        #[arg(default_value = ".")]
        project: PathBuf,
        #[arg(long, default_value_t = 3000)]
        port: u16,
    },
    /// Build a project into one executable, in dist/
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

#[tokio::main]
async fn main() -> ExitCode {
    let result = match Args::parse().command {
        Command::Build { project, target } => build(&project, target).await,
        Command::Dev { project, port } => dev::run(&project, port).await,
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

async fn build(project: &Path, mut targets: Vec<Target>) -> Result<(), Box<dyn std::error::Error>> {
    let start = Instant::now();
    if targets.is_empty() {
        targets.push(Target::own().ok_or("apps cannot run on this system, so name a --target")?);
    }
    let mut files = app_build::server(project, Mode::Production).await?;
    // Whether the front end has a build of its own is up to the app's config.
    let app = runtime::describe(&files)?;
    files.extend(match &app.client {
        Some(client) => app_build::own_client(project, &client.command, &client.output)?,
        None => app_build::client(project, Mode::Production).await?,
    });
    let about = About {
        name: app.name.clone(),
        version: app.version.clone(),
    };
    files.insert(ABOUT.into(), serde_json::to_vec(&about)?);
    let bundle = app_bundle::pack(&files)?;
    let id = Bundle::open(bundle.clone())?.id()[..12].to_string();

    for (path, bytes) in &files {
        println!("  {path:<44} {:>10}", size(bytes.len()));
    }
    println!();
    println!("{app}\n");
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
