//! Copies a folder whose files are served as they are.

use std::path::Path;

use crate::Files;

/// Paths that the server answers itself.
const RESERVED: &[&str] = &["_app", "auth", "mcp", ".well-known"];

/// `name` is the folder's name in messages.
pub fn copy(folder: &Path, name: &str, files: &mut Files) -> Result<(), String> {
    copy_below(folder, name, "", files)
}

fn copy_below(folder: &Path, root: &str, url: &str, files: &mut Files) -> Result<(), String> {
    let failed = |error: std::io::Error| format!("{root}{url}: {error}");
    for entry in std::fs::read_dir(folder).map_err(failed)? {
        let entry = entry.map_err(failed)?;
        let name = entry.file_name();
        let name = name
            .to_str()
            .ok_or_else(|| format!("{root}{url}/{name:?} is not valid Unicode"))?;
        let path = format!("{url}/{name}");
        if url.is_empty() && RESERVED.contains(&name) {
            return Err(format!("{root}{path}: the server uses /{name} itself"));
        }
        // Left by tools, and sometimes secret, as with `.env`.
        if name.starts_with('.') {
            continue;
        }
        let kind = entry.file_type().map_err(failed)?;
        if kind.is_dir() {
            copy_below(&entry.path(), root, &path, files)?;
        } else if kind.is_file() {
            // Source maps contain the original code, so they are not served.
            let place = match name.ends_with(".map") {
                true => app_bundle::CLIENT_MAPS,
                false => app_bundle::CLIENT,
            };
            let bytes = std::fs::read(entry.path()).map_err(failed)?;
            files.insert(format!("{place}{}", &path[1..]), bytes);
        } else {
            // Could lead anywhere on this computer.
            return Err(format!("{root}{path} is a link, not a file"));
        }
    }
    Ok(())
}
