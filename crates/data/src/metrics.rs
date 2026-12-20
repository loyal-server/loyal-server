//! What the app counts for itself: for each hour, metric and set of labels, how
//! often it was recorded and the sum of its values. No events are kept, and
//! nobody's name. It is a file of its own, which snapshots leave out.

use std::sync::Mutex;

use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use crate::{Result, text};

const STEPS: [&str; 2] = [
    // labels: JSON, such as {"sku":"A1"}, its names in order.
    "CREATE TABLE sums (
        hour INTEGER NOT NULL,
        name TEXT NOT NULL,
        labels TEXT NOT NULL,
        count INTEGER NOT NULL,
        total INTEGER NOT NULL,
        PRIMARY KEY (name, hour, labels)
    ) STRICT, WITHOUT ROWID;",
    // What admins chose for the dashboard, each as JSON.
    "CREATE TABLE chosen (
        name TEXT PRIMARY KEY,
        value TEXT NOT NULL
    ) STRICT, WITHOUT ROWID;",
];

/// Different sets of labels of one metric in a day. What is more is added under
/// the labels that `other` says.
pub const MOST_LABELS: i64 = 500;
/// How long sums are kept.
pub const METRIC_DAYS: i64 = 730;

/// What to add to one hour of a metric.
#[derive(Clone, Debug, PartialEq)]
pub struct Sum {
    /// Hours since 1970.
    pub hour: i64,
    pub name: String,
    /// JSON.
    pub labels: String,
    pub count: i64,
    pub total: i64,
}

pub struct Metrics {
    connection: Mutex<Connection>,
}

impl Metrics {
    pub(crate) fn new(connection: Connection) -> Result<Self> {
        crate::apply_steps(&connection, &STEPS)?;
        Ok(Self {
            connection: Mutex::new(connection),
        })
    }

    /// `other` gives the labels to use for those that are too many.
    pub fn add(&self, sums: &[Sum], other: &dyn Fn(&str) -> String) -> Result<()> {
        let mut connection = self.connection.lock().expect("nothing panics with it");
        let mut add = || {
            let change = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
            for sum in sums {
                let day = sum.hour - sum.hour.rem_euclid(24);
                let known = change
                    .prepare_cached(
                        "SELECT 1 FROM sums WHERE name = ?1 AND hour >= ?2 AND hour < ?2 + 24
                         AND labels = ?3 LIMIT 1",
                    )?
                    .query_row(params![sum.name, day, sum.labels], |_| Ok(()))
                    .optional()?
                    .is_some();
                let mut labels = sum.labels.clone();
                if !known {
                    let count: i64 = change
                        .prepare_cached(
                            "SELECT count(DISTINCT labels) FROM sums
                             WHERE name = ?1 AND hour >= ?2 AND hour < ?2 + 24",
                        )?
                        .query_row(params![sum.name, day], |row| row.get(0))?;
                    if count >= MOST_LABELS {
                        labels = other(&sum.labels);
                    }
                }
                change
                    .prepare_cached(
                        "INSERT INTO sums VALUES (?1, ?2, ?3, ?4, ?5)
                         ON CONFLICT DO UPDATE SET count = count + excluded.count,
                             total = total + excluded.total",
                    )?
                    .execute(params![sum.hour, sum.name, labels, sum.count, sum.total])?;
            }
            change.commit()
        };
        add().map_err(text)
    }

    /// Every sum from `hour` on, by name, hour and labels.
    pub fn since(&self, hour: i64) -> Result<Vec<Sum>> {
        let connection = self.connection.lock().expect("nothing panics with it");
        let read = || {
            let mut query = connection.prepare(
                "SELECT hour, name, labels, count, total FROM sums WHERE hour >= ?1
                 ORDER BY name, hour, labels",
            )?;
            let rows = query.query_map([hour], |row| {
                Ok(Sum {
                    hour: row.get(0)?,
                    name: row.get(1)?,
                    labels: row.get(2)?,
                    count: row.get(3)?,
                    total: row.get(4)?,
                })
            })?;
            rows.collect::<rusqlite::Result<Vec<_>>>()
        };
        read().map_err(|error: rusqlite::Error| text(error))
    }

    /// What was stored under `name`, if anything was.
    pub fn chosen(&self, name: &str) -> Result<Option<String>> {
        let connection = self.connection.lock().expect("nothing panics with it");
        let sql = "SELECT value FROM chosen WHERE name = ?1";
        let found = connection.query_row(sql, [name], |row| row.get(0));
        found.optional().map_err(text)
    }

    pub fn choose(&self, name: &str, value: &str) -> Result<()> {
        let connection = self.connection.lock().expect("nothing panics with it");
        let sql = "INSERT INTO chosen VALUES (?1, ?2)
             ON CONFLICT DO UPDATE SET value = excluded.value";
        connection
            .execute(sql, [name, value])
            .map(drop)
            .map_err(text)
    }

    /// Deletes what is older than `hour`.
    pub fn trim(&self, hour: i64) -> Result<()> {
        let connection = self.connection.lock().expect("nothing panics with it");
        let done = connection.execute("DELETE FROM sums WHERE hour < ?1", [hour]);
        done.map(drop).map_err(text)
    }
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;
    use crate::Folder;

    fn sum(hour: i64, labels: &str, total: i64) -> Sum {
        Sum {
            hour,
            name: "purchase".into(),
            labels: labels.into(),
            count: 1,
            total,
        }
    }

    #[test]
    fn sums_add_up_and_labels_stay_few() {
        let parent = TempDir::new().unwrap();
        let metrics = Folder::new(parent.path().join("data")).metrics().unwrap();
        let other = |_: &str| "other".to_string();
        metrics.add(&[sum(48, "a", 2)], &other).unwrap();
        metrics.add(&[sum(48, "a", 3)], &other).unwrap();
        let found = metrics.since(0).unwrap();
        assert_eq!((found[0].count, found[0].total), (2, 5));
        let many: Vec<_> = (0..MOST_LABELS + 5)
            .map(|at| sum(49, &at.to_string(), 1))
            .collect();
        metrics.add(&many, &other).unwrap();
        let found = metrics.since(49).unwrap();
        // With the "a" of the hour before, the day had one set already.
        assert_eq!(found.len() as i64, MOST_LABELS);
        let rest = found.iter().find(|one| one.labels == "other").unwrap();
        assert_eq!(rest.total, 6);
        // Another day starts again, and one that is there stays itself.
        metrics
            .add(&[sum(48, "a", 1), sum(72, "new", 1)], &other)
            .unwrap();
        assert!(
            metrics
                .since(72)
                .unwrap()
                .iter()
                .any(|one| one.labels == "new")
        );
        metrics.trim(72).unwrap();
        assert_eq!(metrics.since(0).unwrap().len(), 1);
    }
}
