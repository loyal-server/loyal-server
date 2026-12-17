//! Rows as JSON.

use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use rusqlite::Statement;
use rusqlite::types::ValueRef;

use super::{Problem, UNSAFE, Want};

/// For all queries of one request together. JavaScript gets this text as a whole.
pub const MAX_RESULTS: usize = 8 * 1024 * 1024;

fn json(text: &str) -> String {
    serde_json::Value::from(text).to_string()
}

/// Adds `{"rows":[{"id":1},...],"bytes":["photo"]`, where `bytes` are the columns
/// in which some value has the form `{"base64":"..."}`. JSON has no such type.
pub fn write(statement: &mut Statement, want: Want, results: &mut String) -> Result<(), Problem> {
    let names: Vec<String> = match want {
        Want::Count => Vec::new(),
        _ => (statement.column_names())
            .map(|name| name.to_string())
            .collect(),
    };
    let twice = (names.iter().enumerate()).find(|(at, name)| names[..*at].contains(name));
    if let Some((_, name)) = twice {
        return Err(Problem::new(format!(
            "two columns of the result are called \"{name}\". Give one another name with AS"
        )));
    }
    let keys: Vec<String> = names.iter().map(|name| json(name) + ":").collect();
    let mut has_bytes = vec![false; keys.len()];
    *results += "{\"rows\":[";
    let mut count = 0;
    let mut rows = statement.raw_query();
    // To the end, so that a write is complete.
    while let Some(row) = rows.next()? {
        if keys.is_empty() || (want == Want::First && count > 0) {
            continue;
        }
        *results += if count == 0 { "{" } else { ",{" };
        count += 1;
        for (index, key) in keys.iter().enumerate() {
            if index > 0 {
                results.push(',');
            }
            *results += key;
            let wrong = |what: &str| {
                let name = &names[index];
                Err(Problem::new(format!("the column \"{name}\" holds {what}")))
            };
            match row.get_ref(index)? {
                ValueRef::Null => *results += "null",
                ValueRef::Integer(number) if number.unsigned_abs() < UNSAFE => {
                    *results += &number.to_string();
                }
                ValueRef::Integer(_) => {
                    return wrong(
                        "a whole number that JavaScript cannot hold exactly. Read it as text, with CAST(... AS TEXT)",
                    );
                }
                ValueRef::Real(number) if number.is_finite() => {
                    *results += &serde_json::Value::from(number).to_string();
                }
                ValueRef::Real(_) => {
                    return wrong("a number without an end, which JSON does not have");
                }
                ValueRef::Text(text) => match std::str::from_utf8(text) {
                    Ok(text) => *results += &json(text),
                    Err(_) => return wrong("text that is not valid Unicode"),
                },
                ValueRef::Blob(bytes) => {
                    has_bytes[index] = true;
                    *results += "{\"base64\":\"";
                    BASE64_STANDARD.encode_string(bytes, results);
                    *results += "\"}";
                }
            }
            if results.len() > MAX_RESULTS {
                return Err(Problem::new(
                    "the result is larger than 8 MB. Read less at once, such as with LIMIT",
                ));
            }
        }
        results.push('}');
    }
    let bytes = (names.iter().zip(has_bytes)).filter(|(_, has_bytes)| *has_bytes);
    let bytes: Vec<String> = bytes.map(|(name, _)| json(name)).collect();
    *results += &format!("],\"bytes\":[{}]", bytes.join(","));
    Ok(())
}
