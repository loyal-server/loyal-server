//! The same map, starting from a snapshot. Kept in its own test binary because
//! V8 does not allow runtimes with and without a snapshot in one process.

mod common;

use common::{assert_operations_disabled, check, compare_with_record, reachable};
use serde_json::json;
use spike_engine::Engine;

#[tokio::test]
async fn a_snapshot_exposes_nothing_extra() {
    let file = std::env::temp_dir().join(format!("spike-engine-{}.snapshot", std::process::id()));
    let built = std::process::Command::new(env!("CARGO_BIN_EXE_spike-engine"))
        .arg("snapshot")
        .arg(&file)
        .status()
        .unwrap();
    assert!(built.success());
    let snapshot: &'static [u8] = Box::leak(std::fs::read(&file).unwrap().into());
    std::fs::remove_file(&file).unwrap();

    let found = reachable(Some(snapshot)).await;
    check(&found);
    compare_with_record(&found);

    assert_operations_disabled(Some(snapshot));

    let bundle = include_str!("../fixtures/orders.create.js");
    let mut engine = Engine::load(bundle, Some(snapshot)).await.unwrap();
    let output = engine
        .call(&json!({ "sku": "A1", "quantity": 3, "delay": 1 }))
        .await
        .unwrap();
    assert_eq!(output["total"], 750);
}
