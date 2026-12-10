//! The Rust types of each statement the docs site's inference cards show ([`reylo_build::shown`]):
//! reads a line of JSON per statement, `{"key", "dialect", "analysis"}`, and writes a line of JSON
//! for each, `{"key", "params", "returns"}`, or `{"key", "error"}` with the message the attribute
//! fails with.

use serde_json::{json, Value};
use std::io::{BufRead, Write};

fn main() {
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    for line in std::io::stdin().lock().lines() {
        let line = line.expect("a line of standard input");
        if line.trim().is_empty() {
            continue;
        }
        let input: Value = serde_json::from_str(&line).expect("a line of JSON");
        let key = input["key"].clone();
        let dialect = serde_json::from_value(input["dialect"].clone()).expect("a dialect the engine reads");
        let answer = match reylo_build::shown::shown(dialect, &input["analysis"]) {
            Ok(shown) => json!({ "key": key, "params": shown.params, "returns": shown.returns }),
            Err(error) => json!({ "key": key, "error": error }),
        };
        writeln!(out, "{answer}").expect("standard output");
    }
}
