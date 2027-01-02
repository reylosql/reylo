//! A query module's statement (src/statement.ts, `Statement`): its text and what the run time needs
//! of it, with the function that reads each column and the one that writes each parameter named
//! outright, from the types the analysis found. `src/resolve-*.ts` makes the same choices as the
//! program runs, for a query defined by hand, and `tests/module-pieces.test.ts` holds the two to
//! each other.

use crate::ts_module::{
    compiled_text, element_kind, json_plan_codecs, plan_columns, literal, module_codecs, module_inputs, module_libraries, module_non_finite, reads_exactly, row_source,
    whole_array_kind, ModuleInput,
};
use crate::typescript::{bare_name, column_kind, holds_whole_arrays, is_mysql_set, is_row_kind, is_true, items, js_string, kind};
use reylo_engine_core::api::utf16_offset;
use reylo_engine_core::dialect::Dialect;
use serde_json::{json, Value};
use std::collections::BTreeSet;

/// The form of the statement a module or a generated file passes to `query(...)`, which refuses any
/// other: src/module.ts, `FORMAT`, says when to raise the two.
pub(crate) const FORMAT: u32 = 1;

/// The exports of `"reylo/module"` a statement uses, each written as the module names it.
struct Pieces<'a> {
    prefix: &'a str,
    used: BTreeSet<&'static str>,
}

const NONE: &str = "undefined";

impl Pieces<'_> {
    fn name(&mut self, piece: &'static str) -> String {
        self.used.insert(piece);
        format!("{}{piece}", self.prefix)
    }

    /// A call of a piece that makes a reader or a writer, its last arguments left off where each is undefined. A bundler drops it with the query it is made for.
    fn call(&mut self, piece: &'static str, args: &[String]) -> String {
        let given = args.iter().rposition(|a| a != NONE).map_or(0, |at| at + 1);
        format!("/* @__PURE__ */ {}({})", self.name(piece), args[..given].join(", "))
    }
}

fn or_none(of: Option<String>) -> String {
    of.unwrap_or_else(|| NONE.into())
}

fn string_or_none(v: Option<&Value>) -> String {
    or_none(v.and_then(Value::as_str).map(js_string))
}

/// An array whose entries may be absent, as a hole where one is; nothing where every one is.
fn sparse(entries: Vec<Option<String>>) -> Option<String> {
    let last = entries.iter().rposition(Option::is_some)?;
    Some(format!("[{}]", entries.into_iter().take(last + 1).map(Option::unwrap_or_default).collect::<Vec<_>>().join(", ")))
}

fn is_rare_kind(kind: &str) -> bool {
    is_row_kind(kind)
        || kind.starts_with("range:")
        || kind.starts_with("multirange:")
        || matches!(kind, "point" | "line" | "lseg" | "box" | "path" | "polygon" | "circle" | "hstore" | "money")
}

/// The members of a union, or the type alone.
fn members_of(t: &Value) -> Vec<&Value> {
    if kind(t) == "union" { items(&t["members"]).iter().collect() } else { vec![t] }
}

fn is_mysql_bits(t: &Value) -> bool {
    kind(t) == "array" && t["label"] == "bit" && t["size"]["exact"].as_u64() != Some(1)
}

// ---------------------------------------------------------------------------------------------
// Columns

/// The reader of a column's own kind; none where every driver gives its value.
fn reader(p: &mut Pieces<'_>, m: &ModuleInput<'_>, column: &Value, plan: &Value) -> Option<String> {
    let k = column_kind(&column["type"], m.dialect);
    match m.dialect {
        Dialect::Postgres => postgres_reader(p, m, &k, column.get("delimiter"), plan),
        Dialect::Sqlite => Some(match k.as_str() {
            "int" => p.name("sqliteReadInteger"),
            "int8" => p.name("sqliteReadBigInteger"),
            "text" => p.name("sqliteReadText"),
            "bool" => p.name("sqliteReadTruth"),
            "json" => p.name("sqliteReadDocument"),
            _ => p.call("sqliteClassReader", &[js_string(&k)]),
        }),
        Dialect::Mysql => Some(p.name(match k.as_str() {
            "int8" => "mysqlReadBigInteger",
            "bool" => "mysqlReadTruth",
            "bytes" => "mysqlReadBytes",
            // One of several types, a DATETIME among them, has its `T` too.
            k if k.split('|').any(|k| k == "timestamp") => "mysqlReadTimestamp",
            "json" => "mysqlReadDocument",
            "set" => "mysqlReadSet",
            "enum" => "mysqlReadLabel",
            "float[]" => "mysqlReadFloats",
            "geometry" => "mysqlReadGeometry",
            _ => return None,
        })),
        Dialect::Sqlserver => Some(p.name(match k.as_str() {
            "int8" => "mssqlReadBigInteger",
            "decimal" => "mssqlReadDecimal",
            "json" => "mssqlReadDocument",
            _ => return None,
        })),
        Dialect::Clickhouse => None,
    }
}

/// The reader of a Postgres scalar's text; none where the text is the value.
fn scalar_reader(kind: &str) -> Option<&'static str> {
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
        _ => return None,
    })
}

fn postgres_reader(p: &mut Pieces<'_>, m: &ModuleInput<'_>, k: &str, delimiter: Option<&Value>, plan: &Value) -> Option<String> {
    let exact = reads_exactly(k, plan);
    let element = element_kind(k);
    let delim = string_or_none(delimiter);
    if is_rare_kind(element) || whole_array_kind(element).is_some() {
        let nested = if m.allow_nested_arrays { "true" } else { NONE };
        // The third argument stands where the fourth does.
        let exact = if exact || m.allow_nested_arrays { exact.to_string() } else { NONE.into() };
        return Some(p.call("kindReader", &[js_string(k), delim, exact, nested.into()]));
    }
    let scalar = match element {
        "json" if exact => Some("readExactJson"),
        element => scalar_reader(element),
    }
    .map(|name| p.name(name));
    if element == k {
        return scalar;
    }
    // An array of JSON is held to its dimensions whatever the project allows: its value can't tell a level from a JSON array.
    let depth = if m.allow_nested_arrays && element != "json" {
        "Infinity".to_string()
    } else {
        match (k.len() - element.len()) / 2 {
            1 => NONE.into(),
            depth => depth.to_string(),
        }
    };
    let delim = if delim == NONE && depth != NONE { js_string(",") } else { delim };
    Some(p.call("arrayReader", &[or_none(scalar), delim, depth]))
}

/// The reader of a kind's text inside a document (src/resolve-*.ts, `inside`); none where the text is
/// the value.
fn inside(p: &mut Pieces<'_>, dialect: Dialect, kind: &str) -> Option<String> {
    match (dialect, kind) {
        (Dialect::Mysql, "bytes") => Some(p.name("mysqlReadWrittenBytes")),
        (Dialect::Mysql, "bool") => Some(p.name("mysqlReadWrittenBit")),
        (Dialect::Mysql, "timestamp") => Some(p.name("mysqlReadWrittenTimestamp")),
        (Dialect::Mysql, "time") => Some(p.name("mysqlReadWrittenTime")),
        (Dialect::Mysql, "set") => Some(p.name("mysqlReadSet")),
        (Dialect::Mysql, "enum") => Some(p.name("mysqlReadLabel")),
        (Dialect::Sqlite, "bool") => Some(p.name("sqliteReadTruth")),
        (Dialect::Sqlserver, "bytes") => Some(p.name("mssqlReadWrittenBytes")),
        (Dialect::Sqlserver, "timestamp" | "timestamptz" | "time") => Some(p.name("mssqlReadWrittenTime")),
        (Dialect::Postgres, kind) if is_rare_kind(kind) => Some(p.call("kindReader", &[js_string(kind)])),
        (Dialect::Postgres, kind) => scalar_reader(kind).map(|name| p.name(name)),
        _ => None,
    }
}

/// `read` with what the project's codecs and its document's numbers put around it.
fn wrapped(p: &mut Pieces<'_>, m: &ModuleInput<'_>, k: &str, read: Option<String>, plan: &Value, codec: Option<&Value>, libraries: &str) -> Option<String> {
    let mut read = read;
    if !plan.is_null() {
        let inner = if k == "json" && reads_exactly(k, plan) { p.name("readExactJson") } else { read.unwrap_or_else(|| "(v) => v".into()) };
        let mut codecs = Vec::new();
        json_plan_codecs(plan, &mut codecs);
        // A tuple a schema describes, beside a SQL array, is told from it by that schema.
        let matches = if holds(plan, &|key, _| key == "nested") { p.name("describes") } else { NONE.into() };
        let columns = plan_columns(plan);
        read = Some(if !columns.is_empty() {
            let readers: Vec<String> = columns.into_iter().filter_map(|kind| Some(format!("{}: {}", js_string(kind), inside(p, m.dialect, kind)?))).collect();
            let readers = if readers.is_empty() { "{}".into() } else { format!("{{ {} }}", readers.join(", ")) };
            p.call("columnNumbersReader", &[inner, literal(plan), readers, libraries.into(), matches])
        } else if codecs.is_empty() {
            p.call("numbersReader", &[inner, literal(plan), matches])
        } else {
            p.call("codedNumbersReader", &[inner, literal(plan), libraries.into(), matches])
        });
    }
    match codec {
        Some(codec) => Some(p.call("codedReader", &[or_none(read), literal(codec), libraries.into()])),
        None => read,
    }
}

/// The number a driver is told a column's type by: a Postgres built-in type's oid, one of each kind
/// whose values are converted, and MySQL's protocol type of a DATE, a document, a GEOMETRY, and a
/// number that may be a BIGINT by the values bound (src/statement.ts, `oids`).
fn type_number(dialect: Dialect, k: &str) -> Option<u32> {
    if dialect == Dialect::Mysql {
        return match k {
            "date" => Some(10),
            "timestamp" => Some(12),
            "json" => Some(245),
            "geometry" | "unknown" => Some(255),
            _ if k != "int8" && k.split('|').any(|k| k == "int8") => Some(8),
            _ => None,
        };
    }
    if dialect != Dialect::Postgres {
        return None;
    }
    let (element, array) = match k.strip_suffix("[]") {
        Some(element) => (element, true),
        None => (k, false),
    };
    let (one, many) = match element {
        "bool" => (16, 1000),
        "bytes" => (17, 1001),
        "int8" => (20, 1016),
        "int" => (26, 1028),
        "json" => (3802, 3807),
        "point" => (600, 1017),
        "lseg" => (601, 1018),
        "path" => (602, 1019),
        "box" => (603, 1020),
        "polygon" => (604, 1027),
        "line" => (628, 629),
        "float" => (701, 1022),
        "circle" => (718, 719),
        "money" => (790, 791),
        "date" => (1082, 1182),
        "timestamp" => (1114, 1115),
        "timestamptz" => (1184, 1185),
        "interval" => (1186, 1187),
        "range:int" => (3904, 3905),
        "range:decimal" => (3906, 3907),
        "range:timestamp" => (3908, 3909),
        "range:timestamptz" => (3910, 3911),
        "range:date" => (3912, 3913),
        "range:int8" => (3926, 3927),
        "multirange:int" => (4451, 6150),
        "multirange:decimal" => (4532, 6151),
        "multirange:timestamp" => (4533, 6152),
        "multirange:timestamptz" => (4534, 6153),
        "multirange:date" => (4535, 6155),
        "multirange:int8" => (4536, 6157),
        _ => return None,
    };
    Some(if array { many } else { one })
}

// ---------------------------------------------------------------------------------------------
// Parameters

/// The writer of a JSON document, on every database that has one.
fn json_writer(p: &mut Pieces<'_>, dialect: Dialect) -> Option<String> {
    Some(p.name(match dialect {
        Dialect::Postgres => "writeJsonText",
        Dialect::Mysql => "mysqlWriteDocument",
        Dialect::Sqlite => "sqliteWriteDocument",
        Dialect::Sqlserver => "mssqlWriteDocument",
        Dialect::Clickhouse => return None,
    }))
}

/// The writer of a value of a parameter's type; none where every driver binds the value as it is.
fn writer(p: &mut Pieces<'_>, dialect: Dialect, input: &Value) -> Option<String> {
    let t = &input["type"];
    let k = input["kind"].as_str().unwrap_or("text");
    if dialect == Dialect::Clickhouse {
        return None;
    }
    if kind(t) == "never" {
        return Some(p.name("writeNever"));
    }
    if kind(t) == "json" {
        return json_writer(p, dialect);
    }
    match dialect {
        Dialect::Postgres => postgres_writer(p, t, k, input.get("delimiter")),
        Dialect::Mysql => Some(mysql_writer(p, t, k)),
        Dialect::Sqlite => Some(p.name(match k {
            "bytes" => "writeBytes",
            "date" | "timestamp" => "writeWallClock",
            "int8" => "sqliteWriteBigInteger",
            _ if integers_only(t) => "sqliteWriteInteger",
            _ => "sqliteWriteValue",
        })),
        Dialect::Sqlserver => Some(p.name(match k {
            _ if matches!(bare_name(t).as_str(), "tinyint" | "smallint" | "int") => "mssqlWriteWhole",
            "bytes" => "writeBytes",
            "date" | "timestamp" => "writeWallClock",
            "timestamptz" => "writeInstant",
            "int8" | "float" | "decimal" => "mssqlWriteNumber",
            _ => return None,
        })),
        Dialect::Clickhouse => None,
    }
}

fn postgres_writer(p: &mut Pieces<'_>, t: &Value, k: &str, delimiter: Option<&Value>) -> Option<String> {
    if kind(t) != "array" || !k.ends_with("[]") {
        return postgres_scalar_writer(p, t, k);
    }
    let delim = string_or_none(delimiter);
    if holds_whole_arrays(t) {
        return Some(p.call("wholeArrayWriter", &[literal(&t["element"]["type"]), delim]));
    }
    let mut inner = t;
    let mut rest = k;
    while let Some(shorter) = rest.strip_suffix("[]") {
        rest = shorter;
        if kind(inner) == "array" {
            inner = &inner["element"]["type"];
        }
    }
    if kind(inner) == "never" {
        return Some(p.call("literalWriter", &[literal(t)]));
    }
    let scalar = postgres_scalar_writer(p, inner, rest);
    // An element that is a JavaScript array itself is told from a level of the array by its kind.
    let own = matches!(rest, "json" | "vector" | "lseg" | "polygon") || rest.starts_with("multirange:");
    let element = if own { js_string(rest) } else { NONE.into() };
    let delim = if delim == NONE && own { js_string(",") } else { delim };
    Some(p.call("arrayWriter", &[or_none(scalar), delim, element]))
}

fn postgres_scalar_writer(p: &mut Pieces<'_>, t: &Value, k: &str) -> Option<String> {
    if kind(t) == "json" {
        return Some(p.name("writeJsonText"));
    }
    Some(match k {
        "vector" => p.call("vectorWriter", &[js_string(&bare_name(t))]),
        "hstore" => p.name("writeHstore"),
        "money" => p.name("writeMoney"),
        "bytes" => p.name("writeBytes"),
        "timestamptz" => p.name("writeTimestamptz"),
        "date" | "timestamp" => p.name("writeDate"),
        "interval" => p.name("writeInterval"),
        "decimal" if kind(t) == "decimal" && !(is_true(&t["nan"]) && is_true(&t["infinity"])) => p.call("numericWriter", &[is_true(&t["nan"]).to_string()]),
        "float" | "unknown" => p.name("writeFloat"),
        _ if is_rare_kind(k) => p.call("literalWriter", &[literal(t)]),
        _ => return None,
    })
}

fn mysql_writer(p: &mut Pieces<'_>, t: &Value, k: &str) -> String {
    if is_mysql_set(t) {
        let element = &t["element"]["type"];
        let labels: Vec<&Value> = items(&element["values"]).iter().map(|v| &v["value"]).collect();
        return if kind(element) == "enum" { p.call("mysqlSetWriter", &[json!(labels).to_string()]) } else { p.call("mysqlSetWriter", &[]) };
    }
    if kind(t) == "array" && bare_name(t) == "vector" {
        return p.name("mysqlWriteVector");
    }
    if let Some(bits) = members_of(t).into_iter().find(|t| is_mysql_bits(t)) {
        let width = bits["size"]["exact"].as_u64().map_or(NONE.into(), |width| width.to_string());
        return if k == "bytes" { p.call("mysqlBitWriter", &[width]) } else { p.call("mysqlBitWriter", &[width, "true".into()]) };
    }
    match k {
        // MySQL reads the text 0 as the YEAR 2000, and the number 0 as 0000.
        "int" | "int8" if bare_name(t) != "year" => p.name("mysqlWriteInteger"),
        // One compared with a YEAR, or with a date's, may be any year.
        "int" | "int8" if !t["max"].is_null() => p.name("mysqlWriteYear"),
        "date" => p.name("mysqlWriteDate"),
        "timestamp" => p.name(if kind(t) == "instant" { "mysqlWriteInstant" } else { "mysqlWriteDateTime" }),
        "bytes" => p.name("writeBytes"),
        "unknown" => p.name("mysqlWriteAny"),
        _ => p.name(match kind(t) {
            "decimal" => "mysqlWriteDecimal",
            "duration" => "mysqlWriteTime",
            _ => "mysqlWriteValue",
        }),
    }
}

/// Whether every value a type holds that JavaScript gives as a number is a whole one.
fn integers_only(t: &Value) -> bool {
    let mut integer = false;
    for member in members_of(t) {
        let member = if matches!(kind(member), "literal" | "enum") { &member["type"] } else { member };
        match kind(member) {
            "integer" | "boolean" => integer = true,
            "string" | "bytes" | "null" => {}
            _ => return false,
        }
    }
    integer
}

/// Whether an object anywhere in `v` holds an entry `is` picks.
fn holds(v: &Value, is: &dyn Fn(&str, &Value) -> bool) -> bool {
    match v {
        Value::Object(entries) => entries.iter().any(|(key, v)| is(key, v) || holds(v, is)),
        Value::Array(items) => items.iter().any(|v| holds(v, is)),
        _ => false,
    }
}

fn names_format(schema: &Value) -> bool {
    holds(schema, &|key, v| key == "format" && v.is_string())
}

/// The check of a type every value of which one kind's takes; none where only `checkAny` does (src/checks.ts, `own`).
fn own_check(p: &mut Pieces<'_>, t: &Value, dialect: Dialect) -> Option<String> {
    let name = match kind(t) {
        "json" => "checkJson",
        "enum" if kind(&t["type"]) == "string" => "checkLabel",
        "array" if dialect == Dialect::Mysql && is_mysql_set(t) => "checkSet",
        "array" => {
            let element = &t["element"]["type"];
            if dialect != Dialect::Postgres || !column_kind(t, dialect).ends_with("[]") || holds_whole_arrays(t) || matches!(kind(element), "json" | "array") {
                return None;
            }
            let check = own_check(p, element, dialect)?;
            return Some(p.call("checkArray", &[check]));
        }
        "uuid" => "checkUuid",
        // A Postgres inet or cidr, an IPv4 or an IPv6 address, is its text.
        "union" if dialect == Dialect::Postgres && column_kind(t, dialect) == "text" => "checkPlain",
        "enum" | "literal" | "union" | "struct" | "range" | "multirange" | "map" | "unknown" | "never" => return None,
        "integer" if dialect == Dialect::Mysql && bare_name(t) == "year" => "checkYear",
        "duration" if dialect == Dialect::Mysql => "checkClock",
        "integer" if dialect == Dialect::Sqlite || !t["bits"].is_null() => "checkInteger",
        _ => match column_kind(t, dialect).as_str() {
            "float" => "checkFloat",
            "decimal" | "money" => "checkDecimal",
            "bool" => "checkBoolean",
            "text" if kind(t) == "string" => "checkText",
            "timestamptz" => "checkInstant",
            "timestamp" | "date" if dialect == Dialect::Mysql => "checkClock",
            "timestamp" | "date" => "checkDate",
            // A MySQL geometry is its bytes.
            "bytes" | "geometry" => "checkBytes",
            "interval" => "checkInterval",
            "vector" | "hstore" => return None,
            _ => "checkPlain",
        },
    };
    Some(p.name(name))
}

/// The check of a value of a type, or of a JSON value held to `schema` (src/checks.ts, `checkFor`).
fn check(p: &mut Pieces<'_>, t: &Value, dialect: Dialect, schema: Option<&Value>) -> String {
    match schema {
        Some(schema) => p.name(if names_format(schema) { "checkFormats" } else { "checkSchema" }),
        None => own_check(p, t, dialect).unwrap_or_else(|| p.name("checkAny")),
    }
}

/// A parameter's type as its writer reads it (src/resolve.ts, `writtenType`): without the schema or the list a
/// column's CHECK gives it or a row's member, which only its declaration shows and nothing checks at run time.
fn written_type(t: &Value) -> Value {
    fn bare(t: &mut Value) {
        match kind(t) {
            "json" => drop(t.as_object_mut().and_then(|t| t.remove("schema"))),
            "enum" | "literal" if t.get("label").is_none() => *t = t["type"].take(),
            // A SET's labels are the type's own, and checked.
            "array" if !is_mysql_set(t) => bare(&mut t["element"]["type"]),
            "struct" => t["fields"].as_array_mut().into_iter().flatten().for_each(|field| bare(&mut field["type"])),
            _ => {}
        }
    }
    let mut t = t.clone();
    bare(&mut t);
    t
}

/// The checks of a structured parameter's members, in their order.
fn member_checks(p: &mut Pieces<'_>, t: &Value, members: &Value, dialect: Dialect) -> String {
    let record = if kind(t) == "array" { &t["element"]["type"] } else { t };
    let fields = items(&record["fields"]).iter().filter(|f| f.get("name").is_some());
    let checks: Vec<String> = fields.zip(items(members)).map(|(f, member)| check(p, &f["type"], dialect, member.get("schema"))).collect();
    format!("[{}]", checks.join(", "))
}

/// The check of a parameter written `:p::type` on a database whose own cast changes a value it can't read (src/checks.ts, `castCheckFor`).
fn cast_check(p: &mut Pieces<'_>, cast: &str, t: &Value, dialect: Dialect) -> String {
    let base = cast.split_once('(').map_or(cast, |(base, _)| base.trim_end());
    if dialect != Dialect::Sqlserver {
        let signed = base.strip_suffix("unsigned").map_or(base, str::trim_end);
        let integer = match dialect {
            Dialect::Sqlite => base.to_ascii_lowercase().contains("int"),
            _ => matches!(signed, "" | "tinyint" | "smallint" | "int2" | "mediumint" | "int" | "integer" | "int4" | "bigint" | "int8" | "signed"),
        };
        if integer {
            return p.name("checkIntegerCast");
        }
        if base == "uuid" {
            return p.name("checkUuid");
        }
        if dialect == Dialect::Mysql && matches!(base, "date" | "time" | "datetime" | "timestamp") {
            return p.name("checkClockCast");
        }
    }
    check(p, t, dialect, None)
}

/// A parameter in its place among the statement's (src/statement.ts, `Param`).
fn param(p: &mut Pieces<'_>, m: &ModuleInput<'_>, name: &str, input: Option<&Value>, structured: Option<String>, libraries: &str) -> String {
    let Some(input) = input else { return format!("[{}, 1]", js_string(name)) };
    let dialect = js_string(m.dialect.name());
    let strict = input["nullable"] == Value::Bool(false);
    let t = &input["type"];
    if let Some(schema) = input.get("schema") {
        let json = or_none(json_writer(p, m.dialect));
        let formats = if names_format(schema) { p.name("schemaFormats") } else { NONE.into() };
        return format!("[{}, 2, {}]", js_string(name), p.call("schemaWriter", &[json, literal(schema), strict.to_string(), formats]));
    }
    let mut write;
    if let Some(members) = input.get("members") {
        let json = if m.dialect == Dialect::Postgres { or_none(json_writer(p, m.dialect)) } else { NONE.into() };
        let row = written_type(t);
        let checks = member_checks(p, &row, members, m.dialect);
        write = Some(p.call("rowsWriter", &[dialect.clone(), literal(&row), literal(members), checks, json, or_none(structured)]));
    } else {
        write = writer(p, m.dialect, input);
        if let Some(cast) = input.get("cast").and_then(Value::as_str) {
            let t = written_type(t);
            let check = cast_check(p, cast, &t, m.dialect);
            write = Some(p.call("castWriter", &[dialect.clone(), check, js_string(cast), literal(&t), or_none(write)]));
        }
    }
    if let Some(codec) = input.get("codec") {
        write = Some(p.call("codedWriter", &[or_none(write), literal(codec), dialect, libraries.into()]));
    }
    let nulls = if !strict || (kind(t) == "unknown" && input.get("members").is_none()) {
        1
    } else if kind(t) == "json" {
        2
    } else {
        0
    };
    match write {
        Some(write) => format!("[{}, {nulls}, {write}]", js_string(name)),
        None if nulls == 0 => format!("[{}]", js_string(name)),
        None => format!("[{}, {nulls}]", js_string(name)),
    }
}

fn holds_money(t: &Value) -> bool {
    match kind(t) {
        "opaque" => bare_name(t) == "money",
        "array" => holds_money(&t["element"]["type"]),
        "struct" => items(&t["fields"]).iter().any(|f| holds_money(&f["type"])),
        _ => false,
    }
}

/// A SQL Server placeholder's declaration (src/drivers-sqlserver.ts, `Declared`), from the type the analysis deduced for it.
fn declared(input: &Value) -> Option<String> {
    let t = &input["type"];
    let name = bare_name(t);
    // A time's scale, from its tick: `1/1000` is 3 digits past the second.
    let scale = || match t["tick"].as_str() {
        Some("1") => 0,
        Some(tick) => tick.strip_prefix("1/1").filter(|zeros| !zeros.is_empty() && zeros.bytes().all(|b| b == b'0')).map_or(7, str::len),
        None => 7,
    };
    let text = kind(t) == "string";
    // The code page of a text type: its name where it writes a character in one byte.
    let page = || match t["encoding"].as_str() {
        _ if !text => None,
        Some("UTF-8") => None,
        Some(page) if page.starts_with("windows-") || page.starts_with("IBM") => Some(js_string(page)),
        _ => Some("2".to_string()),
    };
    let one = json!([name]);
    Some(
        match name.as_str() {
            "decimal" | "numeric" => t["precision"].as_u64().map_or_else(|| json!([name]), |precision| json!([name, precision, t["max_scale"].as_u64().unwrap_or(0)])),
            // A time held to its type is marked 2, but for a cast one, which its writer has cut to it.
            "time" | "datetime2" | "datetimeoffset" | "datetime" | "smalldatetime" => {
                let digits = (!name.ends_with("datetime")).then(|| scale().to_string());
                return sparse(vec![Some(js_string(&name)), digits, None, (!input["bindLength"].is_null() && input["cast"].is_null()).then(|| "2".to_string())]);
            }
            // A name is an nvarchar, and a JSON parameter its text, which the statement reads as an nvarchar(max).
            "sysname" | "nchar" | "nvarchar" | "char" | "varchar" | "binary" | "varbinary" => {
                let size = if text || kind(t) == "bytes" { t["size"]["exact"].as_u64().or_else(|| t["size"]["max"].as_u64()) } else { None };
                let held = input["bindLength"].as_u64();
                let parts = vec![
                    Some(js_string(if name == "sysname" { "nvarchar" } else { &name })),
                    held.or(size).map(|n| n.to_string()),
                    None,
                    held.map(|_| "1".to_string()),
                    page().filter(|_| name.contains("char") && !name.starts_with('n')),
                ];
                return sparse(parts);
            }
            "text" => return sparse(vec![Some(js_string(&name)), None, None, None, page()]),
            "json" | "jsonb" => json!(["nvarchar"]),
            "bit" | "tinyint" | "smallint" | "int" | "bigint" | "money" | "smallmoney" | "float" | "real" | "ntext" | "image" | "uniqueidentifier" | "date" | "xml" => one,
            _ => return None,
        }
        .to_string(),
    )
}

/// The type a ClickHouse placeholder names, `{id:UInt64}`, at its mark in the compiled text.
fn placeholder(text: &str, mark: [usize; 2]) -> Option<(String, String)> {
    let units: Vec<u16> = text.encode_utf16().skip(mark[0]).take(mark[1].checked_sub(mark[0])?).collect();
    let written = String::from_utf16(&units).ok()?;
    let (name, t) = written.strip_prefix('{')?.strip_suffix('}')?.split_once(':')?;
    Some((name.trim().to_string(), t.trim().to_string()))
}

// ---------------------------------------------------------------------------------------------

/// The object a module passes to `query(...)`, and the exports of `"reylo/module"` it uses, each
/// written after `prefix`. `sql` is the expression that holds the compiled text.
pub(crate) fn module_statement(m: &ModuleInput<'_>, sql: &str, prefix: &str, multiline: bool) -> (String, BTreeSet<&'static str>) {
    let mut p = Pieces { prefix, used: BTreeSet::new() };
    let dialect = m.dialect;
    let text = compiled_text(m.analysis);
    let columns = items(&m.analysis["columns"]);
    let names: Vec<String> = columns.iter().map(|c| c["name"].as_str().unwrap_or_default().to_string()).collect();
    let kinds: Vec<String> = columns.iter().map(|c| column_kind(&c["type"], dialect)).collect();
    let inputs = module_inputs(m);
    let codecs = module_codecs(m);
    let plans = module_non_finite(m);
    let libraries = module_libraries(m);
    let mut handed: Vec<&str> = Vec::new();
    if libraries.iter().any(|l| l != "ip-address") {
        handed.push("decimal: ReyloDecimal");
    }
    if libraries.iter().any(|l| l == "ip-address") {
        handed.push("inet: ReyloIpAddress");
    }
    let handed = if handed.is_empty() { NONE.to_string() } else { format!("{{ {} }}", handed.join(", ")) };

    let order: Vec<&str> = items(&m.analysis["rewritten"]["order"]).iter().filter_map(Value::as_str).collect();
    let structured = |name: &str| {
        let lists = items(items(&m.analysis["structured"]).iter().find(|s| s["name"] == name).map(|s| &s["lists"])?);
        let at = |v: &Value| utf16_offset(&text, v.as_u64().unwrap_or(0) as usize);
        let lists: Vec<Value> = lists.iter().map(|l| json!({ "start": at(&l["start"]), "end": at(&l["end"]), "entries": l["entries"] })).collect();
        Some(literal(&json!({ "name": name, "lists": lists })))
    };
    // A name used again is bound at each of its places, with the value of its first.
    let params: Vec<String> = order
        .iter()
        .enumerate()
        .map(|(i, name)| match order.iter().position(|n| n == name) {
            Some(first) if first < i => first.to_string(),
            _ => param(&mut p, m, name, inputs.get(*name), structured(name), &handed),
        })
        .collect();

    let value = is_true(&m.analysis["value"]);
    let plan = |i: usize| plans.get(i).unwrap_or(&Value::Null);
    let read: Vec<Option<String>> = columns
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let own = reader(&mut p, m, c, plan(i));
            wrapped(&mut p, m, &kinds[i], own, plan(i), codecs.get(&names[i]), &handed)
        })
        .collect();
    let repeated = names.iter().enumerate().any(|(i, name)| names[..i].contains(name));
    let rows = dialect == Dialect::Postgres && kinds.iter().any(|k| is_row_kind(element_kind(k)));
    let live = rows.then(|| {
        let of: Vec<Value> = columns
            .iter()
            .zip(&kinds)
            .map(|(c, k)| match c.get("delimiter").filter(|d| !d.is_null()) {
                Some(d) => json!([c["name"], k, d]),
                None => json!([c["name"], k]),
            })
            .collect();
        let around: Vec<Option<String>> = (0..columns.len())
            .map(|i| {
                let codec = codecs.get(&names[i]);
                if !is_row_kind(element_kind(&kinds[i])) || (codec.is_none() && plan(i).is_null()) {
                    return None;
                }
                wrapped(&mut p, m, &kinds[i], Some("read".into()), plan(i), codec, &handed).map(|read| format!("(read) => {read}"))
            })
            .collect();
        let around = or_none(sparse(around));
        // Which of them read the texts of their documents' numbers.
        let exact = or_none(sparse((0..columns.len()).map(|i| (is_row_kind(element_kind(&kinds[i])) && reads_exactly(&kinds[i], plan(i))).then(|| "true".into())).collect()));
        let nested = if m.allow_nested_arrays { "true" } else if around == NONE { NONE } else { "false" };
        p.call("liveRows", &[literal(&Value::Array(of)), nested.into(), around, exact])
    });
    let money = inputs.iter().find(|(_, input)| dialect == Dialect::Postgres && holds_money(&input["type"]));
    let before = money.map(|(name, _)| p.call("moneyCheck", &[js_string(name)]));
    let coded = !codecs.is_empty() || inputs.values().any(|i| i.get("codec").is_some()) || plans.iter().any(|plan| {
        let mut of = Vec::new();
        json_plan_codecs(plan, &mut of);
        !of.is_empty()
    });
    let count = match m.analysis["cardinality"].as_str().unwrap_or("many") {
        "none" => Some("0"),
        "one" => Some("1"),
        "at_most_one" => Some("2"),
        _ => None,
    };
    let outer = m.analysis.get("outer").filter(|v| !v.is_null()).map(|o| {
        let mut outer = o.clone();
        for place in ["end", "with"] {
            if let Some(at) = o.get(place).and_then(Value::as_u64) {
                outer[place] = json!(utf16_offset(&text, at as usize));
            }
        }
        outer.to_string()
    });
    let declare = match dialect {
        Dialect::Sqlserver => sparse(order.iter().map(|name| inputs.get(*name).and_then(declared)).collect()),
        // One for each name, as each is bound, however many places it has.
        Dialect::Clickhouse => {
            let places: Vec<(String, String)> = m.marks.iter().flatten().filter_map(|mark| placeholder(&text, *mark)).collect();
            sparse(order.iter().map(|name| places.iter().find(|(n, _)| n == name).map(|(_, t)| js_string(t))).collect())
        }
        _ => None,
    };
    let described = (dialect == Dialect::Clickhouse).then(|| sparse(columns.iter().map(|c| c["described"].as_str().map(js_string)).collect())).flatten();
    // Whether a column may need a SQLite INTEGER as a BigInt.
    let bigints = dialect == Dialect::Sqlite && (columns.is_empty() || kinds.iter().any(|k| k == "unknown" || k == "int|float" || k.split('|').any(|k| k == "int8")));
    let one = |given: bool| given.then(|| "1".to_string());
    let fields = [
        ("dialect", Some(js_string(dialect.name()))),
        ("sql", Some(sql.to_string())),
        ("source", Some(js_string(m.source))),
        ("bare", one(!m.sqlcommenter)),
        ("params", Some(format!("[{}]", params.join(", ")))),
        // A statement that returns rows of no columns (`select from t`) returns an empty object for each.
        ("row", (!names.is_empty() || count != Some("0")).then(|| if value { "(v) => v[0]".into() } else { row_source(&names) })),
        ("names", (value || repeated).then(|| json!(names).to_string())),
        ("read", sparse(read)),
        ("oids", sparse(kinds.iter().map(|k| type_number(dialect, k).map(|n| n.to_string())).collect())),
        ("live", live),
        ("count", count.map(String::from)),
        ("readOnly", one(is_true(&m.analysis["readOnly"]))),
        ("before", before),
        ("key", m.analysis.get("key").filter(|v| !v.is_null()).map(Value::to_string)),
        ("ordered", one(is_true(&m.analysis["ordered"]))),
        ("outer", outer.filter(|_| count.is_none())),
        ("marks", m.marks.as_ref().filter(|_| dialect == Dialect::Mysql && !order.is_empty()).map(|marks| json!(marks).to_string())),
        ("sqlMode", m.analysis.get("sqlMode").filter(|v| !v.is_null()).map(Value::to_string)),
        ("bigints", one(bigints)),
        ("declare", declare),
        ("columns", described),
        ("codecRuntime", coded.then(|| p.name("codecRuntime"))),
    ];
    let written: Vec<String> = fields.into_iter().filter_map(|(name, value)| value.map(|v| if v == name { v } else { format!("{name}: {v}") })).collect();
    let statement = if multiline {
        format!("{{\n{}}}", written.into_iter().map(|f| format!("  {f},\n")).collect::<String>())
    } else {
        format!("{{ {} }}", written.join(", "))
    };
    (statement, p.used)
}
