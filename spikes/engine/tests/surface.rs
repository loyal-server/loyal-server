//! Permanent check: what can app code reach?

mod common;

use common::{check, compare_with_record, reachable};

#[tokio::test]
async fn only_reviewed_names_are_reachable() {
    let found = reachable(None).await;
    assert!(
        found.len() > 500,
        "walker found too little: {}",
        found.len()
    );
    check(&found);
    compare_with_record(&found);
}
