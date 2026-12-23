//! The TypeScript query module emitter: the single implementation shared by `reylo generate:typescript`
//! and every JavaScript bundler (`reylo/vite`, `reylo/esbuild`, `reylo/webpack`,
//! `reylo/turbopack`, `reylo/next`, `reylo/jest`, `reylo/register`) through `reylo engine <db>`'s
//! `emit` op.
//!
//! Emits the module source (`module_code`), its query definition (`module_definition`), its
//! imports (`module_imports`), and its placeholder marks (`marks_of`), held character for
//! character against `tests/module-code.json`.

use crate::typescript::{
    admits_array, column_kind, holds_whole_arrays, is_decimal_schema, is_false_schema, is_row_kind, is_true, items, js_entries, js_string, json_decimal, kind, kinds_of,
    last_of_each_name, leaf_codec, nests_any_deep, schema_nests, schema_of, analysis_with_nested_arrays, NON_FINITE_TEXT,
};
use regex::Regex;
use reylo_engine_core::api::utf16_offset;
use reylo_engine_core::dialect::Dialect;
use serde_json::{json, Map, Value};
use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashMap};
use std::sync::LazyLock;

/// The define function from `"reylo/module"` a module of each dialect calls.
pub(crate) fn define_fn(dialect: Dialect) -> &'static str {
    match dialect {
        Dialect::Postgres => "definePostgresQuery",
        Dialect::Mysql => "defineMysqlQuery",
        Dialect::Sqlite => "defineSqliteQuery",
        Dialect::Clickhouse => "defineClickhouseQuery",
        Dialect::Sqlserver => "defineSqlserverQuery",
    }
}

/// The export of each reader from `"reylo/module"`, by its kind (src/values.ts, `READER_EXPORTS`).
fn reader_export(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "bool" => "readBool",
        "int" | "float" => "readNumber",
        "int8" => "readInt8",
        "date" => "readDate",
        "timestamp" => "readTimestamp",
        "timestamptz" => "readTimestamptz",
        "interval" => "readInterval",
        "json" => "readJson",
        "bytes" => "readBytes",
        "vector" => "readVector",
        "set" => "readSet",
        _ => return None,
    })
}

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
    pub(crate) drivers: Option<&'a [String]>,
}

/// What a statement's module imports besides its dialect's define function.
pub(crate) struct ModuleImports {
    pub(crate) checked: bool,
    pub(crate) coded: bool,
    pub(crate) typed: bool,
    pub(crate) readers: Vec<(String, &'static str)>,
    pub(crate) value_checks: Vec<(&'static str, &'static str)>,
    pub(crate) dimensions: bool,
    pub(crate) pieces: Vec<String>,
    pub(crate) imports: Vec<String>,
    pub(crate) libraries: Vec<String>,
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

/// Whether a schema admits at its top a value of a type `kind` takes, or one `literal` takes of the
/// values it lists; any value where it names no type (src/render.ts, `admits`).
fn admits(schema: &Value, kind: &dyn Fn(&str, &Map<String, Value>) -> bool, literal: &dyn Fn(&Value) -> bool) -> bool {
    if is_false_schema(schema) {
        return false;
    }
    let Some(m) = schema.as_object() else { return true };
    if let Some(any_of) = m.get("anyOf").and_then(Value::as_array) {
        return any_of.iter().any(|s| admits(s, kind, literal));
    }
    if let Some(values) = m.get("enum").and_then(Value::as_array) {
        return values.iter().any(literal);
    }
    if let Some(c) = m.get("const") {
        return literal(c);
    }
    let types = kinds_of(m);
    types.is_empty() || types.iter().any(|t| kind(t, m))
}

/// Whether a schema admits a number at its top, which a decimal's reading would take for its digits
/// (src/render.ts, `admitsNumber`).
fn admits_number(schema: &Value) -> bool {
    admits(schema, &|t, _| t == "number" || t == "integer", &Value::is_number)
}

/// Text formats whose values never spell NaN's or an infinity's text (src/render.ts,
/// `WORDLESS_FORMATS`): Postgres writes a time's infinity in lower case.
const WORDLESS_FORMATS: [&str; 5] = ["uuid", "date", "time", "date-time", "email"];

/// Whether a schema admits at its top the text Postgres writes for a decimal's NaN or infinities,
/// which a decimal codec takes (src/render.ts, `admitsNonFiniteText`).
fn admits_non_finite_text(schema: &Value) -> bool {
    let text = |t: &str, m: &Map<String, Value>| t == "string" && !m.get("format").and_then(Value::as_str).is_some_and(|f| WORDLESS_FORMATS.contains(&f));
    admits(schema, &text, &|v| v.as_str().is_some_and(|s| NON_FINITE_TEXT.contains(&s)))
}

fn is_unsafe_int(n: Option<&Value>) -> bool {
    n.and_then(Value::as_f64).is_some_and(|f| f.abs() > 9007199254740991.0)
}

/// Where JSON a schema describes holds what the run time reads (src/render.ts, `schemaNumbers`):
/// an integer that may pass 2^53 - 1, a decimal, read as `decimal` says (`json_decimal`) where it
/// stands inside an array or an object (not at the `root`, a lone number), and on Postgres an array
/// whose items hold no array.
fn schema_numbers(schema: &Value, dialect: Dialect, decimal: Option<&str>, root: bool) -> Option<Value> {
    let key = (schema as *const Value as usize, dialect, decimal.map(String::from), root);
    if let Some(at) = PLANNED.with(|planned| planned.borrow().plans.get(&key).cloned()) {
        return at;
    }
    let at = numbers_of(schema, dialect, decimal, root);
    PLANNED.with(|planned| planned.borrow_mut().plans.insert(key, at.clone()));
    at
}

/// Each schema's plan (`schema_numbers`) by its address, dialect, decimal reading and place, made
/// once in one planning (src/render.ts, `planned`): a union read by its alternatives' whole plans
/// (`reading`) plans again what its keys did. The addresses hold only while the schemas planned are
/// borrowed, so the plans are dropped when the outermost planning ends (`Planning`).
#[derive(Default)]
struct Planned {
    depth: usize,
    plans: HashMap<(usize, Dialect, Option<String>, bool), Option<Value>>,
}

thread_local! {
    static PLANNED: RefCell<Planned> = RefCell::default();
}

/// One planning, from a schema the caller borrows (`Planned`).
struct Planning;

impl Planning {
    fn start() -> Self {
        PLANNED.with(|planned| planned.borrow_mut().depth += 1);
        Planning
    }
}

impl Drop for Planning {
    fn drop(&mut self) {
        PLANNED.with(|planned| {
            let mut planned = planned.borrow_mut();
            planned.depth -= 1;
            if planned.depth == 0 {
                planned.plans.clear();
            }
        });
    }
}

fn numbers_of(schema: &Value, dialect: Dialect, decimal: Option<&str>, root: bool) -> Option<Value> {
    let m = schema.as_object()?;
    if let Some(any_of) = m.get("anyOf").and_then(Value::as_array) {
        return union_plan(any_of, dialect, decimal, root).0;
    }
    if let Some(decimal) = decimal.filter(|_| !root && is_decimal_schema(schema)) {
        return Some(Value::String(decimal.into()));
    }
    let kinds = kinds_of(m);
    if only(&kinds, "integer") {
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
        let elements = items(&schema["prefixItems"]).iter().map(|s| schema_numbers(s, dialect, decimal, false)).collect();
        let items_num = m.get("items").filter(|v| v.is_object()).and_then(|s| schema_numbers(s, dialect, decimal, false));
        return array_plan(elements, items_num, array_form(m, dialect));
    }
    if kinds.iter().any(|k| k == "object") {
        let others = m.get("additionalProperties").filter(|v| v.is_object()).and_then(|s| schema_numbers(s, dialect, decimal, false));
        let named = m.get("properties").and_then(Value::as_object).map(js_entries).into_iter().flatten();
        return object_plan(named.map(|(key, s)| (key.as_str(), schema_numbers(s, dialect, decimal, false))).collect(), others);
    }
    None
}

/// Whether a schema's types are `kind`, null beside it or not (src/render.ts, `only`).
fn only(kinds: &[String], kind: &str) -> bool {
    kinds.iter().any(|k| k == kind) && kinds.iter().all(|k| k == kind || k == "null")
}

/// The plan of an array whose tuple positions read as `elements` and whose other items as `items`
/// (src/render.ts, `arrayPlan`), none where neither reads anything; a position with no reading is
/// recorded where the items have one, which isn't its value's.
fn array_plan(elements: Vec<Option<Value>>, items: Option<Value>, form: ArrayForm) -> Option<Value> {
    if items.is_none() && elements.iter().all(Option::is_none) && !form.flat {
        return None;
    }
    let recorded = elements.iter().any(|at| at.is_some() || items.is_some());
    let mut obj = Map::new();
    obj.insert("items".into(), items.unwrap_or(Value::Bool(false)));
    if recorded {
        obj.insert("elements".into(), elements.into_iter().map(|at| at.unwrap_or(Value::Null)).collect());
    }
    if form.deep {
        obj.insert("deep".into(), Value::Bool(true));
    }
    if form.flat {
        obj.insert("flat".into(), Value::Bool(true));
    }
    Some(Value::Object(obj))
}

/// The plan of an object whose named keys read as `keys` and any other as `others` (src/render.ts,
/// `objectPlan`), none where neither reads anything; a key with no reading is recorded where the
/// others have one, which isn't its value's.
fn object_plan(keys: Vec<(&str, Option<Value>)>, others: Option<Value>) -> Option<Value> {
    let named: Vec<Value> = keys.into_iter().filter(|(_, at)| at.is_some() || others.is_some()).map(|(key, at)| json!([key, at])).collect();
    if named.is_empty() && others.is_none() {
        return None;
    }
    let mut obj = Map::new();
    obj.insert("keys".into(), Value::Array(named));
    if let Some(others) = others {
        obj.insert("others".into(), others);
    }
    Some(Value::Object(obj))
}

/// How a plan reads an array beyond its items (src/render.ts, `arrayForm`): at any depth where the
/// project lets it nest (`deep`), else on Postgres held to one dimension where its items hold no
/// array (`flat`), but for one that is always empty, which no Postgres array's type is.
#[derive(Clone, Copy, PartialEq)]
struct ArrayForm {
    deep: bool,
    flat: bool,
}

fn array_form(m: &Map<String, Value>, dialect: Dialect) -> ArrayForm {
    let deep = schema_nests(m);
    ArrayForm { deep, flat: dialect == Dialect::Postgres && !deep && !m.contains_key("prefixItems") && m.get("items").is_some_and(|it| !is_false_schema(it) && !admits_array(it)) }
}

/// What a union's alternatives are read by (src/render.ts, `unionPlan`), and whether its decimals
/// are read as their digits beneath it: where the alternatives agree on no plan that reads them, the
/// union is read as it would be with no decimal read, each decimal beneath it the number JSON gives.
pub(crate) fn union_plan(alternatives: &[Value], dialect: Dialect, decimal: Option<&str>, root: bool) -> (Option<Value>, bool) {
    let _planning = Planning::start();
    let alternatives: Vec<&Value> = alternatives.iter().collect();
    match reading(&alternatives, dialect, decimal, root, true) {
        Some(at) => (at, true),
        None if decimal.is_none() => (None, true),
        None => (reading(&alternatives, dialect, None, root, true).flatten(), false),
    }
}

/// The plan a union's alternatives are read by (src/render.ts, `reading`), `None` where their
/// decimals agree on none. A value is read by its own kind (src/values.ts, `read`), so the
/// alternatives that may hold a value of one kind are read as a union of their own (`of_kind`): each
/// alternative by itself, a union among them as its alternatives, or, where decimals agree on no
/// plan so, each union among them by its own plan, as it is typed. The values one key or position
/// holds across the alternatives are such a union too, but one the schema doesn't name (`named`), so
/// no text among them is the decimal's. `Some(None)` where it holds nothing to read.
fn reading(alternatives: &[&Value], dialect: Dialect, decimal: Option<&str>, root: bool, named: bool) -> Option<Option<Value>> {
    fn by_kind<'v>(all: &[&'v Value]) -> [Vec<&'v Value>; 3] {
        KINDS.map(|kind| all.iter().copied().filter(|s| admits_kind(s, kind)).collect())
    }
    let read = |values: &[&Value], kind| of_kind(values, kind, dialect, decimal, root, named);
    let members = by_kind(&flattened(alternatives));
    let mut kinds: Vec<_> = members.iter().zip(KINDS).map(|(values, kind)| read(values, kind)).collect();
    if kinds.iter().any(Option::is_none) {
        for (i, values) in by_kind(alternatives).iter().enumerate() {
            // A kind whose values hold no union reads as it did.
            if values.len() != members[i].len() || !values.iter().zip(&members[i]).all(|(a, b)| std::ptr::eq(*a, *b)) {
                kinds[i] = read(values, KINDS[i]);
            }
        }
    }
    Some(either(kinds.into_iter().collect::<Option<Vec<_>>>()?, Vec::new()))
}

/// The kinds of value a plan reads apart (src/values.ts, `read`; src/render.ts, `KINDS`): a number
/// or text, an array, an object.
#[derive(Clone, Copy, PartialEq)]
enum ValueKind {
    Value,
    Array,
    Object,
}

/// In the order an `either` holds them.
const KINDS: [ValueKind; 3] = [ValueKind::Value, ValueKind::Array, ValueKind::Object];

/// Whether a schema admits at its top a value of `kind` a reading may change or refuse
/// (src/render.ts, `admitsKind`).
fn admits_kind(schema: &Value, kind: ValueKind) -> bool {
    match kind {
        ValueKind::Value => admits_number(schema) || admits_non_finite_text(schema),
        ValueKind::Array => admits_array(schema),
        ValueKind::Object => admits(schema, &|t, _| t == "object", &Value::is_object),
    }
}

/// One plan of several readings (src/values.ts), each once, and what they let nest beside `nested`
/// (src/render.ts, `either`).
fn either(readings: impl IntoIterator<Item = Option<Value>>, nested: Vec<Value>) -> Option<Value> {
    let (mut parts, mut schemas) = (Vec::new(), Vec::new());
    for at in readings.into_iter().flatten() {
        for part in parts_of(&at) {
            if !parts.contains(part) {
                parts.push(part.clone());
            }
        }
        schemas.extend(nested_of(&at));
    }
    schemas.extend(nested);
    if parts.is_empty() || (parts.len() == 1 && schemas.is_empty()) {
        return parts.pop();
    }
    let mut plan = Map::new();
    plan.insert("either".into(), Value::Array(parts));
    if !schemas.is_empty() {
        plan.insert("nested".into(), Value::Array(schemas));
    }
    Some(Value::Object(plan))
}

/// The schemas a plan of several readings lets nest (src/render.ts, `nestedOf`).
fn nested_of(at: &Value) -> Vec<Value> {
    if at.get("either").is_some() { items(&at["nested"]).to_vec() } else { Vec::new() }
}

/// A plan's readings, each of one kind of value (src/values.ts, `partsOf`).
pub(crate) fn parts_of(at: &Value) -> Vec<&Value> {
    match at.get("either").and_then(Value::as_array) {
        Some(parts) => parts.iter().collect(),
        None => vec![at],
    }
}

/// A plan's reading of `kind`, none where it has none (src/render.ts, `readingOf`).
fn reading_of(at: &Value, kind: ValueKind) -> Option<Value> {
    let parts = parts_of(at).into_iter().map(|part| {
        let of = match part {
            Value::String(_) => ValueKind::Value,
            _ if part.get("items").is_some() => ValueKind::Array,
            _ => ValueKind::Object,
        };
        (of == kind).then(|| part.clone())
    });
    either(parts, nested_of(at).into_iter().filter(|s| admits_kind(s, kind)).collect())
}

/// What a union's values of one kind read as (src/render.ts, `ofKind`), `None` where their decimals
/// agree on no plan: objects whose keys are known key by key (`by_key`), arrays of one form position
/// by position (`by_position`), and any others as their own plans agree (`agreement`). `Some(None)`
/// where they hold nothing to read.
fn of_kind(values: &[&Value], kind: ValueKind, dialect: Dialect, decimal: Option<&str>, root: bool, named: bool) -> Option<Option<Value>> {
    if values.is_empty() {
        return Some(None);
    }
    if kind == ValueKind::Object {
        if let Some(objects) = values.iter().map(|s| closed_properties(s)).collect::<Option<Vec<_>>>() {
            return by_key(&objects, dialect, decimal);
        }
    }
    if kind == ValueKind::Array {
        let arrays = values.iter().map(|s| listed(s, dialect)).collect::<Option<Vec<_>>>();
        if let Some(arrays) = arrays.filter(|arrays| arrays.iter().all(|a| a.shape() == arrays[0].shape())) {
            return by_position(&arrays, dialect, decimal);
        }
    }
    agreement(values, kind, dialect, decimal, root, named)
}

/// The plan values of one kind agree on by their own plans (src/render.ts, `agreement`), `None`
/// where their decimals agree on none. Where each that reads anything reads the same
/// (`same_reader`), it is that plan, which keeps, beside a value with no plan, every guard the value
/// doesn't contradict (`shared_guards`); one that reads a decimal agrees only where no such value may
/// hold a number anywhere, nor text the decimal's codec takes for NaN's or an infinity's: such text
/// is the decimal's only where the type holds the two at one place, as members of a union the schema
/// names (`named`). Where their plans differ and none reads a decimal, it is all of them
/// (`either`). `Some(None)` where they hold nothing to read.
fn agreement(values: &[&Value], kind: ValueKind, dialect: Dialect, decimal: Option<&str>, root: bool, named: bool) -> Option<Option<Value>> {
    let plans: Vec<Option<Value>> = values.iter().map(|s| schema_numbers(s, dialect, decimal, root).and_then(|at| reading_of(&at, kind))).collect();
    let read: Vec<&Value> = plans.iter().flatten().collect();
    let Some((first, rest)) = read.split_first() else { return Some(None) };
    let mut shared = (*first).clone();
    if !rest.iter().all(|at| same_reader(&mut shared, at)) {
        if read.iter().any(|at| plan_holds_decimal(at)) {
            return None;
        }
        // Numbers read differently are a signed integer and an unsigned one, which refuses all the
        // signed one does.
        if kind == ValueKind::Value {
            return Some(Some("unsigned".into()));
        }
        // An array too deep for one of them may be another's own, which that one's schema tells.
        let nested = if read.iter().any(|at| holds_flat(at)) { values.iter().filter(|s| nests_arrays(s)).map(|s| (*s).clone()).collect() } else { Vec::new() };
        return Some(either(read.into_iter().cloned().map(Some), nested));
    }
    let strays = Cell::new(false);
    for (schema, _) in values.iter().zip(&plans).filter(|(_, plan)| plan.is_none()) {
        let beside: Vec<Value> = flattened(&[*schema]).into_iter().filter(|s| admits_kind(s, kind)).cloned().collect();
        let beside = json!({ "anyOf": beside });
        if plan_holds_decimal(&shared) && holds_number(&beside) {
            return None;
        }
        if !shared_guards(&mut shared, &beside, &strays, named) {
            return Some(None);
        }
    }
    (!strays.get()).then_some(Some(shared))
}

/// Whether a plan holds an array to one dimension anywhere (src/render.ts, `holdsFlat`).
fn holds_flat(at: &Value) -> bool {
    let inner = |of: &str| at.get(of).is_some_and(holds_flat);
    let any = |of: &str| items(&at[of]).iter().any(holds_flat);
    at["flat"] == true || inner("items") || inner("others") || any("elements") || any("either") || items(&at["keys"]).iter().any(|pair| holds_flat(&pair[1]))
}

/// Whether a value a schema admits may hold an array in an array (src/render.ts, `nestsArrays`).
fn nests_arrays(schema: &Value) -> bool {
    flattened(&[schema]).into_iter().any(|s| {
        let held = |item: &Value| admits_array(item) || nests_arrays(item);
        (admits_array(s) && (s.get("items").is_none_or(held) || items(&s["prefixItems"]).iter().any(held)))
            || (admits_kind(s, ValueKind::Object) && (nests_arrays(&unnamed(s)) || s.as_object().is_some_and(|m| properties_of(m).values().any(nests_arrays))))
    })
}

/// The plan of a union of arrays of one form (`shape`) (src/render.ts, `byPosition`): each
/// position reads as the values the arrays that may hold it hold there (`settled`), each list's
/// items or each tuple's own position. `None` where a position's values agree on no plan.
fn by_position(arrays: &[Listed<'_>], dialect: Dialect, decimal: Option<&str>) -> Option<Option<Value>> {
    let width = arrays.iter().map(|a| a.prefix.len()).max().unwrap_or(0);
    let at = |i: usize| {
        let values: Vec<&Value> = arrays
            .iter()
            .filter_map(|a| match a.prefix.get(i) {
                Some(s) => Some(s),
                None => (!is_false_schema(a.items)).then_some(a.items),
            })
            .collect();
        settled(&values, dialect, decimal)
    };
    let elements = (0..width).map(&at).collect::<Option<Vec<_>>>()?;
    let items = at(width)?;
    Some(array_plan(elements, items, arrays[0].form))
}

/// The plan of a union of objects whose keys are known (`closed_properties`) (src/render.ts,
/// `byKey`): an object never holds a key it doesn't name, and a plan of keys reads no value but an
/// object, so each key reads as the values the objects that name it hold there (`settled`). `None`
/// where a key's values agree on no plan.
fn by_key(objects: &[&Map<String, Value>], dialect: Dialect, decimal: Option<&str>) -> Option<Option<Value>> {
    let mut groups: Vec<(&String, Vec<&Value>)> = Vec::new();
    for properties in objects {
        for (key, s) in js_entries(properties) {
            match groups.iter_mut().find(|(k, _)| *k == key) {
                Some((_, values)) => values.push(s),
                None => groups.push((key, vec![s])),
            }
        }
    }
    let keys = groups.iter().map(|(key, values)| Some((key.as_str(), settled(values, dialect, decimal)?))).collect::<Option<Vec<_>>>()?;
    Some(object_plan(keys, None))
}

/// What the values one key or position holds across a union's alternatives read as (src/render.ts,
/// `settled`): one value by its own plan, several as a union of them (`reading`).
fn settled(values: &[&Value], dialect: Dialect, decimal: Option<&str>) -> Option<Option<Value>> {
    match values {
        [value] => Some(schema_numbers(value, dialect, decimal, false)),
        _ => reading(values, dialect, decimal, false, false),
    }
}

/// A union's alternatives, each union among them as its own (src/render.ts, `flattened`).
fn flattened<'v>(alternatives: &[&'v Value]) -> Vec<&'v Value> {
    alternatives
        .iter()
        .flat_map(|s| match s.get("anyOf").and_then(Value::as_array) {
            Some(any_of) => flattened(&any_of.iter().collect::<Vec<_>>()),
            None => vec![*s],
        })
        .collect()
}

/// The properties of an object schema that admits no key it doesn't name (`unnamed`), null beside it
/// or not (src/render.ts, `closedProperties`).
fn closed_properties(schema: &Value) -> Option<&Map<String, Value>> {
    let m = schema.as_object()?;
    (only(&kinds_of(m), "object") && is_false_schema(&unnamed(schema))).then(|| properties_of(m))
}

/// An array's tuple positions, the items past them, and the form its plan gives it (`array_form`)
/// (src/render.ts, `Listed`): a list, which holds its items at every position, or a tuple, which
/// holds nothing past its own.
struct Listed<'v> {
    prefix: &'v [Value],
    items: &'v Value,
    form: ArrayForm,
}

impl Listed<'_> {
    /// What a union's arrays must share to be read position by position (src/render.ts, `shape`):
    /// their plan's form, and whether each is a list or a tuple, whose items would otherwise be read
    /// at each of a tuple's positions.
    fn shape(&self) -> (ArrayForm, bool) {
        (self.form, is_false_schema(self.items))
    }
}

/// What an array schema holds at each position (`Listed`), null beside it or not; none for a tuple
/// that may hold items past its positions, whose items would be read again at each of another
/// tuple's positions (src/render.ts, `listed`).
fn listed(schema: &Value, dialect: Dialect) -> Option<Listed<'_>> {
    static ANY: Value = Value::Bool(true);
    let m = schema.as_object()?;
    let prefix = m.get("prefixItems").and_then(Value::as_array).map_or(&[][..], Vec::as_slice);
    let items = m.get("items").unwrap_or(&ANY);
    (only(&kinds_of(m), "array") && (prefix.is_empty() || is_false_schema(items))).then(|| Listed { prefix, items, form: array_form(m, dialect) })
}

/// An object schema's `properties`, none where it names none (src/render.ts, `propertiesOf`).
fn properties_of(m: &Map<String, Value>) -> &Map<String, Value> {
    static NONE: LazyLock<Map<String, Value>> = LazyLock::new(Map::new);
    m.get("properties").and_then(Value::as_object).unwrap_or(&NONE)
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

/// An alternative with no reader can put a nested tuple where another puts a flat array, so drop
/// the guards it contradicts (src/render.ts, `sharedGuards`). A 64-bit integer's guard stays
/// whatever stands beside it: a number past 2^53 there may be that integer rounded. A decimal's
/// stays beside no other number (`agreement`); under a codec, text another value holds may be what
/// the codec takes for NaN's or an infinity's, which `strays` learns, but where the schema is a
/// member of the decimal's own union (`own`).
fn shared_guards(at: &mut Value, schema: &Value, strays: &Cell<bool>, own: bool) -> bool {
    if is_false_schema(schema) {
        return true;
    }
    if let Some(branches) = schema["anyOf"].as_array() {
        return branches.iter().all(|branch| shared_guards(at, branch, strays, own));
    }
    if at.get("either").is_some() {
        let parts = parts_of(at).into_iter().map(|part| {
            let mut part = part.clone();
            shared_guards(&mut part, schema, strays, own).then_some(part)
        });
        let Some(kept) = either(parts.collect::<Vec<_>>(), nested_of(at)) else { return false };
        *at = kept;
        return true;
    }
    if let Some(leaf) = at.as_str() {
        if !is_decimal_leaf(leaf) {
            return true;
        }
        if !own && leaf.starts_with("decimal:") && admits_non_finite_text(schema) {
            strays.set(true);
        }
        return !admits_number(schema);
    }
    let array = at.get("items").is_some();
    if (schema.get("enum").is_some() || schema.get("const").is_some()) && !holds_number(schema) {
        if array && at["flat"] == true && admits_array(schema) {
            let nested = at.as_object_mut().unwrap().entry("nested").or_insert_with(|| json!([]));
            nested.as_array_mut().unwrap().push(schema.clone());
        }
        return true;
    }
    let kinds = schema.as_object().map(kinds_of).unwrap_or_default();
    if !kinds.is_empty() && !kinds.iter().any(|k| k == if array { "array" } else { "object" }) {
        return true;
    }
    if array {
        let prefix = items(&schema["prefixItems"]);
        let rest = schema.get("items").unwrap_or(&Value::Bool(true));
        if at["flat"] == true && (admits_array(rest) || prefix.iter().any(admits_array)) {
            let nested = at.as_object_mut().unwrap().entry("nested").or_insert_with(|| json!([]));
            nested.as_array_mut().unwrap().push(if schema.is_object() { schema.clone() } else { json!({}) });
        }
        let mut elements = items(&at["elements"]).to_vec();
        let original = elements.len();
        let tail = if at["items"] == false { Value::Null } else { at["items"].clone() };
        elements.resize(elements.len().max(prefix.len()), tail);
        for (i, inner) in elements.iter_mut().enumerate() {
            if !inner.is_null() && !shared_guards(inner, prefix.get(i).unwrap_or(rest), strays, false) {
                *inner = Value::Null;
            }
        }
        if at["items"] != false && !shared_guards(&mut at["items"], rest, strays, false) {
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
    let unnamed = unnamed(schema);
    let rest = unnamed.as_ref();
    let mut keys = items(&at["keys"]).to_vec();
    if let Some(extra) = at.get_mut("others") {
        if let Some(fields) = fields.as_object() {
            for (key, _) in js_entries(fields) {
                if !keys.iter().any(|pair| pair[0] == key.as_str()) {
                    keys.push(json!([key, extra]));
                }
            }
        }
        if !shared_guards(extra, rest, strays, false) {
            at.as_object_mut().unwrap().remove("others");
        }
    }
    let extra = at.get("others");
    keys.retain_mut(|pair| {
        let other = fields.get(pair[0].as_str().unwrap()).unwrap_or(rest);
        if !pair[1].is_null() && shared_guards(&mut pair[1], other, strays, false) {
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
                || items(m.get("either").unwrap_or(&Value::Null)).iter().any(plan_holds_decimal)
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
    let in_object = kinds.iter().any(|k| k == "object") && (holds_number(&unnamed(schema)) || m.get("properties").and_then(Value::as_object).is_some_and(|p| p.values().any(holds_number)));
    in_array || in_object
}

/// What a value under a key an object schema doesn't name may be (src/render.ts, `unnamed`): a
/// pattern's, or else `additionalProperties`'s.
fn unnamed(schema: &Value) -> Cow<'_, Value> {
    let rest = schema.get("additionalProperties").unwrap_or(&Value::Bool(true));
    match schema.get("patternProperties").and_then(Value::as_object).filter(|p| !p.is_empty()) {
        Some(patterns) => Cow::Owned(json!({ "anyOf": patterns.values().chain([rest]).cloned().collect::<Vec<_>>() })),
        None => Cow::Borrowed(rest),
    }
}

/// Whether a plan's leaf reads a decimal (src/values.ts, `isDecimal`).
fn is_decimal_leaf(at: &str) -> bool {
    at == "decimal" || at.starts_with("decimal:")
}

fn json_numbers(t: &Value, dialect: Dialect, decimal: Option<&str>) -> Option<Value> {
    let _planning = Planning::start();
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
fn json_plan_codecs<'v>(at: &'v Value, into: &mut Vec<&'v str>) {
    match at {
        Value::String(s) if s.starts_with("decimal:") => into.push(s),
        Value::Object(m) => {
            for inner in [m.get("items"), m.get("others")].into_iter().flatten() {
                json_plan_codecs(inner, into);
            }
            for e in items(m.get("elements").unwrap_or(&Value::Null)).iter().chain(items(m.get("either").unwrap_or(&Value::Null))) {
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

fn whole_array_kind(kind: &str) -> Option<&str> {
    kind.strip_prefix('{').and_then(|s| s.strip_suffix('}'))
}

fn element_kind(kind: &str) -> &str {
    let mut s = kind;
    while let Some(stripped) = s.strip_suffix("[]") {
        s = stripped;
    }
    s
}

fn row_fields(kind: &str) -> Vec<(String, String)> {
    let inner = kind.strip_prefix('(').and_then(|s| s.strip_suffix(')')).unwrap_or("");
    let Ok(Value::Array(entries)) = serde_json::from_str::<Value>(&format!("[{inner}]")) else {
        return Vec::new();
    };
    let start = usize::from(entries.first().is_some_and(Value::is_string));
    entries[start..]
        .iter()
        .filter_map(|e| {
            let arr = e.as_array()?;
            Some((arr.first()?.as_str()?.to_string(), arr.get(1)?.as_str()?.to_string()))
        })
        .collect()
}

fn scalar_kinds(kind: &str, into: &mut BTreeSet<String>) {
    if let Some(whole) = whole_array_kind(kind) {
        scalar_kinds(whole, into);
        return;
    }
    if kind.ends_with("[]") {
        scalar_kinds(element_kind(kind), into);
        return;
    }
    if is_row_kind(kind) {
        for (_, k) in row_fields(kind) {
            scalar_kinds(&k, into);
        }
        return;
    }
    if let Some(sub) = kind.strip_prefix("range:").or_else(|| kind.strip_prefix("multirange:")) {
        scalar_kinds(sub, into);
        return;
    }
    if kind.contains('|') {
        for k in kind.split('|') {
            scalar_kinds(k, into);
        }
        return;
    }
    into.insert(kind.to_string());
}

fn holds_array(kind: &str) -> bool {
    if kind.ends_with("[]") {
        return true;
    }
    if !is_row_kind(kind) {
        return false;
    }
    row_fields(kind).iter().any(|(_, inner)| holds_array(inner))
}

fn holds_json_array(kind: &str) -> bool {
    if let Some(whole) = whole_array_kind(kind) {
        return holds_json_array(whole);
    }
    if kind.ends_with("[]") {
        let el = element_kind(kind);
        return el == "json" || holds_json_array(el);
    }
    if !is_row_kind(kind) {
        return false;
    }
    row_fields(kind).iter().any(|(_, inner)| holds_json_array(inner))
}

static RARE_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\(|range:|\b(?:point|line|lseg|box|path|polygon|circle|hstore|money)\b").unwrap());
static MONEY_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\bmoney\b").unwrap());
static TIME_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b(?:timestamptz|timestamp|date)\b").unwrap());
static BYTES_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\bbytes\b").unwrap());

fn holds_rare_kind(kind: &str) -> bool {
    RARE_RE.is_match(kind)
}

// ---------------------------------------------------------------------------------------------
// Module parts (src/loader.ts, src/row.ts).

fn module_inputs(m: &ModuleInput<'_>) -> Map<String, Value> {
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

fn module_codecs(m: &ModuleInput<'_>) -> Map<String, Value> {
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

fn module_non_finite(m: &ModuleInput<'_>) -> Vec<Value> {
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

fn writes_json(m: &ModuleInput<'_>) -> bool {
    items(&m.analysis["params"]).iter().any(|p| {
        p.get("members").is_some_and(|v| !v.is_null())
            || kind(&p["type"]) == "json"
            || (kind(&p["type"]) == "array" && kind(&p["type"]["element"]["type"]) == "json")
    })
}

fn holds_arrays(m: &ModuleInput<'_>) -> bool {
    if m.dialect != Dialect::Postgres {
        return false;
    }
    last_of_each_name(items(&m.analysis["columns"])).into_iter().any(|c| {
        let k = column_kind(&c["type"], Dialect::Postgres);
        if m.allow_nested_arrays { holds_json_array(&k) } else { holds_array(&k) }
    })
}

fn module_value_checks(m: &ModuleInput<'_>, inputs: &Map<String, Value>) -> Vec<(&'static str, &'static str)> {
    let kinds: Vec<&str> = inputs
        .values()
        .filter(|i| i.get("members").is_none_or(Value::is_null))
        .map(|i| i["kind"].as_str().unwrap_or_default())
        .collect();
    let non_finite = match m.dialect {
        Dialect::Mysql | Dialect::Sqlite => !kinds.is_empty(),
        Dialect::Postgres => items(&m.analysis["params"]).iter().any(|p| {
            p.get("members").is_none_or(Value::is_null) && matches!(kind(&p["type"]), "float" | "decimal")
        }),
        Dialect::Clickhouse | Dialect::Sqlserver => false,
    };
    let mut out = Vec::new();
    if kinds.iter().any(|k| TIME_RE.is_match(k)) {
        out.push(("time", "timeCheck"));
    }
    if kinds.iter().any(|k| BYTES_RE.is_match(k)) {
        out.push(("binary", "binaryCheck"));
    }
    if non_finite {
        out.push(("nonFinite", "nonFiniteCheck"));
    }
    out
}

/// Computes `moduleImports` (src/loader.ts, `moduleImports`).
pub(crate) fn module_imports(m: &ModuleInput<'_>) -> ModuleImports {
    let inputs = module_inputs(m);
    let codecs = module_codecs(m);
    let libraries = module_libraries(m);
    let decimal_lib = libraries.iter().find(|l| l.as_str() != "ip-address");
    let mut imports = Vec::new();
    if let Some(lib) = decimal_lib {
        imports.push(format!("import ReyloDecimal from {};", js_string(lib)));
    }
    if libraries.iter().any(|l| l == "ip-address") {
        imports.push(r#"import * as ReyloIpAddress from "ip-address";"#.into());
    }
    if m.dialect == Dialect::Sqlserver && !items(&m.analysis["params"]).is_empty() {
        imports.push(r#"import ReyloMssql from "mssql";"#.into());
    }
    let checked = items(&m.analysis["params"]).iter().any(|p| {
        p.get("schema").is_some_and(|v| !v.is_null())
            || p.get("cast").is_some_and(|v| !v.is_null())
            || p.get("members").is_some_and(|v| !v.is_null())
            || (kind(&p["type"]) == "json" && p["type"].get("schema").is_some_and(|v| !v.is_null()) && !is_true(&p["nullable"]))
    });
    let coded = !codecs.is_empty() || inputs.values().any(|i| i.get("codec").is_some_and(|v| !v.is_null())) || !json_codecs(m).is_empty();
    let typed = m.dialect == Dialect::Postgres
        && (items(&m.analysis["columns"]).iter().any(|c| holds_rare_kind(&column_kind(&c["type"], Dialect::Postgres)))
            || items(&m.analysis["params"]).iter().any(|p| {
                let k = column_kind(&p["type"], Dialect::Postgres);
                if p.get("members").is_none_or(Value::is_null) {
                    holds_rare_kind(&k) || holds_whole_arrays(&p["type"])
                } else {
                    MONEY_RE.is_match(&k)
                }
            }));
    let mut kinds = BTreeSet::new();
    if m.dialect == Dialect::Postgres {
        for c in items(&m.analysis["columns"]) {
            scalar_kinds(&column_kind(&c["type"], Dialect::Postgres), &mut kinds);
        }
    }
    let readers: Vec<(String, &'static str)> = kinds.into_iter().filter_map(|k| Some((k.clone(), reader_export(&k)?))).collect();
    let value_checks = module_value_checks(m, &inputs);
    let dimensions = holds_arrays(m);
    let non_finite = module_non_finite(m);

    let mut pieces: Vec<String> = Vec::new();
    if dimensions {
        pieces.push("arrayDimensions".into());
    }
    if checked {
        pieces.push("checks".into());
    }
    if coded {
        pieces.push("codecRuntime".into());
    }
    if typed {
        pieces.push("postgresTypes".into());
    }
    let mut seen_readers: Vec<&'static str> = Vec::new();
    for (_, piece) in &readers {
        if !seen_readers.contains(piece) {
            seen_readers.push(*piece);
            pieces.push((*piece).to_string());
        }
    }
    if non_finite.iter().any(|at| !at.is_null()) {
        pieces.push("jsonNumbers".into());
    }
    if writes_json(m) {
        pieces.push("jsonWriter".into());
    }
    for (_, piece) in &value_checks {
        pieces.push((*piece).to_string());
    }
    if let Some(drivers) = m.drivers {
        for d in drivers {
            pieces.push(d.clone());
        }
    }
    ModuleImports { checked, coded, typed, readers, value_checks, dimensions, pieces, imports, libraries }
}

/// The row builder expression (src/row.ts, `rowSource`).
fn row_source(names: &[String]) -> String {
    let props: Vec<String> = names
        .iter()
        .enumerate()
        .map(|(i, name)| format!("{}: v[{i}]", if name == "__proto__" { r#"["__proto__"]"#.to_string() } else { js_string(name) }))
        .collect();
    format!("(v) => ({{ {} }})", props.join(", "))
}

/// A JSON value as module source, wrapping `__proto__` payloads in `JSON.parse(...)` (src/loader.ts, `literal`).
fn literal(value: &Value) -> String {
    let text = value.to_string();
    if text.contains(r#""__proto__""#) {
        format!("JSON.parse({})", js_string(&text))
    } else {
        text
    }
}

/// Names for the values a module holds outside the definition (src/loader.ts, `moduleDefinition`).
pub(crate) struct DefinitionNames<'a> {
    pub(crate) raw: String,
    pub(crate) sql: String,
    pub(crate) params: String,
    pub(crate) piece_prefix: &'a str,
}

impl<'a> DefinitionNames<'a> {
    fn piece(&self, name: &str) -> String {
        if self.piece_prefix.is_empty() {
            name.to_string()
        } else {
            format!("{}{name}", self.piece_prefix)
        }
    }
}

/// The object passed to `define*Query(...)` (src/loader.ts, `moduleDefinition`).
pub(crate) fn module_definition(m: &ModuleInput<'_>, names: &DefinitionNames<'_>, multiline: bool) -> String {
    let inputs = module_inputs(m);
    let columns: Vec<Value> = items(&m.analysis["columns"])
        .iter()
        .map(|c| {
            let k = column_kind(&c["type"], m.dialect);
            let beside = c.get("delimiter").filter(|v| !v.is_null()).or_else(|| c.get("described").filter(|v| !v.is_null()));
            match beside {
                None => json!([c["name"], k]),
                Some(b) => json!([c["name"], k, b]),
            }
        })
        .collect();
    let col_names: Vec<String> = items(&m.analysis["columns"]).iter().map(|c| c["name"].as_str().unwrap_or_default().to_string()).collect();
    let non_finite = module_non_finite(m);
    let has_non_finite = non_finite.iter().any(|at| !at.is_null());
    let codecs = module_codecs(m);
    let mi = module_imports(m);
    let decimal_lib = mi.libraries.iter().find(|l| l.as_str() != "ip-address");
    let mut handed: Vec<&str> = Vec::new();
    if decimal_lib.is_some() {
        handed.push("decimal: ReyloDecimal");
    }
    if mi.libraries.iter().any(|l| l == "ip-address") {
        handed.push("inet: ReyloIpAddress");
    }
    if m.dialect == Dialect::Sqlserver && !items(&m.analysis["params"]).is_empty() {
        // Defer reading `ReyloMssql.TYPES` until execution so bundlers treat the call as pure and
        // can tree-shake unused SQL Server queries when `mssql` is external.
        handed.push("get mssql() { return ReyloMssql.TYPES; }");
    }
    let text = compiled_text(m.analysis);
    let structured: Vec<Value> = items(&m.analysis["structured"])
        .iter()
        .map(|s| {
            let lists: Vec<Value> = items(&s["lists"])
                .iter()
                .map(|l| {
                    let start = utf16_offset(&text, l["start"].as_u64().unwrap_or(0) as usize);
                    let end = utf16_offset(&text, l["end"].as_u64().unwrap_or(0) as usize);
                    json!({ "start": start, "end": end, "entries": l["entries"] })
                })
                .collect();
            json!({ "name": s["name"], "lists": lists })
        })
        .collect();
    let cardinality = match m.analysis["cardinality"].as_str().unwrap_or("many") {
        "at_most_one" => "maybeOne",
        other => other,
    };
    let outer = m.analysis.get("outer").filter(|v| !v.is_null()).map(|o| {
        let mut obj = o.clone();
        if let Some(end) = o.get("end").and_then(Value::as_u64) {
            obj["end"] = json!(utf16_offset(&text, end as usize));
        }
        obj.to_string()
    });
    let fields: [(&str, Option<String>); 31] = [
        ("sql", Some(names.raw.clone())),
        ("params", Some(names.params.clone())),
        ("cardinality", Some(js_string(cardinality))),
        ("readOnly", is_true(&m.analysis["readOnly"]).then(|| "true".into())),
        ("value", is_true(&m.analysis["value"]).then(|| "true".into())),
        ("text", Some(names.sql.clone())),
        ("order", Some(m.analysis["rewritten"]["order"].to_string())),
        ("marks", m.marks.as_ref().map(|ms| json!(ms).to_string())),
        ("sqlMode", m.analysis.get("sqlMode").filter(|v| !v.is_null()).map(Value::to_string)),
        ("inputs", Some(literal(&Value::Object(inputs)))),
        ("columns", Some(literal(&Value::Array(columns)))),
        ("codecs", (!codecs.is_empty()).then(|| literal(&Value::Object(codecs)))),
        ("libraries", (!handed.is_empty()).then(|| format!("{{ {} }}", handed.join(", ")))),
        ("codecRuntime", mi.coded.then(|| names.piece("codecRuntime"))),
        ("postgresTypes", mi.typed.then(|| names.piece("postgresTypes"))),
        (
            "readers",
            (!mi.readers.is_empty()).then(|| {
                let pairs: Vec<String> = mi.readers.iter().map(|(k, p)| format!("{k}: {}", names.piece(p))).collect();
                format!("{{ {} }}", pairs.join(", "))
            }),
        ),
        ("row", (!col_names.is_empty()).then(|| row_source(&col_names))),
        ("nonFinite", has_non_finite.then(|| literal(&Value::Array(non_finite)))),
        ("jsonNumbers", has_non_finite.then(|| names.piece("jsonNumbers"))),
        ("jsonWriter", writes_json(m).then(|| names.piece("jsonWriter"))),
        ("dimensions", mi.dimensions.then(|| names.piece("arrayDimensions"))),
        (
            "valueChecks",
            (!mi.value_checks.is_empty()).then(|| {
                let pairs: Vec<String> = mi.value_checks.iter().map(|(c, p)| format!("{c}: {}", names.piece(p))).collect();
                format!("{{ {} }}", pairs.join(", "))
            }),
        ),
        ("key", m.analysis.get("key").filter(|v| !v.is_null()).map(Value::to_string)),
        ("ordered", is_true(&m.analysis["ordered"]).then(|| "true".into())),
        ("outer", outer),
        ("structured", (!structured.is_empty()).then(|| literal(&Value::Array(structured)))),
        ("source", Some(js_string(m.source))),
        ("sqlcommenter", m.sqlcommenter.then(|| "true".into())),
        ("nestedArrays", (m.allow_nested_arrays && m.dialect == Dialect::Postgres).then(|| "true".into())),
        ("checks", mi.checked.then(|| names.piece("checks"))),
        (
            "drivers",
            m.drivers.map(|ds| {
                let mapped: Vec<String> = ds.iter().map(|d| names.piece(d)).collect();
                format!("[{}]", mapped.join(", "))
            }),
        ),
    ];
    let written: Vec<String> = fields
        .into_iter()
        .filter_map(|(name, value)| value.map(|v| if v == name { name.to_string() } else { format!("{name}: {v}") }))
        .collect();
    if multiline {
        format!("{{\n{}}}", written.into_iter().map(|f| format!("  {f},\n")).collect::<String>())
    } else {
        format!("{{ {} }}", written.join(", "))
    }
}

/// The full text of a bundler `.sql` module (src/loader.ts, `moduleCode`).
pub(crate) fn module_code(m: &ModuleInput<'_>) -> String {
    let mi = module_imports(m);
    let define = define_fn(m.dialect);
    let mut all_pieces = vec![define.to_string()];
    all_pieces.extend(mi.pieces);
    let mut lines = vec![format!(r#"import {{ {} }} from "reylo/module";"#, all_pieces.join(", "))];
    lines.extend(mi.imports);
    lines.push(format!("export const sql = {};", js_string(&compiled_text(m.analysis))));
    lines.push(format!("export const raw = {};", js_string(m.raw)));
    lines.push(format!("export const params = {};", json!(m.params)));
    let names = DefinitionNames { raw: "raw".into(), sql: "sql".into(), params: "params".into(), piece_prefix: "" };
    lines.push(format!("export default /* @__PURE__ */ {define}({});", module_definition(m, &names, false)));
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
    let drivers: Option<Vec<String>> = input_val
        .get("drivers")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(|v| v.as_str().map(String::from)).collect());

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
        drivers: drivers.as_deref(),
    };
    let mi = module_imports(&m);
    let code = module_code(&m);
    json!({
        "status": "emitted",
        "code": code,
        "imports": mi.imports,
        "libraries": mi.libraries,
        "pieces": mi.pieces,
        "checked": mi.checked,
        "coded": mi.coded,
        "typed": mi.typed,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plans_and_types_every_union_in_json_union_plans_json_as_src_render_ts_does() {
        let cases: Vec<Value> = serde_json::from_str(include_str!("../../../tests/json-union-plans.json")).expect("valid cases");
        assert!(!cases.is_empty());
        for case in &cases {
            let name = case["name"].as_str().unwrap();
            let dialect: Dialect = serde_json::from_value(case["dialect"].clone()).expect(name);
            let decimal = json_decimal(dialect, &case["codecs"]);
            assert_eq!(json_numbers(&case["type"], dialect, decimal.as_deref()).unwrap_or(Value::Null), case["plan"], "{name}");
            assert_eq!(crate::typescript::render_type(&case["type"], dialect, &case["codecs"]), case["ts"].as_str().unwrap(), "{name}");
        }
    }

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
