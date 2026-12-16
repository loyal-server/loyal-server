//! The screens from flow 1, without styling.

use std::time::Instant;

use crate::clients::host;
use crate::grants::Grant;
use crate::signin::Waiting;
use crate::tools::SCOPES;

fn escape(text: &str) -> String {
    let text = text
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    text.replace('"', "&quot;").replace('\'', "&#39;")
}

fn wrap(title: &str, body: String) -> String {
    format!("<!doctype html><meta charset=utf-8><title>{title}</title><main>{body}</main>")
}

pub fn problem(text: &str) -> String {
    wrap(
        "Cannot connect",
        format!("<h1>Cannot connect</h1><p>{}</p>", escape(text)),
    )
}

pub fn login(next: &str) -> String {
    let next = escape(next);
    wrap(
        "Sign in",
        format!(
            "<h1>Sign in to my-app</h1><form method=post action=/login>\
             <input type=hidden name=next value=\"{next}\">\
             <label>Name <input name=user></label> <label>Password <input name=password type=password></label>\
             <button>Sign in</button></form>"
        ),
    )
}

pub fn consent(key: &str, waiting: &Waiting) -> String {
    // The name is whatever the agent calls itself, so the domain goes with it.
    let name = escape(
        &waiting
            .client
            .client_name
            .chars()
            .take(60)
            .collect::<String>(),
    );
    let domain = escape(&waiting.client.host());
    let back = escape(&host(&waiting.redirect));
    let origin = if waiting.local() {
        format!(
            "<p><strong>We can't verify who made this agent.</strong> It runs on your computer ({back}) and says \
             it is from {domain}. Continue only if you just started connecting it yourself.</p>"
        )
    } else {
        format!("<p>From: <strong>{domain}</strong>. You will be sent to {back}.</p>")
    };
    let offers = |changes: bool| -> String {
        let shown = SCOPES
            .iter()
            .filter(|(scope, _, writes)| *writes == changes && waiting.offered.contains(*scope));
        shown
            .map(|(scope, text, writes)| {
                let has = waiting.current.contains(*scope);
                let ticked = if has || !writes { " checked" } else { "" };
                let note = match (has, writes) {
                    (true, _) => " (allowed now)",
                    (_, true) => " It could do this without asking you each time.",
                    _ => "",
                };
                format!("<li><label><input type=checkbox name=scope value=\"{scope}\"{ticked}> {text}</label>{note}")
            })
            .collect()
    };
    let (reads, writes) = (offers(false), offers(true));
    let writes = if writes.is_empty() {
        writes
    } else {
        format!("<p>It is also asking to:</p><ul>{writes}</ul>")
    };
    wrap(
        "Connect an agent",
        format!(
            "<h1>Connect \"{name}\" to my-app?</h1><p>Signed in as {user}</p>{origin}\
             <form method=post action=/consent><input type=hidden name=key value={key}>\
             <p>It will be able to:</p><ul>{reads}</ul>{writes}\
             <label>Access ends after <select name=days><option value=1>1 day<option value=30>30 days\
             <option value=90 selected>90 days</select></label>\
             <p>You can change or end this at any time in Connected agents.</p>\
             <button name=choice value=cancel>Cancel</button> <button name=choice value=connect>Connect</button></form>",
            user = escape(&waiting.user),
        ),
    )
}

pub fn agents(grants: &[&Grant]) -> String {
    let list: String = grants
        .iter()
        .map(|grant| {
            let id = grant.id;
            let button = |fields: &str, text: &str| {
                format!("<form method=post action=/agents><input type=hidden name=id value={id}>{fields}<button>{text}</button></form>")
            };
            let scopes: String = SCOPES
                .iter()
                .filter(|(scope, ..)| grant.scopes.contains(*scope))
                .map(|(scope, text, _)| {
                    format!("<li>{text} {}", button(&format!("<input type=hidden name=remove value=\"{scope}\">"), "Remove"))
                })
                .collect();
            let recent: String =
                grant.activity.iter().rev().take(20).map(|(what, result)| format!("<li>{what}: {result}")).collect();
            let days = grant.ends.saturating_duration_since(Instant::now()).as_secs().div_ceil(86400);
            let name = escape(&grant.client_name);
            let domain = escape(&host(&grant.client_id));
            let disconnect = button("", "Disconnect");
            format!("<h2>{name} ({domain})</h2><p>Access ends in {days} days</p><ul>{scopes}</ul><ol>{recent}</ol>{disconnect}")
        })
        .collect();
    wrap(
        "Connected agents",
        format!("<h1>Connected agents</h1>{list}"),
    )
}
