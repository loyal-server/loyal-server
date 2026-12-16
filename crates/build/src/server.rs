//! The app's config and all endpoints, as one module for the runtime.

use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use rolldown::{BundlerOptions, CodeSplittingMode, OutputFormat, Platform, ResolveOptions};
use rolldown_common::ResolvedExternal;
use rolldown_plugin::{
    HookLoadArgs, HookLoadOutput, HookLoadReturn, HookResolveIdArgs, HookResolveIdOutput,
    HookResolveIdReturn, HookUsage, Plugin, PluginContext, PluginContextResolveOptions,
    SharedLoadPluginContext,
};

use crate::bundler::{self, Importers};
use crate::{CONFIG, ENDPOINTS, Files, LIBRARY, Mode, Problems, short};

/// Modules we make up. The zero byte keeps other plugins and the disk out.
const ENTRY: &str = "\0server-entry";
const LIBRARY_ID: &str = "\0library";

const NODE: &[&str] = &[
    "assert",
    "async_hooks",
    "buffer",
    "child_process",
    "cluster",
    "console",
    "constants",
    "crypto",
    "dgram",
    "diagnostics_channel",
    "dns",
    "domain",
    "events",
    "fs",
    "http",
    "http2",
    "https",
    "inspector",
    "module",
    "net",
    "os",
    "path",
    "perf_hooks",
    "process",
    "punycode",
    "querystring",
    "readline",
    "repl",
    "sqlite",
    "stream",
    "string_decoder",
    "sys",
    "timers",
    "tls",
    "trace_events",
    "tty",
    "url",
    "util",
    "v8",
    "vm",
    "wasi",
    "worker_threads",
    "zlib",
];

fn needs_node(import: &str) -> bool {
    let name = import.split('/').next().unwrap_or_default();
    import.starts_with("node:") || import.ends_with(".node") || NODE.contains(&name)
}

/// An import of something only Node has, and the file it is in.
type NodeImports = Arc<Mutex<Vec<(String, String)>>>;

#[derive(Debug)]
struct Server {
    entry: String,
    node_imports: NodeImports,
}

impl Plugin for Server {
    fn name(&self) -> Cow<'static, str> {
        "server".into()
    }

    async fn resolve_id(
        &self,
        context: &PluginContext,
        args: &HookResolveIdArgs<'_>,
    ) -> HookResolveIdReturn {
        let id = |id: &str| {
            Ok(Some(HookResolveIdOutput {
                id: id.into(),
                ..Default::default()
            }))
        };
        match args.specifier {
            ENTRY => return id(ENTRY),
            LIBRARY => return id(LIBRARY_ID),
            import if !needs_node(import) => return Ok(None),
            _ => {}
        }
        // A package can share its name with a Node module, as `buffer` and
        // `events` do. An installed one wins, unless `node:` is spelled out.
        if !args.specifier.starts_with("node:") && !args.specifier.ends_with(".node") {
            let options = PluginContextResolveOptions {
                skip_self: true,
                ..Default::default()
            };
            let found = context
                .resolve(args.specifier, args.importer, Some(options))
                .await?;
            if let Ok(found) = found
                && found.id.contains("node_modules")
            {
                return id(&found.id);
            }
        }
        // Carry on as if it existed, to find all of them in one build.
        let importer = args.importer.unwrap_or_default().to_string();
        let mut imports = self.node_imports.lock().unwrap();
        imports.push((args.specifier.into(), importer));
        Ok(Some(HookResolveIdOutput {
            id: args.specifier.into(),
            external: Some(ResolvedExternal::Bool(true)),
            ..Default::default()
        }))
    }

    async fn load(&self, _: SharedLoadPluginContext, args: &HookLoadArgs<'_>) -> HookLoadReturn {
        let code = match args.id {
            ENTRY => self.entry.as_str(),
            LIBRARY_ID => {
                "export const defineApp = (app) => app;
                 export const defineEndpoint = (endpoint) => endpoint;"
            }
            _ => return Ok(None),
        };
        Ok(Some(HookLoadOutput {
            code: code.into(),
            ..Default::default()
        }))
    }

    fn register_hook_usage(&self) -> HookUsage {
        HookUsage::ResolveId | HookUsage::Load
    }
}

/// Every module under `endpoints/`, leaving out tests and type declarations.
fn find(folder: &Path, found: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for entry in std::fs::read_dir(folder)? {
        let path = entry?.path();
        if path.is_dir() {
            find(&path, found)?;
            continue;
        }
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let is_code = name.ends_with(".ts") || name.ends_with(".js");
        let is_other = name.contains(".test.") || name.ends_with(".d.ts") || name.starts_with('.');
        if is_code && !is_other {
            found.push(path);
        }
    }
    Ok(())
}

/// Exports `{ config, endpoints: [[file, endpoint], ...] }`. Checking what the
/// modules contain is up to the runtime, since that means running them. This
/// includes whether they have a default export, which a new file may not.
fn entry(project: &Path, files: &[PathBuf]) -> String {
    let mut imports = format!("import * as config from {:?};\n", project.join(CONFIG));
    let mut list = String::new();
    for (i, file) in files.iter().enumerate() {
        let name = short(project, file.to_str().expect("was checked"));
        imports += &format!("import * as e{i} from {file:?};\n");
        list += &format!("  [{name:?}, e{i}.default],\n");
    }
    format!("{imports}export default {{ config: config.default, endpoints: [\n{list}] }};\n")
}

fn package(file: &str) -> Option<String> {
    let rest = file.rsplit_once("node_modules/")?.1;
    let parts = if rest.starts_with('@') { 2 } else { 1 };
    Some(rest.split('/').take(parts).collect::<Vec<_>>().join("/"))
}

pub async fn build(project: &Path, mode: Mode) -> Result<Files, Problems> {
    if !project.join(CONFIG).is_file() {
        return Err(Problems::one(format!("{CONFIG} is missing")));
    }
    let mut files = Vec::new();
    let folder = project.join(ENDPOINTS);
    if folder.is_dir() {
        find(&folder, &mut files)
            .map_err(|error| Problems::one(format!("{ENDPOINTS}/: {error}")))?;
    }
    if let Some(file) = files.iter().find(|file| file.to_str().is_none()) {
        return Err(Problems::one(format!("{file:?} is not valid Unicode")));
    }
    // Systems list folders in different orders.
    files.sort();

    let importers = Importers::default();
    let node_imports = NodeImports::default();
    let server = Server {
        entry: entry(project, &files),
        node_imports: node_imports.clone(),
    };
    let options = BundlerOptions {
        input: Some(vec![ENTRY.to_string().into()]),
        platform: Some(Platform::Neutral),
        format: Some(OutputFormat::Esm),
        entry_filenames: Some("app.js".to_string().into()),
        // The runtime loads one module and refuses every import.
        code_splitting: Some(CodeSplittingMode::Bool(false)),
        resolve: Some(ResolveOptions {
            // `Neutral` ignores the older fields that many packages still use.
            main_fields: Some(vec!["module".into(), "main".into()]),
            ..Default::default()
        }),
        ..bundler::options(project, mode)
    };
    let plugins = vec![
        Plugin::new_shared(server),
        Plugin::new_shared(importers.clone()),
    ];
    let result = bundler::run(project, options, plugins).await;

    let mut node_imports = std::mem::take(&mut *node_imports.lock().unwrap());
    if !node_imports.is_empty() {
        node_imports.sort();
        node_imports.dedup();
        let problems = node_imports.iter().map(|(import, file)| {
            let who = match package(file) {
                Some(package) => format!("The package \"{package}\""),
                None => short(project, file).to_string(),
            };
            let chain = importers.chain(project, file);
            format!("{who} needs \"{import}\", which endpoints cannot use.\n{chain}")
        });
        return Err(Problems(problems.collect()));
    }
    let files = result?.into_iter().map(|output| {
        let name = match output.filename() {
            "app.js" => app_bundle::SERVER,
            _ => app_bundle::SERVER_MAP,
        };
        (name.to_string(), output.content_as_bytes().to_vec())
    });
    Ok(files.collect())
}
