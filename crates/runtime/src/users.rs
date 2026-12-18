//! `my-app users`, with which operators manage accounts.

use app_bundle::Bundle;
use app_data::audit::{Actor, NewEntry, operator};
use app_data::{Folder, Listed, State};
use clap::Subcommand;
use runtime::{Address, LINK_TIME, Result};

const DAY: i64 = 24 * 60 * 60;
/// Where the app is if nobody has chosen another.
const PORT: u16 = 3000;

#[derive(Subcommand)]
pub enum Change {
    /// Print a link with which somebody can make an account, for 7 days
    Invite {
        email: String,
        /// [default: the first role of the app]
        #[arg(long)]
        role: Option<String>,
    },
    /// Print a link with which a user can choose a new password, for 1 hour
    Link { email: String },
    /// Give a user another role
    Role { email: String, role: String },
    /// End all sessions of a user
    SignOut {
        email: String,
        /// Also end their API tokens
        #[arg(long)]
        tokens: bool,
    },
    /// Keep a user out, but keep the account. Ends sessions, API tokens and agents
    Disable { email: String },
    /// Let a disabled user in again
    Enable { email: String },
    /// End every agent that a user connected
    Disconnect { email: String },
    /// Delete an account or an invitation. What the app has stored about the user
    /// stays
    Delete { email: String },
}

pub async fn run(
    bundle: &Bundle,
    data: &Folder,
    address: &Address,
    change: Option<Change>,
) -> Result<()> {
    let roles = runtime::describe(bundle).await?.roles;
    let Some(first) = roles.first() else {
        return Err("the app has no users, because app.config.ts declares no roles".into());
    };
    let check = |role: &str| match roles.iter().any(|one| one == role) {
        true => Ok(()),
        false => Err(format!(
            "there is no role {role:?}. There are: {}",
            roles.join(", ")
        )),
    };
    let users = data.users()?;
    let audit = data.audit()?;
    // Written before each change, so that none happens without it.
    let record = |action, subject: String, detail: Option<&str>| NewEntry {
        actor: Actor::Operator(operator()),
        action,
        subject: Some(subject),
        detail: detail.map(String::from),
        request: None,
    };
    // Users by their ID. Not everyone invited has one, so they are named by a
    // hash of their address.
    let subject = |email: &str| -> Result<String> {
        Ok(match users.find(email)? {
            Some(user) => user.id,
            None => runtime::email_subject(email),
        })
    };
    let now = runtime::now();
    let found = |is_found, email: &str, done: String| match is_found {
        true => {
            println!("{done}");
            Ok(())
        }
        false => Err(format!("there is no user {email}")),
    };
    let link = |email: &str, role: Option<&str>, time| {
        let secret = runtime::secret();
        let entry = match role {
            Some(role) => record("users.invite", subject(email)?, Some(role)),
            None => record("users.link", subject(email)?, None),
        };
        let add = || users.add_link(&runtime::hash(&secret), email, role, now + time);
        audit.record(&entry, add)?;
        println!("{}", address.link(&secret, PORT));
        if *address == Address::Local {
            eprintln!("PUBLIC_URL is not set, so this is for port {PORT} of this computer");
        }
        Ok(())
    };
    match change {
        None => {
            let all = users.list(now)?;
            let agents = users.every_connection(now)?;
            if all.is_empty() {
                println!("there are no users yet");
            }
            let width = |of: fn(&Listed) -> &str| {
                all.iter()
                    .map(|one| of(one).chars().count())
                    .max()
                    .unwrap_or_default()
            };
            let (emails, names) = (width(|one| &one.email), width(|one| &one.role));
            for Listed { email, role, state } in &all {
                let state = match state {
                    State::SignedIn => "signed in".into(),
                    State::SignedOut => "signed out".into(),
                    State::Disabled => "disabled".into(),
                    State::Invited(ends) => format!("invited until {ends}"),
                };
                let unknown = match check(role) {
                    Ok(()) => "",
                    Err(_) => {
                        ". This version of the app does not have the role, so it gives no rights"
                    }
                };
                println!("{email:<emails$}  {role:<names$}  {state}{unknown}");
                for agent in agents.iter().filter(|one| one.email == *email) {
                    let agent = &agent.agent;
                    let from = runtime::agent_host(&agent.client);
                    let used = agent
                        .used
                        .as_ref()
                        .map_or("never used".to_string(), |used| format!("last used {used}"));
                    println!(
                        "  agent {} from {from}: {}. Until {}, {used}",
                        agent.name,
                        agent.scopes.join(" "),
                        agent.ends
                    );
                }
            }
            Ok(())
        }
        Some(Change::Invite { email, role }) => {
            let role = role.as_ref().unwrap_or(first);
            check(role)?;
            if !runtime::is_email(email.trim()) {
                return Err(format!("{email:?} is not an email address"));
            }
            if users.find(&email)?.is_some() {
                return Err(format!(
                    "{email} has an account already. For a link to choose a new password, use: users link {email}"
                ));
            }
            link(&email, Some(role), 7 * DAY)
        }
        Some(Change::Link { email }) => match users.find(&email)? {
            Some(user) if users.is_disabled(&user.id)? => Err(format!(
                "{email} is disabled. To change that, use: users enable {email}"
            )),
            Some(_) => link(&email, None, LINK_TIME),
            None => Err(format!("there is no user {email}")),
        },
        Some(Change::Role { email, role }) => {
            check(&role)?;
            let done = format!("{email} has the role {role}");
            let entry = record("users.role", subject(&email)?, Some(&role));
            let is_found =
                audit.record_when(&entry, || users.set_role(&email, &role), |found| *found)?;
            found(is_found, &email, done)
        }
        Some(Change::SignOut { email, tokens }) => {
            let more = if tokens { " and API tokens" } else { "" };
            let done = format!("ended all sessions{more} of {email}");
            let detail = tokens.then_some("and API tokens");
            let entry = record("users.sign-out", subject(&email)?, detail);
            let is_found =
                audit.record_when(&entry, || users.sign_out(&email, tokens), |found| *found)?;
            found(is_found, &email, done)
        }
        Some(Change::Disable { email }) => {
            let done = format!("{email} is disabled");
            let entry = record("users.disable", subject(&email)?, None);
            let is_found =
                audit.record_when(&entry, || users.set_disabled(&email, true), |found| *found)?;
            found(is_found, &email, done)
        }
        Some(Change::Enable { email }) => {
            let done = format!("{email} can sign in again");
            let entry = record("users.enable", subject(&email)?, None);
            let is_found =
                audit.record_when(&entry, || users.set_disabled(&email, false), |found| *found)?;
            found(is_found, &email, done)
        }
        Some(Change::Disconnect { email }) => {
            let entry = record("users.disconnect", subject(&email)?, None);
            let ended = audit.record_when(
                &entry,
                || users.disconnect_all(&email),
                |ended| ended.is_some_and(|count| count > 0),
            )?;
            match ended {
                Some(0) => found(true, &email, format!("{email} has no agents")),
                Some(1) => found(true, &email, format!("disconnected the agent of {email}")),
                Some(count) => found(
                    true,
                    &email,
                    format!("disconnected {count} agents of {email}"),
                ),
                None => found(false, &email, String::new()),
            }
        }
        Some(Change::Delete { email }) => {
            let done =
                format!("deleted {email}. What the app has stored about them is still there");
            let entry = record("users.delete", subject(&email)?, None);
            let is_found = audit.record_when(&entry, || users.delete(&email), |found| *found)?;
            found(is_found, &email, done)
        }
    }
}
