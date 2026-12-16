//! Values that the app declares and the operator sets. They are read when the
//! server starts, and are never part of the build or the app's snapshot.

use std::collections::{BTreeMap, HashMap};
use std::ffi::OsString;

use serde::{Deserialize, Serialize};
use serde_json::value::{RawValue, to_raw_value};

use crate::Result;

/// How the app declares one value.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Variable {
    pub secret: bool,
    /// The front end may have it too.
    pub public: bool,
}

/// Shorter ones are no real secrets, and would hide parts of other words.
const SHORTEST: usize = 8;

/// What each call gets.
#[derive(Clone, Default)]
pub struct Env {
    /// An object, or null if there are none.
    pub json: Box<RawValue>,
    /// What the front end may have too.
    pub public: BTreeMap<String, String>,
    /// The longest first, since one can be part of another.
    secrets: Vec<(String, String)>,
}

impl Env {
    /// `extra` holds values from a file. The real environment comes first.
    pub fn read(
        declared: &BTreeMap<String, Variable>,
        extra: &HashMap<String, String>,
        environment: impl Fn(&str) -> Option<OsString>,
    ) -> Result<Self> {
        let (mut values, mut secrets) = (BTreeMap::new(), Vec::new());
        let mut public = BTreeMap::new();
        let mut missing = Vec::new();
        for (name, variable) in declared {
            let value = match environment(name) {
                Some(value) => value
                    .into_string()
                    .map_err(|_| format!("the environment value {name} is not valid text"))?,
                None => extra.get(name).cloned().unwrap_or_default(),
            };
            // An empty one is nearly always a mistake in a deployment.
            if value.is_empty() {
                missing.push(name.as_str());
                continue;
            }
            if variable.secret && value.len() >= SHORTEST {
                // Logged objects are JSON, where some characters look different.
                let quoted = serde_json::Value::from(value.as_str()).to_string();
                let quoted = &quoted[1..quoted.len() - 1];
                if quoted != value {
                    secrets.push((name.clone(), quoted.into()));
                }
                secrets.push((name.clone(), value.clone()));
            }
            if variable.public && !variable.secret {
                public.insert(name.clone(), value.clone());
            }
            values.insert(name, value);
        }
        if !missing.is_empty() {
            return Err(format!(
                "app.config.ts declares environment values that are not set: {}\nSet them in the environment. `dev` and `test` also read them from .env",
                missing.join(", ")
            ));
        }
        secrets.sort_by_key(|(_, value)| std::cmp::Reverse(value.len()));
        Ok(Self {
            json: to_raw_value(&values).expect("is plain data"),
            public,
            secrets,
        })
    }

    /// Takes secrets out of a text for the log. This is for accidents: code that
    /// wants to can write them in another way.
    pub fn hide(&self, text: &str) -> String {
        let hide = |text: String, (name, value): &(String, String)| {
            text.replace(value.as_str(), &format!("[{name}]"))
        };
        self.secrets.iter().fold(text.into(), hide)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_are_complete_and_secrets_hidden() {
        let secret = Variable {
            secret: true,
            public: false,
        };
        let names = ["KEY", "LONG_KEY", "PIN"].map(|name| (name.to_string(), secret));
        let declared: BTreeMap<_, _> = (names.into_iter())
            .chain([(
                "PLACE".into(),
                Variable {
                    secret: false,
                    public: true,
                },
            )])
            .collect();
        let extra = HashMap::from(
            [("KEY", "12345678"), ("PIN", "1234"), ("PLACE", "file")]
                .map(|(name, value)| (name.to_string(), value.to_string())),
        );
        let environment = |name: &str| match name {
            "LONG_KEY" => Some("a12345678b".into()),
            "PLACE" => Some("a place".into()),
            _ => None,
        };
        let env = Env::read(&declared, &extra, environment).unwrap();
        assert_eq!(
            env.json.get(),
            r#"{"KEY":"12345678","LONG_KEY":"a12345678b","PIN":"1234","PLACE":"a place"}"#
        );
        let public = BTreeMap::from([("PLACE".to_string(), "a place".to_string())]);
        assert_eq!(env.public, public);
        assert_eq!(
            env.hide("12345678 a12345678b 1234 a place"),
            "[KEY] [LONG_KEY] 1234 a place"
        );

        let empty = |name: &str| (name == "KEY").then(OsString::new);
        let error = Env::read(&declared, &extra, empty).err().unwrap();
        assert!(error.contains("not set: KEY, LONG_KEY\n"), "{error}");
        assert_eq!(Env::default().hide("a"), "a");
    }
}
