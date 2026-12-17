//! The folder with an app's databases, and the migrations that set them up. The
//! CLI uses this too, so nothing here can run app code.

mod folder;
mod migrations;

use rusqlite::Connection;
use rusqlite::config::DbConfig;

pub use folder::{Folder, Status};
pub use migrations::{Migration, check, new_name};

pub type Result<T> = std::result::Result<T, String>;

/// SQLite's own text includes the whole statement for some errors.
fn text(error: rusqlite::Error) -> String {
    match error {
        rusqlite::Error::SqlInputError { msg, .. } => msg,
        error => error.to_string(),
    }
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
    connection.pragma_update(None, "foreign_keys", true)
}
