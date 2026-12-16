mod runtime;

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

use app_build::Mode;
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
    /// Bundle a project into dist/app.bundle
    Build {
        /// The project's folder
        #[arg(default_value = ".")]
        project: PathBuf,
    },
}

#[tokio::main]
async fn main() -> ExitCode {
    let Command::Build { project } = Args::parse().command;
    match build(&project).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

async fn build(project: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let start = Instant::now();
    let mut files = app_build::server(project, Mode::Production).await?;
    // Whether the front end has a build of its own is up to the app's config.
    let app = runtime::describe(&files)?;
    files.extend(match &app.client {
        Some(client) => app_build::own_client(project, &client.command, &client.output)?,
        None => app_build::client(project, Mode::Production).await?,
    });
    let bundle = app_bundle::pack(&files)?;
    let folder = project.join("dist");
    let output = folder.join("app.bundle");
    write(&folder, &output, &bundle).map_err(|error| format!("{}: {error}", output.display()))?;

    for (path, bytes) in &files {
        println!("  {path:<44} {:>10}", size(bytes.len()));
    }
    let id = app_bundle::Bundle::open(&bundle)?.id()[..12].to_string();
    println!();
    println!("{} {}", app.name, app.version);
    for endpoint in &app.endpoints {
        println!("  {:<6} {}", endpoint.method, endpoint.path);
    }
    println!();
    println!("{}  {}", output.display(), size(bundle.len()));
    println!("content {id}, built in {} ms", start.elapsed().as_millis());
    Ok(())
}

/// A build that is cut off leaves the previous bundle in place.
fn write(folder: &Path, output: &Path, bytes: &[u8]) -> std::io::Result<()> {
    std::fs::create_dir_all(folder)?;
    let unfinished = folder.join(format!(".app.bundle.{}", std::process::id()));
    std::fs::write(&unfinished, bytes)
        .and_then(|()| std::fs::rename(&unfinished, output))
        .inspect_err(|_| {
            let _ = std::fs::remove_file(&unfinished);
        })
}

fn size(bytes: usize) -> String {
    match bytes {
        0..1_000 => format!("{bytes} B"),
        1_000..1_000_000 => format!("{:.1} kB", bytes as f64 / 1e3),
        _ => format!("{:.1} MB", bytes as f64 / 1e6),
    }
}
