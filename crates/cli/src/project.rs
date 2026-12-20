//! The files we write into a project.

use std::path::{Path, PathBuf};

use app_bundle::MIGRATIONS;
use app_data::Migration;

/// Types and compiler settings, for type checking and for editors. They belong
/// to this version of the CLI, so they are written again by every command.
const GENERATED: &[(&str, &str)] = &[
    (".gitignore", "*\n"),
    // For front ends with a build of their own, which cannot find our modules.
    ("call.d.ts", include_str!("../files/generated/call.d.ts")),
    ("call.js", app_build::CLIENT_LIBRARY_CODE),
    (
        "client.d.ts",
        include_str!("../files/generated/client.d.ts"),
    ),
    (
        "loyal-server.d.ts",
        include_str!("../files/generated/loyal-server.d.ts"),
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
pub const FOLDER: &str = ".loyal-server";

/// What `new` starts a project with.
const TEMPLATE: &[(&str, &str)] = &[
    (
        ".env.example",
        include_str!("../files/template/env.example"),
    ),
    (".gitignore", include_str!("../files/template/gitignore")),
    (
        ".dockerignore",
        include_str!("../files/template/dockerignore"),
    ),
    ("Dockerfile", include_str!("../files/template/Dockerfile")),
    ("AGENTS.md", include_str!("../files/template/AGENTS.md")),
    (
        "app.config.ts",
        include_str!("../files/template/app.config.ts"),
    ),
    (
        "client/index.html",
        include_str!("../files/template/client/index.html"),
    ),
    (
        "client/main.tsx",
        include_str!("../files/template/client/main.tsx"),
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
    let endpoints = endpoints(&app_build::endpoint_files(project)?);
    let client = client_settings(project);
    let generated = GENERATED.iter().copied();
    let preact = app_build::preact_types().iter().copied();
    let preact = preact.map(|(name, text)| (format!("{TYPES_FOLDER}/{name}"), text));
    let made = [("endpoints.d.ts", &endpoints), ("client.json", &client)];
    let all = generated
        .chain(made.map(|(name, text)| (name, text.as_str())))
        .map(|(name, text)| (name.to_string(), text))
        .chain(preact);
    for (name, text) in all {
        let path = project.join(FOLDER).join(name);
        // Editors reload everything when these files change.
        if std::fs::read(&path).is_ok_and(|current| current == text.as_bytes()) {
            continue;
        }
        write(&path, text)?;
    }
    Ok(())
}

/// Where in the folder the types of the built-in Preact are.
pub const TYPES_FOLDER: &str = "packages";

/// The compiler's settings for the front end, which also say where the types of
/// Preact are, if the project has not installed it.
fn client_settings(project: &Path) -> String {
    let settings = include_str!("../files/generated/client.json");
    let mut settings: serde_json::Value = serde_json::from_str(settings).expect("is JSON");
    let paths = app_build::preact_paths(project).into_iter();
    let paths = paths.map(|(name, types)| {
        let types = format!("./{TYPES_FOLDER}/{types}");
        (name.to_string(), serde_json::json!([types]))
    });
    settings["compilerOptions"]["paths"] = serde_json::Value::Object(paths.collect());
    serde_json::to_string_pretty(&settings).expect("is plain data") + "\n"
}

/// Tells TypeScript which files have endpoints. It reads the rest from them.
fn endpoints(files: &[String]) -> String {
    let mut text = "// Written by loyal-server. Changes are lost.

declare module \"loyal-server\" {
  interface ConfigFile {
    config: typeof import(\"../app.config.js\");
  }
  interface EndpointFiles {
"
    .to_string();
    for file in files {
        // TypeScript wants the name that the file would have once compiled.
        let compiled = file.strip_suffix(".ts").map(|name| format!("{name}.js"));
        let import = format!("../{}", compiled.as_ref().unwrap_or(file));
        let [name, import] = [file, &import].map(|text| serde_json::Value::from(text.as_str()));
        text += &format!("    {name}: typeof import({import});\n");
    }
    text + "  }\n}\n"
}

/// In the order in which they run.
fn migrations(project: &Path) -> Result<Vec<Migration>> {
    let files = app_build::migrations(project)?;
    let names = (files.iter()).map(|(path, sql)| (&path[MIGRATIONS.len()..], sql));
    let (mut migrations, mut problems) = (Vec::new(), Vec::new());
    for (name, sql) in names {
        match Migration::parse(name, sql) {
            Ok(migration) => migrations.push(migration),
            Err(problem) => problems.push(problem),
        }
    }
    match problems.is_empty() {
        true => Ok(migrations),
        false => Err(problems.join("\n").into()),
    }
}

/// Tries all migrations on an empty database.
pub fn check_migrations(project: &Path) -> Result<app_data::Checked> {
    Ok(app_data::check(&migrations(project)?)?)
}

/// Returns the path of the new file.
pub fn add_migration(project: &Path, title: &str) -> Result<PathBuf> {
    prepare(project)?;
    let name = app_data::new_name(title, &migrations(project)?)?;
    let path = project.join(MIGRATIONS).join(name);
    write(&path, include_str!("../files/migration.sql"))?;
    Ok(path)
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
