//! What every admin may see: the overview, requests and lines, sums per endpoint,
//! and the audit trail. All of it is read from files that the server writes, as
//! `my-app logs`, `stats` and `audit` read them.

use std::collections::HashMap;
use std::sync::Arc;

use app_data::audit::Filter as AuditFilter;
use app_data::telemetry::{Filter, Recorded};
use app_data::{AUDIT, Folder, SYSTEM, State};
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

pub const PATHS: [&str; 4] = ["/api/overview", "/api/logs", "/api/stats", "/api/audit"];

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

fn limit(query: &HashMap<String, String>) -> usize {
    let limit = query.get("limit").and_then(|limit| limit.parse().ok());
    limit.unwrap_or(DEFAULT).clamp(1, MOST)
}

/// Reads wait for the disk.
pub async fn answer(data: Option<Arc<Folder>>, asked: Asked, started: i64) -> Answer {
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
            "/api/overview" => overview(&data, started),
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

fn overview(data: &Folder, started: i64) -> Done {
    let hour = report::now() - 3_600_000;
    let mut value = json!({
        "startedMs": started,
        "nowMs": report::now(),
        "dataBytes": data.size(),
    });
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
        value["lastHour"] = json!({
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
    let admins = data.admins().and_then(|admins| admins.list());
    value["admins"] = admins.map_err(|problem| failed(&problem))?.len().into();
    Ok(value)
}

fn logs(data: &Folder, query: &HashMap<String, String>) -> Done {
    let since_ms = since(query, None)?;
    let Some(reader) = data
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
    let found = reader.recent(&filter).map_err(|problem| failed(&problem))?;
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
    Ok(json!({ "entries": entries, "dropped": dropped }))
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
    let entries = audit.entries(&filter).map_err(|problem| failed(&problem))?;
    let entries: Vec<Value> = entries
        .iter()
        .map(|entry| report::entry_json(entry, &names))
        .collect();
    Ok(json!({ "entries": entries }))
}
