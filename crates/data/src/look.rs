//! What somebody looks for in a table of the dashboard: a text anywhere in it, a
//! text in one column, an order and a page. Each source says what its columns
//! are, and only ever puts its own names into SQL.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use rusqlite::{Connection, ErrorCode};

use crate::{Result, text};

#[derive(Clone, Debug, Default)]
pub struct Look {
    /// In any column. Empty for all.
    pub text: String,
    /// What each named column must contain.
    pub columns: BTreeMap<String, String>,
    /// The column to order by, or the source's own order.
    pub sort: String,
    pub descending: bool,
    /// From 0.
    pub page: usize,
    /// Entries of a page.
    pub size: usize,
}

/// How long one search can take.
const TIME: Duration = Duration::from_secs(5);
/// Steps of SQLite between looks at the clock.
const STEPS: i32 = 1000;

/// Does `read`, and stops it when it takes too long, since a search can go
/// through everything.
pub(crate) fn within_time<T>(
    connection: &mut Connection,
    read: impl FnOnce(&Connection) -> rusqlite::Result<T>,
) -> Result<T> {
    let until = Instant::now() + TIME;
    connection
        .progress_handler(STEPS, Some(move || Instant::now() > until))
        .map_err(text)?;
    let found = read(connection);
    connection
        .progress_handler(STEPS, None::<fn() -> bool>)
        .map_err(text)?;
    found.map_err(|error| match error.sqlite_error_code() {
        Some(ErrorCode::OperationInterrupted) => TOO_LONG.to_string(),
        _ => text(error),
    })
}

/// What a search that was stopped says.
pub const TOO_LONG: &str = "the search took too long. Look for less, such as over a shorter time";
