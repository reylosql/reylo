use super::{field, literal, pascal, Module};
use crate::typescript::{items, kind};
use reylo_engine_core::config::{BloodCodecs, BloodDate, BloodDateTime, BloodDecimal, BloodInstant, BloodJson, BloodTime, BloodUuid};
use reylo_engine_core::dialect::Dialect;
use serde_json::Value;
use std::collections::BTreeSet;

/// JSON of any shape, which keeps every digit of a number.
const ANY_JSON: &str = "std.json.Value";

/// How a value is read from the driver's `sql.Val`.
#[derive(Clone)]
enum Read {
    /// Through its `sql.FromVal`, which reads an `Option` of it too.
    FromVal,
    /// By a helper.
    By(&'static str),
    /// From a Postgres array's text, element by element.
    Elements { element: Box<Ty>, nullable: bool },
}

/// A Blood type: how it is spelled, read and bound.
#[derive(Clone)]
pub(super) struct Ty {
    blood: String,
    read: Read,
    /// The `sql.Val` of a value, `@` standing for it.
    bind: String,
    /// Its text as Postgres reads it, which an array's element and a `::rows` member are sent as.
    text: Option<String>,
    /// Its reader as an element of a Postgres array.
    element: Option<Read>,
    /// Its JSON as a `::rows` member.
    json: Option<String>,
    /// An enum the module defines, which copies.
    copy: bool,
}

impl Ty {
    fn new(blood: &str, read: Read, bind: &str) -> Self {
        Ty { blood: blood.into(), read, bind: bind.into(), text: None, element: None, json: None, copy: false }
    }

    /// A type Postgres is sent as text, with no type of its own, so that the server infers the
    /// parameter's as it did when Reylo analyzed the statement: `sql.int` says bigint, and
    /// `left(name, $1)` takes only an integer.
    fn text(blood: &str, read: Read, text: &str, element: Read) -> Self {
        Ty::new(blood, read, &format!("sql.text({text})")).with_text(text, element)
    }

    /// Inside JSON each value is a string of the same text, which `jsonb_to_record` reads by the
    /// column's own input function, so that a NaN or a long numeric arrives whole.
    fn with_text(self, text: &str, element: Read) -> Self {
        Ty { json: Some(format!("std.json.encode({text})")), text: Some(text.into()), element: Some(element), ..self }
    }

    fn with_json(self, json: &str) -> Self {
        Ty { json: Some(json.into()), ..self }
    }

    /// Any value, as the driver has it.
    fn val() -> Self {
        Ty::new("sql.Val", Read::FromVal, "@.clone()")
    }

    pub(super) fn name(&self, of: &Value) -> String {
        if of["nullable"] == true && self.blood != "sql.Val" { format!("Option<{}>", self.blood) } else { self.blood.clone() }
    }

    pub(super) fn read(&self, of: &Value, value: &str) -> String {
        let nullable = of["nullable"] == true;
        if self.blood == "sql.Val" {
            return format!("{value}.clone()");
        }
        match &self.read {
            Read::FromVal => format!("sql.FromVal.from_val({value})?"),
            Read::By(helper) if nullable => format!("reylo_opt({value}, {helper})?"),
            Read::By(helper) => format!("{helper}({value})?"),
            Read::Elements { element, nullable: holes } => {
                let one = Ty { read: element.element.clone().expect("checked where it is made"), ..(**element).clone() };
                let one = one.read(&serde_json::json!({ "nullable": holes }), "e");
                let list = format!("[{one} for e in reylo_elements({value})?]");
                if nullable { format!("if {value} is .Null {{ .None }} else {{ .Some({list}) }}") } else { list }
            }
        }
    }

    /// A parameter's field, and the `sql.Val` of it at `value`. What isn't copied is borrowed, so
    /// that a caller keeps the text or the list it passes, and is copied once here, since the
    /// checker takes a driver's result to hold what its values were made of.
    pub(super) fn param(&self, of: &Value, value: &str) -> (String, String) {
        let bind = |value: &str| self.bind.replace('@', value);
        let text = self.blood == "str";
        let bytes = self.blood == "Vec<u8>";
        if of["nullable"] == true && self.blood != "sql.Val" {
            let name = if self.copies() { format!("Option<{}>", self.blood) } else { format!("view Option<{}>", self.blood) };
            let some = bind(if text || bytes { "v.clone()" } else { "v" });
            return (name, format!("match {value} {{ .Some(v) => {some}, .None => sql.null() }}"));
        }
        if self.copies() {
            return (self.blood.clone(), bind(value));
        }
        if text {
            return ("view str".into(), bind(&format!("{value}.to_owned()")));
        }
        if bytes {
            return ("[u8]".into(), bind(&format!("{value}.to_vec()")));
        }
        if self.blood == "sql.Val" {
            return ("view sql.Val".into(), format!("{value}.to_owned()"));
        }
        // A list as a slice, which a literal fills too; JSON's own encoder takes none.
        let list = self.blood.strip_prefix("Vec<").and_then(|t| t.strip_suffix('>')).filter(|_| !matches!(self.read, Read::By("reylo_json")));
        (list.map_or_else(|| format!("view {}", self.blood), |item| format!("[{item}]")), bind(value))
    }

    /// Whether Blood copies a value of it rather than moves it.
    fn copies(&self) -> bool {
        self.copy
            || matches!(self.blood.as_str(), "bool" | "i16" | "i32" | "i64" | "u32" | "f32" | "f64" | "decimal.Decimal" | "std.Uuid")
            || self.blood.starts_with("std.time.")
    }
}

/// A value's own type, under the literals and the lists of values that only narrow it.
fn physical(mut t: &Value) -> &Value {
    while matches!(kind(t), "literal" | "enum") {
        t = &t["type"];
    }
    t
}

fn postgres(t: &Value, codecs: &BloodCodecs) -> Ty {
    let t = physical(t);
    let label = t["label"].as_str().unwrap_or_default();
    match kind(t) {
        "boolean" => Ty::new("bool", Read::FromVal, "sql.bool(@)").with_text("\"${@}\"", Read::By("reylo_bool")),
        "integer" => match (t["bits"].as_u64(), t["unsigned"] == true) {
            (Some(16), false) => Ty::text("i16", Read::FromVal, "\"${@}\"", Read::By("reylo_int")),
            (Some(32), false) => Ty::text("i32", Read::FromVal, "\"${@}\"", Read::By("reylo_int")),
            (Some(32), true) => Ty::text("u32", Read::FromVal, "\"${@}\"", Read::By("reylo_int")),
            _ => Ty::new("i64", Read::FromVal, "sql.int(@)").with_text("\"${@}\"", Read::By("reylo_int")),
        },
        "float" if t["mantissa_bits"].as_u64().is_some_and(|bits| bits <= 23) => Ty::text("f32", Read::FromVal, "\"${@}\"", Read::By("reylo_float")),
        "float" => Ty::new("f64", Read::FromVal, "sql.real(@)").with_text("\"${@}\"", Read::By("reylo_float")),
        "bytes" if label == "bytea" => Ty::new("Vec<u8>", Read::FromVal, "sql.bytes(@.view_of())").with_json("std.json.encode(reylo_hex(@))"),
        "uuid" if codecs.uuid != Some(BloodUuid::Text) => Ty::text("std.Uuid", Read::By("reylo_uuid"), "@.text()", Read::By("reylo_uuid")),
        "date" => dated("date", codecs).unwrap_or_else(text),
        "time" if t["offset"] != true => dated("time", codecs).unwrap_or_else(text),
        "datetime" => dated("timestamp", codecs).unwrap_or_else(text),
        "instant" => dated("timestamptz", codecs).unwrap_or_else(text),
        // `decimal.Decimal` holds 28 digits; a `numeric` of more, or of any number, keeps its text
        // unless the project picks one. `money` is written in the server's locale.
        "decimal" if label != "money" && codecs.decimal.map_or_else(|| fits(t), |c| c == BloodDecimal::Typed) => {
            Ty::text("decimal.Decimal", Read::By("reylo_decimal"), "@.to_str()", Read::By("reylo_decimal"))
        }
        // The driver hands every other type over as the text Postgres writes.
        _ => text(),
    }
}

/// The text the database writes.
fn text() -> Ty {
    Ty::new("str", Read::FromVal, "sql.text(@)").with_text("@.clone()", Read::FromVal)
}

fn fits(decimal: &Value) -> bool {
    decimal["precision"].as_i64().is_some_and(|p| p <= 28) && decimal["max_scale"].as_i64().is_some_and(|s| (0..=28).contains(&s))
}

/// A date's or a time's type, by Postgres's name for it, unless the project reads it as text.
fn dated(name: &str, codecs: &BloodCodecs) -> Option<Ty> {
    let own = |blood: &str, read: &'static str, text: &str| Some(Ty::text(blood, Read::By(read), text, Read::By(read)));
    match name {
        "date" if codecs.date != Some(BloodDate::Text) => own("std.time.Date", "reylo_date", "std.time.format_date(@)"),
        "time" if codecs.time != Some(BloodTime::Text) => own("std.time.TimeOfDay", "reylo_time", "\"${@}\""),
        "timestamp" if codecs.datetime != Some(BloodDateTime::Text) => own("std.time.DateTime", "reylo_datetime", "\"${@}\""),
        "timestamptz" if codecs.instant != Some(BloodInstant::Text) => own("std.time.Timestamp", "reylo_timestamp", "std.time.format_rfc3339(@)"),
        _ => None,
    }
}

/// SQLite's affinity of a declared type, by its five rules: a column that isn't STRICT can hold a
/// value of another type, which fails to read as this one rather than reading as something else.
fn sqlite(t: &Value, codecs: &BloodCodecs) -> Ty {
    let t = physical(t);
    let integer = || Ty::new("i64", Read::FromVal, "sql.int(@)").with_json("std.json.encode(@)");
    let real = || Ty::new("f64", Read::FromVal, "sql.real(@)").with_json("std.json.encode(@)");
    let text = || Ty::new("str", Read::FromVal, "sql.text(@)").with_json("std.json.encode(@)");
    let blob = || Ty::new("Vec<u8>", Read::FromVal, "sql.bytes(@.view_of())");
    let boolean = || Ty::new("bool", Read::FromVal, "sql.bool(@)").with_json("std.json.encode(@)");
    // A column declared a date or a time is read from the text SQLite's date functions write, as
    // Reylo for Rust reads one, and refuses a number, which counts seconds, milliseconds or days. A
    // `check (typeof(…) = 'text')` makes it a string of that declared name.
    if let ("string" | "union", Some(name)) = (kind(t), t["label"].as_str().and_then(sqlite_date)) {
        return dated(name, codecs).unwrap_or_else(self::text);
    }
    match kind(t) {
        "boolean" => boolean(),
        "integer" => integer(),
        "float" => real(),
        "string" => text(),
        "bytes" => blob(),
        "union" => match t["label"].as_str().map(str::to_ascii_uppercase).as_deref() {
            Some("BOOL" | "BOOLEAN") => boolean(),
            Some(d) if d.contains("INT") => integer(),
            Some(d) if ["CHAR", "CLOB", "TEXT"].iter().any(|n| d.contains(n)) => text(),
            Some(d) if d.contains("BLOB") => blob(),
            Some(d) if ["REAL", "FLOA", "DOUB"].iter().any(|n| d.contains(n)) => real(),
            _ => Ty::val(),
        },
        _ => Ty::val(),
    }
}

/// Postgres's name for the date or time a SQLite column is declared.
fn sqlite_date(declared: &str) -> Option<&'static str> {
    Some(match reylo_engine_core::structured::sqlite_name(declared).as_str() {
        "date" => "date",
        "time" | "time without time zone" => "time",
        "datetime" | "timestamp" | "timestamp without time zone" => "timestamp",
        "timestamptz" | "timestamp with time zone" => "timestamptz",
        _ => return None,
    })
}

impl Module {
    pub(super) fn column(&mut self, dialect: Dialect, column: &Value, own: &str) -> Result<Ty, String> {
        self.ty(dialect, &column["type"], own, column["name"].as_str().unwrap_or_default())
    }

    pub(super) fn param(&mut self, dialect: Dialect, param: &Value, own: &str) -> Result<Ty, String> {
        if !items(&param["members"]).is_empty() {
            return self.structured(dialect, param, own);
        }
        // SQLite keeps and compares a date as the text it is given, whose form only the application knows.
        if dialect == Dialect::Sqlite && physical(&param["type"])["label"].as_str().is_some_and(|d| sqlite_date(d).is_some()) {
            return Ok(if kind(physical(&param["type"])) == "string" { text() } else { Ty::val() });
        }
        self.ty(dialect, &param["type"], own, param["name"].as_str().unwrap_or_default())
    }

    /// A `::row(…)` or a `::rows(…)`: a struct of its members, bound as the JSON the statement reads
    /// them from. A member written `name?` is left out where it is `.None`, for the column's default.
    fn structured(&mut self, dialect: Dialect, param: &Value, own: &str) -> Result<Ty, String> {
        let t = &param["type"];
        let many = kind(t) == "array";
        let row = if many { &t["element"]["type"] } else { t };
        let name = if many { format!("{own}Item") } else { own.to_string() };
        let mut fields = String::new();
        let mut members = String::new();
        for (i, member) in items(&row["fields"]).iter().enumerate() {
            let raw = member["name"].as_str().unwrap_or_default();
            let id = field(raw).ok_or_else(|| format!("the member {raw:?} makes no field's name: name it with letters, digits and _"))?;
            // The member's type carries its affinity, NUMERIC for a date, and `written` the name it was given.
            let date = dialect == Dialect::Sqlite && param["members"][i]["written"].as_str().is_some_and(|d| sqlite_date(d).is_some());
            let ty = if date { text() } else { self.ty(dialect, &member["type"], &format!("{name}{}", pascal(raw).unwrap_or_default()), raw)? };
            let json = ty.json.clone().ok_or_else(|| format!("{raw}: no Blood value for its type in ::rows"))?;
            let (optional, nullable) = (member["optional"] == true, member["nullable"] == true);
            let value = format!("v.{id}");
            let (spelled, sent) = if optional || nullable {
                let none = if optional { ".None" } else { ".Some(\"null\")" };
                (format!("Option<{}>", ty.blood), format!("match {value} {{ .Some(x) => Option.Some({}), .None => {none} }}", json.replace('@', "x")))
            } else {
                (ty.blood.clone(), format!("Option.Some({})", json.replace('@', &value)))
            };
            if optional && !nullable {
                fields.push_str("    /// `.None` leaves the column's default.\n");
            }
            fields.push_str(&format!("    pub {id}: {spelled},\n"));
            members.push_str(&format!("        ({}, {sent}),\n", literal(raw)));
        }
        self.define(&name, format!("pub struct {name} {{\n{fields}}}\n\npriv fn {name}.json(v: {name}) -> str {{\n    reylo_object([\n{members}    ])\n}}\n"))?;
        Ok(if many {
            Ty::new(&format!("Vec<{name}>"), Read::FromVal, "sql.text(reylo_list([e.json() for e in @]))")
        } else {
            Ty::new(&name, Read::FromVal, "sql.text(@.json())")
        })
    }

    fn ty(&mut self, dialect: Dialect, t: &Value, own: &str, column: &str) -> Result<Ty, String> {
        let pg = dialect == Dialect::Postgres;
        Ok(match kind(t) {
            "enum" if kind(&t["type"]) == "string" => self.enumeration(t, column)?,
            "json" => {
                let name = self.json(own, &t["schema"])?;
                if name == ANY_JSON && self.codecs.json == Some(BloodJson::Text) {
                    // Its text as it is, a parameter's sent on unparsed, for the database to check.
                    return Ok(Ty::new("str", Read::FromVal, "sql.text(@)").with_json("@.clone()"));
                }
                Ty::new(&name, Read::By("reylo_json"), "sql.text(std.json.encode(@))").with_json("std.json.encode(@)")
            }
            "array" if pg && matches!(t["label"].as_str().and_then(|l| l.rsplit('.').next()), Some("vector" | "halfvec")) => {
                Ty::text("Vec<f32>", Read::By("reylo_vector"), "reylo_vector_text(@)", Read::By("reylo_vector"))
            }
            // An extension's type can be described as a list and written as something else, as pgvector's is.
            "array" if pg && t["label"].as_str().is_some_and(|l| l.rsplit('.').next().is_some_and(|n| n.starts_with('_'))) => {
                let nullable = t["element"]["nullable"] == true;
                let element = self.ty(dialect, &t["element"]["type"], &format!("{own}Item"), column)?;
                let Some(text) = &element.text else { return Err("no Blood type for its elements: build a list with json_agg".into()) };
                let one = if nullable { format!("match e {{ .Some(v) => Option.Some({}), .None => .None }}", text.replace('@', "v")) } else { format!("Option.Some({})", text.replace('@', "e")) };
                let list = format!("reylo_array_text([{one} for e in @])");
                let name = format!("Vec<{}>", element.name(&t["element"]));
                let json = format!("std.json.encode({list})");
                Ty::new(&name, Read::Elements { element: Box::new(element), nullable }, &format!("sql.text({list})")).with_json(&json)
            }
            // Postgres writes a row as `(1,"a, b")`, which is no value of any field's type.
            "struct" | "opaque" if pg && (kind(t) == "struct" || t["label"] == "record") => {
                return Err("a row has no Blood type: build it with json_build_object".into());
            }
            _ if pg => postgres(t, &self.codecs),
            _ => sqlite(t, &self.codecs),
        })
    }

    /// An enum of text, one for every query that has it, so that a value one reads another takes: a
    /// Postgres enum type under its own name, and the values a CHECK lists under the column's.
    fn enumeration(&mut self, t: &Value, column: &str) -> Result<Ty, String> {
        let labels: Vec<&str> = items(&t["values"]).iter().filter_map(|v| v["value"].as_str()).collect();
        let label = t["label"].as_str().filter(|l| l.contains('.'));
        let name = label.map_or(column, |l| l.rsplit('.').next().unwrap_or(l));
        let name = pascal(name).ok_or_else(|| format!("the values of {name:?} make no type's name: alias the column"))?;
        let variants = variants(&labels);
        let list = variants.iter().map(|v| format!("    {v},\n")).collect::<String>();
        let reads = labels.iter().zip(&variants).map(|(l, v)| format!("            {} => .{v},\n", literal(l))).collect::<String>();
        let writes = labels.iter().zip(&variants).map(|(l, v)| format!("        .{v} => {},\n", literal(l))).collect::<String>();
        let from = label.map(|l| format!("/// Postgres's enum `{l}`.\n")).unwrap_or_default();
        let definition = format!(
            "{from}@derive(Copy, Eq, Show)\npub enum {name} {{\n{list}}}\n\n/// The value as the database has it.\npub fn {name}.label(v: {name}) -> str {{\n    match v {{\n{writes}    }}\n}}\n\nimpl sql.FromVal for {name} {{\n    fn from_val(v: sql.Val) -> Self fails {{ sql.Error }} {{\n        let .Some(s) = v.as_str() else {{ fail sql.Error.Decode }}\n        match s {{\n{reads}            _ => fail sql.Error.Decode,\n        }}\n    }}\n}}\n\nimpl sql.ToVal for {name} {{\n    fn to_val(v: Self) -> sql.Val fails {{ sql.Error }} {{ sql.text(v.label()) }}\n}}\n"
        );
        match self.shared.get(&name) {
            Some(same) if *same == definition => {}
            None if !self.defined.contains_key(&name) => {
                self.defined.insert(name.clone(), definition.clone());
                self.shared.insert(name.clone(), definition);
            }
            _ => return Err(format!("another query has a different {name}: alias this column, or rename the parameter, as `status as order_status`")),
        }
        Ok(Ty { copy: true, ..Ty::text(&name, Read::FromVal, "@.label()", Read::FromVal) })
    }

    /// The Blood type of the JSON a schema describes, whose structs and enums are the query's own.
    fn json(&mut self, name: &str, schema: &Value) -> Result<String, String> {
        if let Some(inner) = nullable(schema) {
            let ty = self.json(name, &inner)?;
            // JSON's own null is one of the values `std.json.Value` holds.
            return Ok(if ty == ANY_JSON { ty } else { format!("Option<{ty}>") });
        }
        if schema["anyOf"].as_array().is_some_and(|any| any.iter().all(|v| v["type"] == "string" || v["enum"].as_array().is_some_and(|a| a.iter().all(Value::is_string)))) {
            return Ok("str".into());
        }
        let labels: Option<Vec<&str>> = schema["enum"].as_array().and_then(|a| a.iter().map(Value::as_str).collect());
        Ok(match schema["type"].as_str().unwrap_or_default() {
            // An object that takes other keys stays whole: a struct would drop them.
            "object" if schema["properties"].is_object() && schema["additionalProperties"] == false => {
                let mut fields = String::new();
                let mut seen = BTreeSet::new();
                for (key, value) in schema["properties"].as_object().into_iter().flatten() {
                    let plain: String = key.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
                    let id = field(&plain).filter(|id| seen.insert(id.clone())).ok_or_else(|| format!("the JSON key {key:?} makes no field's name: name it with letters, digits and _"))?;
                    let ty = self.json(&format!("{name}{}", pascal(&plain).unwrap_or_default()), value)?;
                    let required = items(&schema["required"]).iter().any(|k| k == key);
                    let ty = if required || ty.starts_with("Option<") { ty } else { format!("Option<{ty}>") };
                    let rename = if plain == *key { String::new() } else { format!("@std.Json(rename: {}) ", literal(key)) };
                    fields.push_str(&format!("    {rename}pub {id}: {ty},\n"));
                }
                self.define(name, format!("@derive(std.Json, Eq, Show)\npub struct {name} {{\n{fields}}}\n"))?;
                name.into()
            }
            "array" if schema["items"].is_object() => {
                format!("Vec<{}>", self.json(&format!("{name}Item"), &schema["items"])?)
            }
            "integer" if schema["format"] == "int32" => "i32".into(),
            "integer" if schema["format"] == "int64" => "i64".into(),
            "number" if schema["format"] == "decimal" && self.codecs.decimal == Some(BloodDecimal::Typed) => "decimal.Decimal".into(),
            "number" if schema["format"] == "decimal" => ANY_JSON.into(),
            "number" => "f64".into(),
            "boolean" => "bool".into(),
            "string" => match labels {
                Some(labels) => {
                    let list = labels.iter().zip(variants(&labels)).map(|(l, v)| format!("    @std.Json(rename: {}) {v},\n", literal(l))).collect::<String>();
                    self.define(name, format!("@derive(Copy, std.Json, Eq, Show)\npub enum {name} {{\n{list}}}\n"))?;
                    name.into()
                }
                None => "str".into(),
            },
            _ => ANY_JSON.into(),
        })
    }
}

/// The schema of a value that may be null, without the null: a list of types, or an `anyOf`.
fn nullable(schema: &Value) -> Option<Value> {
    if let Some(types) = schema["type"].as_array() {
        let rest: Vec<&Value> = types.iter().filter(|t| *t != "null").collect();
        if let ([one], true) = (rest.as_slice(), rest.len() < types.len()) {
            let mut inner = schema.clone();
            inner["type"] = (*one).clone();
            return Some(inner);
        }
    }
    let any = schema["anyOf"].as_array()?;
    let rest: Vec<&Value> = any.iter().filter(|t| t["type"] != "null").collect();
    match rest.as_slice() {
        [one] if any.len() == 2 => Some((*one).clone()),
        _ => None,
    }
}

/// A variant's name for each value, `Value1` for one that makes none and a number after one taken.
fn variants(labels: &[&str]) -> Vec<String> {
    let mut seen = BTreeSet::new();
    labels
        .iter()
        .enumerate()
        .map(|(i, label)| {
            let name = pascal(label).filter(|n| !matches!(n.as_str(), "Self" | "String" | "Substring")).unwrap_or_else(|| format!("Value{}", i + 1));
            if seen.insert(name.clone()) {
                return name;
            }
            let name = (2..).map(|n| format!("{name}{n}")).find(|n| !seen.contains(n)).expect("a number not taken");
            seen.insert(name.clone());
            name
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn postgres_infers_a_parameter_s_type_from_its_text_unless_it_is_the_drivers_own() {
        let bind = |t: Value| postgres(&t, &BloodCodecs::default()).param(&json!({}), "p.n").1;
        assert_eq!(bind(json!({"kind": "integer", "bits": 32})), "sql.text(\"${p.n}\")");
        assert_eq!(bind(json!({"kind": "integer", "bits": 64})), "sql.int(p.n)");
        assert_eq!(bind(json!({"kind": "uuid"})), "sql.text(p.n.text())");
    }

    #[test]
    fn a_parameter_borrows_what_does_not_copy() {
        let mut module = Module::default();
        let mut of = |t: Value, nullable: bool| module.ty(Dialect::Postgres, &t, "Own", "own").unwrap().param(&json!({ "nullable": nullable }), "p.x");
        let pair = |a: &str, b: &str| (a.to_string(), b.to_string());
        let text = json!({"kind": "string", "label": "text"});
        assert_eq!(of(text.clone(), false), pair("view str", "sql.text(p.x.to_owned())"));
        assert_eq!(of(text, true), pair("view Option<str>", "match p.x { .Some(v) => sql.text(v.clone()), .None => sql.null() }"));
        assert_eq!(of(json!({"kind": "bytes", "label": "bytea"}), false), pair("[u8]", "sql.bytes(p.x.to_vec().view_of())"));
        assert_eq!(of(json!({"kind": "array", "label": "_int4", "element": {"type": {"kind": "integer", "bits": 32}}}), false).0, "[i32]");
        assert_eq!(of(json!({"kind": "json"}), false), pair("view std.json.Value", "sql.text(std.json.encode(p.x))"));
        assert_eq!(of(json!({"kind": "uuid"}), true).0, "Option<std.Uuid>");
        assert_eq!(of(checked(&["a"]), false).0, "Own");
    }

    #[test]
    fn a_numeric_is_a_decimal_only_where_every_value_fits() {
        for (digits, scale, blood) in [(28, 2, "decimal.Decimal"), (29, 2, "str"), (12, 33, "str"), (28, -1, "str")] {
            assert_eq!(postgres(&json!({"kind": "decimal", "precision": digits, "max_scale": scale}), &BloodCodecs::default()).blood, blood);
        }
        assert_eq!(postgres(&json!({"kind": "decimal", "label": "money", "precision": 19, "max_scale": 2}), &BloodCodecs::default()).blood, "str");
    }

    #[test]
    fn a_null_json_value_is_an_option_and_an_open_object_keeps_its_keys() {
        let mut module = Module::default();
        for (schema, blood) in [
            (json!({"type": ["string", "null"]}), "Option<str>"),
            (json!({"anyOf": [{"type": "integer", "format": "int64"}, {"type": "null"}]}), "Option<i64>"),
            (json!({"type": "array", "items": {"type": ["boolean", "null"]}}), "Vec<Option<bool>>"),
            (json!({"type": "object", "properties": {"a": {"type": "string"}}}), "std.json.Value"),
            (json!({"type": ["object", "null"]}), "std.json.Value"),
        ] {
            assert_eq!(module.json("Item", &schema).unwrap(), blood);
        }
    }

    #[test]
    fn an_array_s_null_is_none_and_never_reaches_the_element_s_reader() {
        let array = |nullable: bool| json!({"kind": "array", "label": "_int4", "element": {"type": {"kind": "integer", "bits": 32}, "nullable": nullable}});
        let ty = |t: Value| Module::default().ty(Dialect::Postgres, &t, "Counts", "counts").unwrap();
        assert_eq!(ty(array(true)).blood, "Vec<Option<i32>>");
        assert_eq!(ty(array(true)).read(&json!({}), "v"), "[reylo_opt(e, reylo_int)? for e in reylo_elements(v)?]");
        assert_eq!(ty(array(false)).read(&json!({}), "v"), "[reylo_int(e)? for e in reylo_elements(v)?]");
    }

    #[test]
    fn a_project_picks_the_type_of_a_family_on_either_database() {
        let text = BloodCodecs { date: Some(BloodDate::Text), instant: Some(BloodInstant::Text), uuid: Some(BloodUuid::Text), decimal: Some(BloodDecimal::Text), ..Default::default() };
        for t in [json!({"kind": "date"}), json!({"kind": "instant"}), json!({"kind": "uuid"}), json!({"kind": "decimal", "precision": 10, "max_scale": 2})] {
            assert_eq!(postgres(&t, &text).blood, "str", "{t}");
        }
        let long = json!({"kind": "decimal", "label": "numeric"});
        assert_eq!(postgres(&long, &BloodCodecs::default()).blood, "str");
        assert_eq!(postgres(&long, &BloodCodecs { decimal: Some(BloodDecimal::Typed), ..Default::default() }).blood, "decimal.Decimal");
        for (declared, blood) in [("DATE", "std.time.Date"), ("datetime", "std.time.DateTime"), ("TIMESTAMPTZ", "std.time.Timestamp"), ("NUMERIC", "sql.Val")] {
            assert_eq!(sqlite(&json!({"kind": "union", "label": declared}), &BloodCodecs::default()).blood, blood, "{declared}");
        }
        assert_eq!(sqlite(&json!({"kind": "union", "label": "DATE"}), &text).blood, "str");
        // `check (typeof(day) = 'text')` leaves the column a string of the name it was declared.
        assert_eq!(sqlite(&json!({"kind": "string", "label": "date"}), &BloodCodecs::default()).blood, "std.time.Date");
        assert_eq!(sqlite(&json!({"kind": "string", "label": "TEXT"}), &BloodCodecs::default()).blood, "str");
        // Sent, alone or in a row, a SQLite date is the text its column holds.
        let mut sent = Module::default();
        let day = json!({"kind": "string", "label": "date"});
        assert_eq!(sent.param(Dialect::Sqlite, &json!({"name": "day", "type": day}), "Day").unwrap().blood, "str");
        let rows = json!({"name": "visits", "members": [{"written": "date"}], "type": {"kind": "array", "element": {"type": {"kind": "struct", "fields": [{"name": "day", "type": {"kind": "union", "label": "NUMERIC"}}]}}}});
        sent.param(Dialect::Sqlite, &rows, "AddVisits").unwrap();
        assert!(sent.defined["AddVisitsItem"].contains("pub day: str,"));
        let mut module = Module { codecs: BloodCodecs { json: Some(BloodJson::Text), ..Default::default() }, ..Default::default() };
        assert_eq!(module.ty(Dialect::Postgres, &json!({"kind": "json"}), "Meta", "meta").unwrap().blood, "str");
        assert_eq!(module.ty(Dialect::Postgres, &json!({"kind": "json", "schema": {"type": "array", "items": {"type": "boolean"}}}), "Flags", "flags").unwrap().blood, "Vec<bool>");
    }

    fn checked(values: &[&str]) -> Value {
        json!({"kind": "enum", "type": {"kind": "string", "label": "text"}, "values": values.iter().map(|v| json!({"value": v})).collect::<Vec<_>>()})
    }

    #[test]
    fn a_column_s_values_are_one_enum_and_two_columns_of_one_name_are_told_apart_by_an_alias() {
        let mut module = Module::default();
        let mut of = |own: &str, values: &[&str]| module.ty(Dialect::Postgres, &checked(values), own, "status").map(|ty| ty.blood);
        assert_eq!(of("GetPostStatus", &["draft", "published"]).unwrap(), "Status");
        assert_eq!(of("SetStatusStatus", &["draft", "published"]).unwrap(), "Status");
        assert!(of("GetOrderStatus", &["paid", "due"]).unwrap_err().contains("status as order_status"));
        assert_eq!(module.shared.len(), 1);
    }

    #[test]
    fn a_row_inside_a_column_is_refused_with_what_to_write() {
        for t in [
            json!({"kind": "struct", "fields": [], "label": "public.pair"}),
            json!({"kind": "opaque", "label": "record"}),
            json!({"kind": "array", "label": "_record", "element": {"type": {"kind": "opaque", "label": "record"}}}),
        ] {
            let refused = Module::default().ty(Dialect::Postgres, &t, "FeedPairs", "pairs").map(|ty| ty.blood);
            assert!(refused.unwrap_err().contains("json_build_object"), "{t}");
        }
    }

    #[test]
    fn a_list_of_rows_is_a_struct_whose_optional_member_can_be_left_out() {
        let mut module = Module::default();
        let member = |name: &str, optional: bool, nullable: bool| json!({"name": name, "type": {"kind": "string", "label": "text"}, "optional": optional, "nullable": nullable});
        let param = json!({"name": "users", "members": [{"written": "text"}], "type": {"kind": "array", "element": {"type": {"kind": "struct", "fields": [member("email", false, false), member("bio", false, true), member("role", true, false)]}}}});
        assert_eq!(module.param(Dialect::Postgres, &param, "AddUsers").unwrap().blood, "Vec<AddUsersItem>");
        let item = &module.defined["AddUsersItem"];
        assert!(item.contains("    pub email: str,\n    pub bio: Option<str>,\n    /// `.None` leaves the column's default.\n    pub role: Option<str>,\n"), "{item}");
        assert!(item.contains(".None => .Some(\"null\")") && item.contains(".None => .None"), "{item}");
    }

    #[test]
    fn values_that_make_one_name_get_two_variants() {
        assert_eq!(variants(&["in-progress", "in_progress", "50%", "self"]), ["InProgress", "InProgress2", "Value3", "Value4"]);
    }
}
