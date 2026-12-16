//! Flow 1 from start to finish, with an agent built on a client library we did
//! not write.

mod common;

use std::time::Duration;

use common::*;
use serde_json::json;

const READ: &str = "orders:read";
const WRITE: &str = "orders:write";
const HOUR: Duration = Duration::from_secs(3600);

fn answer(text: &str) -> Called {
    Called::Answer(text.into())
}

#[tokio::test]
async fn connect_then_allow_more() {
    let app = start(HOUR).await;
    let browser = Browser::sign_in(&app, "sam").await;

    // Asked for both, given one. The agent carries on with what it got.
    let agent = Agent::connect(&app, &browser, &[READ]).await;
    println!("protocol: {}", agent.protocol());
    assert_eq!(agent.tools().await, ["orders.list", "orders.create"]);
    assert_eq!(agent.call("orders.list", json!({})).await, answer(""));

    let order = json!({ "sku": "A1" });
    let needs = agent.call("orders.create", order.clone()).await;
    assert_eq!(needs, Called::NeedsScopes(format!("{READ} {WRITE}")));
    agent
        .ask_for(
            &browser,
            "orders:read orders:write",
            &[READ, WRITE],
            "connect",
        )
        .await
        .unwrap();
    assert_eq!(
        agent.call("orders.create", order).await,
        answer("ordered A1")
    );
    assert_eq!(agent.call("orders.list", json!({})).await, answer("A1"));

    // Changed the existing grant and did not add a second.
    let page = browser.read(&format!("{}/agents", app.base)).await;
    assert_eq!(page.matches("Claude Code (claude.ai)").count(), 1);
    assert!(
        page.contains("Placed an order: Blocked: not allowed")
            && page.contains("Placed an order: Done")
    );
}

#[tokio::test]
async fn declining_changes_nothing() {
    let app = start(HOUR).await;
    let browser = Browser::sign_in(&app, "sam").await;
    let agent = Agent::connect(&app, &browser, &[READ]).await;
    for _ in 0..3 {
        let asked = agent
            .ask_for(&browser, WRITE, &[READ, WRITE], "cancel")
            .await;
        assert_eq!(asked, Err("access_denied".into()));
        assert_eq!(agent.call("orders.list", json!({})).await, answer(""));
        assert!(matches!(
            agent.call("orders.create", json!({ "sku": "A1" })).await,
            Called::NeedsScopes(_)
        ));
    }
    // The library stops asking by itself.
    let asked = agent
        .ask_for(&browser, WRITE, &[READ, WRITE], "cancel")
        .await;
    assert!(
        asked
            .unwrap_err()
            .contains("Maximum scope upgrade attempts")
    );
}

#[tokio::test]
async fn removing_and_disconnecting_apply_to_the_next_call() {
    let app = start(HOUR).await;
    let browser = Browser::sign_in(&app, "sam").await;
    let agent = Agent::connect(&app, &browser, &[READ, WRITE]).await;
    let order = json!({ "sku": "A1" });
    assert_eq!(
        agent.call("orders.create", order.clone()).await,
        answer("ordered A1")
    );

    let id = app.grants.lock().unwrap().of_user("sam")[0].id.to_string();
    // Another user cannot change it.
    let other = Browser::sign_in(&app, "alex").await;
    other.change_agent(&[("id", &id)]).await;
    assert_eq!(agent.call("orders.list", json!({})).await, answer("A1"));

    browser
        .change_agent(&[("id", &id), ("remove", WRITE)])
        .await;
    assert!(matches!(
        agent.call("orders.create", order).await,
        Called::NeedsScopes(_)
    ));
    assert_eq!(agent.call("orders.list", json!({})).await, answer("A1"));

    browser.change_agent(&[("id", &id)]).await;
    assert_eq!(
        agent.call("orders.list", json!({})).await,
        Called::NeedsSignIn
    );
    // Nor can it use its refresh token to get back in.
    assert!(
        agent
            .auth
            .auth_manager
            .lock()
            .await
            .refresh_token()
            .await
            .is_err()
    );
}

#[tokio::test]
async fn an_expired_token_is_replaced_unnoticed() {
    let app = start(Duration::from_secs(2)).await;
    let browser = Browser::sign_in(&app, "sam").await;
    let agent = Agent::connect(&app, &browser, &[READ]).await;
    let first = agent.auth.get_access_token().await.unwrap();
    for _ in 0..3 {
        tokio::time::sleep(Duration::from_millis(2100)).await;
        assert_eq!(agent.call("orders.list", json!({})).await, answer(""));
    }
    assert_ne!(first, agent.auth.get_access_token().await.unwrap());
    assert!(app.grants.lock().unwrap().check(&first).is_none());
}

#[tokio::test]
async fn an_agent_loses_what_its_user_loses() {
    let app = start(HOUR).await;
    let browser = Browser::sign_in(&app, "sam").await;
    let agent = Agent::connect(&app, &browser, &[READ, WRITE]).await;
    app.users
        .lock()
        .unwrap()
        .get_mut("sam")
        .unwrap()
        .remove(WRITE);
    // Not a request for more access, which could never succeed.
    assert!(matches!(
        agent.call("orders.create", json!({ "sku": "A1" })).await,
        Called::Refused(_)
    ));
    assert_eq!(agent.call("orders.list", json!({})).await, answer(""));
    app.users.lock().unwrap().remove("sam");
    assert_eq!(
        agent.call("orders.list", json!({})).await,
        Called::NeedsSignIn
    );
}
