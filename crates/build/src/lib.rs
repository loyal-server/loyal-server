//! Turns a project folder into the files of an app bundle.
//!
//! Nothing here runs app code. The result depends only on the project's files,
//! so the same project gives the same bytes on any computer.

mod assets;
mod bundler;
mod client;
mod html;
mod server;
mod styles;

use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;

/// What app code imports for `defineApp` and `defineEndpoint`.
const LIBRARY: &str = "script-server";
const CONFIG: &str = "app.config.ts";
const ENDPOINTS: &str = "endpoints";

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

/// Builds both halves, and reports the problems of both.
pub async fn build(project: &Path, mode: Mode) -> Result<Files, Problems> {
    let project = project
        .canonicalize()
        .map_err(|error| Problems::one(format!("{}: {error}", project.display())))?;
    if project.to_str().is_none() {
        return Err(Problems::one("the project's path must be valid Unicode"));
    }
    let server = server::build(&project, mode).await;
    let client = client::build(&project, mode).await;
    match (server, client) {
        (Ok(mut files), Ok(client)) => {
            files.extend(client);
            Ok(files)
        }
        (Err(mut problems), Err(client)) => {
            problems.0.extend(client.0);
            Err(problems)
        }
        (Err(problems), _) | (_, Err(problems)) => Err(problems),
    }
}

/// How a file is named in messages.
fn short<'a>(project: &Path, file: &'a str) -> &'a str {
    let project = project.to_str().expect("was checked");
    match file.strip_prefix(project) {
        Some(rest) => rest.trim_start_matches(['/', '\\']),
        None => file,
    }
}
