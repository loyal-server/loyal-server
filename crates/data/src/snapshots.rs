//! Copies of all databases, in a folder of their own for each moment. One is there
//! completely or not at all.

use std::fs::{DirBuilder, File, OpenOptions, Permissions};
use std::io::{ErrorKind, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use rusqlite::backup::{Backup, StepResult};
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};

use crate::folder::{APP, FILES, Folder, NEW, remove};
use crate::migrations::{self, Migration};
use crate::{Result, system, text};

const SNAPSHOTS: &str = "snapshots";
const ABOUT: &str = "about.json";
/// Not a snapshot yet, or no longer one.
const HIDDEN: &str = ".unfinished-";
const DAILY: &str = "daily-";
const BEFORE: &str = "before-";
/// How many of these are kept. Others are never deleted.
const KEPT: &[(&str, usize)] = &[(DAILY, 7), (BEFORE, 3)];
/// What must be left on the disk after a copy, since the app has to go on.
const SPACE: u64 = 64 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
struct About {
    /// In milliseconds since 1970, to have an order.
    created: i64,
}

#[derive(Debug, Clone)]
pub struct Snapshot {
    pub name: String,
    /// In milliseconds since 1970.
    pub created: i64,
    pub size: u64,
}

/// In milliseconds since 1970.
pub fn now() -> i64 {
    let time = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
    time.map_or(0, |time| time.as_millis() as i64)
}

/// In UTC. `format` is one of SQLite's.
fn show(time: i64, format: &str) -> Result<String> {
    let sql = "SELECT strftime(?, ?, 'unixepoch')";
    Connection::open_in_memory()
        .and_then(|connection| connection.query_row(sql, (format, time / 1000), |row| row.get(0)))
        .map_err(text)
}

impl Snapshot {
    /// Such as "2026-12-16 14:30 UTC".
    pub fn time(&self) -> Result<String> {
        show(self.created, "%Y-%m-%d %H:%M UTC")
    }
}

fn size(path: &Path) -> u64 {
    std::fs::metadata(path).map_or(0, |file| file.len())
}

fn sync(folder: &Path) -> std::io::Result<()> {
    File::open(folder)?.sync_all()
}

/// Writes a file that only we can read.
fn create(path: &Path) -> std::io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true).mode(0o600).open(path)
}

/// Copies databases while others can use them, each to a file that must not exist
/// yet. All are as they were at the start, less than a millisecond apart. The new
/// files need no others.
pub fn copy(files: &[(PathBuf, PathBuf)]) -> Result<()> {
    let in_file =
        |file: &Path, error: &dyn std::fmt::Display| format!("{}: {error}", file.display());
    let open = |from: &Path| {
        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let from = Connection::open_with_flags(from, flags)?;
        from.execute_batch("BEGIN")?;
        // Sees the same state from here on. Writers can go on meanwhile.
        let sql = "SELECT count(*) FROM sqlite_schema";
        from.query_row(sql, [], |row| row.get::<_, i64>(0))?;
        Ok(from)
    };
    let mut sources = Vec::new();
    for (from, _) in files {
        sources.push(open(from).map_err(|error| in_file(from, &text(error)))?);
    }
    for (source, (from, to)) in sources.iter().zip(files) {
        let file = create(to).map_err(|error| in_file(to, &error))?;
        let copy = || {
            let mut to = Connection::open(to)?;
            // All at once, at the end.
            to.pragma_update(None, "synchronous", "OFF")?;
            let result = Backup::new(source, &mut to)?.step(-1)?;
            let mode = "PRAGMA journal_mode = DELETE";
            to.query_row(mode, [], |_| Ok(()))?;
            Ok(result)
        };
        match copy() {
            Ok(StepResult::Done) => {}
            Ok(_) => return Err(in_file(from, &"the database is in use")),
            Err(error) => return Err(in_file(from, &text(error))),
        }
        file.sync_all().map_err(|error| in_file(to, &error))?;
    }
    Ok(())
}

/// `is_thorough` takes several times as long, and also compares indexes with their
/// tables.
fn check(database: &Path, is_thorough: bool) -> Result<()> {
    let sql = match is_thorough {
        true => "PRAGMA integrity_check(1)",
        false => "PRAGMA quick_check(1)",
    };
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let found = Connection::open_with_flags(database, flags)
        .and_then(|connection| connection.query_row(sql, [], |row| row.get::<_, String>(0)))
        .map_err(text);
    match found {
        Ok(found) if found == "ok" => Ok(()),
        Ok(problem) | Err(problem) => Err(format!("the database is damaged: {problem}")),
    }
}

impl Folder {
    fn snapshots_path(&self) -> PathBuf {
        self.path.join(SNAPSHOTS)
    }

    /// The newest first.
    pub fn snapshots(&self) -> Result<Vec<Snapshot>> {
        let entries = match std::fs::read_dir(self.snapshots_path()) {
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            entries => entries.map_err(|error| self.problem(error))?,
        };
        let mut found = Vec::new();
        for entry in entries {
            let path = entry.map_err(|error| self.problem(error))?.path();
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            let about = || serde_json::from_slice(&std::fs::read(path.join(ABOUT)).ok()?).ok();
            if name.starts_with('.') {
                continue;
            }
            // Anything else in there is not ours.
            if let Some(About { created }) = about() {
                found.push(Snapshot {
                    name: name.into(),
                    created,
                    size: FILES.iter().map(|file| size(&path.join(file))).sum(),
                });
            }
        }
        found.sort_by(|a, b| (b.created, &b.name).cmp(&(a.created, &a.name)));
        Ok(found)
    }

    /// Whether the disk has space for another copy.
    pub(crate) fn check_space(&self) -> Result<()> {
        let files = self.files().into_iter();
        let with_log = files.flat_map(|file| [file.to_string(), format!("{file}-wal")]);
        let needed = with_log
            .map(|file| size(&self.path.join(file)))
            .sum::<u64>()
            + SPACE;
        let disk = rustix::fs::statvfs(&self.path).map_err(|error| self.problem(error))?;
        let free = disk.f_bavail.saturating_mul(disk.f_frsize);
        match free >= needed {
            true => Ok(()),
            false => Err(self.problem(format!(
                "a snapshot needs {} MB of free space, and there are {}",
                needed.div_ceil(1 << 20),
                free >> 20
            ))),
        }
    }

    /// Replaces one of the same name.
    fn snapshot(&self, name: &str, fill: impl FnOnce(&Path) -> Result<()>) -> Result<()> {
        let parent = self.snapshots_path();
        let failed = |error: std::io::Error| self.problem(error);
        if !parent.is_dir() {
            match DirBuilder::new().mode(0o700).create(&parent) {
                Err(error) if error.kind() != ErrorKind::AlreadyExists => {
                    return Err(failed(error));
                }
                _ => sync(&self.path).map_err(failed)?,
            }
        }
        // Deleted again if anything fails.
        let unfinished = tempfile::Builder::new()
            .prefix(HIDDEN)
            .permissions(Permissions::from_mode(0o700))
            .tempdir_in(&parent)
            .map_err(failed)?;
        fill(unfinished.path())?;
        let about = serde_json::to_vec(&About { created: now() }).expect("is plain data");
        let finish = || {
            let mut file = create(&unfinished.path().join(ABOUT))?;
            file.write_all(&about)?;
            file.sync_all()?;
            sync(unfinished.path())?;
            let path = parent.join(name);
            if path.exists() {
                self.discard(name)?;
            }
            std::fs::rename(unfinished.path(), path)?;
            sync(&parent)
        };
        finish().map_err(failed)?;
        // It has another name now, so there is nothing to delete.
        let _ = unfinished.keep();
        Ok(())
    }

    /// Hides it first, so that there is never a part of one.
    fn discard(&self, name: &str) -> std::io::Result<()> {
        let parent = self.snapshots_path();
        let hidden = tempfile::Builder::new()
            .prefix(HIDDEN)
            .permissions(Permissions::from_mode(0o700))
            .tempdir_in(&parent)?;
        std::fs::rename(parent.join(name), hidden.path().join(name))
    }

    fn snapshot_now(&self, name: &str) -> Result<()> {
        let files = self.files();
        if files.is_empty() {
            return Err(self.problem("there is no data in it yet"));
        }
        self.check_is_whole()?;
        self.check_space()?;
        self.snapshot(name, |folder| {
            let files = files.iter();
            let files: Vec<_> = files
                .map(|file| (self.path.join(file), folder.join(file)))
                .collect();
            copy(&files)?;
            let mut copies = files.iter().map(|(_, copy)| copy);
            copies.try_for_each(|copy| check(copy, false).map_err(|error| self.problem(error)))
        })
    }

    /// With the time, such as "manual-20261216-143000".
    fn new_name(&self, kind: &str) -> Result<String> {
        let name = format!("{kind}-{}", show(now(), "%Y%m%d-%H%M%S")?);
        let parent = self.snapshots_path();
        let others = (2..).map(|number| format!("{name}-{number}"));
        let mut names = std::iter::once(name.clone()).chain(others);
        let free = names.find(|name| !parent.join(name).exists());
        Ok(free.expect("there is always another number"))
    }

    /// Returns its name. Also works while a server uses the folder.
    pub fn create_snapshot(&self) -> Result<String> {
        let name = self.new_name("manual")?;
        self.snapshot_now(&name)?;
        Ok(name)
    }

    /// Makes the one for today if it is missing, and deletes the oldest ones.
    /// Returns its name if it is new.
    pub fn snapshot_daily(&self) -> Result<Option<String>> {
        let name = format!("{DAILY}{}", show(now(), "%Y-%m-%d")?);
        if !self.makes_snapshots
            || self.files().is_empty()
            || self.snapshots_path().join(&name).exists()
        {
            return Ok(None);
        }
        self.snapshot_now(&name)?;
        self.tidy_up()?;
        Ok(Some(name))
    }

    /// For the version that is about to change the data. A server that starts again
    /// and again, because it fails, replaces its own.
    pub(crate) fn snapshot_before(&self, version: &str) -> Result<()> {
        self.snapshot_now(&format!("{BEFORE}{version}")).map_err(|problem| {
            format!(
                "nothing was changed, because there is no snapshot: {problem}\nTo start without one, set SNAPSHOTS=off"
            )
        })?;
        self.tidy_up()
    }

    fn tidy_up(&self) -> Result<()> {
        let all = self.snapshots()?;
        for (kind, most) in KEPT {
            let same = all.iter().filter(|one| one.name.starts_with(kind));
            for old in same.skip(*most) {
                self.discard(&old.name).map_err(|e| self.problem(e))?;
            }
        }
        // Left by a program that was killed. Another one can still be at work on a
        // newer one.
        let entries = std::fs::read_dir(self.snapshots_path())
            .into_iter()
            .flatten();
        for entry in entries.flatten() {
            let is_hidden = entry
                .file_name()
                .as_encoded_bytes()
                .starts_with(HIDDEN.as_bytes());
            let changed = entry.metadata().and_then(|about| about.modified()).ok();
            let age = changed
                .and_then(|time| time.elapsed().ok())
                .unwrap_or_default();
            if is_hidden && age > Duration::from_secs(24 * 60 * 60) {
                let _ = std::fs::remove_dir_all(entry.path());
            }
        }
        Ok(())
    }

    /// The newest one that a version with these migrations works with.
    pub(crate) fn find_snapshot_for(&self, migrations: &[Migration]) -> Option<Snapshot> {
        let mut all = self.snapshots().ok()?.into_iter();
        all.find(|one| self.check_version(&one.name, migrations).is_ok())
    }

    fn check_version(&self, name: &str, migrations: &[Migration]) -> Result<()> {
        let path = self.snapshots_path().join(name);
        for file in FILES.map(|file| path.join(file)) {
            if !file.exists() {
                continue;
            }
            if !file.ends_with(APP) {
                system::check_version(&file)?;
                continue;
            }
            let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
            let applied = Connection::open_with_flags(file, flags)
                .and_then(|connection| migrations::applied(&connection))
                .map_err(text)?;
            migrations::pending(migrations, &applied).map_err(|refused| refused.problem)?;
        }
        Ok(())
    }

    /// Checks that this version of the app could go on with a snapshot. Keeps
    /// servers out until the result is dropped, together with the folder.
    pub fn prepare_restore(&self, name: &str, migrations: &[Migration]) -> Result<Restore<'_>> {
        let all = self.snapshots()?;
        let Some(snapshot) = all.iter().find(|one| one.name == name) else {
            let names: Vec<_> = all.iter().map(|one| one.name.as_str()).collect();
            return Err(match names.is_empty() {
                true => self.problem("there are no snapshots in it"),
                false => format!(
                    "there is no snapshot \"{name}\". There are: {}",
                    names.join(", ")
                ),
            });
        };
        self.lock()?;
        let path = self.snapshots_path().join(name);
        let problem = |problem| format!("the snapshot {name} cannot be used: {problem}");
        let mut files = FILES.to_vec();
        files.retain(|file| path.join(file).exists());
        if files.is_empty() {
            return Err(problem("there is no database in it".into()));
        }
        for file in &files {
            check(&path.join(file), true).map_err(problem)?;
        }
        self.check_version(name, migrations).map_err(problem)?;
        Ok(Restore {
            folder: self,
            files,
            snapshot: snapshot.clone(),
        })
    }
}

pub struct Restore<'a> {
    folder: &'a Folder,
    files: Vec<&'static str>,
    pub snapshot: Snapshot,
}

impl Restore<'_> {
    /// Replaces all data. Returns the name of the snapshot with what was there
    /// before, if there was something.
    pub fn run(self) -> Result<Option<String>> {
        let Self {
            folder,
            files,
            snapshot,
        } = self;
        let failed = |error: std::io::Error| folder.problem(error);
        folder.check_space()?;
        let from = folder.snapshots_path().join(&snapshot.name);
        let mut copies = Vec::new();
        for file in &files {
            let new = folder.path.join(format!("{file}{NEW}"));
            remove(&new).map_err(failed)?;
            copies.push((from.join(file), new));
        }
        copy(&copies)?;
        // What somebody has ended since then must not come back.
        let mut new = copies.iter().map(|(_, new)| new);
        if let Some(system) = new.find(|new| !new.ends_with(format!("{APP}{NEW}"))) {
            system::revoke(system).map_err(|problem| folder.problem(problem))?;
        }

        let current = folder.files();
        let mut kept = None;
        if !current.is_empty() {
            let name = folder.new_name("replaced")?;
            if folder.snapshot_now(&name).is_err() {
                // It can be damaged, and that can be the reason for this. So its
                // files are kept as they are.
                folder.snapshot(&name, |to| {
                    let copy = |name: &str| -> std::io::Result<()> {
                        let mut to = create(&to.join(name))?;
                        std::io::copy(&mut File::open(folder.path.join(name))?, &mut to)?;
                        to.sync_all()
                    };
                    for file in current {
                        copy(file).map_err(failed)?;
                        let log = format!("{file}-wal");
                        if folder.path.join(&log).exists() {
                            copy(&log).map_err(failed)?;
                        }
                    }
                    Ok(())
                })?;
            }
            kept = Some(name);
        }
        folder.begin_restore(&files)?;
        Ok(kept)
    }
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;

    fn one(name: &str, sql: &str) -> Migration {
        Migration::parse(name, sql.as_bytes()).unwrap()
    }

    fn first() -> Migration {
        one(
            "20260101000000_first.sql",
            "CREATE TABLE a (b TEXT) STRICT;",
        )
    }

    fn second() -> Migration {
        one(
            "20260102000000_second.sql",
            "CREATE TABLE c (d TEXT) STRICT;",
        )
    }

    fn migrate(folder: &Folder, migrations: &[Migration], version: &str) -> Result<usize> {
        folder.migrate(migrations, version, |_| {})
    }

    fn start() -> (TempDir, Folder) {
        let parent = TempDir::new().unwrap();
        let folder = Folder::new(parent.path());
        migrate(&folder, &[first()], "1").unwrap();
        (parent, folder)
    }

    fn write(folder: &Folder, text: &str) -> Connection {
        let connection = Connection::open(folder.app()).unwrap();
        let sql = "INSERT INTO a VALUES (?)";
        connection.execute(sql, [text]).unwrap();
        connection
    }

    fn rows(database: &Path) -> Vec<String> {
        let connection = Connection::open(database).unwrap();
        let mut query = connection.prepare("SELECT b FROM a ORDER BY b").unwrap();
        let rows = query.query_map([], |row| row.get(0)).unwrap();
        rows.map(|row| row.unwrap()).collect()
    }

    fn names(folder: &Folder) -> Vec<String> {
        let all = folder.snapshots().unwrap();
        all.into_iter().map(|one| one.name).collect()
    }

    #[test]
    fn a_snapshot_can_be_made_at_any_time_and_restored() {
        let (_parent, folder) = start();
        assert!(names(&folder).is_empty());
        // This stays open, as in a server, so the rows are only in the log.
        let open = write(&folder, "x");
        let mut telemetry = folder.telemetry().unwrap();
        let line = |message: &str| crate::telemetry::NewLine {
            at_ms: 1,
            request: None,
            level: 1,
            endpoint: None,
            message: message.into(),
        };
        telemetry.write(&[], &[line("before")]).unwrap();
        let audit = folder.audit().unwrap();
        let entry = crate::audit::NewEntry {
            actor: crate::audit::Actor::Operator("rob".into()),
            action: "test",
            subject: None,
            detail: None,
            request: None,
        };
        audit.record(&entry, || Ok(())).unwrap();
        let admins = folder.admins().unwrap();
        // Another process has no lock.
        let name = Folder::new(&folder.path).create_snapshot().unwrap();
        let again = folder.create_snapshot().unwrap();
        assert_ne!(name, again);
        open.execute("INSERT INTO a VALUES ('y')", []).unwrap();
        telemetry.write(&[], &[line("after")]).unwrap();
        drop(telemetry);
        audit.record(&entry, || Ok(())).unwrap();
        drop(audit);
        let code = [7; 32];
        admins.invite("rob", None, &code, 1).unwrap();
        drop(admins);

        let path = folder.snapshots_path().join(&name);
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&folder.snapshots_path()), 0o700);
        assert_eq!(mode(&path), 0o700);
        let files: Vec<_> = std::fs::read_dir(&path)
            .unwrap()
            .map(|file| file.unwrap().path())
            .collect();
        assert_eq!(files.len(), 2, "{files:?}");
        files.iter().for_each(|file| assert_eq!(mode(file), 0o600));

        let other = Folder::new(&folder.path);
        let problem = other.prepare_restore(&name, &[first()]).err().unwrap();
        assert!(problem.contains("another server is using it"), "{problem}");
        drop(open);
        let kept = folder.prepare_restore(&name, &[first()]).unwrap();
        let kept = kept.run().unwrap().unwrap();
        assert_eq!(rows(&folder.app()), ["x"]);
        assert_eq!(migrate(&folder, &[first()], "1"), Ok(0));
        // And back again.
        let restore = folder.prepare_restore(&kept, &[first()]).unwrap();
        restore.run().unwrap();
        assert_eq!(rows(&folder.app()), ["x", "y"]);
        // Restores leave what happened as it was.
        let all = crate::telemetry::Filter {
            limit: 10,
            ..Default::default()
        };
        let found = folder
            .telemetry_reader()
            .unwrap()
            .unwrap()
            .recent(&all)
            .unwrap();
        assert_eq!(found.len(), 2);
        let all = crate::audit::Filter {
            limit: 10,
            ..Default::default()
        };
        let entries = folder.audit().unwrap().entries(&all).unwrap();
        let tests = entries.iter().filter(|one| one.action == "test");
        assert_eq!(tests.count(), 2);
        // And who can run the server.
        let invite = folder.admins().unwrap().invited(&[7; 32], 1).unwrap();
        assert_eq!(invite.unwrap().name.as_deref(), Some("rob"));

        for wrong in ["no", "", "..", "../snapshots"] {
            let problem = folder.prepare_restore(wrong, &[first()]).err().unwrap();
            assert!(problem.contains("there is no snapshot"), "{problem}");
        }
    }

    #[test]
    fn every_change_of_the_tables_has_one_before() {
        let (_parent, folder) = start();
        assert!(names(&folder).is_empty(), "there was nothing to lose");
        write(&folder, "x");
        let both = [first(), second()];
        let status = folder.status(&both).unwrap();
        assert!(status.has_snapshot);
        assert_eq!(migrate(&folder, &both, "2"), Ok(1));
        assert_eq!(names(&folder), ["before-2"]);
        assert_eq!(migrate(&folder, &both, "3"), Ok(0));
        assert_eq!(names(&folder), ["before-2"]);

        let problem = migrate(&folder, &[first()], "1").unwrap_err();
        assert!(problem.contains("snapshot restore before-2"), "{problem}");
        // It would not start with that one either.
        let other = one("20260101000000_other.sql", "CREATE TABLE z (b TEXT);");
        let problem = migrate(&folder, &[other], "1").unwrap_err();
        assert!(!problem.contains("snapshot"), "{problem}");
        let now = folder.create_snapshot().unwrap();
        let problem = folder.prepare_restore(&now, &[first()]).err().unwrap();
        assert!(problem.contains("cannot be used"), "{problem}");

        let restore = folder.prepare_restore("before-2", &[first()]).unwrap();
        restore.run().unwrap();
        assert_eq!(migrate(&folder, &[first()], "1"), Ok(0));
        // One that fails again and again keeps the others.
        write(&folder, "y");
        let broken = one("20260102000000_bad.sql", "DROP TABLE z;");
        for _ in 0..5 {
            assert!(migrate(&folder, &[first(), broken.clone()], "4").is_err());
        }
        let all = names(&folder);
        let before: Vec<_> = all.iter().filter(|name| name.starts_with(BEFORE)).collect();
        assert_eq!(before.len(), 2, "{all:?}");
        let path = folder.snapshots_path().join("before-4").join(APP);
        assert_eq!(rows(&path), ["x", "y"]);

        let off = Folder::new(&folder.path).without_snapshots();
        drop(folder);
        assert!(!off.status(&both).unwrap().has_snapshot);
        assert_eq!(migrate(&off, &both, "5"), Ok(1));
        assert_eq!(off.snapshot_daily(), Ok(None));
        assert_eq!(names(&off), all);
    }

    #[test]
    fn old_ones_are_deleted() {
        let (_parent, folder) = start();
        let add = |name: &str, created: i64| {
            let path = folder.snapshots_path().join(name);
            std::fs::create_dir_all(&path).unwrap();
            let about = serde_json::to_vec(&About { created }).unwrap();
            std::fs::write(path.join(ABOUT), about).unwrap();
        };
        for day in 1..=9 {
            add(&format!("daily-2020-01-0{day}"), day);
            add(&format!("before-{day}"), day);
            add(&format!("manual-{day}"), day);
            add(&format!("replaced-{day}"), day);
        }
        let old = folder.snapshots_path().join(format!("{HIDDEN}old"));
        let new = folder.snapshots_path().join(format!("{HIDDEN}new"));
        std::fs::create_dir(&new).unwrap();
        std::fs::create_dir(&old).unwrap();
        let time = SystemTime::now() - Duration::from_secs(2 * 24 * 60 * 60);
        File::open(&old).unwrap().set_modified(time).unwrap();
        std::fs::create_dir(folder.snapshots_path().join("notes")).unwrap();

        let name = folder.snapshot_daily().unwrap().unwrap();
        assert_eq!(folder.snapshot_daily(), Ok(None));
        let all = names(&folder);
        assert_eq!(all[0], name);
        let count = |kind: &str| all.iter().filter(|name| name.starts_with(kind)).count();
        assert_eq!((count(DAILY), count(BEFORE)), (7, 3));
        assert_eq!((count("manual-"), count("replaced-")), (9, 9));
        assert!(!all.contains(&"daily-2020-01-03".to_string()), "{all:?}");
        assert!(all.contains(&"before-7".to_string()), "{all:?}");
        assert!(new.exists() && !old.exists());
        assert!(folder.snapshots_path().join("notes").exists());
    }

    #[test]
    fn damaged_data_can_be_replaced_and_damaged_snapshots_cannot_be_used() {
        let (_parent, folder) = start();
        let long = "x".repeat(100_000);
        drop(write(&folder, &long));
        let name = folder.create_snapshot().unwrap();
        let damage = |path: &Path| {
            let mut bytes = std::fs::read(path).unwrap();
            bytes[4096..12_288].fill(0xff);
            std::fs::write(path, bytes).unwrap();
        };
        damage(&folder.app());
        let problem = folder.create_snapshot().unwrap_err();
        assert!(problem.contains("damaged"), "{problem}");
        assert_eq!(names(&folder), [name.as_str()]);

        let restore = folder.prepare_restore(&name, &[first()]).unwrap();
        let kept = restore.run().unwrap().unwrap();
        assert_eq!(rows(&folder.app()), [long.as_str()]);
        assert!(folder.snapshots_path().join(&kept).join(APP).exists());
        assert!(folder.prepare_restore(&kept, &[first()]).is_err());

        damage(&folder.snapshots_path().join(&name).join(APP));
        let problem = folder.prepare_restore(&name, &[first()]).err().unwrap();
        assert!(problem.contains("cannot be used"), "{problem}");
        assert_eq!(rows(&folder.app()), [long.as_str()]);
    }
    #[test]
    fn both_databases_belong_together() {
        let (_parent, folder) = start();
        let set = |folder: &Folder, value: &str| {
            let system = folder.system().unwrap();
            system.set("a", Some(value)).unwrap();
        };
        let value = |folder: &Folder| {
            let all = folder.settings().unwrap();
            all.first().map(|one| one.value.clone())
        };
        let none = folder.create_snapshot().unwrap();
        assert_eq!(value(&folder), None);
        assert_eq!(folder.files(), [APP]);
        drop(write(&folder, "x"));
        set(&folder, "1");
        let one = folder.create_snapshot().unwrap();
        drop(write(&folder, "y"));
        set(&folder, "2");
        let restore = folder.prepare_restore(&one, &[first()]).unwrap();
        let two = restore.run().unwrap().unwrap();
        assert_eq!(value(&folder).as_deref(), Some("1"));
        assert_eq!(rows(&folder.app()), ["x"]);
        // What was not there then is gone.
        let restore = folder.prepare_restore(&none, &[first()]).unwrap();
        restore.run().unwrap();
        assert_eq!(folder.files(), [APP]);
        assert!(rows(&folder.app()).is_empty());

        // Interrupted after any of its steps, the next server finishes it.
        let path = folder.path.clone();
        drop(folder);
        for done in 0..=FILES.len() {
            let folder = Folder::new(&path);
            drop(write(&folder, "old"));
            set(&folder, "0");
            for (index, file) in FILES.into_iter().enumerate() {
                let from = folder.snapshots_path().join(&two).join(file);
                let to = match index < done {
                    true => path.join(file),
                    false => path.join(format!("{file}{NEW}")),
                };
                std::fs::copy(from, to).unwrap();
            }
            let marker = serde_json::to_vec(&FILES).unwrap();
            std::fs::write(path.join("restoring"), marker).unwrap();
            for problem in [folder.create_snapshot().err(), folder.system().err()] {
                let problem = problem.unwrap();
                assert!(problem.contains("a restore was interrupted"), "{problem}");
            }
            assert_eq!(migrate(&folder, &[first()], "1"), Ok(0));
            assert_eq!(rows(&folder.app()), ["x", "y"], "{done}");
            assert_eq!(value(&folder).as_deref(), Some("2"), "{done}");
            assert!(folder.create_snapshot().is_ok());
        }
    }

    #[test]
    fn a_newer_system_database_is_refused() {
        let (_parent, folder) = start();
        drop(folder.system().unwrap());
        let connection = Connection::open(folder.path.join("system.db")).unwrap();
        connection.pragma_update(None, "user_version", 99).unwrap();
        drop(connection);
        let problem = folder.system().err().unwrap();
        assert!(problem.contains("newer version of the server"), "{problem}");
        let name = folder.create_snapshot().unwrap();
        let problem = folder.prepare_restore(&name, &[first()]).err().unwrap();
        assert!(problem.contains("newer version of the server"), "{problem}");
    }
}
