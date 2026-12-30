//! `reylo analyze --format typescript`: each statement's TypeScript types, its parameters and what
//! `.run()` resolves to, as the type check declares them for an imported query. A port of the
//! content mapper's renderer, which the binary carries so that an install with no Node prints them
//! too: `src/render.ts` (the type of each descriptor), `columnKind` and `kindType` in
//! `src/values.ts` (the one value `.run()` returns for each), the project file's `js.codecs` from
//! `src/codecs.ts`, `src/module-types.ts` (the Params and Row types) and `src/type-format.ts` (the
//! layout, and the cardinality applied). It reads the analysis as JSON, as the content mapper reads
//! it, and `tests/analyze-typescript.test.ts` holds its output to theirs.

use crate::ts_module::{self, is_codec_leaf, is_decimal_leaf, json_numbers, parts_of, schema_numbers, Reads};
use regex::Regex;
use reylo_engine_core::config;
use reylo_engine_core::dialect::Dialect;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

/// The column the types are laid out within.
pub const WIDTH: usize = 80;

/// The statement's `Params` and the type `.run()` resolves to, each laid out within [`WIDTH`]
/// columns, as `reylo play` shows them (src/play-result.ts); `None` for parameters where it takes none.
pub struct Printed {
    pub params: Option<String>,
    pub returns: String,
}

impl Printed {
    /// What a statement the engine could not analyze declares.
    pub fn unknown() -> Printed {
        Printed { params: Some("unknown".into()), returns: "unknown".into() }
    }

    /// The declarations, a line each or more, each ending in a newline.
    pub fn text(&self) -> String {
        let mut out = String::new();
        if let Some(params) = &self.params {
            out.push_str(&format!("type Params = {params};\n"));
        }
        out.push_str(&format!("type Returns = {};\n", self.returns));
        match id_declaration(&strip_comments(&out, true)) {
            Some(id) => format!("{id}\n{out}"),
            None => out,
        }
    }
}

/// The project settings shared by printed and generated TypeScript.
pub(crate) struct TypeOptions {
    pub(crate) codecs: Value,
    pub(crate) allow_nested_arrays: bool,
    brand_ids: bool,
}

impl TypeOptions {
    pub(crate) fn new(config: &config::Project) -> Self {
        Self {
            codecs: serde_json::to_value(&config.js.codecs).unwrap_or(Value::Null),
            allow_nested_arrays: config.allow_nested_arrays.unwrap_or(false),
            brand_ids: config.js.brand_ids.unwrap_or(true),
        }
    }

    fn with_identity(&self, slot: &Value, ty: String) -> String {
        match slot.get("identity").and_then(Value::as_str) {
            Some(key) if self.brand_ids => id_type(&ty, key),
            _ => ty,
        }
    }

    /// In `key = any(:ids)` the key identifies the elements, not the array (src/module-types.ts, `paramSlotType`).
    fn param_slot_type(&self, q: &Value, dialect: Dialect, members: Option<&Value>) -> String {
        if dialect == Dialect::Postgres && kind(&q["type"]) == "array" {
            let key = q.get("identity").and_then(Value::as_str).filter(|_| self.brand_ids);
            return param_type(&q["type"], dialect, false, members, &self.codecs, key);
        }
        self.with_identity(q, render_param_type(&q["type"], dialect, false, members, &self.codecs))
    }
}

/// A statement's types from its analysis (core's `Analysis` as JSON).
pub fn printed(analysis: &Value, dialect: Dialect, config: &config::Project) -> Printed {
    let types = module_types(analysis, dialect, &TypeOptions::new(config));
    Printed {
        params: (types.params != NO_PARAMS).then(|| format_type(&types.params, WIDTH)),
        returns: format_type(&if types.analyzed { result_type(&types.row, &types.cardinality) } else { "unknown".to_string() }, WIDTH),
    }
}

// ---------------------------------------------------------------------------------------------
// The descriptor's parts (src/engine-type.ts).

/// A literal as the enum of its one value, by which every reader reads it (src/engine-type.ts, `asList`).
fn as_list(t: &Value) -> Value {
    let mut list = t.clone();
    if let Some(m) = list.as_object_mut() {
        let mut one = json!({ "value": m.remove("value").unwrap_or(Value::Null) });
        if let Some(name) = m.remove("name") {
            one["name"] = name;
        }
        m.insert("kind".into(), json!("enum"));
        m.insert("values".into(), json!([one]));
    }
    list
}

pub(crate) fn kind(t: &Value) -> &str {
    t["kind"].as_str().unwrap_or_default()
}

pub(crate) fn label(t: &Value) -> Option<&str> {
    t.get("label").and_then(Value::as_str)
}

pub(crate) fn is_true(v: &Value) -> bool {
    v.as_bool() == Some(true)
}

/// A JavaScript value's truth: present, and neither false, null, 0 nor "".
fn truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64() != Some(0.0),
        Some(Value::String(s)) => !s.is_empty(),
        Some(_) => true,
    }
}

pub(crate) fn items(v: &Value) -> &[Value] {
    v.as_array().map(Vec::as_slice).unwrap_or_default()
}

static BARE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?:^|\.)("(?:[^"]|"")*"|[^."]*)$"#).unwrap());

/// A type's name without the schema that qualifies it: `vector` of `public.vector`, `"Odd"` of `app."Odd"` unquoted.
pub(crate) fn bare_name(t: &Value) -> String {
    let name = label(t).unwrap_or_default();
    let last = BARE.captures(name).and_then(|c| c.get(1)).map_or(name, |m| m.as_str());
    if last.starts_with('"') && last.len() >= 2 {
        last[1..last.len() - 1].replace("\"\"", "\"")
    } else {
        last.to_string()
    }
}

/// Whether a type is a MySQL `SET`.
pub(crate) fn is_mysql_set(t: &Value) -> bool {
    kind(t) == "array" && is_true(&t["distinct"]) && label(t) == Some("set")
}

/// A type with each domain it names written as the base type the domain is made from.
pub(crate) fn with_bases(t: &Value, domains: &Map<String, Value>) -> Value {
    let mut t = t.clone();
    if let Some(base) = label(&t).and_then(|l| domains.get(l)).cloned() {
        t["label"] = base;
    }
    let slot = |s: &mut Value| {
        if s.get("type").is_some() {
            s["type"] = with_bases(&s["type"], domains);
        }
    };
    let each = |list: &mut Value, f: &dyn Fn(&mut Value)| {
        if let Some(items) = list.as_array_mut() {
            items.iter_mut().for_each(f);
        }
    };
    match kind(&t).to_string().as_str() {
        "enum" | "literal" => t["type"] = with_bases(&t["type"], domains),
        "array" => slot(&mut t["element"]),
        "struct" => {
            each(&mut t["fields"], &slot);
            if t.get("extra").is_some() {
                slot(&mut t["extra"]);
            }
        }
        "table" => each(&mut t["columns"], &slot),
        "tuple" => {
            each(&mut t["elements"], &slot);
            if t.get("optional_elements").is_some() {
                each(&mut t["optional_elements"], &slot);
            }
            if t.get("rest").is_some() {
                slot(&mut t["rest"]);
            }
        }
        "union" | "intersection" => each(&mut t["members"], &|m| *m = with_bases(m, domains)),
        "tagged_union" => each(&mut t["alternatives"], &slot),
        "map" => {
            slot(&mut t["key"]);
            slot(&mut t["value"]);
        }
        "range" | "multirange" => t["subtype"] = with_bases(&t["subtype"], domains),
        _ => {}
    }
    t
}

/// An analysis's parameters and columns with each domain its types name written as its base type (src/engine-type.ts, `analysisWithBases`).
pub(crate) fn analysis_with_bases(written: &Value) -> Value {
    let Some(domains) = written.get("domains").and_then(Value::as_object) else { return written.clone() };
    if domains.is_empty() {
        return written.clone();
    }
    let mut out = written.clone();
    if let Some(params) = out.get_mut("params").and_then(Value::as_array_mut) {
        for p in params {
            p["type"] = with_bases(&p["type"], domains);
        }
    }
    if let Some(columns) = out.get_mut("columns").and_then(Value::as_array_mut) {
        for c in columns {
            c["type"] = with_bases(&c["type"], domains);
        }
    }
    out
}

/// The analysis with each Postgres array marked to nest (src/engine-type.ts, `analysisWithNestedArrays`).
pub(crate) fn analysis_with_nested_arrays(analysis: &Value) -> Value {
    let mut out = analysis.clone();
    if let Some(columns) = out.get_mut("columns").and_then(Value::as_array_mut) {
        for c in columns {
            c["type"] = mark_nesting(&c["type"], false);
        }
    }
    if let Some(params) = out.get_mut("params").and_then(Value::as_array_mut) {
        for p in params {
            p["type"] = mark_nesting(&p["type"], true);
        }
    }
    out
}

/// The key that marks an array the project lets nest at any depth, which no descriptor holds.
const NESTS: &str = "\u{0}nests";

pub(crate) fn nests_any_deep(t: &Value) -> bool {
    t.get(NESTS).is_some()
}

pub(crate) fn schema_nests(m: &Map<String, Value>) -> bool {
    m.get(NESTS).is_some()
}

/// A Postgres array type, by its name, at its innermost level: its element is no Postgres array
/// type, though it may be one the format structures as an array (`bit`, `vector`, `lseg`), or it is
/// an array of whole arrays.
fn postgres_array(t: &Value) -> bool {
    let named = |t: &Value| kind(t) == "array" && bare_name(t).starts_with('_');
    named(t) && (!named(&t["element"]["type"]) || holds_whole_arrays(t))
}

/// Whether a Postgres array's elements are each a whole array of their own, as an array of a
/// domain over an array type is (src/engine-type.ts, `holdsWholeArrays`).
pub(crate) fn holds_whole_arrays(t: &Value) -> bool {
    let named = |t: &Value| kind(t) == "array" && bare_name(t).starts_with('_');
    named(t) && named(&t["element"]["type"]) && label(&t["element"]["type"]) != label(t)
}

/// The type with each Postgres array marked to nest; an array of JSON never nests, and a parameter's
/// array of whole arrays keeps one level outside them, which it writes each element of whole (src/engine-type.ts, `markNesting`).
pub(crate) fn mark_nesting(t: &Value, parameter: bool) -> Value {
    let mut out = t.clone();
    match kind(t) {
        "array" => {
            out["element"]["type"] = mark_nesting(&t["element"]["type"], parameter);
            if postgres_array(t) && !matches!(kind(&t["element"]["type"]), "json" | "never") && !(parameter && holds_whole_arrays(t)) {
                out[NESTS] = Value::Bool(true);
            }
        }
        "struct" => {
            if let Some(fields) = out["fields"].as_array_mut() {
                for f in fields {
                    f["type"] = mark_nesting(&f["type"], parameter);
                }
            }
        }
        // A document a statement builds holds its Postgres arrays as the statement's columns do; a
        // parameter's JSON is the caller's.
        "json" if t.get("schema").is_some() && !parameter => out["schema"] = mark_schema_nesting(&t["schema"]),
        _ => {}
    }
    out
}

/// Whether a JSON Schema admits no value (`false`, `{"not": {}}`, `{"not": true}`, or an `anyOf` of them).
pub(crate) fn is_false_schema(schema: &Value) -> bool {
    match schema {
        Value::Bool(false) => true,
        Value::Object(m) => {
            m.get("not").is_some_and(|n| *n == Value::Bool(true) || n.as_object().is_some_and(Map::is_empty))
                || m.get("anyOf").and_then(Value::as_array).is_some_and(|xs| xs.iter().all(is_false_schema))
        }
        _ => false,
    }
}

/// Whether a JSON Schema admits an array at its top, which an array of its items may then hold
/// (src/engine-type.ts, `admitsArray`).
pub(crate) fn admits_array(schema: &Value) -> bool {
    if is_false_schema(schema) {
        return false;
    }
    match schema {
        Value::Bool(b) => *b,
        Value::Object(m) => {
            if let Some(any_of) = m.get("anyOf").and_then(Value::as_array) {
                return any_of.iter().any(admits_array);
            }
            if let Some(values) = m.get("enum").and_then(Value::as_array) {
                return values.iter().any(Value::is_array);
            }
            let kinds = kinds_of(m);
            kinds.is_empty() || kinds.iter().any(|k| k == "array")
        }
        _ => true,
    }
}

/// A document's JSON Schema with each array whose items hold no array marked to nest, as a
/// Postgres array Postgres wrote there may (src/engine-type.ts, `markSchemaNesting`).
fn mark_schema_nesting(schema: &Value) -> Value {
    let Some(m) = schema.as_object() else { return schema.clone() };
    let mut out = m.clone();
    if let Some(properties) = m.get("properties").and_then(Value::as_object) {
        out.insert("properties".into(), Value::Object(properties.iter().map(|(k, s)| (k.clone(), mark_schema_nesting(s))).collect()));
    }
    for key in ["items", "additionalProperties", "not"] {
        if let Some(s) = m.get(key) {
            out.insert(key.into(), mark_schema_nesting(s));
        }
    }
    for key in ["anyOf", "allOf", "oneOf", "prefixItems"] {
        if let Some(list) = m.get(key).and_then(Value::as_array) {
            out.insert(key.into(), Value::Array(list.iter().map(mark_schema_nesting).collect()));
        }
    }
    if kinds_of(m).iter().any(|k| k == "array") && !m.contains_key("prefixItems") && m.get("items").is_some_and(|items| !is_false_schema(items) && !admits_array(items)) {
        out.insert(NESTS.into(), Value::Bool(true));
    }
    Value::Object(out)
}

// ---------------------------------------------------------------------------------------------
// The value `.run()` returns for each type (src/values.ts).

const POINT: &str = "{ x: number; y: number }";

/// The TypeScript type of each scalar kind.
fn ts_type(kind: &str) -> Option<String> {
    Some(match kind {
        "bool" => "boolean".into(),
        "int" | "float" => "number".into(),
        "int8" => "bigint".into(),
        "decimal" | "money" | "text" | "date" | "timestamp" | "timestamptz" | "interval" | "enum" => "string".into(),
        "json" => JSON_TYPE.into(),
        "bytes" => "Uint8Array".into(),
        "vector" => "number[]".into(),
        "hstore" => "Record<string, string | null>".into(),
        "point" => POINT.into(),
        "line" => "{ a: number; b: number; c: number }".into(),
        "lseg" | "polygon" => format!("{POINT}[]"),
        "box" => format!("{{ high: {POINT}; low: {POINT} }}"),
        "path" => format!("{{ closed: boolean; points: {POINT}[] }}"),
        "circle" => format!("{{ center: {POINT}; radius: number }}"),
        "set" => "Set<string>".into(),
        "geometry" | "unknown" => "unknown".into(),
        _ => return None,
    })
}

/// Whether a SQLite declared type names a 64-bit integer.
fn sqlite_wide(declared: &str) -> bool {
    let base = declared.split('(').next().unwrap_or_default().trim().to_lowercase().split_whitespace().collect::<Vec<_>>().join(" ");
    base == "bigint" || base == "int8" || base == "unsigned big int"
}

/// SQLite's affinity of a declared type, by its five rules.
fn sqlite_affinity(declared: &str) -> &'static str {
    let d = declared.to_uppercase();
    if d.contains("INT") {
        "integer"
    } else if d.contains("CHAR") || d.contains("CLOB") || d.contains("TEXT") {
        "text"
    } else if d.contains("BLOB") || d.is_empty() {
        "blob"
    } else if d.contains("REAL") || d.contains("FLOA") || d.contains("DOUB") {
        "real"
    } else {
        "numeric"
    }
}

static BOOLEAN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^bool(ean)?$").unwrap());

fn sqlite_declared_kind(declared: &str) -> String {
    let d = declared.trim();
    if BOOLEAN.is_match(d) {
        return "bool".into();
    }
    match sqlite_affinity(d) {
        "integer" => if sqlite_wide(d) { "int8" } else { "int" }.into(),
        "real" => "float".into(),
        "text" => "text".into(),
        "blob" => "bytes".into(),
        _ => "int|float|text".into(),
    }
}

const GEOMETRIC: [&str; 7] = ["point", "line", "lseg", "box", "path", "polygon", "circle"];

pub(crate) fn geometric(t: &Value) -> Option<&str> {
    label(t).filter(|l| GEOMETRIC.contains(l))
}

pub(crate) fn is_row_kind(kind: &str) -> bool {
    kind.starts_with('(')
}

pub(crate) fn delimiter_of(element: &Value) -> Option<&'static str> {
    if geometric(element) == Some("box") {
        return Some(";");
    }
    (kind(element) == "geometry" && matches!(bare_name(element).as_str(), "geometry" | "geography")).then_some(":")
}

fn either(kinds: Vec<String>) -> String {
    let mut parts: Vec<String> = Vec::new();
    for part in kinds.iter().flat_map(|k| k.split('|')) {
        if !parts.iter().any(|p| p == part) {
            parts.push(part.to_string());
        }
    }
    if parts.iter().any(|p| p == "int8") && !parts.iter().any(|p| p == "float") {
        parts.retain(|p| p != "int");
    }
    parts.join("|")
}

/// The kind of a value of type `t` standing in a result row (src/values.ts, `columnKind`).
pub(crate) fn column_kind(t: &Value, dialect: Dialect) -> String {
    let name = bare_name(t);
    match kind(t) {
        "boolean" => "bool".into(),
        "integer" => {
            if dialect == Dialect::Sqlite {
                return if sqlite_wide(&name) { "int8" } else { "int" }.into();
            }
            if dialect == Dialect::Mysql && name == "tinyint(1)" {
                return "bool".into();
            }
            // An integer of no stated width may be past 32 bits.
            if t["bits"].as_f64().is_none_or(|bits| bits > 32.0) { "int8" } else { "int" }.into()
        }
        "float" => "float".into(),
        "decimal" => "decimal".into(),
        "bytes" => if dialect == Dialect::Postgres && (name == "macaddr" || name == "macaddr8") { "text" } else { "bytes" }.into(),
        "array" => {
            if is_mysql_set(t) {
                return if dialect == Dialect::Mysql { "set" } else { "text" }.into();
            }
            if dialect == Dialect::Postgres {
                if name == "vector" || name == "halfvec" {
                    return "vector".into();
                }
                if name == "bit" || name == "varbit" || name == "sparsevec" {
                    return "text".into();
                }
                if let Some(shape) = geometric(t) {
                    return shape.into();
                }
                let element = &t["element"]["type"];
                if kind(element) == "opaque" && bare_name(element) == "record" {
                    return "text".into();
                }
                if holds_whole_arrays(t) {
                    let inner = column_kind(element, dialect);
                    return if inner.ends_with("[]") && delimiter_of(&element["element"]["type"]).is_none() { format!("{{{inner}}}[]") } else { "text".into() };
                }
            }
            if dialect == Dialect::Mysql && name == "bit" {
                return if t["size"]["exact"].as_f64() == Some(1.0) { "bool" } else { "bytes" }.into();
            }
            format!("{}[]", column_kind(&t["element"]["type"], dialect))
        }
        "json" => "json".into(),
        "date" => "date".into(),
        "datetime" => "timestamp".into(),
        "instant" => if dialect == Dialect::Mysql { "timestamp" } else { "timestamptz" }.into(),
        "duration" => if dialect == Dialect::Mysql { "text" } else { "interval" }.into(),
        "map" => if dialect == Dialect::Postgres && name == "hstore" { "hstore" } else { "unknown" }.into(),
        "union" => {
            // SQLite: what a declared column stores, or a number SQLite computes as an INTEGER or a REAL.
            if let (true, Some(declared)) = (dialect == Dialect::Sqlite, label(t)) {
                return sqlite_declared_kind(declared);
            }
            if dialect == Dialect::Postgres && (name == "inet" || name == "cidr") {
                return "text".into();
            }
            either(items(&t["members"]).iter().map(|m| column_kind(m, dialect)).collect())
        }
        "tagged_union" => "unknown".into(),
        "struct" => {
            if dialect != Dialect::Postgres {
                return "unknown".into();
            }
            if let Some(shape) = geometric(t) {
                return shape.into();
            }
            // Its type's name, by which the run time reads the order of its fields in the live database (src/values.ts, `rowKind`).
            let mut parts: Vec<String> = Vec::new();
            if let Some(l) = label(t) {
                parts.push(js_string(l));
            }
            for f in items(&t["fields"]).iter().filter(|f| f.get("name").is_some()) {
                let kind = column_kind(&f["type"], dialect);
                let delim = if self::kind(&f["type"]) == "array" && kind.ends_with("[]") { delimiter_of(&f["type"]["element"]["type"]) } else { None };
                let name = f["name"].clone();
                parts.push(
                    Value::Array(match delim {
                        None => vec![name, Value::String(kind)],
                        Some(d) => vec![name, Value::String(kind), Value::String(d.into())],
                    })
                    .to_string(),
                );
            }
            format!("({})", parts.join(","))
        }
        "string" => "text".into(),
        "literal" => column_kind(&as_list(t), dialect),
        "enum" => {
            let labels = items(&t["values"]);
            if dialect == Dialect::Mysql && name == "enum" && kind(&t["type"]) == "string" && !labels.iter().any(|v| v["value"].as_str() == Some("")) {
                "enum".into()
            } else {
                column_kind(&t["type"], dialect)
            }
        }
        k @ ("range" | "multirange") => {
            if dialect == Dialect::Postgres {
                format!("{k}:{}", column_kind(&t["subtype"], dialect))
            } else {
                "text".into()
            }
        }
        "geometry" => match dialect {
            Dialect::Postgres => "text".into(),
            Dialect::Mysql => "geometry".into(),
            Dialect::Sqlite | Dialect::Sqlserver | Dialect::Clickhouse => "unknown".into(),
        },
        "opaque" => {
            if dialect == Dialect::Postgres && name == "money" {
                return "money".into();
            }
            if dialect == Dialect::Postgres { "text" } else { "unknown" }.into()
        }
        "unknown" | "tuple" | "table" | "intersection" | "null" | "never" => "unknown".into(),
        _ => "text".into(),
    }
}

/// The TypeScript type of a scalar kind, `a|b` as the union of both; `unknown` where any part is.
fn kind_type(kind: &str) -> String {
    let parts: Vec<String> = kind.split('|').map(|k| ts_type(k).unwrap_or_else(|| "unknown".into())).collect();
    if parts.iter().any(|p| p == "unknown") {
        return "unknown".into();
    }
    dedupe(parts).join(" | ")
}

fn dedupe(mut parts: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    parts.retain(|part| seen.insert(part.clone()));
    parts
}

// ---------------------------------------------------------------------------------------------
// The project file's `js.codecs` (src/codecs.ts).

fn codec_type_of(codec: &str) -> &'static str {
    match codec {
        "decimal:number" => "number",
        "decimal:decimal.js" => r#"import("decimal.js").Decimal"#,
        "decimal:bignumber.js" => r#"import("reylo/module").Instance<typeof import("bignumber.js")>"#,
        "decimal:big.js" => r#"import("big.js").Big"#,
        "bytes:string" => "string",
        "date" => "Temporal.PlainDate",
        "time" => "Temporal.PlainTime",
        "datetime" => "Temporal.PlainDateTime",
        "instant" => "Temporal.Instant",
        "zoned_datetime" => "Temporal.ZonedDateTime",
        "duration" => "Temporal.Duration",
        "set:array" => "string[]",
        "vector:float32" => "Float32Array",
        "vector:float16" => "Float16Array",
        "geometry" => r#"import("geojson").Geometry & { srid: number }"#,
        "inet:ip-address" => r#"import("ip-address").Address4 | import("ip-address").Address6"#,
        _ => "unknown",
    }
}

/// Whether every value of `t` is a ClickHouse IPv4 or IPv6, a Variant of the two included.
fn is_address(t: &Value) -> bool {
    match kind(t) {
        "union" => items(&t["members"]).iter().all(is_address),
        "string" => matches!(t["format"].as_str(), Some("ipv4" | "ipv6")),
        _ => false,
    }
}

/// The family of a value of type `t` that is no array, struct, map or tagged union.
fn family(t: &Value, dialect: Dialect) -> Option<&'static str> {
    if kind(t) == "duration" {
        return Some("duration");
    }
    if kind(t) == "zoned_datetime" {
        return Some("zoned_datetime");
    }
    if dialect == Dialect::Clickhouse && is_address(t) {
        return Some("inet");
    }
    let name = bare_name(t);
    if kind(t) == "array" && (dialect == Dialect::Postgres && (name == "vector" || name == "halfvec") || dialect == Dialect::Mysql && name == "vector") {
        return Some("vector");
    }
    if dialect == Dialect::Postgres && kind(t) == "union" && (name == "inet" || name == "cidr") {
        return Some("inet");
    }
    if kind(t) == "geometry" && dialect != Dialect::Sqlite {
        return Some("geometry");
    }
    match column_kind(t, dialect).as_str() {
        "decimal" | "money" => Some("decimal"),
        "bytes" => Some("bytes"),
        "date" => Some("date"),
        "timestamp" => Some("datetime"),
        "timestamptz" => Some("instant"),
        "text" => (kind(t) == "time" && !truthy(t.get("offset"))).then_some("time"),
        "set" => Some("set"),
        _ => None,
    }
}

/// The codec a value of type `t` takes itself, where the project's codecs give its family one other than the default.
pub(crate) fn leaf_codec(t: &Value, dialect: Dialect, codecs: &Value) -> Option<String> {
    let f = family(t, dialect)?;
    let v = codecs.get(f).and_then(Value::as_str);
    match f {
        "set" => (v == Some("Array")).then(|| "set:array".into()),
        "vector" => {
            if v != Some("TypedArray") {
                return None;
            }
            let element = &t["element"]["type"];
            Some(if kind(element) == "float" && element["exponent_bits"].as_f64() == Some(5.0) { "vector:float16" } else { "vector:float32" }.into())
        }
        "decimal" => v.filter(|v| *v != "string").map(|v| format!("decimal:{v}")),
        "inet" => (v == Some("ip-address")).then(|| "inet:ip-address".into()),
        "bytes" => (v == Some("string")).then(|| "bytes:string".into()),
        f => v.filter(|v| *v != "string").map(|_| f.into()),
    }
}

/// The codec of text inside a JSON document whose schema gives it `format`, that of a column of the
/// type the format names (src/codecs.ts, `textCodec`), or for text of a type whose column gives
/// another value, the column's own reading. None where the project leaves the family a string, or the
/// format names no family.
pub(crate) fn text_codec(format: Option<&str>, dialect: Dialect, codecs: &Value) -> Option<Value> {
    if let Some(ty) = column_of(format?, dialect) {
        let (column, codec) = (column_kind(&ty, dialect), ts_module::plan_of(&ty, dialect, codecs, false));
        if column == "text" && codec.is_none() {
            return None;
        }
        let mut at = Map::new();
        at.insert("column".into(), column.into());
        at.extend(codec.map(|codec| ("codec".to_string(), codec)));
        return Some(at.into());
    }
    let family = match format? {
        // A `date-time` keeps an offset, as SQL Server's datetimeoffset does.
        "date-time" if dialect == Dialect::Sqlserver => "zoned_datetime",
        format => text_family(format)?,
    };
    codecs.get(family).and_then(Value::as_str).filter(|v| *v != "string").map(|_| family.into())
}

/// The type of the column whose text a format names, where the column's reader or a codec gives
/// another value (src/codecs.ts, `columnOf`).
fn column_of(format: &str, dialect: Dialect) -> Option<Value> {
    let bytes = || json!({ "kind": "bytes" });
    match dialect {
        Dialect::Sqlserver => (format == "byte").then(bytes),
        Dialect::Mysql => match format.strip_prefix("mysql-")? {
            "bit(1)" => Some(json!({ "kind": "array", "label": "bit", "element": { "type": { "kind": "boolean" } }, "size": { "exact": 1 } })),
            "bit" => Some(json!({ "kind": "array", "label": "bit", "element": { "type": { "kind": "boolean" } } })),
            "binary" | "varbinary" | "tinyblob" | "blob" | "mediumblob" | "longblob" => Some(bytes()),
            _ => None,
        },
        Dialect::Postgres if format == "bytea" => Some(bytes()),
        Dialect::Postgres => {
            let name = format.strip_prefix("postgres-")?;
            let vector = |bits: u8, mantissa: u8| json!({ "kind": "array", "label": name, "element": { "type": { "kind": "float", "exponent_bits": bits, "mantissa_bits": mantissa } } });
            Some(match name {
                "money" => json!({ "kind": "opaque", "label": name }),
                "inet" | "cidr" => json!({ "kind": "union", "label": name, "members": [{ "kind": "string", "format": "ipv4" }, { "kind": "string", "format": "ipv6" }] }),
                "vector" => vector(8, 23),
                "halfvec" => vector(5, 10),
                _ => {
                    let range = name.strip_suffix("range")?;
                    let (range, kind) = range.strip_suffix("multi").map_or((range, "range"), |range| (range, "multirange"));
                    let subtype = match range {
                        "int4" => json!({ "kind": "integer", "bits": 32 }),
                        "int8" => json!({ "kind": "integer", "bits": 64 }),
                        "num" => json!({ "kind": "decimal" }),
                        "ts" => json!({ "kind": "datetime" }),
                        "tstz" => json!({ "kind": "instant" }),
                        "date" => json!({ "kind": "date" }),
                        _ => return None,
                    };
                    json!({ "kind": kind, "label": name, "subtype": subtype })
                }
            })
        }
        Dialect::Sqlite | Dialect::Clickhouse => None,
    }
}

/// The family of a date's, a time's or a duration's text, by its format (src/codecs.ts, `FORMATS`).
pub(crate) fn text_family(format: &str) -> Option<&'static str> {
    Some(match format {
        "date-time" | "postgres-timestamptz" => "instant",
        "date-time-local" | "postgres-timestamp" | "mysql-timestamp" | "mysql-datetime" => "datetime",
        "date" | "postgres-date" | "mysql-date" => "date",
        "time-local" | "postgres-time" => "time",
        "duration" | "postgres-interval" | "mysql-time" => "duration",
        _ => return None,
    })
}

fn geojson_type(subtype: &str) -> Option<&'static str> {
    Some(match subtype {
        "point" => "Point",
        "linestring" => "LineString",
        "polygon" => "Polygon",
        "multipoint" => "MultiPoint",
        "multilinestring" => "MultiLineString",
        "multipolygon" => "MultiPolygon",
        "geometrycollection" => "GeometryCollection",
        _ => return None,
    })
}

static UNION_MARK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[|&]").unwrap());

/// The type a codec gives a value of `t`.
fn codec_type(codec: &str, t: &Value, member: &dyn Fn(&Value) -> String, input: bool) -> String {
    if codec == "geometry" {
        let shape = if kind(t) == "geometry" { t["subtype"].as_str().and_then(geojson_type) } else { None };
        return format!(r#"import("geojson").{} & {{ srid{}: number }}"#, shape.unwrap_or("Geometry"), if input { "?" } else { "" });
    }
    // A ClickHouse IPv4 or IPv6 is the one or the other.
    if codec == "inet:ip-address" && kind(t) == "string" {
        return format!(r#"import("ip-address").Address{}"#, if t["format"] == "ipv4" { 4 } else { 6 });
    }
    if codec == "set:array" && kind(t) == "array" && is_mysql_set(t) {
        let element = member(&t["element"]["type"]);
        return if UNION_MARK.is_match(&element) { format!("({element})[]") } else { format!("{element}[]") };
    }
    codec_type_of(codec).into()
}

// ---------------------------------------------------------------------------------------------
// The renderer (src/render.ts).

const JSON_TYPE: &str = "Json";
const JSON_INPUT_TYPE: &str = "JsonInput";
const NO_CODECS: &Value = &Value::Null;

fn or_null(t: &str) -> String {
    if t == JSON_TYPE || t == JSON_INPUT_TYPE || members_of(t).contains(&"null") {
        t.into()
    } else {
        format!("{t} | null")
    }
}

/// The members of a rendered type's outermost union, each as written: the type itself where it is
/// none. A member's own parts, and a string, hold no member (src/render.ts's `unionMembers`).
fn members_of(t: &str) -> Vec<&str> {
    let (mut members, mut depth, mut quote, mut start) = (Vec::new(), 0i32, None, 0);
    let bytes = t.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        match quote {
            Some(_) if c == b'\\' => i += 1,
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None if matches!(c, b'"' | b'\'' | b'`') => quote = Some(c),
            None if matches!(c, b'(' | b'[' | b'{' | b'<') => depth += 1,
            None if matches!(c, b')' | b']' | b'}' | b'>') => depth -= 1,
            None if depth == 0 && bytes[i..].starts_with(b" | ") => {
                members.push(&t[start..i]);
                start = i + 3;
                i += 2;
            }
            None => {}
        }
        i += 1;
    }
    members.push(&t[start..]);
    members
}

static IDENT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z_$][A-Za-z0-9_$]*$").unwrap());

fn ident(name: &str) -> String {
    if IDENT.is_match(name) {
        name.into()
    } else {
        js_string(name)
    }
}

/// A string as `JSON.stringify` writes it.
pub(crate) fn js_string(s: &str) -> String {
    Value::String(s.into()).to_string()
}

/// A JSON number as JavaScript's `String()` writes it: the shortest digits that read back as it,
/// the even ones where two are as near, which serde_json writes and Rust's own `Display` may not,
/// with an exponent past 21 places before the point or 6 after it.
fn js_number(n: &serde_json::Number) -> String {
    let text = n.to_string();
    let size = n.as_f64().unwrap_or(0.0).abs();
    if n.is_i64() || n.is_u64() {
        return text;
    }
    if size == 0.0 || (1e-6..1e21).contains(&size) {
        return reylo_engine_core::literal::canonical_number(&text).unwrap_or(text);
    }
    match text.split_once('e') {
        Some((digits, exponent)) if !exponent.starts_with(['-', '+']) => format!("{digits}e+{exponent}"),
        _ => text,
    }
}

static NESTED_ALREADY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(?:\(.*\)\[\]|NestedArray<.*>)(?:\[\])*$").unwrap());

fn range_of(bound: &str, input: bool) -> String {
    format!(r#"{{ empty: true }} | {{ lower?: {bound}; upper?: {bound}; bounds{}: "[)" | "[]" | "(]" | "()" }}"#, if input { "?" } else { "" })
}

/// The TypeScript of a value of type `t` (src/render.ts, `renderType`).
pub(crate) fn render_type(t: &Value, dialect: Dialect, codecs: &Value) -> String {
    if let Some(codec) = leaf_codec(t, dialect, codecs) {
        return codec_type(&codec, t, &|e| render_type(e, dialect, NO_CODECS), false);
    }
    match kind(t) {
        "enum" => return enum_literal(t, &render_type(&t["type"], dialect, codecs)),
        "literal" => return render_type(&as_list(t), dialect, codecs),
        "tuple" => return tuple_of(t, &|e| render_type(e, dialect, codecs)),
        "array" => {
            // A SET is a Set of its members on MySQL, and its text on another database.
            if is_mysql_set(t) {
                return if dialect == Dialect::Mysql { format!("Set<{}>", render_type(&t["element"]["type"], dialect, codecs)) } else { "string".into() };
            }
            let kind = column_kind(t, dialect);
            if !kind.ends_with("[]") {
                return kind_type(&kind);
            }
            let item = render_type(&t["element"]["type"], dialect, codecs);
            let inner = if is_true(&t["element"]["nullable"]) { or_null(&item) } else { item };
            if nests_any_deep(t) && inner != "never" {
                return format!("NestedArray<{inner}>");
            }
            return if UNION_MARK.is_match(&inner) && (members_of(&inner).len() > 1 || !NESTED_ALREADY.is_match(&inner)) { format!("({inner})[]") } else { format!("{inner}[]") };
        }
        "struct" => {
            if dialect == Dialect::Postgres || dialect == Dialect::Clickhouse {
                let fields = last_of_each_name(items(&t["fields"]));
                if fields.is_empty() {
                    return "Record<never, never>".into();
                }
                let each: Vec<String> = fields
                    .into_iter()
                    .map(|f| {
                        let ty = render_type(&f["type"], dialect, codecs);
                        format!("{}: {}", ident(f["name"].as_str().unwrap_or_default()), if is_true(&f["nullable"]) { or_null(&ty) } else { ty })
                    })
                    .collect();
                return format!("{{ {} }}", each.join("; "));
            }
        }
        // A JSON value: the JSON its schema describes, what a statement built as its database
        // writes it or what a CHECK admits, or any JSON; a value inside it whose format names a
        // decimal, a 64-bit integer, or a date or a time is the type a column of its type is.
        "json" => {
            return match t.get("schema") {
                None => JSON_TYPE.into(),
                Some(_) => {
                    let at = json_decimal(dialect, codecs);
                    schema_type(&schema_of(t), false, false, json_numbers(t, Reads { dialect, decimal: at.as_deref(), codecs, input: false }).as_ref())
                }
            };
        }
        "tagged_union" => {
            let alternatives = items(&t["alternatives"]);
            if alternatives.is_empty() {
                return "never".into();
            }
            return alternatives
                .iter()
                .map(|a| {
                    let ty = render_type(&a["type"], dialect, codecs);
                    format!("{{ tag: {}; value: {} }}", js_string(a["tag"].as_str().unwrap_or_default()), if is_true(&a["nullable"]) { or_null(&ty) } else { ty })
                })
                .collect::<Vec<_>>()
                .join(" | ");
        }
        // A ClickHouse Variant's value is its member's own, so its type is the union of its
        // members' (src/render.ts); a member of no known type leaves any value. A codec of the
        // Variant whole took it above; past that no codec reaches a member.
        "union" if dialect == Dialect::Clickhouse => {
            let members = dedupe(items(&t["members"]).iter().map(|m| render_type(m, dialect, NO_CODECS)).collect());
            return if members.iter().any(|m| m == "unknown") { "unknown".into() } else { members.join(" | ") };
        }
        k @ ("range" | "multirange") if dialect == Dialect::Postgres => {
            let range = range_of(&render_type(&t["subtype"], dialect, codecs), false);
            return if k == "range" { range } else { format!("({range})[]") };
        }
        "never" => return "never".into(),
        "unknown" => return "unknown".into(),
        _ => {}
    }
    kind_type(&column_kind(t, dialect))
}

/// A JSON type's JSON Schema in the engine's canonical form (src/engine-type.ts, `schemaOf`).
pub(crate) fn schema_of(t: &Value) -> Value {
    let mut keywords = t["schema"].as_object().cloned().unwrap_or_default();
    keywords.remove("$schema");
    if keywords.is_empty() {
        return Value::Bool(true);
    }
    if keywords.len() == 1 && keywords.get("not").and_then(Value::as_object).is_some_and(Map::is_empty) {
        return Value::Bool(false);
    }
    Value::Object(keywords)
}

/// How a decimal inside a document is read (src/values.ts, `JsonDecimal`), as a decimal column is:
/// `decimal`, its digits, or the codec `js.codecs.decimal` gives one. A SQLite decimal is a number,
/// inside a document too, and ClickHouse builds no document, so none is read there
/// (src/render.ts, `jsonDecimal`).
pub(crate) fn json_decimal(dialect: Dialect, codecs: &Value) -> Option<String> {
    if matches!(dialect, Dialect::Sqlite | Dialect::Clickhouse) {
        return None;
    }
    Some(match codecs.get("decimal").and_then(Value::as_str) {
        None | Some("string") => "decimal".into(),
        Some(v) => format!("decimal:{v}"),
    })
}

/// A type no `Json` holds, anywhere in one: a BigInt's, a Temporal value's, a library's class, or the
/// `unknown` of a signature over any; not a key of such a name (src/render.ts, `BEYOND_JSON`).
static BEYOND_JSON: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?:^|[ (<\[.])(?:bigint|unknown|Uint8Array|Float(?:16|32)Array|-?[0-9]+n)(?:$|[ ;,)>\]\[]|\?[,\]])|\bTemporal\.|import\(""#).unwrap());

/// The type of a number where a plan reads a decimal: its digits, or what the decimal's codec gives
/// (src/render.ts, `decimalType`). None where it reads none.
fn decimal_type(at: Option<&Value>) -> Option<String> {
    let at = parts_of(at?).into_iter().find_map(|at| at.as_str().filter(|at| is_decimal_leaf(at)))?;
    Some(if at == "decimal" { "string" } else { codec_type_of(at) }.into())
}

/// Whether a plan reads a number as a BigInt (src/render.ts, `readsBigInt`).
fn reads_big_int(at: Option<&Value>) -> bool {
    at.is_some_and(|at| parts_of(at).into_iter().any(|at| at == "bigint"))
}

/// The type of text a plan reads, none where it leaves it as it is (src/render.ts, `textType`).
fn text_type(at: Option<&Value>) -> Option<String> {
    parts_of(at?).into_iter().find_map(|at| match at {
        Value::String(codec) => (is_codec_leaf(codec) && !is_decimal_leaf(codec)).then(|| codec_type_of(codec).into()),
        at => Some(column_type(at["column"].as_str()?, at.get("codec"))),
    })
}

/// The type of a column's own value, by its kind and its codecs, as [`render_type`] gives the
/// column's (src/render.ts, `columnType`): a range's by its bounds', which one codec reads both.
fn column_type(column: &str, codec: Option<&Value>) -> String {
    let range = codec.map(|codec| codec.get("array").unwrap_or(codec));
    let of = range.and_then(|range| range.get("fields").map_or(Some(range), |fields| fields.get("lower"))).and_then(Value::as_str);
    let (kind, subtype) = column.split_once(':').map_or(("", column), |(kind, subtype)| (kind, subtype));
    let ty = of.map_or_else(|| kind_type(subtype), |of| codec_type_of(of).into());
    match kind {
        "range" => range_of(&ty, false),
        "multirange" => format!("({})[]", range_of(&ty, false)),
        _ => ty,
    }
}

/// What a plan reads at an array's position `i`, or past every one it lists; an array in one that
/// nests is read as it is (src/render.ts, `itemNumbers`).
fn item_numbers(at: Option<&Value>, i: Option<usize>) -> Option<Value> {
    let read = |at: &Value| (!at.is_null() && at != &Value::Bool(false)).then(|| at.clone());
    ts_module::either(parts_of(at?).into_iter().filter(|part| part.get("items").is_some()).flat_map(|part| match i.and_then(|i| items(&part["elements"]).get(i)) {
        Some(at) => [read(at), None],
        None => [read(&part["items"]), (part["deep"] == true).then(|| part.clone())],
    }))
}

/// What a plan reads under an object's `key`, or under any it doesn't name (src/render.ts, `keyNumbers`).
fn key_numbers(at: Option<&Value>, key: Option<&str>) -> Option<Value> {
    ts_module::either(parts_of(at?).into_iter().filter(|part| part.get("keys").is_some()).map(|part| {
        let of = key.and_then(|key| items(&part["keys"]).iter().find(|pair| pair[0] == key)).map(|pair| &pair[1]).or_else(|| part.get("others"))?;
        (!of.is_null()).then(|| of.clone())
    }))
}

/// The types of what one schema describes at several places, each as the plan reads it there
/// (src/render.ts, `typesAt`).
fn types_at(schema: &Value, input: bool, places: impl IntoIterator<Item = Option<Value>>) -> String {
    union(places.into_iter().map(|at| schema_type(schema, false, input, at.as_ref())).collect())
}

/// Whether a schema is a decimal's: `format: decimal` on a number, null beside it or not. One that
/// lists its values stays the JSON numbers it lists, typed as their literals, which its text may
/// write otherwise (`1.50` for `1.5`) (src/render.ts, `isDecimalSchema`).
pub(crate) fn is_decimal_schema(m: &Map<String, Value>) -> bool {
    let kinds = kinds_of(m);
    m.get("format").and_then(Value::as_str) == Some("decimal")
        && !m.contains_key("enum")
        && !m.contains_key("const")
        && kinds.iter().any(|k| k == "number")
        && kinds.iter().all(|k| k == "number" || k == "null")
}

/// The text Postgres writes inside a document for a decimal's NaN and infinities (src/values.ts, `NON_FINITE_TEXT`).
const NON_FINITE_TEXT: [&str; 3] = ["NaN", "Infinity", "-Infinity"];

/// Whether a value is that text (src/render.ts, `isNonFiniteText`).
pub(crate) fn is_non_finite_text(v: &Value) -> bool {
    v.as_str().is_some_and(|s| NON_FINITE_TEXT.contains(&s))
}

/// The TypeScript type of a JSON value the engine's canonical JSON Schema describes; as a
/// parameter's (`input`), an integer takes a BigInt too, which `.run()` writes as its digits. `at`:
/// what the run time reads at the value's place (`json_numbers`), which types the numbers and the text
/// in it. Where it reads a decimal, a number is its digits, or what `js.codecs.decimal` gives it, and so is
/// the text Postgres writes for NaN and the infinities, as a decimal column's is (src/render.ts,
/// `schemaType`).
fn schema_type(schema: &Value, beside_objects: bool, input: bool, at: Option<&Value>) -> String {
    if schema == &Value::Bool(false) {
        return "never".into();
    }
    let Some(m) = schema.as_object() else { return JSON_TYPE.into() };
    if let Some(any_of) = m.get("anyOf").and_then(Value::as_array) {
        let shared = beside_objects || object_alternatives(schema) > 1;
        return union(any_of.iter().map(|s| schema_type(s, shared, input, at)).collect());
    }
    if let Some(values) = m.get("enum").and_then(Value::as_array) {
        return union(values.iter().map(|v| literal_type(v, input, at)).collect());
    }
    if m.contains_key("not") {
        return "never".into();
    }
    // A parameter's integer, `number | bigint`, holds every number it takes.
    let all = kinds_of(m);
    let kinds: Vec<&String> = all.iter().filter(|k| !(input && k.as_str() == "number" && all.iter().any(|x| x == "integer"))).collect();
    if kinds.is_empty() {
        return JSON_TYPE.into();
    }
    union(kinds.iter().map(|k| schema_kind_type(k, m, beside_objects, input, at)).collect())
}

pub(crate) fn kinds_of(m: &Map<String, Value>) -> Vec<String> {
    match m.get("type") {
        Some(Value::String(k)) => vec![k.clone()],
        Some(Value::Array(list)) => list.iter().filter_map(Value::as_str).map(String::from).collect(),
        _ => Vec::new(),
    }
}

fn object_alternatives(schema: &Value) -> usize {
    let Some(m) = schema.as_object() else { return 0 };
    if let Some(any_of) = m.get("anyOf").and_then(Value::as_array) {
        return any_of.iter().map(object_alternatives).sum();
    }
    if let Some(values) = m.get("enum").and_then(Value::as_array) {
        return values.iter().filter(|v| v.is_object()).count();
    }
    usize::from(kinds_of(m).iter().any(|k| k == "object"))
}

fn schema_kind_type(kind: &str, m: &Map<String, Value>, beside_objects: bool, input: bool, at: Option<&Value>) -> String {
    match kind {
        "string" => text_type(at).unwrap_or_else(|| "string".into()),
        "integer" if input => "number | bigint".into(),
        "number" if input => "number".into(),
        "integer" | "number" => decimal_type(at).unwrap_or_else(|| if reads_big_int(at) { "bigint" } else { "number" }.into()),
        "boolean" => "boolean".into(),
        "null" => "null".into(),
        "array" => {
            let prefix: Vec<String> = m.get("prefixItems").and_then(Value::as_array).map(|p| p.iter().enumerate().map(|(i, s)| schema_type(s, false, input, item_numbers(at, Some(i)).as_ref())).collect()).unwrap_or_default();
            // The items past this array's own positions stand at those another array names, and past them.
            let named = at.map_or(0, |at| parts_of(at).into_iter().map(|part| items(&part["elements"]).len()).max().unwrap_or(0));
            let past = || (prefix.len()..named).map(Some).chain([None]).map(|i| item_numbers(at, i));
            let rest = m.get("items").map_or_else(|| JSON_TYPE.to_string(), |s| types_at(s, input, past()));
            if prefix.is_empty() && rest == "never" {
                return "[]".into();
            }
            if prefix.is_empty() && m.contains_key(NESTS) {
                return format!("NestedArray<{rest}>");
            }
            if prefix.is_empty() {
                return format!("{}[]", grouped(&rest));
            }
            let min = m.get("minItems").and_then(Value::as_f64).unwrap_or(0.0);
            let mut items: Vec<String> = prefix.iter().enumerate().map(|(i, item)| if (i as f64) < min { item.clone() } else { format!("{}?", grouped(item)) }).collect();
            if rest != "never" {
                items.push(format!("...{}[]", grouped(&rest)));
            }
            format!("[{}]", items.join(", "))
        }
        "object" => {
            let empty = Map::new();
            let properties = m.get("properties").and_then(Value::as_object).unwrap_or(&empty);
            let required = m.get("required").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
            let mut fields: Vec<String> = js_entries(properties).into_iter().map(|(key, value)| format!("{}{}: {}", ident(key), if required.iter().any(|r| r.as_str() == Some(key)) { "" } else { "?" }, schema_type(value, false, input, key_numbers(at, Some(key)).as_ref()))).collect();
            let additional = m.get("additionalProperties");
            // A key this object doesn't name may be one another names.
            let named = at.map(parts_of).unwrap_or_default().into_iter().flat_map(|part| items(&part["keys"])).filter_map(|pair| pair[0].as_str()).filter(|key| !properties.contains_key(*key));
            let rest = match additional {
                None | Some(Value::Bool(false)) => "never".to_string(),
                Some(s) => types_at(s, input, named.map(Some).chain([None]).map(|key| key_numbers(at, key))),
            };
            let open = additional.is_none() || rest == JSON_TYPE;
            let signature = if fields.is_empty() { rest != "never" } else { (rest != "never" && rest != JSON_TYPE) || (open && beside_objects) };
            if signature {
                // A field may hold what `Json` doesn't, a parameter's BigInt or a codec's Decimal, so a signature beside one is `unknown`.
                let of = if fields.is_empty() { rest.clone() } else if fields.iter().chain([&rest]).any(|f| BEYOND_JSON.is_match(f)) { "unknown".to_string() } else { format!("{JSON_TYPE} | undefined") };
                fields.push(format!("[key: string]: {of}"));
            }
            if !fields.is_empty() {
                return format!("{{ {} }}", fields.join("; "));
            }
            if additional.is_none() { format!("Record<string, {JSON_TYPE}>") } else { "Record<never, never>".into() }
        }
        _ => JSON_TYPE.into(),
    }
}

/// An object's entries in the order JavaScript's `Object.entries` gives them: each key that is an
/// array index (a canonical integer below 2^32 - 1) first, ascending, then the rest as written.
pub(crate) fn js_entries(map: &Map<String, Value>) -> Vec<(&String, &Value)> {
    let index = |key: &str| key.parse::<u32>().ok().filter(|n| *n != u32::MAX && n.to_string() == key);
    let mut entries: Vec<(&String, &Value)> = map.iter().filter(|(k, _)| index(k).is_some()).collect();
    entries.sort_by_key(|(k, _)| index(k));
    entries.extend(map.iter().filter(|(k, _)| index(k).is_none()));
    entries
}

/// The TypeScript literal type of one JSON value, or where the plan reads a decimal there or gives
/// text a codec, that of one. A parameter (`input`) that is an integer's takes the number too
/// (src/render.ts, `literalType`).
fn literal_type(v: &Value, input: bool, at: Option<&Value>) -> String {
    let decimal = || if v.is_number() || is_non_finite_text(v) { decimal_type(at) } else { None };
    match v {
        Value::Null => "null".into(),
        Value::String(s) => decimal().or_else(|| text_type(at)).unwrap_or_else(|| js_string(s)),
        Value::Number(n) if decimal_type(at).is_none() && reads_big_int(at) => match n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)).filter(|n| n.unsigned_abs() < 1 << 53) {
            Some(whole) if input => format!("{} | {whole}n", js_number(n)),
            Some(whole) => format!("{whole}n"),
            None => if input { "number | bigint" } else { "bigint" }.into(),
        },
        Value::Number(n) => decimal().unwrap_or_else(|| js_number(n)),
        Value::Bool(b) => b.to_string(),
        Value::Array(items) => format!("[{}]", items.iter().enumerate().map(|(i, x)| literal_type(x, input, item_numbers(at, Some(i)).as_ref())).collect::<Vec<_>>().join(", ")),
        Value::Object(map) if map.is_empty() => "Record<never, never>".into(),
        Value::Object(map) => format!("{{ {} }}", js_entries(map).into_iter().map(|(k, x)| format!("{}: {}", ident(k), literal_type(x, input, key_numbers(at, Some(k)).as_ref()))).collect::<Vec<_>>().join("; ")),
    }
}

/// Whether a type is literals of `primitive` alone: `"a"` of `string`, `1 | 2` of `number`, `1n` of `bigint`, `true` of `boolean`.
fn literal_of(part: &str, primitive: &str) -> bool {
    part.split(" | ").all(|p| match primitive {
        "string" => serde_json::from_str::<String>(p).is_ok(),
        "number" => serde_json::from_str::<serde_json::Number>(p).is_ok(),
        "bigint" => p.strip_suffix('n').is_some_and(|p| serde_json::from_str::<serde_json::Number>(p).is_ok()),
        "boolean" => p == "true" || p == "false",
        _ => false,
    })
}

/// A union of JSON types: `Json` absorbs the rest, a primitive its literals (`string` takes the
/// `"infinity"` Postgres writes beside a date's text), and `never` adds nothing.
fn union(parts: Vec<String>) -> String {
    // Each member once, where a part is a union itself: a member an earlier part has is left out.
    let mut seen: HashSet<&str> = HashSet::new();
    let mut kept: Vec<String> = Vec::new();
    for part in &parts {
        let fresh: Vec<&str> = members_of(part).into_iter().filter(|member| !seen.contains(member)).collect();
        seen.extend(&fresh);
        if !fresh.is_empty() {
            kept.push(fresh.join(" | "));
        }
    }
    if kept.iter().any(|p| p == JSON_TYPE) {
        return JSON_TYPE.into();
    }
    let primitives: Vec<&str> = ["string", "number", "bigint", "boolean"].into_iter().filter(|primitive| kept.iter().any(|k| k == primitive)).collect();
    let absorbed = |p: &str| primitives.iter().any(|primitive| literal_of(p, primitive));
    let real: Vec<String> = kept.iter().filter(|p| *p != "never" && !absorbed(p)).cloned().collect();
    if real.is_empty() {
        "never".into()
    } else {
        real.join(" | ")
    }
}

/// An enum's values as TypeScript's literal types, where its base renders as the primitive they are values of.
fn enum_literal(t: &Value, base: &str) -> String {
    let values: Vec<&str> = items(&t["values"]).iter().map(|v| v["value"].as_str().unwrap_or_default()).collect();
    match (kind(&t["type"]), base) {
        ("boolean", "boolean") | ("integer", "number") | ("float", "number") => values.join(" | "),
        ("integer", "bigint") => values.iter().map(|v| format!("{v}n")).collect::<Vec<_>>().join(" | "),
        ("string", "string") => values.iter().map(|v| js_string(v)).collect::<Vec<_>>().join(" | "),
        _ => base.into(),
    }
}

/// A tuple's TypeScript: its elements, then its optional ones with `?`, then its rest.
fn tuple_of(t: &Value, render: &dyn Fn(&Value) -> String) -> String {
    let slot = |s: &Value| {
        let ty = render(&s["type"]);
        if is_true(&s["nullable"]) {
            or_null(&ty)
        } else {
            ty
        }
    };
    let mut parts: Vec<String> = items(&t["elements"]).iter().map(slot).collect();
    parts.extend(items(&t["optional_elements"]).iter().map(|s| format!("{}?", grouped(&slot(s)))));
    if let Some(rest) = t.get("rest") {
        parts.push(format!("...{}[]", grouped(&slot(rest))));
    }
    format!("[{}]", parts.join(", "))
}

/// A type in parentheses where it is a union at its own top level.
fn grouped(ts: &str) -> String {
    let mut depth = 0i32;
    let mut quoted = false;
    let mut chars = ts.chars();
    while let Some(c) = chars.next() {
        if quoted {
            if c == '\\' {
                chars.next();
            } else if c == '"' {
                quoted = false;
            }
        } else if c == '"' {
            quoted = true;
        } else if "{([<".contains(c) {
            depth += 1;
        } else if "})]>".contains(c) {
            depth -= 1;
        } else if c == '|' && depth == 0 {
            return format!("({ts})");
        }
    }
    ts.into()
}

/// The last of each name, as an object keeps the last of two keys of one name. A pattern field,
/// which names no key, is left out, as `namedFields` leaves it out in src/engine-type.ts.
pub(crate) fn last_of_each_name<'a>(items: impl IntoIterator<Item = &'a Value>) -> Vec<&'a Value> {
    let items: Vec<&Value> = items.into_iter().filter(|item| item.get("name").is_some()).collect();
    let last: HashMap<String, usize> = items.iter().enumerate().map(|(i, item)| (item["name"].to_string(), i)).collect();
    items.iter().enumerate().filter(|(i, item)| last[&item["name"].to_string()] == *i).map(|(_, item)| *item).collect()
}

/// The type a parameter accepts (src/render.ts, `renderParamType`).
fn render_param_type(t: &Value, dialect: Dialect, in_row: bool, members: Option<&Value>, codecs: &Value) -> String {
    param_type(t, dialect, in_row, members, codecs, None)
}

fn param_type(t: &Value, dialect: Dialect, in_row: bool, members: Option<&Value>, codecs: &Value, element_key: Option<&str>) -> String {
    if let Some(codec) = leaf_codec(t, dialect, codecs) {
        return codec_type(&codec, t, &|e| render_param_type(e, dialect, true, None, NO_CODECS), true);
    }
    let kind = column_kind(t, dialect);
    // A ClickHouse parameter's type says all of it: whether an array's elements or a tuple's may be
    // NULL, and a tuple's names. A wide integer takes a BigInt, or a number that is whole.
    if dialect == Dialect::Clickhouse {
        let slot = |s: &Value| {
            let ty = render_param_type(&s["type"], dialect, false, None, codecs);
            if is_true(&s["nullable"]) {
                or_null(&ty)
            } else {
                ty
            }
        };
        match self::kind(t) {
            "array" => return format!("{}[]", grouped(&slot(&t["element"]))),
            "struct" => {
                let fields = last_of_each_name(items(&t["fields"]));
                if fields.is_empty() {
                    return "Record<never, never>".into();
                }
                let each: Vec<String> = fields.into_iter().map(|f| format!("{}: {}", ident(f["name"].as_str().unwrap_or_default()), slot(f))).collect();
                return format!("{{ {} }}", each.join("; "));
            }
            "tuple" => return format!("[{}]", items(&t["elements"]).iter().map(slot).collect::<Vec<_>>().join(", ")),
            _ => {}
        }
        if kind == "int8" {
            return "number | bigint".into();
        }
    }
    if self::kind(t) == "json" {
        return match t.get("schema") {
            None => JSON_INPUT_TYPE.into(),
            Some(_) => {
                let schema = schema_of(t);
                schema_type(&schema, false, true, schema_numbers(&schema, Reads { dialect, decimal: None, codecs, input: true }).as_ref())
            }
        };
    }
    if members.is_some() {
        let record = match self::kind(t) {
            "struct" => Some(t),
            "array" if self::kind(&t["element"]["type"]) == "struct" => Some(&t["element"]["type"]),
            _ => None,
        };
        if let Some(record) = record {
            let fields: Vec<String> = items(&record["fields"])
                .iter()
                .filter(|f| f.get("name").is_some())
                .map(|f| {
                    // A JSON array inside a member is read as one more dimension, so a jsonb[] member's element is any JSON but an array (src/rows.ts).
                    let json_array = dialect == Dialect::Postgres && column_kind(&f["type"], dialect) == "json[]" && self::kind(&f["type"]["element"]["type"]) == "json";
                    let ty = if json_array { format!("(Exclude<{}, readonly unknown[]> | null)[]", render_param_type(&f["type"]["element"]["type"], dialect, true, None, codecs)) } else { render_param_type(&f["type"], dialect, true, None, codecs) };
                    format!("{}{}: {}", ident(f["name"].as_str().unwrap_or_default()), if is_true(&f["optional"]) { "?" } else { "" }, if is_true(&f["nullable"]) { or_null(&ty) } else { ty })
                })
                .collect();
            let row = if fields.is_empty() { "Record<never, never>".to_string() } else { format!("{{ {} }}", fields.join("; ")) };
            return if self::kind(t) == "struct" { row } else { format!("readonly {row}[]") };
        }
    }
    if dialect == Dialect::Postgres && matches!(self::kind(t), "range" | "multirange") {
        let range = range_of(&render_param_type(&t["subtype"], dialect, false, None, codecs), true);
        return if self::kind(t) == "range" { range } else { format!("({range})[]") };
    }
    if dialect == Dialect::Postgres && self::kind(t) == "struct" && members.is_none() && kind != "text" {
        if !is_row_kind(&kind) {
            return render_type(t, dialect, codecs);
        }
        let fields = last_of_each_name(items(&t["fields"]));
        if fields.is_empty() {
            return "Record<never, never>".into();
        }
        let each: Vec<String> = fields
            .into_iter()
            .map(|f| {
                let ty = render_param_type(&f["type"], dialect, true, None, codecs);
                format!("{}{}: {}", ident(f["name"].as_str().unwrap_or_default()), if is_true(&f["optional"]) { "?" } else { "" }, if is_true(&f["nullable"]) { or_null(&ty) } else { ty })
            })
            .collect();
        return format!("{{ {} }}", each.join("; "));
    }
    if dialect != Dialect::Sqlite {
        if kind == "int8" {
            return "number | bigint | string".into();
        }
        if kind.split('|').all(|part| matches!(part, "timestamp" | "timestamptz" | "date")) {
            return "string".into();
        }
    }
    if dialect == Dialect::Sqlite {
        match kind.as_str() {
            "int" => return "number".into(),
            "int8" => return "number | bigint".into(),
            "int|float|text" => return "number | string | boolean".into(),
            "bool" if !in_row => return "number | string | boolean".into(),
            "bool" => return "boolean | number".into(),
            _ => {}
        }
    }
    if dialect == Dialect::Mysql && kind == "bool" && self::kind(t) != "boolean" {
        return "boolean | number".into();
    }
    if kind == "bytes" {
        return "Uint8Array".into();
    }
    if kind == "decimal" && dialect != Dialect::Sqlite {
        return "string".into();
    }
    if self::kind(t) == "array" {
        if dialect == Dialect::Postgres && kind == "text" && bare_name(&t["element"]["type"]) == "record" {
            return "string | string[]".into();
        }
        if kind.ends_with("[]") {
            let element = render_param_type(&t["element"]["type"], dialect, in_row, None, codecs);
            // A MySQL VECTOR's floats are never null.
            let inner = if in_row && dialect != Dialect::Mysql && self::kind(&t["element"]["type"]) != "never" { or_null(&element) } else { element };
            let element = match element_key {
                Some(key) => id_type(&inner, key),
                None => inner,
            };
            if nests_any_deep(t) && element != "never" {
                return format!("NestedArray<{element}>");
            }
            return if element_key.is_none() && UNION_MARK.is_match(&element) { format!("({element})[]") } else { format!("{element}[]") };
        }
    }
    render_type(t, dialect, codecs)
}

/// A value's type as an ID of `key`, a type reference no union needs parentheses around
/// (src/render.ts, `idType`).
fn id_type(ty: &str, key: &str) -> String {
    format!("Id<{ty}, {}>", js_string(key))
}

// ---------------------------------------------------------------------------------------------
// A statement's module types (src/module-types.ts, src/doc-comment.ts).

struct ModuleTypes {
    params: String,
    row: String,
    cardinality: String,
    /// Whether the engine analyzed the statement: a row of `unknown` is then the element of its
    /// cardinality, as for a column of no name whose type is unknown, and otherwise the whole result.
    analyzed: bool,
}

/// The fence a Markdown text opens and never closes.
fn open_fence(text: &str) -> Option<String> {
    static FENCE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^ {0,3}(`{3,}|~{3,})").unwrap());
    let mut open: Option<String> = None;
    for line in text.split('\n') {
        let Some(m) = FENCE.captures(line) else { continue };
        let fence = m.get(1).unwrap().as_str();
        match &open {
            None => open = Some(fence.to_string()),
            Some(o) if fence.as_bytes()[0] == o.as_bytes()[0] && fence.len() >= o.len() && line[m.get(0).unwrap().end()..].trim().is_empty() => open = None,
            _ => {}
        }
    }
    open
}

/// A JSDoc comment of `prose`, indented by `indent` (src/doc-comment.ts, `docComment`, with no statement or note).
fn doc_comment(prose: &str, indent: &str) -> String {
    if prose.is_empty() {
        return String::new();
    }
    let part = match open_fence(prose) {
        Some(open) => format!("{prose}\n{open}"),
        None => prose.to_string(),
    };
    let body = part.replace("*/", "*\\/");
    let mut lines = vec![format!("{indent}/**")];
    lines.extend(body.split('\n').map(|l| if l.is_empty() { format!("{indent} *") } else { format!("{indent} * {l}") }));
    lines.push(format!("{indent} */"));
    lines.push(String::new());
    lines.join("\n")
}

/// A column's comment as the doc comment of the field that reads it.
fn field_comment(comment: Option<&str>, indent: &str) -> String {
    static TRAILING: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)[ \t]+$").unwrap());
    let text = comment.unwrap_or_default().replace("\r\n", "\n").replace('\r', "\n");
    let text = TRAILING.replace_all(&text, "");
    let text = js_trim(&text);
    if text.is_empty() {
        return String::new();
    }
    if !text.contains('\n') {
        return format!("/** {} */", text.replace("*/", "*\\/"));
    }
    js_trim(&doc_comment(text, indent)).to_string()
}

/// A string without the white space and line terminators JavaScript's `trim()` removes at its ends.
fn js_trim(s: &str) -> &str {
    s.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}')
}

/// An object type of `fields`, each a field's text and its column's comment.
fn object_type(fields: &[(String, Option<&str>)]) -> String {
    let docs: Vec<String> = fields.iter().map(|(_, comment)| field_comment(*comment, "  ")).collect();
    if docs.iter().all(String::is_empty) {
        return format!("{{ {} }}", fields.iter().map(|(text, _)| text.as_str()).collect::<Vec<_>>().join("; "));
    }
    let lines: Vec<String> = fields.iter().zip(&docs).map(|((text, _), doc)| format!("{}  {text};", if doc.is_empty() { String::new() } else { format!("  {doc}\n") })).collect();
    format!("{{\n{}\n}}", lines.join("\n"))
}

/// The parameters of a statement that takes none: an object with no keys (src/query-module.ts,
/// `NO_PARAMS`).
pub(crate) const NO_PARAMS: &str = "Record<string, never>";

/// The codes of the diagnostics that leave a statement untyped, which the engine gives with its bare
/// analysis: its placeholders unread, mixed or repeated, SQLite's schema unread, the database's
/// refusal, and a statement a typed file cannot hold (src/engine-core.ts, `UNTYPED_CODES`).
pub(crate) const UNTYPED: [u64; 6] = [1, 2, 3, 5, 6, 10];

fn module_types(written: &Value, dialect: Dialect, options: &TypeOptions) -> ModuleTypes {
    let allow_nested_arrays = options.allow_nested_arrays && dialect == Dialect::Postgres;
    let empty = Map::new();
    let domains = written.get("domains").and_then(Value::as_object).unwrap_or(&empty);
    let based = |t: &Value| if domains.is_empty() { t.clone() } else { with_bases(t, domains) };
    // A parameter nests where the project lets columns nest, so it takes back what a column of its type returns.
    let nesting = |slot: &Value, parameter: bool| {
        let ty = based(&slot["type"]);
        with_type(slot, if allow_nested_arrays { mark_nesting(&ty, parameter) } else { ty })
    };
    let params: Vec<Value> = items(&written["params"]).iter().map(|p| nesting(p, true)).collect();
    let columns: Vec<Value> = items(&written["columns"]).iter().map(|c| nesting(c, false)).collect();
    let cardinality = match written["cardinality"].as_str().unwrap_or("many") {
        "at_most_one" => "maybeOne",
        other => other,
    }
    .to_string();
    let refused = items(&written["diagnostics"]).iter().any(|d| d["code"].as_u64().is_some_and(|code| UNTYPED.contains(&code)));
    if refused || dialect == Dialect::Postgres && written.get("kind").is_none_or(Value::is_null) {
        return ModuleTypes { params: "unknown".into(), row: "unknown".into(), cardinality, analyzed: false };
    }
    let (params, row) = render_fields(&params, &columns, is_true(&written["value"]), dialect, options);
    ModuleTypes { params, row, cardinality, analyzed: true }
}

fn render_fields(params: &[Value], columns: &[Value], value: bool, dialect: Dialect, options: &TypeOptions) -> (String, String) {
    let column_type = |c: &Value| {
        let ty = options.with_identity(c, render_type(&c["type"], dialect, &options.codecs));
        if is_true(&c["nullable"]) { or_null(&ty) } else { ty }
    };
    let column_types: Vec<(String, Option<&str>)> = last_of_each_name(columns)
        .into_iter()
        .map(|c| {
            (format!("{}: {}", ident(c["name"].as_str().unwrap_or_default()), column_type(c)), c.get("comment").and_then(Value::as_str))
        })
        .collect();
    let param_types: Vec<(String, Option<&str>)> = params
        .iter()
        .map(|q| {
            let members = q.get("members").filter(|m| !m.is_null());
            let rendered = options.param_slot_type(q, dialect, members);
            let ty = if kind(&q["type"]) == "unknown" {
                "unknown".to_string()
            } else if is_true(&q["nullable"]) {
                or_null(&rendered)
            } else {
                rendered
            };
            let optional = is_true(&q["nullable"]) || is_true(&q["optional"]);
            (format!("{}{}: {ty}", ident(q["name"].as_str().unwrap_or_default()), if optional { "?" } else { "" }), q.get("comment").and_then(Value::as_str))
        })
        .collect();
    let row = if value && !columns.is_empty() {
        column_type(&columns[0])
    } else if column_types.is_empty() {
        "never".into()
    } else {
        object_type(&column_types)
    };
    (if param_types.is_empty() { NO_PARAMS.into() } else { object_type(&param_types) }, row)
}

fn with_type(slot: &Value, ty: Value) -> Value {
    let mut out = slot.clone();
    out["type"] = ty;
    out
}

// ---------------------------------------------------------------------------------------------
// Query module declarations, error narrowing and doc comments (src/query-module.ts,
// src/module-types.ts, src/doc-comment.ts).

/// Names no export may take: JavaScript's reserved words, those of strict code and modules, and
/// `reylo`, the generated module's own import of the run time (src/query-module.ts, `RESERVED`).
pub(crate) const RESERVED: &[&str] = &[
    "break", "case", "catch", "class", "const", "continue", "debugger", "default", "delete", "do",
    "else", "enum", "export", "extends", "false", "finally", "for", "function", "if", "import",
    "in", "instanceof", "new", "null", "return", "super", "switch", "this", "throw", "true", "try",
    "typeof", "var", "void", "while", "with", "yield", "let", "static", "implements", "interface",
    "package", "private", "protected", "public", "await", "arguments", "eval", "undefined", "reylo",
];

/// A file's stem as an export's name: its words in camelCase (src/query-module.ts, `exportName`).
pub(crate) fn export_name(stem: &str) -> Option<String> {
    if stem.is_empty() || !stem.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b' ')) {
        return None;
    }
    let mut words: Vec<String> = Vec::new();
    for part in stem.split(|c: char| matches!(c, '_' | '-' | '.' | ' ')).filter(|p| !p.is_empty()) {
        let bytes = part.as_bytes();
        let mut start = 0;
        for i in 1..bytes.len() {
            let prev = bytes[i - 1];
            let curr = bytes[i];
            let next = bytes.get(i + 1).copied();
            let split = ((prev.is_ascii_lowercase() || prev.is_ascii_digit()) && curr.is_ascii_uppercase())
                || (prev.is_ascii_uppercase() && curr.is_ascii_uppercase() && next.is_some_and(|n| n.is_ascii_lowercase()));
            if split {
                words.push(part[start..i].to_ascii_lowercase());
                start = i;
            }
        }
        words.push(part[start..].to_ascii_lowercase());
    }
    let mut name = String::new();
    for (i, w) in words.iter().enumerate() {
        if i == 0 {
            name.push_str(w);
        } else if let Some(first) = w.chars().next() {
            name.push(first.to_ascii_uppercase());
            name.push_str(&w[first.len_utf8()..]);
        }
    }
    name.bytes().next().is_some_and(|b| b.is_ascii_lowercase()).then_some(name)
}

/// Strips block comments in a single left-to-right pass over strings and `/* ... */` comments;
/// when `blank_strings` is true, string literals become `""` (as `reyloImport` needs); when false,
/// string literals are kept verbatim (as GeoJSON `import("geojson")` detection needs).
pub(crate) fn strip_comments(text: &str, blank_strings: bool) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'"' {
            let start = i;
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\\' && i + 1 < bytes.len() {
                    i += 1;
                    i += text[i..].chars().next().map_or(0, char::len_utf8);
                } else if bytes[i] == b'"' {
                    i += 1;
                    break;
                } else {
                    i += 1;
                }
            }
            if blank_strings {
                out.push_str("\"\"");
            } else {
                out.push_str(&text[start..i]);
            }
        } else if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
            if let Some(end) = text[i + 2..].find("*/") {
                i += 2 + end + 2;
            } else {
                out.push_str(&text[i..]);
                break;
            }
        } else {
            let ch = text[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

static FLOAT16: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\bFloat16Array\b").unwrap());
static TEMPORAL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\bTemporal\.").unwrap());

/// The TypeScript libs that declare the globals `types` name, which a project's own `lib` may leave
/// out; never Temporal's where `own_temporal` says the project may declare it itself
/// (src/query-module.ts, `libReferences`).
pub(crate) fn lib_references(types: &[&str], own_temporal: bool) -> Vec<String> {
    let text = strip_comments(&types.join("\n"), true);
    let named = |of: &LazyLock<Regex>| of.is_match(&text);
    [(!own_temporal && named(&TEMPORAL), "esnext.temporal"), (named(&FLOAT16), "es2025.float16")].into_iter().filter(|(named, _)| *named).map(|(_, lib)| format!(r#"/// <reference lib="{lib}" />"#)).collect()
}

/// The statement and module both declare Id locally. Only type references
/// count, so callers first strip comments and string literals.
fn id_declaration(text: &str) -> Option<&'static str> {
    text.contains("Id<").then_some(r#"type Id<T, K extends string> = T & { readonly "~reylo:id"?: K };"#)
}

/// The module's import from `reylo` (src/query-module.ts, `reyloImport`).
pub(crate) fn reylo_import(types: &[&str]) -> String {
    let joined = types.join("\n");
    let text = strip_comments(&joined, true);
    let is_word = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || b == b'$';
    let mut names = Vec::new();
    for name in ["Cardinality", "Json", "JsonInput", "NestedArray"] {
        let mut from = 0;
        while let Some(pos) = text[from..].find(name) {
            let start = from + pos;
            let end = start + name.len();
            let prev_ok = start == 0 || !is_word(text.as_bytes()[start - 1]);
            let next_ok = end == text.len() || !is_word(text.as_bytes()[end]);
            let after = text[end..].trim_start();
            let prop_key = after.starts_with(':') || after.starts_with("?:");
            if prev_ok && next_ok && !prop_key {
                names.push(name);
                break;
            }
            from = start + 1;
        }
    }
    let prefix: String = names.into_iter().map(|n| format!("{n}, ")).collect();
    let id = id_declaration(&text).map(|id| format!("\n{id}")).unwrap_or_default();
    format!("import type {{ {prefix}Query, QueryColumns }} from \"reylo\";{id}")
}

/// A row count as the query's type names it (src/query-module.ts, `cardinalityType`).
pub(crate) fn cardinality_type(cardinality: Option<&str>) -> String {
    match cardinality {
        None => "Cardinality".into(),
        Some(c) => js_string(c),
    }
}

/// The type of the query's Standard Query member (src/query-module.ts, `standardQuery`).
pub(crate) fn standard_query(columns: Option<&str>, ordered: bool) -> Option<String> {
    let mut members = Vec::new();
    if let Some(cols) = columns {
        members.push(format!("readonly columns: {cols}"));
    }
    if ordered {
        members.push("readonly ordered: true".into());
    }
    (!members.is_empty()).then(|| format!("{{ readonly query: {{ {} }} }}", members.join("; ")))
}

/// The type of a module's Standard Query `columns` (src/module-types.ts, `standardColumnsType`).
fn standard_columns_type(columns: &[Value], dialect: Dialect, options: &TypeOptions) -> Option<String> {
    if dialect == Dialect::Clickhouse {
        return None;
    }
    let raw = if dialect == Dialect::Postgres { "string" } else { "string | number | bigint | Uint8Array" };
    let entries: Vec<String> = columns
        .iter()
        .map(|c| {
            let name = js_string(c["name"].as_str().unwrap_or_default());
            let ty = options.with_identity(c, render_type(&c["type"], dialect, &options.codecs));
            format!("{{ readonly name: {name}; decode(value: {raw}): {ty} }}")
        })
        .collect();
    Some(format!("readonly [{}]", entries.join(", ")))
}

/// Every MySQL error name the engine narrows (engine/mysql/src/errors.rs) mapped to its server
/// errno (src/error-codes-mysql.ts).
const MYSQL_ERRNOS: &[(&str, u16)] = &[
    ("ER_BAD_NULL_ERROR", 1048),
    ("ER_DUP_ENTRY", 1062),
    ("ER_WARN_DATA_OUT_OF_RANGE", 1264),
    ("WARN_DATA_TRUNCATED", 1265),
    ("ER_TRUNCATED_WRONG_VALUE", 1292),
    ("ER_NO_DEFAULT_FOR_FIELD", 1364),
    ("ER_TRUNCATED_WRONG_VALUE_FOR_FIELD", 1366),
    ("ER_DATA_TOO_LONG", 1406),
    ("ER_ROW_IS_REFERENCED_2", 1451),
    ("ER_NO_REFERENCED_ROW_2", 1452),
    ("ER_DUP_ENTRY_WITH_KEY_NAME", 1586),
    ("ER_CHECK_CONSTRAINT_VIOLATED", 3819),
];

fn mysql_errno(name: &str) -> Option<u16> {
    MYSQL_ERRNOS.iter().find(|(n, _)| *n == name).map(|(_, code)| *code)
}

/// The type of the error `.try()` gives for a statement (src/module-types.ts, `queryErrorType`).
pub(crate) fn query_error_type(dialect: Dialect, errors: Option<&Map<String, Value>>) -> Result<String, String> {
    let Some(errors) = errors else {
        return Ok(format!(r#"import("reylo").QueryError<{}>"#, js_string(dialect.name())));
    };
    let name = match dialect {
        Dialect::Postgres => "PostgresQueryError",
        Dialect::Mysql => "MysqlQueryError",
        Dialect::Sqlite => "SqliteQueryError",
        Dialect::Clickhouse => "ClickhouseQueryError",
        Dialect::Sqlserver => "SqlserverQueryError",
    };
    let mut codes = Vec::new();
    for (code, fields_val) in js_entries(errors) {
        let key = if dialect == Dialect::Mysql {
            match mysql_errno(code) {
                Some(n) => n.to_string(),
                None => return Err(format!("The engine narrows a MySQL error named {code}, which engine/cli/src/typescript.rs doesn't list.")),
            }
        } else {
            js_string(code)
        };
        let mut rendered_fields = Vec::new();
        if let Some(fields) = fields_val.as_object() {
            for (field, list_val) in js_entries(fields) {
                let list: Vec<String> = items(list_val)
                    .iter()
                    .map(|v| {
                        let n = v.as_str().unwrap_or_default();
                        if field == "columns" {
                            let cols: Vec<String> = n.split(", ").map(js_string).collect();
                            format!("readonly [{}]", cols.join(", "))
                        } else {
                            js_string(n)
                        }
                    })
                    .collect();
                rendered_fields.push(format!("{field}: {}", list.join(" | ")));
            }
        }
        codes.push(format!("  {key}: {{ {} }};", rendered_fields.join("; ")));
    }
    if codes.is_empty() {
        Ok(format!(r#"import("reylo").{name}<{{}}>"#))
    } else {
        Ok(format!("import(\"reylo\").{name}<{{\n{}\n}}>", codes.join("\n")))
    }
}

/// A diagnostic of a `.sql` file, with its UTF-8 byte start offset (src/module-types.ts, `FileDiagnostic`).
#[derive(Debug, Clone)]
pub(crate) struct FileDiagnostic {
    pub(crate) message: String,
    pub(crate) start: usize,
}

/// Full module types as `reylo generate:typescript` writes them (src/module-types.ts, `ModuleTypes`).
pub(crate) struct FullModuleTypes {
    pub(crate) diagnostics: Vec<FileDiagnostic>,
    pub(crate) params: String,
    pub(crate) row: String,
    pub(crate) cardinality: Option<String>,
    pub(crate) query_error: String,
    pub(crate) columns: Option<String>,
}

/// An error for each parameter nothing in the statement types, at its first use.
pub(crate) fn untyped_params(sql: &str, analysis: &Value, placeholders: &[(String, usize, usize)], project_file: &str) -> Vec<FileDiagnostic> {
    let bytes = sql.as_bytes();
    let mut diagnostics = Vec::new();
    for q in items(&analysis["params"]) {
        if kind(&q["type"]) != "unknown" {
            continue;
        }
        let qname = q["name"].as_str().unwrap_or_default();
        let at = placeholders.iter().find(|(n, _, _)| n == qname);
        let span = match at {
            Some((_, s, e)) => String::from_utf8_lossy(&bytes[(*s).min(bytes.len())..(*e).min(bytes.len())]).into_owned(),
            None => format!(":{qname}"),
        };
        let written_ph = strip_mysql_cast(&span);
        let message = format!("Nothing in the statement gives the parameter {written_ph} a type; cast it, as in {written_ph}::text, or set allow_untyped_params: true in {project_file}.");
        diagnostics.push(FileDiagnostic { message, start: at.map_or(0, |(_, s, _)| *s) });
    }
    diagnostics
}

/// The full module types and diagnostics of a statement (src/module-types.ts, `moduleTypes`).
pub(crate) fn full_module_types(
    sql: &str,
    written: &Value,
    dialect: Dialect,
    placeholders: &[(String, usize, usize)],
    strict_params: bool,
    project_file: &str,
    options: &TypeOptions,
) -> Result<FullModuleTypes, String> {
    let based = analysis_with_bases(written);
    let analysis = if options.allow_nested_arrays && dialect == Dialect::Postgres { analysis_with_nested_arrays(&based) } else { based };
    let mut diagnostics: Vec<FileDiagnostic> = items(&analysis["diagnostics"])
        .iter()
        .map(|d| FileDiagnostic {
            message: d["message"].as_str().unwrap_or_default().to_string(),
            start: d["start"].as_u64().unwrap_or(0) as usize,
        })
        .collect();
    if strict_params && diagnostics.is_empty() {
        diagnostics = untyped_params(sql, &analysis, placeholders, project_file);
    }
    let cardinality = match analysis["cardinality"].as_str().unwrap_or("many") {
        "at_most_one" => "maybeOne",
        other => other,
    }
    .to_string();
    let refused = items(&analysis["diagnostics"]).iter().any(|d| d["code"].as_u64().is_some_and(|code| UNTYPED.contains(&code)));
    if refused {
        return Ok(FullModuleTypes {
            diagnostics,
            params: "any".into(),
            row: "any".into(),
            cardinality: None,
            query_error: query_error_type(dialect, None)?,
            columns: None,
        });
    }
    if dialect == Dialect::Postgres && analysis.get("kind").is_none_or(Value::is_null) {
        return Ok(FullModuleTypes {
            diagnostics,
            params: "unknown".into(),
            row: "unknown".into(),
            cardinality: Some(cardinality),
            query_error: query_error_type(dialect, None)?,
            columns: None,
        });
    }
    let params_slice = items(&analysis["params"]);
    let columns_slice = items(&analysis["columns"]);
    let (params, row) = render_fields(params_slice, columns_slice, is_true(&analysis["value"]), dialect, options);
    let columns = standard_columns_type(columns_slice, dialect, options);
    let query_error = query_error_type(dialect, analysis.get("errors").and_then(Value::as_object))?;
    Ok(FullModuleTypes {
        diagnostics,
        params,
        row,
        cardinality: Some(cardinality),
        query_error,
        columns,
    })
}

/// Strips trailing `\s*::[\s\S]*$` from a MySQL placeholder span (src/module-types.ts:141).
fn strip_mysql_cast(span: &str) -> &str {
    if let Some(pos) = span.find("::") {
        span[..pos].trim_end_matches(|c: char| c.is_whitespace() || c == '\u{feff}')
    } else {
        span
    }
}

/// The text of a `.sql` file past a byte order mark that opens it (src/doc-comment.ts, `withoutMark`).
pub(crate) fn without_mark(sql: &str) -> &str {
    sql.strip_prefix('\u{feff}').unwrap_or(sql)
}

/// The comments before a statement, as prose, and the byte offset where they end (src/doc-comment.ts, `Leading`).
pub(crate) struct Leading {
    pub(crate) prose: String,
    pub(crate) end: usize,
}

fn leading_spaces(s: &str, dialect: Dialect) -> usize {
    let bytes = s.as_bytes();
    match dialect {
        Dialect::Postgres | Dialect::Mysql => {
            let mut i = 0;
            while i < bytes.len() && matches!(bytes[i], b' ' | b'\t' | b'\n' | b'\r' | 0x0c | 0x0b) {
                i += 1;
            }
            i
        }
        Dialect::Sqlite => {
            let mut i = 0;
            while i < s.len() {
                if s[i..].starts_with('\u{feff}') {
                    i += '\u{feff}'.len_utf8();
                } else if matches!(bytes[i], b' ' | b'\t' | b'\n' | b'\r' | 0x0c) {
                    i += 1;
                    while i < bytes.len() && matches!(bytes[i], b' ' | b'\t' | b'\n' | b'\r' | 0x0c | 0x0b) {
                        i += 1;
                    }
                } else {
                    break;
                }
            }
            i
        }
        Dialect::Clickhouse => {
            let mut i = 0;
            for ch in s.chars() {
                let is_ch_space = matches!(
                    ch,
                    ' ' | '\t' | '\n' | '\r' | '\u{000c}' | '\u{000b}' | '\u{0085}' | '\u{00a0}' | '\u{180e}'
                    | '\u{2000}'..='\u{200d}' | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{2060}' | '\u{3000}' | '\u{feff}'
                );
                if is_ch_space {
                    i += ch.len_utf8();
                } else {
                    break;
                }
            }
            i
        }
        Dialect::Sqlserver => {
            let mut i = 0;
            while i < bytes.len() && bytes[i] <= 0x20 {
                i += 1;
            }
            i
        }
    }
}

/// The `--` lines and `/* ... */` blocks before the statement's first token (src/doc-comment.ts, `leadingComment`).
pub(crate) fn leading_comment(sql: &str, dialect: Dialect) -> Leading {
    let mut paragraphs: Vec<Vec<String>> = Vec::new();
    let mut last: Option<&'static str> = None;
    let mut i = 0;
    let mut end = 0;
    let bytes = sql.as_bytes();
    let cr_ends = matches!(dialect, Dialect::Postgres | Dialect::Sqlserver);
    loop {
        let ws_len = leading_spaces(&sql[i..], dialect);
        let ws = &sql[i..i + ws_len];
        let at = i + ws_len;
        let line_breaks = if cr_ends {
            let mut count = 0usize;
            let mut k = 0;
            let wb = ws.as_bytes();
            while k < wb.len() {
                if wb[k] == b'\r' {
                    count += 1;
                    k += if wb.get(k + 1) == Some(&b'\n') { 2 } else { 1 };
                } else if wb[k] == b'\n' {
                    count += 1;
                    k += 1;
                } else {
                    k += 1;
                }
            }
            count
        } else {
            ws.bytes().filter(|&b| b == b'\n').count()
        };
        let blank_before = line_breaks > 1;
        let ch = bytes.get(at).copied();
        let next = bytes.get(at + 1).copied();
        let third_char = sql.get(at + 2..).and_then(|s| s.chars().next());
        let line_comment = (ch == Some(b'-')
            && next == Some(b'-')
            && !(dialect == Dialect::Mysql && third_char.is_some_and(|c| (c as u32) > 32 && (c as u32) != 127)))
            || (ch == Some(b'#') && (dialect == Dialect::Mysql || (dialect == Dialect::Clickhouse && matches!(next, Some(b' ' | b'!')))))
            || (ch == Some(b'/') && next == Some(b'/') && dialect == Dialect::Clickhouse);
        if line_comment {
            let stop = if cr_ends {
                sql[at..].find(['\r', '\n']).map(|n| at + n)
            } else {
                sql[at..].find('\n').map(|n| at + n)
            };
            let prefix = if ch == Some(b'#') { 1 } else { 2 };
            let text = &sql[at + prefix..stop.unwrap_or(sql.len())];
            if paragraphs.is_empty() || last != Some("line") || blank_before {
                paragraphs.push(Vec::new());
            }
            paragraphs.last_mut().unwrap().push(text.to_string());
            last = Some("line");
            end = stop.unwrap_or(sql.len());
            i = end;
            continue;
        }
        if ch == Some(b'/') && next == Some(b'*') && !(dialect == Dialect::Mysql && matches!(bytes.get(at + 2), Some(b'!' | b'+'))) {
            let mut depth = 1usize;
            let mut j = at + 2;
            let nests = matches!(dialect, Dialect::Postgres | Dialect::Clickhouse | Dialect::Sqlserver);
            while j < bytes.len() && depth > 0 {
                if bytes[j..].starts_with(b"*/") {
                    depth -= 1;
                    j += 2;
                } else if nests && bytes[j..].starts_with(b"/*") {
                    depth += 1;
                    j += 2;
                } else {
                    j += sql[j..].chars().next().map_or(1, char::len_utf8);
                }
            }
            let text = &sql[at + 2..if depth == 0 { j - 2 } else { sql.len() }];
            paragraphs.push(block_comment_lines(text));
            last = Some("block");
            end = j;
            i = end;
            continue;
        }
        break;
    }
    let prose = paragraphs
        .into_iter()
        .map(dedent_lines)
        .filter(|p| !p.is_empty())
        .map(|p| p.join("\n"))
        .collect::<Vec<_>>()
        .join("\n\n");
    Leading { prose, end }
}

fn block_comment_lines(text: &str) -> Vec<String> {
    let stripped = text.trim_start_matches('*');
    let mut lines: Vec<String> = Vec::new();
    let mut start = 0;
    let bytes = stripped.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\r' {
            lines.push(stripped[start..i].to_string());
            i += if bytes.get(i + 1) == Some(&b'\n') { 2 } else { 1 };
            start = i;
        } else if bytes[i] == b'\n' {
            lines.push(stripped[start..i].to_string());
            i += 1;
            start = i;
        } else {
            i += 1;
        }
    }
    lines.push(stripped[start..].to_string());
    let rest_nonempty: Vec<&String> = lines.iter().skip(1).filter(|l| !js_trim(l).is_empty()).collect();
    if !rest_nonempty.is_empty() && rest_nonempty.iter().all(|l| js_trim(l).starts_with('*')) {
        let mut out = vec![lines[0].clone()];
        for l in lines.into_iter().skip(1) {
            let trimmed_start = l.trim_start_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
            if let Some(after_star) = trimmed_start.strip_prefix('*') {
                if !after_star.starts_with('/') {
                    out.push(after_star.strip_prefix(' ').unwrap_or(after_star).to_string());
                    continue;
                }
            }
            out.push(l);
        }
        return out;
    }
    lines
}

fn dedent_lines(lines: Vec<String>) -> Vec<String> {
    let mut trimmed: Vec<String> = lines.into_iter().map(|l| l.trim_end_matches(|c: char| c.is_whitespace() || c == '\u{feff}').to_string()).collect();
    while trimmed.first().is_some_and(String::is_empty) {
        trimmed.remove(0);
    }
    while trimmed.last().is_some_and(String::is_empty) {
        trimmed.pop();
    }
    let indent = trimmed
        .iter()
        .filter(|l| !l.is_empty())
        .map(|l| l.bytes().take_while(|&b| b == b' ' || b == b'\t').count())
        .min()
        .unwrap_or(0);
    trimmed
        .into_iter()
        .map(|l| {
            let lead = l.bytes().take_while(|&b| b == b' ' || b == b'\t').count();
            l[indent.min(lead)..].to_string()
        })
        .collect()
}

/// The statement after its leading comments, its blank edges trimmed of ASCII whitespace alone
/// (src/doc-comment.ts, `statementAfter`).
pub(crate) fn statement_after<'a>(sql: &'a str, leading: &Leading) -> &'a str {
    sql[leading.end..].trim_matches(|c: char| matches!(c, ' ' | '\t' | '\n' | '\r' | '\u{000c}' | '\u{000b}'))
}

/// A JSDoc comment with optional prose, fenced `sql` block and `note` (src/doc-comment.ts, `docComment`).
pub(crate) fn full_doc_comment(prose: &str, sql: Option<&str>, note: Option<&str>, indent: &str) -> String {
    let mut parts: Vec<String> = Vec::new();
    if !prose.is_empty() {
        parts.push(match open_fence(prose) {
            Some(open) => format!("{prose}\n{open}"),
            None => prose.to_string(),
        });
    }
    if let Some(sql) = sql.filter(|s| !s.is_empty()) {
        let mut longest = 0usize;
        let mut run = 0usize;
        for b in sql.bytes() {
            if b == b'`' {
                run += 1;
                if run > longest {
                    longest = run;
                }
            } else {
                run = 0;
            }
        }
        let fence = "`".repeat(3.max(longest + 1));
        parts.push(format!("{fence}sql\n{sql}\n{fence}"));
    }
    if let Some(note) = note.filter(|n| !n.is_empty()) {
        parts.push(note.to_string());
    }
    if parts.is_empty() {
        return String::new();
    }
    let body = parts.join("\n\n").replace("*/", "*\\/");
    let mut lines = vec![format!("{indent}/**")];
    lines.extend(body.split('\n').map(|l| if l.is_empty() { format!("{indent} *") } else { format!("{indent} * {l}") }));
    lines.push(format!("{indent} */"));
    lines.push(String::new());
    lines.join("\n")
}

// ---------------------------------------------------------------------------------------------
// The layout (src/type-format.ts).

enum Node {
    Name(String),
    Object(Vec<Member>),
    Union(Vec<Node>),
    Array(Box<Node>),
    Tuple(Vec<Item>),
    Readonly(Box<Node>),
}

struct Member {
    key: String,
    ty: Node,
    doc: Option<String>,
}

struct Item {
    ty: Node,
    optional: bool,
    rest: bool,
}

/// As in src/type-format.ts, a generic is one name. Brackets in a literal or doc comment are text.
fn tokenize(text: &str) -> Option<Vec<&str>> {
    static TOKEN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"/\*\*[\s\S]*?\*/|"(?:[^"\\]|\\.)*"|-?[0-9]+(?:\.[0-9]+)?(?:[eE][+-]?[0-9]+)?n?|[A-Za-z_$][A-Za-z0-9_$]*(<)?|\.\.\.|\[\]|[{}()\[\]|;:?,]|(\S)"#).unwrap());
    let mut tokens = Vec::new();
    let mut depth = 0;
    let mut start = 0;
    for m in TOKEN.captures_iter(text) {
        let token = m.get(0)?;
        if m.get(1).is_some() {
            if depth == 0 {
                start = token.start();
            }
            depth += 1;
        } else if depth == 0 {
            if m.get(2).is_some() {
                return None;
            }
            tokens.push(token.as_str());
        } else if token.as_str() == ">" {
            depth -= 1;
            if depth == 0 {
                tokens.push(&text[start..token.end()]);
            }
        }
    }
    (depth == 0).then_some(tokens)
}

/// The length JavaScript gives a string, in UTF-16 units, which the layout counts columns in.
fn width(s: &str) -> usize {
    s.encode_utf16().count()
}

struct Parser<'a> {
    tokens: Vec<&'a str>,
    at: usize,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<&'a str> {
        self.tokens.get(self.at).copied()
    }

    fn take(&mut self, expected: Option<&str>) -> Result<&'a str, ()> {
        let token = self.tokens.get(self.at).copied();
        self.at += 1;
        match token {
            Some(t) if expected.is_none_or(|e| e == t) => Ok(t),
            _ => Err(()),
        }
    }

    fn union(&mut self) -> Result<Node, ()> {
        let mut of = vec![self.postfix()?];
        while self.peek() == Some("|") {
            self.take(Some("|"))?;
            of.push(self.postfix()?);
        }
        Ok(if of.len() == 1 { of.pop().unwrap() } else { Node::Union(of) })
    }

    fn postfix(&mut self) -> Result<Node, ()> {
        if self.peek() == Some("readonly") {
            self.take(Some("readonly"))?;
            return Ok(Node::Readonly(Box::new(self.postfix()?)));
        }
        let mut node = self.primary()?;
        while self.peek() == Some("[]") {
            self.take(Some("[]"))?;
            node = Node::Array(Box::new(node));
        }
        Ok(node)
    }

    fn primary(&mut self) -> Result<Node, ()> {
        match self.peek() {
            Some("(") => {
                self.take(Some("("))?;
                let inner = self.union()?;
                self.take(Some(")"))?;
                Ok(inner)
            }
            Some("{") => self.object(),
            Some("[]") => {
                self.take(Some("[]"))?;
                Ok(Node::Tuple(Vec::new()))
            }
            Some("[") => self.tuple(),
            _ => Ok(Node::Name(self.take(None)?.to_string())),
        }
    }

    fn tuple(&mut self) -> Result<Node, ()> {
        self.take(Some("["))?;
        let mut items = Vec::new();
        while self.peek() != Some("]") {
            let rest = self.peek() == Some("...");
            if rest {
                self.take(Some("..."))?;
            }
            let ty = self.union()?;
            let optional = self.peek() == Some("?");
            if optional {
                self.take(Some("?"))?;
            }
            items.push(Item { ty, optional, rest });
            if self.peek() == Some(",") {
                self.take(Some(","))?;
            } else if self.peek() != Some("]") {
                self.take(Some("]"))?;
            }
        }
        self.take(Some("]"))?;
        Ok(Node::Tuple(items))
    }

    fn object(&mut self) -> Result<Node, ()> {
        self.take(Some("{"))?;
        let mut members = Vec::new();
        while self.peek() != Some("}") {
            let doc = if self.peek().is_some_and(|t| t.starts_with("/**")) {
                Some(self.take(None)?.split('\n').enumerate().map(|(i, line)| if i > 0 { format!(" {}", line.trim()) } else { line.trim().to_string() }).collect::<Vec<_>>().join("\n"))
            } else {
                None
            };
            let mut key = if self.peek() == Some("[") {
                self.take(Some("["))?;
                let name = self.take(None)?;
                self.take(Some(":"))?;
                let of = self.take(None)?;
                self.take(Some("]"))?;
                format!("[{name}: {of}]")
            } else {
                self.take(None)?.to_string()
            };
            if self.peek() == Some("?") {
                key.push_str(self.take(Some("?"))?);
            }
            self.take(Some(":"))?;
            members.push(Member { key, ty: self.union()?, doc });
            if self.peek() == Some(";") {
                self.take(Some(";"))?;
            }
        }
        self.take(Some("}"))?;
        Ok(Node::Object(members))
    }
}

/// The type's text as a tree; `None` on text outside the forms the renderer writes.
fn parse_type(text: &str) -> Option<Node> {
    let mut parser = Parser { tokens: tokenize(text)?, at: 0 };
    let node = parser.union().ok()?;
    (parser.at == parser.tokens.len()).then_some(node)
}

fn one_line_doc(doc: &str) -> String {
    static END: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\n\s*\*/$").unwrap());
    static STARS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?:\n[ \t]*\*[ \t]*)+").unwrap());
    static START: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^/\*\*\s*").unwrap());
    let doc = END.replace(doc, " */");
    let doc = STARS.replace_all(&doc, " ");
    START.replace(&doc, "/** ").into_owned()
}

fn has_doc(node: &Node) -> bool {
    match node {
        Node::Name(_) => false,
        Node::Object(members) => members.iter().any(|m| m.doc.is_some() || has_doc(&m.ty)),
        Node::Union(of) => of.iter().any(has_doc),
        Node::Tuple(items) => items.iter().any(|i| has_doc(&i.ty)),
        Node::Array(of) | Node::Readonly(of) => has_doc(of),
    }
}

fn loose(node: &Node) -> bool {
    matches!(node, Node::Union(_) | Node::Readonly(_))
}

fn around(item: &Item) -> (String, String) {
    let wrap = item.optional && loose(&item.ty);
    (format!("{}{}", if item.rest { "..." } else { "" }, if wrap { "(" } else { "" }), format!("{}{}", if wrap { ")" } else { "" }, if item.optional { "?" } else { "" }))
}

fn flat(node: &Node) -> String {
    match node {
        Node::Name(text) => text.clone(),
        Node::Object(members) if members.is_empty() => "{}".into(),
        Node::Object(members) => format!("{{ {} }}", members.iter().map(|m| format!("{}{}: {}", m.doc.as_deref().map(|d| format!("{} ", one_line_doc(d))).unwrap_or_default(), m.key, flat(&m.ty))).collect::<Vec<_>>().join("; ")),
        Node::Union(of) => of.iter().map(flat).collect::<Vec<_>>().join(" | "),
        Node::Array(of) => {
            if loose(of) {
                format!("({})[]", flat(of))
            } else {
                format!("{}[]", flat(of))
            }
        }
        Node::Tuple(items) => format!(
            "[{}]",
            items
                .iter()
                .map(|item| {
                    let (before, after) = around(item);
                    format!("{before}{}{after}", flat(&item.ty))
                })
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Node::Readonly(of) => format!("readonly {}", flat(of)),
    }
}

fn fits(node: &Node, lead: usize, width_: usize, reserve: usize) -> bool {
    lead + width(&flat(node)) + reserve <= width_ && !has_doc(node)
}

fn hugs(node: &Node) -> bool {
    matches!(node, Node::Union(of) if of.iter().filter(|n| !matches!(n, Node::Name(t) if t == "null" || t == "undefined")).count() == 1)
}

fn piped(node: &Node, lead: usize, width_: usize, reserve: usize) -> bool {
    matches!(node, Node::Union(_)) && !hugs(node) && !fits(node, lead, width_, reserve)
}

fn pipes(of: &[Node], indent: usize, width_: usize, reserve: usize) -> String {
    of.iter().enumerate().map(|(i, n)| format!("| {}", print(n, indent + 2, indent + 2, width_, if i + 1 == of.len() { reserve } else { 0 }))).collect::<Vec<_>>().join(&format!("\n{}", " ".repeat(indent)))
}

fn union_members(node: &Node) -> &[Node] {
    match node {
        Node::Union(of) => of,
        _ => std::slice::from_ref(node),
    }
}

fn print(node: &Node, indent: usize, lead: usize, width_: usize, reserve: usize) -> String {
    let one = flat(node);
    if fits(node, lead, width_, reserve) {
        return one;
    }
    let pad = " ".repeat(indent);
    match node {
        Node::Name(_) => one,
        Node::Object(members) => {
            let inner = " ".repeat(indent + 2);
            let doc = |text: &Option<String>| text.as_deref().map(|t| t.split('\n').map(|line| format!("{inner}{line}\n")).collect::<String>()).unwrap_or_default();
            let member = |m: &Member| {
                let lead = indent + 2 + width(&m.key) + 2;
                if !piped(&m.ty, lead, width_, 1) {
                    return format!("{}: {};", m.key, print(&m.ty, indent + 2, lead, width_, 1));
                }
                format!("{}:\n{inner}  {};", m.key, pipes(union_members(&m.ty), indent + 4, width_, 1))
            };
            format!("{{\n{}\n{pad}}}", members.iter().map(|m| format!("{}{inner}{}", doc(&m.doc), member(m))).collect::<Vec<_>>().join("\n"))
        }
        Node::Union(of) => {
            if !hugs(node) && lead == indent {
                return pipes(of, indent, width_, reserve);
            }
            let mut line = lead;
            let mut parts = Vec::new();
            for (i, n) in of.iter().enumerate() {
                let tail = if i + 1 < of.len() { 3 + width(&of[i + 1..].iter().map(flat).collect::<Vec<_>>().join(" | ")) + reserve } else { reserve };
                let text = print(n, indent, line, width_, tail);
                let last = text.rsplit('\n').next().unwrap_or_default();
                line = if text.contains('\n') { width(last) } else { line + width(last) } + 3;
                parts.push(text);
            }
            parts.join(" | ")
        }
        Node::Array(of) => {
            if piped(of, lead + 1, width_, reserve + 3) {
                return format!("(\n{pad}  {}\n{pad})[]", pipes(union_members(of), indent + 2, width_, 0));
            }
            if loose(of) {
                format!("({})[]", print(of, indent, lead + 1, width_, reserve + 3))
            } else {
                format!("{}[]", print(of, indent, lead, width_, reserve + 2))
            }
        }
        Node::Tuple(items) => {
            if items.is_empty() {
                return one;
            }
            let inner = " ".repeat(indent + 2);
            let lines: Vec<String> = items
                .iter()
                .map(|item| {
                    let (before, after) = around(item);
                    if before == "(" && piped(&item.ty, indent + 3, width_, after.len() + 1) {
                        return format!("{inner}(\n{inner}  {}\n{inner}{after},", pipes(union_members(&item.ty), indent + 4, width_, 0));
                    }
                    format!("{inner}{before}{}{after},", print(&item.ty, indent + 2, indent + 2 + before.len(), width_, after.len() + 1))
                })
                .collect();
            format!("[\n{}\n{pad}]", lines.join("\n"))
        }
        Node::Readonly(of) => format!("readonly {}", print(of, indent, lead + "readonly ".len(), width_, reserve)),
    }
}

/// The type's text, broken over lines where it is wider than `width_`; as it is where the layout
/// reads no form in it (a codec's `import("…")` type).
pub fn format_type(text: &str, width_: usize) -> String {
    match parse_type(text) {
        Some(node) => print(&node, 0, 0, width_, 0),
        None => text.to_string(),
    }
}

/// What `.run()` resolves to for a statement's row type and cardinality.
pub fn result_type(row: &str, cardinality: &str) -> String {
    static BRACES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\{[^{}]*\}").unwrap());
    if cardinality == "none" || row == "never" {
        return "void".into();
    }
    let outer = BRACES.replace_all(row, "");
    if cardinality == "one" {
        return row.into();
    }
    if cardinality == "maybeOne" {
        return if outer.split('|').any(|part| part.trim() == "null") { row.into() } else { format!("{row} | null") };
    }
    if outer.contains('|') {
        format!("({row})[]")
    } else {
        format!("{row}[]")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn nested() -> config::Project {
        config::Project { allow_nested_arrays: Some(true), ..Default::default() }
    }

    fn analysis(columns: Value, params: Value, cardinality: &str) -> Value {
        json!({ "kind": "select", "params": params, "columns": columns, "cardinality": cardinality, "diagnostics": [] })
    }

    #[test]
    fn generic_brackets_outside_literals_determine_the_layout() {
        let row = r#"{ op: Id<"<" | ">", "public.a\">b.id">; flags: NestedArray<Set<"<" | ">">> }"#;
        let expected = r#"{
  op: Id<"<" | ">", "public.a\">b.id">;
  flags: NestedArray<Set<"<" | ">">>;
}"#;
        assert_eq!(format_type(row, 24), expected);
        assert!(parse_type(r#"Set<">""#).is_none());
    }

    #[test]
    fn an_id_in_a_comment_or_literal_needs_no_declaration() {
        let types = Printed { params: None, returns: r#"{ /** Id<number> */ value: "Id<" }"#.into() };
        assert_eq!(types.text(), format!("type Returns = {};\n", types.returns));
    }

    #[test]
    fn a_row_and_its_parameters_read_as_the_module_declares_them() {
        let a = analysis(
            json!([{ "name": "id", "type": { "kind": "integer", "bits": 64, "label": "int8" } }, { "name": "bio", "type": { "kind": "string", "label": "text" }, "nullable": true }]),
            json!([{ "name": "id", "type": { "kind": "integer", "bits": 64, "label": "int8" } }]),
            "at_most_one",
        );
        let p = printed(&a, Dialect::Postgres, &Default::default());
        assert_eq!(p.text(), "type Params = { id: number | bigint | string };\ntype Returns = { id: bigint; bio: string | null } | null;\n");
    }

    #[test]
    fn a_list_of_ids_marks_each_element() {
        let int = |bits: u64, label: &str| json!({ "kind": "integer", "bits": bits, "label": label });
        let array_of = |label: &str, ty: Value| json!({ "kind": "array", "label": label, "element": { "type": ty } });
        let a = analysis(
            json!([]),
            json!([
                { "name": "ids", "type": array_of("_int4", int(32, "int4")), "identity": "public.authors.id" },
                { "name": "wide", "type": array_of("_int8", int(64, "int8")), "identity": "public.big.id", "nullable": true },
                { "name": "id", "type": int(64, "int8"), "identity": "public.big.id" },
            ]),
            "many",
        );
        let params = |config: &config::Project| module_types(&a, Dialect::Postgres, &TypeOptions::new(config)).params;
        let wide = r#"Id<number | bigint | string, "public.big.id">"#;
        let ids = r#"Id<number, "public.authors.id">"#;
        assert_eq!(params(&Default::default()), format!("{{ ids: {ids}[]; wide?: {wide}[] | null; id: {wide} }}"));
        assert_eq!(params(&nested()), format!("{{ ids: NestedArray<{ids}>; wide?: NestedArray<{wide}> | null; id: {wide} }}"));
        let unbranded = config::parse("js:\n  brand_ids: false\n").unwrap();
        assert_eq!(params(&unbranded), "{ ids: number[]; wide?: (number | bigint | string)[] | null; id: number | bigint | string }");
    }

    #[test]
    fn an_unnamed_column_keeps_its_identity_and_nullability() {
        let columns = [json!({ "name": "id", "type": { "kind": "integer", "bits": 32, "label": "int" }, "identity": "dbo.users.id", "nullable": true })];
        let row = |config: &config::Project| render_fields(&[], &columns, true, Dialect::Sqlserver, &TypeOptions::new(config)).1;
        assert_eq!(row(&Default::default()), r#"Id<number, "dbo.users.id"> | null"#);
        assert_eq!(row(&config::parse("js:\n  brand_ids: false\n").unwrap()), "number | null");
    }

    #[test]
    fn the_cardinality_is_applied() {
        assert_eq!(result_type("{ a: string | null }", "many"), "{ a: string | null }[]");
        assert_eq!(result_type("string | null", "many"), "(string | null)[]");
        assert_eq!(result_type("string | null", "maybeOne"), "string | null");
        assert_eq!(result_type("string", "maybeOne"), "string | null");
        assert_eq!(result_type("never", "many"), "void");
        assert_eq!(result_type("string", "none"), "void");
    }

    #[test]
    fn a_union_that_admits_null_takes_no_second() {
        // As src/render.ts's `orNull`: null deeper in a type, or in a string, is no member of it.
        assert_eq!(or_null("string"), "string | null");
        assert_eq!(or_null("string | null"), "string | null");
        assert_eq!(or_null("null"), "null");
        assert_eq!(or_null("{ a: string | null }"), "{ a: string | null } | null");
        assert_eq!(or_null("(string | null)[]"), "(string | null)[] | null");
        assert_eq!(or_null(r#""a | null" | "café""#), r#""a | null" | "café" | null"#);
        assert_eq!(or_null("Map<string, number | null>"), "Map<string, number | null> | null");
        assert_eq!(or_null("Json"), "Json");
        assert_eq!(schema_type(&json!({ "anyOf": [{ "type": ["string", "null"] }, { "type": "null" }] }), false, false, None), "string | null");
        assert_eq!(schema_type(&json!({ "type": "array", "items": { "type": "null" } }), false, false, None), "null[]");
    }

    #[test]
    fn a_number_is_written_as_javascript_writes_it() {
        for (n, text) in [(0.5, "0.5"), (-0.0, "0"), (-2.5, "-2.5"), (1.00000762939453125, "1.0000076293945312"), (1e-6, "0.000001"), (1e-7, "1e-7"), (1.602176634e-19, "1.602176634e-19"), (1e20, "100000000000000000000"), (123456789012345680000.0, "123456789012345680000"), (1e21, "1e+21"), (-1.5e300, "-1.5e+300")] {
            assert_eq!(js_number(&serde_json::Number::from_f64(n).unwrap()), text);
        }
        assert_eq!(js_number(&9007199254740991u64.into()), "9007199254740991");
    }

    #[test]
    fn codecs_give_a_family_another_type() {
        let a = analysis(json!([{ "name": "price", "type": { "kind": "decimal", "label": "numeric" } }, { "name": "at", "type": { "kind": "instant", "label": "timestamptz" } }]), json!([]), "many");
        let config = config::parse("js:\n  codecs:\n    decimal: number\n    instant: Temporal.Instant\n").unwrap();
        assert_eq!(printed(&a, Dialect::Postgres, &config).text(), "type Returns = { price: number; at: Temporal.Instant }[];\n");
        assert_eq!(printed(&a, Dialect::Postgres, &Default::default()).text(), "type Returns = { price: string; at: string }[];\n");
    }

    #[test]
    fn an_array_of_a_type_structured_as_an_array_nests_at_any_depth() {
        let bit = json!({ "kind": "array", "size": { "exact": 3 }, "element": { "type": { "kind": "boolean" } }, "label": "bit" });
        let float8 = json!({ "kind": "float", "exponent_bits": 11, "mantissa_bits": 52, "label": "float8" });
        let point = json!({ "kind": "struct", "fields": [{ "name": "x", "type": float8 }, { "name": "y", "type": float8 }], "label": "point" });
        let lseg = json!({ "kind": "array", "size": { "exact": 2 }, "element": { "type": point }, "label": "lseg" });
        let array_of = |label: &str, ty: &Value| json!({ "kind": "array", "label": label, "element": { "nullable": true, "type": ty } });
        let a = analysis(
            json!([
                { "name": "flags", "type": array_of("_bit", &bit) },
                { "name": "segments", "type": array_of("_lseg", &lseg) },
                // `array[flags, flags]`: a level the statement builds over the column's array.
                { "name": "stacked", "type": { "kind": "array", "label": "_bit", "element": { "type": array_of("_bit", &bit) } } },
            ]),
            json!([]),
            "many",
        );
        assert_eq!(
            printed(&a, Dialect::Postgres, &nested()).text(),
            "type Returns = {\n  flags: NestedArray<string | null>;\n  segments: NestedArray<{ x: number; y: number }[] | null>;\n  stacked: NestedArray<string | null>[];\n}[];\n"
        );
    }

    #[test]
    fn an_array_parameter_nests_at_any_depth_where_columns_do() {
        let int4 = json!({ "kind": "integer", "bits": 32, "label": "int4" });
        let a = analysis(json!([]), json!([{ "name": "cells", "type": { "kind": "array", "label": "_int4", "element": { "type": int4 } } }]), "none");
        assert_eq!(printed(&a, Dialect::Postgres, &Default::default()).text(), "type Params = { cells: number[] };\ntype Returns = void;\n");
        assert_eq!(printed(&a, Dialect::Postgres, &nested()).text(), "type Params = { cells: NestedArray<number> };\ntype Returns = void;\n");
        // An array of whole arrays, a domain's over `int4[]`, keeps one level outside them, which a parameter writes each of whole.
        let ints = json!({ "kind": "array", "label": "public._ints", "element": { "type": { "kind": "array", "label": "public.ints", "element": { "type": int4 } } } });
        let mut b = analysis(json!([]), json!([{ "name": "x", "type": ints }]), "none");
        b["domains"] = json!({ "public.ints": "_int4" });
        assert_eq!(printed(&b, Dialect::Postgres, &nested()).text(), "type Params = { x: NestedArray<number>[] };\ntype Returns = void;\n");
        // A JSON element may be an array itself, which a parameter writes whole.
        let docs = analysis(json!([]), json!([{ "name": "docs", "type": { "kind": "array", "label": "_jsonb", "element": { "type": { "kind": "json", "label": "jsonb" } } } }]), "none");
        assert_eq!(printed(&docs, Dialect::Postgres, &nested()).text(), printed(&docs, Dialect::Postgres, &Default::default()).text());
        // A column of it too, which `.run()` holds to one dimension under the flag.
        let column = analysis(json!([{ "name": "docs", "type": { "kind": "array", "label": "_jsonb", "element": { "nullable": true, "type": { "kind": "json", "label": "jsonb" } } } }]), json!([]), "many");
        assert_eq!(printed(&column, Dialect::Postgres, &nested()).text(), printed(&column, Dialect::Postgres, &Default::default()).text());
    }

    #[test]
    fn a_wide_type_breaks_over_lines_and_a_comment_documents_its_field() {
        let a = analysis(
            json!([
                { "name": "identifier", "type": { "kind": "integer", "bits": 32, "label": "int4" }, "comment": "The user's id" },
                { "name": "email_address", "type": { "kind": "string", "label": "text" } },
            ]),
            json!([]),
            "many",
        );
        assert_eq!(printed(&a, Dialect::Postgres, &Default::default()).returns, "{\n  /** The user's id */\n  identifier: number;\n  email_address: string;\n}[]");
        assert_eq!(format_type("{ a: string; b: number }", 10), "{\n  a: string;\n  b: number;\n}");
        assert_eq!(format_type("{ version: 2n; kinds: (1n | -2n)[] }", 26), "{\n  version: 2n;\n  kinds: (1n | -2n)[];\n}");
        assert_eq!(format_type(r#"import("geojson").Point & { srid: number }"#, 10), r#"import("geojson").Point & { srid: number }"#);
    }

    #[test]
    fn an_array_of_a_domain_over_an_array_type_holds_whole_arrays_at_each_level() {
        // `create domain ints as int4[]; create table d (x ints[] not null)`.
        let int4 = json!({ "kind": "integer", "bits": 32, "label": "int4" });
        let ints = json!({ "kind": "array", "label": "public._ints", "element": { "nullable": true, "type": { "kind": "array", "label": "public.ints", "element": { "nullable": true, "type": int4 } } } });
        let mut a = analysis(json!([{ "name": "x", "type": ints }]), json!([]), "many");
        a["domains"] = json!({ "public.ints": "_int4" });
        assert_eq!(column_kind(&with_bases(&ints, a["domains"].as_object().unwrap()), Dialect::Postgres), "{int[]}[]");
        assert_eq!(printed(&a, Dialect::Postgres, &Default::default()).returns, "{ x: ((number | null)[] | null)[] }[]");
        assert_eq!(printed(&a, Dialect::Postgres, &nested()).returns, "{ x: NestedArray<NestedArray<number | null> | null> }[]");
    }

    #[test]
    fn a_clickhouse_variant_is_whichever_of_its_types_its_value_has() {
        // `Variant(Array(UInt8), String)`, and a Variant with a member of no known type.
        let bytes = json!({ "kind": "array", "element": { "type": { "kind": "integer", "bits": 8, "unsigned": true, "label": "UInt8" } } });
        let a = analysis(
            json!([
                { "name": "v", "nullable": true, "type": { "kind": "union", "members": [bytes.clone(), { "kind": "string", "label": "String" }] } },
                { "name": "w", "nullable": true, "type": { "kind": "union", "members": [bytes, { "kind": "unknown" }] } },
            ]),
            json!([]),
            "many",
        );
        assert_eq!(printed(&a, Dialect::Clickhouse, &Default::default()).returns, "{ v: number[] | string | null; w: unknown | null }[]");
    }

    #[test]
    fn a_statement_the_database_refused_is_unknown() {
        let mut a = analysis(json!([]), json!([]), "many");
        a["diagnostics"] = json!([{ "message": "no", "start": 0, "length": 1, "code": 6 }]);
        assert_eq!(printed(&a, Dialect::Sqlite, &Default::default()).text(), "type Params = unknown;\ntype Returns = unknown;\n");
        assert_eq!(Printed::unknown().text(), "type Params = unknown;\ntype Returns = unknown;\n");
    }

    #[test]
    fn a_name_takes_quotes_where_it_is_no_identifier() {
        assert_eq!(ident("a b"), "\"a b\"");
        assert_eq!(ident("$ok_1"), "$ok_1");
        assert_eq!(bare_name(&json!({ "label": "app.\"Odd\"\"\"" })), "Odd\"");
        assert_eq!(bare_name(&json!({ "label": "public.vector" })), "vector");
    }

    #[test]
    fn an_array_of_a_union_of_arrays_takes_parentheses() {
        let list = |ty: Value, nullable: bool| json!({ "kind": "array", "element": { "type": ty, "nullable": nullable } });
        let maybe = |kind: &str| list(json!({ "kind": kind }), true);
        let either = list(json!({ "kind": "union", "members": [maybe("string"), maybe("float")] }), false);
        assert_eq!(render_type(&either, Dialect::Clickhouse, NO_CODECS), "((string | null)[] | (number | null)[])[]");
        assert_eq!(render_type(&list(maybe("float"), false), Dialect::Clickhouse, NO_CODECS), "(number | null)[][]");
    }

    #[test]
    fn a_json_schema_reads_as_its_type() {
        let schema = json!({ "type": "object", "properties": { "a": { "type": "string" }, "b": { "type": ["integer", "null"] } }, "required": ["a"], "additionalProperties": false });
        assert_eq!(schema_type(&schema, false, false, None), "{ a: string; b?: number | null }");
        assert_eq!(schema_type(&json!({ "enum": ["x", 1, 1.5, true, null] }), false, false, None), r#""x" | 1 | 1.5 | true | null"#);
        // A primitive takes its own literals beside it, and no other member of a union of them.
        assert_eq!(schema_type(&json!({ "type": "array", "items": { "anyOf": [{ "type": "string" }, { "enum": ["auto", 1] }] } }), false, false, None), r#"(string | "auto" | 1)[]"#);
        assert_eq!(schema_type(&json!({ "anyOf": [{ "type": "string" }, { "enum": ["infinity", "-infinity"] }] }), false, false, None), "string");
        assert_eq!(schema_type(&json!({ "type": "object" }), false, false, None), "Record<string, Json>");
        // An array index comes first, as JavaScript orders an object's keys.
        let keyed = json!({ "type": "object", "properties": { "name": { "type": "string" }, "10": { "type": "null" }, "2": { "type": "boolean" }, "01": { "type": "null" } }, "required": ["name"], "additionalProperties": false });
        assert_eq!(schema_type(&keyed, false, false, None), r#"{ "2"?: boolean; "10"?: null; name: string; "01"?: null }"#);
        // A parameter's integer takes a BigInt, and holds the numbers beside it.
        assert_eq!(schema_type(&json!({ "type": "array", "items": { "type": ["integer", "number", "null"] } }), false, true, None), "(number | bigint | null)[]");
        assert_eq!(schema_type(&json!({ "type": "integer" }), false, false, None), "number");
        let int32 = json!({ "type": "integer", "format": "int32", "minimum": i32::MIN, "maximum": i32::MAX });
        // A decimal is the type a decimal column is, its NaN and infinities' text included, where the run time reads its digits.
        let decimal = json!({ "type": "object", "properties": { "n": { "anyOf": [{ "type": "number", "format": "decimal" }, { "enum": ["NaN", "Infinity", "-Infinity"] }] }, "d": { "type": ["number", "null"], "format": "decimal" } }, "required": ["n", "d"], "additionalProperties": false });
        let read = |schema: &Value, codec: &str| render_type(&json!({ "kind": "json", "schema": schema }), Dialect::Postgres, &json!({ "decimal": codec }));
        assert_eq!(read(&decimal, "string"), "{ n: string; d: string | null }");
        assert_eq!(read(&decimal, "number"), "{ n: number; d: number | null }");
        // Every number at a place a decimal may stand is its digits, in a union of objects as in one of numbers.
        let list = |alternatives: Value| json!({ "type": "array", "items": { "anyOf": alternatives } });
        let object = |properties: Value| json!({ "type": "object", "required": properties.as_object().unwrap().keys().collect::<Vec<_>>(), "properties": properties, "additionalProperties": false });
        let number = json!({ "type": "number", "format": "decimal" });
        assert_eq!(read(&list(json!([object(json!({ "p": number })), number])), "string"), "({ p: string } | string)[]");
        assert_eq!(read(&list(json!([number, int32])), "string"), "string[]");
        assert_eq!(read(&list(json!([object(json!({ "p": number, "id": { "type": "integer", "format": "int64" } })), object(json!({ "p": int32 })), { "type": "string" }])), "string"), "({ p: string; id: bigint } | { p: string } | string)[]");
        assert_eq!(read(&list(json!([object(json!({ "p": number })), object(json!({ "n": int32 })), { "type": "string" }])), "string"), "({ p: string } | { n: number } | string)[]");
        assert_eq!(read(&list(json!([number, { "type": "null" }, { "type": "string" }])), "string"), "(string | null)[]");
        // Beside JSON of any type it is the number JSON gives.
        assert_eq!(read(&list(json!([object(json!({ "p": number })), object(json!({ "p": true }))])), "string"), "({ p: number } | { p: Json })[]");
        assert_eq!(schema_type(&decimal, false, false, None), r#"{ n: number | "NaN" | "Infinity" | "-Infinity"; d: number | null }"#);
        assert_eq!(read(&json!({ "type": "number", "format": "decimal", "enum": [1.5, 2] }), "string"), "1.5 | 2");
        // A document that is a lone number is read from its own text.
        assert_eq!(read(&decimal["properties"]["n"], "string"), "string");
        // A signature over a codec's class is no `Json`.
        assert_eq!(read(&json!({ "type": "object", "properties": { "a": { "type": "string" } }, "required": ["a"], "additionalProperties": number }), "big.js"), "{ a: string; [key: string]: unknown }");
        assert!(!is_decimal_schema(json!({ "type": "number", "format": "decimal", "enum": [1.5, 2] }).as_object().unwrap()));
        assert_eq!(json_decimal(Dialect::Postgres, &json!({ "decimal": "big.js" })).as_deref(), Some("decimal:big.js"));
        assert_eq!(json_decimal(Dialect::Mysql, &json!({})).as_deref(), Some("decimal"));
        assert_eq!(json_decimal(Dialect::Sqlite, &json!({})), None);
        assert_eq!(literal_type(&json!({ "b": 1, "1": 2 }), false, None), r#"{ "1": 2; b: 1 }"#);
    }

    #[test]
    fn postgres_composite_column_kind_carries_its_label() {
        let row = json!({
            "kind": "struct",
            "label": "public.users",
            "fields": [
                { "name": "id", "type": { "kind": "integer", "bits": 32, "label": "int4" } },
                { "name": "boxes", "type": { "kind": "array", "label": "_box", "element": { "type": { "kind": "struct", "label": "box", "fields": [] } } } }
            ]
        });
        assert_eq!(column_kind(&row, Dialect::Postgres), r#"("public.users",["id","int"],["boxes","box[]",";"])"#);
        let unlabeled = json!({ "kind": "struct", "fields": [{ "name": "a", "type": { "kind": "string" } }] });
        assert_eq!(column_kind(&unlabeled, Dialect::Postgres), r#"(["a","text"])"#);
    }

    #[test]
    fn mysql_error_codes_cover_every_narrowed_name_and_match_the_js_list() {
        let errors_rs = include_str!("../../mysql/src/errors.rs");
        for code in ["ER_DUP_ENTRY", "ER_DUP_ENTRY_WITH_KEY_NAME", "ER_NO_REFERENCED_ROW_2", "ER_ROW_IS_REFERENCED_2", "ER_CHECK_CONSTRAINT_VIOLATED", "ER_BAD_NULL_ERROR", "ER_NO_DEFAULT_FOR_FIELD"] {
            assert!(errors_rs.contains(code), "{code} in engine/mysql/src/errors.rs");
            assert!(mysql_errno(code).is_some(), "{code} mapped");
        }
        let narrowed = json!({ "ER_DUP_ENTRY": { "key": ["users.PRIMARY"] } });
        assert_eq!(
            query_error_type(Dialect::Mysql, narrowed.as_object()).unwrap(),
            "import(\"reylo\").MysqlQueryError<{\n  1062: { key: \"users.PRIMARY\" };\n}>"
        );
        let sqlite = json!({ "SQLITE_CONSTRAINT_UNIQUE": { "columns": ["a, b"] } });
        assert_eq!(
            query_error_type(Dialect::Sqlite, sqlite.as_object()).unwrap(),
            "import(\"reylo\").SqliteQueryError<{\n  \"SQLITE_CONSTRAINT_UNIQUE\": { columns: readonly [\"a\", \"b\"] };\n}>"
        );
    }

    #[test]
    fn export_names_and_reylo_imports_match_query_module() {
        assert_eq!(export_name("get_user").as_deref(), Some("getUser"));
        assert_eq!(export_name("get-user").as_deref(), Some("getUser"));
        assert_eq!(export_name("HTTPStatus").as_deref(), Some("httpStatus"));
        assert_eq!(export_name("list users.v2").as_deref(), Some("listUsersV2"));
        assert_eq!(export_name("1st"), None);
        assert_eq!(export_name("é"), None);
        assert_eq!(reylo_import(&["{ Json: string }", r#""Json""#, "/* JsonInput */"]), r#"import type { Query, QueryColumns } from "reylo";"#);
        assert_eq!(reylo_import(&["{ a: Json; b: NestedArray<number> }"]), r#"import type { Json, NestedArray, Query, QueryColumns } from "reylo";"#);
    }

    #[test]
    fn leading_comments_and_doc_comments_match_js() {
        let lead = leading_comment("-- One user, by id.\nselect id from users\n", Dialect::Sqlite);
        assert_eq!(lead.prose, "One user, by id.");
        assert_eq!(statement_after("-- One user, by id.\nselect id from users\n", &lead), "select id from users");
        assert_eq!(
            full_doc_comment("One user.", Some("select ```1```"), None, ""),
            "/**\n * One user.\n *\n * ````sql\n * select ```1```\n * ````\n */\n"
        );
    }

    #[test]
    fn never_renders_as_never() {
        let never = json!({ "kind": "never" });
        let arr = json!({ "kind": "array", "element": { "type": { "kind": "never" } } });
        let row = json!({ "kind": "struct", "fields": [{ "name": "xs", "type": arr }] });
        for dialect in [Dialect::Postgres, Dialect::Mysql, Dialect::Sqlite, Dialect::Sqlserver, Dialect::Clickhouse] {
            assert_eq!(render_type(&never, dialect, NO_CODECS), "never", "{dialect:?}");
            assert_eq!(render_param_type(&never, dialect, false, None, NO_CODECS), "never", "{dialect:?}");
            assert_eq!(render_type(&arr, dialect, NO_CODECS), "never[]", "{dialect:?}");
            assert_eq!(render_param_type(&row, dialect, false, Some(&json!([{"written": "never[]"}])), NO_CODECS), "{ xs: never[] }", "{dialect:?}");
        }
        // `{"not": {}}` never admits arrays or numbers, so decimal decoding in unions stays on.
        assert!(!admits_array(&json!({ "not": {} })));
        let decimal_or_never = json!({ "type": "array", "items": { "anyOf": [{ "type": "number", "format": "decimal" }, { "not": {} }] } });
        assert_eq!(render_type(&json!({ "kind": "json", "schema": decimal_or_never }), Dialect::Postgres, NO_CODECS), "string[]");
        // `allow_nested_arrays: true` preserves `never[]` and `[]` instead of widening to `NestedArray<never>`.
        let pg_never_arr = mark_nesting(&json!({ "kind": "array", "label": "_never", "element": { "type": { "kind": "never" } } }), false);
        assert_eq!(render_type(&pg_never_arr, Dialect::Postgres, NO_CODECS), "never[]");
        let pg_never_param = mark_nesting(&json!({ "kind": "array", "label": "_never", "element": { "type": { "kind": "never" } } }), true);
        assert_eq!(render_param_type(&pg_never_param, Dialect::Postgres, false, None, NO_CODECS), "never[]");
        let json_empty = mark_nesting(&json!({ "kind": "json", "schema": { "$schema": "https://json-schema.org/draft/2020-12/schema", "type": "array", "items": { "not": {} } } }), false);
        assert_eq!(render_type(&json_empty, Dialect::Postgres, NO_CODECS), "[]");
        let json_false = mark_nesting(&json!({ "kind": "json", "schema": { "$schema": "https://json-schema.org/draft/2020-12/schema", "type": "array", "items": false } }), false);
        assert_eq!(render_type(&json_false, Dialect::Postgres, NO_CODECS), "[]");
        // Optional `never` fields on ordinary Postgres composites render as optional (`b?: never`).
        let opt_composite = json!({ "kind": "struct", "label": "public.box", "fields": [{ "name": "a", "type": { "kind": "integer", "bits": 32, "label": "int4" } }, { "name": "b", "type": { "kind": "never" }, "optional": true }] });
        assert_eq!(render_param_type(&opt_composite, Dialect::Postgres, false, None, NO_CODECS), "{ a: number; b?: never }");
    }
}
