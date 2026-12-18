//! What whoever runs the app can change while it runs: its settings, and features
//! that are on or off, or on for some users. The app declares them, and the data folder keeps what was
//! changed.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use app_data::{Folder, Stored, User};
use aws_lc_rs::digest;
use serde_json::Value;
use serde_json::value::RawValue;

use crate::app::App;
use crate::auth::{Identity, Via};
use crate::log::{log, log_error, log_warn};
use crate::schema::Schema;
use crate::text::printable;
use crate::{Result, needs_data};

/// How often to look for changes by other processes.
const PAUSE: Duration = Duration::from_millis(500);
/// Bytes of one value. All of them go to the worker with each call.
const LONGEST: usize = 16 * 1024;

/// For whom a feature is on.
#[derive(Debug, Clone, PartialEq)]
enum Gate {
    Off,
    On,
    Role(String),
    /// Of all users, in percent.
    Share(u8),
}

impl Gate {
    /// Reads what somebody has typed, or what is stored other than true and false.
    fn parse(text: &str, roles: &[String]) -> Option<Self> {
        match text {
            "on" => return Some(Self::On),
            "off" => return Some(Self::Off),
            // Without roles, there are no users.
            _ if roles.is_empty() => return None,
            _ => {}
        }
        if let Some(share) = text.strip_suffix('%') {
            let share = share.parse().ok().filter(|share| (1..=100).contains(share));
            return share.map(Self::Share);
        }
        let role = roles.iter().find(|role| *role == text)?;
        Some(Self::Role(role.clone()))
    }

    fn read(json: &str, roles: &[String]) -> Option<Self> {
        match serde_json::from_str(json).ok()? {
            Value::Bool(true) => Some(Self::On),
            Value::Bool(false) => Some(Self::Off),
            Value::String(text) if text != "on" && text != "off" => Self::parse(&text, roles),
            _ => None,
        }
    }

    fn json(&self) -> String {
        match self {
            Self::Off => "false".into(),
            Self::On => "true".into(),
            Self::Role(role) => Value::from(role.as_str()).to_string(),
            Self::Share(share) => format!("\"{share}%\""),
        }
    }

    /// As somebody would type it.
    fn typed(&self) -> String {
        match self {
            Self::Off => "off".into(),
            Self::On => "on".into(),
            Self::Role(role) => role.clone(),
            Self::Share(share) => format!("{share}%"),
        }
    }

    /// Visitors have no role, and nothing by which to know them again.
    fn is_on(&self, feature: &str, user: Option<&User>) -> bool {
        match self {
            Self::Off => false,
            Self::On => true,
            Self::Role(role) => user.is_some_and(|user| user.role == *role),
            Self::Share(share) => user.is_some_and(|user| place(feature, &user.id) < *share),
        }
    }
}

impl std::fmt::Display for Gate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Off => write!(f, "off"),
            Self::On => write!(f, "on"),
            Self::Role(role) => write!(f, "on for the role {role}"),
            Self::Share(share) => write!(f, "on for {share}% of users"),
        }
    }
}

/// From 0 to 99. Always the same for one user, so whoever has a feature keeps it when
/// its share grows. Other features have other users, so that nobody gets all new
/// things first.
fn place(feature: &str, user: &str) -> u8 {
    // Names of features never contain the separator.
    let hash = digest::digest(&digest::SHA256, format!("{feature}:{user}").as_bytes());
    let start = hash.as_ref()[..8].try_into().expect("has 32 bytes");
    (u64::from_be_bytes(start) % 100) as u8
}

/// Values for handlers as they are now.
#[derive(Clone, Default)]
pub struct Values(Arc<RwLock<Shown>>);

#[derive(Default)]
struct Shown {
    /// The start of a JSON object, or nothing for handlers that get none.
    start: String,
    features: Vec<(String, Gate)>,
}

impl Values {
    /// Together with what is only for one call.
    pub fn get(&self, caller: Option<&Identity>) -> Box<RawValue> {
        let values = self.0.read().unwrap();
        if values.start.is_empty() {
            return RawValue::NULL.to_owned();
        }
        let user = caller.map(|caller| &caller.user);
        let via = match caller.map(|caller| &caller.via) {
            None => "null",
            Some(Via::Browser) => "\"browser\"",
            Some(Via::Token(_)) => "\"token\"",
            Some(Via::Agent { .. }) => "\"agent\"",
        };
        let features = values.features.iter().map(|(name, gate)| {
            let is_on = if gate.is_on(name, user) {
                "true"
            } else {
                "false"
            };
            (name.as_str(), is_on)
        });
        let (start, features) = (&values.start, write(features));
        let user = serde_json::to_string(&user).expect("is plain data");
        let values = format!("{start},\"features\":{features},\"user\":{user},\"via\":{via}}}");
        RawValue::from_string(values).expect("is made of JSON")
    }
}

/// What the app declares.
#[derive(Debug, Clone, Default)]
pub struct Declared {
    /// An object, in which every field has a default.
    settings: Option<Schema>,
    /// Descriptions, by name.
    features: BTreeMap<String, String>,
    roles: Vec<String>,
}

/// What is right for this version of the app.
struct Current {
    /// A JSON object.
    settings: String,
    features: Vec<(String, Gate)>,
    /// Stored values that are not used, and why.
    ignored: Vec<String>,
}

fn object(name: &str, value: &str) -> String {
    format!("{{{}:{value}}}", Value::from(name))
}

impl Declared {
    pub fn of(app: &App) -> Self {
        Self {
            settings: app.settings.clone(),
            features: app.features.clone(),
            roles: app.roles.clone(),
        }
    }

    pub fn is_feature(&self, name: &str) -> bool {
        self.features.contains_key(name)
    }

    pub fn is_empty(&self) -> bool {
        self.settings.is_none() && self.features.is_empty()
    }

    fn setting(&self, name: &str) -> Option<&Schema> {
        self.settings.as_ref()?.field(name)
    }

    fn gate_rule(&self, name: &str) -> String {
        let start = format!("{name} is a feature, so it can only be");
        match &self.roles[..] {
            [] => format!("{start} on or off"),
            roles => format!(
                "{start} on, off, a share of users from 1% to 100%, or a role: {}",
                roles.join(", ")
            ),
        }
    }

    /// Returns a clean copy of `value`, or what is wrong with it.
    fn check(&self, name: &str, value: &str) -> Result<String> {
        if self.features.contains_key(name) {
            let gate = Gate::read(value, &self.roles);
            return gate
                .map(|gate| gate.json())
                .ok_or_else(|| self.gate_rule(name));
        }
        let schema = self.setting(name).ok_or_else(|| {
            let settings = self.settings.iter().flat_map(Schema::fields);
            let names: Vec<_> = settings
                .map(|(name, _)| name)
                .chain(self.features.keys().map(String::as_str))
                .collect();
            match names.is_empty() {
                true => "the app has no settings and no features".to_string(),
                false => format!(
                    "the app has no setting or feature {name:?}. It has: {}",
                    names.join(", ")
                ),
            }
        })?;
        if value.len() > LONGEST {
            return Err(format!("{name} can have at most {} KB", LONGEST / 1024));
        }
        // As a part of something, so that problems begin with the name.
        let part = Schema::object([(name, schema)]);
        let checked = part.check(object(name, value).as_bytes());
        let checked = checked.map_err(|invalid| invalid.to_string())?;
        let mut checked: BTreeMap<String, Box<RawValue>> =
            serde_json::from_str(&checked).map_err(|error| error.to_string())?;
        let value = checked.remove(name).ok_or("it has no value")?;
        Ok(value.get().into())
    }

    fn current(&self, stored: &[Stored]) -> Current {
        let mut valid = BTreeMap::new();
        let mut ignored = Vec::new();
        for Stored { name, value } in stored {
            // Another version may know it, so this is not worth a word.
            if self.setting(name).is_none() && !self.features.contains_key(name) {
                continue;
            }
            match self.check(name, value) {
                Ok(value) => drop(valid.insert(name.as_str(), value)),
                Err(problem) => ignored.push(printable(&format!(
                    "the stored value of {name} is not used, because this version of the app does not accept it: {problem}"
                ))),
            }
        }
        let settings = self.settings.iter().flat_map(Schema::fields);
        let settings = settings.map(|(name, schema)| {
            let value = valid.get(name).map(String::as_str);
            (name, value.or(schema.default()).unwrap_or("null"))
        });
        let features = self.features.keys().map(|name| {
            let value = valid.get(name.as_str());
            let gate = value.and_then(|value| Gate::read(value, &self.roles));
            (name.clone(), gate.unwrap_or(Gate::Off))
        });
        Current {
            settings: write(settings),
            features: features.collect(),
            ignored,
        }
    }

    /// For the terminal.
    pub fn list(&self, stored: &[Stored]) -> String {
        if self.is_empty() {
            return "the app has no settings and no features\n".into();
        }
        let find = |name: &str| {
            let stored = stored.iter().find(|one| one.name == name)?;
            self.check(name, &stored.value).ok()
        };
        let mut text = String::new();
        let settings: Vec<_> = self.settings.iter().flat_map(Schema::fields).collect();
        if !settings.is_empty() {
            text += "settings\n";
        }
        for (name, schema) in settings {
            let default = schema.default().unwrap_or("null");
            let line = match find(name) {
                Some(value) if value != default => format!("{value}  (default: {default})"),
                _ => default.into(),
            };
            text += &format!("  {name} = {}\n", printable(&line));
            if let Some(description) = schema.description() {
                text += &format!("      {}\n", printable(description));
            }
        }
        if !self.features.is_empty() {
            text += "features\n";
        }
        for (name, description) in &self.features {
            let gate = find(name).and_then(|value| Gate::read(&value, &self.roles));
            let state = gate.unwrap_or(Gate::Off);
            text += &format!("  {name} = {state}\n      {}\n", printable(description));
        }
        for problem in self.current(stored).ignored {
            text += &format!("\n{problem}\n");
        }
        text
    }

    /// For the dashboard: each setting with its schema and value, each feature
    /// with its state, and what is stored but not used.
    pub fn describe(&self, stored: &[Stored]) -> Value {
        let find = |name: &str| {
            let stored = stored.iter().find(|one| one.name == name)?;
            self.check(name, &stored.value).ok()
        };
        let json = |text: &str| serde_json::from_str::<Value>(text).unwrap_or(Value::Null);
        let settings = self
            .settings
            .iter()
            .flat_map(Schema::fields)
            .map(|(name, schema)| {
                let default = schema.default().unwrap_or("null");
                let value = find(name);
                serde_json::json!({
                    "name": name,
                    "value": json(value.as_deref().unwrap_or(default)),
                    "default": json(default),
                    "isDefault": value.as_deref().is_none_or(|value| value == default),
                    "description": schema.description(),
                    "schema": schema,
                })
            });
        let features = self.features.iter().map(|(name, description)| {
            let gate = find(name).and_then(|value| Gate::read(&value, &self.roles));
            let gate = gate.unwrap_or(Gate::Off);
            serde_json::json!({
                "name": name,
                "description": description,
                "state": gate.to_string(),
                "typed": gate.typed(),
            })
        });
        serde_json::json!({
            "settings": settings.collect::<Vec<_>>(),
            "features": features.collect::<Vec<_>>(),
            "roles": self.roles,
            "ignored": self.current(stored).ignored,
        })
    }

    /// What is stored and valid, as JSON values, to carry to another environment.
    pub fn export(&self, stored: &[Stored]) -> BTreeMap<String, Value> {
        let valid = stored.iter().filter_map(|one| {
            let value = self.check(&one.name, &one.value).ok()?;
            Some((one.name.clone(), serde_json::from_str(&value).ok()?))
        });
        valid.collect()
    }

    /// Checks a value as [`Self::export`] gives it. Returns a clean copy.
    pub fn check_json(&self, name: &str, value: &Value) -> Result<String> {
        self.check(name, &value.to_string())
    }

    /// Stores a value as [`Self::export`] gives it, after checking it.
    pub fn set_json(&self, data: &Folder, name: &str, value: &Value) -> Result<String> {
        let checked = self.check_json(name, value)?;
        data.system()?.set(name, Some(&checked))?;
        Ok(format!("{name} is now {}", printable(&checked)))
    }

    /// What this version would not use of what is stored.
    pub fn ignored(&self, stored: &[Stored]) -> Vec<String> {
        self.current(stored).ignored
    }

    /// Stores what somebody has typed. Without a value, it has its default again.
    pub fn change(&self, data: &Folder, name: &str, typed: Option<&str>) -> Result<String> {
        let is_feature = self.features.contains_key(name);
        let value = match typed {
            // Must also work if what is stored is not valid any more.
            None if is_feature || self.setting(name).is_some() => None,
            None => return self.check(name, "null").map(|_| String::new()),
            Some(typed) if is_feature => {
                let gate = Gate::parse(typed, &self.roles).ok_or_else(|| self.gate_rule(name))?;
                data.system()?.set(name, Some(&gate.json()))?;
                return Ok(format!("{name} is now {gate}"));
            }
            Some(typed) => {
                let value = match self.setting(name) {
                    Some(schema) => schema.read(typed),
                    None => Value::Null,
                };
                Some(self.check(name, &value.to_string())?)
            }
        };
        data.system()?.set(name, value.as_deref())?;
        Ok(match value {
            Some(value) => format!("{name} is now {}", printable(&value)),
            _ if is_feature => format!("{name} is off again"),
            _ => {
                let default = self.setting(name).and_then(Schema::default);
                let default = printable(default.unwrap_or("null"));
                format!("{name} has its default again: {default}")
            }
        })
    }
}

fn write<'a>(fields: impl Iterator<Item = (&'a str, &'a str)>) -> String {
    let fields = fields.map(|(name, value)| format!("{}:{value}", Value::from(name)));
    format!("{{{}}}", fields.collect::<Vec<_>>().join(","))
}

/// Of a running app.
pub struct Settings {
    declared: Declared,
    env: Box<RawValue>,
    values: Values,
    last: Mutex<Last>,
}

#[derive(Default)]
struct Last {
    stored: Vec<Stored>,
    ignored: Vec<String>,
}

impl Settings {
    /// `env` is JSON too. Follows changes in `data` for as long as this exists.
    pub fn start(declared: Declared, env: &RawValue, data: Option<&Folder>) -> Result<Arc<Self>> {
        let settings = Arc::new(Self {
            declared,
            env: env.to_owned(),
            values: Values::default(),
            last: Mutex::default(),
        });
        if settings.declared.is_empty() {
            settings.show(Vec::new());
            return Ok(settings);
        }
        let data = data.ok_or_else(needs_data)?;
        let mut changes = data.changes();
        settings.show(changes.look()?.unwrap_or_default());
        let weak = Arc::downgrade(&settings);
        let mut last_problem = None;
        let follow = move || {
            loop {
                std::thread::sleep(PAUSE);
                let Some(settings) = weak.upgrade() else {
                    return;
                };
                let problem = match changes.look() {
                    Ok(Some(stored)) => {
                        settings.update(stored);
                        None
                    }
                    Ok(None) => None,
                    Err(problem) => Some(problem),
                };
                if problem != last_problem {
                    if let Some(problem) = &problem {
                        log_error!(
                            "the settings stay as they are, because they cannot be read: {problem}"
                        );
                    }
                    last_problem = problem;
                }
            }
        };
        let thread = std::thread::Builder::new().name("settings".into());
        let thread = thread.spawn(follow);
        thread.map_err(|error| format!("cannot follow changes of settings: {error}"))?;
        Ok(settings)
    }

    pub fn values(&self) -> &Values {
        &self.values
    }

    fn update(&self, stored: Vec<Stored>) {
        let all = |stored: &[Stored]| -> BTreeSet<(String, String)> {
            let pairs = stored
                .iter()
                .map(|one| (one.name.clone(), one.value.clone()));
            pairs.collect()
        };
        let (before, after) = (all(&self.last.lock().unwrap().stored), all(&stored));
        let mut names: Vec<_> = before
            .symmetric_difference(&after)
            .map(|(name, _)| name)
            .collect();
        names.dedup();
        for name in names {
            // Not the value, which can be long.
            log!("{} was changed", printable(name));
        }
        self.show(stored);
    }

    /// Takes effect for calls that start from now on.
    fn show(&self, stored: Vec<Stored>) {
        let mut last = self.last.lock().unwrap();
        let Current {
            settings,
            features,
            ignored,
        } = self.declared.current(&stored);
        for problem in &ignored {
            if !last.ignored.contains(problem) {
                log_warn!("{problem}");
            }
        }
        *last = Last { stored, ignored };
        let env = self.env.get();
        let start = format!(r#"{{"env":{env},"settings":{settings}"#);
        *self.values.0.write().unwrap() = Shown { start, features };
    }

    /// For tests: in memory only, on top of what `set` did since `reset`.
    pub fn set(&self, values: &BTreeMap<String, Value>) -> Result<()> {
        let mut stored = self.last.lock().unwrap().stored.clone();
        for (name, value) in values {
            let value = self.declared.check(name, &value.to_string())?;
            stored.retain(|one| one.name != *name);
            let name = name.clone();
            stored.push(Stored { name, value });
        }
        self.show(stored);
        Ok(())
    }

    /// Everything has its default again.
    pub fn reset(&self) {
        self.show(Vec::new());
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn declared() -> Declared {
        let field = |json: Value| Schema::parse("a", &json).unwrap();
        let text = field(json!({ "type": "string", "maxLength": 5, "default": "" }));
        let number = field(
            json!({ "type": "number", "minimum": -9, "default": 1, "description": "How many" }),
        );
        let null = json!({ "anyOf": [{ "type": "string" }, { "type": "null" }], "default": null });
        let list = json!({ "type": "array", "items": { "type": "string" }, "default": [] });
        let (null, list) = (field(null), field(list));
        let fields = [
            ("text", &text),
            ("number", &number),
            ("null", &null),
            ("list", &list),
        ];
        Declared {
            settings: Some(Schema::object(fields)),
            features: BTreeMap::from([("gate".into(), "Opens the gate".into())]),
            roles: Vec::new(),
        }
    }

    fn stored(values: &[(&str, &str)]) -> Vec<Stored> {
        let one = |(name, value): &(&str, &str)| Stored {
            name: (*name).into(),
            value: (*value).into(),
        };
        values.iter().map(one).collect()
    }

    #[test]
    fn stored_values_must_fit_this_version() {
        let current = declared().current(&[]);
        let expected = r#"{"text":"","number":1,"null":null,"list":[]}"#;
        assert_eq!(current.settings, expected);
        assert_eq!(current.features, [("gate".into(), Gate::Off)]);
        let current = declared().current(&stored(&[
            ("text", "\"too long\""),
            ("number", "2"),
            ("null", "\"a\""),
            ("list", "nonsense"),
            ("gate", "true"),
            ("later", "1"),
        ]));
        let expected = r#"{"text":"","number":2,"null":"a","list":[]}"#;
        assert_eq!(current.settings, expected);
        assert_eq!(current.features, [("gate".into(), Gate::On)]);
        assert_eq!(current.ignored.len(), 2, "{:?}", current.ignored);
        assert!(
            current.ignored[0].contains("text must"),
            "{:?}",
            current.ignored
        );
        // It was a setting before.
        let current = declared().current(&stored(&[("gate", "\"a\"")]));
        assert_eq!(current.features, [("gate".into(), Gate::Off)]);
        assert_eq!(current.ignored.len(), 1);
    }

    #[test]
    fn features_can_be_on_for_some_users() {
        let parent = tempfile::tempdir().unwrap();
        let data = Folder::new(parent.path().join("data"));
        let mut declared = declared();
        for typed in ["staff", "20%"] {
            let problem = declared.change(&data, "gate", Some(typed)).unwrap_err();
            assert!(problem.ends_with("only be on or off"), "{problem}");
        }
        declared.roles = vec!["customer".into(), "staff".into()];
        for (typed, json, expected) in [
            ("staff", "\"staff\"", "on for the role staff"),
            ("20%", "\"20%\"", "on for 20% of users"),
            ("off", "false", "off"),
        ] {
            let said = declared.change(&data, "gate", Some(typed));
            assert_eq!(said, Ok(format!("gate is now {expected}")));
            let stored = data.settings().unwrap();
            assert_eq!(stored[0].value, json);
            let text = declared.list(&stored);
            assert!(text.contains(&format!("  gate = {expected}\n")), "{text}");
        }
        for typed in ["boss", "0%", "101%", "-1%", "1.5%", "%", "20", "true", ""] {
            let problem = declared.change(&data, "gate", Some(typed)).unwrap_err();
            let expected = "from 1% to 100%, or a role: customer, staff";
            assert!(problem.ends_with(expected), "{typed}: {problem}");
        }
        // A version without the role turns it off.
        let current = declared.current(&stored(&[("gate", "\"boss\"")]));
        assert_eq!(current.features, [("gate".into(), Gate::Off)]);
        assert_eq!(current.ignored.len(), 1);
    }

    #[test]
    fn a_share_keeps_its_users_when_it_grows() {
        let users: Vec<User> = (0..10_000)
            .map(|number| User {
                id: format!("{number:x}"),
                email: String::new(),
                role: "staff".into(),
            })
            .collect();
        let with = |feature: &str, share| {
            let has = |user: &&User| Gate::Share(share).is_on(feature, Some(user));
            users
                .iter()
                .filter(has)
                .map(|user| &user.id)
                .collect::<BTreeSet<_>>()
        };
        let (few, more) = (with("a", 20), with("a", 30));
        assert!((1800..2200).contains(&few.len()), "{}", few.len());
        assert!((2800..3200).contains(&more.len()), "{}", more.len());
        assert!(few.is_subset(&more));
        assert_eq!(with("a", 100).len(), users.len());
        // Another feature goes to others.
        let both = few.intersection(&with("b", 20)).count();
        assert!((300..500).contains(&both), "{both}");
        // Must never change, or users would lose what they have.
        assert_eq!(["1", "2", "3"].map(|user| place("a", user)), [71, 84, 45]);

        let staff = Gate::Role("staff".into());
        let customer = Gate::Role("customer".into());
        assert!(staff.is_on("a", Some(&users[0])) && !customer.is_on("a", Some(&users[0])));
        for gate in [staff, Gate::Share(100), Gate::Off] {
            assert!(!gate.is_on("a", None));
        }
        assert!(Gate::On.is_on("a", None));
    }

    #[test]
    fn typed_values_are_read_as_the_setting_needs() {
        let parent = tempfile::tempdir().unwrap();
        let data = Folder::new(parent.path().join("data"));
        let declared = declared();
        let change = |name: &str, typed: Option<&str>| declared.change(&data, name, typed);
        for (name, typed, expected) in [
            ("text", "12", "\"12\""),
            ("text", "null", "\"null\""),
            ("number", "-5", "-5"),
            ("null", "a b", "\"a b\""),
            ("null", "null", "null"),
            ("list", r#"["a"]"#, r#"["a"]"#),
            ("gate", "on", "on"),
            ("gate", "off", "off"),
        ] {
            let expected = format!("{name} is now {expected}");
            assert_eq!(change(name, Some(typed)), Ok(expected));
        }
        let long = "a".repeat(LONGEST + 1);
        for (name, typed, expected) in [
            ("text", Some("123456"), "text must"),
            ("number", Some("many"), "number must be a number"),
            ("number", Some("-10"), "number must be"),
            ("null", Some(long.as_str()), "at most 16 KB"),
            ("gate", Some("true"), "only be on or off"),
            (
                "gone",
                Some("1"),
                "no setting or feature \"gone\". It has: text, number, null, list, gate",
            ),
            ("gone", None, "no setting or feature"),
        ] {
            let problem = change(name, typed).unwrap_err();
            assert!(problem.contains(expected), "{problem}");
        }
        let text = declared.list(&data.settings().unwrap());
        assert!(
            text.contains("  number = -5  (default: 1)\n      How many\n"),
            "{text}"
        );
        assert!(
            text.contains("  gate = off\n      Opens the gate\n"),
            "{text}"
        );
        let expected = "number has its default again: 1";
        assert_eq!(change("number", None).as_deref(), Ok(expected));
        assert_eq!(change("gate", None).as_deref(), Ok("gate is off again"));
        assert_eq!(data.settings().unwrap().len(), 3);
    }
}
