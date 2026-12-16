//! Style sheets. Rolldown does not bundle CSS, so an import of a style sheet
//! becomes a small JS module, and its CSS is kept here.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use lightningcss::bundler::{Bundler, FileProvider, ResolveResult, SourceProvider};
use lightningcss::css_modules::{Config, CssModuleReference};
use lightningcss::dependencies::{Dependency, DependencyOptions};
use lightningcss::printer::PrinterOptions;
use lightningcss::stylesheet::{MinifyOptions, ParserOptions};
use oxc_resolver::{ResolveOptions, Resolver};

use crate::assets::{self, Assets};
use crate::{Mode, short};

#[derive(Debug, Clone)]
pub struct Styles {
    pub project: PathBuf,
    pub mode: Mode,
    pub assets: Assets,
    sheets: Arc<Mutex<HashMap<String, String>>>,
    /// Kept here because Rolldown does not pass on what a plugin's error says.
    problems: Arc<Mutex<Vec<String>>>,
}

/// Finds files named by `@import`.
struct Imports {
    files: FileProvider,
    packages: Resolver,
}

impl SourceProvider for Imports {
    type Error = io::Error;

    fn read<'a>(&'a self, file: &Path) -> io::Result<&'a str> {
        self.files.read(file)
    }

    fn resolve(&self, import: &str, from: &Path) -> io::Result<ResolveResult> {
        if !assets::is_relative(import) {
            return Err(io::Error::other(format!(
                "\"{import}\" is not a file of this project. Link to it in client/index.html instead"
            )));
        }
        // In CSS, `a.css` means `./a.css`. Packages come second.
        let near = from.with_file_name(import);
        if near.is_file() {
            return Ok(near.into());
        }
        let folder = from.parent().unwrap_or(from);
        match self.packages.resolve(folder, import) {
            Ok(found) => Ok(found.into_path_buf().into()),
            Err(_) => Err(io::Error::other(format!("\"{import}\" was not found"))),
        }
    }
}

impl Styles {
    pub fn new(project: &Path, mode: Mode, assets: Assets) -> Self {
        Self {
            project: project.into(),
            mode,
            assets,
            sheets: Arc::default(),
            problems: Arc::default(),
        }
    }

    /// Adds a style sheet and everything it imports. Returns the JS module that
    /// stands for it, which exports the class names of a `.module.css` file.
    pub fn add(&self, file: &str) -> Result<String, String> {
        let name = short(&self.project, file);
        let here = |problem: &dyn std::fmt::Display| format!("{name}: {problem}");

        let imports = Imports {
            files: FileProvider::new(),
            packages: Resolver::new(ResolveOptions {
                condition_names: vec!["style".into(), "default".into()],
                main_fields: vec!["style".into(), "main".into()],
                extensions: vec![".css".into()],
                ..Default::default()
            }),
        };
        let options = ParserOptions {
            css_modules: file.ends_with(".module.css").then(Config::default),
            ..Default::default()
        };
        // Its errors name the file they are in, which may be an imported one.
        let at = |error: lightningcss::error::Error<_>| match &error.loc {
            Some(loc) => {
                let file = short(&self.project, &loc.filename);
                format!(
                    "{file}:{}:{}: {}",
                    loc.line + 1,
                    loc.column,
                    kind(&error.kind)
                )
            }
            None => here(&kind(&error.kind)),
        };
        let mut sheet = Bundler::new(&imports, None, options)
            .bundle(Path::new(file))
            .map_err(at)?;
        if self.mode == Mode::Production {
            sheet
                .minify(MinifyOptions::default())
                .map_err(|error| here(&error))?;
        }
        let css = sheet
            .to_css(PrinterOptions {
                minify: self.mode == Mode::Production,
                // Class names are made from paths, so they must not contain the
                // folder that the project happens to be in.
                project_root: self.project.to_str(),
                analyze_dependencies: Some(DependencyOptions {
                    remove_imports: false,
                }),
                ..Default::default()
            })
            .map_err(|error| here(&error))?;

        let mut code = css.code;
        for dependency in css.dependencies.unwrap_or_default() {
            let Dependency::Url(link) = dependency else {
                continue;
            };
            let url = if assets::is_relative(&link.url) {
                let (path, rest) = assets::split(&link.url);
                let from = self.project.join(&link.loc.file_path);
                let file = from.with_file_name("").join(&path);
                let url = self.assets.add_file(&file).map_err(|_| {
                    let from = short(&self.project, &link.loc.file_path);
                    format!(
                        "{from}:{}: the file \"{path}\" was not found",
                        link.loc.start.line
                    )
                })?;
                url + rest
            } else {
                link.url
            };
            let url = url.replace('\\', "\\\\").replace('"', "\\\"");
            code = code.replace(&link.placeholder, &url);
        }
        self.sheets.lock().unwrap().insert(file.into(), code);

        let mut names: Vec<(String, String)> = Vec::new();
        for (name, export) in css.exports.unwrap_or_default() {
            let mut classes = export.name;
            for reference in export.composes {
                let (CssModuleReference::Local { name }
                | CssModuleReference::Global { name }
                | CssModuleReference::Dependency { name, .. }) = reference;
                classes += " ";
                classes += &name;
            }
            names.push((name, classes));
        }
        names.sort();
        let names = serde_json::Value::Object(
            (names.into_iter())
                .map(|(name, classes)| (name, classes.into()))
                .collect(),
        );
        Ok(format!("export default {names};"))
    }

    /// Notes a problem to report once everything has been built.
    pub fn report(&self, problem: String) {
        self.problems.lock().unwrap().push(problem);
    }

    pub fn take_problems(&self) -> Vec<String> {
        let mut problems = std::mem::take(&mut *self.problems.lock().unwrap());
        // Files are read in parallel, so the order would vary.
        problems.sort();
        problems
    }

    /// The CSS of a file that was added.
    pub fn css(&self, file: &str) -> Option<String> {
        self.sheets.lock().unwrap().get(file).cloned()
    }
}

/// The library's own text for a file that cannot be found is not readable.
fn kind(kind: &lightningcss::bundler::BundleErrorKind<'_, io::Error>) -> String {
    match kind {
        lightningcss::bundler::BundleErrorKind::ResolverError(error) => error.to_string(),
        other => other.to_string(),
    }
}
