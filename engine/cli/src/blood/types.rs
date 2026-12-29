use super::{field, literal, pascal, Module};
use crate::typescript::{items, kind};
use reylo_engine_core::dialect::Dialect;
use serde_json::Value;
use std::collections::BTreeSet;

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
    /// Its text and its reader as an element of a Postgres array, where it can be one.
    element: Option<(String, Read)>,
}

impl Ty {
    fn new(blood: &str, read: Read, bind: &str) -> Self {
        Ty { blood: blood.into(), read, bind: bind.into(), element: None }
    }

    /// A type Postgres is sent as text, with no type of its own, so that the server infers the
    /// parameter's as it did when Reylo analyzed the statement: `sql.int` says bigint, and
    /// `left(name, $1)` takes only an integer.
    fn text(blood: &str, read: Read, text: &str, element: Read) -> Self {
        Ty { blood: blood.into(), read, bind: format!("sql.text({text})"), element: Some((text.into(), element)) }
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
                let one = Ty { read: element.element.as_ref().expect("checked where it is made").1.clone(), ..(**element).clone() };
                let one = one.read(&serde_json::json!({ "nullable": holes }), "e");
                let list = format!("[{one} for e in reylo_elements({value})?]");
                if nullable { format!("if {value} is .Null {{ .None }} else {{ .Some({list}) }}") } else { list }
            }
        }
    }

    pub(super) fn bind(&self, of: &Value, value: &str) -> String {
        if of["nullable"] == true && self.blood != "sql.Val" {
            format!("match {value} {{ .Some(v) => {}, .None => sql.null() }}", self.bind.replace('@', "v"))
        } else {
            self.bind.replace('@', value)
        }
    }
}

/// A value's own type, under the literals and the lists of values that only narrow it.
fn physical(mut t: &Value) -> &Value {
    while matches!(kind(t), "literal" | "enum") {
        t = &t["type"];
    }
    t
}

fn postgres(t: &Value) -> Ty {
    let t = physical(t);
    let label = t["label"].as_str().unwrap_or_default();
    match kind(t) {
        "boolean" => Ty { element: Some(("\"${@}\"".into(), Read::By("reylo_bool"))), ..Ty::new("bool", Read::FromVal, "sql.bool(@)") },
        "integer" => match (t["bits"].as_u64(), t["unsigned"] == true) {
            (Some(16), false) => Ty::text("i16", Read::FromVal, "\"${@}\"", Read::By("reylo_int")),
            (Some(32), false) => Ty::text("i32", Read::FromVal, "\"${@}\"", Read::By("reylo_int")),
            (Some(32), true) => Ty::text("u32", Read::FromVal, "\"${@}\"", Read::By("reylo_int")),
            _ => Ty { element: Some(("\"${@}\"".into(), Read::By("reylo_int"))), ..Ty::new("i64", Read::FromVal, "sql.int(@)") },
        },
        "float" if t["mantissa_bits"].as_u64().is_some_and(|bits| bits <= 23) => Ty::text("f32", Read::FromVal, "\"${@}\"", Read::By("reylo_float")),
        "float" => Ty { element: Some(("\"${@}\"".into(), Read::By("reylo_float"))), ..Ty::new("f64", Read::FromVal, "sql.real(@)") },
        "bytes" if label == "bytea" => Ty::new("Vec<u8>", Read::FromVal, "sql.bytes(@.view_of())"),
        "uuid" => Ty::text("std.Uuid", Read::By("reylo_uuid"), "@.text()", Read::By("reylo_uuid")),
        "date" => Ty::text("std.time.Date", Read::By("reylo_date"), "std.time.format_date(@)", Read::By("reylo_date")),
        "time" if t["offset"] != true => Ty::text("std.time.TimeOfDay", Read::By("reylo_time"), "\"${@}\"", Read::By("reylo_time")),
        "datetime" => Ty::text("std.time.DateTime", Read::By("reylo_datetime"), "\"${@}\"", Read::By("reylo_datetime")),
        "instant" => Ty::text("std.time.Timestamp", Read::By("reylo_timestamp"), "std.time.format_rfc3339(@)", Read::By("reylo_timestamp")),
        // `decimal.Decimal` holds 28 digits; a `numeric` of more, or of any number, keeps its text.
        // `money` is written in the server's locale.
        "decimal" if label != "money" && t["precision"].as_i64().is_some_and(|p| p <= 28) && t["max_scale"].as_i64().is_some_and(|s| (0..=28).contains(&s)) => {
            Ty::text("decimal.Decimal", Read::By("reylo_decimal"), "@.to_str()", Read::By("reylo_decimal"))
        }
        // The driver hands every other type over as the text Postgres writes.
        _ => Ty { element: Some(("@.clone()".into(), Read::FromVal)), ..Ty::new("str", Read::FromVal, "sql.text(@)") },
    }
}

/// SQLite's affinity of a declared type, by its five rules: a column that isn't STRICT can hold a
/// value of another type, which fails to read as this one rather than reading as something else.
fn sqlite(t: &Value) -> Ty {
    let t = physical(t);
    let integer = || Ty::new("i64", Read::FromVal, "sql.int(@)");
    let real = || Ty::new("f64", Read::FromVal, "sql.real(@)");
    let text = || Ty::new("str", Read::FromVal, "sql.text(@)");
    let blob = || Ty::new("Vec<u8>", Read::FromVal, "sql.bytes(@.view_of())");
    let boolean = || Ty::new("bool", Read::FromVal, "sql.bool(@)");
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

impl Module {
    pub(super) fn column(&mut self, dialect: Dialect, column: &Value, own: &str) -> Result<Ty, String> {
        self.ty(dialect, &column["type"], own)
    }

    pub(super) fn param(&mut self, dialect: Dialect, param: &Value, own: &str) -> Result<Ty, String> {
        self.ty(dialect, &param["type"], own)
    }

    fn ty(&mut self, dialect: Dialect, t: &Value, own: &str) -> Result<Ty, String> {
        let pg = dialect == Dialect::Postgres;
        Ok(match kind(t) {
            "enum" if kind(&t["type"]) == "string" => self.enumeration(t, own)?,
            "json" => {
                let name = self.json(own, &t["schema"])?;
                Ty::new(&name, Read::By("reylo_json"), "sql.text(std.json.encode(@))")
            }
            // An extension's type can be described as a list and written as something else, as pgvector's is.
            "array" if pg && t["label"].as_str().is_some_and(|l| l.rsplit('.').next().is_some_and(|n| n.starts_with('_'))) => {
                let nullable = t["element"]["nullable"] == true;
                let element = self.ty(dialect, &t["element"]["type"], &format!("{own}Item"))?;
                let Some((text, _)) = &element.element else { return Ok(postgres(&Value::Null)) };
                let one = if nullable { format!("match e {{ .Some(v) => Option.Some({}), .None => .None }}", text.replace('@', "v")) } else { format!("Option.Some({})", text.replace('@', "e")) };
                Ty {
                    blood: format!("Vec<{}>", element.name(&t["element"])),
                    bind: format!("sql.text(reylo_array_text([{one} for e in @]))"),
                    read: Read::Elements { element: Box::new(element), nullable },
                    element: None,
                }
            }
            _ if pg => postgres(t),
            _ => sqlite(t),
        })
    }

    /// An enum of text: a Postgres enum type's one Blood type for every query, or the values a CHECK
    /// lists, this query's own.
    fn enumeration(&mut self, t: &Value, own: &str) -> Result<Ty, String> {
        let labels: Vec<&str> = items(&t["values"]).iter().filter_map(|v| v["value"].as_str()).collect();
        let label = t["label"].as_str();
        let name = match label {
            Some(l) => pascal(l.rsplit('.').next().unwrap_or(l)).unwrap_or_else(|| own.to_string()),
            None => own.to_string(),
        };
        let variants = variants(&labels);
        let list = variants.iter().map(|v| format!("    {v},\n")).collect::<String>();
        let reads = labels.iter().zip(&variants).map(|(l, v)| format!("            {} => .{v},\n", literal(l))).collect::<String>();
        let writes = labels.iter().zip(&variants).map(|(l, v)| format!("        .{v} => {},\n", literal(l))).collect::<String>();
        let from = label.map(|l| format!("/// Postgres's enum `{l}`.\n")).unwrap_or_default();
        let definition = format!(
            "{from}@derive(Copy, Eq, Show)\npub enum {name} {{\n{list}}}\n\n/// The value as the database has it.\npub fn {name}.label(v: {name}) -> str {{\n    match v {{\n{writes}    }}\n}}\n\nimpl sql.FromVal for {name} {{\n    fn from_val(v: sql.Val) -> Self fails {{ sql.Error }} {{\n        let .Some(s) = v.as_str() else {{ fail sql.Error.Decode }}\n        match s {{\n{reads}            _ => fail sql.Error.Decode,\n        }}\n    }}\n}}\n\nimpl sql.ToVal for {name} {{\n    fn to_val(v: Self) -> sql.Val fails {{ sql.Error }} {{ sql.text(v.label()) }}\n}}\n"
        );
        if label.is_none() {
            self.define(&name, definition)?;
        } else if self.shared.get(&name).is_some_and(|other| *other != definition) || (!self.shared.contains_key(&name) && self.defined.contains_key(&name)) {
            return Err(format!("two types would be named {name}: rename one of the files, or cast one to text"));
        } else {
            self.defined.insert(name.clone(), definition.clone());
            self.shared.insert(name.clone(), definition);
        }
        Ok(Ty::text(&name, Read::FromVal, "@.label()", Read::FromVal))
    }

    /// The Blood type of the JSON a schema describes, whose structs and enums are the query's own.
    fn json(&mut self, name: &str, schema: &Value) -> Result<String, String> {
        const ANY: &str = "std.json.Value";
        if let Some(inner) = nullable(schema) {
            let ty = self.json(name, &inner)?;
            // JSON's own null is one of the values `std.json.Value` holds.
            return Ok(if ty == ANY { ty } else { format!("Option<{ty}>") });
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
                let one = name.strip_suffix('s').map_or_else(|| format!("{name}Item"), str::to_string);
                format!("Vec<{}>", self.json(&one, &schema["items"])?)
            }
            "integer" if schema["format"] == "int32" => "i32".into(),
            "integer" if schema["format"] == "int64" => "i64".into(),
            "number" if schema["format"] == "decimal" => ANY.into(),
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
            _ => ANY.into(),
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
        let bind = |t: Value| postgres(&t).bind(&json!({}), "p.n");
        assert_eq!(bind(json!({"kind": "integer", "bits": 32})), "sql.text(\"${p.n}\")");
        assert_eq!(bind(json!({"kind": "integer", "bits": 64})), "sql.int(p.n)");
        assert_eq!(bind(json!({"kind": "uuid"})), "sql.text(p.n.text())");
    }

    #[test]
    fn a_numeric_is_a_decimal_only_where_every_value_fits() {
        for (digits, scale, blood) in [(28, 2, "decimal.Decimal"), (29, 2, "str"), (12, 33, "str"), (28, -1, "str")] {
            assert_eq!(postgres(&json!({"kind": "decimal", "precision": digits, "max_scale": scale})).blood, blood);
        }
        assert_eq!(postgres(&json!({"kind": "decimal", "label": "money", "precision": 19, "max_scale": 2})).blood, "str");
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
        let ty = |t: Value| Module::default().ty(Dialect::Postgres, &t, "Counts").unwrap();
        assert_eq!(ty(array(true)).blood, "Vec<Option<i32>>");
        assert_eq!(ty(array(true)).read(&json!({}), "v"), "[reylo_opt(e, reylo_int)? for e in reylo_elements(v)?]");
        assert_eq!(ty(array(false)).read(&json!({}), "v"), "[reylo_int(e)? for e in reylo_elements(v)?]");
    }

    #[test]
    fn values_that_make_one_name_get_two_variants() {
        assert_eq!(variants(&["in-progress", "in_progress", "50%", "self"]), ["InProgress", "InProgress2", "Value3", "Value4"]);
    }
}
