//! The app's MCP service at `/mcp`, for the agents that users connect. Its tools
//! are the endpoints that the developer exposes. Who may call is checked here,
//! before `rmcp` sees the request, since only an HTTP 401 or 403 makes a client
//! ask its user.

use std::sync::{Arc, Mutex};

use axum::body::{Body, to_bytes};
use axum::extract::Request;
use axum::http::header::{self, HeaderValue};
use axum::http::request::Parts;
use axum::http::{Method, Response, StatusCode};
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

use app_data::admins::AgentsOff;

use crate::app::Endpoint;
use crate::auth::agents::{RESOURCE_METADATA, agent_scopes};
use crate::auth::{Identity, Via, admits, bearer, hash, now};
use crate::http::{Endpoints, Server, call_from_agent, error, not_found, read, wrong_method};
use crate::log::log_warn;
use crate::request::{self, Facts, Kind, RequestId, Way, Writing};
use crate::room::Room;

/// Beyond the largest input of a tool, for the message around it.
const ENVELOPE_KB: usize = 16;

/// What the gate learned, for the tools.
#[derive(Clone)]
struct Agent {
    caller: Identity,
    /// Why a call is refused before it runs, as a tool error.
    refusal: Option<String>,
    /// What operators turned off, which the list leaves out.
    off: AgentsOff,
    id: Option<RequestId>,
    writing: Option<Writing>,
    /// What the call adds to the request's row in the telemetry. `rmcp` runs
    /// tools in a task of their own, which does not see the request's.
    facts: Arc<Mutex<Option<Facts>>>,
}

fn is_tool(endpoint: &Endpoint, name: &str) -> bool {
    endpoint.mcp.is_some() && endpoint.name == name
}

/// The tool that an endpoint is for agents.
fn tool(endpoint: &Endpoint) -> Tool {
    let object = |value: Value| match value {
        Value::Object(object) => Some(object),
        _ => None,
    };
    let schema = |schema| serde_json::to_value(schema).ok().and_then(object);
    let input = endpoint.input.as_ref().and_then(schema);
    let input = input.unwrap_or_else(|| {
        let empty = json!({ "type": "object", "properties": {}, "additionalProperties": false });
        object(empty).expect("is an object")
    });
    let description = endpoint.description.clone().unwrap_or_default();
    let read_only = endpoint.mcp.as_ref().is_some_and(|mcp| mcp.read_only);
    let mut tool = Tool::new(endpoint.name.clone(), description, Arc::new(input))
        .with_annotations(ToolAnnotations::new().read_only(read_only));
    if let Some(output) = structured(endpoint) {
        tool = tool.with_raw_output_schema(Arc::new(output));
    }
    tool
}

/// The output schema, if what the endpoint returns is always an object.
fn structured(endpoint: &Endpoint) -> Option<Map<String, Value>> {
    let output = serde_json::to_value(endpoint.output.as_ref()?).ok()?;
    match output {
        Value::Object(output) if output.get("type") == Some(&json!("object")) => Some(output),
        _ => None,
    }
}

fn tool_error(text: &str) -> Result<CallToolResponse, ErrorData> {
    Ok(CallToolResult::error(vec![ContentBlock::text(text)]).into())
}

/// What `rmcp` calls. It never sees a request that the gate refused.
#[derive(Clone)]
struct Tools {
    endpoints: Arc<Endpoints>,
}

fn agent(context: &RequestContext<RoleServer>) -> Result<Agent, ErrorData> {
    let parts = context.extensions.get::<Parts>();
    let agent = parts.and_then(|parts| parts.extensions.get::<Agent>());
    agent
        .cloned()
        .ok_or_else(|| ErrorData::internal_error("the call has no caller", None))
}

impl ServerHandler for Tools {
    fn get_info(&self) -> ServerConfig {
        let app = self.endpoints.app();
        let capabilities = ServerCapabilities::builder().enable_tools().build();
        ServerConfig::new(capabilities)
            .with_server_info(Implementation::new(app.name.clone(), app.version.clone()))
    }

    async fn list_tools(
        &self,
        _: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        let agent = agent(&context)?;
        let app = self.endpoints.app();
        // Also those that the grant lacks the scope for, so that the agent can ask.
        let role = &agent.caller.user.role;
        let tools = app.endpoints.iter().filter(|endpoint| {
            endpoint.mcp.is_some()
                && admits(&endpoint.access, &app.roles, role)
                && agent.off.refusal(role, &endpoint.name).is_none()
        });
        Ok(ListToolsResult::with_all_items(tools.map(tool).collect()))
    }

    fn get_tool(&self, name: &str) -> Option<Tool> {
        let mut endpoints = self.endpoints.app().endpoints.iter();
        endpoints.find(|endpoint| is_tool(endpoint, name)).map(tool)
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let agent = agent(&context)?;
        let app = self.endpoints.app();
        let name = &request.name;
        let found = app
            .endpoints
            .iter()
            .position(|endpoint| is_tool(endpoint, name));
        let Some(index) = found else {
            return Err(ErrorData::invalid_params(
                format!("There is no tool {name}"),
                None,
            ));
        };
        if let Some(refusal) = &agent.refusal {
            return tool_error(refusal);
        }
        let arguments = request.arguments.map_or(json!({}), Value::Object);
        let body = serde_json::to_vec(&arguments).expect("is plain data");
        let calling = async {
            if let Some(writing) = agent.writing.clone() {
                request::note(|facts| facts.writing = writing);
            }
            call_from_agent(&self.endpoints, index, agent.caller.clone(), &body).await
        };
        let response = match agent.id {
            Some(id) => {
                let (response, facts) = request::within(id, calling).await;
                *agent.facts.lock().unwrap() = Some(facts);
                response
            }
            None => calling.await,
        };
        let status = response.status();
        let body = to_bytes(response.into_body(), usize::MAX).await;
        let body = body.unwrap_or_default();
        let value: Value = serde_json::from_slice(&body).unwrap_or_default();
        if status != StatusCode::OK {
            let error = &value["error"];
            let message = error["message"].as_str().unwrap_or("The call failed");
            let mut text = match error.get("problems") {
                Some(problems) => format!("{message}: {problems}"),
                None => message.to_string(),
            };
            if let Some(id) = error["requestId"].as_str() {
                text += &format!(" (request {id})");
            }
            return tool_error(&text);
        }
        // All of them also as text, for clients that read only that.
        let text = String::from_utf8_lossy(&body).into_owned();
        let mut result = CallToolResult::success(vec![ContentBlock::text(text)]);
        if structured(&app.endpoints[index]).is_some() {
            result.structured_content = Some(value);
        }
        Ok(result.into())
    }
}

impl Server {
    /// Says where to sign in, and with which scopes.
    fn challenge(
        &self,
        parts: &Parts,
        status: StatusCode,
        error: Option<&str>,
        scopes: &[String],
    ) -> Response<Body> {
        let metadata = format!("{}{RESOURCE_METADATA}", self.base(parts));
        let error_part = error.map_or(String::new(), |error| format!("error=\"{error}\", "));
        let scope = scopes.join(" ");
        let value =
            format!("Bearer {error_part}scope=\"{scope}\", resource_metadata=\"{metadata}\"");
        let (code, message) = match status {
            StatusCode::FORBIDDEN => ("insufficient_scope", "The agent needs more access"),
            _ => ("sign_in_required", "Connect the agent first"),
        };
        let mut response = crate::http::error(status, code, message);
        if let Ok(value) = HeaderValue::from_str(&value) {
            response
                .headers_mut()
                .insert(header::WWW_AUTHENTICATE, value);
        }
        response
    }

    pub(crate) async fn mcp(&self, request: Request) -> Response<Body> {
        let Some(users) = self.auth().users().cloned().filter(|_| self.has_agents()) else {
            return not_found();
        };
        request::note(|facts| facts.kind = Some(Kind::Page));
        // Nothing is sent unasked, so there are no streams to open.
        if request.method() != Method::POST {
            return wrong_method("POST");
        }
        let (mut parts, body) = request.into_parts();
        let app = self.app();
        let all: Vec<String> = agent_scopes(app, None)
            .iter()
            .map(|(name, _)| name.to_string())
            .collect();
        let unauthorized = StatusCode::UNAUTHORIZED;
        let Some(token) = bearer(&parts.headers).map(hash) else {
            return self.challenge(&parts, unauthorized, None, &all);
        };
        let now = now();
        let found = match users.find_agent(&token, now) {
            Ok(found) => found,
            Err(problem) => {
                log_warn!("agents' tokens cannot be read: {problem}");
                return error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "internal",
                    "Internal error",
                );
            }
        };
        let Some((found, is_stale)) = found else {
            return self.challenge(&parts, unauthorized, Some("invalid_token"), &all);
        };
        if is_stale {
            let users = users.clone();
            tokio::task::spawn_blocking(move || {
                if let Err(problem) = users.touch_agent(&token, now) {
                    log_warn!("the use of an agent's token cannot be noted: {problem}");
                }
            });
        }
        request::note(|facts| {
            facts.user = Some(found.user.id.clone());
            facts.way = Some(Way::Agent);
            facts.grant = Some(found.grant.clone());
        });

        let exposed = app
            .endpoints
            .iter()
            .filter(|endpoint| endpoint.mcp.is_some());
        let most_kb = exposed
            .map(|endpoint| endpoint.limits.body_kb)
            .max()
            .unwrap_or(0);
        let mut room = Room::new(&self.endpoints.bodies);
        let body = match read(body, most_kb + ENVELOPE_KB, &mut room).await {
            Ok(body) => body,
            Err(response) => return response,
        };
        let message: Value = serde_json::from_slice(&body).unwrap_or_default();
        if message.is_array() {
            let text = "Send one message at a time";
            return error(StatusCode::BAD_REQUEST, "invalid_request", text);
        }
        let off = self.auth().agents_off();
        let mut refusal = None;
        let called = (message["method"] == "tools/call")
            .then(|| message["params"]["name"].as_str())
            .flatten();
        let index = called.and_then(|name| {
            app.endpoints
                .iter()
                .position(|endpoint| is_tool(endpoint, name))
        });
        if let Some(index) = index {
            let endpoint = &app.endpoints[index];
            request::note(|facts| {
                facts.kind = Some(Kind::Endpoint);
                facts.name = Some(endpoint.name.clone());
            });
            let scope = endpoint.scope.clone().unwrap_or_default();
            if !admits(&endpoint.access, &app.roles, &found.user.role) {
                request::note(|facts| facts.error = Some("not_allowed".into()));
                refusal = Some(
                    "The user's account cannot do this, so more access would not help.".to_string(),
                );
            } else if let Some(off) = off.refusal(&found.user.role, &endpoint.name) {
                request::note(|facts| facts.error = Some("turned_off".into()));
                refusal = Some(off.to_string());
            } else if !found.scopes.contains(&scope) {
                // Everything that the user should end up with: clients do not
                // always remember what they were given earlier.
                let mut wanted = found.scopes.clone();
                wanted.push(scope);
                return self.challenge(
                    &parts,
                    StatusCode::FORBIDDEN,
                    Some("insufficient_scope"),
                    &wanted,
                );
            } else if let Err(wait) = self.endpoints.agent_limit(index, &found.grant) {
                request::note(|facts| facts.error = Some("too_many".into()));
                refusal = Some(wait);
            }
        }

        let slot = Arc::default();
        let via = Via::Agent {
            grant: found.grant.clone(),
            scopes: found.scopes.clone(),
        };
        parts.extensions.insert(Agent {
            caller: Identity {
                user: found.user,
                via,
            },
            refusal,
            off,
            id: request::id(),
            writing: request::writing(),
            facts: Arc::clone(&slot),
        });
        // Its own check of the host, which ours has done already.
        let host = parts
            .headers
            .get(header::HOST)
            .and_then(|host| host.to_str().ok());
        let config = StreamableHttpServerConfig::default()
            .with_legacy_session_mode(false)
            .with_json_response(true)
            .with_allowed_hosts([host.unwrap_or_default().to_string()]);
        let tools = Tools {
            endpoints: self.endpoints.clone(),
        };
        let mut service: StreamableHttpService<Tools, LocalSessionManager> =
            StreamableHttpService::new(move || Ok(tools.clone()), Default::default(), config);
        let request = Request::from_parts(parts, Body::from(body));
        let response = match service.call(request).await {
            Ok(response) => response.map(Body::new),
            Err(never) => match never {},
        };
        if let Some(inner) = slot.lock().unwrap().take() {
            request::note(|facts| {
                facts.queued += inner.queued;
                facts.tracked.extend(inner.tracked);
                facts.memory = inner.memory.or(facts.memory);
                facts.error = inner.error.or(facts.error.take());
            });
        }
        response
    }
}
