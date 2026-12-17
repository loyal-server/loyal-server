//! What whoever runs the app can change while it runs: its settings, and features
//! that are on or off. The app declares them, and the data folder keeps what was
//! changed.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use app_data::{Folder, Stored, User};
use serde_json::Value;
use serde_json::value::RawValue;

use crate::app::App;
use crate::log::log;
use crate::schema::Schema;
use crate::text::printable;
use crate::{Result, needs_data};

/// How often to look for changes by other processes.
const PAUSE: Duration = Duration::from_millis(500);
/// Bytes of one value. All of them go to the worker with each call.
const LONGEST: usize = 16 * 1024;

/// Values for handlers as they are now. This is the start of a JSON object, or
/// nothing for handlers that get none.
#[derive(Clone, Default)]
pub struct Values(Arc<RwLock<String>>);

impl Values {
    /// Together with what is only for one call.
    pub fn get(&self, user: Option<&User>) -> Box<RawValue> {
        let values = self.0.read().unwrap();
        if values.is_empty() {
            return RawValue::NULL.to_owned();
        }
        let user = serde_json::to_string(&user).expect("is plain data");
        let values = format!("{values},\"user\":{user}}}");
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
}

/// What is right for this version of the app. Both are JSON objects.
struct Current {
    settings: String,
    features: String,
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
        }
    }

    pub fn is_empty(&self) -> bool {
        self.settings.is_none() && self.features.is_empty()
    }

    fn setting(&self, name: &str) -> Option<&Schema> {
        self.settings.as_ref()?.field(name)
    }

    /// Returns a clean copy of `value`, or what is wrong with it.
    fn check(&self, name: &str, value: &str) -> Result<String> {
        if self.features.contains_key(name) {
            return match value {
                "true" | "false" => Ok(value.into()),
                _ => Err(format!("{name} is a feature, so it can only be on or off")),
            };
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
            let value = valid.get(name.as_str()).map(String::as_str);
            (name.as_str(), value.unwrap_or("false"))
        });
        Current {
            settings: write(settings),
            features: write(features),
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
            let is_on = find(name).as_deref() == Some("true");
            let state = if is_on { "on" } else { "off" };
            text += &format!("  {name} = {state}\n      {}\n", printable(description));
        }
        for problem in self.current(stored).ignored {
            text += &format!("\n{problem}\n");
        }
        text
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
            Some("on") if is_feature => Some("true".into()),
            Some("off") if is_feature => Some("false".into()),
            Some(_) if is_feature => {
                return Err(format!("{name} is a feature, so it can only be on or off"));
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
        Ok(match (value, typed) {
            (Some(_), Some(typed)) if is_feature => format!("{name} is now {typed}"),
            (Some(value), _) => format!("{name} is now {}", printable(&value)),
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
                        log!(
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
                log!("{problem}");
            }
        }
        *last = Last { stored, ignored };
        let env = self.env.get();
        let values = format!(r#"{{"env":{env},"settings":{settings},"features":{features}"#);
        *self.values.0.write().unwrap() = values;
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
        assert_eq!(current.features, r#"{"gate":false}"#);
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
        assert_eq!(current.features, r#"{"gate":true}"#);
        assert_eq!(current.ignored.len(), 2, "{:?}", current.ignored);
        assert!(
            current.ignored[0].contains("text must"),
            "{:?}",
            current.ignored
        );
        // It was a setting before.
        let current = declared().current(&stored(&[("gate", "\"a\"")]));
        assert_eq!(current.features, r#"{"gate":false}"#);
        assert_eq!(current.ignored.len(), 1);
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
