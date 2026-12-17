//! The data folder. One server uses it at a time.

use std::fs::{DirBuilder, File, OpenOptions, TryLockError};
use std::io::ErrorKind;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use rusqlite::{Connection, OpenFlags};

use crate::database::{Database, Rights};
use crate::migrations::{self, Applied, Migration, Refused};
use crate::snapshots::{self, Snapshot};
use crate::{Result, set_up, text};

pub const APP: &str = "app.db";
/// A copy that becomes [`APP`] once it is complete.
pub const UNFINISHED: &str = "app.db.new";
const LOCK: &str = "lock";

pub struct Folder {
    pub(crate) path: PathBuf,
    /// For a project on the developer's computer, whose data can be deleted.
    is_development: bool,
    /// Nobody needs what is in it after a power cut.
    is_temporary: bool,
    /// Before migrations and every day.
    pub(crate) makes_snapshots: bool,
    /// Keeps other servers out for as long as it is open.
    lock: Mutex<Option<File>>,
}

/// What would happen at the next start.
pub struct Status {
    /// Names of the migrations that would run.
    pub pending: Vec<String>,
    /// Whether the version before this one still works after them.
    pub is_rollback_safe: bool,
    /// Whether there would be a snapshot before them.
    pub has_snapshot: bool,
    /// No app has used the folder yet.
    pub is_new: bool,
}

impl Folder {
    /// Touches nothing until there is something to store.
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            is_development: false,
            is_temporary: false,
            makes_snapshots: true,
            lock: Mutex::default(),
        }
    }

    pub fn for_development(path: impl Into<PathBuf>) -> Self {
        Self {
            is_development: true,
            makes_snapshots: false,
            ..Self::new(path)
        }
    }

    /// Faster, because writes do not wait for the disk.
    pub fn temporary(path: impl Into<PathBuf>) -> Self {
        Self {
            is_temporary: true,
            makes_snapshots: false,
            ..Self::new(path)
        }
    }

    /// For those who have backups of their own.
    pub fn without_snapshots(self) -> Self {
        Self {
            makes_snapshots: false,
            ..self
        }
    }

    /// Whether an app has stored something here.
    pub fn has_data(&self) -> bool {
        self.app().exists()
    }

    pub(crate) fn app(&self) -> PathBuf {
        self.path.join(APP)
    }

    pub(crate) fn problem(&self, error: impl std::fmt::Display) -> String {
        format!("the data folder {}: {error}", self.path.display())
    }

    fn create(&self) -> std::io::Result<()> {
        if self.path.is_dir() {
            return Ok(());
        }
        let mut folder = DirBuilder::new();
        folder.recursive(true).mode(0o700).create(&self.path)?;
        if let Some(parent) = self
            .path
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
        {
            File::open(parent)?.sync_all()?;
        }
        Ok(())
    }

    /// Does nothing if this process has it already.
    pub(crate) fn lock(&self) -> Result<()> {
        let mut held = self.lock.lock().unwrap();
        if held.is_some() {
            return Ok(());
        }
        let mut options = OpenOptions::new();
        options.write(true).create(true).truncate(false).mode(0o600);
        let lock = options.open(self.path.join(LOCK));
        let lock = lock.map_err(|error| self.problem(error))?;
        match lock.try_lock() {
            Ok(()) => *held = Some(lock),
            Err(TryLockError::WouldBlock) => {
                return Err(self.problem("another server is using it. Stop that one first"));
            }
            Err(TryLockError::Error(error)) => {
                let reason = format!("it cannot be locked: {error}. Is it on a network drive?");
                return Err(self.problem(reason));
            }
        }
        Ok(())
    }

    /// For writing. Must come after [`Self::lock`].
    fn connect(&self) -> Result<Connection> {
        // SQLite gives its other files the same permissions.
        let mut options = OpenOptions::new();
        options.write(true).create_new(true).mode(0o600);
        match options.open(self.app()) {
            Ok(_) => (File::open(&self.path).and_then(|folder| folder.sync_all()))
                .map_err(|error| self.problem(error))?,
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
            Err(error) => return Err(self.problem(error)),
        }
        let connect = || {
            let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
            let connection = Connection::open_with_flags(self.app(), flags)?;
            set_up(&connection)?;
            let mode = "PRAGMA journal_mode = WAL";
            let mode: String = connection.query_row(mode, [], |row| row.get(0))?;
            // Every finished write must survive a power cut. macOS needs to be
            // told twice.
            let synchronous = if self.is_temporary { "OFF" } else { "FULL" };
            connection.pragma_update(None, "synchronous", synchronous)?;
            connection.pragma_update(None, "fullfsync", !self.is_temporary)?;
            connection.pragma_update(None, "checkpoint_fullfsync", !self.is_temporary)?;
            Ok((connection, mode))
        };
        match connect() {
            Ok((connection, mode)) if mode == "wal" => Ok(connection),
            Ok(_) => {
                Err(self.problem("SQLite cannot share memory there. Is it on a network drive?"))
            }
            Err(error) => Err(self.database_problem(error)),
        }
    }

    /// For the queries of endpoints, each with its name and what it may use. Must
    /// come after [`Self::migrate`].
    pub fn open(&self, users: &[(&str, Option<&Rights>)]) -> Result<Database> {
        self.open_with(users, false)
    }

    /// Like [`Self::open`], with one more user after all others, who may use every
    /// table. For seed data and tests, never for a finished app.
    pub fn open_with_owner(&self, users: &[(&str, Option<&Rights>)]) -> Result<Database> {
        self.open_with(users, true)
    }

    fn open_with(&self, users: &[(&str, Option<&Rights>)], has_owner: bool) -> Result<Database> {
        self.create().map_err(|error| self.problem(error))?;
        self.lock()?;
        let mut connections = vec![self.connect()?];
        let processors = std::thread::available_parallelism().map_or(1, |count| count.get());
        for _ in 0..processors.clamp(2, 8) {
            let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
            let connection = Connection::open_with_flags(self.app(), flags)
                .and_then(|connection| set_up(&connection).map(|()| connection));
            connections.push(connection.map_err(|error| self.database_problem(error))?);
        }
        Database::start(connections, users, has_owner)
    }

    /// Gives a folder without data a copy of what is in this one: all of it, or
    /// nothing if this fails or is interrupted.
    pub fn copy_to(&self, other: &Self) -> Result<()> {
        other.create().map_err(|error| other.problem(error))?;
        other.lock()?;
        if other.has_data() {
            return Err(other.problem("there is data in it already"));
        }
        let unfinished = other.path.join(UNFINISHED);
        match std::fs::remove_file(&unfinished) {
            Err(error) if error.kind() != ErrorKind::NotFound => return Err(other.problem(error)),
            _ => {}
        }
        snapshots::copy(&self.app(), &unfinished)?;
        let finish = || {
            std::fs::rename(&unfinished, other.app())?;
            File::open(&other.path)?.sync_all()
        };
        finish().map_err(|error| other.problem(error))
    }

    fn database_problem(&self, error: rusqlite::Error) -> String {
        format!("{}: {}", self.app().display(), text(error))
    }

    /// Brings the database to the state that this version of the app needs, or
    /// leaves it as it is. Calls `say` with each step that it is about to do, and
    /// returns how many migrations ran.
    pub fn migrate(
        &self,
        migrations: &[Migration],
        version: &str,
        mut say: impl FnMut(&str),
    ) -> Result<usize> {
        // An older version without migrations must still look at what is there.
        if migrations.is_empty() && !self.app().exists() {
            return Ok(0);
        }
        self.create().map_err(|error| self.problem(error))?;
        self.lock()?;
        let connection = self.connect()?;
        let applied = migrations::applied(&connection).map_err(|e| self.database_problem(e))?;
        let pending = self.pending(migrations, &applied)?;
        if !pending.is_empty() {
            if self.makes_snapshots && !applied.is_empty() {
                say("making a snapshot");
                self.snapshot_before(version)?;
            }
            let before = |name: &str| say(&format!("running the migration {name}"));
            migrations::run(connection, pending, version, before)?;
        }
        Ok(pending.len())
    }

    fn pending<'a>(
        &self,
        migrations: &'a [Migration],
        applied: &[Applied],
    ) -> Result<&'a [Migration]> {
        migrations::pending(migrations, applied).map_err(|refused| {
            let Refused {
                problem,
                is_too_new,
            } = refused;
            if self.is_development {
                return format!("{problem}\nOr start over with a new database: script-server dev --reset");
            }
            if !is_too_new {
                return problem;
            }
            match self.find_snapshot_for(migrations) {
                Some(Snapshot { name, .. }) => format!(
                    "{problem}\nStart the newer version. Or go back to the data from before the change, and lose what was saved since: snapshot restore {name}"
                ),
                None => format!("{problem}\nStart the newer version"),
            }
        })
    }

    /// Changes nothing, and also works while a server uses the folder.
    pub fn status(&self, migrations: &[Migration]) -> Result<Status> {
        let mut folder: &Path = &self.path;
        while !folder.exists() {
            folder = match folder.parent() {
                Some(parent) if !parent.as_os_str().is_empty() => parent,
                _ => Path::new("."),
            };
        }
        // This file has no name.
        tempfile::tempfile_in(folder)
            .map_err(|error| self.problem(format!("cannot write to it: {error}")))?;
        let is_new = !self.app().exists();
        let applied = match is_new {
            true => Vec::new(),
            false => {
                let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
                Connection::open_with_flags(self.app(), flags)
                    .and_then(|connection| migrations::applied(&connection))
                    .map_err(|error| self.database_problem(error))?
            }
        };
        let pending = self.pending(migrations, &applied)?;
        let has_snapshot = self.makes_snapshots && !pending.is_empty() && !applied.is_empty();
        if has_snapshot {
            self.check_space()?;
        }
        Ok(Status {
            has_snapshot,
            pending: pending.iter().map(|one| one.name().into()).collect(),
            is_rollback_safe: pending.iter().all(Migration::is_rollback_safe),
            is_new,
        })
    }

    /// Deletes all data.
    pub fn reset(self) -> Result<()> {
        if !self.path.is_dir() {
            return Ok(());
        }
        self.lock()?;
        // Nothing else, in case somebody keeps other files there. The log goes
        // first: without its database it would be of no use.
        for end in ["-wal", "-shm", "", ".new"] {
            let file = self.path.join(format!("{APP}{end}"));
            match std::fs::remove_file(&file) {
                Err(error) if error.kind() != ErrorKind::NotFound => {
                    return Err(format!("{}: {error}", file.display()));
                }
                _ => {}
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use tempfile::TempDir;

    use super::*;

    fn one(name: &str, sql: &str) -> Migration {
        Migration::parse(name, sql.as_bytes()).unwrap()
    }

    const FIRST: &str = "20260101000000_first.sql";
    const SECOND: &str = "20260102000000_second.sql";
    const THIRD: &str = "20260103000000_third.sql";

    fn first() -> Migration {
        one(
            FIRST,
            "CREATE TABLE a (b TEXT) STRICT; INSERT INTO a VALUES ('x');",
        )
    }

    /// What `a` holds.
    fn rows(folder: &Folder) -> Vec<String> {
        let connection = Connection::open(folder.app()).unwrap();
        let mut query = connection.prepare("SELECT b FROM a ORDER BY b").unwrap();
        let rows = query.query_map([], |row| row.get(0)).unwrap();
        rows.map(|row| row.unwrap()).collect()
    }

    fn migrate(folder: &Folder, migrations: &[Migration]) -> crate::Result<usize> {
        folder.migrate(migrations, "1.0.0", |_| {})
    }

    #[test]
    fn migrations_run_once_and_files_are_private() {
        let parent = TempDir::new().unwrap();
        let folder = Folder::new(parent.path().join("deep/data"));
        assert_eq!(migrate(&folder, &[]), Ok(0));
        assert!(!folder.path.exists(), "nothing to store yet");

        let status = folder.status(&[first()]).unwrap();
        assert!(status.is_new && status.pending == [FIRST]);
        assert!(!parent.path().join("deep").exists(), "only looked");

        let mut names = Vec::new();
        let before = |name: &str| names.push(name.to_string());
        assert_eq!(folder.migrate(&[first()], "1.0.0", before), Ok(1));
        assert_eq!(names, [format!("running the migration {FIRST}")]);
        assert_eq!(migrate(&folder, &[first()]), Ok(0));
        assert_eq!(rows(&folder), ["x"]);
        assert!(folder.status(&[first()]).unwrap().pending.is_empty());

        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&folder.path), 0o700);
        let _open = folder.connect().unwrap();
        for file in std::fs::read_dir(&folder.path).unwrap() {
            let file = file.unwrap().path();
            assert_eq!(mode(&file), 0o600, "{}", file.display());
        }
    }

    #[test]
    fn a_failure_changes_nothing() {
        let parent = TempDir::new().unwrap();
        let folder = Folder::new(parent.path());
        migrate(&folder, &[first()]).unwrap();
        let second = one(SECOND, "INSERT INTO a VALUES ('y');");
        let third = one(THIRD, "DROP TABLE a;\n\nDROP TABLE b;");
        let problem = migrate(&folder, &[first(), second, third]).unwrap_err();
        assert!(
            problem.starts_with(&format!("migrations/{THIRD}:3:")),
            "{problem}"
        );
        assert!(problem.contains("no such table: b"), "{problem}");
        assert_eq!(rows(&folder), ["x"]);

        // Written again, it runs.
        let second = one(SECOND, "INSERT INTO a VALUES ('z');");
        assert_eq!(migrate(&folder, &[first(), second]), Ok(1));
        assert_eq!(rows(&folder), ["x", "z"]);
    }

    #[test]
    fn only_one_server_at_a_time() {
        let parent = TempDir::new().unwrap();
        let running = Folder::new(parent.path());
        migrate(&running, &[first()]).unwrap();
        let other = Folder::new(parent.path());
        let problem = migrate(&other, &[first()]).unwrap_err();
        assert!(problem.contains("another server is using it"), "{problem}");
        let problem = Folder::for_development(parent.path()).reset().unwrap_err();
        assert!(problem.contains("another server is using it"), "{problem}");

        // Looking is fine, also while the database is open.
        let _open = running.connect().unwrap();
        let second = one(SECOND, "-- rollback: safe\nDROP TABLE a;");
        let status = other.status(&[first(), second]).unwrap();
        assert!(status.is_rollback_safe && status.pending == [SECOND]);
        drop(running);
        assert_eq!(migrate(&other, &[first()]), Ok(0));
    }

    #[test]
    fn a_copy_is_complete_and_private() {
        let parent = TempDir::new().unwrap();
        let from = Folder::temporary(parent.path().join("from"));
        migrate(&from, &[first()]).unwrap();
        // What is only in the log so far must come along.
        let open = from.connect().unwrap();
        open.execute("INSERT INTO a VALUES ('y')", []).unwrap();
        let to = Folder::for_development(parent.path().join("to"));
        std::fs::create_dir(&to.path).unwrap();
        std::fs::write(to.path.join(UNFINISHED), "half of an earlier copy").unwrap();
        from.copy_to(&to).unwrap();
        assert_eq!(rows(&to), ["x", "y"]);
        assert_eq!(migrate(&to, &[first()]), Ok(0));
        open.execute("INSERT INTO a VALUES ('z')", []).unwrap();
        assert_eq!(rows(&to), ["x", "y"]);
        let mut names = Vec::new();
        for file in std::fs::read_dir(&to.path).unwrap() {
            let file = file.unwrap();
            assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o600);
            names.push(file.file_name().into_string().unwrap());
        }
        names.sort();
        assert_eq!(names, [APP, LOCK]);

        let problem = from.copy_to(&to).unwrap_err();
        assert!(problem.contains("data in it already"), "{problem}");
        assert_eq!(rows(&to), ["x", "y"]);
    }

    #[test]
    fn reset_deletes_only_data() {
        let parent = TempDir::new().unwrap();
        let folder = || Folder::for_development(parent.path().join("data"));
        folder().reset().unwrap();
        migrate(&folder(), &[first()]).unwrap();
        let own = parent.path().join("data/notes.txt");
        std::fs::write(&own, "mine").unwrap();
        let changed = one(FIRST, "CREATE TABLE a (b TEXT) STRICT;");
        let problem = migrate(&folder(), std::slice::from_ref(&changed)).unwrap_err();
        assert!(problem.contains("dev --reset"), "{problem}");
        folder().reset().unwrap();
        assert_eq!(migrate(&folder(), &[changed]), Ok(1));
        assert!(rows(&folder()).is_empty() && own.exists());
    }

    #[test]
    fn says_what_is_wrong_with_the_folder() {
        let parent = TempDir::new().unwrap();
        let file = parent.path().join("file");
        std::fs::write(&file, "x").unwrap();
        for path in [file.clone(), file.join("data")] {
            let problem = migrate(&Folder::new(&path), &[first()]).unwrap_err();
            let expected = format!("the data folder {}: ", path.display());
            assert!(problem.starts_with(&expected), "{problem}");
            assert!(Folder::new(&path).status(&[first()]).is_err());
        }
        std::fs::write(parent.path().join(APP), "x".repeat(5000)).unwrap();
        let problem = migrate(&Folder::new(parent.path()), &[first()]).unwrap_err();
        assert!(
            problem.contains("app.db: file is not a database"),
            "{problem}"
        );
    }
}
