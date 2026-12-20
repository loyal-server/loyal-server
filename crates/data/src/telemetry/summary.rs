//! Summaries per minute, which are kept longer than requests and take little
//! space.

use std::collections::BTreeMap;

use rusqlite::params;

use super::{Kind, Reader, Telemetry};
use crate::{Result, text};

/// How long calls took, in steps of about 9%: step `n` holds times from
/// 2^(n/8) µs on. Fine enough for the median, 95% and 99%.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Times(BTreeMap<u16, u64>);

impl Times {
    pub fn add(&mut self, micros: i64) {
        let micros = micros.max(1) as f64;
        let step = (micros.log2() * 8.0).floor() as u16;
        *self.0.entry(step).or_default() += 1;
    }

    pub fn merge(&mut self, other: &Times) {
        for (step, count) in &other.0 {
            *self.0.entry(*step).or_default() += count;
        }
    }

    pub fn count(&self) -> u64 {
        self.0.values().sum()
    }

    /// In µs, such as 0.95 for the 95th percentile, within 5% of the truth.
    pub fn percentile(&self, share: f64) -> Option<f64> {
        let total = self.count();
        if total == 0 {
            return None;
        }
        let wanted = ((total as f64 * share).ceil() as u64).clamp(1, total);
        let mut seen = 0;
        for (step, count) in &self.0 {
            seen += count;
            if seen >= wanted {
                // The middle of the step.
                return Some(2f64.powf((f64::from(*step) + 0.5) / 8.0));
            }
        }
        None
    }

    /// Such as "80:3 95:1".
    pub(crate) fn write(&self) -> String {
        let steps = self.0.iter().map(|(step, count)| format!("{step}:{count}"));
        steps.collect::<Vec<_>>().join(" ")
    }

    /// What does not fit is left out.
    pub(crate) fn read(text: &str) -> Self {
        let steps = text.split(' ').filter_map(|pair| {
            let (step, count) = pair.split_once(':')?;
            Some((step.parse().ok()?, count.parse().ok()?))
        });
        Self(steps.collect())
    }
}

/// What happened to one endpoint, page or the files in a time.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Summary {
    pub calls: i64,
    pub errors: i64,
    pub refused: i64,
    pub limited: i64,
    pub took: Times,
    pub queued_us: i64,
    pub writing_us: i64,
    pub memory: i64,
}

impl Summary {
    pub fn merge(&mut self, other: &Summary) {
        self.calls += other.calls;
        self.errors += other.errors;
        self.refused += other.refused;
        self.limited += other.limited;
        self.took.merge(&other.took);
        self.queued_us += other.queued_us;
        self.writing_us += other.writing_us;
        self.memory = self.memory.max(other.memory);
    }
}

/// One step of a time, for a chart. Calls of all kinds, and how long those of
/// endpoints took, since files would hide them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Bucket {
    pub start_ms: i64,
    pub calls: i64,
    pub errors: i64,
    pub refused: i64,
    pub took: Times,
}

/// The same minutes, step by step and for each name.
#[derive(Debug, Default)]
pub struct OverTime {
    /// Every step, oldest first, also those in which nothing happened.
    pub buckets: Vec<Bucket>,
    pub names: BTreeMap<(Kind, String), Summary>,
}

/// Which row a summary belongs to: a minute since 1970, a kind and a name.
pub type Key = (i64, Kind, String);

impl Telemetry {
    /// Adds to what is stored for each minute.
    pub fn add_summaries(&mut self, summaries: &BTreeMap<Key, Summary>) -> Result<()> {
        let transaction = self.connection.transaction().map_err(text)?;
        {
            let mut find = transaction
                .prepare_cached(
                    "SELECT calls, errors, refused, limited, took, queued, writing, memory
                    FROM minutes WHERE minute = ?1 AND kind = ?2 AND name = ?3",
                )
                .map_err(text)?;
            let mut put = transaction
                .prepare_cached(
                    "INSERT OR REPLACE INTO minutes (minute, kind, name, calls, errors, refused,
                        limited, took, queued, writing, memory)
                    VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                )
                .map_err(text)?;
            for ((minute, kind, name), summary) in summaries {
                let key = params![minute, kind.number(), name];
                let mut rows = find.query(key).map_err(text)?;
                let mut summary = summary.clone();
                if let Some(row) = rows.next().map_err(text)? {
                    let stored = read(row).map_err(text)?;
                    summary.merge(&stored);
                }
                drop(rows);
                put.execute(params![
                    minute,
                    kind.number(),
                    name,
                    summary.calls,
                    summary.errors,
                    summary.refused,
                    summary.limited,
                    summary.took.write(),
                    summary.queued_us,
                    summary.writing_us,
                    summary.memory,
                ])
                .map_err(text)?;
            }
        }
        transaction.commit().map_err(text)
    }
}

fn read(row: &rusqlite::Row) -> rusqlite::Result<Summary> {
    Ok(Summary {
        calls: row.get(0)?,
        errors: row.get(1)?,
        refused: row.get(2)?,
        limited: row.get(3)?,
        took: Times::read(&row.get::<_, String>(4)?),
        queued_us: row.get(5)?,
        writing_us: row.get(6)?,
        memory: row.get(7)?,
    })
}

impl Reader {
    /// The `count` steps of `minutes` each that end with the one of `now_ms`.
    /// With `endpoint`, of that endpoint alone.
    pub fn over_time(
        &self,
        now_ms: i64,
        minutes: i64,
        count: usize,
        endpoint: Option<&str>,
    ) -> Result<OverTime> {
        let last = now_ms / 60_000 / minutes * minutes;
        let first = last - (count as i64 - 1) * minutes;
        let mut found = OverTime {
            buckets: (0..count as i64)
                .map(|step| Bucket {
                    start_ms: (first + step * minutes) * 60_000,
                    ..Bucket::default()
                })
                .collect(),
            names: BTreeMap::new(),
        };
        let query = "SELECT calls, errors, refused, limited, took, queued, writing, memory,
                kind, name, minute
            FROM minutes WHERE minute >= ?1 AND minute < ?2
                AND (?3 IS NULL OR (kind = 0 AND name = ?3))";
        let mut statement = self.connection.prepare(query).map_err(text)?;
        let range = params![first, last + minutes, endpoint];
        let mut rows = statement.query(range).map_err(text)?;
        while let Some(row) = rows.next().map_err(text)? {
            let summary = read(row).map_err(text)?;
            let kind = Kind::of(row.get(8).map_err(text)?);
            let minute: i64 = row.get(10).map_err(text)?;
            let bucket = &mut found.buckets[((minute - first) / minutes) as usize];
            bucket.calls += summary.calls;
            bucket.errors += summary.errors;
            bucket.refused += summary.refused;
            if kind == Kind::Endpoint {
                bucket.took.merge(&summary.took);
            }
            let key = (kind, row.get(9).map_err(text)?);
            found.names.entry(key).or_default().merge(&summary);
        }
        Ok(found)
    }

    /// For each kind and name, all minutes from `since_ms` on together.
    pub fn summaries(&self, since_ms: i64) -> Result<BTreeMap<(Kind, String), Summary>> {
        self.summaries_between(since_ms, i64::MAX)
    }

    /// As [`Self::summaries`], of the minutes before the one of `until_ms`.
    pub fn summaries_between(
        &self,
        since_ms: i64,
        until_ms: i64,
    ) -> Result<BTreeMap<(Kind, String), Summary>> {
        let query = "SELECT calls, errors, refused, limited, took, queued, writing, memory,
                kind, name
            FROM minutes WHERE minute >= ?1 AND minute < ?2";
        let mut statement = self.connection.prepare(query).map_err(text)?;
        let mut rows = statement
            .query([since_ms / 60_000, until_ms / 60_000])
            .map_err(text)?;
        let mut all: BTreeMap<(Kind, String), Summary> = BTreeMap::new();
        while let Some(row) = rows.next().map_err(text)? {
            let summary = read(row).map_err(text)?;
            let key = (
                Kind::of(row.get(8).map_err(text)?),
                row.get(9).map_err(text)?,
            );
            all.entry(key).or_default().merge(&summary);
        }
        Ok(all)
    }
}
