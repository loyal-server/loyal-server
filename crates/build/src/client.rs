//! The front end: `client/index.html`, what it uses, and `client/public/`.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rolldown::{BundlerOptions, InputItem, OutputFormat, Platform, RawMinifyOptions};
use rolldown_common::side_effects::HookSideEffects;
use rolldown_common::{ModuleType, Output, OutputChunk};
use rolldown_plugin::{
    HookLoadArgs, HookLoadOutput, HookLoadReturn, HookUsage, Plugin, SharedLoadPluginContext,
};

use crate::assets::{self, Assets};
use crate::bundler::{self, Importers};
use crate::styles::Styles;
use crate::{CONFIG, ENDPOINTS, Files, Mode, Problems, html, short};

const PAGE: &str = "client/index.html";
const PUBLIC: &str = "client/public";
/// Paths that the server answers itself.
const RESERVED: &[&str] = &["_app", "auth", "mcp", ".well-known"];

impl Plugin for Styles {
    fn name(&self) -> Cow<'static, str> {
        "styles".into()
    }

    async fn load(&self, _: SharedLoadPluginContext, args: &HookLoadArgs<'_>) -> HookLoadReturn {
        let (code, side_effects) = if args.id.ends_with(".css") {
            // Keeps the import, and so the style sheet's place in the order.
            (self.add(args.id), HookSideEffects::NoTreeshake)
        } else if Assets::is_asset(args.id) {
            let url = self.assets.add_file(Path::new(args.id));
            let code = url.map(|url| format!("export default {url:?};"));
            (code, HookSideEffects::False)
        } else {
            return Ok(None);
        };
        let code = code.unwrap_or_else(|problem| {
            self.report(problem);
            "export default {};".into()
        });
        Ok(Some(HookLoadOutput {
            code: code.into(),
            module_type: Some(ModuleType::Js),
            side_effects: Some(side_effects),
            ..Default::default()
        }))
    }

    fn register_hook_usage(&self) -> HookUsage {
        HookUsage::Load
    }
}

/// Files that are served as they are.
fn copy_public(folder: &Path, url: &str, files: &mut Files) -> Result<(), String> {
    let failed = |error: std::io::Error| format!("{PUBLIC}{url}: {error}");
    for entry in std::fs::read_dir(folder).map_err(failed)? {
        let entry = entry.map_err(failed)?;
        let name = entry.file_name();
        let name = name
            .to_str()
            .ok_or_else(|| format!("{PUBLIC}{url}/{name:?} is not valid Unicode"))?;
        let path = format!("{url}/{name}");
        let kind = entry.file_type().map_err(failed)?;
        if name == ".DS_Store" {
            continue;
        }
        if url.is_empty() && RESERVED.contains(&name) {
            return Err(format!("{PUBLIC}{path}: the server uses /{name} itself"));
        }
        if path == "/index.html" {
            return Err(format!("{PUBLIC}{path} would replace {PAGE}"));
        }
        if kind.is_dir() {
            copy_public(&entry.path(), &path, files)?;
        } else if kind.is_file() {
            let bytes = std::fs::read(entry.path()).map_err(failed)?;
            files.insert(format!("{}{}", app_bundle::CLIENT, &path[1..]), bytes);
        } else {
            // Could lead anywhere on this computer.
            return Err(format!("{PUBLIC}{path} is a link, not a file"));
        }
    }
    Ok(())
}

/// Later style rules win, so style sheets must keep the order in which the
/// browser would run the modules that import them.
fn in_order<'a>(
    chunk: &'a OutputChunk,
    chunks: &HashMap<&str, &'a OutputChunk>,
    seen: &mut HashSet<&'a str>,
    files: &mut Vec<&'a str>,
) {
    if !seen.insert(&chunk.filename) {
        return;
    }
    for import in &chunk.imports {
        if let Some(chunk) = chunks.get(import.as_str()) {
            in_order(chunk, chunks, seen, files);
        }
    }
    files.extend(chunk.module_ids.iter().map(|id| id.as_ref()));
    for import in &chunk.dynamic_imports {
        if let Some(chunk) = chunks.get(import.as_str()) {
            in_order(chunk, chunks, seen, files);
        }
    }
}

pub async fn build(project: &Path, mode: Mode) -> Result<Files, Problems> {
    let mut files = Files::new();
    let page = project.join(PAGE);
    if !project.join("client").is_dir() {
        return Ok(files);
    }
    let in_page = |problem: String| Problems::one(format!("{PAGE}: {problem}"));
    let html = std::fs::read_to_string(&page).map_err(|error| in_page(error.to_string()))?;
    let links = html::links(&html).map_err(in_page)?;
    if project.join(PUBLIC).is_dir() {
        copy_public(&project.join(PUBLIC), "", &mut files).map_err(Problems::one)?;
    }

    let assets = Assets::default();
    let styles = Styles::new(project, mode, assets.clone());
    let locate = |link: &str| -> Result<PathBuf, Problems> {
        let file = project.join("client").join(assets::split(link).0);
        let file = file.canonicalize().ok().filter(|file| file.is_file());
        file.ok_or_else(|| in_page(format!("the file \"{link}\" was not found")))
    };
    let mut urls = BTreeMap::new();
    for link in &links.assets {
        let url = assets.add_file(&locate(link)?).map_err(Problems::one)?;
        urls.insert(link.clone(), url + assets::split(link).1);
    }
    let mut sheets: Vec<String> = Vec::new();
    for link in &links.styles {
        let file = locate(link)?.to_string_lossy().into_owned();
        styles.add(&file).map_err(Problems::one)?;
        sheets.push(file);
    }

    if !links.scripts.is_empty() {
        let mut scripts = Vec::new();
        for link in &links.scripts {
            scripts.push((link, locate(link)?.to_string_lossy().into_owned()));
        }
        let chunks = scripts_to_chunks(project, mode, &styles, &scripts, &mut files).await?;
        let by_name: HashMap<&str, &OutputChunk> = chunks
            .iter()
            .map(|chunk| (chunk.filename.as_str(), chunk.as_ref()))
            .collect();
        let (mut seen, mut order) = (HashSet::new(), Vec::new());
        for (link, file) in &scripts {
            let chunk = chunks.iter().find(|chunk| {
                let id = chunk.facade_module_id.as_ref();
                chunk.is_entry && id.is_some_and(|id| id.as_ref() == file)
            });
            let chunk = chunk.ok_or_else(|| in_page(format!("{link} was not built")))?;
            urls.insert((*link).clone(), format!("/{}", chunk.filename));
            in_order(chunk, &by_name, &mut seen, &mut order);
        }
        for file in order {
            if styles.css(file).is_some() && !sheets.iter().any(|sheet| sheet == file) {
                sheets.push(file.into());
            }
        }
    }

    let css: Vec<String> = sheets.iter().filter_map(|file| styles.css(file)).collect();
    let style = match css.concat() {
        css if css.is_empty() => None,
        css => Some(assets.add("style.css", css.into())),
    };
    let html = html::rewrite(&html, &urls, style.as_deref()).map_err(in_page)?;
    files.insert(format!("{}index.html", app_bundle::CLIENT), html.into());
    files.extend(assets.take());
    Ok(files)
}

/// Adds the built scripts and their source maps to `files`.
async fn scripts_to_chunks(
    project: &Path,
    mode: Mode,
    styles: &Styles,
    scripts: &[(&String, String)],
    files: &mut Files,
) -> Result<Vec<Arc<OutputChunk>>, Problems> {
    let importers = Importers::default();
    let options = BundlerOptions {
        input: Some(
            (scripts.iter())
                .map(|(_, file)| InputItem::from(file.clone()))
                .collect(),
        ),
        platform: Some(Platform::Browser),
        format: Some(OutputFormat::Esm),
        entry_filenames: Some("_app/[name]-[hash].js".to_string().into()),
        chunk_filenames: Some("_app/[name]-[hash].js".to_string().into()),
        minify: Some(RawMinifyOptions::Bool(mode == Mode::Production)),
        ..bundler::options(project, mode)
    };
    let plugins = vec![
        Plugin::new_shared(styles.clone()),
        Plugin::new_shared(importers.clone()),
    ];
    let result = bundler::run(project, options, plugins).await;
    let mut problems = styles.take_problems();
    let outputs = match result {
        Ok(outputs) if problems.is_empty() => outputs,
        Ok(_) => return Err(Problems(problems)),
        Err(others) => {
            problems.extend(others.0);
            return Err(Problems(problems));
        }
    };

    let endpoints = project.join(ENDPOINTS);
    let config = project.join(CONFIG);
    let mut chunks = Vec::new();
    for output in outputs {
        let folder = match &output {
            Output::Chunk(_) => app_bundle::CLIENT,
            Output::Asset(_) => app_bundle::CLIENT_MAPS,
        };
        let path = format!("{folder}{}", output.filename());
        files.insert(path, output.content_as_bytes().to_vec());
        let Output::Chunk(chunk) = output else {
            continue;
        };
        // Everything in a client script is public. Types are gone by now, so
        // only real code gets here.
        for id in &chunk.module_ids {
            let file = Path::new(id.as_ref());
            if file.starts_with(&endpoints) || file == config {
                problems.push(format!(
                    "{} is server code, but the front end imports it. Use \"import type\", or move \
                     shared code to another folder.\n{}",
                    short(project, id.as_ref()),
                    importers.chain(project, id.as_ref())
                ));
            }
        }
        chunks.push(chunk);
    }
    if problems.is_empty() {
        Ok(chunks)
    } else {
        problems.sort();
        Err(Problems(problems))
    }
}
