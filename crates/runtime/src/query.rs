//! Input in the address, for methods whose requests have no body.

use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};
use serde_json::{Map, Value};

use crate::schema::{Plain, Schema};

const ENCODED: &AsciiSet = &NON_ALPHANUMERIC.remove(b'-').remove(b'_').remove(b'.');

/// Methods that take their input from the address.
pub fn is_used_by(method: &str) -> bool {
    matches!(method, "GET" | "DELETE")
}

fn decode(text: &str) -> Option<String> {
    let text = text.replace('+', " ");
    let text = percent_decode_str(&text).decode_utf8().ok()?;
    Some(text.into_owned())
}

/// Turns `a=1&b=x&b=y` into JSON such as `{"a":1,"b":["x","y"]}`, as the schema
/// asks for. Whatever does not fit becomes text, for the schema to refuse.
/// `None` if it is not valid text.
pub fn read(query: &str, schema: &Schema) -> Option<String> {
    let mut fields = Vec::new();
    let mut lists = Map::new();
    for pair in query.split('&').filter(|pair| !pair.is_empty()) {
        let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
        let (name, value) = (decode(name)?, decode(value)?);
        let field = schema.field(&name);
        let (is_list, plain) = field
            .and_then(Schema::plain)
            .unwrap_or((false, Plain::Text));
        let value = plain.json(value);
        if !is_list {
            // The same name twice is something the schema refuses.
            fields.push(format!("{}:{value}", Value::from(name)));
        } else if let Value::Array(list) = lists.entry(name).or_insert_with(|| Value::Array(vec![]))
        {
            list.push(value);
        }
    }
    let lists = lists.iter();
    fields.extend(lists.map(|(name, list)| format!("{}:{list}", Value::from(name.as_str()))));
    Some(format!("{{{}}}", fields.join(",")))
}

/// The opposite of `read`. `None` if the input is not an object.
pub fn write(input: &Value) -> Option<String> {
    let mut query = Vec::new();
    for (name, value) in input.as_object()? {
        let values = match value {
            Value::Array(values) => values.as_slice(),
            value => std::slice::from_ref(value),
        };
        for value in values {
            let text = value
                .as_str()
                .map_or_else(|| value.to_string(), String::from);
            let encode = |text| utf8_percent_encode(text, ENCODED).to_string();
            query.push(format!("{}={}", encode(name), encode(&text)));
        }
    }
    Some(query.join("&"))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn schema() -> Schema {
        let whole = json!({ "type": "integer", "minimum": 0, "maximum": 99 });
        Schema::parse(
            "input",
            &json!({ "type": "object", "additionalProperties": false, "properties": {
                "text": { "type": "string" },
                "n": whole,
                "yes": { "type": "boolean" },
                "size": { "type": "number", "enum": [1, 2] },
                "list": { "type": "array", "items": whole },
                "texts": { "type": "array", "items": { "type": "string" } },
            } }),
        )
        .unwrap()
    }

    fn checked(query: &str) -> Result<String, String> {
        let json = read(query, &schema()).ok_or("not text")?;
        schema()
            .check(json.as_bytes())
            .map_err(|invalid| invalid.to_string())
    }

    #[test]
    fn the_schema_decides_what_a_value_is() {
        for (query, expected) in [
            ("", "{}"),
            ("&&", "{}"),
            ("text=5&n=5", r#"{"text":"5","n":5}"#),
            ("text=a+b%20c%2B%26", r#"{"text":"a b c+&"}"#),
            ("text=%C3%A9\"", r#"{"text":"é\""}"#),
            ("text", r#"{"text":""}"#),
            ("text=a=b", r#"{"text":"a=b"}"#),
            ("yes=true&size=2", r#"{"yes":true,"size":2}"#),
            ("list=1&text=x&list=2", r#"{"text":"x","list":[1,2]}"#),
            ("texts=1", r#"{"texts":["1"]}"#),
        ] {
            assert_eq!(checked(query).as_deref(), Ok(expected), "{query}");
        }
        for (query, expected) in [
            ("n=", "n must be a whole number"),
            ("n=x", "n must be a whole number"),
            ("n=+5", "n must be a whole number"),
            ("n=0x5", "n must be a whole number"),
            ("n=5&n=6", "n appears twice"),
            ("n=100", "n must be at most 99"),
            ("yes=1", "yes must be true or false"),
            ("list=1&list=x", "list[1] must be a whole number"),
            ("other=1", "other is not a known field"),
            ("n=1,%22text%22:2", "n must be a whole number"),
            ("text=%ff", "not text"),
        ] {
            assert_eq!(checked(query), Err(expected.into()), "{query}");
        }
    }

    #[test]
    fn writes_what_it_can_read() {
        let input =
            json!({ "text": "a&b=c+d é%", "n": 5, "yes": false, "list": [1, 2], "texts": [] });
        let query = write(&input).unwrap();
        assert!(query.is_ascii());
        let expected = r#"{"text":"a&b=c+d é%","n":5,"yes":false,"list":[1,2]}"#;
        assert_eq!(checked(&query).as_deref(), Ok(expected));
        assert_eq!(write(&json!([1])), None);
    }
}
