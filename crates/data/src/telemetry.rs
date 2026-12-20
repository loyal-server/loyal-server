//! What happened while the app ran: one row per request, and the log lines tied
//! to it. Nothing the app needs is here, so the file can be deleted, snapshots
//! leave it out, and restores do not change it.
//!
//! IDs of requests and lines grow with time: the milliseconds since 1970, moved
//! up by 20 bits. Rows are stored in the order of time, which makes writing,
//! finding recent ones and deleting old ones fast.

use rusqlite::limits::Limit;
use rusqlite::{Connection, OptionalExtension, params, params_from_iter};

use crate::{Look, Result, text};

/// Bits below the time in milliseconds.
pub const TIME_SHIFT: u32 = 20;
/// Longer lines are cut, so that one call cannot fill the file.
pub const LONGEST_LINE: usize = 16 * 1024;
/// The name under which the app's pages that browsers loaded are counted, apart
/// from its other files. No path is called this, since paths start with "/".
pub const PAGE_VIEWS: &str = "views";
/// Longer names, such as a path somebody made up, are cut.
pub const LONGEST_NAME: usize = 200;

/// Each brings the tables to the next version. A file of a newer version is not
/// used: deleting it loses nothing.
const STEPS: [&str; 3] = [TABLES, MINUTES, GRANTS];
const VERSION: i64 = STEPS.len() as i64;
/// How long summaries per minute are kept, at least.
pub const SUMMARY_DAYS: i64 = 90;
const TABLES: &str = "
    -- kind: 0 for an endpoint, 1 for a file of the site, 2 for a page of our own,
    -- such as signing in. way: 0 for a browser, 1 for a token. Times in µs.
    CREATE TABLE requests (
        id INTEGER PRIMARY KEY,
        kind INTEGER NOT NULL,
        name TEXT NOT NULL,
        method TEXT NOT NULL,
        status INTEGER NOT NULL,
        error TEXT,
        took INTEGER NOT NULL,
        queued INTEGER,
        writing INTEGER,
        memory INTEGER,
        bytes_in INTEGER,
        bytes_out INTEGER,
        user TEXT,
        way INTEGER,
        proxy_id TEXT
    ) STRICT;
    CREATE INDEX requests_by_name ON requests (name, id);
    -- level: 0 debug, 1 info, 2 warn, 3 error.
    CREATE TABLE lines (
        id INTEGER PRIMARY KEY,
        request INTEGER,
        level INTEGER NOT NULL,
        endpoint TEXT,
        message TEXT NOT NULL
    ) STRICT;
    CREATE INDEX lines_of_request ON lines (request) WHERE request IS NOT NULL;
    -- Entries that could not be stored, per minute since 1970.
    CREATE TABLE dropped (
        minute INTEGER PRIMARY KEY,
        count INTEGER NOT NULL
    ) STRICT;";
const MINUTES: &str = "
    -- For each minute, kind and name. Files are counted together, with the name ''.
    -- errors have a status of 500 or more, refused one of 400 to 499. took is a
    -- histogram, as Times writes it. queued and writing are sums in µs, memory
    -- the most bytes.
    CREATE TABLE minutes (
        minute INTEGER NOT NULL,
        kind INTEGER NOT NULL,
        name TEXT NOT NULL,
        calls INTEGER NOT NULL,
        errors INTEGER NOT NULL,
        refused INTEGER NOT NULL,
        limited INTEGER NOT NULL,
        took TEXT NOT NULL,
        queued INTEGER NOT NULL,
        writing INTEGER NOT NULL,
        memory INTEGER NOT NULL,
        PRIMARY KEY (minute, kind, name)
    ) STRICT, WITHOUT ROWID;";

const GRANTS: &str = "
    -- way 2 is the admin dashboard, and 3 an agent, which acts with a grant.
    ALTER TABLE requests ADD COLUMN grant_id TEXT;
    CREATE INDEX requests_of_grant ON requests (grant_id, id) WHERE grant_id IS NOT NULL;";

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Endpoint,
    File,
    Page,
}

impl Kind {
    fn number(self) -> i64 {
        self as i64
    }

    fn of(number: i64) -> Self {
        match number {
            0 => Kind::Endpoint,
            1 => Kind::File,
            _ => Kind::Page,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Way {
    Browser,
    Token,
    /// From the admin dashboard. Stored as 2.
    Admin,
    /// Stored as 3.
    Agent,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Request {
    pub id: i64,
    pub kind: Kind,
    /// An endpoint's name, or a path without its query.
    pub name: String,
    pub method: String,
    pub status: u16,
    /// The code in the error's JSON.
    pub error: Option<String>,
    pub took_us: i64,
    pub queued_us: Option<i64>,
    pub writing_us: Option<i64>,
    pub memory: Option<i64>,
    pub bytes_in: Option<i64>,
    pub bytes_out: Option<i64>,
    pub user: Option<String>,
    pub way: Option<Way>,
    /// What a trusted proxy calls it.
    pub proxy_id: Option<String>,
    /// The grant with which an agent called.
    pub grant: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct NewLine {
    pub at_ms: i64,
    pub request: Option<i64>,
    pub level: u8,
    pub endpoint: Option<String>,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub id: i64,
    pub request: Option<i64>,
    pub level: u8,
    pub endpoint: Option<String>,
    pub message: String,
}

/// The first `most` bytes, at a character's start.
pub fn cut(text: &str, most: usize) -> &str {
    if text.len() <= most {
        return text;
    }
    let mut end = most;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// When something with this ID happened, in milliseconds since 1970.
pub fn time_of(id: i64) -> i64 {
    id >> TIME_SHIFT
}

/// The writer. Only one process writes.
pub struct Telemetry {
    connection: Connection,
    last_line: i64,
}

pub(crate) fn prepare(connection: &Connection) -> Result<()> {
    let version: i64 = connection
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .map_err(text)?;
    if !(0..=VERSION).contains(&version) {
        return Err(
            "it is from a newer version of the server. Delete it to start a new one".into(),
        );
    }
    if version == 0 {
        // So that deleting gives space back. The file has its first page
        // already, for the journal mode, and only VACUUM changes this.
        // VACUUM attaches a database of its own.
        let attached = Limit::SQLITE_LIMIT_ATTACHED;
        let before = connection.set_limit(attached, 1).map_err(text)?;
        let vacuum = connection.execute_batch("PRAGMA auto_vacuum = INCREMENTAL; VACUUM;");
        connection.set_limit(attached, before).map_err(text)?;
        vacuum.map_err(text)?;
    }
    for (done, step) in STEPS.iter().enumerate().skip(version as usize) {
        let next = done + 1;
        let step = format!("BEGIN; {step} PRAGMA user_version = {next}; COMMIT;");
        connection.execute_batch(&step).map_err(text)?;
    }
    Ok(())
}

impl Telemetry {
    pub(crate) fn new(connection: Connection) -> Result<Self> {
        prepare(&connection)?;
        let last_line = connection
            .query_row("SELECT coalesce(max(id), 0) FROM lines", [], |row| {
                row.get(0)
            })
            .map_err(text)?;
        Ok(Self {
            connection,
            last_line,
        })
    }

    /// All of it, or none of it.
    pub fn write(&mut self, requests: &[Request], lines: &[NewLine]) -> Result<()> {
        let transaction = self.connection.transaction().map_err(text)?;
        let mut last_line = self.last_line;
        {
            let mut insert = transaction
                .prepare_cached(
                    "INSERT OR IGNORE INTO requests (id, kind, name, method, status, error, took,
                        queued, writing, memory, bytes_in, bytes_out, user, way, proxy_id, grant_id)
                    VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
                )
                .map_err(text)?;
            for request in requests {
                insert
                    .execute(params![
                        request.id,
                        request.kind.number(),
                        cut(&request.name, LONGEST_NAME),
                        request.method,
                        request.status,
                        request.error,
                        request.took_us,
                        request.queued_us,
                        request.writing_us,
                        request.memory,
                        request.bytes_in,
                        request.bytes_out,
                        request.user,
                        request.way.map(|way| way as i64),
                        request.proxy_id,
                        request.grant,
                    ])
                    .map_err(text)?;
            }
            let mut insert = transaction
                .prepare_cached(
                    "INSERT INTO lines (id, request, level, endpoint, message)
                    VALUES (?1, ?2, ?3, ?4, ?5)",
                )
                .map_err(text)?;
            for line in lines {
                // Later than the last one, even if the clock went back.
                last_line = (last_line + 1).max(line.at_ms << TIME_SHIFT);
                let message = cut(&line.message, LONGEST_LINE);
                let values = params![last_line, line.request, line.level, line.endpoint, message];
                insert.execute(values).map_err(text)?;
            }
        }
        transaction.commit().map_err(text)?;
        self.last_line = last_line;
        Ok(())
    }

    /// Notes entries that were not stored.
    pub fn add_dropped(&self, at_ms: i64, count: u64) -> Result<()> {
        let add = "INSERT INTO dropped (minute, count) VALUES (?1, ?2)
            ON CONFLICT (minute) DO UPDATE SET count = count + excluded.count";
        let count = i64::try_from(count).unwrap_or(i64::MAX);
        let minute = at_ms / 60_000;
        self.connection
            .execute(add, params![minute, count])
            .map(drop)
            .map_err(text)
    }

    /// Deletes what happened before `oldest_ms`, and then the oldest until the
    /// rest takes no more than `most_bytes`. Summaries go only before
    /// `oldest_summary_ms`. Returns how many requests and lines went.
    pub fn trim(
        &mut self,
        oldest_ms: i64,
        oldest_summary_ms: i64,
        most_bytes: u64,
    ) -> Result<usize> {
        let mut deleted = self.delete_before(oldest_ms << TIME_SHIFT)?;
        let start: Option<(i64, i64)> = self
            .connection
            .query_row(
                "SELECT min(first), max(last) FROM (
                    SELECT min(id) AS first, max(id) AS last FROM requests
                    UNION ALL SELECT min(id), max(id) FROM lines)",
                [],
                |row| Ok(row.get::<_, Option<i64>>(0)?.zip(row.get(1)?)),
            )
            .map_err(text)?;
        if let Some((first, last)) = start {
            // A tenth of the time at once, so that this ends soon.
            let step = ((last - first) / 10).max(1);
            let mut before = first;
            while self.used_bytes()? > most_bytes && before <= last {
                before += step;
                deleted += self.delete_before(before)?;
            }
        }
        let minute = oldest_summary_ms.min(oldest_ms) / 60_000;
        for old in [
            "DELETE FROM dropped WHERE minute < ?1",
            "DELETE FROM minutes WHERE minute < ?1",
        ] {
            self.connection.execute(old, [minute]).map_err(text)?;
        }
        // Frees a page with each step.
        let mut vacuum = self
            .connection
            .prepare("PRAGMA incremental_vacuum")
            .map_err(text)?;
        let mut steps = vacuum.query([]).map_err(text)?;
        while steps.next().map_err(text)?.is_some() {}
        Ok(deleted)
    }

    fn delete_before(&self, id: i64) -> Result<usize> {
        let requests = "DELETE FROM requests WHERE id < ?1";
        let lines = "DELETE FROM lines WHERE id < ?1";
        let deleted = self.connection.execute(requests, [id]).map_err(text)?;
        Ok(deleted + self.connection.execute(lines, [id]).map_err(text)?)
    }

    /// Pages in use, not those that are free.
    fn used_bytes(&self) -> Result<u64> {
        let pragma = |name: &str| -> Result<u64> {
            let query = format!("PRAGMA {name}");
            let value: i64 = self
                .connection
                .query_row(&query, [], |row| row.get(0))
                .map_err(text)?;
            Ok(value as u64)
        };
        let pages = pragma("page_count")? - pragma("freelist_count")?;
        Ok(pages * pragma("page_size")?)
    }
}

/// What to show.
#[derive(Clone, Debug, Default)]
pub struct Filter {
    /// Only what happened from then on, in milliseconds since 1970.
    pub since_ms: Option<i64>,
    pub name: Option<String>,
    /// Only requests with a status of 500 or more or a line that is an error, and
    /// only lines that are errors.
    pub errors: bool,
    pub limit: usize,
}

/// A request with its lines, or a line of the server's own.
#[derive(Clone, Debug, PartialEq)]
pub enum Recorded {
    Request(Request, Vec<Line>),
    Line(Line),
}

impl Recorded {
    fn id(&self) -> i64 {
        match self {
            Recorded::Request(request, _) => request.id,
            Recorded::Line(line) => line.id,
        }
    }
}

/// Reads while the server writes.
pub struct Reader {
    connection: Connection,
}

const REQUEST_COLUMNS: &str = "id, kind, name, method, status, error, took, queued, writing,
    memory, bytes_in, bytes_out, user, way, proxy_id, grant_id";

fn request(row: &rusqlite::Row) -> rusqlite::Result<Request> {
    Ok(Request {
        id: row.get(0)?,
        kind: Kind::of(row.get(1)?),
        name: row.get(2)?,
        method: row.get(3)?,
        status: row.get(4)?,
        error: row.get(5)?,
        took_us: row.get(6)?,
        queued_us: row.get(7)?,
        writing_us: row.get(8)?,
        memory: row.get(9)?,
        bytes_in: row.get(10)?,
        bytes_out: row.get(11)?,
        user: row.get(12)?,
        way: row.get::<_, Option<i64>>(13)?.map(|way| match way {
            0 => Way::Browser,
            2 => Way::Admin,
            3 => Way::Agent,
            _ => Way::Token,
        }),
        proxy_id: row.get(14)?,
        grant: row.get(15)?,
    })
}

fn line(row: &rusqlite::Row) -> rusqlite::Result<Line> {
    Ok(Line {
        id: row.get(0)?,
        request: row.get(1)?,
        level: row.get(2)?,
        endpoint: row.get(3)?,
        message: row.get(4)?,
    })
}

impl Reader {
    pub(crate) fn new(connection: Connection) -> Result<Self> {
        let version: i64 = connection
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .map_err(text)?;
        match version {
            VERSION => Ok(Self { connection }),
            _ => Err("it is from another version of the server".into()),
        }
    }

    /// The last of what `filter` asks for, oldest first.
    pub fn recent(&self, filter: &Filter) -> Result<Vec<Recorded>> {
        let since = filter.since_ms.map_or(0, |ms| ms << TIME_SHIFT);
        let limit = filter.limit as i64;
        let mut query = format!("SELECT {REQUEST_COLUMNS} FROM requests WHERE id >= ?1");
        if filter.name.is_some() {
            query += " AND name = ?3";
        }
        if filter.errors {
            query += " AND (status >= 500 OR EXISTS (
                SELECT 1 FROM lines WHERE request = requests.id AND level >= 3))";
        }
        query += " ORDER BY id DESC LIMIT ?2";
        let name = filter.name.clone().unwrap_or_default();
        let mut found = Vec::new();
        {
            let mut statement = self.connection.prepare(&query).map_err(text)?;
            let values: Vec<rusqlite::types::Value> = match &filter.name {
                Some(_) => vec![since.into(), limit.into(), name.clone().into()],
                None => vec![since.into(), limit.into()],
            };
            let rows = statement
                .query_map(params_from_iter(values), request)
                .map_err(text)?;
            for row in rows {
                found.push(Recorded::Request(row.map_err(text)?, Vec::new()));
            }
        }
        // Lines of the server's own, unless only one endpoint is wanted.
        if filter.name.is_none() {
            let least = if filter.errors { 3 } else { 0 };
            let query = "SELECT id, request, level, endpoint, message FROM lines
                WHERE request IS NULL AND id >= ?1 AND level >= ?3 ORDER BY id DESC LIMIT ?2";
            let mut statement = self.connection.prepare(query).map_err(text)?;
            let rows = statement
                .query_map(params![since, limit, least], line)
                .map_err(text)?;
            for row in rows {
                found.push(Recorded::Line(row.map_err(text)?));
            }
        }
        found.sort_by_key(Recorded::id);
        let skip = found.len().saturating_sub(filter.limit);
        let mut found: Vec<_> = found.into_iter().skip(skip).collect();
        for recorded in &mut found {
            if let Recorded::Request(request, lines) = recorded {
                *lines = self.lines_of(request.id)?;
            }
        }
        Ok(found)
    }

    /// A page of requests, and of the server's own lines, that have what `look`
    /// asks for, newest first unless it says otherwise, and whether there is
    /// another page. Columns are `endpoint`, `method`, `status`, `error` and
    /// `user`, and it can sort by `time`, `endpoint`, `status` and `took`.
    pub fn search(&mut self, filter: &Filter, look: &Look) -> Result<(Vec<Recorded>, bool)> {
        let since = filter.since_ms.map_or(0, |ms| ms << TIME_SHIFT);
        let mut values: Vec<rusqlite::types::Value> = vec![since.into()];
        let has = |what: &str, at: &str| format!("instr(lower(coalesce({what}, '')), {at}) > 0");
        let mut requests = vec!["id >= ?1".to_string()];
        let mut lines = vec!["request IS NULL AND id >= ?1".to_string()];
        // The server's own lines have no columns, and only a time to sort by.
        let mut with_lines = filter.name.is_none() && matches!(look.sort.as_str(), "" | "time");
        if let Some(name) = &filter.name {
            values.push(name.clone().into());
            requests.push(format!("name = ?{}", values.len()));
        }
        let mut value = |given: &str| {
            values.push(given.to_lowercase().into());
            format!("?{}", values.len())
        };
        if filter.errors {
            requests.push(
                "(status >= 500 OR EXISTS (
                    SELECT 1 FROM lines WHERE request = requests.id AND level >= 3))"
                    .into(),
            );
            lines.push("level >= 3".into());
        }
        if !look.text.is_empty() {
            let at = value(&look.text);
            let all = "name || ' ' || method || ' ' || status || ' ' || coalesce(error, '')
                || ' ' || coalesce(user, '')";
            requests.push(format!(
                "({} OR EXISTS (SELECT 1 FROM lines WHERE request = requests.id AND {}))",
                has(all, &at),
                has("message", &at)
            ));
            lines.push(has("message", &at));
        }
        for (column, wanted) in &look.columns {
            let column = match column.as_str() {
                "endpoint" => "name",
                "method" => "method",
                "status" => "status",
                "error" => "error",
                "user" => "user",
                _ => continue,
            };
            if !wanted.is_empty() {
                requests.push(has(column, &value(wanted)));
                with_lines = false;
            }
        }
        let by = match look.sort.as_str() {
            "endpoint" => "name",
            "status" => "status",
            "took" => "took",
            _ => "id",
        };
        let way = match look.descending || look.sort.is_empty() {
            true => "DESC",
            false => "ASC",
        };
        let mut query = format!(
            "SELECT id, 0 AS is_line, {by} AS by FROM requests WHERE {}",
            requests.join(" AND ")
        );
        if with_lines {
            let by = if by == "id" { "id" } else { "0" };
            query += &format!(
                " UNION ALL SELECT id, 1, {by} FROM lines WHERE {}",
                lines.join(" AND ")
            );
        }
        let size = look.size.max(1);
        query += &format!(
            " ORDER BY by {way}, id DESC LIMIT {} OFFSET {}",
            size + 1,
            look.page.saturating_mul(size)
        );
        let mut found = crate::look::within_time(&mut self.connection, |connection| {
            let mut statement = connection.prepare(&query)?;
            let rows = statement.query_map(params_from_iter(values), |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, bool>(1)?))
            })?;
            rows.collect::<rusqlite::Result<Vec<_>>>()
        })?;
        let more = found.len() > size;
        found.truncate(size);
        let line_query = "SELECT id, request, level, endpoint, message FROM lines WHERE id = ?1";
        let entries = found.into_iter().map(|(id, is_line)| {
            if is_line {
                let found = self.connection.query_row(line_query, [id], line);
                return Ok(Recorded::Line(found.map_err(text)?));
            }
            let (request, lines) = self.request(id)?;
            let request = request.ok_or("the request is gone")?;
            Ok(Recorded::Request(request, lines))
        });
        Ok((entries.collect::<Result<_>>()?, more))
    }

    /// One request, if it was stored, and its lines.
    pub fn request(&self, id: i64) -> Result<(Option<Request>, Vec<Line>)> {
        let query = format!("SELECT {REQUEST_COLUMNS} FROM requests WHERE id = ?1");
        let found = self
            .connection
            .query_row(&query, [id], request)
            .optional()
            .map_err(text)?;
        Ok((found, self.lines_of(id)?))
    }

    fn lines_of(&self, request: i64) -> Result<Vec<Line>> {
        let query = "SELECT id, request, level, endpoint, message FROM lines
            WHERE request = ?1 ORDER BY id";
        let mut statement = self.connection.prepare_cached(query).map_err(text)?;
        let rows = statement.query_map([request], line).map_err(text)?;
        rows.map(|row| row.map_err(text)).collect()
    }

    /// The calls of an agent with this grant, the newest first.
    pub fn of_grant(&self, grant: &str, since_ms: i64, limit: usize) -> Result<Vec<Request>> {
        let sql = format!(
            "SELECT {REQUEST_COLUMNS} FROM requests
             WHERE grant_id = ?1 AND id >= ?2 AND kind = 0 ORDER BY id DESC LIMIT ?3"
        );
        let mut query = self.connection.prepare_cached(&sql).map_err(text)?;
        let since = since_ms << TIME_SHIFT;
        let rows = query.query_map(params![grant, since, limit as i64], request);
        rows.and_then(Iterator::collect).map_err(text)
    }

    /// How many calls an agent with this grant made since `since_ms`, and how
    /// many of them failed.
    pub fn grant_activity(&self, grant: &str, since_ms: i64) -> Result<(u64, u64)> {
        let sql = "SELECT count(*), count(error) FROM requests
             WHERE grant_id = ?1 AND id >= ?2 AND kind = 0";
        let mut query = self.connection.prepare_cached(sql).map_err(text)?;
        let since = since_ms << TIME_SHIFT;
        let counts = query.query_row(params![grant, since], |row| {
            Ok((row.get::<_, i64>(0)? as u64, row.get::<_, i64>(1)? as u64))
        });
        counts.map_err(text)
    }

    /// Each grant with which agents called endpoints since `since_ms`, with the
    /// time of its last call and how many there were, the last first.
    pub fn grants_since(&self, since_ms: i64) -> Result<Vec<(String, i64, u64)>> {
        let sql = "SELECT grant_id, max(id), count(*) FROM requests
             WHERE id >= ?1 AND grant_id IS NOT NULL AND kind = 0
             GROUP BY grant_id ORDER BY max(id) DESC";
        let mut query = self.connection.prepare_cached(sql).map_err(text)?;
        let rows = query.query_map([since_ms << TIME_SHIFT], |row| {
            let calls = row.get::<_, i64>(2)? as u64;
            Ok((row.get(0)?, time_of(row.get(1)?), calls))
        });
        rows.and_then(Iterator::collect).map_err(text)
    }

    /// Entries that could not be stored since `since_ms`.
    pub fn dropped(&self, since_ms: i64) -> Result<u64> {
        let query = "SELECT coalesce(sum(count), 0) FROM dropped WHERE minute >= ?1";
        let count: i64 = self
            .connection
            .query_row(query, [since_ms / 60_000], |row| row.get(0))
            .map_err(text)?;
        Ok(count as u64)
    }
}

mod summary;

pub use summary::{Bucket, Key, OverTime, Summary, Times};

#[cfg(test)]
mod tests;
