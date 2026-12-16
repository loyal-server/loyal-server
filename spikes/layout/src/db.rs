//! Runs one JSON request, `{ sql, params }`, on a read-only connection per
//! thread. Short reads run inline. The product must move slow ones elsewhere.

use std::cell::RefCell;
use std::path::Path;
use std::sync::OnceLock;

use rusqlite::types::{Value as Sql, ValueRef};
use rusqlite::{Connection, OpenFlags, params_from_iter};
use serde_json::{Map, Value, json};

static FILE: OnceLock<String> = OnceLock::new();

thread_local! {
    static CONNECTION: RefCell<Connection> = RefCell::new(
        Connection::open_with_flags(FILE.get().expect("set at startup"), OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap()
    );
}

pub fn create(file: &Path) {
    let _ = std::fs::remove_file(file);
    let mut connection = Connection::open(file).unwrap();
    connection.execute_batch("PRAGMA journal_mode = WAL; CREATE TABLE orders (id INTEGER PRIMARY KEY, sku TEXT, quantity INTEGER);").unwrap();
    let transaction = connection.transaction().unwrap();
    for id in 1..=100_000 {
        let values = (id, format!("A{}", id % 1000), id % 100);
        transaction
            .execute("INSERT INTO orders VALUES (?, ?, ?)", values)
            .unwrap();
    }
    transaction.commit().unwrap();
}

pub fn set_file(file: &Path) {
    FILE.set(file.to_str().unwrap().into()).unwrap();
}

pub fn run(request: &str) -> Result<String, String> {
    CONNECTION
        .with_borrow(|connection| query(connection, request).map_err(|error| error.to_string()))
}

fn query(connection: &Connection, request: &str) -> Result<String, Box<dyn std::error::Error>> {
    let request: Value = serde_json::from_str(request)?;
    let params = request["params"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|value| match value {
            Value::Number(n) => n
                .as_i64()
                .map(Sql::Integer)
                .or(n.as_f64().map(Sql::Real))
                .unwrap_or(Sql::Null),
            Value::String(text) => Sql::Text(text.clone()),
            _ => Sql::Null,
        });
    let mut statement = connection.prepare_cached(request["sql"].as_str().ok_or("no sql")?)?;
    let names: Vec<String> = statement.column_names().map(String::from).collect();
    let mut rows = statement.query(params_from_iter(params))?;
    let mut output = Vec::new();
    while let Some(row) = rows.next()? {
        let mut object = Map::new();
        for (index, name) in names.iter().enumerate() {
            let value = match row.get_ref(index)? {
                ValueRef::Integer(n) => json!(n),
                ValueRef::Real(n) => json!(n),
                ValueRef::Text(text) => json!(String::from_utf8_lossy(text)),
                _ => Value::Null,
            };
            object.insert(name.clone(), value);
        }
        output.push(Value::Object(object));
    }
    Ok(serde_json::to_string(&output)?)
}
