//! The app's tools, built from a table as they would be from endpoint
//! definitions, served with `rmcp`.

use std::sync::{Arc, Mutex};

use axum::http::request::Parts;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, ListToolsResult,
    PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool, ToolAnnotations,
};
use rmcp::service::RequestContext;
use rmcp::{ErrorData, RoleServer, ServerHandler};
use serde_json::{Value, json};

use crate::grants::Scopes;

/// A scope, the words users see, and whether it can change anything.
pub const SCOPES: [(&str, &str, bool); 2] = [
    ("orders:read", "See your orders and their status", false),
    ("orders:write", "Place and cancel orders for you", true),
];

pub struct Endpoint {
    pub name: &'static str,
    pub about: &'static str,
    pub scope: &'static str,
    pub activity: &'static str,
}

pub const ENDPOINTS: [Endpoint; 2] = [
    Endpoint {
        name: "orders.list",
        about: "List the user's orders",
        scope: "orders:read",
        activity: "Looked up orders",
    },
    Endpoint {
        name: "orders.create",
        about: "Place an order",
        scope: "orders:write",
        activity: "Placed an order",
    },
];

/// Set by the gate in front of this service.
#[derive(Clone)]
pub struct Caller {
    pub user: String,
    /// What the grant allows and the user may still do.
    pub scopes: Scopes,
}

#[derive(Clone, Default)]
pub struct Tools {
    /// User and product.
    pub orders: Arc<Mutex<Vec<(String, String)>>>,
}

fn caller(context: &RequestContext<RoleServer>) -> Result<Caller, ErrorData> {
    let parts = context.extensions.get::<Parts>();
    let caller = parts.and_then(|parts| parts.extensions.get::<Caller>());
    caller
        .cloned()
        .ok_or_else(|| ErrorData::internal_error("no caller", None))
}

impl ServerHandler for Tools {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
    }

    async fn list_tools(
        &self,
        _: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        caller(&context)?;
        // Tools the agent may not use yet are listed too, so it can ask.
        let tools = ENDPOINTS.iter().map(|endpoint| {
            let writes = SCOPES.iter().any(|(scope, _, writes)| *scope == endpoint.scope && *writes);
            let schema = match writes {
                true => json!({ "type": "object", "properties": { "sku": { "type": "string" } }, "required": ["sku"] }),
                false => json!({ "type": "object", "properties": {} }),
            };
            let Value::Object(schema) = schema else { unreachable!() };
            let hints = ToolAnnotations::from_raw(None, Some(!writes), None, None, None);
            Tool::new(endpoint.name, endpoint.about, schema).with_annotations(hints)
        });
        Ok(ListToolsResult::with_all_items(tools.collect()))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let caller = caller(&context)?;
        let endpoint = ENDPOINTS
            .iter()
            .find(|endpoint| endpoint.name == request.name);
        let endpoint = endpoint.ok_or_else(|| ErrorData::invalid_params("no such tool", None))?;
        // The gate asks for a missing permission where asking can help. This is
        // the check that counts, and covers users whose role does not allow it.
        if !caller.scopes.contains(endpoint.scope) {
            let text = "The user's account cannot do this. Connecting again will not help.";
            return Ok(CallToolResult::error(vec![ContentBlock::text(text)]).into());
        }
        let mut orders = self.orders.lock().unwrap();
        let text = if endpoint.name == "orders.create" {
            let arguments = request.arguments.unwrap_or_default();
            let Some(sku) = arguments.get("sku").and_then(Value::as_str) else {
                return Ok(
                    CallToolResult::error(vec![ContentBlock::text("sku is required")]).into(),
                );
            };
            orders.push((caller.user, sku.into()));
            format!("ordered {sku}")
        } else {
            let own = orders.iter().filter(|(user, _)| *user == caller.user);
            own.map(|(_, sku)| sku.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        };
        Ok(CallToolResult::success(vec![ContentBlock::text(text)]).into())
    }
}
