//! Small projects written to a temporary folder, with made-up packages.
#![allow(dead_code, reason = "each test binary uses part of this")]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use app_build::{Files, Mode, Problems};

pub async fn build(project: &Path, mode: Mode) -> Result<Files, Problems> {
    let mut files = app_build::server(project, mode).await?;
    files.extend(app_build::client(project, mode).await?);
    Ok(files)
}

pub struct Project(pub PathBuf);

impl Project {
    pub fn new(files: &[(&str, &str)]) -> Self {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let id = COUNT.fetch_add(1, Ordering::Relaxed);
        let folder = std::env::temp_dir().join(format!("app-build-{}-{id}", std::process::id()));
        let project = Self(folder);
        project.write("app.config.ts", "export default { name: 'test' };");
        for (name, text) in files {
            project.write(name, text);
        }
        project
    }

    pub fn write(&self, name: &str, text: &str) {
        let file = self.0.join(name);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }

    pub async fn files(&self) -> Files {
        match build(&self.0, Mode::Production).await {
            Ok(files) => files,
            Err(problems) => panic!("{problems}"),
        }
    }

    pub async fn problems(&self) -> String {
        let result = build(&self.0, Mode::Production).await;
        result.expect_err("should not build").to_string()
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The only file whose path starts and ends like this.
pub fn find<'a>(files: &'a Files, start: &str, end: &str) -> (&'a str, &'a str) {
    let mut found =
        (files.iter()).filter(|(path, _)| path.starts_with(start) && path.ends_with(end));
    let names = || files.keys().collect::<Vec<_>>();
    let (path, bytes) = found
        .next()
        .unwrap_or_else(|| panic!("no {start}*{end}: {:?}", names()));
    assert!(
        found.next().is_none(),
        "several {start}*{end}: {:?}",
        names()
    );
    (path, std::str::from_utf8(bytes).unwrap())
}
