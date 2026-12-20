//! Serves an app. A program that uses this starts itself again as `load` and
//! `work`, the processes that run app code, so its `main` must begin with
//! [`worker`].

mod address;
mod admin;
mod alerts;
mod app;
mod auth;
mod browser;
mod client;
mod connection;
mod database;
mod env;
mod fetch;
/// Entry points for the fuzz targets in fuzz/. Only in their builds.
#[cfg(fuzzing)]
pub mod fuzzing;
mod http;
mod load;
mod log;
mod mail;
mod mcp;
mod metrics;
mod pool;
mod positions;
mod program;
mod query;
mod queue;
mod rate;
pub mod report;
mod request;
mod room;
mod schema;
mod settings;
mod site;
mod snapshots;
pub mod systemd;
mod telemetry;
mod text;
mod theme;
mod updates;
mod wire;
mod worker;

use std::net::SocketAddr;

use app_bundle::{Bundle, MIGRATIONS};
use app_data::Migration;
use tokio::net::{TcpListener, TcpSocket};

pub use address::{Address, PUBLIC_URL};
pub use admin::{
    ADMIN_ADDRESS, ADMIN_URL, About as AdminAbout, Asked as AdminAsked, Boxed, Dashboard,
    ENVIRONMENT_NAME, Gate, Passkeys, Place as AdminPlace, Running as RunningApp,
    new_code as admin_code, serve as serve_admin,
};
pub use alerts::watch_alerts;
pub use app::{App, Client, Endpoint, credentials};
pub use auth::agents::host as agent_host;
pub use auth::{
    LINK_TIME, Need, PASSKEYS_OFF, SIGN_IN, email_subject, escape, go_to, hash, new_id, next_page,
    now, passkeys_work, secret,
};
pub use client::{Proxies, TRUSTED_PROXIES};
pub use database::{Queries, Question as DatabaseQuestion, refusal};
pub use fetch::{Answer as FetchAnswer, Outside, Question as FetchQuestion};
pub use http::{
    Detail, Endpoints, REQUEST_ID, Server, Tracked, error, needs_data, needs_no_data, serve,
};
pub use log::{
    LOG_FORMAT, LOG_LEVEL, Level as LogLevel, Style as LogStyle, finish as finish_log,
    set_style as set_log_style, timestamp,
};
pub use mail::{Letter, MAIL_FROM, Mail, Post, SMTP_URL, Smtp};
pub use metrics::{Event as TrackedEvent, flush_metrics, start_metrics};
pub use pool::{Answer, Caller, Given, Options, QUEUE_TIME, Rules, Terms};
pub use program::{Failure, Passed, Program};
pub use query::{is_used_by as uses_query, write as write_query};
pub use request::RequestId;
pub use schema::{Schema, is_email};
pub use settings::{Declared, Settings};
pub use snapshots::snapshot_daily;
pub use telemetry::{
    Keep as KeepTelemetry, TELEMETRY_DAYS, TELEMETRY_MB, start as start_telemetry,
};
pub use theme::Theme;
pub use updates::{Updates, warning as update_warning};
pub use wire::Requests;

/// Names the folder for the app's data.
pub const DATA_DIR: &str = "DATA_DIR";
/// "off" for operators with backups of their own.
pub const SNAPSHOTS: &str = "SNAPSHOTS";

pub type Result<T> = std::result::Result<T, String>;

/// Does the work of a worker, if this process was started as one.
pub fn worker() -> Option<Result<()>> {
    let arguments: Vec<String> = std::env::args().skip(1).take(2).collect();
    match &arguments[..] {
        [command, given] if command == "load" => Some(worker::load(given)),
        [command, given] if command == "work" => Some(worker::work(given)),
        [command, given] if command == "probe" => Some(worker::probe(given)),
        _ => None,
    }
}

/// Whether workers can lock themselves down here, and are then refused what
/// app code must not do.
pub async fn test_sandbox() -> Result<()> {
    load::probe().await
}

/// Loads an app to see what it declares.
pub async fn describe(bundle: &Bundle) -> Result<App> {
    App::parse(&load::load(bundle).await?.description)
}

/// The migrations of an app, in the order in which they run.
pub fn migrations(bundle: &Bundle) -> Result<Vec<Migration>> {
    let names = (bundle.paths()).filter_map(|path| Some((path, path.strip_prefix(MIGRATIONS)?)));
    let read = |(path, name)| {
        let sql = bundle.get(path).map_err(|error| error.to_string())?;
        Migration::parse(name, &sql.expect("is in the bundle"))
    };
    names.map(read).collect()
}

/// Takes an address. Connections are refused until something listens.
pub fn reserve(address: SocketAddr) -> Result<TcpSocket> {
    let reserve = || {
        let socket = match address {
            SocketAddr::V4(_) => TcpSocket::new_v4()?,
            SocketAddr::V6(_) => TcpSocket::new_v6()?,
        };
        // Otherwise connections that have just ended keep a new server out.
        socket.set_reuseaddr(true)?;
        socket.bind(address)?;
        Ok(socket)
    };
    reserve().map_err(|error: std::io::Error| format!("cannot listen on {address}: {error}"))
}

pub fn listen(socket: TcpSocket) -> Result<TcpListener> {
    let listener = socket.listen(1024);
    listener.map_err(|error| format!("cannot listen: {error}"))
}
