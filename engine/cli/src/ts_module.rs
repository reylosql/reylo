//! The TypeScript query module emitter: the single implementation shared by `reylo generate:typescript`
//! and every JavaScript bundler (`reylo/vite`, `reylo/esbuild`, `reylo/webpack`,
//! `reylo/turbopack`, `reylo/next`, `reylo/jest`, `reylo/register`) through `reylo engine <db>`'s
//! `emit` op.
//!
//! Emits the module source (`module_code`), its statement (`module_statement`), its imports
//! (`module_imports`), and its placeholder marks (`marks_of`), held character for character
//! against `tests/module-code.json`. A statement is data, with each column's reader and each
//! parameter's writer named outright (`ts_pieces.rs`), so that a bundle holds the ones its
//! statements use and no other.

use crate::ts_pieces::module_statement;
use crate::typescript::{
    admits_array, analysis_with_nested_arrays, column_kind, is_decimal_schema, is_false_schema, is_true, items, js_entries, js_string, json_decimal, kind, kinds_of,
    leaf_codec, nests_any_deep, schema_nests, schema_of,
};
use reylo_engine_core::api::utf16_offset;
use reylo_engine_core::dialect::Dialect;
use serde_json::{json, Map, Value};

/// What a statement's module is written from (src/loader.ts, `ModuleInput`).
pub(crate) struct ModuleInput<'a> {
    pub(crate) analysis: &'a Value,
    pub(crate) raw: &'a str,
    pub(crate) params: &'a [String],
    pub(crate) marks: Option<Vec<[usize; 2]>>,
    pub(crate) source: &'a str,
    pub(crate) dialect: Dialect,
    pub(crate) codecs: &'a Value,
    pub(crate) sqlcommenter: bool,
    pub(crate) allow_nested_arrays: bool,
}

/// Builds a `serde_json::Map` ordered as JavaScript orders object keys: canonical array indices
/// (`0`..`2^32 - 2`) ascending first, then all other keys in insertion order.
fn js_ordered_map(entries: Vec<(String, Value)>) -> Map<String, Value> {
    let mut raw = Map::new();
    for (k, v) in entries {
        raw.insert(k, v);
    }
    let ordered = js_entries(&raw);
    let mut out = Map::with_capacity(raw.len());
    for (k, v) in ordered {
        out.insert(k.clone(), v.clone());
    }
    out
}

/// A statement without its trailing ASCII whitespace, keeping one character after a trailing `/*`
/// (src/loader.ts, `trimmedStatement`).
pub(crate) fn trimmed_statement(sql: &str) -> String {
    let trimmed = sql.trim_end_matches(|c: char| matches!(c, ' ' | '\t' | '\n' | '\r' | '\u{000c}' | '\u{000b}'));
    if trimmed.ends_with("/*") && trimmed.len() < sql.len() {
        let next = sql[trimmed.len()..].chars().next().map_or(0, char::len_utf8);
        sql[..trimmed.len() + next].to_string()
    } else {
        trimmed.to_string()
    }
}

/// The compiled statement without trailing blank lines.
pub(crate) fn compiled_text(analysis: &Value) -> String {
    trimmed_statement(analysis["rewritten"]["sql"].as_str().unwrap_or_default())
}

// ---------------------------------------------------------------------------------------------
// Codec plans and libraries (src/codecs.ts, `planOf` and `planLibraries`).

/// Where the codecs of a value of type `t` stand (src/codecs.ts, `planOf`).
fn plan_of(t: &Value, dialect: Dialect, codecs: &Value, param: bool) -> Option<Value> {
    if codecs.as_object().is_none_or(Map::is_empty) {
        return None;
    }
    let leaf = leaf_codec(t, dialect, codecs);
    if leaf.as_deref() == Some("geometry") {
        let srid = if kind(t) == "geometry" {
            t.get("srid")
                .and_then(Value::as_i64)
                .unwrap_or_else(|| if t["model"].as_str() == Some("geodetic") && dialect == Dialect::Postgres { 4326 } else { 0 })
        } else {
            0
        };
        return Some(json!({ "geometry": dialect.name(), "srid": srid }));
    }
    if let Some(l) = leaf {
        return Some(Value::String(l));
    }
    match kind(t) {
        "array" => {
            if !column_kind(t, dialect).ends_with("[]") && !(param && kind(&t["element"]["type"]) == "struct") {
                return None;
            }
            let element = plan_of(&t["element"]["type"], dialect, codecs, param)?;
            Some(json!({ "array": element }))
        }
        "tuple" => {
            if dialect != Dialect::Clickhouse {
                return None;
            }
            let elements: Vec<Value> = items(&t["elements"]).iter().map(|e| plan_of(&e["type"], dialect, codecs, param).unwrap_or(Value::Null)).collect();
            elements.iter().any(|e| !e.is_null()).then(|| json!({ "elements": elements }))
        }
        "struct" => {
            if dialect != Dialect::Postgres && dialect != Dialect::Clickhouse && !param {
                return None;
            }
            // A pattern field names no key, so the run time has none to read it by.
            let entries: Vec<(String, Value)> = items(&t["fields"])
                .iter()
                .filter(|f| f.get("name").is_some())
                .filter_map(|f| Some((f["name"].as_str().unwrap_or_default().to_string(), plan_of(&f["type"], dialect, codecs, param)?)))
                .collect();
            if entries.is_empty() {
                None
            } else {
                Some(json!({ "fields": Value::Object(js_ordered_map(entries)) }))
            }
        }
        k @ ("range" | "multirange") => {
            if dialect != Dialect::Postgres {
                return None;
            }
            let bound = plan_of(&t["subtype"], dialect, codecs, param)?;
            let fields = json!({ "fields": { "lower": bound.clone(), "upper": bound } });
            Some(if k == "range" { fields } else { json!({ "array": fields }) })
        }
        "tagged_union" => {
            let entries: Vec<(String, Value)> = items(&t["alternatives"])
                .iter()
                .filter_map(|a| Some((a["tag"].as_str().unwrap_or_default().to_string(), plan_of(&a["type"], dialect, codecs, param)?)))
                .collect();
            if entries.is_empty() {
                None
            } else {
                Some(json!({ "tags": Value::Object(js_ordered_map(entries)) }))
            }
        }
        _ => None,
    }
}

/// The libraries a value's plan builds values with (src/codecs.ts, `planLibraries`), preserving
/// JavaScript `Set` insertion order.
fn plan_libraries(plan: &Value, into: &mut Vec<String>) {
    let push = |into: &mut Vec<String>, lib: &str| {
        if !into.iter().any(|existing| existing == lib) {
            into.push(lib.to_string());
        }
    };
    if let Some(s) = plan.as_str() {
        if let Some(rest) = s.strip_prefix("decimal:") {
            if rest != "number" {
                push(into, rest);
            }
        }
        if s == "inet:ip-address" {
            push(into, "ip-address");
        }
        return;
    }
    let Some(m) = plan.as_object() else { return };
    if let Some(inner) = m.get("array") {
        plan_libraries(inner, into);
    } else if m.contains_key("geometry") {
        // GeoJSON is plain objects, typed by @types/geojson alone.
    } else if let Some(elements) = m.get("elements").and_then(Value::as_array) {
        for p in elements {
            if !p.is_null() {
                plan_libraries(p, into);
            }
        }
    } else if let Some(fields) = m.get("fields").or_else(|| m.get("tags")).and_then(Value::as_object) {
        for (_, p) in js_entries(fields) {
            plan_libraries(p, into);
        }
    }
}

// ---------------------------------------------------------------------------------------------
// JSON numbers plan (src/render.ts, `jsonNumbers`).

fn admits_number(schema: &Value) -> bool {
    if is_false_schema(schema) {
        return false;
    }
    match schema {
        Value::Bool(b) => *b,
        Value::Object(m) => {
            if let Some(any_of) = m.get("anyOf").and_then(Value::as_array) {
                return any_of.iter().any(admits_number);
            }
            if let Some(values) = m.get("enum").and_then(Value::as_array) {
                return values.iter().any(Value::is_number);
            }
            if let Some(c) = m.get("const") {
                return c.is_number();
            }
            let kinds = kinds_of(m);
            kinds.is_empty() || kinds.iter().any(|k| k == "number" || k == "integer")
        }
        _ => true,
    }
}

fn integer_only(schema: &Value) -> bool {
    let Some(m) = schema.as_object() else { return false };
    let kinds = kinds_of(m);
    kinds.iter().any(|k| k == "integer") && kinds.iter().all(|k| k == "integer" || k == "null")
}

fn float_only(schema: &Value) -> bool {
    let Some(m) = schema.as_object() else { return false };
    if let Some(any_of) = m.get("anyOf").and_then(Value::as_array) {
        return any_of.iter().all(|s| float_only(s) || !admits_number(s));
    }
    let kinds = kinds_of(m);
    kinds.iter().any(|k| k == "number") && kinds.iter().all(|k| k == "number" || k == "null")
}

fn is_unsafe_int(n: Option<&Value>) -> bool {
    n.and_then(Value::as_f64).is_some_and(|f| f.abs() > 9007199254740991.0)
}

/// Where JSON a schema describes holds what the run time reads (src/render.ts, `schemaNumbers`):
/// an integer that may pass 2^53 - 1, a decimal, read as `decimal` says (`json_decimal`) where it
/// stands inside an array or an object (not at the `root`, a lone number), and on Postgres an array
/// whose items hold no array.
fn schema_numbers(schema: &Value, dialect: Dialect, decimal: Option<&str>, root: bool) -> Option<Value> {
    let m = schema.as_object()?;
    if let Some(any_of) = m.get("anyOf").and_then(Value::as_array) {
        return union_plan(any_of, dialect, decimal, root).0;
    }
    if let Some(decimal) = decimal.filter(|_| !root && is_decimal_schema(schema)) {
        return Some(Value::String(decimal.into()));
    }
    let kinds = kinds_of(m);
    if kinds.iter().any(|k| k == "integer") && kinds.iter().all(|k| k == "integer" || k == "null") {
        if let Some(fmt) = m.get("format").and_then(Value::as_str) {
            if fmt == "int64" || fmt == "uint64" {
                return Some(Value::String(if fmt == "uint64" { "unsigned" } else { "integer" }.into()));
            }
        }
        let min = m.get("minimum");
        let max = m.get("maximum");
        let bounded = min.is_some_and(Value::is_number) && max.is_some_and(Value::is_number);
        if bounded && (is_unsafe_int(min) || is_unsafe_int(max)) {
            let unsigned = min.and_then(Value::as_f64).is_some_and(|v| v >= 0.0);
            return Some(Value::String(if unsigned { "unsigned" } else { "integer" }.into()));
        }
        return None;
    }
    if kinds.iter().any(|k| k == "array") {
        let elements: Vec<Value> = m
            .get("prefixItems")
            .and_then(Value::as_array)
            .map(|p| p.iter().map(|s| schema_numbers(s, dialect, decimal, false).unwrap_or(Value::Null)).collect())
            .unwrap_or_default();
        let items_num = m.get("items").filter(|v| v.is_object()).and_then(|s| schema_numbers(s, dialect, decimal, false));
        let nests = schema_nests(m);
        let flat = dialect == Dialect::Postgres && !nests && !m.contains_key("prefixItems") && m.get("items").is_some_and(|it| !admits_array(it));
        let has_elements = elements.iter().any(|at| !at.is_null());
        if items_num.is_none() && !has_elements && !flat {
            return None;
        }
        let mut obj = Map::new();
        obj.insert("items".into(), items_num.unwrap_or(Value::Bool(false)));
        if has_elements {
            obj.insert("elements".into(), Value::Array(elements));
        }
        if nests {
            obj.insert("deep".into(), Value::Bool(true));
        }
        if flat {
            obj.insert("flat".into(), Value::Bool(true));
        }
        return Some(Value::Object(obj));
    }
    if kinds.iter().any(|k| k == "object") {
        let mut keys: Vec<Value> = Vec::new();
        if let Some(props) = m.get("properties").and_then(Value::as_object) {
            for (k, s) in js_entries(props) {
                if let Some(at) = schema_numbers(s, dialect, decimal, false) {
                    keys.push(json!([k, at]));
                }
            }
        }
        let others = m.get("additionalProperties").filter(|v| v.is_object()).and_then(|s| schema_numbers(s, dialect, decimal, false));
        if keys.is_empty() && others.is_none() {
            return None;
        }
        let mut obj = Map::new();
        obj.insert("keys".into(), Value::Array(keys));
        if let Some(o) = others {
            obj.insert("others".into(), o);
        }
        return Some(Value::Object(obj));
    }
    None
}

/// What a union's alternatives are read by (src/render.ts, `unionPlan`), and whether its decimals
/// are read as their digits beneath it: where the plans that read them don't agree, the union is
/// read as it would be with no decimal read, each decimal beneath it the number JSON gives.
pub(crate) fn union_plan(alternatives: &[Value], dialect: Dialect, decimal: Option<&str>, root: bool) -> (Option<Value>, bool) {
    if let Some(at) = agreed(alternatives, dialect, decimal, root) {
        return (at, true);
    }
    (agreed(alternatives, dialect, None, root).flatten(), false)
}

/// The plan a union's alternatives agree on (src/render.ts, `agreed`), `None` where they don't: an
/// integer or null reads as the integer, and so does a 64-bit integer beside a narrower one, and on
/// SQLite beside a float; a plan that reads a decimal only where no alternative without a plan may
/// hold a number anywhere. `Some(None)` where it holds nothing to read.
fn agreed(alternatives: &[Value], dialect: Dialect, decimal: Option<&str>, root: bool) -> Option<Option<Value>> {
    let plans: Vec<Option<Value>> = alternatives.iter().map(|s| schema_numbers(s, dialect, decimal, root)).collect();
    let mut read: Vec<Option<&Value>> = Vec::new();
    for (s, plan) in alternatives.iter().zip(&plans) {
        if let Some(at) = plan {
            read.push(Some(at));
        } else if !admits_number(s) || integer_only(s) || (dialect == Dialect::Sqlite && float_only(s)) {
            // Compatible alternative without its own reading.
        } else {
            read.push(None);
        }
    }
    let Some(first) = read.first() else { return Some(None) };
    let Some(first) = *first else { return if decimal.is_none() { Some(None) } else { None } };
    let mut shared = first.clone();
    if !read.iter().skip(1).all(|at| at.is_some_and(|v| same_reader(&mut shared, v))) {
        return if decimal.is_none() { Some(None) } else { None };
    }
    for (schema, plan) in alternatives.iter().zip(&plans) {
        if plan.is_some() {
            continue;
        }
        if plan_holds_decimal(first) && holds_number(schema) {
            return None;
        }
        if !shared_guards(&mut shared, schema, dialect) {
            return Some(None);
        }
    }
    Some(Some(shared))
}

/// Collect the shapes allowed to nest from every alternative. They don't change
/// where a number is read (src/render.ts, `sameReader`).
fn same_reader(first: &mut Value, next: &Value) -> bool {
    match (first, next) {
        (Value::Array(a), Value::Array(b)) => a.len() == b.len() && a.iter_mut().zip(b).all(|(left, right)| same_reader(left, right)),
        (Value::Object(a), Value::Object(b)) => {
            if a.keys().any(|k| k != "nested" && !b.contains_key(k)) {
                return false;
            }
            for (key, value) in b {
                if key == "nested" {
                    a.entry(key.clone()).or_insert_with(|| json!([])).as_array_mut().unwrap().extend_from_slice(items(value));
                } else if !a.get_mut(key).is_some_and(|left| same_reader(left, value)) {
                    return false;
                }
            }
            true
        }
        (left, right) => left == right,
    }
}

/// An alternative with no reader can put a float where another puts a 64-bit integer,
/// or a nested tuple where another puts a flat array (src/render.ts, `sharedGuards`).
fn shared_guards(at: &mut Value, schema: &Value, dialect: Dialect) -> bool {
    if is_false_schema(schema) || ((schema.get("enum").is_some() || schema.get("const").is_some()) && !holds_number(schema)) {
        return true;
    }
    if let Some(branches) = schema["anyOf"].as_array() {
        return branches.iter().all(|branch| shared_guards(at, branch, dialect));
    }
    if at.is_string() {
        return !admits_number(schema) || integer_only(schema) || (dialect == Dialect::Sqlite && float_only(schema));
    }
    let array = at.get("items").is_some();
    let kinds = schema.as_object().map(kinds_of).unwrap_or_default();
    if !kinds.is_empty() && !kinds.iter().any(|k| k == if array { "array" } else { "object" }) {
        return true;
    }
    if array {
        let prefix = items(&schema["prefixItems"]);
        let rest = schema.get("items").unwrap_or(&Value::Bool(true));
        if at["flat"] == true && (admits_array(rest) || prefix.iter().any(admits_array)) {
            let nested = at.as_object_mut().unwrap().entry("nested").or_insert_with(|| json!([]));
            nested.as_array_mut().unwrap().push(schema.clone());
        }
        let mut elements = items(&at["elements"]).to_vec();
        let original = elements.len();
        let tail = if at["items"] == false { Value::Null } else { at["items"].clone() };
        elements.resize(elements.len().max(prefix.len()), tail);
        for (i, inner) in elements.iter_mut().enumerate() {
            if !inner.is_null() && !shared_guards(inner, prefix.get(i).unwrap_or(rest), dialect) {
                *inner = Value::Null;
            }
        }
        if at["items"] != false && !shared_guards(&mut at["items"], rest, dialect) {
            at["items"] = Value::Bool(false);
        }
        // An enclosing union compares the plans. Add only exceptions to the default,
        // not a copy of the default for every position or key the other branch names.
        let default = if at["items"] == false { &Value::Null } else { &at["items"] };
        while elements.len() > original && elements.last() == Some(default) {
            elements.pop();
        }
        let keep = at["flat"] == true || at["items"] != false || elements.iter().any(|v| !v.is_null());
        if !elements.is_empty() {
            at["elements"] = Value::Array(elements);
        }
        return keep;
    }
    let fields = &schema["properties"];
    let rest = schema.get("additionalProperties").unwrap_or(&Value::Bool(true));
    let mut keys = items(&at["keys"]).to_vec();
    if let Some(extra) = at.get_mut("others") {
        if let Some(fields) = fields.as_object() {
            for (key, _) in js_entries(fields) {
                if !keys.iter().any(|pair| pair[0] == key.as_str()) {
                    keys.push(json!([key, extra]));
                }
            }
        }
        if !shared_guards(extra, rest, dialect) {
            at.as_object_mut().unwrap().remove("others");
        }
    }
    let extra = at.get("others");
    keys.retain_mut(|pair| {
        let other = fields.get(pair[0].as_str().unwrap()).unwrap_or(rest);
        if !pair[1].is_null() && shared_guards(&mut pair[1], other, dialect) {
            return Some(&pair[1]) != extra;
        }
        pair[1] = Value::Null;
        extra.is_some()
    });
    let keep = extra.is_some() || !keys.is_empty();
    at["keys"] = Value::Array(keys);
    keep
}

/// Whether a plan reads a decimal anywhere (src/values.ts, `holdsDecimal`).
pub(crate) fn plan_holds_decimal(at: &Value) -> bool {
    match at {
        Value::String(s) => is_decimal_leaf(s),
        Value::Object(m) => {
            [m.get("items"), m.get("others")].into_iter().flatten().any(plan_holds_decimal)
                || items(m.get("elements").unwrap_or(&Value::Null)).iter().any(plan_holds_decimal)
                || items(m.get("keys").unwrap_or(&Value::Null)).iter().any(|pair| plan_holds_decimal(&pair[1]))
        }
        _ => false,
    }
}

/// Whether a schema admits a number anywhere in a value: at its top, or in an array's items or an object's values (src/render.ts, `holdsNumber`).
fn holds_number(schema: &Value) -> bool {
    fn literal(v: &Value) -> bool {
        match v {
            Value::Number(_) => true,
            Value::Array(a) => a.iter().any(literal),
            Value::Object(o) => o.values().any(literal),
            _ => false,
        }
    }
    if is_false_schema(schema) {
        return false;
    }
    let Some(m) = schema.as_object() else { return schema != &Value::Bool(false) };
    if let Some(any_of) = m.get("anyOf").and_then(Value::as_array) {
        return any_of.iter().any(holds_number);
    }
    if let Some(values) = m.get("enum").and_then(Value::as_array) {
        return values.iter().any(literal);
    }
    if let Some(c) = m.get("const") {
        return literal(c);
    }
    let kinds = kinds_of(m);
    if kinds.is_empty() || kinds.iter().any(|k| k == "number" || k == "integer") {
        return true;
    }
    let in_array = kinds.iter().any(|k| k == "array")
        && (m.get("items").is_none_or(holds_number) || m.get("prefixItems").and_then(Value::as_array).is_some_and(|p| p.iter().any(holds_number)));
    let in_object = kinds.iter().any(|k| k == "object")
        && (m.get("additionalProperties").is_none_or(holds_number) || m.get("properties").and_then(Value::as_object).is_some_and(|p| p.values().any(holds_number)));
    in_array || in_object
}

/// Whether a plan's leaf reads a decimal (src/values.ts, `isDecimal`).
fn is_decimal_leaf(at: &str) -> bool {
    at == "decimal" || at.starts_with("decimal:")
}

fn json_numbers(t: &Value, dialect: Dialect, decimal: Option<&str>) -> Option<Value> {
    match kind(t) {
        "array" => {
            if dialect != Dialect::Postgres || !column_kind(t, Dialect::Postgres).ends_with("[]") {
                return None;
            }
            let items = json_numbers(&t["element"]["type"], dialect, decimal)?;
            let mut obj = Map::new();
            obj.insert("items".into(), items);
            if nests_any_deep(t) {
                obj.insert("deep".into(), Value::Bool(true));
            }
            Some(Value::Object(obj))
        }
        "json" => {
            if dialect == Dialect::Clickhouse || t.get("schema").is_none() {
                None
            } else {
                schema_numbers(&schema_of(t), dialect, decimal, true)
            }
        }
        _ => None,
    }
}

/// The codecs a JSON column's plan gives the decimals inside its document (`decimal:<library>`).
pub(crate) fn json_plan_codecs<'v>(at: &'v Value, into: &mut Vec<&'v str>) {
    match at {
        Value::String(s) if s.starts_with("decimal:") => into.push(s),
        Value::Object(m) => {
            for inner in [m.get("items"), m.get("others")].into_iter().flatten() {
                json_plan_codecs(inner, into);
            }
            for e in items(m.get("elements").unwrap_or(&Value::Null)) {
                json_plan_codecs(e, into);
            }
            for pair in items(m.get("keys").unwrap_or(&Value::Null)) {
                json_plan_codecs(&pair[1], into);
            }
        }
        _ => {}
    }
}

// ---------------------------------------------------------------------------------------------
// Kind inspection helpers (src/values.ts).

pub(crate) fn whole_array_kind(kind: &str) -> Option<&str> {
    kind.strip_prefix('{').and_then(|s| s.strip_suffix('}'))
}

pub(crate) fn element_kind(kind: &str) -> &str {
    let mut s = kind;
    while let Some(stripped) = s.strip_suffix("[]") {
        s = stripped;
    }
    s
}

// ---------------------------------------------------------------------------------------------
// Module parts (src/loader.ts, src/row.ts).

pub(crate) fn module_inputs(m: &ModuleInput<'_>) -> Map<String, Value> {
    let entries: Vec<(String, Value)> = items(&m.analysis["params"])
        .iter()
        .map(|p| {
            let codec = plan_of(&p["type"], m.dialect, m.codecs, true);
            let mut obj = Map::new();
            obj.insert("type".into(), p["type"].clone());
            obj.insert("kind".into(), Value::String(column_kind(&p["type"], m.dialect)));
            if let Some(schema) = p.get("schema").filter(|v| !v.is_null()) {
                obj.insert("schema".into(), schema.clone());
            }
            if let Some(cast) = p.get("cast").filter(|v| !v.is_null()) {
                obj.insert("cast".into(), cast.clone());
            }
            if let Some(length) = p.get("bind_length").filter(|v| !v.is_null()) {
                obj.insert("bindLength".into(), length.clone());
            }
            if let Some(members) = p.get("members").filter(|v| !v.is_null()) {
                obj.insert("members".into(), members.clone());
            }
            if let Some(delimiter) = p.get("delimiter").filter(|v| !v.is_null()) {
                obj.insert("delimiter".into(), delimiter.clone());
            }
            obj.insert("nullable".into(), Value::Bool(is_true(&p["nullable"])));
            if let Some(c) = codec {
                obj.insert("codec".into(), c);
            }
            (p["name"].as_str().unwrap_or_default().to_string(), Value::Object(obj))
        })
        .collect();
    js_ordered_map(entries)
}

pub(crate) fn module_codecs(m: &ModuleInput<'_>) -> Map<String, Value> {
    let entries: Vec<(String, Value)> = items(&m.analysis["columns"])
        .iter()
        .filter_map(|c| {
            let plan = plan_of(&c["type"], m.dialect, m.codecs, false)?;
            Some((c["name"].as_str().unwrap_or_default().to_string(), plan))
        })
        .collect();
    js_ordered_map(entries)
}

pub(crate) fn module_libraries(m: &ModuleInput<'_>) -> Vec<String> {
    let mut libs = Vec::new();
    for (_, plan) in module_codecs(m) {
        plan_libraries(&plan, &mut libs);
    }
    for (_, input) in module_inputs(m) {
        if let Some(plan) = input.get("codec") {
            plan_libraries(plan, &mut libs);
        }
    }
    for codec in json_codecs(m) {
        plan_libraries(&Value::String(codec), &mut libs);
    }
    libs
}

/// The codecs the decimals inside the module's documents take.
fn json_codecs(m: &ModuleInput<'_>) -> Vec<String> {
    let plans = module_non_finite(m);
    let mut codecs = Vec::new();
    for at in &plans {
        json_plan_codecs(at, &mut codecs);
    }
    codecs.into_iter().map(String::from).collect()
}

pub(crate) fn module_non_finite(m: &ModuleInput<'_>) -> Vec<Value> {
    if m.dialect == Dialect::Clickhouse {
        return Vec::new();
    }
    let nested;
    let analysis = if m.dialect == Dialect::Postgres && m.allow_nested_arrays {
        nested = analysis_with_nested_arrays(m.analysis);
        &nested
    } else {
        m.analysis
    };
    let decimal = json_decimal(m.dialect, m.codecs);
    items(&analysis["columns"]).iter().map(|c| json_numbers(&c["type"], m.dialect, decimal.as_deref()).unwrap_or(Value::Null)).collect()
}

/// The imports a module makes of the app's own packages: the libraries a codec builds values with.
pub(crate) fn module_imports(libraries: &[String]) -> Vec<String> {
    let mut imports = Vec::new();
    if let Some(lib) = libraries.iter().find(|l| l.as_str() != "ip-address") {
        imports.push(format!("import ReyloDecimal from {};", js_string(lib)));
    }
    if libraries.iter().any(|l| l == "ip-address") {
        imports.push(r#"import * as ReyloIpAddress from "ip-address";"#.into());
    }
    imports
}

/// The row builder expression (src/row.ts, `rowSource`).
pub(crate) fn row_source(names: &[String]) -> String {
    let props: Vec<String> = names
        .iter()
        .enumerate()
        .map(|(i, name)| format!("{}: v[{i}]", if name == "__proto__" { r#"["__proto__"]"#.to_string() } else { js_string(name) }))
        .collect();
    format!("(v) => ({{ {} }})", props.join(", "))
}

/// A JSON value as module source, wrapping `__proto__` payloads in `JSON.parse(...)`.
pub(crate) fn literal(value: &Value) -> String {
    let text = value.to_string();
    if text.contains(r#""__proto__""#) {
        format!("JSON.parse({})", js_string(&text))
    } else {
        text
    }
}

/// The full text of a bundler `.sql` module.
pub(crate) fn module_code(m: &ModuleInput<'_>) -> String {
    let (statement, pieces) = module_statement(m, "sql", "", false);
    let sql = compiled_text(m.analysis);
    let named: Vec<&str> = std::iter::once("query").chain(pieces).collect();
    let mut lines = vec![format!(r#"import {{ {} }} from "reylo/module";"#, named.join(", "))];
    lines.extend(module_imports(&module_libraries(m)));
    lines.push(format!("export const sql = {};", js_string(&sql)));
    lines.push(if m.raw == sql { "export const raw = sql;".into() } else { format!("export const raw = {};", js_string(m.raw)) });
    lines.push(format!("export const params = {};", json!(m.params)));
    lines.push(format!("export default /* @__PURE__ */ query({statement}{});", if m.raw == sql { "" } else { ", raw" }));
    lines.push(String::new());
    lines.join("\n")
}

/// Each placeholder's UTF-16 offset range in `text`, the compiled statement (src/loader.ts, `marksOf`).
pub(crate) fn marks_of(analysis: &Value, text: &str, dialect: Dialect) -> Option<Vec<[usize; 2]>> {
    let rewritten_sql = analysis["rewritten"]["sql"].as_str()?;
    let bytes = rewritten_sql.as_bytes();
    let mode = analysis.get("sqlMode").filter(|v| !v.is_null());
    let other_mode = mode.is_some_and(|m| !is_true(&m["backslashEscapes"]) || is_true(&m["ansiQuotes"]));
    let mut marks = Vec::new();
    for span in items(&analysis["rewritten"]["spans"]) {
        let arr = span.as_array()?;
        let start = arr.get(2)?.as_u64()? as usize;
        let end = arr.get(3)?.as_u64()? as usize;
        if end > bytes.len() || start > end {
            return None;
        }
        let written = &bytes[start..end];
        let region = std::str::from_utf8(written).ok()?;
        let direct = match dialect {
            Dialect::Clickhouse => region.starts_with('{') && region.ends_with('}'),
            Dialect::Mysql | Dialect::Sqlite => region == "?",
            Dialect::Postgres | Dialect::Sqlserver => {
                region.starts_with('$') && region.len() > 1 && region.as_bytes()[1..].iter().all(u8::is_ascii_digit)
            }
        };
        if direct {
            marks.push([utf16_offset(text, start), utf16_offset(text, end)]);
            continue;
        }
        let lexed = reylo_engine_core::lex::lex(region, dialect).ok()?;
        if lexed.placeholders.len() != 1 {
            return None;
        }
        let p = &lexed.placeholders[0];
        if p.name.is_empty() || !p.name.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        if other_mode && lexed.opaque.iter().any(|&(s, e)| written.get(s) == Some(&b'"') || written.get(s..e).is_some_and(|sl| sl.contains(&b'\\'))) {
            return None;
        }
        marks.push([utf16_offset(text, start + p.start), utf16_offset(text, start + p.end)]);
    }
    Some(marks)
}

/// The line and column (1-based) of a UTF-8 byte offset into `text` (src/loader.ts, `place`).
pub(crate) fn place(text: &str, byte_offset: usize) -> String {
    let clamped = byte_offset.min(text.len());
    let mut end = clamped;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    let before = text[..end].strip_prefix('\u{feff}').unwrap_or(&text[..end]);
    let line = before.bytes().filter(|&b| b == b'\n').count() + 1;
    let col = match before.rfind('\n') {
        Some(nl) => before[nl + 1..].encode_utf16().count() + 1,
        None => before.encode_utf16().count() + 1,
    };
    format!("{line}:{col}")
}

/// Answers an `op == "emit"` request on `reylo engine <db>` (both streaming and `call` modes).
pub(crate) fn handle_emit(request: &Value) -> Value {
    let input_val = &request["input"];
    let Some(dialect_str) = input_val["dialect"].as_str() else {
        return json!({ "status": "error", "message": "emit: missing input.dialect" });
    };
    let Some(dialect) = (match dialect_str {
        "postgres" => Some(Dialect::Postgres),
        "mysql" => Some(Dialect::Mysql),
        "sqlite" => Some(Dialect::Sqlite),
        "clickhouse" => Some(Dialect::Clickhouse),
        "sqlserver" => Some(Dialect::Sqlserver),
        _ => None,
    }) else {
        return json!({ "status": "error", "message": format!("emit: unknown dialect {dialect_str}") });
    };
    let analysis = &input_val["analysis"];
    let raw = input_val["raw"].as_str().unwrap_or_default();
    let params: Vec<String> = items(&input_val["params"]).iter().filter_map(|v| v.as_str().map(String::from)).collect();
    let compute_marks = is_true(&request["computeMarks"]);
    let marks = if compute_marks {
        marks_of(analysis, &compiled_text(analysis), dialect)
    } else {
        input_val.get("marks").and_then(Value::as_array).map(|arr| {
            arr.iter()
                .filter_map(|pair| {
                    let p = pair.as_array()?;
                    Some([p.first()?.as_u64()? as usize, p.get(1)?.as_u64()? as usize])
                })
                .collect()
        })
    };
    let source = input_val["source"].as_str().unwrap_or_default();
    let codecs = input_val.get("codecs").unwrap_or(&Value::Null);
    let sqlcommenter = is_true(&input_val["sqlcommenter"]);
    let allow_nested_arrays = is_true(&input_val["allowNestedArrays"]);
    let m = ModuleInput {
        analysis,
        raw,
        params: &params,
        marks,
        source,
        dialect,
        codecs,
        sqlcommenter,
        allow_nested_arrays,
    };
    json!({ "status": "emitted", "code": module_code(&m), "libraries": module_libraries(&m) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emits_every_fixture_in_module_code_json_character_for_character() {
        let fixtures: Vec<Value> = serde_json::from_str(include_str!("../../../tests/module-code.json")).expect("valid fixtures");
        assert_eq!(fixtures.len(), 8);
        for fixture in &fixtures {
            let name = fixture["name"].as_str().unwrap();
            let expected = fixture["code"].as_str().unwrap();
            let reply = handle_emit(&json!({ "op": "emit", "input": fixture["input"] }));
            assert_eq!(reply["status"], "emitted", "{name}: {reply}");
            assert_eq!(reply["code"].as_str().unwrap(), expected, "fixture mismatch: {name}");
        }
    }

    #[test]
    fn compute_marks_matches_every_fixture_with_marks() {
        let fixtures: Vec<Value> = serde_json::from_str(include_str!("../../../tests/module-code.json")).expect("valid fixtures");
        for fixture in &fixtures {
            if fixture["input"].get("marks").is_none() {
                continue;
            }
            let name = fixture["name"].as_str().unwrap();
            let expected = fixture["code"].as_str().unwrap();
            let reply = handle_emit(&json!({ "op": "emit", "input": fixture["input"], "computeMarks": true }));
            assert_eq!(reply["status"], "emitted", "{name}");
            assert_eq!(reply["code"].as_str().unwrap(), expected, "computeMarks mismatch: {name}");
        }
    }

    #[test]
    fn trimmed_statement_keeps_one_char_after_unclosed_block_comment() {
        assert_eq!(trimmed_statement("select 1  \n"), "select 1");
        assert_eq!(trimmed_statement("select 1 /*   "), "select 1 /* ");
        assert_eq!(trimmed_statement("select 1 as x\u{00a0}  "), "select 1 as x\u{00a0}");
    }

    #[test]
    fn proto_key_uses_json_parse_and_computed_row_key() {
        assert_eq!(row_source(&["__proto__".into(), "id".into()]), r#"(v) => ({ ["__proto__"]: v[0], "id": v[1] })"#);
        assert_eq!(literal(&json!({ "__proto__": 1 })), r#"JSON.parse("{\"__proto__\":1}")"#);
    }
}
