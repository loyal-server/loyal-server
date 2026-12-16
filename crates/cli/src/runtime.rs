//! Runs app code, by starting a runtime. The CLI itself has no V8.

use std::io::Write;
use std::path::PathBuf;
use std::process::Command;

use app_build::Files;
use serde::Deserialize;

/// For trying a runtime other than the one next to this program.
const RUNTIME: &str = "SCRIPT_SERVER_RUNTIME";

/// What the runtime says about an app. It has checked all of this.
#[derive(Deserialize)]
pub struct App {
    pub name: String,
    pub version: String,
    pub client: Option<Client>,
    pub endpoints: Vec<Endpoint>,
}

#[derive(Deserialize)]
pub struct Endpoint {
    pub method: String,
    pub path: String,
}

#[derive(Deserialize)]
pub struct Client {
    pub command: String,
    pub output: String,
}

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn find() -> Result<PathBuf> {
    if let Some(path) = std::env::var_os(RUNTIME) {
        return Ok(path.into());
    }
    let path = std::env::current_exe()?.with_file_name("script-server-runtime");
    if path.is_file() {
        return Ok(path);
    }
    Err(format!("the runtime is missing: {}", path.display()).into())
}

/// Loads the app, which checks its config and endpoints.
pub fn describe(files: &Files) -> Result<App> {
    let mut bundle = tempfile::NamedTempFile::new()?;
    bundle.write_all(&app_bundle::pack(files)?)?;
    let runtime = find()?;
    let output = Command::new(&runtime)
        .arg("describe")
        .arg(bundle.path())
        .output()
        .map_err(|error| format!("cannot start {}: {error}", runtime.display()))?;
    if !output.status.success() {
        let error = String::from_utf8_lossy(&output.stderr);
        return Err(match error.trim() {
            "" => format!("the runtime ended with {}", output.status).into(),
            error => error.into(),
        });
    }
    Ok(serde_json::from_slice(&output.stdout)?)
}
