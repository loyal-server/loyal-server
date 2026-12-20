//! The admins' rules over the metrics, and when each fired.

use app_data::ALERTS;
use app_data::alerts::{Alert, Metric, Rule};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Doing, Done, failed, invalid, missing, read, refused};

/// Alerts in one answer, at most: what fires, and the newest before.
const HISTORY: usize = 100;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Given {
    /// Of the rule to change.
    #[serde(default)]
    id: Option<String>,
    name: String,
    metric: String,
    /// All endpoints without one.
    #[serde(default)]
    endpoint: Option<String>,
    minutes: u32,
    below: bool,
    number: f64,
    #[serde(default)]
    paused: bool,
    /// Checked before, in production.
    #[serde(default, rename = "confirm")]
    _confirm: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Id {
    id: String,
    /// Checked before, in production.
    #[serde(default, rename = "confirm")]
    _confirm: bool,
}

fn endpoints<'a>(doing: &Doing<'a>) -> Vec<&'a str> {
    let all = doing.running.endpoints.app().endpoints.iter();
    all.map(|endpoint| endpoint.name.as_str()).collect()
}

fn alert_json(alert: &Alert) -> Value {
    json!({
        "rule": alert.rule,
        "name": alert.name,
        "startedMs": alert.started,
        "endedMs": alert.ended,
        "worst": alert.worst,
    })
}

pub fn list(doing: &Doing) -> Done {
    let endpoints = endpoints(doing);
    // Reading makes no file.
    let (rules, history) = match doing.data.has(ALERTS) {
        true => {
            let alerts = doing.data.alerts().map_err(|problem| failed(&problem))?;
            let rules = alerts.alert_rules().map_err(|problem| failed(&problem))?;
            let history = alerts.alerts(HISTORY);
            (rules, history.map_err(|problem| failed(&problem))?)
        }
        false => Default::default(),
    };
    let rules: Vec<Value> = rules
        .iter()
        .map(|rule| {
            let firing = history
                .iter()
                .find(|alert| alert.rule == rule.id && alert.ended.is_none());
            let name = rule.endpoint.as_deref();
            json!({
                "id": rule.id,
                "name": rule.name,
                "metric": rule.metric.name(),
                "endpoint": rule.endpoint,
                "minutes": rule.minutes,
                "below": rule.below,
                "number": rule.number,
                "paused": rule.paused,
                // Its endpoint is not in this version of the app.
                "gone": name.is_some_and(|name| !endpoints.contains(&name)),
                "firing": firing.map(alert_json),
            })
        })
        .collect();
    let history: Vec<Value> = history.iter().map(alert_json).collect();
    Ok(json!({ "rules": rules, "history": history, "endpoints": endpoints }))
}

pub fn save(doing: &Doing, is_new: bool, body: &[u8]) -> Done {
    let given: Given = read(body)?;
    let id = match (is_new, given.id) {
        (true, None) => crate::new_id(),
        (false, Some(id)) => id,
        _ => return Err(invalid("The request is not what the dashboard sends")),
    };
    let metric = Metric::parse(&given.metric).ok_or_else(|| invalid("Choose a metric"))?;
    let rule = Rule {
        id,
        name: given.name.trim().to_string(),
        metric,
        endpoint: given.endpoint.filter(|name| !name.is_empty()),
        minutes: given.minutes,
        below: given.below,
        number: given.number,
        paused: given.paused,
    };
    rule.check().map_err(refused)?;
    // A rule whose endpoint went can still be paused or renamed.
    if let Some(name) = &rule.endpoint
        && is_new
        && !endpoints(doing).contains(&name.as_str())
    {
        return Err(refused(format!("The app has no endpoint {name:?}")));
    }
    let alerts = doing.data.alerts().map_err(|problem| failed(&problem))?;
    let action = if is_new {
        "alerts.add"
    } else {
        "alerts.change"
    };
    let entry = doing.entry(action, rule.name.clone(), None);
    let now = crate::report::now();
    let change = || match is_new {
        true => alerts.add_alert_rule(&rule).map(|()| true),
        false => alerts.change_alert_rule(&rule, now),
    };
    match doing.record(entry, change, |found| *found)? {
        true => Ok(json!({ "done": format!("{} is saved", rule.name) })),
        false => Err(missing("such rule")),
    }
}

pub fn remove(doing: &Doing, body: &[u8]) -> Done {
    let Id { id, .. } = read(body)?;
    let alerts = doing.data.alerts().map_err(|problem| failed(&problem))?;
    let rules = alerts.alert_rules().map_err(|problem| failed(&problem))?;
    let Some(rule) = rules.into_iter().find(|rule| rule.id == id) else {
        return Err(missing("such rule"));
    };
    let entry = doing.entry("alerts.remove", rule.name.clone(), None);
    let now = crate::report::now();
    doing.record(entry, || alerts.remove_alert_rule(&id, now), |found| *found)?;
    Ok(json!({ "done": format!("{} is removed", rule.name) }))
}
