//! `my-app admin`, with which operators manage admins of the dashboard. Whoever
//! can run it can do anything on this machine anyway, so it also helps admins
//! who lost their passkeys.

use app_data::Folder;
use app_data::admins::{CODE_TIME, Changed, Listed, Role};
use app_data::audit::{Actor, NewEntry, operator};
use clap::Subcommand;
use runtime::Result;

#[derive(Subcommand)]
pub enum Change {
    /// Print a one-time code for a new admin, or for one who needs another passkey.
    /// It works for 1 hour
    Invite {
        name: String,
        /// viewer, admin or owner. [default for new admins: viewer]
        #[arg(long)]
        role: Option<String>,
    },
    /// Give an admin another role: viewer, admin or owner
    Role { name: String, role: String },
    /// End all sessions of an admin
    SignOut { name: String },
    /// Remove an admin, with their passkeys
    Remove { name: String },
}

/// Such as "2026-12-18 09:30 UTC".
fn time(seconds: i64) -> String {
    let text = runtime::timestamp(seconds.max(0) as u64 * 1000);
    format!("{} {} UTC", &text[..10], &text[11..16])
}

pub fn run(data: &Folder, change: Option<Change>) -> Result<()> {
    let admins = data.admins()?;
    let audit = data.audit()?;
    let record = |action, name: &str, detail: Option<&str>| NewEntry {
        actor: Actor::Operator(operator()),
        action,
        subject: Some(format!("admin {name}")),
        detail: detail.map(String::from),
        request: None,
    };
    let changed = |changed: Changed, name: &str, done: String| match changed {
        Changed::Done => {
            println!("{done}");
            Ok(())
        }
        Changed::Missing => Err(format!("there is no admin {name}")),
        Changed::LastOwner => Err(format!(
            "{name} is the last owner. Make another admin an owner first"
        )),
    };
    let is_done = |result: &Changed| *result == Changed::Done;
    match change {
        None => {
            let all = admins.list()?;
            if all.is_empty() {
                println!(
                    "there are no admins yet. Make the first with: admin invite NAME --role owner"
                );
            }
            let width = all.iter().map(|one| one.admin.name.chars().count()).max();
            let width = width.unwrap_or_default();
            for Listed {
                admin,
                signed_in,
                passkeys,
                ..
            } in &all
            {
                let passkeys = match passkeys {
                    1 => "1 passkey ".to_string(),
                    count => format!("{count} passkeys"),
                };
                let signed_in = match signed_in {
                    Some(at) => format!("last signed in {}", time(*at)),
                    None => "never signed in".into(),
                };
                let (name, role) = (&admin.name, admin.role.name());
                println!("{name:<width$}  {role:<6}  {passkeys}  {signed_in}");
            }
            Ok(())
        }
        Some(Change::Invite { name, role }) => {
            let role = role.as_deref().map(Role::parse).transpose()?;
            let (code, hash) = runtime::admin_code();
            let entry = record("admin.invite", &name, role.map(Role::name));
            let exists =
                audit.record(&entry, || admins.invite(&name, role, &hash, runtime::now()))?;
            let hours = CODE_TIME / 3600;
            let what = match exists {
                true => format!("{name} can add a passkey"),
                false => {
                    let role = role.unwrap_or(Role::Viewer).name();
                    format!("{name} becomes an admin with the role {role}")
                }
            };
            println!(
                "{code}\nWith this code, {what}. Open the dashboard and enter it within {hours} hour. It works once, and replaces older codes for {name}"
            );
            Ok(())
        }
        Some(Change::Role { name, role }) => {
            let role = Role::parse(&role)?;
            let entry = record("admin.role", &name, Some(role.name()));
            let done = format!("{name} has the role {}", role.name());
            let result = audit.record_when(&entry, || admins.set_role(&name, role), is_done)?;
            changed(result, &name, done)
        }
        Some(Change::SignOut { name }) => {
            let entry = record("admin.sign-out", &name, None);
            let found = audit.record_when(&entry, || admins.sign_out(&name), |found| *found)?;
            match found {
                true => {
                    println!("ended all sessions of {name}");
                    Ok(())
                }
                false => Err(format!("there is no admin {name}")),
            }
        }
        Some(Change::Remove { name }) => {
            let entry = record("admin.remove", &name, None);
            let done = format!("removed {name}, with their passkeys");
            let result = audit.record_when(&entry, || admins.remove(&name), is_done)?;
            changed(result, &name, done)
        }
    }
}
