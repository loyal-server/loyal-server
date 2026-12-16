//! Runs the fake app on this computer: `spike-agents [port]`. Sign in as `sam`
//! or `alex` with the password `password`.

use std::collections::HashMap;
use std::time::Duration;

use spike_agents::App;
use spike_agents::clients::Clients;

#[tokio::main]
async fn main() {
    let port = std::env::args().nth(1).map_or(4100, |port| {
        port.parse().expect("usage: spike-agents [port]")
    });
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port))
        .await
        .unwrap();
    let app = App::new(
        format!("http://localhost:{port}"),
        Duration::from_secs(600),
        Clients::new(HashMap::new()),
    );
    println!("Give this address to an agent: {}", app.resource());
    axum::serve(listener, app.router()).await.unwrap();
}
