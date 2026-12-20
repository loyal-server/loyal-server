//! Which of the app's metrics are key ones, the steps of the funnel, and the
//! currency of money. Each dashboard has its own.

use app_data::METRICS;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{Doing, Done, failed, read, refused};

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
