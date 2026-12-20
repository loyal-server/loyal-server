//! The Preact that comes with loyal-server, for projects that have not installed
//! their own: the code that pages get, and the types that `check` and editors
//! see. The files are the packages' own, which `preact/fetch.sh` puts there.

use std::path::Path;

macro_rules! file {
    ($path:literal) => {
        ($path, include_str!(concat!("../preact/files/", $path)))
    };
}

/// Each name that a page can import: the name, its package, its code and its
/// types.
const NAMES: &[(&str, &str, (&str, &str), &str)] = &[
    (
        "preact",
        "preact",
        file!("preact/preact.mjs"),
        "preact/src/index.d.ts",
    ),
    (
        "preact/hooks",
        "preact",
        file!("preact/hooks/hooks.mjs"),
        "preact/hooks/src/index.d.ts",
    ),
    (
        "preact/jsx-runtime",
        "preact",
        file!("preact/jsx-runtime/jsxRuntime.mjs"),
        "preact/jsx-runtime/src/index.d.ts",
    ),
    // The same, so that a page has one of it in development too.
    (
        "preact/jsx-dev-runtime",
        "preact",
        file!("preact/jsx-runtime/jsxRuntime.mjs"),
        "preact/jsx-runtime/src/index.d.ts",
    ),
    (
        "@preact/signals",
        "@preact/signals",
        file!("@preact/signals/signals.mjs"),
        "@preact/signals/signals.d.ts",
    ),
    (
        "@preact/signals-core",
        "@preact/signals-core",
        file!("@preact/signals-core/signals-core.mjs"),
        "@preact/signals-core/signals-core.d.ts",
    ),
];

const TYPES: &[(&str, &str)] = &[
    file!("preact/src/index.d.ts"),
    file!("preact/src/internal.d.ts"),
    file!("preact/src/jsx.d.ts"),
    file!("preact/src/dom.d.ts"),
    file!("preact/hooks/src/index.d.ts"),
    file!("preact/hooks/src/internal.d.ts"),
    file!("preact/jsx-runtime/src/index.d.ts"),
    file!("@preact/signals/signals.d.ts"),
    file!("@preact/signals-core/signals-core.d.ts"),
    file!("preact/LICENSE"),
    file!("@preact/signals/LICENSE"),
    file!("@preact/signals-core/LICENSE"),
];

/// Whether the project has the package installed, as Node would find it.
fn is_installed(project: &Path, package: &str) -> bool {
    let has = |folder: &Path| {
        let installed = folder.join("node_modules").join(package);
        installed.join("package.json").is_file()
    };
    project.ancestors().any(has)
}

/// The name of the file that is built in for `name`, and its code. `None` if it
/// is not a built-in name, or the project has its own.
pub(crate) fn code(project: &Path, name: &str) -> Option<(&'static str, &'static str)> {
    let (_, package, (file, code), _) = NAMES.iter().find(|(one, ..)| *one == name)?;
    (!is_installed(project, package)).then_some((*file, *code))
}

/// The code of the built-in file.
pub(crate) fn source(file: &str) -> Option<&'static str> {
    let found = NAMES.iter().find(|(_, _, (one, _), _)| *one == file)?;
    Some(found.2.1)
}

/// Whether `name` is one that could be built in.
pub(crate) fn is_name(name: &str) -> bool {
    NAMES.iter().any(|(one, ..)| *one == name)
}

/// The types of the built-in packages, each with its path below the folder that
/// they are written to.
pub fn preact_types() -> &'static [(&'static str, &'static str)] {
    TYPES
}

/// For each name that the project has nothing installed for, the file of its
/// types, below the same folder.
pub fn preact_paths(project: &Path) -> Vec<(&'static str, &'static str)> {
    let project = project.canonicalize().unwrap_or_else(|_| project.into());
    let missing =
        |(_, package, ..): &&(&str, &str, (&str, &str), &str)| !is_installed(&project, package);
    let paths = NAMES.iter().filter(missing);
    paths.map(|(name, .., types)| (*name, *types)).collect()
}
