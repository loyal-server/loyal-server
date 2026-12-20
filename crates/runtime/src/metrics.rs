//! The app's own metrics. Handlers and pages record them with `track`; what the
//! app did not declare is not stored. A thread adds them to `metrics.db`.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, Once};
use std::time::Duration;

use app_data::Folder;
use app_data::metrics::{METRIC_DAYS, Sum};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::app::Metric;
use crate::log::{log_error, log_warn};
use crate::text::printable;

/// Characters of a label, at most.
const LONGEST_LABEL: usize = 64;
/// How often what was recorded is stored.
const PAUSE: Duration = Duration::from_secs(5);
/// The most that one call adds, either way. Sums of these cannot overflow.
const MOST_VALUE: i64 = 1_000_000_000_000;
/// The most label sets that wait between two stores; more are counted as "other".
const MOST_WAITING: usize = 5_000;
/// What a value that is left out, or too many to tell apart, is stored as.
const OTHER: &str = "other";

/// Once that something was recorded.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Event {
    pub name: String,
    pub value: i64,
    pub labels: BTreeMap<String, String>,
}

/// A label can come from anywhere, so it says little: nothing that looks like
/// an address is kept, and it is short.
fn label(value: Option<&Value>) -> String {
    let text = match value {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Number(number)) => number.to_string(),
        Some(Value::Bool(is)) => is.to_string(),
        _ => return String::new(),
    };
    if text.contains('@') {
        return OTHER.into();
    }
    let text = text.chars().filter(|one| !one.is_control());
    text.take(LONGEST_LABEL).collect()
}

/// What a worker says was recorded, as `[name, value, labels]`, if the app
/// declares it. Workers are not trusted, so all of it is checked.
pub(crate) fn accept(declared: &BTreeMap<String, Metric>, raw: &str) -> Option<Event> {
    let (name, value, labels): (String, i64, Value) = serde_json::from_str(raw).ok()?;
    let Some(metric) = declared.get(&name) else {
        log_warn!(
            "track({:?}) is not stored: app.config.ts declares no such metric",
            printable(&name)
        );
        return None;
    };
    let labels = metric
        .by
        .iter()
        .map(|by| (by.clone(), label(labels.get(by))))
        .collect();
    Some(Event {
        name,
        value: value.clamp(-MOST_VALUE, MOST_VALUE),
        labels,
    })
}

#[derive(Default)]
struct Waiting {
    data: Option<Arc<Folder>>,
    /// By hour, name and labels: how often, and the sum.
    sums: BTreeMap<(i64, String, String), (i64, i64)>,
}

static WAITING: Mutex<Option<Waiting>> = Mutex::new(None);

pub(crate) fn add(events: &[Event]) {
    let hour = crate::report::now() / 3_600_000;
    let mut waiting = WAITING.lock().expect("nothing panics with it");
    let Some(waiting) = waiting.as_mut() else {
        return;
    };
    for event in events {
        let labels = serde_json::to_string(&event.labels).expect("is plain data");
        let mut key = (hour, event.name.clone(), labels);
        if waiting.sums.len() >= MOST_WAITING && !waiting.sums.contains_key(&key) {
            key.2 = other(&key.2);
        }
        let sum = waiting.sums.entry(key).or_default();
        sum.0 += 1;
        sum.1 = sum.1.saturating_add(event.value);
    }
}

/// The same names, each with "other".
fn other(labels: &str) -> String {
    let labels: BTreeMap<String, String> = serde_json::from_str(labels).unwrap_or_default();
    let labels: BTreeMap<_, _> = labels.into_keys().map(|name| (name, OTHER)).collect();
    serde_json::to_string(&labels).expect("is plain data")
}

/// Stores what waits. Also for the end of the process.
pub fn flush_metrics() {
    let (data, sums) = {
        let mut waiting = WAITING.lock().expect("nothing panics with it");
        match waiting.as_mut() {
            Some(waiting) => (waiting.data.clone(), std::mem::take(&mut waiting.sums)),
            None => return,
        }
    };
    let Some(data) = data else { return };
    if sums.is_empty() {
        return;
    }
    let sums: Vec<Sum> = sums
        .into_iter()
        .map(|((hour, name, labels), (count, total))| Sum {
            hour,
            name,
            labels,
            count,
            total,
        })
        .collect();
    let stored = data.metrics().and_then(|metrics| {
        metrics.add(&sums, &other)?;
        metrics.trim(crate::report::now() / 3_600_000 - METRIC_DAYS * 24)
    });
    if let Err(problem) = stored {
        log_error!("metrics cannot be stored: {problem}");
    }
}

/// Records into `data` from now on. Makes no file until something is recorded.
pub fn start_metrics(data: Arc<Folder>) {
    *WAITING.lock().expect("nothing panics with it") = Some(Waiting {
        data: Some(data),
        ..Waiting::default()
    });
    static THREAD: Once = Once::new();
    THREAD.call_once(|| {
        let work = || {
            loop {
                std::thread::sleep(PAUSE);
                flush_metrics();
            }
        };
        let thread = std::thread::Builder::new().name("metrics".into());
        if let Err(error) = thread.spawn(work) {
            log_error!("metrics are only stored at the end: {error}");
        }
    });
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn only_what_is_declared_is_recorded() {
        let metric = |by: &[&str]| Metric {
            description: "a".into(),
            by: by.iter().map(|one| one.to_string()).collect(),
            unit: None,
            from: None,
        };
        let declared = BTreeMap::from([("purchase".to_string(), metric(&["sku"]))]);
        let found = |raw: Value| accept(&declared, &raw.to_string());
        let event = found(json!(["purchase", 2, { "sku": "A1", "email": "a@a.example" }])).unwrap();
        assert_eq!(event.value, 2);
        assert_eq!(event.labels, BTreeMap::from([("sku".into(), "A1".into())]));
        let label = |sku: Value| {
            found(json!(["purchase", 1, { "sku": sku }]))
                .unwrap()
                .labels["sku"]
                .clone()
        };
        assert_eq!(label(json!("kim@a.example")), "other");
        assert_eq!(label(json!("x".repeat(200))).len(), 64);
        assert_eq!(label(json!({ "a": 1 })), "");
        let huge = found(json!(["purchase", i64::MAX, null])).unwrap();
        assert_eq!(huge.value, 1_000_000_000_000);
        assert_eq!(found(json!(["nothing", 1, null])), None);
        assert_eq!(found(json!(["purchase", 1.5, null])), None);
        assert_eq!(found(json!("purchase")), None);
    }
}
