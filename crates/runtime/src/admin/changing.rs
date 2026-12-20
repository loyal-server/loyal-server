//! What admins change: users, as `my-app users` does, settings and features, and
//! with the role `owner`, other admins. Every change is in the audit trail before
//! it happens, and in production it must say that it was confirmed.

use std::collections::BTreeMap;

use app_data::admins::{Admin, Changed, Listed as ListedAdmin, Role};
use app_data::audit::{Actor, NewEntry};
use app_data::{Folder, SYSTEM, State};
use axum::body::Body;
use axum::http::{Method, Response, StatusCode};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use super::{Answer, Asked, Dashboard, Running};
use crate::http::{error, json_response, not_found, wrong_method};
use crate::log::log_error;
use crate::theme::Theme;

const DAY: i64 = 24 * 60 * 60;
pub const THEME_SET: &str = "/api/theme/set";
/// A logo of 200 kB, as base64, and the colors.
pub const THEME_KB: usize = 300;
pub const PREFIXES: [&str; 8] = [
    "/api/kpis",
    "/api/alerts",
    "/api/theme",
    "/api/users",
    "/api/settings",
    "/api/admins",
    "/api/agents",
    "/api/tokens",
];

type Done = std::result::Result<Value, Response<Body>>;

fn invalid(message: &str) -> Response<Body> {
    error(StatusCode::BAD_REQUEST, "invalid", message)
}

fn failed(problem: &str) -> Response<Body> {
    log_error!("the dashboard cannot change the data folder: {problem}");
    error(
        StatusCode::INTERNAL_SERVER_ERROR,
        "internal",
        "Internal error",
    )
}

/// Problems that people can fix, such as a value that the app does not accept.
fn refused(problem: String) -> Response<Body> {
    error(StatusCode::BAD_REQUEST, "refused", &problem)
}

fn missing(what: &str) -> Response<Body> {
    error(
        StatusCode::NOT_FOUND,
        "not_found",
        &format!("There is no {what}"),
    )
}

fn read<T: DeserializeOwned>(body: &[u8]) -> std::result::Result<T, Response<Body>> {
    serde_json::from_slice(body).map_err(|_| invalid("The request is not what the dashboard sends"))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Email {
    email: String,
    #[serde(default)]
    role: Option<String>,
    /// For signing out: also end API tokens.
    #[serde(default)]
    tokens: bool,
    /// Checked before, in production.
    #[serde(default, rename = "confirm")]
    _confirm: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Setting {
    name: String,
    /// JSON for settings. For features, what somebody would type: on, off, a
    /// role or a share such as 20%.
    #[serde(default)]
    value: Option<Value>,
    /// Checked before, in production.
    #[serde(default, rename = "confirm")]
    _confirm: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Import {
    values: BTreeMap<String, Value>,
    /// Without it, only shows what would change.
    #[serde(default)]
    apply: bool,
    /// Checked before, in production.
    #[serde(default, rename = "confirm")]
    _confirm: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewTheme {
    /// As `theme export` prints it. Without it, the default.
    #[serde(default)]
    theme: Option<Value>,
    /// Checked before, in production.
    #[serde(default, rename = "confirm")]
    _confirm: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Named {
    name: String,
    #[serde(default)]
    role: Option<String>,
    /// Checked before, in production.
    #[serde(default, rename = "confirm")]
    _confirm: bool,
}

/// What an admin does.
struct Doing<'a> {
    admin: &'a Admin,
    data: &'a Folder,
    running: &'a Running,
}

impl Doing<'_> {
    fn entry(&self, action: &'static str, subject: String, detail: Option<String>) -> NewEntry {
        NewEntry {
            actor: Actor::Admin(self.admin.id.clone()),
            action,
            subject: Some(subject),
            detail,
            request: None,
        }
    }

    /// Without the entry, nothing happens. What the action refuses, the admin
    /// reads.
    fn record<T>(
        &self,
        entry: NewEntry,
        action: impl FnOnce() -> crate::Result<T>,
        changed: impl FnOnce(&T) -> bool,
    ) -> std::result::Result<T, Response<Body>> {
        let audit = self.data.audit().map_err(|problem| failed(&problem))?;
        let id = audit
            .begin(&entry, app_data::now())
            .map_err(|problem| failed(&problem))?;
        let result = action();
        let _ = audit.end(id, result.as_ref().is_ok_and(changed));
        result.map_err(refused)
    }
}

mod agents;
mod alerts;
mod kpis;
mod tokens;

pub async fn answer(dashboard: &Dashboard, asked: Asked) -> Answer {
    let path = asked.parts.uri.path().to_string();
    let is_admins = path.starts_with("/api/admins") || path.starts_with("/api/tokens");
    let admin = dashboard.admin(&asked, if is_admins { Role::Owner } else { Role::Viewer })?;
    let is_change = asked.parts.method == Method::POST;
    if is_change {
        dashboard.admin(&asked, Role::Admin)?;
    } else if asked.parts.method != Method::GET {
        return Err(wrong_method("GET, POST"));
    }
    let Some(data) = dashboard.data.clone() else {
        let message = "There are no users or settings without a data folder. Set DATA_DIR";
        return Err(error(StatusCode::NOT_FOUND, "no_data", message));
    };
    let Some(running) = dashboard.running() else {
        let message = "The app is not running yet";
        return Err(error(StatusCode::SERVICE_UNAVAILABLE, "busy", message));
    };
    if is_change {
        // In production, nothing changes by mistake: the page asks first.
        let body = serde_json::from_slice::<Value>(&asked.body).ok();
        let confirmed = body.as_ref().and_then(|body| body.get("confirm"));
        // Comparing settings before an import changes nothing.
        let is_preview = path == "/api/settings/import"
            && body.as_ref().and_then(|body| body.get("apply")) != Some(&Value::Bool(true));
        if dashboard.about().is_production() && !is_preview && confirmed != Some(&Value::Bool(true))
        {
            let message = "This is production. Confirm the change first";
            return Err(error(StatusCode::PRECONDITION_REQUIRED, "confirm", message));
        }
    }
    let asked_for = asked.parts.uri.query().unwrap_or_default().to_string();
    let body = asked.body;
    let done = tokio::task::spawn_blocking(move || {
        let doing = Doing {
            admin: &admin,
            data: &data,
            running: &running,
        };
        match (path.as_str(), is_change) {
            ("/api/kpis", false) => kpis::list(&doing),
            ("/api/kpis/report", false) => kpis::report(&doing, &asked_for),
            ("/api/kpis/save", true) => kpis::save(&doing, &body),
            ("/api/alerts", false) => alerts::list(&doing),
            ("/api/alerts/add" | "/api/alerts/change", true) => {
                alerts::save(&doing, path.ends_with("/add"), &body)
            }
            ("/api/alerts/remove", true) => alerts::remove(&doing, &body),
            ("/api/theme", false) => theme(&doing),
            (THEME_SET | "/api/theme/reset", true) => change_theme(&doing, &path, &body),
            ("/api/users", false) => users(&doing),
            (path, true) if path.starts_with("/api/users/") => {
                change_user(&doing, &path["/api/users/".len()..], &body)
            }
            ("/api/settings", false) => settings(&doing),
            ("/api/settings/export", false) => export(&doing),
            ("/api/settings/import", true) => import(&doing, &body),
            ("/api/settings/set" | "/api/settings/reset", true) => {
                change_setting(&doing, &path, &body)
            }
            ("/api/agents", false) => agents::list(&doing),
            ("/api/agents/switch", true) => agents::switch(&doing, &body),
            ("/api/agents/disconnect", true) => agents::disconnect(&doing, &body),
            ("/api/tokens", false) => tokens::list(&doing),
            ("/api/tokens/make", true) => tokens::make(&doing, &body),
            ("/api/tokens/end", true) => tokens::end(&doing, &body),
            ("/api/admins", false) => admins(&doing),
            (path, true) if path.starts_with("/api/admins/") => {
                change_admin(&doing, &path["/api/admins/".len()..], &body)
            }
            _ => Err(not_found()),
        }
    });
    let value = done
        .await
        .unwrap_or_else(|_| Err(failed("the task failed")))?;
    Ok(json_response(StatusCode::OK, value.to_string()))
}

fn theme(doing: &Doing) -> Done {
    let theme = Theme::load(doing.data).map_err(|problem| failed(&problem))?;
    Ok(json!({ "theme": theme, "defaults": Theme::defaults() }))
}

fn change_theme(doing: &Doing, path: &str, body: &[u8]) -> Done {
    let NewTheme { theme, .. } = read(body)?;
    let (theme, action, done) = match (path, theme) {
        (THEME_SET, Some(theme)) => {
            let theme = Theme::parse(theme.to_string().as_bytes()).map_err(refused)?;
            (theme, "theme.set", "The theme is saved")
        }
        (THEME_SET, None) => return Err(invalid("Give a theme")),
        _ => (
            Theme::default(),
            "theme.reset",
            "The theme is the default again",
        ),
    };
    let entry = NewEntry {
        actor: Actor::Admin(doing.admin.id.clone()),
        action,
        subject: None,
        detail: None,
        request: None,
    };
    doing.record(entry, || theme.save(doing.data), |_| true)?;
    Ok(json!({ "done": done }))
}

fn users(doing: &Doing) -> Done {
    if !doing.data.has(SYSTEM) {
        return Ok(json!({ "roles": doing.running.roles, "users": [] }));
    }
    let users = doing.data.users().map_err(|problem| failed(&problem))?;
    let all = users
        .list(crate::auth::now())
        .map_err(|problem| failed(&problem))?;
    let all: Vec<Value> = all
        .iter()
        .map(|one| {
            let (state, until) = match &one.state {
                State::SignedIn => ("signed in", None),
                State::SignedOut => ("signed out", None),
                State::Disabled => ("disabled", None),
                State::Invited(until) => ("invited", Some(until.as_str())),
            };
            json!({
                "email": one.email,
                "role": one.role,
                "state": state,
                "invitedUntil": until,
                "knownRole": doing.running.roles.contains(&one.role),
            })
        })
        .collect();
    Ok(json!({ "roles": doing.running.roles, "users": all }))
}

fn change_user(doing: &Doing, action: &str, body: &[u8]) -> Done {
    let Email {
        email,
        role,
        tokens,
        ..
    } = read(body)?;
    let email = email.trim().to_string();
    let roles = &doing.running.roles;
    if roles.is_empty() {
        return Err(refused(
            "The app has no users, because app.config.ts declares no roles".into(),
        ));
    }
    let check = |role: &str| match roles.iter().any(|one| one == role) {
        true => Ok(()),
        false => Err(refused(format!(
            "There is no role {role}. There are: {}",
            roles.join(", ")
        ))),
    };
    let users = doing.data.users().map_err(|problem| failed(&problem))?;
    let found = users.find(&email).map_err(|problem| failed(&problem))?;
    let subject = match &found {
        Some(user) => user.id.clone(),
        None => crate::auth::email_subject(&email),
    };
    let now = crate::auth::now();
    let link = |role: Option<&str>, time: i64| -> Done {
        let secret = crate::auth::secret();
        let entry = match role {
            Some(role) => doing.entry("users.invite", subject.clone(), Some(role.into())),
            None => doing.entry("users.link", subject.clone(), None),
        };
        let add = || users.add_link(&crate::auth::hash(&secret), &email, role, now + time);
        doing.record(entry, add, |_| true)?;
        Ok(json!({ "link": doing.running.address.link(&secret, doing.running.port) }))
    };
    let found_or = |is_found: bool, done: String| match is_found {
        true => Ok(json!({ "done": done })),
        false => Err(missing(&format!("user {email}"))),
    };
    match action {
        "invite" => {
            let role = role.unwrap_or_else(|| roles[0].clone());
            check(&role)?;
            if !crate::is_email(&email) {
                return Err(refused(format!("{email:?} is not an email address")));
            }
            if found.is_some() {
                return Err(refused(format!(
                    "{email} has an account already. Make a link to choose a new password instead"
                )));
            }
            link(Some(&role), 7 * DAY)
        }
        "link" => match found {
            Some(user)
                if users
                    .is_disabled(&user.id)
                    .map_err(|problem| failed(&problem))? =>
            {
                Err(refused(format!(
                    "{email} is disabled. Enable the account first"
                )))
            }
            Some(_) => link(None, crate::auth::LINK_TIME),
            None => Err(missing(&format!("user {email}"))),
        },
        "role" => {
            let role = role.ok_or_else(|| invalid("Choose a role"))?;
            check(&role)?;
            let entry = doing.entry("users.role", subject, Some(role.clone()));
            let is_found = doing.record(entry, || users.set_role(&email, &role), |found| *found)?;
            found_or(is_found, format!("{email} has the role {role}"))
        }
        "sign-out" => {
            let detail = tokens.then(|| "and API tokens".to_string());
            let entry = doing.entry("users.sign-out", subject, detail);
            let is_found =
                doing.record(entry, || users.sign_out(&email, tokens), |found| *found)?;
            let more = if tokens { " and API tokens" } else { "" };
            found_or(is_found, format!("Ended all sessions{more} of {email}"))
        }
        "disable" | "enable" => {
            let is_disabled = action == "disable";
            let entry = doing.entry(
                if is_disabled {
                    "users.disable"
                } else {
                    "users.enable"
                },
                subject,
                None,
            );
            let change = || users.set_disabled(&email, is_disabled);
            let is_found = doing.record(entry, change, |found| *found)?;
            let done = match is_disabled {
                true => format!("{email} is disabled"),
                false => format!("{email} can sign in again"),
            };
            found_or(is_found, done)
        }
        "delete" => {
            let entry = doing.entry("users.delete", subject, None);
            let is_found = doing.record(entry, || users.delete(&email), |found| *found)?;
            found_or(
                is_found,
                format!("Deleted {email}. What the app has stored about them is still there"),
            )
        }
        _ => Err(not_found()),
    }
}

fn settings(doing: &Doing) -> Done {
    let stored = doing.data.settings().map_err(|problem| failed(&problem))?;
    Ok(doing.running.declared.describe(&stored))
}

fn export(doing: &Doing) -> Done {
    let stored = doing.data.settings().map_err(|problem| failed(&problem))?;
    Ok(json!({ "values": doing.running.declared.export(&stored) }))
}

fn change_setting(doing: &Doing, path: &str, body: &[u8]) -> Done {
    let Setting { name, value, .. } = read(body)?;
    let declared = &doing.running.declared;
    let done = match (path, value) {
        ("/api/settings/set", Some(value)) => {
            let shown: String = value.to_string().chars().take(200).collect();
            let entry = doing.entry("settings.set", name.clone(), Some(shown));
            let change = || match &value {
                // Features take what somebody would type, as with the command.
                Value::String(typed) if declared.is_feature(&name) => {
                    declared.change(doing.data, &name, Some(typed))
                }
                value => declared.set_json(doing.data, &name, value),
            };
            doing.record(entry, change, |_| true)
        }
        ("/api/settings/set", None) => return Err(invalid("Give a value")),
        _ => {
            let entry = doing.entry("settings.reset", name.clone(), None);
            doing.record(entry, || declared.change(doing.data, &name, None), |_| true)
        }
    };
    Ok(json!({ "done": done? }))
}

/// Shows what would change, or changes it.
fn import(doing: &Doing, body: &[u8]) -> Done {
    let Import { values, apply, .. } = read(body)?;
    let declared = &doing.running.declared;
    let stored = doing.data.settings().map_err(|problem| failed(&problem))?;
    let current = declared.export(&stored);
    let mut changes = Vec::new();
    let mut problems = Vec::new();
    for (name, value) in &values {
        match declared.check_json(name, value) {
            Ok(checked) => {
                let before = current.get(name);
                let after: Value = serde_json::from_str(&checked).unwrap_or(Value::Null);
                if before != Some(&after) {
                    changes.push(json!({ "name": name, "before": before, "after": after }));
                }
            }
            Err(problem) => problems.push(json!({ "name": name, "problem": problem })),
        }
    }
    if apply {
        if !problems.is_empty() {
            return Err(refused(
                "Some values are not accepted. Leave them out first".into(),
            ));
        }
        let names: Vec<&str> = changes
            .iter()
            .filter_map(|change| change["name"].as_str())
            .collect();
        let detail: String = names.join(", ").chars().take(200).collect();
        let entry = doing.entry(
            "settings.import",
            format!("{} values", names.len()),
            Some(detail),
        );
        let set = || {
            for change in &changes {
                let name = change["name"].as_str().unwrap_or_default();
                declared.set_json(doing.data, name, &change["after"])?;
            }
            Ok(())
        };
        doing.record(entry, set, |_| true)?;
    }
    Ok(json!({ "changes": changes, "problems": problems, "applied": apply }))
}

fn admins(doing: &Doing) -> Done {
    let admins = doing.data.admins().and_then(|admins| admins.list());
    let admins = admins.map_err(|problem| failed(&problem))?;
    let all: Vec<Value> = admins
        .iter()
        .map(
            |ListedAdmin {
                 admin,
                 created,
                 signed_in,
                 passkeys,
             }| {
                json!({
                    "name": admin.name,
                    "role": admin.role,
                    "createdMs": created * 1000,
                    "signedInMs": signed_in.map(|at| at * 1000),
                    "passkeys": passkeys,
                    "isYou": admin.id == doing.admin.id,
                })
            },
        )
        .collect();
    Ok(json!({ "admins": all }))
}

fn change_admin(doing: &Doing, action: &str, body: &[u8]) -> Done {
    let Named { name, role, .. } = read(body)?;
    let role = role
        .as_deref()
        .map(Role::parse)
        .transpose()
        .map_err(refused)?;
    let admins = doing.data.admins().map_err(|problem| failed(&problem))?;
    let subject = format!("admin {name}");
    let changed = |result: Changed, done: String| match result {
        Changed::Done => Ok(json!({ "done": done })),
        Changed::Missing => Err(missing(&format!("admin {name}"))),
        Changed::LastOwner => Err(refused(format!(
            "{name} is the last owner. Make another admin an owner first"
        ))),
    };
    let is_done = |result: &Changed| *result == Changed::Done;
    match action {
        "invite" => {
            app_data::admins::check_name(&name).map_err(refused)?;
            let (code, hash) = super::new_code();
            let entry = doing.entry(
                "admin.invite",
                subject,
                role.map(|role| role.name().to_string()),
            );
            let invite = || admins.invite(&name, role, &hash, crate::auth::now());
            let exists = doing.record(entry, invite, |_| true)?;
            Ok(json!({ "code": code, "exists": exists }))
        }
        "role" => {
            let role = role.ok_or_else(|| invalid("Choose a role"))?;
            let entry = doing.entry("admin.role", subject, Some(role.name().into()));
            let result = doing.record(entry, || admins.set_role(&name, role), is_done)?;
            changed(result, format!("{name} has the role {}", role.name()))
        }
        "sign-out" => {
            let entry = doing.entry("admin.sign-out", subject, None);
            let found = doing.record(entry, || admins.sign_out(&name), |found| *found)?;
            match found {
                true => Ok(json!({ "done": format!("Ended all sessions of {name}") })),
                false => Err(missing(&format!("admin {name}"))),
            }
        }
        "remove" => {
            let entry = doing.entry("admin.remove", subject, None);
            let result = doing.record(entry, || admins.remove(&name), is_done)?;
            changed(result, format!("Removed {name}, with their passkeys"))
        }
        _ => Err(not_found()),
    }
}
