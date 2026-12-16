//! The files we write into a project.

use std::path::Path;

/// Types and compiler settings, for type checking and for editors. They belong
/// to this version of the CLI, so they are written again by every command.
const GENERATED: &[(&str, &str)] = &[
    (".gitignore", "*\n"),
    (
        "client.d.ts",
        include_str!("../files/generated/client.d.ts"),
    ),
    (
        "client.json",
        include_str!("../files/generated/client.json"),
    ),
    (
        "script-server.d.ts",
        include_str!("../files/generated/script-server.d.ts"),
    ),
    (
        "server.d.ts",
        include_str!("../files/generated/server.d.ts"),
    ),
    (
        "server.json",
        include_str!("../files/generated/server.json"),
    ),
];
pub const FOLDER: &str = ".script-server";

/// What `new` starts a project with.
const TEMPLATE: &[(&str, &str)] = &[
    (".gitignore", include_str!("../files/template/gitignore")),
    (
        "app.config.ts",
        include_str!("../files/template/app.config.ts"),
    ),
    (
        "client/index.html",
        include_str!("../files/template/client/index.html"),
    ),
    (
        "client/main.ts",
        include_str!("../files/template/client/main.ts"),
    ),
    (
        "client/style.css",
        include_str!("../files/template/client/style.css"),
    ),
    (
        "client/tsconfig.json",
        include_str!("../files/template/client/tsconfig.json"),
    ),
    (
        "endpoints/greet.ts",
        include_str!("../files/template/endpoints/greet.ts"),
    ),
    (
        "package.json",
        include_str!("../files/template/package.json"),
    ),
    (
        "tests/greet.test.ts",
        include_str!("../files/template/tests/greet.test.ts"),
    ),
    (
        "tsconfig.json",
        include_str!("../files/template/tsconfig.json"),
    ),
];
/// The name in the template's files.
const TEMPLATE_NAME: &str = "my-app";

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

pub fn prepare(project: &Path) -> Result<()> {
    if !project.join("app.config.ts").is_file() {
        return Err(format!("{} has no app.config.ts", project.display()).into());
    }
    for (name, text) in GENERATED {
        let path = project.join(FOLDER).join(name);
        // Editors reload everything when these files change.
        if std::fs::read(&path).is_ok_and(|current| current == text.as_bytes()) {
            continue;
        }
        write(&path, text)?;
    }
    Ok(())
}

fn write(path: &Path, text: &str) -> Result<()> {
    let problem = |error| format!("{}: {error}", path.display());
    std::fs::create_dir_all(path.parent().expect("is in a folder")).map_err(problem)?;
    std::fs::write(path, text).map_err(problem)?;
    Ok(())
}

pub fn create(folder: &Path) -> Result<()> {
    let name = folder.file_name().and_then(|name| name.to_str());
    let name = name.ok_or("give the new project a name, such as my-app")?;
    // The same rule that the runtime has for names in `app.config.ts`.
    let allowed = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_');
    let starts_well = name.starts_with(|c: char| c.is_ascii_alphanumeric());
    if !starts_well || name.len() > 64 || !name.chars().all(allowed) {
        return Err(format!(
            "\"{name}\" cannot be an app's name. Use letters, digits, \".\", \"-\" and \"_\""
        )
        .into());
    }
    if std::fs::read_dir(folder).is_ok_and(|mut files| files.next().is_some()) {
        return Err(format!("{} already has files in it", folder.display()).into());
    }
    for (path, text) in TEMPLATE {
        write(&folder.join(path), &text.replace(TEMPLATE_NAME, name))?;
    }
    prepare(folder)
}
