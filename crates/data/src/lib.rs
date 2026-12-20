//! The folder with an app's databases, and the migrations that set them up. The
//! CLI uses this too, so nothing here can run app code.

pub mod admins;
pub mod alerts;
pub mod audit;
mod browse;
mod database;
mod folder;
mod look;
pub mod metrics;
mod migrations;
mod snapshots;
mod system;
pub mod telemetry;
mod users;

use rusqlite::Connection;
use rusqlite::config::DbConfig;
use rusqlite::limits::Limit;

pub use browse::{Column, Ran, Table};
pub use database::{
    Database, Problem, Query, Rights, Transaction, Value as DatabaseValue, Want,
    starts_like_a_write as looks_like_a_write,
};
pub use folder::{ADMINS, ALERTS, AUDIT, Changes, Folder, METRICS, SYSTEM, Status, TELEMETRY};
pub use look::{Look, TOO_LONG};
pub use migrations::{Checked, Migration, check, new_name};
pub use snapshots::{Restore, Snapshot, now};
pub use system::{Stored, StoredTheme, System};
pub use users::ActiveSession;
pub use users::{
    AGENT_ACCESS, Agent, Code, Connected, ConnectedAgent, Exchanged, Grant, Issued, NewCode,
    NewGrant, NewPair, REFRESH_GRACE, Revoked, UserAgent,
};
pub use users::{
    Ends, Entering, Entry, Hash, LONGEST as LONGEST_SESSION, Linked, Listed, NewIdentity,
    NewPasskey, NewSession, NewToken, Passkey, Session, State, StoredPasskey, Token, User, Users,
    Wanted, normalize as normalize_email,
};

pub type Result<T> = std::result::Result<T, String>;

/// SQLite's own text includes the whole statement for some errors.
fn text(error: rusqlite::Error) -> String {
    match error {
        rusqlite::Error::SqlInputError { msg, .. } => msg,
        error => error.to_string(),
    }
}

/// Brings a file that several processes write up to date, one step at a time.
/// `user_version` counts the steps done.
fn apply_steps(connection: &Connection, steps: &[&str]) -> Result<()> {
    let version: i64 = connection
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .map_err(text)?;
    if !(0..=steps.len() as i64).contains(&version) {
        return Err("it is from a newer version of the server. Start that one".into());
    }
    for (done, step) in steps.iter().enumerate().skip(version as usize) {
        let next = done + 1;
        // Another process may do the same at the same time.
        let step = format!("BEGIN IMMEDIATE; {step} PRAGMA user_version = {next}; COMMIT;");
        if let Err(error) = connection.execute_batch(&step) {
            let _ = connection.execute_batch("ROLLBACK");
            let now: i64 = connection
                .query_row("PRAGMA user_version", [], |row| row.get(0))
                .map_err(text)?;
            if now <= done as i64 {
                return Err(text(error));
            }
        }
    }
    Ok(())
}

/// What every connection has, also the ones that only check something.
fn set_up(connection: &Connection) -> rusqlite::Result<()> {
    for (setting, is_on) in [
        // Some features have tables of their own, which only they may change.
        (DbConfig::SQLITE_DBCONFIG_DEFENSIVE, true),
        // Otherwise "name" is a text if there is no column with this name.
        (DbConfig::SQLITE_DBCONFIG_DQS_DDL, false),
        (DbConfig::SQLITE_DBCONFIG_DQS_DML, false),
        (DbConfig::SQLITE_DBCONFIG_TRUSTED_SCHEMA, false),
    ] {
        connection.set_db_config(setting, is_on)?;
    }
    // Against queries made to use up memory or to reach rare parts of SQLite. They
    // are the same everywhere, so that a migration cannot make what others cannot
    // read.
    for (limit, most) in [
        (Limit::SQLITE_LIMIT_LENGTH, 8 * 1024 * 1024),
        (Limit::SQLITE_LIMIT_SQL_LENGTH, 1024 * 1024),
        (Limit::SQLITE_LIMIT_EXPR_DEPTH, 200),
        (Limit::SQLITE_LIMIT_COMPOUND_SELECT, 100),
        (Limit::SQLITE_LIMIT_VDBE_OP, 1_000_000),
        (Limit::SQLITE_LIMIT_ATTACHED, 0),
        (Limit::SQLITE_LIMIT_LIKE_PATTERN_LENGTH, 1000),
        (Limit::SQLITE_LIMIT_VARIABLE_NUMBER, 10_000),
        (Limit::SQLITE_LIMIT_TRIGGER_DEPTH, 50),
        (Limit::SQLITE_LIMIT_WORKER_THREADS, 0),
    ] {
        connection.set_limit(limit, most)?;
    }
    // In kB.
    connection.pragma_update(None, "cache_size", -8000)?;
    connection.pragma_update(None, "foreign_keys", true)
}
