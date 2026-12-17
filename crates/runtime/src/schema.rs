//! What an endpoint accepts and returns: the part of JSON Schema that our
//! `schema` library writes. Everything else is refused when the app is loaded,
//! so that no rule is ever ignored.

mod check;
mod formats;
mod pattern;

use regex::Regex;
use serde::{Serialize, Serializer};
use serde_json::{Map, Value};

pub use check::Invalid;
use formats::Format;

/// No schema can contain itself, so this also limits how deep data can be.
const MAX_DEPTH: usize = 32;
const MAX_PARTS: usize = 5000;
/// JavaScript cannot tell larger whole numbers apart.
const MAX_INTEGER: f64 = 9_007_199_254_740_991.0;

pub fn is_email(text: &str) -> bool {
    Format::Email.accepts(text)
}

#[derive(Debug, Clone)]
pub struct Schema {
    kind: Kind,
    nullable: bool,
    /// JSON that has been checked. Used for a missing field.
    default: Option<String>,
    /// Where it came from.
    json: Value,
}

#[derive(Debug, Clone)]
enum Kind {
    Text {
        length: Range<usize>,
        pattern: Option<Regex>,
        format: Option<Format>,
    },
    Number {
        range: Range<f64>,
        is_whole: bool,
    },
    Boolean,
    OneOfTexts(Vec<String>),
    OneOfNumbers(Vec<f64>),
    List {
        length: Range<usize>,
        items: Box<Schema>,
    },
    Object(Vec<Field>),
    Record(Box<Schema>),
}

/// Both ends are allowed.
#[derive(Debug, Clone, Copy)]
struct Range<T> {
    least: Option<T>,
    most: Option<T>,
}

#[derive(Debug, Clone)]
struct Field {
    name: String,
    required: bool,
    schema: Schema,
}

impl Serialize for Schema {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.json.serialize(serializer)
    }
}

impl Schema {
    /// Reads JSON Schema. Errors begin with the place in it, which starts with
    /// `name`.
    pub fn parse(name: &str, json: &Value) -> Result<Self, String> {
        Parser { parts: 0 }.schema(json, name, 0)
    }

    /// Every field can be left out.
    pub fn object<'a>(fields: impl IntoIterator<Item = (&'a str, &'a Schema)>) -> Self {
        let fields: Vec<_> = (fields.into_iter())
            .map(|(name, schema)| Field {
                name: name.into(),
                required: false,
                schema: schema.clone(),
            })
            .collect();
        let properties =
            (fields.iter()).map(|field| (field.name.clone(), field.schema.json.clone()));
        let properties: Map<_, _> = properties.collect();
        Self {
            json: serde_json::json!({
                "type": "object", "properties": properties, "additionalProperties": false
            }),
            kind: Kind::Object(fields),
            nullable: false,
            default: None,
        }
    }

    /// Of an object, by name.
    pub fn fields(&self) -> impl Iterator<Item = (&str, &Schema)> {
        let fields = match &self.kind {
            Kind::Object(fields) => fields.as_slice(),
            _ => &[],
        };
        fields
            .iter()
            .map(|field| (field.name.as_str(), &field.schema))
    }

    /// As JSON.
    pub fn default(&self) -> Option<&str> {
        self.default.as_deref()
    }

    pub fn description(&self) -> Option<&str> {
        self.json.get("description")?.as_str()
    }

    /// What somebody has typed. Only text needs no quotes. The result is not
    /// checked.
    pub fn read(&self, typed: &str) -> Value {
        let is_text = matches!(self.kind, Kind::Text { .. } | Kind::OneOfTexts(_));
        match is_text {
            true if self.nullable && typed == "null" => Value::Null,
            true => typed.into(),
            false => serde_json::from_str(typed).unwrap_or_else(|_| typed.into()),
        }
    }

    pub fn is_object(&self) -> bool {
        matches!(self.kind, Kind::Object(_) | Kind::Record(_)) && !self.nullable
    }

    /// One field of an object.
    pub fn field(&self, name: &str) -> Option<&Schema> {
        let Kind::Object(fields) = &self.kind else {
            return None;
        };
        let field = fields.iter().find(|field| field.name == name);
        field.map(|field| &field.schema)
    }

    /// How to write this in an address, and whether it is a list. `None` if that
    /// is not possible.
    pub fn plain(&self) -> Option<(bool, Plain)> {
        let plain = match &self.kind {
            _ if self.nullable => return None,
            Kind::Text { .. } | Kind::OneOfTexts(_) => Plain::Text,
            Kind::Number { .. } | Kind::OneOfNumbers(_) => Plain::Number,
            Kind::Boolean => Plain::Boolean,
            Kind::List { items, .. } => {
                let (is_list, plain) = items.plain()?;
                return (!is_list).then_some((true, plain));
            }
            Kind::Object(_) | Kind::Record(_) => return None,
        };
        Some((false, plain))
    }

    /// Whether all of it can be written in an address.
    pub fn check_for_query(&self) -> Result<(), String> {
        let Kind::Object(fields) = &self.kind else {
            return Err("must be an object with a list of fields".into());
        };
        if self.nullable {
            return Err("cannot be null".into());
        }
        match fields.iter().find(|field| field.schema.plain().is_none()) {
            Some(Field { name, .. }) => Err(format!(
                "\"{name}\" can only be text, a number, a boolean or a list of these"
            )),
            None => Ok(()),
        }
    }
}

/// A value that can be written without JSON.
#[derive(Debug, Clone, Copy)]
pub enum Plain {
    Text,
    Number,
    Boolean,
}

impl Plain {
    /// Anything that does not fit stays text.
    pub fn json(self, text: String) -> Value {
        let is_number = || text.starts_with(|c: char| c == '-' || c.is_ascii_digit());
        let value = match self {
            Self::Number if is_number() => serde_json::from_str(&text).map(Value::Number).ok(),
            Self::Boolean => text.parse().map(Value::Bool).ok(),
            _ => None,
        };
        value.unwrap_or(Value::String(text))
    }
}

struct Parser {
    parts: usize,
}

/// The keywords of one schema. Each is taken out when it is understood.
struct Keywords<'a> {
    map: Map<String, Value>,
    place: &'a str,
}

impl Keywords<'_> {
    fn problem(&self, problem: impl std::fmt::Display) -> String {
        format!("{}: {problem}", self.place)
    }

    fn take<T>(
        &mut self,
        name: &str,
        rule: &str,
        read: impl Fn(&Value) -> Option<T>,
    ) -> Result<Option<T>, String> {
        let Some(value) = self.map.shift_remove(name) else {
            return Ok(None);
        };
        let problem = || self.problem(format!("\"{name}\" must be {rule}"));
        read(&value).map(Some).ok_or_else(problem)
    }

    fn text(&mut self, name: &str) -> Result<Option<String>, String> {
        self.take(name, "text", |value| value.as_str().map(String::from))
    }

    fn range<T: PartialOrd>(
        &mut self,
        [least, most]: [&str; 2],
        rule: &str,
        read: impl Fn(&Value) -> Option<T>,
    ) -> Result<Range<T>, String> {
        let range = Range {
            least: self.take(least, rule, &read)?,
            most: self.take(most, rule, &read)?,
        };
        match (&range.least, &range.most) {
            (Some(a), Some(b)) if a > b => {
                Err(self.problem(format!("\"{least}\" is more than \"{most}\"")))
            }
            _ => Ok(range),
        }
    }

    fn length(&mut self, names: [&str; 2]) -> Result<Range<usize>, String> {
        self.range(names, "a whole number from 0", |value| {
            usize::try_from(value.as_u64()?).ok()
        })
    }
}

impl Parser {
    fn schema(&mut self, json: &Value, place: &str, depth: usize) -> Result<Schema, String> {
        let mut keywords = Keywords {
            map: json.as_object().cloned().unwrap_or_default(),
            place,
        };
        if keywords.map.is_empty() {
            return Err(keywords.problem("must be made with \"schema\" from script-server"));
        }
        self.parts += 1;
        if depth > MAX_DEPTH || self.parts > MAX_PARTS {
            return Err(keywords.problem("the schema is too large"));
        }
        keywords.text("description")?;
        let default = keywords.map.shift_remove("default");

        let (kind, nullable) = if let Some(choices) = keywords.map.shift_remove("anyOf") {
            let null = serde_json::json!({ "type": "null" });
            let of = match choices.as_array().map(Vec::as_slice) {
                Some([of, second]) if *second == null => of,
                _ => return Err(keywords.problem("\"anyOf\" is only supported for null")),
            };
            (self.schema(of, place, depth + 1)?.kind, true)
        } else {
            (self.kind(&mut keywords, depth)?, false)
        };
        if let Some(name) = keywords.map.keys().next() {
            return Err(keywords.problem(format!("\"{name}\" is not supported here")));
        }
        let mut schema = Schema {
            kind,
            nullable,
            default: None,
            json: json.clone(),
        };
        if let Some(default) = default {
            let checked = schema.check(default.to_string().as_bytes());
            let problem =
                |invalid| keywords.problem(format!("the default is not valid: {invalid}"));
            schema.default = Some(checked.map_err(problem)?);
        }
        Ok(schema)
    }

    fn kind(&mut self, keywords: &mut Keywords, depth: usize) -> Result<Kind, String> {
        let place = keywords.place;
        let kind = keywords.text("type")?.unwrap_or_default();
        if let Some(values) = keywords.map.shift_remove("enum") {
            let values = values.as_array().filter(|values| !values.is_empty());
            let texts = |value: &Value| value.as_str().map(String::from);
            let kind = values.and_then(|values| match kind.as_str() {
                "string" => Some(Kind::OneOfTexts(
                    values.iter().map(texts).collect::<Option<_>>()?,
                )),
                "number" => Some(Kind::OneOfNumbers(
                    values.iter().map(Value::as_f64).collect::<Option<_>>()?,
                )),
                _ => None,
            });
            return kind
                .ok_or_else(|| keywords.problem("oneOf() needs only texts or only numbers"));
        }
        Ok(match kind.as_str() {
            "string" => {
                let format = keywords.take("format", "a supported format", |value| {
                    Format::named(value.as_str()?)
                })?;
                let pattern = keywords.text("pattern")?;
                if format == Some(Format::Url) && pattern.as_deref() != Some("^https?://") {
                    return Err(keywords.problem("url() cannot have a pattern of its own"));
                }
                let pattern = pattern
                    .map(|pattern| pattern::compile(&pattern))
                    .transpose();
                Kind::Text {
                    length: keywords.length(["minLength", "maxLength"])?,
                    pattern: pattern.map_err(|problem| keywords.problem(problem))?,
                    format,
                }
            }
            "number" => Kind::Number {
                range: keywords.range(["minimum", "maximum"], "a number", Value::as_f64)?,
                is_whole: false,
            },
            "integer" => {
                let rule = "a whole number that JavaScript can represent";
                let range = keywords.range(["minimum", "maximum"], rule, |value| {
                    let number = value.as_f64()?;
                    (number.fract() == 0.0 && number.abs() <= MAX_INTEGER).then_some(number)
                })?;
                // Enforcing a limit that the schema does not mention would make
                // it wrong for everyone who reads it.
                if range.least.is_none() || range.most.is_none() {
                    return Err(keywords.problem("an integer needs a minimum and a maximum"));
                }
                Kind::Number {
                    range,
                    is_whole: true,
                }
            }
            "boolean" => Kind::Boolean,
            "array" => {
                let items = keywords.map.shift_remove("items").unwrap_or_default();
                Kind::List {
                    length: keywords.length(["minItems", "maxItems"])?,
                    items: self
                        .schema(&items, &format!("{place}[]"), depth + 1)?
                        .into(),
                }
            }
            "object" => {
                let others = keywords.map.shift_remove("additionalProperties");
                match others {
                    Some(Value::Bool(false)) => Kind::Object(self.fields(keywords, depth)?),
                    Some(values @ Value::Object(_)) => Kind::Record(
                        self.schema(&values, &format!("{place}[]"), depth + 1)?
                            .into(),
                    ),
                    _ => return Err(keywords.problem("an object must list all its fields")),
                }
            }
            _ => return Err(keywords.problem("must be made with \"schema\" from script-server")),
        })
    }

    fn fields(&mut self, keywords: &mut Keywords, depth: usize) -> Result<Vec<Field>, String> {
        let properties = keywords.take("properties", "an object", |value| {
            value.as_object().cloned()
        })?;
        let properties = properties.unwrap_or_default();
        let required = keywords.take("required", "a list of fields", |value| {
            let names = value.as_array()?.iter();
            let known = |name: &&str| properties.contains_key(*name);
            names
                .map(|name| name.as_str().filter(known).map(String::from))
                .collect::<Option<Vec<_>>>()
        })?;
        let required = required.unwrap_or_default();
        let field = |(name, json): (&String, &Value)| {
            let place = format!("{}.{name}", keywords.place);
            Ok(Field {
                name: name.clone(),
                required: required.contains(name),
                schema: self.schema(json, &place, depth + 1)?,
            })
        };
        properties.iter().map(field).collect()
    }
}

#[cfg(test)]
mod tests;
