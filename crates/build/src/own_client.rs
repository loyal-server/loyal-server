//! Front ends with a build of their own, such as Vue, Svelte or Tailwind. Their
//! tools run on Node, outside our control, so only the result is checked.

use std::path::Path;
use std::process::Command;

use crate::{Files, folder};

pub fn build(project: &Path, command: &str, output: &str) -> Result<Files, String> {
    let status = Command::new("sh")
        .args(["-c", command])
        .current_dir(project)
        // Our own output can be meant for another program.
        .stdout(std::io::stderr())
        .status()
        .map_err(|error| format!("cannot run \"{command}\": {error}"))?;
    if !status.success() {
        return Err(format!("\"{command}\" failed with {status}"));
    }
    let built = project
        .join(output)
        .canonicalize()
        .map_err(|error| format!("\"{command}\" did not create {output}: {error}"))?;
    // Everything in this folder becomes public.
    if built == project || !built.starts_with(project) {
        return Err(format!(
            "the client output \"{output}\" must be a folder inside the project"
        ));
    }
    let mut files = Files::new();
    folder::copy(&built, output.trim_end_matches('/'), &mut files)?;
    if !files.contains_key(&format!("{}index.html", app_bundle::CLIENT)) {
        return Err(format!("{output} has no index.html"));
    }
    Ok(files)
}
