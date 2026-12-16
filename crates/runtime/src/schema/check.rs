//! Checks JSON against a schema while reading it, and writes a clean copy with
//! defaults filled in. Nothing is kept in between: a short text can describe
//! millions of values, which would take far more memory than the text.
//!
//! Only the copy may be used. The original can hold things that other readers
//! see differently, such as the same field twice.

use std::collections::HashSet;
use std::fmt;

use serde::Serialize;
use serde::de::{DeserializeSeed, Deserializer, Error, IgnoredAny, MapAccess, SeqAccess, Visitor};

use super::{Field, Kind, Range, Schema};

/// Rolldown turns on a feature of `serde_json` that gives some numbers to us as an
/// object with this field. It is on only if both are built together, so both ways
/// must work. Someone can also send such an object, which then is that number.
const NUMBER: &str = "$serde_json::private::Number";
/// Each `{}` in a list can become a long object through its defaults. Workers
/// accept somewhat more than this.
const MAX_COPY: usize = crate::wire::MAX_OUTPUT;
const MAX_PROBLEMS: usize = 20;
/// Names of fields come from whoever sent the data.
const LONGEST_NAME: usize = 64;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Problem {
    /// Such as `lines[0].sku`. Empty for the whole value.
    pub path: String,
    /// What is wrong, without repeating the value.
    pub message: String,
}

#[derive(Debug, PartialEq)]
pub enum Invalid {
    NotJson,
    /// At least one, and not more than 20.
    Problems(Vec<Problem>),
}

impl fmt::Display for Invalid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self::Problems(problems) = self else {
            return f.write_str("it is not valid JSON");
        };
        for (i, Problem { path, message }) in problems.iter().enumerate() {
            let separator = if i == 0 { "" } else { "\n" };
            let path = if path.is_empty() {
                "the whole value"
            } else {
                path
            };
            write!(f, "{separator}{path} {message}")?;
        }
        Ok(())
    }
}

impl Schema {
    /// Returns a clean copy of `json`.
    pub fn check(&self, json: &[u8]) -> Result<String, Invalid> {
        let mut check = Check {
            out: String::new(),
            path: Vec::new(),
            problems: Vec::new(),
            stopped: false,
        };
        let mut reader = serde_json::Deserializer::from_slice(json);
        let part = Part {
            schema: self,
            check: &mut check,
        };
        let read = part.deserialize(&mut reader).and_then(|()| reader.end());
        if read.is_err() && !check.stopped {
            return Err(Invalid::NotJson);
        }
        match check.problems.is_empty() {
            true => Ok(check.out),
            false => Err(Invalid::Problems(check.problems)),
        }
    }
}

enum Step<'s> {
    Field(&'s str),
    Key(String),
    Index(usize),
}

struct Check<'s> {
    out: String,
    path: Vec<Step<'s>>,
    problems: Vec<Problem>,
    /// Reading ended early, because of the problems found so far.
    stopped: bool,
}

impl Check<'_> {
    fn path(&self) -> String {
        let mut path = String::new();
        for step in &self.path {
            let name = match step {
                Step::Index(index) => {
                    path += &format!("[{index}]");
                    continue;
                }
                Step::Field(name) => name,
                Step::Key(name) => name.as_str(),
            };
            let is_plain = |c: char| c.is_alphanumeric() || matches!(c, '_' | '-' | '$');
            if !name.is_empty() && name.chars().all(is_plain) && name.len() <= LONGEST_NAME {
                let dot = if path.is_empty() { "" } else { "." };
                path += &format!("{dot}{name}");
            } else {
                let cut = &name[..name.floor_char_boundary(LONGEST_NAME)];
                path += &format!("[{cut:?}]");
            }
        }
        path
    }

    /// An error means that there are enough problems to stop reading.
    fn problem<E: Error>(&mut self, message: impl Into<String>) -> Result<(), E> {
        self.problems.push(Problem {
            path: self.path(),
            message: message.into(),
        });
        match self.problems.len() < MAX_PROBLEMS {
            true => Ok(()),
            false => Err(self.stop()),
        }
    }

    fn stop<E: Error>(&mut self) -> E {
        self.stopped = true;
        E::custom("stopped")
    }

    fn write(&mut self, value: impl Serialize) {
        self.out += &serde_json::to_string(&value).expect("is plain data");
    }
}

fn count(number: usize, what: &str) -> String {
    let s = if number == 1 { "" } else { "s" };
    format!("{number} {what}{s}")
}

impl Range<usize> {
    fn problem(self, length: usize, what: &str) -> Option<String> {
        match self {
            Range {
                least: Some(least), ..
            } if length < least => Some(format!("must have at least {}", count(least, what))),
            Range {
                most: Some(most), ..
            } if length > most => Some(format!("must have at most {}", count(most, what))),
            _ => None,
        }
    }
}

/// One value and the schema it must follow.
struct Part<'s, 'c> {
    schema: &'s Schema,
    check: &'c mut Check<'s>,
}

impl Part<'_, '_> {
    fn wrong_type<E: Error>(self) -> Result<(), E> {
        let kind = match &self.schema.kind {
            Kind::Text { .. } => "text".into(),
            Kind::Number {
                is_whole: false, ..
            } => "a number".into(),
            Kind::Number { is_whole: true, .. } => "a whole number".into(),
            Kind::Boolean => "true or false".into(),
            Kind::OneOfTexts(texts) => one_of(texts.iter().map(|text| format!("{text:?}"))),
            Kind::OneOfNumbers(numbers) => one_of(numbers.iter().map(f64::to_string)),
            Kind::List { .. } => "a list".into(),
            Kind::Object(_) | Kind::Record(_) => "an object".to_string(),
        };
        let null = if self.schema.nullable { " or null" } else { "" };
        self.check.problem(format!("must be {kind}{null}"))
    }

    fn number<E: Error>(self, number: f64, value: impl Serialize) -> Result<(), E> {
        match &self.schema.kind {
            Kind::Number { range, is_whole } => {
                if *is_whole && number.fract() != 0.0 {
                    return self.wrong_type();
                }
                match *range {
                    Range {
                        least: Some(least), ..
                    } if number < least => {
                        return self.check.problem(format!("must be at least {least}"));
                    }
                    Range {
                        most: Some(most), ..
                    } if number > most => {
                        return self.check.problem(format!("must be at most {most}"));
                    }
                    _ => {}
                }
            }
            Kind::OneOfNumbers(numbers) if numbers.contains(&number) => {}
            _ => return self.wrong_type(),
        }
        self.check.write(value);
        Ok(())
    }
}

fn one_of(values: impl ExactSizeIterator<Item = String>) -> String {
    if values.len() > 20 {
        return "one of the values in the schema".into();
    }
    format!("one of {}", values.collect::<Vec<_>>().join(", "))
}

impl<'de> DeserializeSeed<'de> for Part<'_, '_> {
    type Value = ();

    fn deserialize<D: Deserializer<'de>>(self, reader: D) -> Result<(), D::Error> {
        reader.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for Part<'_, '_> {
    type Value = ();

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("JSON")
    }

    fn visit_unit<E: Error>(self) -> Result<(), E> {
        if !self.schema.nullable {
            return self.wrong_type();
        }
        self.check.out += "null";
        Ok(())
    }

    fn visit_bool<E: Error>(self, value: bool) -> Result<(), E> {
        if !matches!(self.schema.kind, Kind::Boolean) {
            return self.wrong_type();
        }
        self.check.write(value);
        Ok(())
    }

    fn visit_i64<E: Error>(self, value: i64) -> Result<(), E> {
        self.number(value as f64, value)
    }

    fn visit_u64<E: Error>(self, value: u64) -> Result<(), E> {
        self.number(value as f64, value)
    }

    fn visit_f64<E: Error>(self, value: f64) -> Result<(), E> {
        self.number(value, value)
    }

    fn visit_str<E: Error>(self, text: &str) -> Result<(), E> {
        match &self.schema.kind {
            Kind::Text {
                length,
                pattern,
                format,
            } => {
                if let Some(problem) = length.problem(text.chars().count(), "character") {
                    return self.check.problem(problem);
                }
                if let Some(format) = format.filter(|format| !format.accepts(text)) {
                    return self.check.problem(format.rule());
                }
                if pattern
                    .as_ref()
                    .is_some_and(|pattern| !pattern.is_match(text))
                {
                    let problem = "does not have the form that the schema asks for";
                    return self.check.problem(problem);
                }
            }
            Kind::OneOfTexts(texts) if texts.iter().any(|allowed| allowed == text) => {}
            _ => return self.wrong_type(),
        }
        self.check.write(text);
        Ok(())
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut list: A) -> Result<(), A::Error> {
        let Kind::List { length, items } = &self.schema.kind else {
            while list.next_element::<IgnoredAny>()?.is_some() {}
            return self.wrong_type();
        };
        let check = self.check;
        check.out.push('[');
        let mut index = 0;
        loop {
            let start = check.out.len();
            if index > 0 {
                check.out.push(',');
            }
            check.path.push(Step::Index(index));
            let part = Part {
                schema: items,
                check,
            };
            let found = list.next_element_seed(part)?;
            check.path.pop();
            if found.is_none() {
                check.out.truncate(start);
                break;
            }
            index += 1;
        }
        check.out.push(']');
        match length.problem(index, "item") {
            Some(problem) => check.problem(problem),
            None => Ok(()),
        }
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        let first = map.next_key::<String>()?;
        if first.as_deref() == Some(NUMBER) {
            let number = map.next_value::<String>()?.parse().ok();
            let number = number.filter(|number: &f64| number.is_finite());
            return self.visit_f64(number.ok_or_else(|| A::Error::custom("not a number"))?);
        }
        match &self.schema.kind {
            Kind::Object(fields) => object(fields, self.check, first, map),
            Kind::Record(values) => record(values, self.check, first, map),
            _ => {
                if first.is_some() {
                    map.next_value::<IgnoredAny>()?;
                }
                while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
                self.wrong_type()
            }
        }
    }
}

fn object<'de, 's, A: MapAccess<'de>>(
    fields: &'s [Field],
    check: &mut Check<'s>,
    mut next: Option<String>,
    mut map: A,
) -> Result<(), A::Error> {
    let mut seen = vec![false; fields.len()];
    let mut separator = "";
    check.out.push('{');
    while let Some(name) = next {
        let Some(index) = fields.iter().position(|field| field.name == name) else {
            map.next_value::<IgnoredAny>()?;
            check.path.push(Step::Key(name));
            check.problem("is not a known field")?;
            check.path.pop();
            next = map.next_key()?;
            continue;
        };
        let Field { name, schema, .. } = &fields[index];
        check.path.push(Step::Field(name));
        if std::mem::replace(&mut seen[index], true) {
            map.next_value::<IgnoredAny>()?;
            check.problem("appears twice")?;
        } else {
            check.out += separator;
            separator = ",";
            check.write(name);
            check.out.push(':');
            map.next_value_seed(Part { schema, check })?;
        }
        check.path.pop();
        next = map.next_key()?;
    }
    for (field, _) in fields.iter().zip(seen).filter(|(_, seen)| !seen) {
        if let Some(default) = &field.schema.default {
            check.out += separator;
            separator = ",";
            check.write(&field.name);
            check.out.push(':');
            check.out += default;
        } else if field.required {
            check.path.push(Step::Field(&field.name));
            check.problem("is missing")?;
            check.path.pop();
        }
    }
    check.out.push('}');
    if check.out.len() > MAX_COPY {
        check.problem("makes the data too large, with its defaults")?;
        return Err(check.stop());
    }
    Ok(())
}

fn record<'de, 's, A: MapAccess<'de>>(
    schema: &'s Schema,
    check: &mut Check<'s>,
    mut next: Option<String>,
    mut map: A,
) -> Result<(), A::Error> {
    let mut seen = HashSet::new();
    check.out.push('{');
    while let Some(key) = next {
        check.path.push(Step::Key(key.clone()));
        if seen.contains(&key) {
            map.next_value::<IgnoredAny>()?;
            check.problem("appears twice")?;
        } else {
            let separator = if seen.is_empty() { "" } else { "," };
            check.out += separator;
            check.write(&key);
            check.out.push(':');
            seen.insert(key);
            map.next_value_seed(Part { schema, check })?;
        }
        check.path.pop();
        next = map.next_key()?;
    }
    check.out.push('}');
    Ok(())
}
