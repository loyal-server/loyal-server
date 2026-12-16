//! What the server and client builds share: running Rolldown, finding out who
//! imported what, and describing problems.

use std::borrow::Cow;
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use rolldown::{Bundler, BundlerOptions, SourceMapType};
use rolldown_common::{NormalModule, Output};
use rolldown_error::{BuildDiagnostic, DiagnosticOptions, EventKind};
use rolldown_plugin::__inner::SharedPluginable;
use rolldown_plugin::{HookNoopReturn, HookUsage, Plugin, PluginContext};

use crate::{Mode, Problems, short};

/// Remembers who first imported each file.
#[derive(Debug, Default, Clone)]
pub struct Importers(Arc<Mutex<HashMap<String, String>>>);

impl Importers {
    /// The files from the project's own code down to `file`, one per line.
    pub fn chain(&self, project: &Path, file: &str) -> String {
        let importers = self.0.lock().unwrap();
        let mut chain = vec![short(project, file)];
        let mut at = file;
        // Import circles are allowed, so the chain could otherwise be endless.
        while let Some(importer) = importers.get(at)
            && !importer.starts_with('\0')
            && !chain.contains(&short(project, importer))
        {
            chain.push(short(project, importer));
            at = importer;
        }
        chain.reverse();
        format!("  {}", chain.join("\n  > "))
    }
}

impl Plugin for Importers {
    fn name(&self) -> Cow<'static, str> {
        "importers".into()
    }

    async fn module_parsed(
        &self,
        _: &PluginContext,
        module: Arc<rolldown_common::ModuleInfo>,
        _: &NormalModule,
    ) -> HookNoopReturn {
        let mut importers = self.0.lock().unwrap();
        for id in (module.imported_ids.iter()).chain(module.dynamically_imported_ids.iter()) {
            importers
                .entry(id.to_string())
                .or_insert_with(|| module.id.to_string());
        }
        Ok(())
    }

    fn register_hook_usage(&self) -> HookUsage {
        HookUsage::ModuleParsed
    }
}

/// Options that both builds use.
pub fn options(project: &Path, mode: Mode) -> BundlerOptions {
    let node_env = match mode {
        Mode::Development => "\"development\"",
        Mode::Production => "\"production\"",
    };
    BundlerOptions {
        cwd: Some(project.into()),
        // Written beside the code, without telling browsers where.
        sourcemap: Some(SourceMapType::Hidden),
        define: Some(
            [("process.env.NODE_ENV".to_string(), node_env.to_string())]
                .into_iter()
                .collect(),
        ),
        ..Default::default()
    }
}

pub async fn run(
    project: &Path,
    options: BundlerOptions,
    plugins: Vec<SharedPluginable>,
) -> Result<Vec<Output>, Problems> {
    let describe = |errors: Vec<BuildDiagnostic>| describe(project, &errors);
    let mut bundler =
        Bundler::with_plugins(options, plugins).map_err(|errors| describe(errors.into_vec()))?;
    let output = bundler
        .generate()
        .await
        .map_err(|errors| describe(errors.into_vec()))?;
    // To Rolldown, an import of something that is not there is only a warning.
    let (missing, _): (Vec<_>, Vec<_>) = output
        .warnings
        .into_iter()
        .partition(|warning| matches!(warning.kind(), EventKind::UnresolvedImport));
    if !missing.is_empty() {
        return Err(describe(missing));
    }
    Ok(output.assets)
}

/// Each error with its file, line and the code around it.
fn describe(project: &Path, errors: &[BuildDiagnostic]) -> Problems {
    let options = DiagnosticOptions {
        cwd: project.into(),
    };
    let mut problems: Vec<String> = errors
        .iter()
        .map(|error| {
            let text = error.to_diagnostic_with(&options).convert_to_string(false);
            text.trim_end().to_string()
        })
        .collect();
    // Files are read in parallel, so the order would vary.
    problems.sort();
    problems.dedup();
    Problems(problems)
}
