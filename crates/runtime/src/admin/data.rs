//! The app's data: tables, rows in pages, edits, queries, migrations and
//! snapshots. Everything goes through the app database's own threads, as one of
//! two users of its own: one that reads every table, and one that also writes
//! them. Neither can change tables or use the server's own.
//!
//! An edit names the row by its key, and also by its values as they were shown,
//! so that it changes nothing if someone else changed the row since. The audit
//! trail names the table, the key and the columns, but not the new values.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use app_data::admins::{Admin, Role};
use app_data::audit::{Actor, NewEntry};
use app_data::{Folder, Problem, Query, Table, looks_like_a_write};
use axum::body::Body;
use axum::http::{Method, Response, StatusCode};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Answer, Asked, Dashboard};
use crate::database::Queries;
use crate::http::{error, json_response, not_found, wrong_method};
use crate::log::log_error;

pub const PREFIX: &str = "/api/data";
/// For a query of the dashboard.
const QUERY_TIME: Duration = Duration::from_secs(5);
/// Shown of a query's result.
const MOST_ROWS: usize = 1000;
const PAGE: usize = 100;
/// Of what the audit trail keeps of SQL.
const MOST_SQL: usize = 2000;

type Done = std::result::Result<Value, Response<Body>>;

fn invalid(message: &str) -> Response<Body> {
    error(StatusCode::BAD_REQUEST, "invalid", message)
}

fn refused(message: &str) -> Response<Body> {
    error(StatusCode::BAD_REQUEST, "refused", message)
}

fn failed(problem: &str) -> Response<Body> {
    log_error!("the dashboard cannot use the data: {problem}");
    error(
        StatusCode::INTERNAL_SERVER_ERROR,
        "internal",
        "Internal error",
    )
}

/// What SQLite says, as an admin would understand it. Its words are about
/// endpoints.
fn database_problem(problem: Problem) -> Response<Body> {
    if problem.is_ours {
        return failed(&problem.message);
    }
    let message = problem
        .message
        .replace("this endpoint cannot", "the dashboard cannot");
    let message = match message.split_once(". To allow it,") {
        Some((first, _)) => first.to_string(),
        None => message,
    };
    refused(&message)
}

fn cut(text: &str, most: usize) -> String {
    match text.char_indices().nth(most) {
        Some((at, _)) => format!("{}…", &text[..at]),
        None => text.into(),
    }
}

/// `"name"`, for SQL.
fn quoted(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Asking {
    sql: String,
    /// Only owners may.
    #[serde(default)]
    write: bool,
    #[serde(default)]
    confirm: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Edit {
    table: String,
    /// Names the row, for updates and deletes.
    #[serde(default)]
    key: BTreeMap<String, Value>,
    /// The row as it was shown. It must still be so.
    #[serde(default)]
    before: BTreeMap<String, Value>,
    /// New values, for inserts and updates.
    #[serde(default)]
    after: BTreeMap<String, Value>,
    #[serde(default, rename = "confirm")]
    _confirm: bool,
}

/// What a page needs of the app.
struct Place {
    data: Arc<Folder>,
    queries: Arc<Queries>,
    admin: Admin,
}

pub async fn answer(dashboard: &Dashboard, asked: Asked) -> Answer {
    let admin = dashboard.admin(&asked, Role::Viewer)?;
    let path = asked.parts.uri.path().to_string();
    let is_post = asked.parts.method == Method::POST;
    let needs = match (path.as_str(), is_post) {
        ("/api/data" | "/api/data/rows", false) => Role::Viewer,
        ("/api/data/query", true) => Role::Viewer,
        (
            "/api/data/insert" | "/api/data/update" | "/api/data/delete" | "/api/data/snapshot",
            true,
        ) => Role::Admin,
        ("/api/data" | "/api/data/rows", true) => return Err(wrong_method("GET")),
        (_, false) if path != "/api/data" && path.starts_with("/api/data/") && is_known(&path) => {
            return Err(wrong_method("POST"));
        }
        _ => return Err(not_found()),
    };
    let admin = match needs {
        Role::Viewer => admin,
        role => dashboard.admin(&asked, role)?,
    };
    let Some(data) = dashboard.data.clone() else {
        let message = "There is no data without a data folder. Set DATA_DIR";
        return Err(error(StatusCode::NOT_FOUND, "no_data", message));
    };
    let Some(running) = dashboard.running() else {
        let message = "The app is not running yet";
        return Err(error(StatusCode::SERVICE_UNAVAILABLE, "busy", message));
    };
    let place = Place {
        data,
        queries: running.endpoints.queries().clone(),
        admin,
    };
    let is_production = dashboard.about().is_production();
    let confirmed = || {
        let body = serde_json::from_slice::<Value>(&asked.body).ok();
        body.and_then(|body| body.get("confirm").cloned()) == Some(Value::Bool(true))
    };
    let must_confirm = || {
        let message = "This is production. Confirm the change first";
        Err(error(StatusCode::PRECONDITION_REQUIRED, "confirm", message))
    };
    let value = match path.as_str() {
        "/api/data" => overview(&place).await?,
        "/api/data/rows" => rows(&place, asked.parts.uri.query().unwrap_or_default()).await?,
        "/api/data/query" => {
            let Ok(asking) = serde_json::from_slice::<Asking>(&asked.body) else {
                return Err(invalid("The request is not what the dashboard sends"));
            };
            if asking.write {
                dashboard.admin(&asked, Role::Owner)?;
                if is_production && !asking.confirm {
                    return must_confirm();
                }
            }
            query(&place, asking).await?
        }
        "/api/data/snapshot" => snapshot(&place).await?,
        _ => {
            if is_production && !confirmed() {
                return must_confirm();
            }
            let Ok(edit) = serde_json::from_slice::<Edit>(&asked.body) else {
                return Err(invalid("The request is not what the dashboard sends"));
            };
            change(&place, &path["/api/data/".len()..], edit).await?
        }
    };
    Ok(json_response(StatusCode::OK, value.to_string()))
}

fn is_known(path: &str) -> bool {
    ["query", "insert", "update", "delete", "snapshot"]
        .iter()
        .any(|one| path == format!("/api/data/{one}"))
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> crate::Result<T> + Send + 'static,
) -> std::result::Result<T, Response<Body>> {
    let done = tokio::task::spawn_blocking(work).await;
    let done = done.unwrap_or_else(|_| Err("the task failed".into()));
    done.map_err(|problem| failed(&problem))
}

async fn tables(data: &Arc<Folder>) -> std::result::Result<Vec<Table>, Response<Body>> {
    let data = data.clone();
    blocking(move || data.tables()).await
}

async fn overview(place: &Place) -> Done {
    let data = place.data.clone();
    let (tables, ran, snapshots) = blocking(move || {
        let snapshots = data.snapshots()?;
        let snapshots: Vec<Value> = snapshots
            .iter()
            .map(|one| json!({ "name": one.name, "createdMs": one.created, "bytes": one.size }))
            .collect();
        Ok((data.tables()?, data.history()?, snapshots))
    })
    .await?;
    let tables: Vec<Value> = tables
        .iter()
        .map(|table| {
            let columns: Vec<Value> = (table.columns.iter())
                .map(|column| {
                    json!({
                        "name": column.name,
                        "type": column.kind,
                        "notNull": column.not_null,
                        "default": column.default,
                        "key": column.key,
                    })
                })
                .collect();
            json!({
                "name": table.name,
                "view": table.is_view,
                "editable": key(table).is_some(),
                "columns": columns,
            })
        })
        .collect();
    let ran: Vec<Value> = ran
        .iter()
        .map(|one| {
            json!({
                "name": one.name,
                "appliedAt": one.applied_at,
                "appVersion": one.app_version,
                "rollbackSafe": one.is_rollback_safe,
            })
        })
        .collect();
    let program = std::env::current_exe().ok();
    let program = program.as_ref().and_then(|path| path.file_name());
    let program = program.map_or("my-app".into(), |name| name.to_string_lossy().into_owned());
    Ok(json!({
        "tables": tables,
        "migrations": ran,
        "snapshots": snapshots,
        "restore": format!("{program} snapshot restore"),
    }))
}

/// The columns that name a row: the primary key, or `rowid`. `None` for views
/// and tables whose rows cannot be named.
fn key(table: &Table) -> Option<Vec<String>> {
    if table.is_view {
        return None;
    }
    let key: Vec<String> = table.key().iter().map(|one| one.name.clone()).collect();
    if !key.is_empty() {
        return Some(key);
    }
    let has_own = table
        .columns
        .iter()
        .any(|one| one.name.eq_ignore_ascii_case("rowid"));
    (table.has_rowid && !has_own).then(|| vec!["rowid".into()])
}

async fn find(place: &Place, name: &str) -> std::result::Result<Table, Response<Body>> {
    let tables = tables(&place.data).await?;
    let table = tables.into_iter().find(|one| one.name == name);
    table.ok_or_else(|| {
        error(
            StatusCode::NOT_FOUND,
            "not_found",
            &format!("There is no table {name}"),
        )
    })
}

/// Runs queries on one state of the database, and gives each one's
/// `{ rows, bytes, changes }`.
async fn run(
    place: &Place,
    writes: bool,
    queries: Vec<Query>,
) -> std::result::Result<Vec<Value>, Response<Body>> {
    let until = Instant::now() + QUERY_TIME;
    let results = place.queries.dashboard(writes, queries, until).await;
    let results = results.map_err(database_problem)?;
    serde_json::from_str(&results).map_err(|problem| failed(&problem.to_string()))
}

fn plain(text: String, values: Vec<Value>) -> std::result::Result<Query, Response<Body>> {
    let values = values.into_iter().map(app_data::DatabaseValue::try_from);
    let values: std::result::Result<Vec<_>, _> = values.collect();
    let values = values.map_err(|_| invalid("A value is not one that a database holds"))?;
    Ok(Query {
        text,
        values,
        want: app_data::Want::All,
    })
}

async fn rows(place: &Place, query: &str) -> Done {
    let asked: BTreeMap<String, String> = url::form_urlencoded::parse(query.as_bytes())
        .into_owned()
        .collect();
    let name = asked
        .get("table")
        .ok_or_else(|| invalid("Choose a table"))?;
    let page: usize = match asked.get("page") {
        None => 0,
        Some(page) => page
            .parse()
            .map_err(|_| invalid("The page is a number, such as 2"))?,
    };
    let table = find(place, name).await?;
    let key = key(&table);
    let mut shown: Vec<&str> = table.columns.iter().map(|one| one.name.as_str()).collect();
    if matches!(key.as_deref(), Some([only]) if only == "rowid") {
        shown.insert(0, "rowid");
    }
    // Only names of the table's columns go into the SQL, and texts are values.
    let column = |name: &str| match shown.contains(&name) {
        true => Ok(quoted(name)),
        false => Err(invalid("The table has no such column")),
    };
    let has = |column: String| format!("instr(lower(CAST({column} AS TEXT)), lower(?)) > 0");
    let (mut conditions, mut values) = (Vec::new(), Vec::new());
    if let Some(text) = asked.get("search").filter(|text| !text.is_empty()) {
        let any: Vec<String> = shown.iter().map(|name| has(quoted(name))).collect();
        conditions.push(format!("({})", any.join(" OR ")));
        values.extend(shown.iter().map(|_| Value::from(text.as_str())));
    }
    for (name, text) in &asked {
        let Some(name) = name.strip_prefix("f.") else {
            continue;
        };
        if !text.is_empty() {
            conditions.push(has(column(name)?));
            values.push(Value::from(text.as_str()));
        }
    }
    let narrowed = match conditions.is_empty() {
        true => String::new(),
        false => format!(" WHERE {}", conditions.join(" AND ")),
    };
    // The key follows, so that each row has one place.
    let mut order = Vec::new();
    if let Some(sort) = asked.get("sort").filter(|sort| !sort.is_empty()) {
        let way = match asked.get("desc").is_some_and(|desc| desc == "1") {
            true => " DESC",
            false => " ASC",
        };
        order.push(format!("{}{way}", column(sort)?));
    }
    order.extend(key.iter().flatten().map(|one| quoted(one)));
    let order = match order.is_empty() {
        true => String::new(),
        false => format!(" ORDER BY {}", order.join(", ")),
    };
    let rowid = match key.as_deref() {
        Some([only]) if only == "rowid" => "rowid, ",
        _ => "",
    };
    let sql = format!(
        "SELECT {rowid}* FROM {}{narrowed}{order} LIMIT {} OFFSET {}",
        quoted(&table.name),
        PAGE + 1,
        page.saturating_mul(PAGE)
    );
    let mut results = run(place, false, vec![plain(sql, values)?]).await?;
    let mut result = results.pop().unwrap_or_default();
    let mut rows = result["rows"].take();
    let more = rows.as_array().is_some_and(|rows| rows.len() > PAGE);
    if let Some(rows) = rows.as_array_mut() {
        rows.truncate(PAGE);
    }
    let mut columns: Vec<&str> = table.columns.iter().map(|one| one.name.as_str()).collect();
    if !rowid.is_empty() {
        columns.insert(0, "rowid");
    }
    Ok(json!({
        "table": table.name,
        "columns": columns,
        "key": key,
        "rows": rows,
        "bytes": result["bytes"],
        "page": page,
        "more": more,
    }))
}

async fn query(place: &Place, asking: Asking) -> Done {
    let sql = asking.sql.trim().to_string();
    if sql.is_empty() {
        return Err(invalid("Write a query"));
    }
    if !asking.write && looks_like_a_write(&sql) {
        return Err(refused("This query writes. Owners can choose to let it"));
    }
    let entry = asking.write.then(|| NewEntry {
        actor: Actor::Admin(place.admin.id.clone()),
        action: "data.sql",
        subject: None,
        detail: Some(cut(&sql, MOST_SQL)),
        request: None,
    });
    let started = Instant::now();
    let running = run(place, asking.write, vec![plain(sql, Vec::new())?]);
    let mut results = match entry {
        Some(entry) => audited(place, entry, running, |_| true).await?,
        None => running.await?,
    };
    let mut result = results.pop().unwrap_or_default();
    let mut rows = result["rows"].take();
    let count = rows.as_array().map_or(0, Vec::len);
    if let Some(rows) = rows.as_array_mut() {
        rows.truncate(MOST_ROWS);
    }
    let columns: Vec<String> = match rows.get(0).and_then(Value::as_object) {
        Some(row) => row.keys().cloned().collect(),
        None => Vec::new(),
    };
    Ok(json!({
        "columns": columns,
        "rows": rows,
        "bytes": result["bytes"],
        "cut": count > MOST_ROWS,
        "changes": result["changes"],
        "tookMs": started.elapsed().as_secs_f64() * 1000.0,
    }))
}

/// Runs `work` after the entry is written. Without the entry, nothing happens.
async fn audited<T>(
    place: &Place,
    entry: NewEntry,
    work: impl Future<Output = std::result::Result<T, Response<Body>>>,
    done: impl FnOnce(&T) -> bool,
) -> std::result::Result<T, Response<Body>> {
    let data = place.data.clone();
    let (audit, id) = blocking(move || {
        let audit = data.audit()?;
        let id = audit.begin(&entry, app_data::now())?;
        Ok((audit, id))
    })
    .await?;
    let result = work.await;
    let is_done = result.as_ref().is_ok_and(done);
    tokio::task::spawn_blocking(move || {
        let _ = audit.end(id, is_done);
    });
    result
}

/// `"name" IS ?` for each, with the values.
fn conditions(
    table: &Table,
    names: &[String],
    given: &BTreeMap<String, Value>,
) -> std::result::Result<(Vec<String>, Vec<Value>), Response<Body>> {
    let mut parts = Vec::new();
    let mut values = Vec::new();
    for name in names {
        let value = given
            .get(name)
            .ok_or_else(|| invalid(&format!("Give the value of {name}")))?;
        parts.push(format!("{} IS ?", quoted(name)));
        values.push(value.clone());
    }
    for (name, value) in given {
        if names.contains(name) {
            continue;
        }
        if !table.columns.iter().any(|one| &one.name == name) {
            return Err(invalid(&format!("There is no column {name}")));
        }
        parts.push(format!("{} IS ?", quoted(name)));
        values.push(value.clone());
    }
    Ok((parts, values))
}

async fn change(place: &Place, action: &str, edit: Edit) -> Done {
    let table = find(place, &edit.table).await?;
    let Some(key) = key(&table) else {
        return Err(refused(&format!(
            "The rows of {} cannot be named, so the dashboard does not change them",
            table.name
        )));
    };
    for name in edit.after.keys() {
        if !table.columns.iter().any(|one| &one.name == name) {
            return Err(invalid(&format!("There is no column {name}")));
        }
    }
    let name = quoted(&table.name);
    let (sql, values) = match action {
        "insert" => {
            if edit.after.is_empty() {
                return Err(invalid("Give at least one value"));
            }
            let columns: Vec<String> = edit.after.keys().map(|one| quoted(one)).collect();
            let marks = vec!["?"; columns.len()].join(", ");
            let sql = format!(
                "INSERT INTO {name} ({}) VALUES ({marks})",
                columns.join(", ")
            );
            (sql, edit.after.values().cloned().collect())
        }
        "update" | "delete" => {
            let mut row = edit.before.clone();
            for (name, value) in &edit.key {
                row.insert(name.clone(), value.clone());
            }
            let (conditions, old) = conditions(&table, &key, &row)?;
            let condition = conditions.join(" AND ");
            if action == "delete" {
                (format!("DELETE FROM {name} WHERE {condition}"), old)
            } else {
                if edit.after.is_empty() {
                    return Err(invalid("Change at least one value"));
                }
                if let Some(name) = edit.after.keys().find(|one| key.contains(one)) {
                    return Err(refused(&format!(
                        "{name} names the row, so the dashboard does not change it"
                    )));
                }
                let set: Vec<String> = (edit.after.keys())
                    .map(|one| format!("{} = ?", quoted(one)))
                    .collect();
                let mut values: Vec<Value> = edit.after.values().cloned().collect();
                values.extend(old);
                (
                    format!("UPDATE {name} SET {} WHERE {condition}", set.join(", ")),
                    values,
                )
            }
        }
        _ => return Err(not_found()),
    };
    let key_text: Vec<String> = (key.iter())
        .filter_map(|name| Some(format!("{name}={}", edit.key.get(name)?)))
        .collect();
    let columns: Vec<&str> = edit.after.keys().map(String::as_str).collect();
    let detail = match action {
        "insert" => format!("columns {}", columns.join(", ")),
        "update" => format!("{}; columns {}", key_text.join(", "), columns.join(", ")),
        _ => key_text.join(", "),
    };
    let entry = NewEntry {
        actor: Actor::Admin(place.admin.id.clone()),
        action: match action {
            "insert" => "data.insert",
            "update" => "data.update",
            _ => "data.delete",
        },
        subject: Some(format!("table {}", table.name)),
        detail: Some(cut(&detail, 200)),
        request: None,
    };
    let query = plain(sql, values)?;
    let changes = |results: &Vec<Value>| {
        results
            .first()
            .map_or(0, |one| one["changes"].as_u64().unwrap_or(0))
    };
    let results = audited(place, entry, run(place, true, vec![query]), |results| {
        changes(results) > 0
    })
    .await?;
    if changes(&results) == 0 {
        let message = "The row has changed since it was shown, or is gone. Load it again";
        return Err(error(StatusCode::CONFLICT, "changed", message));
    }
    Ok(json!({ "changes": changes(&results) }))
}

async fn snapshot(place: &Place) -> Done {
    let data = place.data.clone();
    let admin = place.admin.id.clone();
    let name = blocking(move || {
        let audit = data.audit()?;
        let entry = NewEntry {
            actor: Actor::Admin(admin),
            action: "snapshot.create",
            subject: None,
            detail: None,
            request: None,
        };
        let id = audit.begin(&entry, app_data::now())?;
        let made = data.create_snapshot();
        let _ = match &made {
            Ok(name) => audit.end_about(id, true, name),
            Err(_) => audit.end(id, false),
        };
        made
    })
    .await?;
    Ok(json!({ "name": name }))
}
