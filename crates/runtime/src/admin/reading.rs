//! What every admin may see: the overview, requests and lines, sums per endpoint,
//! and the audit trail. All of it is read from files that the server writes, as
//! `my-app logs`, `stats` and `audit` read them.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use app_data::audit::Filter as AuditFilter;
use app_data::telemetry::{Filter, Kind, PAGE_VIEWS, Reader, Recorded, Summary, Times};
use app_data::{AUDIT, Folder, Look, SYSTEM, State, TOO_LONG};
use axum::body::Body;
use axum::http::{Method, Response, StatusCode};
use serde_json::{Value, json};

use super::{Answer, Asked};
use crate::http::{error, json_response, wrong_method};
use crate::log::log_error;
use crate::report::{self, Names};
use crate::request::RequestId;

/// Entries in one answer, at most.
const MOST: usize = 500;
const DEFAULT: usize = 50;

pub const PATHS: [&str; 5] = [
    "/api/overview",
    "/api/series",
    "/api/logs",
    "/api/stats",
    "/api/audit",
];

type Done = std::result::Result<Value, Response<Body>>;

fn invalid(message: &str) -> Response<Body> {
    error(StatusCode::BAD_REQUEST, "invalid", message)
}

fn failed(problem: &str) -> Response<Body> {
    log_error!("the dashboard cannot read the data folder: {problem}");
    error(
        StatusCode::INTERNAL_SERVER_ERROR,
        "internal",
        "Internal error",
    )
}

/// From the query, such as `since=1h&errors=1`.
fn query(asked: &Asked) -> HashMap<String, String> {
    let query = asked.parts.uri.query().unwrap_or_default();
    url::form_urlencoded::parse(query.as_bytes())
        .into_owned()
        .collect()
}

fn since(
    query: &HashMap<String, String>,
    default: Option<&str>,
) -> std::result::Result<Option<i64>, Response<Body>> {
    let text = query
        .get("since")
        .map(String::as_str)
        .filter(|text| !text.is_empty())
        .or(default);
    let Some(text) = text else {
        return Ok(None);
    };
    let length =
        report::duration(text).ok_or_else(|| invalid("Give a time such as 30m, 12h or 7d"))?;
    Ok(Some(report::now() - length))
}

/// What a table of the dashboard asks for. `None` for a plain list, as the
/// commands and the admin MCP read it.
fn look(query: &HashMap<String, String>) -> Option<Look> {
    let columns: BTreeMap<String, String> = query
        .iter()
        .filter_map(|(name, value)| Some((name.strip_prefix("f.")?.to_string(), value.clone())))
        .collect();
    let asks = ["search", "sort", "page"];
    if columns.is_empty() && !asks.iter().any(|name| query.contains_key(*name)) {
        return None;
    }
    let text = |name: &str| query.get(name).cloned().unwrap_or_default();
    Some(Look {
        text: text("search"),
        columns,
        sort: text("sort"),
        descending: text("desc") == "1",
        page: query
            .get("page")
            .and_then(|page| page.parse().ok())
            .unwrap_or(0),
        size: limit(query),
    })
}

/// A search that was stopped is for the person to narrow.
fn searched(problem: String) -> Response<Body> {
    match problem == TOO_LONG {
        true => error(StatusCode::BAD_REQUEST, "too_long", &problem),
        false => failed(&problem),
    }
}

fn limit(query: &HashMap<String, String>) -> usize {
    let limit = query.get("limit").and_then(|limit| limit.parse().ok());
    limit.unwrap_or(DEFAULT).clamp(1, MOST)
}

/// Reads wait for the disk.
/// `problems` counts the known security problems of this runtime.
pub async fn answer(
    data: Option<Arc<Folder>>,
    asked: Asked,
    started: i64,
    problems: usize,
) -> Answer {
    if asked.parts.method != Method::GET {
        return Err(wrong_method("GET"));
    }
    let path = asked.parts.uri.path().to_string();
    let query = query(&asked);
    let read = tokio::task::spawn_blocking(move || {
        let Some(data) = data else {
            let message = "Nothing is recorded without a data folder. Set DATA_DIR";
            return Err(error(StatusCode::NOT_FOUND, "no_data", message));
        };
        match path.as_str() {
            "/api/overview" => overview(&data, &query, started, problems),
            "/api/series" => series(&data, &query),
            "/api/logs" => logs(&data, &query),
            "/api/stats" => stats(&data, &query),
            _ => audit(&data, &query),
        }
    });
    let value = read
        .await
        .unwrap_or_else(|_| Err(failed("the task failed")))?;
    Ok(json_response(StatusCode::OK, value.to_string()))
}

/// The times that the overview can show: their name, the minutes of each step,
/// and how many steps.
const SPANS: [(&str, i64, usize); 4] = [
    ("1h", 1, 60),
    ("24h", 15, 96),
    ("7d", 120, 84),
    ("30d", 360, 120),
];
/// Endpoints in each of the top lists.
const TOP: usize = 5;
/// Errors need attention above this share of the calls, in percent, once there
/// are enough calls to say.
const MANY_ERRORS: i64 = 5;
const ENOUGH_CALLS: i64 = 20;

/// The endpoints with the most of something, those with none left out.
fn top(
    names: &BTreeMap<(Kind, String), Summary>,
    by: impl Fn(&Summary) -> f64,
    show: impl Fn(&Summary) -> Value,
) -> Vec<Value> {
    let mut found: Vec<_> = names
        .iter()
        .filter(|((kind, _), summary)| *kind == Kind::Endpoint && by(summary) > 0.0)
        .map(|((_, name), summary)| (by(summary), name, summary))
        .collect();
    // Those that are equal stay in the order of their names.
    found.sort_by(|one, other| other.0.total_cmp(&one.0));
    found
        .into_iter()
        .take(TOP)
        .map(|(_, name, summary)| json!({ "name": name, "value": show(summary) }))
        .collect()
}

fn charts(
    reader: &Reader,
    since: &str,
    now: i64,
    endpoint: Option<&str>,
) -> std::result::Result<Value, Response<Body>> {
    let (_, minutes, count) = SPANS
        .iter()
        .find(|(name, ..)| *name == since)
        .ok_or_else(|| invalid("Give 1h, 24h, 7d or 30d"))?;
    let found = reader
        .over_time(now, *minutes, *count, endpoint)
        .map_err(|problem| failed(&problem))?;
    let milliseconds = |took: &Times, share| took.percentile(share).map(|micros| micros / 1000.0);
    let series: Vec<Value> = found
        .buckets
        .iter()
        .map(|bucket| {
            json!({
                "startMs": bucket.start_ms,
                "calls": bucket.calls,
                "errors": bucket.errors,
                "refused": bucket.refused,
                "p50Ms": milliseconds(&bucket.took, 0.5),
                "p95Ms": milliseconds(&bucket.took, 0.95),
            })
        })
        .collect();
    let slow = |summary: &Summary| milliseconds(&summary.took, 0.95).unwrap_or_default();
    Ok(json!({
        "series": series,
        "stepMs": minutes * 60_000,
        "top": {
            "calls": top(&found.names, |one| one.calls as f64, |one| one.calls.into()),
            "slow": top(&found.names, slow, |one| slow(one).into()),
            "errors": top(&found.names, |one| one.errors as f64, |one| one.errors.into()),
        },
    }))
}

/// One endpoint's calls over a time, step by step.
fn series(data: &Folder, query: &HashMap<String, String>) -> Done {
    let endpoint = query.get("endpoint").filter(|name| !name.is_empty());
    let endpoint = endpoint.ok_or_else(|| invalid("Name an endpoint"))?;
    let since = query.get("since").map_or("1h", String::as_str);
    let Some(reader) = data
        .telemetry_reader()
        .map_err(|problem| failed(&problem))?
    else {
        return Ok(json!({ "series": [] }));
    };
    let mut found = charts(&reader, since, report::now(), Some(endpoint))?;
    Ok(json!({ "series": found["series"].take(), "stepMs": found["stepMs"].take() }))
}

fn overview(data: &Folder, query: &HashMap<String, String>, started: i64, problems: usize) -> Done {
    let now = report::now();
    let hour = now - 3_600_000;
    let since = query.get("since").map_or("1h", String::as_str);
    if !SPANS.iter().any(|(name, ..)| *name == since) {
        return Err(invalid("Give 1h, 24h, 7d or 30d"));
    }
    let mut value = json!({
        "startedMs": started,
        "nowMs": now,
        "dataBytes": data.size(),
    });
    // What needs an admin, the most urgent first, and where to look.
    let mut attention = Vec::new();
    if problems > 0 {
        attention.push(json!({ "kind": "security", "count": problems }));
    }
    for alert in super::firing(data) {
        attention.push(json!({
            "kind": "alert",
            "count": 1,
            "name": alert.name,
            "where": "/alerts",
        }));
    }
    if let Some(reader) = data
        .telemetry_reader()
        .map_err(|problem| failed(&problem))?
    {
        let summaries = reader.summaries(hour).map_err(|problem| failed(&problem))?;
        let (mut calls, mut errors, mut refused, mut limits) = (0, 0, 0, 0);
        for summary in summaries.values() {
            calls += summary.calls;
            errors += summary.errors;
            refused += summary.refused;
            limits += summary.limited;
        }
        let dropped = reader.dropped(hour).map_err(|problem| failed(&problem))?;
        if dropped > 0 {
            attention.push(json!({ "kind": "dropped", "count": dropped, "where": "/metrics" }));
        }
        if calls >= ENOUGH_CALLS && errors * 100 > calls * MANY_ERRORS {
            attention.push(json!({
                "kind": "errors",
                "count": errors,
                "calls": calls,
                "where": "/logs?errors=1&since=1h",
            }));
        }
        if limits > 0 {
            attention.push(json!({ "kind": "limits", "count": limits, "where": "/metrics" }));
        }
        value["charts"] = charts(&reader, since, now, None)?;
        let views = summaries.get(&(Kind::File, PAGE_VIEWS.to_string()));
        value["lastHour"] = json!({
            "views": views.map_or(0, |one| one.calls),
            "calls": calls,
            "errors": errors,
            "refused": refused,
            "limits": limits,
            "dropped": dropped,
        });
    }
    if data.has(SYSTEM) {
        let users = data
            .users()
            .and_then(|users| users.list(crate::auth::now()));
        let users = users.map_err(|problem| failed(&problem))?;
        let invited = users
            .iter()
            .filter(|one| matches!(one.state, State::Invited(_)))
            .count();
        let disabled = users
            .iter()
            .filter(|one| one.state == State::Disabled)
            .count();
        value["users"] = json!({
            "accounts": users.len() - invited,
            "invited": invited,
            "disabled": disabled,
        });
    }
    value["attention"] = attention.into();
    let admins = data.admins().and_then(|admins| admins.list());
    value["admins"] = admins.map_err(|problem| failed(&problem))?.len().into();
    Ok(value)
}

fn logs(data: &Folder, query: &HashMap<String, String>) -> Done {
    let since_ms = since(query, None)?;
    let Some(mut reader) = data
        .telemetry_reader()
        .map_err(|problem| failed(&problem))?
    else {
        return Ok(json!({ "entries": [], "dropped": 0 }));
    };
    if let Some(id) = query.get("request").filter(|id| !id.is_empty()) {
        let id = RequestId::parse(id).ok_or_else(|| invalid("That is not the ID of a request"))?;
        let id = id.number() as i64;
        let (request, lines) = reader.request(id).map_err(|problem| failed(&problem))?;
        if request.is_none() && lines.is_empty() {
            let message = "No such request was recorded. It may have been deleted already";
            return Err(error(StatusCode::NOT_FOUND, "not_recorded", message));
        }
        return Ok(json!({ "entries": [report::recorded_json(id, request.as_ref(), &lines)] }));
    }
    let filter = Filter {
        since_ms,
        name: query
            .get("endpoint")
            .filter(|name| !name.is_empty())
            .cloned(),
        errors: query
            .get("errors")
            .is_some_and(|errors| errors == "1" || errors == "true"),
        limit: limit(query),
    };
    let look = look(query);
    let (found, more) = match &look {
        Some(look) => reader.search(&filter, look).map_err(searched)?,
        None => (
            reader.recent(&filter).map_err(|problem| failed(&problem))?,
            false,
        ),
    };
    let entries: Vec<Value> = found
        .iter()
        .map(|recorded| match recorded {
            Recorded::Request(request, lines) => {
                report::recorded_json(request.id, Some(request), lines)
            }
            Recorded::Line(line) => report::line_json(line),
        })
        .collect();
    let dropped = reader
        .dropped(since_ms.unwrap_or(0))
        .map_err(|problem| failed(&problem))?;
    let page = look.map_or(0, |look| look.page);
    Ok(json!({ "entries": entries, "dropped": dropped, "page": page, "more": more }))
}

fn stats(data: &Folder, query: &HashMap<String, String>) -> Done {
    let since_ms = since(query, Some("1h"))?.expect("has a default");
    let Some(reader) = data
        .telemetry_reader()
        .map_err(|problem| failed(&problem))?
    else {
        return Ok(json!({ "rows": [], "dropped": 0 }));
    };
    let summaries = reader
        .summaries(since_ms)
        .map_err(|problem| failed(&problem))?;
    let rows: Vec<Value> = summaries
        .iter()
        .map(|((kind, name), summary)| report::summary_json(*kind, name, summary))
        .collect();
    let dropped = reader
        .dropped(since_ms)
        .map_err(|problem| failed(&problem))?;
    Ok(json!({ "rows": rows, "dropped": dropped }))
}

fn audit(data: &Folder, query: &HashMap<String, String>) -> Done {
    if !data.has(AUDIT) {
        return Ok(json!({ "entries": [] }));
    }
    let names = Names::of(data);
    let about = match query
        .get("user")
        .map(|user| user.trim())
        .filter(|user| !user.is_empty())
    {
        Some(user) => names.about(user).map_err(|problem| failed(&problem))?,
        None => Vec::new(),
    };
    let filter = AuditFilter {
        since_ms: since(query, None)?,
        about,
        limit: limit(query),
    };
    let audit = data.audit().map_err(|problem| failed(&problem))?;
    let look = look(query);
    let (entries, more) = match &look {
        Some(look) => audit
            .search(&filter, look, &|part| names.named(part))
            .map_err(searched)?,
        None => (
            audit.entries(&filter).map_err(|problem| failed(&problem))?,
            false,
        ),
    };
    let entries: Vec<Value> = entries
        .iter()
        .map(|entry| report::entry_json(entry, &names))
        .collect();
    let page = look.map_or(0, |look| look.page);
    Ok(json!({ "entries": entries, "page": page, "more": more }))
}
