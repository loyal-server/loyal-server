//! Bundles the two halves of a project: the front end for browsers, and all
//! endpoints as one module for the runtime.

use std::borrow::Cow;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use lightningcss::css_modules::Config as CssModules;
use lightningcss::printer::PrinterOptions;
use lightningcss::stylesheet::{MinifyOptions, ParserOptions, StyleSheet};
use rolldown::{
    BundleOutput, Bundler, BundlerOptions, OutputFormat, Platform, RawMinifyOptions, SourceMapType,
};
use rolldown_common::side_effects::HookSideEffects;
use rolldown_common::{ModuleType, NormalModule, Output, ResolvedExternal};
use rolldown_error::{BatchedBuildDiagnostic, EventKind};
use rolldown_plugin::{
    HookLoadArgs, HookLoadOutput, HookLoadReturn, HookNoopReturn, HookResolveIdArgs,
    HookResolveIdOutput, HookResolveIdReturn, HookUsage, Plugin, PluginContext,
    SharedLoadPluginContext,
};

/// Made up by us. The zero byte keeps other plugins and the disk out of it.
const ENTRY: &str = "\0script-server:entry";
/// What app code imports.
const LIBRARY: &str = "script-server";
const LIBRARY_ID: &str = "\0script-server:library";

const NODE: &str = " assert async_hooks buffer child_process cluster console constants crypto dgram \
    diagnostics_channel dns domain events fs http http2 https inspector module net os path perf_hooks process \
    punycode querystring readline repl sqlite stream string_decoder sys timers tls trace_events tty url util v8 \
    vm wasi worker_threads zlib ";

fn needs_node(import: &str) -> bool {
    let name = import.split('/').next().unwrap();
    import.starts_with("node:") || import.ends_with(".node") || NODE.contains(&format!(" {name} "))
}

#[derive(Default, Debug)]
struct Seen {
    /// Who first imported each file.
    parents: HashMap<String, String>,
    /// An import we cannot support, and the file it is in.
    bad: Vec<(String, String)>,
}

#[derive(Debug)]
struct Endpoints {
    files: Vec<PathBuf>,
    seen: Arc<Mutex<Seen>>,
}

impl Plugin for Endpoints {
    fn name(&self) -> Cow<'static, str> {
        "script-server".into()
    }

    async fn resolve_id(
        &self,
        context: &PluginContext,
        args: &HookResolveIdArgs<'_>,
    ) -> HookResolveIdReturn {
        let own = |id: &str| {
            Ok(Some(HookResolveIdOutput {
                id: id.into(),
                ..Default::default()
            }))
        };
        match args.specifier {
            ENTRY => return own(ENTRY),
            LIBRARY => return own(LIBRARY_ID),
            _ => {}
        }
        // A package can share its name with a Node module, as `buffer` and
        // `events` do. An installed one wins, unless `node:` is spelled out.
        if needs_node(args.specifier) {
            let importer = args.importer.unwrap_or_default().to_string();
            if !args.specifier.starts_with("node:") && !args.specifier.ends_with(".node") {
                let options = rolldown_plugin::PluginContextResolveOptions {
                    skip_self: true,
                    ..Default::default()
                };
                let found = context
                    .resolve(args.specifier, args.importer, Some(options))
                    .await?;
                if let Ok(found) = found
                    && found.id.contains("node_modules")
                {
                    return own(&found.id);
                }
            }
            self.seen
                .lock()
                .unwrap()
                .bad
                .push((args.specifier.into(), importer));
            let external = Some(ResolvedExternal::Bool(true));
            return Ok(Some(HookResolveIdOutput {
                id: args.specifier.into(),
                external,
                ..Default::default()
            }));
        }
        Ok(None)
    }

    async fn load(&self, _: SharedLoadPluginContext, args: &HookLoadArgs<'_>) -> HookLoadReturn {
        let code = match args.id {
            LIBRARY_ID => "export const defineEndpoint = (endpoint) => endpoint;".to_string(),
            ENTRY => {
                let mut code = String::new();
                for (i, file) in self.files.iter().enumerate() {
                    code += &format!("import e{i} from {:?};\n", file.to_str().unwrap());
                }
                let list = (0..self.files.len())
                    .map(|i| format!("e{i}"))
                    .collect::<Vec<_>>()
                    .join(", ");
                // Stands in for the registry of phase 04.
                code + &format!(
                    "const all = new Map([{list}].map((e) => [e.name, e]));\n\
                     export default {{ name: \"app\", handler: (context) =>\n\
                     all.get(context.input.name).handler({{ ...context, input: context.input.input }}) }};"
                )
            }
            _ => return Ok(None),
        };
        Ok(Some(HookLoadOutput {
            code: code.into(),
            ..Default::default()
        }))
    }

    async fn module_parsed(
        &self,
        _: &PluginContext,
        module: Arc<rolldown_common::ModuleInfo>,
        _: &NormalModule,
    ) -> HookNoopReturn {
        let mut seen = self.seen.lock().unwrap();
        for id in module
            .imported_ids
            .iter()
            .chain(module.dynamically_imported_ids.iter())
        {
            seen.parents
                .entry(id.to_string())
                .or_insert_with(|| module.id.to_string());
        }
        Ok(())
    }

    fn register_hook_usage(&self) -> HookUsage {
        HookUsage::ResolveId | HookUsage::Load | HookUsage::ModuleParsed
    }
}

pub struct File {
    pub name: String,
    pub bytes: Vec<u8>,
}

fn files(output: BundleOutput) -> Vec<File> {
    let file = |output: Output| File {
        name: output.filename().into(),
        bytes: output.content_as_bytes().into(),
    };
    output.assets.into_iter().map(file).collect()
}

/// Each error with its file, line and the code around it.
fn describe(errors: BatchedBuildDiagnostic) -> String {
    errors
        .into_vec()
        .iter()
        .map(|error| error.to_diagnostic().convert_to_string(false))
        .collect::<Vec<_>>()
        .join("\n")
}

/// An import of something that is not there is only a warning to Rolldown.
async fn generate(bundler: &mut Bundler) -> Result<BundleOutput, String> {
    let mut output = bundler.generate().await.map_err(describe)?;
    output
        .warnings
        .retain(|warning| matches!(warning.kind(), EventKind::UnresolvedImport));
    if output.warnings.is_empty() {
        Ok(output)
    } else {
        Err(describe(output.warnings.into()))
    }
}

/// `node_modules/@a/b/c.js` is in the package `@a/b`.
fn package(file: &str) -> Option<String> {
    let rest = file.rsplit_once("node_modules/")?.1;
    let parts = if rest.starts_with('@') { 2 } else { 1 };
    Some(rest.split('/').take(parts).collect::<Vec<_>>().join("/"))
}

fn explain(seen: &Seen, root: &Path) -> String {
    let root = root.to_str().unwrap();
    let short = |file: &str| {
        file.trim_start_matches(root)
            .trim_start_matches('/')
            .to_string()
    };
    let mut lines = Vec::new();
    for (import, file) in &seen.bad {
        let who = match package(file) {
            Some(package) => format!("The package \"{package}\""),
            None => short(file),
        };
        lines.push(format!(
            "{who} needs \"{import}\", which endpoints cannot use."
        ));
        let mut chain = vec![short(file)];
        let mut at = file;
        while let Some(parent) = seen
            .parents
            .get(at)
            .filter(|parent| *parent != ENTRY && chain.len() < 20)
        {
            chain.push(short(parent));
            at = parent;
        }
        chain.reverse();
        lines.push(format!("  {}", chain.join("\n  > ")));
    }
    lines.join("\n")
}

/// One module for the runtime, and its source map.
pub async fn endpoints(project: &Path) -> Result<Vec<File>, String> {
    let project = project.canonicalize().map_err(|error| error.to_string())?;
    let mut list: Vec<PathBuf> = std::fs::read_dir(project.join("endpoints"))
        .map_err(|error| format!("endpoints/: {error}"))?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension()
                .is_some_and(|end| end == "ts" || end == "js")
        })
        .collect();
    // The order of a folder differs between systems.
    list.sort();
    let seen = Arc::new(Mutex::new(Seen::default()));
    let plugin = Endpoints {
        files: list,
        seen: seen.clone(),
    };
    let options = BundlerOptions {
        input: Some(vec![ENTRY.to_string().into()]),
        cwd: Some(project.clone()),
        platform: Some(Platform::Neutral),
        format: Some(OutputFormat::Esm),
        entry_filenames: Some("endpoints.js".to_string().into()),
        sourcemap: Some(SourceMapType::Hidden),
        code_splitting: Some(rolldown::CodeSplittingMode::Bool(false)),
        resolve: Some(rolldown::ResolveOptions {
            // `neutral` ignores the older fields that many packages still use.
            main_fields: Some(vec!["module".into(), "main".into()]),
            ..Default::default()
        }),
        define: Some(
            [(
                "process.env.NODE_ENV".to_string(),
                "\"production\"".to_string(),
            )]
            .into_iter()
            .collect(),
        ),
        ..Default::default()
    };
    let mut bundler =
        Bundler::with_plugins(options, vec![Plugin::new_shared(plugin)]).map_err(describe)?;
    let result = generate(&mut bundler).await;
    let seen = seen.lock().unwrap();
    if !seen.bad.is_empty() {
        return Err(explain(&seen, &project));
    }
    result.map(files)
}

/// Rolldown no longer bundles CSS. Each style sheet becomes a JS module, empty
/// or with the class names of a `.module.css` file, and its CSS is kept here.
#[derive(Debug)]
struct Styles {
    root: PathBuf,
    sheets: Arc<Mutex<HashMap<String, String>>>,
}

impl Styles {
    fn compile(&self, id: &str) -> Result<(String, String), String> {
        let source = std::fs::read_to_string(id).map_err(|error| format!("{id}: {error}"))?;
        // Class names are made from this, so it must not contain the folder
        // the project happens to be in.
        let name = id.trim_start_matches(self.root.to_str().unwrap());
        let name = name.trim_start_matches('/').to_string();
        let options = ParserOptions {
            filename: name.clone(),
            css_modules: id.ends_with(".module.css").then(CssModules::default),
            ..Default::default()
        };
        let at = |error: &dyn std::fmt::Display| format!("{name}: {error}");
        let mut sheet = StyleSheet::parse(&source, options).map_err(|error| at(&error))?;
        sheet
            .minify(MinifyOptions::default())
            .map_err(|error| at(&error))?;
        let css = sheet
            .to_css(PrinterOptions {
                minify: true,
                ..Default::default()
            })
            .map_err(|error| at(&error))?;
        let mut names: Vec<_> = css.exports.unwrap_or_default().into_iter().collect();
        names.sort_by(|a, b| a.0.cmp(&b.0));
        let names: Vec<String> = names
            .iter()
            .map(|(name, export)| format!("{name:?}: {:?}", export.name))
            .collect();
        Ok((
            format!("export default {{ {} }};", names.join(", ")),
            css.code,
        ))
    }
}

impl Plugin for Styles {
    fn name(&self) -> Cow<'static, str> {
        "script-server-styles".into()
    }

    async fn load(&self, _: SharedLoadPluginContext, args: &HookLoadArgs<'_>) -> HookLoadReturn {
        if !args.id.ends_with(".css") {
            return Ok(None);
        }
        let (code, css) = self.compile(args.id).map_err(std::io::Error::other)?;
        self.sheets.lock().unwrap().insert(args.id.into(), css);
        Ok(Some(HookLoadOutput {
            code: code.into(),
            module_type: Some(ModuleType::Js),
            // Keeps the import, and so its place in the order.
            side_effects: Some(HookSideEffects::NoTreeshake),
            ..Default::default()
        }))
    }

    fn register_hook_usage(&self) -> HookUsage {
        HookUsage::Load
    }
}

/// Files for browsers, with a hash in the name of each script.
pub async fn client(project: &Path) -> Result<Vec<File>, String> {
    let project = project.canonicalize().map_err(|error| error.to_string())?;
    let sheets = Arc::new(Mutex::new(HashMap::new()));
    let styles = Styles {
        root: project.clone(),
        sheets: sheets.clone(),
    };
    let options = BundlerOptions {
        input: Some(vec!["./client/main.tsx".to_string().into()]),
        cwd: Some(project),
        platform: Some(Platform::Browser),
        format: Some(OutputFormat::Esm),
        entry_filenames: Some("[name]-[hash].js".to_string().into()),
        chunk_filenames: Some("[name]-[hash].js".to_string().into()),
        sourcemap: Some(SourceMapType::Hidden),
        minify: Some(RawMinifyOptions::Bool(true)),
        define: Some(
            [(
                "process.env.NODE_ENV".to_string(),
                "\"production\"".to_string(),
            )]
            .into_iter()
            .collect(),
        ),
        ..Default::default()
    };
    let mut bundler =
        Bundler::with_plugins(options, vec![Plugin::new_shared(styles)]).map_err(describe)?;
    let output = generate(&mut bundler).await?;
    let sheets = sheets.lock().unwrap();
    let mut css = String::new();
    for asset in &output.assets {
        // Later rules win, so style sheets must stay in import order.
        if let Output::Chunk(chunk) = asset {
            for id in &chunk.module_ids {
                css += sheets.get(id.as_ref()).map_or("", String::as_str);
            }
        }
    }
    let mut files = files(output);
    if !css.is_empty() {
        files.push(File {
            name: "style.css".into(),
            bytes: css.into(),
        });
    }
    Ok(files)
}
