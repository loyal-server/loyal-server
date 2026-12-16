//! Notices changes to a project by looking at its files several times a second.
//! Unlike the notifications of each operating system, this also works in
//! containers and on shared folders.

use std::collections::BTreeMap;
use std::fs::Metadata;
use std::hash::{DefaultHasher, Hasher};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

const PAUSE: Duration = Duration::from_millis(150);
/// Changes this close together belong to one save.
const SETTLE: Duration = Duration::from_millis(30);

/// Systems record the time of a change only this exactly, or better.
const CLOCK: Duration = Duration::from_millis(50);

#[derive(Clone)]
struct File {
    changed: Option<SystemTime>,
    /// Another change soon after the last one could have the same time. So the
    /// time proves nothing if the file was still new when it was read.
    was_new: bool,
    size: u64,
    content: u64,
}

/// The content of every file that matters at one moment.
#[derive(Clone, Default)]
pub struct Files(BTreeMap<PathBuf, File>);

impl Files {
    /// Leaves out packages, builds, hidden files other than `.env`, and the folder `except`.
    pub fn read(project: &Path, except: Option<&Path>, last: &Self) -> Self {
        let mut files = Self::default();
        files.add(project, project, except, last);
        files
    }

    /// Files can come and go while this runs, so errors count as absence.
    fn add(&mut self, project: &Path, folder: &Path, except: Option<&Path>, last: &Self) {
        for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            let (path, name) = (entry.path(), entry.file_name());
            let is_ours = folder == project && name == "dist";
            let is_hidden = name.as_encoded_bytes().starts_with(b".");
            let is_env = folder == project && name == crate::env::FILE;
            if is_ours || name == "node_modules" || (is_hidden && !is_env) {
                continue;
            }
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                if except != Some(path.as_path()) {
                    self.add(project, &path, except, last);
                }
            } else if let Ok(about) = std::fs::metadata(&path)
                && about.is_file()
            {
                let file = read(&path, &about, last.0.get(&path));
                self.0.extend(file.map(|file| (path, file)));
            }
        }
    }

    /// For a folder that is known only now.
    pub fn leave_out(&mut self, folder: &Path) {
        self.0.retain(|path, _| !path.starts_with(folder));
    }

    /// The files whose content differs. Writing the same content again, as many
    /// tools do, is no change.
    pub fn changed<'a>(&'a self, last: &'a Self) -> Vec<&'a Path> {
        let differs = |a: &Self, b: &Self, path: &PathBuf| {
            let content = |files: &Self| files.0.get(path).map(|file| file.content);
            content(a) != content(b)
        };
        let now = self.0.keys().filter(|path| differs(self, last, path));
        let gone = last.0.keys().filter(|path| !self.0.contains_key(*path));
        now.chain(gone).map(PathBuf::as_path).collect()
    }
}

fn read(path: &Path, about: &Metadata, last: Option<&File>) -> Option<File> {
    let (changed, size) = (about.modified().ok(), about.len());
    let is_same = |last: &&File| last.changed == changed && last.size == size && !last.was_new;
    if let Some(last) = last.filter(is_same) {
        return Some(last.clone());
    }
    let age = changed.and_then(|changed| SystemTime::now().duration_since(changed).ok());
    let mut hasher = DefaultHasher::new();
    hasher.write(&std::fs::read(path).ok()?);
    Some(File {
        changed,
        was_new: age.is_none_or(|age| age < CLOCK),
        size,
        content: hasher.finish(),
    })
}

/// Waits until something differs from `last`, and then until nothing more does.
pub async fn change(project: &Path, except: Option<&Path>, last: &Files) -> Files {
    let mut files = last.clone();
    loop {
        tokio::time::sleep(PAUSE).await;
        files = Files::read(project, except, &files);
        if files.changed(last).is_empty() {
            continue;
        }
        loop {
            tokio::time::sleep(SETTLE).await;
            let next = Files::read(project, except, &files);
            let is_settled = next.changed(&files).is_empty();
            files = next;
            if is_settled {
                break;
            }
        }
        // It may have been undone meanwhile.
        if !files.changed(last).is_empty() {
            return files;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_relevant_changes_count() {
        let folder = tempfile::tempdir().unwrap();
        let project = folder.path();
        let write = |name: &str, text: &str| {
            let path = project.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        let output = project.join("client/out");
        let read = |last: &Files| Files::read(project, Some(&output), last);
        let first = read(&Files::default());
        for name in [
            "node_modules/a/b.js",
            "dist/a",
            ".git/a",
            "lib/.env",
            "client/out/a",
        ] {
            write(name, "text");
        }
        assert!(read(&first).changed(&first).is_empty());

        write("lib/a.ts", "one");
        write("client/dist/b.ts", "one");
        let second = read(&first);
        assert_eq!(second.changed(&first).len(), 2);
        write("lib/a.ts", "one");
        let third = read(&second);
        assert!(third.changed(&second).is_empty());
        write("lib/a.ts", "two");
        assert_eq!(read(&third).changed(&third), [project.join("lib/a.ts")]);
        std::fs::remove_file(project.join("lib/a.ts")).unwrap();
        assert_eq!(read(&third).changed(&third), [project.join("lib/a.ts")]);
    }
}
