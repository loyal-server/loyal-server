//! Turns a project folder into the files of an app bundle.
//!
//! Nothing here runs app code. The result depends only on the project's files,
//! so the same project gives the same bytes on any computer. The exception is a
//! front end with a build command of its own.

mod assets;
mod bundler;
mod client;
mod compress;
mod folder;
mod html;
mod own_client;
mod preact;
mod server;
mod styles;

pub use compress::compress;
pub use html::{Need, needs};
pub use preact::{preact_paths, preact_types};

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};

use app_bundle::{AUTH_STYLE, MIGRATIONS, MOST_SCREENSHOT, PNG, SCREENSHOTS};

/// What app code imports for `defineApp` and `defineEndpoint`.
const LIBRARY: &str = "loyal-server";
/// What front ends import to call endpoints.
const CLIENT_LIBRARY: &str = "loyal-server/client";
/// Its code, for front ends with a build of their own. It needs no others.
pub const CLIENT_LIBRARY_CODE: &str = include_str!("client_library.js");
const CONFIG: &str = "app.config.ts";
const ENDPOINTS: &str = "endpoints";
const SEED: &str = "seed.ts";
/// Changes how the server's own pages look.
const STYLE: &str = "auth.css";
/// Each of those pages contains it.
const MOST_STYLE: usize = 100 * 1024;

/// Every problem found, each as text ready to show to the developer.
#[derive(Debug, Clone, PartialEq)]
pub struct Problems(pub Vec<String>);

impl Problems {
    fn one(problem: impl fmt::Display) -> Self {
        Self(vec![problem.to_string()])
    }
}

impl fmt::Display for Problems {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0.join("\n\n"))
    }
}

impl std::error::Error for Problems {}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Mode {
    Development,
    /// Client files are made as small as possible.
    Production,
}

pub type Files = BTreeMap<String, Vec<u8>>;

fn absolute(project: &Path) -> Result<PathBuf, Problems> {
    let project = project
        .canonicalize()
        .map_err(|error| Problems::one(format!("{}: {error}", project.display())))?;
    if project.to_str().is_none() {
        return Err(Problems::one("the project's path must be valid Unicode"));
    }
    Ok(project)
}

/// The config, endpoints and migrations, and the look of the server's own pages.
pub async fn server(project: &Path, mode: Mode) -> Result<Files, Problems> {
    let mut files = migrations(project)?;
    files.extend(server::build(&absolute(project)?, mode).await?);
    let style = project.join(STYLE);
    if style.is_file() {
        let css = std::fs::read(&style);
        let css = css.map_err(|error| Problems::one(format!("{STYLE}: {error}")))?;
        if css.len() > MOST_STYLE || std::str::from_utf8(&css).is_err() {
            return Err(Problems::one(format!(
                "{STYLE}: must be text of at most 100 kB. Larger things, such as fonts, belong in client/public"
            )));
        }
        files.insert(AUTH_STYLE.into(), css);
    }
    for name in ["light.png", "dark.png"] {
        let name = format!("{SCREENSHOTS}{name}");
        let path = project.join(&name);
        if !path.is_file() {
            continue;
        }
        let picture = std::fs::read(&path);
        let picture = picture.map_err(|error| Problems::one(format!("{name}: {error}")))?;
        if picture.len() > MOST_SCREENSHOT || !picture.starts_with(PNG) {
            return Err(Problems::one(format!(
                "{name}: must be a PNG of at most 1 MB, as `loyal-server screenshot` writes it"
            )));
        }
        files.insert(name, picture);
    }
    Ok(files)
}

/// The SQL files in `migrations/`. What is in them is not checked.
pub fn migrations(project: &Path) -> Result<Files, Problems> {
    let folder = project.join(MIGRATIONS);
    let mut files = Files::new();
    if !folder.is_dir() {
        return Ok(files);
    }
    let problem = |error| Problems::one(format!("{}: {error}", folder.display()));
    for entry in std::fs::read_dir(&folder).map_err(problem)? {
        let path = entry.map_err(problem)?.path();
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let is_sql = name.to_ascii_lowercase().ends_with(".sql") && !name.starts_with('.');
        if is_sql && path.is_file() {
            let sql = std::fs::read(&path).map_err(problem)?;
            files.insert(format!("{MIGRATIONS}{name}"), sql);
        }
    }
    Ok(files)
}

/// The files with endpoints, such as `endpoints/orders/create.ts`.
pub fn endpoint_files(project: &Path) -> Result<Vec<String>, Problems> {
    let project = &absolute(project)?;
    let files = server::endpoint_files(project)?;
    let name = |file: &PathBuf| short(project, file.to_str().expect("was checked")).to_string();
    Ok(files.iter().map(name).collect())
}

/// All tests of a project, shaped like an app whose endpoints are the tests.
/// `None` if it has none.
pub async fn tests(project: &Path) -> Result<Option<Files>, Problems> {
    server::build_tests(&absolute(project)?).await
}

/// The function in [`SEED`], which fills new databases during development, shaped
/// like an app whose only endpoint it is. `None` if there is none.
pub async fn seed(project: &Path) -> Result<Option<Files>, Problems> {
    server::build_seed(&absolute(project)?).await
}

/// The front end in `client/`, if there is one.
pub async fn client(project: &Path, mode: Mode) -> Result<Files, Problems> {
    client::build(&absolute(project)?, mode).await
}

/// A front end that `command` builds into the folder `output`.
pub fn own_client(project: &Path, command: &str, output: &str) -> Result<Files, Problems> {
    own_client::build(&absolute(project)?, command, output).map_err(Problems::one)
}

/// How a file is named in messages.
fn short<'a>(project: &Path, file: &'a str) -> &'a str {
    let project = project.to_str().expect("was checked");
    match file.strip_prefix(project) {
        Some(rest) => rest.trim_start_matches(['/', '\\']),
        None => file,
    }
}
