//! Runs app code, by starting a runtime. The CLI itself has no V8.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

use app_build::Files;
use app_executable::Target;
use serde::Deserialize;

use crate::env::Values;

/// A folder with runtimes, if they are not next to this program.
const RUNTIMES: &str = "LOYAL_SERVER_RUNTIMES";

/// What the runtime says about an app. It has checked all of this.
#[derive(Deserialize)]
pub struct App {
    pub name: String,
    pub version: String,
    pub client: Option<Client>,
    pub roles: Vec<String>,
    pub endpoints: Vec<Endpoint>,
    pub warnings: Vec<String>,
    pub env: BTreeMap<String, Variable>,
    /// Lists of other sites that pages can use.
    pub browser: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    pub scopes: BTreeMap<String, Scope>,
}

#[derive(Deserialize)]
pub struct Scope {
    pub access: String,
}

#[derive(Deserialize)]
pub struct Exposed {}

#[derive(Deserialize)]
pub struct Variable {
    pub secret: bool,
}

#[derive(Deserialize)]
pub struct Endpoint {
    pub file: String,
    pub method: String,
    pub path: String,
    pub access: serde_json::Value,
    pub scope: Option<String>,
    pub db: Option<app_data::Rights>,
    pub name: String,
    /// Whether agents can call it.
    pub mcp: Option<Exposed>,
}

#[derive(Deserialize)]
pub struct Client {
    pub command: String,
    pub output: String,
}

impl App {
    /// What agents can see, as `dev` lists it. Empty if they see nothing.
    pub fn agent_tools(&self, port: u16) -> String {
        let tools: Vec<&Endpoint> = (self.endpoints.iter())
            .filter(|endpoint| endpoint.mcp.is_some())
            .collect();
        if tools.is_empty() || self.roles.is_empty() {
            return String::new();
        }
        let width = |text: fn(&Endpoint) -> usize| tools.iter().map(|one| text(one)).max();
        let names = width(|endpoint| endpoint.name.len()).unwrap_or_default();
        let scopes = width(|endpoint| endpoint.scope.as_ref().map_or(0, String::len));
        let scopes = scopes.unwrap_or_default();
        let mut list = format!("\n\nAgent tools  http://localhost:{port}/mcp");
        for endpoint in tools {
            let scope = endpoint.scope.as_deref().unwrap_or_default();
            let access = self
                .scopes
                .get(scope)
                .map_or("", |scope| scope.access.as_str());
            list += &format!("\n  {:<names$}  {scope:<scopes$}  {access}", endpoint.name);
        }
        list
    }
}

impl std::fmt::Display for App {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} {}", self.name, self.version)?;
        let widest = self.endpoints.iter().map(|one| one.path.len()).max();
        let widest = widest.unwrap_or_default();
        for endpoint in &self.endpoints {
            write!(f, "\n  {:<6} ", endpoint.method)?;
            if self.roles.is_empty() {
                write!(f, "{}", endpoint.path)?;
                continue;
            }
            let access = match &endpoint.access {
                serde_json::Value::Array(roles) => {
                    let roles = roles.iter().filter_map(|role| role.as_str());
                    roles.collect::<Vec<_>>().join(", ")
                }
                other => other.as_str().unwrap_or_default().into(),
            };
            write!(f, "{:<widest$}  {access}", endpoint.path)?;
            if let Some(scope) = &endpoint.scope {
                write!(f, "  ({scope})")?;
            }
        }
        Ok(())
    }
}

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

/// The runtime that apps ship in.
pub const PRODUCTION: &str = "loyal-server-runtime";
/// The one for this computer only.
pub const DEVELOPMENT: &str = "loyal-server-dev-runtime";

/// The runtime for our own system has no suffix, as `cargo build` makes it.
pub fn path(name: &str, target: Option<Target>) -> Result<PathBuf> {
    let folder = match std::env::var_os(RUNTIMES) {
        Some(folder) => folder.into(),
        None => {
            let own = std::env::current_exe()?;
            own.parent().ok_or("this program has no folder")?.to_owned()
        }
    };
    let mut file = name.to_string();
    if let Some(target) = target.filter(|target| Some(*target) != Target::own()) {
        file += &format!("-{target}");
    }
    let path = folder.join(file);
    if path.is_file() {
        return Ok(path);
    }
    // Other systems' runtimes come from this program's release, when first needed.
    if let Some(target) = target
        && let Some(found) =
            crate::download::runtime(name, target).map_err(|error| error.to_string())?
    {
        return Ok(found);
    }
    let system = target.map_or("this system".into(), |target| target.to_string());
    let more = match crate::download::is_release() {
        true => "",
        false => {
            ". This build is not from a release, so it cannot download runtimes. Build them, or set LOYAL_SERVER_RUNTIMES to a folder with them"
        }
    };
    Err(format!(
        "the runtime for {system} is missing: {}{more}",
        path.display()
    )
    .into())
}

/// A program that consists of the app and the runtime for `target`.
pub fn attach(bundle: Vec<u8>, target: Target) -> Result<Vec<u8>> {
    let path = path(PRODUCTION, Some(target))?;
    let problem = |error: String| format!("cannot use {}: {error}", path.display());
    let runtime = std::fs::read(&path).map_err(|error| problem(error.to_string()))?;
    let mut program = Vec::new();
    app_executable::attach(runtime, bundle, target, &mut program).map_err(problem)?;
    Ok(program)
}

/// Has the runtime show or change settings in `data`.
pub fn settings(files: &Files, data: &Path, change: &[&str]) -> Result<ExitCode> {
    let mut bundle = tempfile::NamedTempFile::new()?;
    bundle.write_all(&app_bundle::pack(files)?)?;
    let status = Command::new(path(PRODUCTION, None)?)
        .args(["settings", "--bundle"])
        .arg(bundle.path())
        .args(change)
        .env("DATA_DIR", data)
        .status()?;
    Ok(match status.success() {
        true => ExitCode::SUCCESS,
        false => ExitCode::FAILURE,
    })
}

/// Loads the app, which checks its config and endpoints. Also returns everything
/// it declares, as JSON.
pub fn describe(files: &Files) -> Result<(App, String)> {
    let mut bundle = tempfile::NamedTempFile::new()?;
    bundle.write_all(&app_bundle::pack(files)?)?;
    let runtime = path(PRODUCTION, None)?;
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
    let json = String::from_utf8(output.stdout)?;
    Ok((serde_json::from_str(&json)?, json))
}

/// Runs the tests, which print their own results.
pub fn test(app: &Files, tests: &Files, seed: Option<&Files>, env: &Values) -> Result<ExitCode> {
    let folder = tempfile::tempdir()?;
    let save = |name: &str, files: &Files| -> Result<PathBuf> {
        let path = folder.path().join(name);
        std::fs::write(&path, app_bundle::pack(files)?)?;
        Ok(path)
    };
    let seed = seed.map(|seed| save("seed", seed)).transpose()?;
    let mut tests = Command::new(path(DEVELOPMENT, None)?)
        .arg("test")
        .arg(save("app", app)?)
        .arg(save("tests", tests)?)
        .args(seed)
        .stdin(Stdio::piped())
        .spawn()?;
    let mut input = tests.stdin.take().expect("is a pipe");
    // If it has ended already, it has said why.
    let _ = input.write_all(serde_json::to_string(env)?.as_bytes());
    drop(input);
    let status = tests.wait()?;
    Ok(match status.success() {
        true => ExitCode::SUCCESS,
        false => ExitCode::FAILURE,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dev_lists_what_agents_see() {
        let endpoint = |name: &str, scope: &str, mcp: bool| {
            serde_json::json!({
                "file": "a.js", "name": name, "method": "POST", "path": format!("/{name}"),
                "access": "user", "scope": scope, "db": null,
                "mcp": if mcp { serde_json::json!({ "readOnly": false }) } else { serde_json::Value::Null },
            })
        };
        let app = |endpoints: Vec<serde_json::Value>| -> App {
            serde_json::from_value(serde_json::json!({
                "name": "shop", "version": "1", "client": null, "roles": ["customer"],
                "endpoints": endpoints, "warnings": [], "env": {}, "browser": {},
                "scopes": { "orders:read": { "access": "read" }, "orders:write": { "access": "write" } },
            }))
            .unwrap()
        };
        let listed = app(vec![
            endpoint("orders.list", "orders:read", true),
            endpoint("orders.create", "orders:write", true),
            endpoint("secret", "orders:read", false),
        ]);
        assert_eq!(
            listed.agent_tools(3000),
            "\n\nAgent tools  http://localhost:3000/mcp
  orders.list    orders:read   read
  orders.create  orders:write  write"
        );
        assert_eq!(
            app(vec![endpoint("secret", "orders:read", false)]).agent_tools(3000),
            ""
        );
    }
}
