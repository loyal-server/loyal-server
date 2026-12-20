//! The admin MCP at `/mcp` of the admin listener, for the operator's agent. Owners
//! make its tokens in the dashboard. Every tool reads what a viewer of the
//! dashboard sees, through the dashboard's own API, and none changes anything.
//!
//! Rows of the app's data are not among them: text that users wrote could
//! instruct the operator's agent. Logs are, since they are what it needs.

use std::sync::Arc;

use app_data::admins::Admin;
use axum::body::{Body, to_bytes};
use axum::extract::Request;
use axum::http::header::{self, HeaderValue};
use axum::http::request::Parts;
use axum::http::{Method, Response, StatusCode};
use http_body_util::{BodyExt, Limited};
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation,
    ListToolsResult, PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool,
    ToolAnnotations,
};
use rmcp::service::RequestContext;
use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};
use rmcp::{ErrorData, RoleServer, ServerHandler};
use serde_json::{Map, Value, json};
use tower_service::Service;

use super::{BODY_KB, BODY_TIME, Dashboard, Site};
use crate::http::{error, wrong_method};
use crate::log::log_warn;

pub const PATH: &str = "/mcp";

/// Marks a request of the dashboard's API that a token makes. It reads as a
/// viewer, whoever made the token.
#[derive(Clone)]
pub struct ByToken(pub Admin);

/// What the tools need of the request.
#[derive(Clone)]
struct Caller {
    admin: Admin,
    site: Site,
}

/// What a tool takes: its name, the type, and what it means.
type Argument = (&'static str, &'static str, &'static str);

const SINCE: Argument = ("since", "string", "How far back, such as 30m, 12h or 7d");
const LIMIT: Argument = ("limit", "integer", "At most this many entries, up to 500");

/// Each tool is a `GET` of the dashboard's API, with its arguments as the query.
pub const TOOLS: [(&str, &str, &str, &[Argument]); 8] = [
    (
        "overview",
        "/api/overview",
        "The app's version, environment and uptime, calls and errors of the last hour, users and admins",
        &[],
    ),
    (
        "logs",
        "/api/logs",
        "Recent requests with their log lines, the newest first, or one request by its ID",
        &[
            SINCE,
            ("endpoint", "string", "Only requests of this endpoint"),
            ("errors", "boolean", "Only requests that failed"),
            (
                "request",
                "string",
                "One request, by the ID that errors show",
            ),
            LIMIT,
        ],
    ),
    (
        "metrics",
        "/api/stats",
        "Calls, errors, refusals, limits and times for each endpoint and page",
        &[(
            SINCE.0,
            SINCE.1,
            "How far back, such as 30m, 12h or 7d. The last hour if left out",
        )],
    ),
    (
        "audit",
        "/api/audit",
        "Who changed what: admins, operators' commands and users' own changes, the newest first",
        &[
            SINCE,
            (
                "user",
                "string",
                "Only entries about this user, by email or ID",
            ),
            LIMIT,
        ],
    ),
    (
        "endpoints",
        "/api/endpoints",
        "The app's endpoints, with who may call them, their schemas, errors and limits",
        &[],
    ),
    (
        "tables",
        "/api/data",
        "The tables of the app's database with their columns, the migrations that ran, and snapshots. No rows",
        &[],
    ),
    (
        "settings",
        "/api/settings",
        "The app's settings and features, with what each is set to",
        &[],
    ),
    (
        "users",
        "/api/users",
        "The app's users, with their roles and whether they are signed in, invited or disabled",
        &[],
    ),
];

fn tool((name, _, description, arguments): &(&str, &str, &str, &[Argument])) -> Tool {
    let properties: Map<String, Value> = arguments
        .iter()
        .map(|(name, kind, about)| {
            (
                name.to_string(),
                json!({ "type": kind, "description": about }),
            )
        })
        .collect();
    let schema =
        json!({ "type": "object", "properties": properties, "additionalProperties": false });
    let Value::Object(schema) = schema else {
        unreachable!("is an object")
    };
    Tool::new(name.to_string(), description.to_string(), Arc::new(schema)).with_annotations(
        ToolAnnotations::new()
            .read_only(true)
            .destructive(false)
            .open_world(false),
    )
}

fn tool_error(text: &str) -> Result<CallToolResponse, ErrorData> {
    Ok(CallToolResult::error(vec![ContentBlock::text(text)]).into())
}

/// The query of a tool's call. Only what the tool takes.
fn query(arguments: &[Argument], given: &Map<String, Value>) -> Result<String, ErrorData> {
    let mut query = url::form_urlencoded::Serializer::new(String::new());
    for (name, value) in given {
        let Some((_, kind, _)) = arguments.iter().find(|(known, ..)| known == name) else {
            let message = format!("The tool takes no argument {name}");
            return Err(ErrorData::invalid_params(message, None));
        };
        let text = match (*kind, value) {
            (_, Value::Null) => continue,
            ("string", Value::String(text)) => text.clone(),
            ("boolean", Value::Bool(is)) => if *is { "1" } else { "0" }.to_string(),
            ("integer", Value::Number(number)) if number.is_u64() => number.to_string(),
            _ => {
                let message = format!("{name} must be of the type {kind}");
                return Err(ErrorData::invalid_params(message, None));
            }
        };
        query.append_pair(name, &text);
    }
    Ok(query.finish())
}

#[derive(Clone)]
struct Tools {
    dashboard: Arc<Dashboard>,
}

fn caller(context: &RequestContext<RoleServer>) -> Result<Caller, ErrorData> {
    let parts = context.extensions.get::<Parts>();
    let caller = parts.and_then(|parts| parts.extensions.get::<Caller>());
    caller
        .cloned()
        .ok_or_else(|| ErrorData::internal_error("the call has no caller", None))
}

impl ServerHandler for Tools {
    fn get_info(&self) -> ServerConfig {
        let about = self.dashboard.about();
        let name = match &about.environment {
            Some(environment) => format!("{} admin ({environment})", about.app),
            None => format!("{} admin", about.app),
        };
        let capabilities = ServerCapabilities::builder().enable_tools().build();
        ServerConfig::new(capabilities).with_server_info(Implementation::new(name, about.version))
    }

    async fn list_tools(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult::with_all_items(
            TOOLS.iter().map(tool).collect(),
        ))
    }

    fn get_tool(&self, name: &str) -> Option<Tool> {
        TOOLS.iter().find(|one| one.0 == name).map(tool)
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let Caller { admin, site } = caller(&context)?;
        let Some((_, path, _, arguments)) = TOOLS.iter().find(|one| one.0 == request.name) else {
            let message = format!("There is no tool {}", request.name);
            return Err(ErrorData::invalid_params(message, None));
        };
        let query = query(arguments, &request.arguments.unwrap_or_default())?;
        let uri = match query.is_empty() {
            true => path.to_string(),
            false => format!("{path}?{query}"),
        };
        // Only ever a read, by a viewer.
        let asking = Request::builder().method(Method::GET).uri(uri).body(());
        let (mut parts, ()) = asking
            .map_err(|_| ErrorData::internal_error("the request cannot be made", None))?
            .into_parts();
        parts.extensions.insert(ByToken(admin));
        let asked = super::Asked {
            parts,
            site,
            body: Vec::new(),
        };
        let response = self
            .dashboard
            .api(asked)
            .await
            .unwrap_or_else(|response| response);
        let status = response.status();
        let body = to_bytes(response.into_body(), usize::MAX).await;
        let body = body.unwrap_or_default();
        let value: Value = serde_json::from_slice(&body).unwrap_or_default();
        if status != StatusCode::OK {
            let message = value["error"]["message"].as_str();
            return tool_error(message.unwrap_or("The dashboard could not answer"));
        }
        let text = String::from_utf8_lossy(&body).into_owned();
        let mut result = CallToolResult::success(vec![ContentBlock::text(text)]);
        if value.is_object() {
            result.structured_content = Some(value);
        }
        Ok(result.into())
    }
}

fn unauthorized(message: &str) -> Response<Body> {
    let mut response = error(StatusCode::UNAUTHORIZED, "sign_in_required", message);
    response.headers_mut().insert(
        header::WWW_AUTHENTICATE,
        HeaderValue::from_static("Bearer realm=\"admin\""),
    );
    response
}

pub async fn answer(dashboard: Arc<Dashboard>, request: Request) -> Response<Body> {
    let Some(site) = Site::of(request.headers(), dashboard.url.as_ref()) else {
        let message = "Reach the admin MCP at localhost, or at the dashboard's own address";
        return error(StatusCode::MISDIRECTED_REQUEST, "wrong_host", message);
    };
    // Nothing is sent unasked, so there are no streams to open.
    if request.method() != Method::POST {
        return wrong_method("POST");
    }
    // A web page could send this from a browser. Agents send no origin.
    let origin = request.headers().get(header::ORIGIN);
    if origin.is_some_and(|origin| origin.as_bytes() != site.origin.as_bytes()) {
        let message = "Web pages cannot reach the admin MCP";
        return error(StatusCode::FORBIDDEN, "wrong_origin", message);
    }
    let Some(data) = dashboard.data.clone() else {
        let message = "The admin MCP needs a data folder for its tokens. Set DATA_DIR";
        return error(StatusCode::NOT_FOUND, "no_data", message);
    };
    let Some(token) = crate::auth::bearer(request.headers()).map(crate::auth::hash) else {
        return unauthorized("Send a token that an owner made in the dashboard");
    };
    let found = tokio::task::spawn_blocking(move || {
        data.admins()
            .and_then(|admins| admins.token_admin(&token, crate::auth::now()))
    })
    .await
    .unwrap_or_else(|_| Err("the task failed".into()));
    let admin = match found {
        Ok(Some(admin)) => admin,
        Ok(None) => return unauthorized("The token is unknown or has ended"),
        Err(problem) => {
            log_warn!("tokens of the admin MCP cannot be read: {problem}");
            return error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal",
                "Internal error",
            );
        }
    };

    let (mut parts, body) = request.into_parts();
    let reading = Limited::new(body, BODY_KB * 1024).collect();
    let body = match tokio::time::timeout(BODY_TIME, reading).await {
        Ok(Ok(body)) => body.to_bytes(),
        Ok(Err(_)) => {
            let message = format!("The request is larger than {BODY_KB} kB");
            return error(StatusCode::PAYLOAD_TOO_LARGE, "too_large", &message);
        }
        Err(_) => {
            let message = "The request took too long to arrive";
            return error(StatusCode::REQUEST_TIMEOUT, "too_slow", message);
        }
    };
    if body.first() == Some(&b'[') {
        let text = "Send one message at a time";
        return error(StatusCode::BAD_REQUEST, "invalid_request", text);
    }
    parts.extensions.insert(Caller { admin, site });
    // Its own check of the host, which ours has done already.
    let host = parts
        .headers
        .get(header::HOST)
        .and_then(|host| host.to_str().ok());
    let config = StreamableHttpServerConfig::default()
        .with_legacy_session_mode(false)
        .with_json_response(true)
        .with_allowed_hosts([host.unwrap_or_default().to_string()]);
    let tools = Tools { dashboard };
    let mut service: StreamableHttpService<Tools, LocalSessionManager> =
        StreamableHttpService::new(move || Ok(tools.clone()), Default::default(), config);
    let request = Request::from_parts(parts, Body::from(body));
    match service.call(request).await {
        Ok(response) => response.map(Body::new),
        Err(never) => match never {},
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Names of browsers and agents, which others choose, must not reach the
    /// operator's agent.
    #[test]
    fn no_tool_reads_who_is_active() {
        assert!(
            TOOLS
                .iter()
                .all(|(_, path, ..)| *path != super::super::active::PATH)
        );
    }
}
