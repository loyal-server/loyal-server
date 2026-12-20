//! Runs a project's tests. They are handlers in a bundle of their own, in their
//! own worker, and reach the app only through its HTTP routes. So the app runs
//! with the limits and rules it has in production.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::{Body, to_bytes};
use axum::extract::Request;
use axum::http::StatusCode;
use axum::http::header::{
    ACCEPT, AUTHORIZATION, CONTENT_TYPE, COOKIE, HOST, HeaderMap, HeaderValue, ORIGIN,
    WWW_AUTHENTICATE,
};
use runtime::{
    Address, Answer, Caller, DatabaseQuestion, Detail, Endpoints, Failure, Given, Mail, Need,
    Options, Program, Proxies, QUEUE_TIME, Queries, Requests, Result, Rules, Server, Settings,
    Terms, Tracked,
};
use serde::{Deserialize, Deserializer};
use serde_json::value::{RawValue, to_raw_value};
use serde_json::{Value, json};

use crate::fetches::{Answered, Fetches};
use crate::fresh::Fresh;
use crate::{open, sign_in};

/// One test can make several calls that each reach their own limit.
const TIME: Duration = Duration::from_secs(30);

#[derive(Deserialize)]
struct Tests {
    #[serde(rename = "endpoints")]
    list: Vec<Test>,
}

#[derive(Deserialize)]
struct Test {
    file: String,
    name: String,
}

/// Prints each result. Returns whether all have passed.
pub async fn run(
    app: &Path,
    tests: &Path,
    seed: Option<&Path>,
    env: &HashMap<String, String>,
) -> Result<bool> {
    let app = open(app)?;
    let fetches = Fetches::default();
    let seed = seed.map(open).transpose()?;
    let fresh = Fresh::new(&app, "test", seed.as_ref()).await?;
    // Users stay in this one, also when files of tests get other databases.
    let first = fresh.copy()?;
    let mut _current;
    let (options, outside) = (Options::small(), fetches.outside());
    // Nobody reads them.
    let mail = Mail {
        post: Some(Arc::new(|_| Box::pin(async { Ok(()) }))),
        is_needed: false,
    };
    let endpoints = Endpoints::start(
        &app,
        &options,
        outside,
        env,
        Some(&first.data),
        mail,
        Need::Ignore,
    )
    .await?;
    let queries = endpoints.queries().clone();
    let settings = endpoints.settings().clone();
    // The app's own bundle holds no front end.
    let server = Server::new(
        endpoints.into(),
        app.into(),
        Address::Local.into(),
        Proxies::default(),
    );
    let parts = Parts {
        server,
        fetches: fetches.clone(),
        queries: queries.clone(),
        settings: settings.clone(),
    };
    let answer: Answer = Arc::new(move |caller, text| answer(&parts, caller, &text));
    let rules = |_: &Tests| {
        Ok(Rules {
            answer: Some(answer),
            ..Rules::default()
        })
    };
    let check = |text: &str| serde_json::from_str::<Tests>(text).map_err(|e| e.to_string());
    let (tests, program) = Program::start(&open(tests)?, &Options::small(), check, rules).await?;

    let (mut passed, mut failed, mut file) = (0, 0, "");
    for (index, test) in tests.list.iter().enumerate() {
        if test.file != file {
            file = &test.file;
            println!("\n{file}");
            if fresh.data.has_data() {
                let copy = fresh.copy()?;
                queries.switch_to(&copy.data)?;
                _current = copy;
            }
        }
        fetches.reset();
        settings.reset();
        let start = Instant::now();
        let terms = Terms {
            time: TIME,
            requests: Requests {
                any: true,
                db: true,
                ..Requests::default()
            },
            ..Terms::default()
        };
        let until = start + QUEUE_TIME;
        let input = RawValue::NULL.to_owned();
        let result = program.call(&test.name, index, input, terms, None, until);
        match result.await {
            Ok(_) => {
                passed += 1;
                let time = start.elapsed().as_millis();
                let slow = match time {
                    0..500 => String::new(),
                    _ => format!("  ({time} ms)"),
                };
                println!("  ok    {}{slow}", test.name);
            }
            Err(failure) => {
                failed += 1;
                let reason = match failure {
                    Failure::Error(error) => error,
                    other => format!("the test {other}"),
                };
                println!("  FAIL  {}\n    {reason}", test.name);
            }
        }
    }
    match failed {
        0 => println!("\n{passed} passed"),
        _ => println!("\n{passed} passed, {failed} failed"),
    }
    Ok(failed == 0)
}

#[derive(Deserialize)]
struct Call {
    name: String,
    /// Nothing is sent if the test gives nothing, which is not the same as null.
    #[serde(default, deserialize_with = "given")]
    input: Option<Box<RawValue>>,
    /// Nobody is signed in without this.
    user: Option<Person>,
}

#[derive(Clone, Deserialize)]
struct Person {
    role: String,
    /// The same as the role, if the test does not say.
    name: Option<String>,
    /// Those of an API token, instead of a browser.
    scopes: Option<Vec<String>>,
    /// Whether the scopes are an agent's, which calls through `/mcp`.
    #[serde(default)]
    agent: bool,
}

fn given<'de, D: Deserializer<'de>>(
    input: D,
) -> std::result::Result<Option<Box<RawValue>>, D::Error> {
    Box::<RawValue>::deserialize(input).map(Some)
}

/// What the test library asks for.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
enum Message {
    Call(Call),
    NextFetch,
    AnswerFetch(Answered),
    Db(DatabaseQuestion),
    /// Settings and features.
    Set(BTreeMap<String, Value>),
}

/// What tests can use of the app.
struct Parts {
    server: Server,
    fetches: Fetches,
    queries: Arc<Queries>,
    settings: Arc<Settings>,
}

/// For `call`, that is `output` or `error`, or `problem` if the test itself is
/// wrong.
fn answer(
    parts: &Parts,
    caller: Caller,
    text: &str,
) -> Pin<Box<dyn Future<Output = Given> + Send>> {
    let Parts {
        server,
        fetches,
        queries,
        settings,
    } = parts;
    let given = |value: &Value| Given {
        json: to_raw_value(value).expect("is plain data"),
        room: None,
    };
    match serde_json::from_str(text) {
        Ok(Message::Call(call)) => {
            let server = server.clone();
            Box::pin(async move { given(&send(&server, call).await) })
        }
        // Takes effect now, so that it counts for calls that come after it.
        Ok(Message::NextFetch) => {
            let next = fetches.next();
            Box::pin(async move { given(&json!(next.await)) })
        }
        Ok(Message::AnswerFetch(answered)) => {
            fetches.answer(answered);
            Box::pin(async move { given(&Value::Null) })
        }
        Ok(Message::Db(question)) => {
            let (queries, size) = (queries.clone(), text.len());
            Box::pin(async move { queries.answer_owner(caller, question, size).await })
        }
        Ok(Message::Set(values)) => {
            let result = match settings.set(&values) {
                Ok(()) => json!({}),
                Err(problem) => json!({ "problem": problem }),
            };
            Box::pin(async move { given(&result) })
        }
        Err(error) => {
            let problem = json!({ "problem": error.to_string() });
            Box::pin(async move { given(&problem) })
        }
    }
}

/// As an agent calls a tool, through the same gates. Every refusal is an `error`
/// with only a message, as agents see it.
async fn send_agent(server: &Server, call: Call, person: Person) -> Value {
    let Person {
        role, name, scopes, ..
    } = person;
    if !server.app().roles.contains(&role) {
        return json!({ "problem": format!("the app has no role \"{role}\"") });
    }
    let user = sign_in::user(name.as_deref().unwrap_or(&role), &role);
    let token = match server.agent_as(&user, &scopes.unwrap_or_default()) {
        Ok(token) => token,
        Err(problem) => return json!({ "problem": problem }),
    };
    let arguments = match &call.input {
        Some(input) => serde_json::from_str(input.get()).unwrap_or_default(),
        None => json!({}),
    };
    let message = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": { "name": call.name, "arguments": arguments },
    });
    let request = Request::builder()
        .method("POST")
        .uri("/mcp")
        .header(HOST, "localhost")
        .header(CONTENT_TYPE, "application/json")
        .header(ACCEPT, "application/json, text/event-stream")
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .body(Body::from(message.to_string()))
        .expect("is a plain request");
    let response = server.answer(request, None).await;
    let status = response.status();
    let challenge = response.headers().get(WWW_AUTHENTICATE).cloned();
    let body = to_bytes(response.into_body(), usize::MAX).await;
    let body: Value = serde_json::from_slice(&body.unwrap_or_default()).unwrap_or_default();
    let refused = |message: String| json!({ "error": { "message": message } });
    if status == StatusCode::FORBIDDEN {
        let challenge = challenge.and_then(|value| value.to_str().ok().map(String::from));
        let wanted = challenge
            .as_deref()
            .and_then(|text| text.split("scope=\"").nth(1));
        let wanted = wanted
            .and_then(|text| text.split('"').next())
            .unwrap_or_default();
        return refused(format!("the agent needs more access: {wanted}"));
    }
    if status != StatusCode::OK {
        let message = body["error"]["message"]
            .as_str()
            .unwrap_or("the call failed");
        return refused(message.to_string());
    }
    if let Some(message) = body["error"]["message"].as_str() {
        return refused(message.to_string());
    }
    let result = &body["result"];
    let text = result["content"][0]["text"].as_str().unwrap_or_default();
    if result["isError"] == json!(true) {
        return refused(text.to_string());
    }
    let output = match result.get("structuredContent") {
        Some(output) => output.clone(),
        None => serde_json::from_str(text).unwrap_or_default(),
    };
    json!({ "output": output })
}

async fn send(server: &Server, call: Call) -> Value {
    if let Some(person) = call.user.clone().filter(|person| person.agent) {
        return send_agent(server, call, person).await;
    }
    let endpoints = &server.app().endpoints;
    let Some(endpoint) = endpoints.iter().find(|endpoint| endpoint.name == call.name) else {
        return json!({ "problem": format!("there is no endpoint \"{}\"", call.name) });
    };
    let mut uri = endpoint.path.clone();
    let mut body = Body::empty();
    if let Some(input) = call.input {
        if runtime::uses_query(&endpoint.method) {
            let input = serde_json::from_str(input.get()).unwrap_or_default();
            let Some(query) = runtime::write_query(&input) else {
                let method = &endpoint.method;
                let problem = format!("the input of a {method} endpoint must be an object");
                return json!({ "problem": problem });
            };
            uri += &format!("?{query}");
        } else {
            body = Body::from(input.get().to_string());
        }
    }
    let mut headers = HeaderMap::new();
    if let Some(Person {
        role, name, scopes, ..
    }) = call.user
    {
        if !server.app().roles.contains(&role) {
            return json!({ "problem": format!("the app has no role \"{role}\"") });
        }
        let user = sign_in::user(name.as_deref().unwrap_or(&role), &role);
        let given = match &scopes {
            Some(scopes) => server.token_as(&user, scopes).map(|token| {
                let value = HeaderValue::from_str(&format!("Bearer {token}"));
                (AUTHORIZATION, value.expect("the app's name was checked"))
            }),
            None => server.sign_in_as(&user).map(|cookie| (COOKIE, cookie)),
        };
        match given {
            Ok((name, value)) => drop(headers.insert(name, value)),
            Err(problem) => return json!({ "problem": problem }),
        }
        if scopes.is_none() {
            // As a browser would send it.
            let own = HeaderValue::from_static("http://localhost");
            headers.insert(ORIGIN, own);
        }
    }
    let mut request = Request::builder()
        .method(endpoint.method.as_str())
        .uri(uri)
        .header(HOST, "localhost")
        .header(CONTENT_TYPE, "application/json")
        .body(body)
        .expect("the path was checked and the query encoded");
    request.headers_mut().extend(headers);
    let mut response = server.answer(request, None).await;
    let status = response.status();
    let detail = response.extensions_mut().remove();
    let tracked = response.extensions_mut().remove::<Tracked>();
    let body = to_bytes(response.into_body(), usize::MAX).await;
    let mut body: Value = serde_json::from_slice(&body.unwrap_or_default()).unwrap_or_default();
    if status == StatusCode::OK {
        let mut result = json!({ "output": body });
        if let Some(Tracked(events)) = tracked {
            result["tracked"] = json!(events);
        }
        return result;
    }
    let mut error = body["error"].take();
    // It differs every time, so tests could not compare errors.
    if let Some(error) = error.as_object_mut() {
        error.remove("requestId");
    }
    error["status"] = status.as_u16().into();
    if let Some(Detail(reason)) = detail {
        error["detail"] = reason.into();
    }
    json!({ "error": error })
}
