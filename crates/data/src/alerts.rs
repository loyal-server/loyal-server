//! Rules over the metrics that admins write, and when each fired. Kept in a file
//! of their own: a restore brings back no old rules and erases nothing that
//! fired, and an older server, which knows nothing of it, still starts.
//!
//! Times are in milliseconds since 1970.

use std::sync::Mutex;

use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};

use crate::admins::check_name;
use crate::{Result, text};

const STEPS: [&str; 1] = [
    // What fired stays when its rule goes.
    "CREATE TABLE alert_rules (
        id TEXT PRIMARY KEY,
        name TEXT NOT NULL,
        metric TEXT NOT NULL,
        endpoint TEXT,
        minutes INTEGER NOT NULL,
        below INTEGER NOT NULL,
        number REAL NOT NULL,
        paused INTEGER NOT NULL
    ) STRICT, WITHOUT ROWID;
    CREATE TABLE alerts (
        id INTEGER PRIMARY KEY,
        rule TEXT NOT NULL,
        name TEXT NOT NULL,
        started INTEGER NOT NULL,
        ended INTEGER,
        worst REAL NOT NULL
    ) STRICT;
    CREATE UNIQUE INDEX alerts_firing ON alerts (rule) WHERE ended IS NULL;",
];

pub const MOST_RULES: usize = 50;
/// The times that a rule can look at, in minutes.
pub const WINDOWS: [u32; 3] = [5, 15, 60];
/// How long what fired is kept.
pub const HISTORY_DAYS: i64 = 90;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Metric {
    Calls,
    Errors,
    Refused,
    Limited,
    /// Errors in percent of calls.
    ErrorShare,
    /// The 95th percentile of the response time, in milliseconds.
    Slow,
}

impl Metric {
    pub const ALL: [Metric; 6] = [
        Metric::Calls,
        Metric::Errors,
        Metric::Refused,
        Metric::Limited,
        Metric::ErrorShare,
        Metric::Slow,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Metric::Calls => "calls",
            Metric::Errors => "errors",
            Metric::Refused => "refused",
            Metric::Limited => "limits",
            Metric::ErrorShare => "error_share",
            Metric::Slow => "p95",
        }
    }

    pub fn parse(name: &str) -> Option<Metric> {
        Self::ALL.into_iter().find(|metric| metric.name() == name)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Rule {
    pub id: String,
    pub name: String,
    pub metric: Metric,
    /// All endpoints without one.
    pub endpoint: Option<String>,
    pub minutes: u32,
    /// Fires below the number, not above it.
    pub below: bool,
    pub number: f64,
    pub paused: bool,
}

impl Rule {
    pub fn check(&self) -> Result<()> {
        check_name(&self.name)?;
        if !WINDOWS.contains(&self.minutes) {
            return Err("A rule looks at 5, 15 or 60 minutes".into());
        }
        if !self.number.is_finite() || self.number < 0.0 {
            return Err("The number must be 0 or more".into());
        }
        if self.metric == Metric::ErrorShare && self.number > 100.0 {
            return Err("A share is at most 100 percent".into());
        }
        Ok(())
    }
}

/// One firing of a rule.
#[derive(Clone, Debug, PartialEq)]
pub struct Alert {
    pub rule: String,
    /// What the rule was called then, since it may be gone now.
    pub name: String,
    pub started: i64,
    /// `None` while it fires.
    pub ended: Option<i64>,
    /// The highest value, or the lowest for a rule that fires below.
    pub worst: f64,
}

fn rule(row: &rusqlite::Row) -> rusqlite::Result<Option<Rule>> {
    let metric: String = row.get(2)?;
    // One that a newer server added is left alone.
    let Some(metric) = Metric::parse(&metric) else {
        return Ok(None);
    };
    Ok(Some(Rule {
        id: row.get(0)?,
        name: row.get(1)?,
        metric,
        endpoint: row.get(3)?,
        minutes: row.get(4)?,
        below: row.get(5)?,
        number: row.get(6)?,
        paused: row.get(7)?,
    }))
}

fn end(connection: &Connection, rule: &str, now: i64) -> rusqlite::Result<()> {
    let sql = "UPDATE alerts SET ended = ?2 WHERE rule = ?1 AND ended IS NULL";
    connection.execute(sql, params![rule, now]).map(drop)
}

/// The server writes while the dashboard does.
pub struct Alerts {
    connection: Mutex<Connection>,
}

impl Alerts {
    pub(crate) fn new(connection: Connection) -> Result<Self> {
        crate::apply_steps(&connection, &STEPS)?;
        Ok(Self {
            connection: Mutex::new(connection),
        })
    }

    fn read<T>(&self, read: impl FnOnce(&Connection) -> rusqlite::Result<T>) -> Result<T> {
        read(&self.connection.lock().expect("nothing panics with it")).map_err(text)
    }

    fn write<T>(&self, write: impl FnOnce(&Transaction) -> rusqlite::Result<T>) -> Result<T> {
        let mut connection = self.connection.lock().expect("nothing panics with it");
        let run = || {
            let behavior = TransactionBehavior::Immediate;
            let transaction = connection.transaction_with_behavior(behavior)?;
            let result = write(&transaction)?;
            transaction.commit()?;
            Ok(result)
        };
        run().map_err(text)
    }

    /// In the order of their names.
    pub fn alert_rules(&self) -> Result<Vec<Rule>> {
        self.read(|connection| {
            let sql = "SELECT id, name, metric, endpoint, minutes, below, number, paused
                FROM alert_rules ORDER BY name, id";
            let mut query = connection.prepare(sql)?;
            let rows = query.query_map([], rule)?;
            rows.filter_map(|row| row.transpose()).collect()
        })
    }

    pub fn add_alert_rule(&self, new: &Rule) -> Result<()> {
        new.check()?;
        let added = self.write(|connection| {
            let count: u32 =
                connection.query_row("SELECT count(*) FROM alert_rules", [], |row| row.get(0))?;
            if count as usize >= MOST_RULES {
                return Ok(false);
            }
            connection.execute(
                "INSERT INTO alert_rules VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    new.id,
                    new.name,
                    new.metric.name(),
                    new.endpoint,
                    new.minutes,
                    new.below,
                    new.number,
                    new.paused,
                ],
            )?;
            Ok(true)
        })?;
        match added {
            true => Ok(()),
            false => Err(format!("There can be at most {MOST_RULES} rules")),
        }
    }

    /// Ends what the rule was firing, since that was another rule. `false` if
    /// there is none with this ID.
    pub fn change_alert_rule(&self, changed: &Rule, now: i64) -> Result<bool> {
        changed.check()?;
        self.write(|connection| {
            let found = connection.execute(
                "UPDATE alert_rules SET name = ?2, metric = ?3, endpoint = ?4, minutes = ?5,
                    below = ?6, number = ?7, paused = ?8 WHERE id = ?1",
                params![
                    changed.id,
                    changed.name,
                    changed.metric.name(),
                    changed.endpoint,
                    changed.minutes,
                    changed.below,
                    changed.number,
                    changed.paused,
                ],
            )?;
            end(connection, &changed.id, now)?;
            Ok(found > 0)
        })
    }

    /// What it fired stays. `false` if there is none with this ID.
    pub fn remove_alert_rule(&self, id: &str, now: i64) -> Result<bool> {
        self.write(|connection| {
            end(connection, id, now)?;
            let found = connection.execute("DELETE FROM alert_rules WHERE id = ?1", [id])?;
            Ok(found > 0)
        })
    }

    /// The rule matches with `value`: starts an alert, or keeps the worst value
    /// of the one that fires. Returns whether it started one.
    pub fn fire_alert(&self, rule: &Rule, value: f64, now: i64) -> Result<bool> {
        self.write(|connection| {
            let sql = "SELECT id FROM alerts WHERE rule = ?1 AND ended IS NULL";
            let firing: Option<i64> = connection
                .query_row(sql, [&rule.id], |row| row.get(0))
                .optional()?;
            match firing {
                Some(id) => {
                    let sql = match rule.below {
                        true => "UPDATE alerts SET worst = min(worst, ?2) WHERE id = ?1",
                        false => "UPDATE alerts SET worst = max(worst, ?2) WHERE id = ?1",
                    };
                    connection.execute(sql, params![id, value])?;
                }
                None => {
                    connection.execute(
                        "INSERT INTO alerts (rule, name, started, worst) VALUES (?1, ?2, ?3, ?4)",
                        params![rule.id, rule.name, now, value],
                    )?;
                }
            }
            Ok(firing.is_none())
        })
    }

    pub fn end_alert(&self, rule: &str, now: i64) -> Result<()> {
        self.write(|connection| end(connection, rule, now))
    }

    /// The last `limit` alerts, those that fire first, then the newest.
    pub fn alerts(&self, limit: usize) -> Result<Vec<Alert>> {
        self.read(|connection| {
            let sql = "SELECT rule, name, started, ended, worst FROM alerts
                ORDER BY ended IS NOT NULL, started DESC, id DESC LIMIT ?1";
            let mut query = connection.prepare(sql)?;
            let rows = query.query_map([limit as i64], |row| {
                Ok(Alert {
                    rule: row.get(0)?,
                    name: row.get(1)?,
                    started: row.get(2)?,
                    ended: row.get(3)?,
                    worst: row.get(4)?,
                })
            })?;
            rows.collect()
        })
    }

    /// Deletes what ended before `before`.
    pub fn trim_alerts(&self, before: i64) -> Result<()> {
        self.write(|connection| {
            let sql = "DELETE FROM alerts WHERE ended < ?1";
            connection.execute(sql, [before]).map(drop)
        })
    }
}
