//! Where the time goes when starting a fresh runtime from a snapshot.

use std::time::{Duration, Instant};

use deno_core::{JsRuntime, RuntimeOptions};
use spike_engine::{Engine, host_extension};

fn main() {
    let file = std::env::args()
        .nth(1)
        .expect("usage: start_cost <snapshot>");
    let snapshot: &'static [u8] = Box::leak(std::fs::read(file).unwrap().into());
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let bundle = include_str!("../fixtures/orders.create.js");
        let (mut new, mut full, mut drops) = (vec![], vec![], vec![]);
        for _ in 0..1000 {
            let start = Instant::now();
            let bare = JsRuntime::new(RuntimeOptions {
                extensions: vec![host_extension()],
                startup_snapshot: Some(snapshot),
                ..Default::default()
            });
            new.push(start.elapsed());
            drop(bare);
            let start = Instant::now();
            let engine = Engine::load(bundle, Some(snapshot)).await.unwrap();
            full.push(start.elapsed());
            let start = Instant::now();
            drop(engine);
            drops.push(start.elapsed());
        }
        let median = |times: &mut Vec<Duration>| {
            times.sort();
            times[times.len() / 2]
        };
        println!("JsRuntime::new {:?}", median(&mut new));
        println!("new + lock down + load app {:?}", median(&mut full));
        println!("drop {:?}", median(&mut drops));
    });
}
