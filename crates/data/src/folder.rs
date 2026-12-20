//! The data folder. One server uses it at a time.

use std::fs::{DirBuilder, File, OpenOptions, TryLockError};
use std::io::{ErrorKind, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use rusqlite::{Connection, OpenFlags};

use crate::admins::Admins;
use crate::alerts::Alerts;
use crate::audit::{Actor, Audit, NewEntry, operator};
use crate::database::{Database, Rights};
use crate::metrics::Metrics;
use crate::migrations::{self, Applied, Migration, Refused};
use crate::snapshots::{self, Snapshot};
use crate::system::{self, Stored, StoredTheme, System};
use crate::telemetry::{Reader, Telemetry};
use crate::users::Users;
use crate::{Result, set_up, text};

pub const APP: &str = "app.db";
/// The server's own.
pub const SYSTEM: &str = "system.db";
/// What happened, which snapshots and restores leave alone.
pub const TELEMETRY: &str = "telemetry.db";
/// Who changed what, which snapshots and restores leave alone too.
pub const AUDIT: &str = "audit.db";
/// Admins of the dashboard, which snapshots and restores leave alone too.
pub const ADMINS: &str = "admin.db";
pub const ALERTS: &str = "alerts.db";
pub const METRICS: &str = "metrics.db";
/// In the order in which they are copied. What the app stores can refer to
/// something in the other, so that must be the later state.
pub const FILES: [&str; 2] = [APP, SYSTEM];
/// Follows the name of a copy that will take its place once it is complete.
pub const NEW: &str = ".new";
/// Is there while a restore puts all files in place, and names them.
const RESTORING: &str = "restoring";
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
    /// Whether the server's own database would change, which older servers do not
    /// work with.
    pub updates_server: bool,
    /// No app has used the folder yet.
    pub is_new: bool,
}

/// It may be gone already.
pub fn remove(file: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(file) {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

pub struct Changes {
    folder: Folder,
    /// Once the file is there, and its state at the last look.
    system: Option<(System, i64)>,
}

impl Changes {
    /// All that is stored, if something may have changed since the last time.
    /// Otherwise this costs almost nothing. Makes no file.
    pub fn look(&mut self) -> Result<Option<Vec<Stored>>> {
        let Some((system, last)) = &mut self.system else {
            if !self.folder.path.join(SYSTEM).exists() {
                return Ok(None);
            }
            let system = self.folder.system()?;
            // First, so that nothing after it is missed.
            let state = system.state()?;
            let stored = system.settings()?;
            self.system = Some((system, state));
            return Ok(Some(stored));
        };
        let state = system.state()?;
        if state == *last {
            return Ok(None);
        }
        let stored = system.settings()?;
        *last = state;
        Ok(Some(stored))
    }
}

pub struct ThemeChanges {
    folder: Folder,
    /// Once the file is there, with its state and the theme's revision at the
    /// last look.
    system: Option<(System, i64, i64)>,
}

impl ThemeChanges {
    /// The theme, if it may have changed since the last time. Makes no file.
    pub fn look(&mut self) -> Result<Option<StoredTheme>> {
        let Some((system, state, revision)) = &mut self.system else {
            if !self.folder.path.join(SYSTEM).exists() || self.folder.has_outdated_system()? {
                return Ok(None);
            }
            let system = self.folder.system()?;
            // First, so that nothing after it is missed.
            let state = system.state()?;
            let revision = system.theme_revision()?;
            let theme = system.theme()?;
            self.system = Some((system, state, revision));
            return Ok(Some(theme));
        };
        let new_state = system.state()?;
        if new_state == *state {
            return Ok(None);
        }
        // Sessions change the same file often, so look at little first.
        let new_revision = system.theme_revision()?;
        let theme = match new_revision == *revision {
            true => None,
            false => Some(system.theme()?),
        };
        (*state, *revision) = (new_state, new_revision);
        Ok(theme)
    }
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

    pub fn path(&self) -> &Path {
        &self.path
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

    /// The bytes that the databases take, without snapshots. Only asks the system,
    /// and opens no file.
    pub fn size(&self) -> u64 {
        let files = FILES
            .into_iter()
            .chain([TELEMETRY, AUDIT, ADMINS, ALERTS, METRICS]);
        let paths =
            files.flat_map(|file| ["", "-wal"].map(|end| self.path.join(format!("{file}{end}"))));
        paths
            .filter_map(|path| std::fs::metadata(path).ok())
            .map(|file| file.len())
            .sum()
    }

    /// Whether the file `name` is here, such as [`AUDIT`].
    pub fn has(&self, name: &str) -> bool {
        self.path.join(name).exists()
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

    /// The databases that are there.
    pub(crate) fn files(&self) -> Vec<&'static str> {
        let files = FILES.into_iter();
        files.filter(|file| self.path.join(file).exists()).collect()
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

    /// Does nothing if this process has it already. Also finishes what a restore
    /// could not.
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
        self.finish_restore()
    }

    /// Puts the files in place that are named `.new`, and deletes databases that are
    /// not in `names`. From here on, this is certain to happen.
    pub(crate) fn begin_restore(&self, names: &[&str]) -> Result<()> {
        let begin = || {
            let path = self.path.join(RESTORING);
            let unfinished = self.path.join(format!("{RESTORING}{NEW}"));
            let mut file = File::create(&unfinished)?;
            file.write_all(&serde_json::to_vec(names)?)?;
            file.sync_all()?;
            self.sync()?;
            std::fs::rename(unfinished, path)?;
            self.sync()
        };
        begin().map_err(|error| self.problem(error))?;
        self.finish_restore()
    }

    /// Can be interrupted at any point and start again.
    fn finish_restore(&self) -> Result<()> {
        let path = self.path.join(RESTORING);
        let names = match std::fs::read(&path) {
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
            names => names.map_err(|error| self.problem(error))?,
        };
        let finish = || {
            let names: Vec<String> = serde_json::from_slice(&names)?;
            for file in FILES {
                let new = self.path.join(format!("{file}{NEW}"));
                let is_wanted = names.iter().any(|name| name == file);
                if is_wanted && !new.exists() {
                    // It is in place already.
                    continue;
                }
                // They belong to the old one.
                remove(&self.path.join(format!("{file}-wal")))?;
                remove(&self.path.join(format!("{file}-shm")))?;
                match is_wanted {
                    true => std::fs::rename(new, self.path.join(file))?,
                    false => remove(&self.path.join(file))?,
                }
            }
            self.sync()?;
            std::fs::remove_file(&path)?;
            self.sync()
        };
        finish().map_err(|error: std::io::Error| self.problem(error))
    }

    /// For what works without the lock.
    pub(crate) fn check_is_whole(&self) -> Result<()> {
        match self.path.join(RESTORING).exists() {
            false => Ok(()),
            true => Err(self.problem("a restore was interrupted. Start the app to finish it")),
        }
    }

    pub(crate) fn sync(&self) -> std::io::Result<()> {
        File::open(&self.path)?.sync_all()
    }

    /// The server's own database, which is made if it is not there. Does not need
    /// the lock, since operators can change settings while the server runs.
    pub fn system(&self) -> Result<System> {
        self.create().map_err(|error| self.problem(error))?;
        self.check_is_whole()?;
        let problem = |problem| format!("{}: {problem}", self.path.join(SYSTEM).display());
        System::new(self.connect_to(SYSTEM)?).map_err(problem)
    }

    /// Also makes the database if it is not there, and does not need the lock.
    pub fn users(&self) -> Result<Users> {
        self.create().map_err(|error| self.problem(error))?;
        self.check_is_whole()?;
        let problem = |problem| format!("{}: {problem}", self.path.join(SYSTEM).display());
        let writer = self.connect_to(SYSTEM)?;
        if system::prepare(&writer).map_err(problem)? {
            let reason =
                "it is from an older version of the server. Start the app with this version first";
            return Err(problem(reason.into()));
        }
        Ok(Users::new(self.connect_to(SYSTEM)?, writer))
    }

    /// Whether the server's own database must change for this version.
    fn has_outdated_system(&self) -> Result<bool> {
        let path = self.path.join(SYSTEM);
        if !path.exists() {
            return Ok(false);
        }
        system::check_version(&path).map_err(|problem| format!("{}: {problem}", path.display()))
    }

    /// What is stored for settings and features. Makes nothing.
    pub fn settings(&self) -> Result<Vec<Stored>> {
        match self.path.join(SYSTEM).exists() {
            true => self.system()?.settings(),
            false => Ok(Vec::new()),
        }
    }

    /// What is stored for the theme. Makes nothing.
    pub fn theme(&self) -> Result<StoredTheme> {
        // An older database has no theme yet.
        match self.path.join(SYSTEM).exists() && !self.has_outdated_system()? {
            true => self.system()?.theme(),
            false => Ok(StoredTheme::default()),
        }
    }

    pub fn set_theme(&self, theme: &StoredTheme) -> Result<()> {
        if self.has_outdated_system()? {
            let reason =
                "it is from an older version of the server. Start the app with this version first";
            return Err(format!("{}: {reason}", self.path.join(SYSTEM).display()));
        }
        self.system()?.set_theme(theme)
    }

    /// Follows what is stored for the theme, also by other processes.
    pub fn theme_changes(&self) -> ThemeChanges {
        ThemeChanges {
            folder: Self::new(&self.path),
            system: None,
        }
    }

    /// For the one process that writes it, the server. Writes do not wait for the
    /// disk: after a power cut, the last moments may be missing.
    pub fn telemetry(&self) -> Result<Telemetry> {
        self.create().map_err(|error| self.problem(error))?;
        let path = self.path.join(TELEMETRY);
        let problem = |problem| format!("{}: {problem}", path.display());
        let connection = self.connect_to(TELEMETRY)?;
        let fast = || {
            connection.pragma_update(None, "synchronous", "NORMAL")?;
            connection.pragma_update(None, "fullfsync", false)?;
            connection.pragma_update(None, "checkpoint_fullfsync", false)
        };
        fast().map_err(|error| problem(text(error)))?;
        Telemetry::new(connection).map_err(problem)
    }

    /// Who changed what. Made if it is not there, and does not need the lock, since
    /// the operator's commands write to it while the server runs.
    pub fn audit(&self) -> Result<Audit> {
        self.create().map_err(|error| self.problem(error))?;
        self.check_is_whole()?;
        let problem = |problem| format!("{}: {problem}", self.path.join(AUDIT).display());
        Audit::new(self.connect_to(AUDIT)?).map_err(problem)
    }

    /// Admins of the dashboard. Made if it is not there, and does not need the
    /// lock, since the operator's commands change it while the server runs.
    pub fn admins(&self) -> Result<Admins> {
        self.create().map_err(|error| self.problem(error))?;
        self.check_is_whole()?;
        let problem = |problem| format!("{}: {problem}", self.path.join(ADMINS).display());
        Admins::new(self.connect_to(ADMINS)?).map_err(problem)
    }

    /// Also makes the database if it is not there, and does not need the lock.
    pub fn metrics(&self) -> Result<Metrics> {
        self.create().map_err(|error| self.problem(error))?;
        self.check_is_whole()?;
        let problem = |problem| format!("{}: {problem}", self.path.join(METRICS).display());
        Metrics::new(self.connect_to(METRICS)?).map_err(problem)
    }

    /// Also makes the database if it is not there, and does not need the lock.
    pub fn alerts(&self) -> Result<Alerts> {
        self.create().map_err(|error| self.problem(error))?;
        self.check_is_whole()?;
        let problem = |problem| format!("{}: {problem}", self.path.join(ALERTS).display());
        Alerts::new(self.connect_to(ALERTS)?).map_err(problem)
    }

    /// `None` if nothing was recorded yet. Works while the server writes.
    pub fn telemetry_reader(&self) -> Result<Option<Reader>> {
        let path = self.path.join(TELEMETRY);
        if !path.exists() {
            return Ok(None);
        }
        let problem = |problem| format!("{}: {problem}", path.display());
        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let connection = Connection::open_with_flags(&path, flags)
            .and_then(|connection| set_up(&connection).map(|()| connection))
            .map_err(|error| problem(text(error)))?;
        Reader::new(connection).map(Some).map_err(problem)
    }

    /// Follows what is stored for settings and features, also by other processes.
    pub fn changes(&self) -> Changes {
        Changes {
            folder: Self::new(&self.path),
            system: None,
        }
    }

    /// The app's database, for writing. Must come after [`Self::lock`].
    fn connect(&self) -> Result<Connection> {
        self.connect_to(APP)
    }

    fn connect_to(&self, name: &str) -> Result<Connection> {
        let path = self.path.join(name);
        // SQLite gives its other files the same permissions.
        let mut options = OpenOptions::new();
        options.write(true).create_new(true).mode(0o600);
        match options.open(&path) {
            Ok(_) => self.sync().map_err(|error| self.problem(error))?,
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
            Err(error) => return Err(self.problem(error)),
        }
        let connect = || {
            let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
            let connection = Connection::open_with_flags(&path, flags)?;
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
            Err(error) => Err(format!("{}: {}", path.display(), text(error))),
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
        let unfinished = other.path.join(format!("{APP}{NEW}"));
        remove(&unfinished).map_err(|error| other.problem(error))?;
        snapshots::copy(&[(self.app(), unfinished.clone())])?;
        let finish = || {
            std::fs::rename(&unfinished, other.app())?;
            other.sync()
        };
        finish().map_err(|error| other.problem(error))
    }

    pub(crate) fn database_problem(&self, error: rusqlite::Error) -> String {
        format!("{}: {}", self.app().display(), text(error))
    }

    /// Keeps other servers out, and finishes what a restore could not.
    pub fn claim(&self) -> Result<()> {
        self.create().map_err(|error| self.problem(error))?;
        self.lock()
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
        if migrations.is_empty() && self.files().is_empty() && self.check_is_whole().is_ok() {
            return Ok(0);
        }
        self.claim()?;
        let is_outdated = self
            .has_outdated_system()
            .map_err(|problem| self.advise(problem, migrations))?;
        // An older version without migrations must still look at what is there.
        let connection = match migrations.is_empty() && !self.app().exists() {
            true => None,
            false => Some(self.connect()?),
        };
        let applied = connection.as_ref().map(migrations::applied).transpose();
        let applied = applied.map_err(|e| self.database_problem(e))?;
        let applied = applied.unwrap_or_default();
        let pending = self.pending(migrations, &applied)?;
        let changes_data = !pending.is_empty() && !applied.is_empty();
        let change = || {
            if self.makes_snapshots && (changes_data || is_outdated) {
                say("making a snapshot");
                self.snapshot_before(version)?;
            }
            if let Some(connection) = connection.filter(|_| !pending.is_empty()) {
                let before = |name: &str| say(&format!("running the migration {name}"));
                migrations::run(connection, pending, version, before)?;
            }
            if is_outdated {
                say("updating the server's own database");
                system::update(&self.connect_to(SYSTEM)?)?;
            }
            Ok(pending.len())
        };
        // Data that nobody keeps needs no record.
        if (pending.is_empty() && !is_outdated) || self.is_development || self.is_temporary {
            return change();
        }
        let mut names: Vec<_> = pending.iter().map(|one| one.name().to_string()).collect();
        if is_outdated {
            names.push("the server's own database".into());
        }
        let entry = NewEntry {
            actor: Actor::Operator(operator()),
            action: "migrations.run",
            subject: Some(format!("version {version}")),
            detail: Some(names.join(", ")),
            request: None,
        };
        self.audit()?.record(&entry, change)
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
                return format!(
                    "{problem}\nOr start over with a new database: loyal-server dev --reset"
                );
            }
            if !is_too_new {
                return problem;
            }
            self.advise(problem, migrations)
        })
    }

    /// For data that is too new.
    fn advise(&self, problem: String, migrations: &[Migration]) -> String {
        match self.find_snapshot_for(migrations) {
            Some(Snapshot { name, .. }) => format!(
                "{problem}\nStart the newer version. Or go back to the data from before the change, and lose what was saved since: snapshot restore {name}"
            ),
            None => format!("{problem}\nStart the newer version"),
        }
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
        self.check_is_whole()?;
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
        let updates_server = self
            .has_outdated_system()
            .map_err(|problem| self.advise(problem, migrations))?;
        let changes_data = !pending.is_empty() && !applied.is_empty();
        let has_snapshot = self.makes_snapshots && (changes_data || updates_server);
        if has_snapshot {
            self.check_space()?;
        }
        Ok(Status {
            has_snapshot,
            updates_server,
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
        for file in FILES
            .into_iter()
            .chain([TELEMETRY, AUDIT, ADMINS, ALERTS, METRICS])
        {
            for end in ["-wal", "-shm", "", NEW] {
                let path = self.path.join(format!("{file}{end}"));
                remove(&path).map_err(|error| format!("{}: {error}", path.display()))?;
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
        std::fs::write(to.path.join("app.db.new"), "half of an earlier copy").unwrap();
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
