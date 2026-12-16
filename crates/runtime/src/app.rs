//! What an app declares. This comes from app code, so everything is checked.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::Result;
use crate::schema::Schema;
use crate::text::printable;

const METHODS: &[&str] = &["GET", "POST", "PUT", "PATCH", "DELETE"];
/// Paths that the server answers itself.
const RESERVED: &[&str] = &["_app", "auth", "mcp", ".well-known"];

#[derive(Debug, Clone, Serialize)]
pub struct App {
    pub name: String,
    pub version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client: Option<Client>,
    pub endpoints: Vec<Endpoint>,
}

/// A front end with a build of its own. Only the CLI uses this.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Client {
    pub command: String,
    /// The folder with the built files, inside the project.
    pub output: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Endpoint {
    pub file: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub method: String,
    pub path: String,
    /// `None` if it takes no input.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input: Option<Schema>,
    /// `None` if it returns nothing.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<Schema>,
}

#[derive(Deserialize)]
struct Declared {
    #[serde(default)]
    config: Value,
    endpoints: Vec<DeclaredEndpoint>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DeclaredEndpoint {
    file: String,
    name: Option<Value>,
    description: Option<Value>,
    method: Option<Value>,
    path: Option<Value>,
    access: Option<Value>,
    input: Option<Value>,
    output: Option<Value>,
    has_handler: Option<bool>,
    #[serde(default)]
    other: Vec<String>,
}

/// Collects every problem, so that all can be fixed at once.
#[derive(Default)]
struct Problems(Vec<String>);

impl Problems {
    fn add(&mut self, file: &str, problem: impl std::fmt::Display) {
        self.0.push(printable(&format!("{file}: {problem}")));
    }

    /// A required text that must pass `check`.
    fn text(
        &mut self,
        file: &str,
        field: &str,
        value: Option<&Value>,
        rule: &str,
        check: impl Fn(&str) -> bool,
    ) -> String {
        match value.and_then(Value::as_str) {
            Some(text) if check(text) => text.into(),
            _ => {
                self.add(file, format!("\"{field}\" must be {rule}"));
                String::new()
            }
        }
    }
}

fn is_name(text: &str) -> bool {
    let allowed = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_');
    // It becomes part of a file name.
    let starts_well = text.starts_with(|c: char| c.is_ascii_alphanumeric());
    starts_well && text.len() <= 64 && text.chars().all(allowed)
}

/// Only characters that mean the same before and after decoding a URL.
fn is_path(text: &str) -> bool {
    let allowed = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '~');
    let part = |part: &str| !matches!(part, "" | "." | "..") && part.chars().all(allowed);
    text.len() <= 256
        && text
            .strip_prefix('/')
            .is_some_and(|t| t.split('/').all(part))
}

impl App {
    pub fn parse(description: &str) -> Result<Self> {
        let declared: Declared = serde_json::from_str(description)
            .map_err(|error| format!("the app describes itself in an unexpected way: {error}"))?;
        let mut problems = Problems::default();

        let config = "app.config.ts";
        let fields = declared.config.as_object().cloned().unwrap_or_default();
        let rule = "a name of letters, digits, \".\", \"-\" or \"_\"";
        let name = problems.text(config, "name", fields.get("name"), rule, is_name);
        let rule = "a version such as \"1.0.0\"";
        let version = problems.text(config, "version", fields.get("version"), rule, is_name);
        for field in fields.keys() {
            if !matches!(field.as_str(), "name" | "version" | "client") {
                problems.add(config, format!("\"{field}\" is not supported yet"));
            }
        }

        let client = fields.get("client").and_then(|client| {
            let client = Client::deserialize(client);
            let rule = "\"client\" must be { command: \"...\", output: \"...\" }";
            client.map_err(|_| problems.add(config, rule)).ok()
        });

        let mut endpoints = Vec::new();
        let (mut names, mut routes) = (HashMap::new(), HashMap::new());
        for endpoint in declared.endpoints {
            let file = endpoint.file.as_str();
            let Some(has_handler) = endpoint.has_handler else {
                problems.add(file, "the default export must be an endpoint");
                continue;
            };
            let rule = "a name such as \"orders.create\"";
            let name = problems.text(file, "name", endpoint.name.as_ref(), rule, is_name);
            let rule = "a path such as \"/api/orders\"";
            let path = problems.text(file, "path", endpoint.path.as_ref(), rule, is_path);
            let method = endpoint.method.unwrap_or_else(|| "POST".into());
            let rule = format!("one of {}", METHODS.join(", "));
            let method = problems.text(file, "method", Some(&method), &rule, |method| {
                METHODS.contains(&method)
            });
            let first = path.split('/').nth(1).unwrap_or_default();
            if RESERVED.contains(&first) {
                problems.add(file, format!("the server uses \"/{first}\" itself"));
            }
            // Required, so that nothing becomes public by accident. Other rules
            // need users, which do not exist yet.
            if endpoint.access != Some("public".into()) {
                problems.add(
                    file,
                    "\"access\" must be \"public\" until sign-in is supported",
                );
            }
            if !has_handler {
                problems.add(file, "\"handler\" must be a function");
            }
            // Ignoring one could mean ignoring a rule the developer relies on.
            for field in &endpoint.other {
                problems.add(file, format!("\"{field}\" is not supported yet"));
            }
            let mut schema = |field: &str, json: Option<Value>| {
                let schema = Schema::parse(field, &json?);
                let schema = schema.map_err(|problem| problems.add(file, problem));
                schema.ok()
            };
            let input = schema("input", endpoint.input);
            let output = schema("output", endpoint.output);
            let description = match endpoint.description {
                None => None,
                Some(Value::String(text)) => Some(text),
                Some(_) => {
                    problems.add(file, "\"description\" must be text");
                    None
                }
            };
            if let Some(other) = names.insert(name.clone(), file.to_string())
                && !name.is_empty()
            {
                problems.add(file, format!("the name \"{name}\" is also used in {other}"));
            }
            let route = format!("{method} {path}");
            if let Some(other) = routes.insert(route.clone(), file.to_string())
                && !path.is_empty()
            {
                problems.add(file, format!("\"{route}\" is also used in {other}"));
            }
            endpoints.push(Endpoint {
                file: endpoint.file,
                name,
                description,
                method,
                path,
                input,
                output,
            });
        }
        if problems.0.is_empty() {
            Ok(Self {
                name,
                version,
                client,
                endpoints,
            })
        } else {
            Err(problems.0.join("\n"))
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn endpoint(changes: Value) -> Value {
        let mut endpoint = json!({
            "file": "endpoints/a.ts", "name": "a", "path": "/api/a", "access": "public",
            "hasHandler": true, "other": [],
        });
        let changes = changes.as_object().unwrap().clone();
        endpoint.as_object_mut().unwrap().extend(changes);
        endpoint
    }

    fn parse(config: Value, endpoints: &[Value]) -> Result<App> {
        App::parse(&json!({ "config": config, "endpoints": endpoints }).to_string())
    }

    #[test]
    fn accepts_a_complete_app() {
        let client = json!({ "command": "make", "output": "out" });
        let config = json!({ "name": "shop", "version": "1.2.3-beta", "client": client });
        let get = json!({ "name": "b", "method": "GET", "description": "Reads" });
        let app = parse(config, &[endpoint(json!({})), endpoint(get)]).unwrap();
        assert_eq!(app.endpoints[0].method, "POST");
        assert_eq!(app.endpoints[1].description.as_deref(), Some("Reads"));
        assert_eq!(app.client.unwrap().output, "out");
    }

    #[test]
    fn refuses_anything_unclear() {
        let cases = [
            (json!({ "access": null }), "\"access\" must be \"public\""),
            (
                json!({ "access": "admin" }),
                "\"access\" must be \"public\"",
            ),
            (
                json!({ "other": ["rateLimit"] }),
                "\"rateLimit\" is not supported",
            ),
            (
                json!({ "hasHandler": false }),
                "\"handler\" must be a function",
            ),
            (json!({ "hasHandler": null }), "must be an endpoint"),
            (json!({ "name": "a b" }), "\"name\" must be"),
            (json!({ "method": "get" }), "\"method\" must be"),
            (json!({ "description": 1 }), "\"description\" must be"),
            (json!({ "path": "/auth/x" }), "the server uses \"/auth\""),
            (json!({ "path": "/mcp" }), "the server uses \"/mcp\""),
        ];
        let config = json!({ "name": "a", "version": "1" });
        for (changes, problem) in cases {
            let error = parse(config.clone(), &[endpoint(changes)]).unwrap_err();
            assert!(error.contains(problem), "{error}");
        }
        for path in [
            "", "/", "a", "/a/", "//a", "/a/../b", "/a%20b", "/a?b", "/:id", "/é",
        ] {
            let error = parse(config.clone(), &[endpoint(json!({ "path": path }))]).unwrap_err();
            assert!(error.contains("\"path\" must be"), "{path}: {error}");
        }
        for name in ["", "a b", "../a", "-a", "."] {
            let config = json!({ "name": name, "version": "1" });
            assert!(parse(config, &[]).unwrap_err().contains("\"name\" must be"));
        }
        for config in [
            json!(null),
            json!([]),
            json!({ "name": "a" }),
            json!({ "name": "a", "version": 1 }),
        ] {
            assert!(
                parse(config, &[])
                    .unwrap_err()
                    .contains("\"version\" must be")
            );
        }
        let client = json!({ "name": "a", "version": "1", "client": { "command": "x" } });
        assert!(
            parse(client, &[])
                .unwrap_err()
                .contains("\"client\" must be")
        );
    }

    #[test]
    fn refuses_two_endpoints_for_one_address() {
        let config = json!({ "name": "a", "version": "1" });
        let twice = [
            endpoint(json!({})),
            endpoint(json!({ "file": "endpoints/b.ts" })),
        ];
        let error = parse(config, &twice).unwrap_err();
        assert!(
            error.contains("the name \"a\" is also used in endpoints/a.ts"),
            "{error}"
        );
        assert!(
            error.contains("\"POST /api/a\" is also used in endpoints/a.ts"),
            "{error}"
        );
    }
}
