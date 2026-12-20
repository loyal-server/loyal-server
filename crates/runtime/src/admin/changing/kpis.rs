//! Which of the app's metrics are key ones, the steps of the funnel, and the
//! currency of money. Each dashboard has its own.

use std::collections::BTreeMap;

use app_data::METRICS;
use app_data::metrics::Sum;
use app_data::telemetry::{Kind, PAGE_VIEWS};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{Doing, Done, failed, invalid, read, refused};

/// The name under which the choice is stored.
const KPIS: &str = "kpis";
/// A step of the funnel that is not a metric of the app's.
pub const PAGE_VIEWS_STEP: &str = "page views";
const MOST_STEPS: usize = 8;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Chosen {
    /// Names of metrics.
    #[serde(default)]
    pub kpis: Vec<String>,
    /// Names of metrics, or "page views", in order.
    #[serde(default)]
    pub funnel: Vec<String>,
    /// An ISO 4217 code, such as EUR, or empty.
    #[serde(default)]
    pub currency: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Given {
    kpis: Vec<String>,
    funnel: Vec<String>,
    currency: String,
    /// Checked before, in production.
    #[serde(default, rename = "confirm")]
    _confirm: bool,
}

/// What is stored, without what this version of the app no longer declares.
pub fn chosen(doing: &Doing) -> Result<Chosen, String> {
    // Reading makes no file.
    if !doing.data.has(METRICS) {
        return Ok(Chosen::default());
    }
    let stored = doing.data.metrics()?.chosen(KPIS)?;
    let mut chosen: Chosen = stored
        .and_then(|json| serde_json::from_str(&json).ok())
        .unwrap_or_default();
    let declared = &doing.running.endpoints.app().metrics;
    chosen.kpis.retain(|name| declared.contains_key(name));
    chosen
        .funnel
        .retain(|name| name == PAGE_VIEWS_STEP || declared.contains_key(name));
    Ok(chosen)
}

pub fn list(doing: &Doing) -> Done {
    let chosen = chosen(doing).map_err(|problem| failed(&problem))?;
    let declared = &doing.running.endpoints.app().metrics;
    let metrics: Vec<Value> = declared
        .iter()
        .map(|(name, metric)| {
            json!({
                "name": name,
                "description": metric.description,
                "money": metric.unit.is_some(),
                "page": metric.from.is_some(),
            })
        })
        .collect();
    Ok(json!({ "metrics": metrics, "chosen": chosen }))
}

const HOUR: i64 = 3_600_000;
/// The times that the overview can show, each with the hours of a step of the
/// charts and the number of steps. Sums are by the hour, so the shortest is a
/// day.
const SPANS: [(&str, i64, i64); 4] = [
    ("1h", 1, 24),
    ("24h", 1, 24),
    ("7d", 6, 28),
    ("30d", 24, 30),
];
/// Values of a label that are shown, the largest first.
const VALUES: usize = 10;

#[derive(Default, Clone, Copy)]
struct Total {
    count: i64,
    total: i64,
}

impl Total {
    fn add(&mut self, sum: &Sum) {
        self.count += sum.count;
        self.total = self.total.saturating_add(sum.total);
    }

    fn json(self) -> Value {
        json!({ "count": self.count, "total": self.total })
    }
}

/// The values of one label, such as each product, the largest first.
fn by_label(sums: &[&Sum], label: &str) -> Value {
    let mut found: BTreeMap<String, Total> = BTreeMap::new();
    for sum in sums {
        let labels: BTreeMap<String, String> =
            serde_json::from_str(&sum.labels).unwrap_or_default();
        let value = labels.get(label).cloned().unwrap_or_default();
        found.entry(value).or_default().add(sum);
    }
    let mut found: Vec<_> = found.into_iter().collect();
    found.sort_by_key(|(_, total)| std::cmp::Reverse(total.total));
    let values: Vec<Value> = found
        .into_iter()
        .take(VALUES)
        .map(|(value, total)| json!({ "value": value, "count": total.count, "total": total.total }))
        .collect();
    json!({ "by": label, "values": values })
}

/// How often the app's pages were loaded since `since_ms`.
fn page_views(doing: &Doing, since_ms: i64) -> Result<i64, String> {
    let Some(reader) = doing.data.telemetry_reader()? else {
        return Ok(0);
    };
    let found = reader.summaries(since_ms)?;
    let views = found.get(&(Kind::File, PAGE_VIEWS.to_string()));
    Ok(views.map_or(0, |one| one.calls))
}

/// What the overview shows of the KPIs and the funnel.
pub fn report(doing: &Doing, query: &str) -> Done {
    let since = url::form_urlencoded::parse(query.as_bytes())
        .find(|(name, _)| name == "since")
        .map_or_else(|| "1h".into(), |(_, value)| value);
    let (_, step, steps) = SPANS
        .iter()
        .find(|(name, ..)| *name == since)
        .ok_or_else(|| invalid("Give 1h, 24h, 7d or 30d"))?;
    let chosen = chosen(doing).map_err(|problem| failed(&problem))?;
    let now = crate::report::now() / HOUR;
    let first = now / step * step - (steps - 1) * step;
    // Also the hour before this one, which "the last hour" needs.
    let recent = now - 1;
    let sums = match doing.data.has(METRICS) {
        true => {
            let metrics = doing.data.metrics().map_err(|problem| failed(&problem))?;
            metrics
                .since(first.min(recent))
                .map_err(|problem| failed(&problem))?
        }
        false => Vec::new(),
    };
    let declared = &doing.running.endpoints.app().metrics;
    let of = |name: &str| -> Vec<&Sum> {
        let named = sums.iter().filter(|sum| sum.name == name);
        named.filter(|sum| sum.hour >= first).collect()
    };
    let kpis: Vec<Value> = chosen
        .kpis
        .iter()
        .filter_map(|name| Some((name, declared.get(name)?)))
        .map(|(name, metric)| {
            let found = of(name);
            let mut series = vec![Total::default(); *steps as usize];
            let mut all = Total::default();
            for sum in &found {
                all.add(sum);
                if let Some(one) = series.get_mut(((sum.hour - first) / step) as usize) {
                    one.add(sum);
                }
            }
            let mut last = Total::default();
            let named = sums.iter().filter(|sum| sum.name == *name);
            for sum in named.filter(|sum| sum.hour >= recent) {
                last.add(sum);
            }
            let series: Vec<Value> = series
                .into_iter()
                .enumerate()
                .map(|(at, one)| {
                    let start = (first + at as i64 * step) * HOUR;
                    json!({ "startMs": start, "count": one.count, "total": one.total })
                })
                .collect();
            let labels: Vec<Value> = metric.by.iter().map(|by| by_label(&found, by)).collect();
            json!({
                "name": name,
                "description": metric.description,
                "money": metric.unit.is_some(),
                "lastHour": last.json(),
                "all": all.json(),
                "series": series,
                "labels": labels,
            })
        })
        .collect();
    let views = match chosen.funnel.iter().any(|one| one == PAGE_VIEWS_STEP) {
        true => page_views(doing, first * HOUR).map_err(|problem| failed(&problem))?,
        false => 0,
    };
    let funnel: Vec<Value> = chosen
        .funnel
        .iter()
        .map(|name| {
            let (title, count) = match declared.get(name) {
                Some(metric) => (
                    metric.description.as_str(),
                    of(name).iter().map(|sum| sum.count).sum(),
                ),
                None => ("Page views", views),
            };
            json!({ "step": name, "title": title, "count": count })
        })
        .collect();
    Ok(json!({
        "currency": chosen.currency,
        "hours": step * steps,
        "recentMs": recent * HOUR,
        "kpis": kpis,
        "funnel": funnel,
    }))
}

pub fn save(doing: &Doing, body: &[u8]) -> Done {
    let given: Given = read(body)?;
    let declared = &doing.running.endpoints.app().metrics;
    let unknown = given
        .kpis
        .iter()
        .chain(given.funnel.iter().filter(|step| *step != PAGE_VIEWS_STEP))
        .find(|name| !declared.contains_key(*name));
    if let Some(name) = unknown {
        return Err(refused(format!("The app declares no metric {name:?}")));
    }
    if given.funnel.len() > MOST_STEPS {
        return Err(refused(format!("A funnel has at most {MOST_STEPS} steps")));
    }
    let currency = given.currency.trim().to_uppercase();
    let is_code = currency.len() == 3 && currency.bytes().all(|byte| byte.is_ascii_uppercase());
    if !currency.is_empty() && !is_code {
        return Err(refused(
            "A currency is three letters, such as EUR, USD or JPY".into(),
        ));
    }
    let mut kpis = given.kpis;
    kpis.sort();
    kpis.dedup();
    let chosen = Chosen {
        kpis,
        funnel: given.funnel,
        currency,
    };
    let json = serde_json::to_string(&chosen).expect("is plain data");
    let metrics = doing.data.metrics().map_err(|problem| failed(&problem))?;
    let entry = doing.entry("kpis.change", "KPIs".into(), Some(json.clone()));
    doing.record(entry, || metrics.choose(KPIS, &json), |_| true)?;
    Ok(json!({ "done": "The KPIs are saved" }))
}
