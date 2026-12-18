//! Endpoints: what each one takes and returns, and calls as a chosen user or a
//! visitor. A call runs as if that user had made it, with their role and the
//! endpoint's checks and limits, and is in the logs with the way `admin`. It is
//! also in the audit trail, since it can change anything that the endpoint can.

use std::sync::Arc;
use std::time::Instant;

use app_data::admins::Role;
use app_data::audit::{Actor, NewEntry};
use axum::body::Body;
use axum::http::{Method, Response, StatusCode};
use http_body_util::BodyExt;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Answer, Asked, Dashboard};
use crate::auth::{Identity, Via};
use crate::http::{
    Endpoints, call_from_admin, error, json_response, not_found, record, wrong_method,
};
use crate::log::log_error;
use crate::request::{self, RequestId};

pub const LIST: &str = "/api/endpoints";
pub const CALL: &str = "/api/endpoints/call";
/// Of what the dashboard sends for a call. The endpoint's own limit applies too.
pub const CALL_KB: usize = 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Call {
    name: String,
    #[serde(default)]
    input: Value,
    /// The user's email address. Without it, a visitor calls.
    #[serde(default, rename = "as")]
    user: Option<String>,
    #[serde(default)]
    confirm: bool,
}

fn failed(problem: &str) -> Response<Body> {
    log_error!("the dashboard cannot call an endpoint: {problem}");
    error(
        StatusCode::INTERNAL_SERVER_ERROR,
        "internal",
        "Internal error",
    )
}

/// Whether calls may change something. A GET endpoint cannot write, as the build
/// checks.
fn may_change(method: &str) -> bool {
    method != "GET"
}

pub async fn answer(dashboard: &Dashboard, asked: Asked) -> Answer {
    let path = asked.parts.uri.path();
    let (role, method) = match path {
        LIST => (Role::Viewer, Method::GET),
        CALL => (Role::Admin, Method::POST),
        _ => {
            dashboard.admin(&asked, Role::Viewer)?;
            return Err(not_found());
        }
    };
    let admin = dashboard.admin(&asked, role)?;
    if asked.parts.method != method {
        return Err(wrong_method(method.as_str()));
    }
    let Some(running) = dashboard.running() else {
        let message = "The app is not running yet";
        return Err(error(StatusCode::SERVICE_UNAVAILABLE, "busy", message));
    };
    let endpoints = running.endpoints.clone();
    if path == LIST {
        let all: Vec<Value> = endpoints
            .app()
            .endpoints
            .iter()
            .map(|endpoint| {
                let mut value = serde_json::to_value(endpoint).unwrap_or_default();
                value["changes"] = may_change(&endpoint.method).into();
                value
            })
            .collect();
        let value = json!({ "endpoints": all, "roles": running.roles });
        return Ok(json_response(StatusCode::OK, value.to_string()));
    }

    let Ok(call) = serde_json::from_slice::<Call>(&asked.body) else {
        let message = "The request is not what the dashboard sends";
        return Err(error(StatusCode::BAD_REQUEST, "invalid", message));
    };
    let list = &endpoints.app().endpoints;
    let Some(index) = list.iter().position(|one| one.name == call.name) else {
        let message = format!("There is no endpoint {}", call.name);
        return Err(error(StatusCode::NOT_FOUND, "not_found", &message));
    };
    if dashboard.about().is_production() && may_change(&list[index].method) && !call.confirm {
        let message = "This is production. Confirm the call first";
        return Err(error(StatusCode::PRECONDITION_REQUIRED, "confirm", message));
    }
    let Some(data) = dashboard.data.clone() else {
        let message = "Calls are recorded in the data folder. Set DATA_DIR";
        return Err(error(StatusCode::NOT_FOUND, "no_data", message));
    };

    let id = RequestId::new();
    let name = call.name.clone();
    let looked_up = {
        let (endpoints, user) = (endpoints.clone(), call.user.clone());
        tokio::task::spawn_blocking(move || -> std::result::Result<_, Response<Body>> {
            let caller = match user {
                None => None,
                Some(email) => Some(find(&endpoints, email.trim())?),
            };
            let detail = match &caller {
                Some(caller) => format!("as user {}", caller.user.id),
                None => "as a visitor".into(),
            };
            let entry = NewEntry {
                actor: Actor::Admin(admin.id.clone()),
                action: "endpoint.call",
                subject: Some(name),
                detail: Some(detail),
                request: Some(id.number() as i64),
            };
            let audit = data.audit().map_err(|problem| failed(&problem))?;
            let begun = audit.begin(&entry, app_data::now());
            let begun = begun.map_err(|problem| failed(&problem))?;
            Ok((caller, audit, begun))
        })
    };
    let (caller, audit, begun) = looked_up.await.map_err(|_| failed("the task failed"))??;

    let started = Instant::now();
    let input = call.input.to_string();
    let calling = call_from_admin(&endpoints, index, caller, input.as_bytes());
    let (response, facts) = request::within(id, calling).await;
    let took = started.elapsed();
    let status = response.status().as_u16();
    record(
        id,
        started,
        list[index].method.clone(),
        call.name,
        Some(input.len() as i64),
        &response,
        facts,
        None,
    );
    tokio::task::spawn_blocking(move || {
        let _ = audit.end(begun, status < 400);
    });
    let bytes = match response.into_body().collect().await {
        Ok(body) => body.to_bytes(),
        Err(_) => Default::default(),
    };
    let body = serde_json::from_slice::<Value>(&bytes)
        .unwrap_or_else(|_| String::from_utf8_lossy(&bytes).into_owned().into());
    let value = json!({
        "status": status,
        "body": body,
        "tookMs": took.as_secs_f64() * 1000.0,
        "requestId": id.to_string(),
    });
    Ok(json_response(StatusCode::OK, value.to_string()))
}

/// The user, as their browser would make them a caller. Disabled users cannot call.
fn find(endpoints: &Arc<Endpoints>, email: &str) -> std::result::Result<Identity, Response<Body>> {
    let Some(users) = endpoints.auth.users() else {
        let message = "The app has no users, because app.config.ts declares no roles";
        return Err(error(StatusCode::BAD_REQUEST, "refused", message));
    };
    let user = users.find(email).map_err(|problem| failed(&problem))?;
    let Some(user) = user else {
        let message = format!("There is no user {email}");
        return Err(error(StatusCode::NOT_FOUND, "not_found", &message));
    };
    if users
        .is_disabled(&user.id)
        .map_err(|problem| failed(&problem))?
    {
        let message = format!("{email} is disabled, and cannot call anything");
        return Err(error(StatusCode::BAD_REQUEST, "refused", &message));
    }
    Ok(Identity {
        user,
        via: Via::Browser,
    })
}
