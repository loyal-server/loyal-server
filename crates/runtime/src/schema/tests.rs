use serde_json::{Value, json};

use super::{Invalid, Schema};

fn schema(json: Value) -> Schema {
    Schema::parse("input", &json).unwrap()
}

fn order() -> Schema {
    schema(json!({
        "type": "object",
        "properties": {
            "sku": { "type": "string", "minLength": 2, "maxLength": 4, "pattern": "^[A-Z]" },
            "lines": { "type": "array", "maxItems": 2, "items": {
                "type": "object",
                "properties": { "n": { "type": "integer", "minimum": 1, "maximum": 9 } },
                "required": ["n"],
                "additionalProperties": false,
            } },
            "size": { "type": "string", "enum": ["s", "m"], "default": "m" },
            "note": { "anyOf": [{ "type": "string" }, { "type": "null" }] },
        },
        "required": ["sku"],
        "additionalProperties": false,
    }))
}

/// Each problem as `path message`.
fn problems(schema: &Schema, json: &str) -> Vec<String> {
    match schema.check(json.as_bytes()) {
        Err(Invalid::Problems(problems)) => {
            let text =
                |problem: super::check::Problem| format!("{} {}", problem.path, problem.message);
            problems.into_iter().map(text).collect()
        }
        other => panic!("{json}: {other:?}"),
    }
}

#[test]
fn writes_a_clean_copy() {
    let copy = order().check(br#" {"note": null, "sku":"AB\u00e9", "lines":[{"n":1},{"n":2.0}]} "#);
    let expected = r#"{"note":null,"sku":"ABé","lines":[{"n":1},{"n":2.0}],"size":"m"}"#;
    assert_eq!(copy.unwrap(), expected);
    let empty = order().check(br#"{"sku":"AB","lines":[]}"#).unwrap();
    assert_eq!(empty, r#"{"sku":"AB","lines":[],"size":"m"}"#);
}

#[test]
fn finds_every_problem() {
    let cases = [
        ("{}", vec!["sku is missing"]),
        ("[]", vec![" must be an object"]),
        ("null", vec![" must be an object"]),
        (
            r#"{"sku":"A","lines":[{"n":0},{"n":1.5},{}],"size":"x","note":1,"admin":true}"#,
            vec![
                "sku must have at least 2 characters",
                "lines[0].n must be at least 1",
                "lines[1].n must be a whole number",
                "lines[2].n is missing",
                "lines must have at most 2 items",
                "size must be one of \"s\", \"m\"",
                "note must be text or null",
                "admin is not a known field",
            ],
        ),
        (
            r#"{"sku":"abc","sku":"ABC"}"#,
            vec![
                "sku does not have the form that the schema asks for",
                "sku appears twice",
            ],
        ),
        // Four characters, but more bytes and more UTF-16 units.
        (
            r#"{"sku":"A😀😀😀","a b\n":1}"#,
            vec![r#"["a b\n"] is not a known field"#],
        ),
    ];
    for (json, expected) in cases {
        assert_eq!(problems(&order(), json), expected, "{json}");
    }
}

#[test]
fn stops_at_20_problems() {
    let list = schema(json!({ "type": "array", "items": { "type": "boolean" } }));
    let many = format!("[{}0]", "0,".repeat(100_000));
    assert_eq!(problems(&list, &many).len(), 20);
    assert_eq!(list.check(b"[0,"), Err(Invalid::NotJson));
}

#[test]
fn defaults_cannot_grow_without_end() {
    let long = "x".repeat(1000);
    let list = schema(json!({ "type": "array", "items": {
        "type": "object",
        "properties": { "a": { "type": "string", "default": long } },
        "additionalProperties": false,
    } }));
    let many = format!("[{}{{}}]", "{},".repeat(300_000));
    let found = problems(&list, &many);
    assert_eq!(found.len(), 1);
    assert!(
        found[0].ends_with("makes the data too large, with its defaults"),
        "{found:?}"
    );
    assert!(list.check(b"[{},{}]").is_ok());
}

#[test]
fn refuses_what_is_not_json() {
    let number = schema(json!({ "type": "number" }));
    for text in ["", "{", "1 2", "1e999", "NaN", "01", "\u{feff}1"] {
        assert_eq!(
            number.check(text.as_bytes()),
            Err(Invalid::NotJson),
            "{text}"
        );
    }
    let text = schema(json!({ "type": "string" }));
    assert_eq!(text.check(br#""\ud800""#), Err(Invalid::NotJson));
    assert_eq!(text.check(b"\"\xff\""), Err(Invalid::NotJson));
    let deep = "[".repeat(100_000);
    assert_eq!(text.check(deep.as_bytes()), Err(Invalid::NotJson));
}

#[test]
fn numbers_survive() {
    let number = schema(json!({ "type": "number" }));
    for text in [
        "0.1",
        "123456789.12345679",
        "5e-324",
        "1.7976931348623157e308",
        "-3",
    ] {
        let copy = number.check(text.as_bytes()).unwrap();
        assert_eq!(
            copy.parse::<f64>().unwrap().to_bits(),
            text.parse::<f64>().unwrap().to_bits()
        );
    }
    let whole = json!({ "type": "integer", "minimum": -5, "maximum": 9007199254740991_u64 });
    let whole = schema(whole);
    assert_eq!(problems(&whole, "9007199254740993").len(), 1);
    assert_eq!(
        whole.check(b"9007199254740991").unwrap(),
        "9007199254740991"
    );
    for text in ["inf", "x", "1e999"] {
        let json = format!("{{\"$serde_json::private::Number\":\"{text}\"}}");
        assert_eq!(number.check(json.as_bytes()), Err(Invalid::NotJson));
    }
    assert_eq!(
        problems(&schema(json!({ "type": "boolean" })), "0.5").len(),
        1
    );
    let choice = schema(json!({ "type": "number", "enum": [1, 2.5] }));
    assert_eq!(choice.check(b"1.0").unwrap(), "1.0");
    assert_eq!(problems(&choice, "2"), [" must be one of 1, 2.5"]);
}

#[test]
fn records_check_every_value() {
    let boolean = json!({ "type": "boolean" });
    let record = schema(json!({ "type": "object", "additionalProperties": boolean }));
    assert_eq!(
        record.check(br#"{"a":true,"":false}"#).unwrap(),
        r#"{"a":true,"":false}"#
    );
    assert_eq!(
        problems(&record, r#"{"a":1,"b":true,"b":false}"#),
        ["a must be true or false", "b appears twice"]
    );
}

#[test]
fn refuses_rules_it_does_not_know() {
    let deep = (0..40).fold(
        json!({ "type": "boolean" }),
        |items, _| json!({ "type": "array", "items": items }),
    );
    let text = json!({ "type": "string" });
    for (json, problem) in [
        (json!(null), "must be made with \"schema\""),
        (json!({}), "must be made with \"schema\""),
        (json!({ "_def": 1 }), "must be made with \"schema\""),
        (
            json!({ "type": "boolean", "minimum": 1 }),
            "\"minimum\" is not supported here",
        ),
        (
            json!({ "type": "string", "minLength": "1" }),
            "\"minLength\" must be a whole number",
        ),
        (
            json!({ "type": "string", "minLength": 2, "maxLength": 1 }),
            "is more than",
        ),
        (
            json!({ "type": "string", "format": "ipv4" }),
            "\"format\" must be a supported",
        ),
        (
            json!({ "type": "string", "format": "uri" }),
            "a pattern of its own",
        ),
        (
            json!({ "type": "string", "pattern": "(?=a)" }),
            "the pattern (?=a) uses",
        ),
        (
            json!({ "type": "string", "default": 1 }),
            "the default is not valid: the whole value must be text",
        ),
        (
            json!({ "type": "integer" }),
            "needs a minimum and a maximum",
        ),
        (
            json!({ "type": "integer", "minimum": 0, "maximum": 1e300 }),
            "\"maximum\" must be",
        ),
        (
            json!({ "type": "string", "enum": ["a", 1] }),
            "only texts or only numbers",
        ),
        (
            json!({ "type": "string", "enum": [] }),
            "only texts or only numbers",
        ),
        (
            json!({ "type": "object", "properties": {} }),
            "must list all its fields",
        ),
        (
            json!({ "anyOf": [text, text] }),
            "\"anyOf\" is only supported for null",
        ),
        (
            json!({ "type": "object", "additionalProperties": false, "required": ["a"] }),
            "\"required\" must be",
        ),
        (
            json!({ "type": "object", "additionalProperties": false, "properties": {
                "a": { "type": "array", "items": { "type": "date" } },
            } }),
            "input.a[]: must be made with",
        ),
        (deep, "too large"),
    ] {
        let error = Schema::parse("input", &json).unwrap_err();
        assert!(error.contains(problem), "{json}: {error}");
    }
}
