//! Runs a project's tests. They are handlers in a bundle of their own, in their
//! own worker, and reach the app only through its HTTP routes. So the app runs
//! with the limits and rules it has in production.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::{Body, to_bytes};
use axum::extract::Request;
use axum::http::StatusCode;
use axum::http::header::CONTENT_TYPE;
use runtime::{
    Detail, Endpoints, Failure, Options, Program, QUEUE_TIME, Result, Rules, Server, Terms,
};
use serde::{Deserialize, Deserializer};
use serde_json::value::{RawValue, to_raw_value};
use serde_json::{Value, json};

use crate::open;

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
pub async fn run(app: &Path, tests: &Path) -> Result<bool> {
    let app = open(app)?;
    let endpoints = Endpoints::start(&app, &Options::small()).await?;
    let server = Server {
        endpoints: endpoints.into(),
        // Holds no front end.
        site: Arc::new(app),
    };
    let rules = Rules {
        requests: Some(Arc::new(move |text| {
            let server = server.clone();
            Box::pin(async move { answer(&server, &text).await })
        })),
    };
    let check = |text: &str| serde_json::from_str::<Tests>(text).map_err(|e| e.to_string());
    let (tests, program) = Program::start(&open(tests)?, &Options::small(), rules, check).await?;

    let (mut passed, mut failed, mut file) = (0, 0, "");
    for (index, test) in tests.list.iter().enumerate() {
        if test.file != file {
            file = &test.file;
            println!("\n{file}");
        }
        let start = Instant::now();
        let terms = Terms {
            time: TIME,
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
    call: String,
    /// Nothing is sent if the test gives nothing, which is not the same as null.
    #[serde(default, deserialize_with = "given")]
    input: Option<Box<RawValue>>,
}

fn given<'de, D: Deserializer<'de>>(
    input: D,
) -> std::result::Result<Option<Box<RawValue>>, D::Error> {
    Box::<RawValue>::deserialize(input).map(Some)
}

/// What `app.call` gives: `output` or `error`, or `problem` if the test itself
/// is wrong.
async fn answer(server: &Server, text: &str) -> Box<RawValue> {
    let result = match serde_json::from_str::<Call>(text) {
        Ok(call) => send(server, call).await,
        Err(_) => json!({ "problem": "use app.call(name, input)" }),
    };
    to_raw_value(&result).expect("is plain data")
}

async fn send(server: &Server, call: Call) -> Value {
    let endpoints = &server.endpoints.app().endpoints;
    let Some(endpoint) = endpoints.iter().find(|endpoint| endpoint.name == call.call) else {
        return json!({ "problem": format!("there is no endpoint \"{}\"", call.call) });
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
    let request = Request::builder()
        .method(endpoint.method.as_str())
        .uri(uri)
        .header(CONTENT_TYPE, "application/json")
        .body(body)
        .expect("the path was checked and the query encoded");
    let mut response = server.answer(request).await;
    let status = response.status();
    let detail = response.extensions_mut().remove();
    let body = to_bytes(response.into_body(), usize::MAX).await;
    let mut body: Value = serde_json::from_slice(&body.unwrap_or_default()).unwrap_or_default();
    if status == StatusCode::OK {
        return json!({ "output": body });
    }
    let mut error = body["error"].take();
    error["status"] = status.as_u16().into();
    if let Some(Detail(reason)) = detail {
        error["detail"] = reason.into();
    }
    json!({ "error": error })
}
