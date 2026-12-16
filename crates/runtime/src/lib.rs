//! Serves an app. A program that uses this starts itself again as `load` and
//! `work`, the processes that run app code, so its `main` must begin with
//! [`worker`].

mod address;
mod app;
mod browser;
mod client;
mod connection;
mod env;
mod fetch;
mod http;
mod load;
mod log;
mod pool;
mod positions;
mod program;
mod query;
mod queue;
mod rate;
mod room;
mod schema;
mod site;
mod text;
mod wire;
mod worker;

use std::net::SocketAddr;

use app_bundle::Bundle;
use tokio::net::TcpListener;

pub use address::{Address, PUBLIC_URL};
pub use app::{App, Client, Endpoint};
pub use client::{Proxies, TRUSTED_PROXIES};
pub use fetch::{Answer as FetchAnswer, Outside, Question as FetchQuestion};
pub use http::{Detail, Endpoints, Server, error, serve};
pub use log::finish as finish_log;
pub use pool::{Answer, Asks, Given, Options, QUEUE_TIME, Rules, Terms};
pub use program::{Failure, Program};
pub use query::{is_used_by as uses_query, write as write_query};
pub use schema::Schema;

pub type Result<T> = std::result::Result<T, String>;

/// Does the work of a worker, if this process was started as one.
pub fn worker() -> Option<Result<()>> {
    let arguments: Vec<String> = std::env::args().skip(1).take(2).collect();
    match &arguments[..] {
        [command, given] if command == "load" => Some(worker::load(given)),
        [command, given] if command == "work" => Some(worker::work(given)),
        _ => None,
    }
}

/// Loads an app to see what it declares.
pub async fn describe(bundle: &Bundle) -> Result<App> {
    App::parse(&load::load(bundle).await?.description)
}

pub async fn listen(address: SocketAddr) -> Result<TcpListener> {
    let listener = TcpListener::bind(address).await;
    listener.map_err(|error| format!("cannot listen on {address}: {error}"))
}
