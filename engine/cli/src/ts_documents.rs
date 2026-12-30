//! A document a statement builds, as the JSON of the values written into it, each of them the type
//! and the value a column of its type is (src/render.ts, `described`).

use crate::ts_module::{plan_of, Reads};
use crate::typescript::{as_list, bare_name, column_kind, geometric, is_true, items, kind, label, last_of_each_name, nests_any_deep, render_type, schema_of, NON_FINITE_TEXT};
use reylo_engine_core::dialect::Dialect;
use serde_json::{json, Map, Value};

/// The key that holds, on the schema of a value inside a document, what the value is as a column
/// (src/render.ts, `Leaf`): `ts`, its TypeScript type; `reads`, what makes the JSON that column's
/// value; and `decimal`, `wide`, `fraction` and `wordless`. No descriptor and no plan holds it.
pub(crate) const LEAF: &str = "\u{0}leaf";
/// The key that says, on an array Postgres wrote from an array of its own, whether it is held to its
/// type's one level (`flat`) or may nest (`deep`) (src/render.ts, `LEVELS`).
pub(crate) const LEVELS: &str = "\u{0}levels";

/// A schema without the keys no JSON Schema has ([`LEAF`], [`LEVELS`]), as a plan carries one.
pub(crate) fn plain(schema: &Value) -> Value {
    match schema {
        Value::Object(m) => Value::Object(m.iter().filter(|(key, _)| *key != LEAF && *key != LEVELS).map(|(key, v)| (key.clone(), plain(v))).collect()),
        Value::Array(list) => list.iter().map(plain).collect(),
        v => v.clone(),
    }
}

/// The JSON a value of `t` is inside a document its database built, as a schema whose every scalar
/// carries what a column of its type is (src/render.ts, `described`).
pub(crate) fn described(t: &Value, reads: Reads<'_>) -> Value {
    let slot = |s: &Value| {
        let of = described(&s["type"], reads);
        if is_true(&s["nullable"]) { json!({ "anyOf": [of, { "type": "null" }] }) } else { of }
    };
    let postgres = reads.dialect == Dialect::Postgres;
    match (kind(t), label(t)) {
        ("json", _) if t.get("schema").is_some() => return schema_of(t),
        ("json" | "unknown", _) => return json!({}),
        ("never", _) => return Value::Bool(false),
        ("null", _) => return json!({ "type": "null" }),
        ("union", None) => return json!({ "anyOf": items(&t["members"]).iter().map(|m| described(m, reads)).collect::<Vec<_>>() }),
        ("tuple", _) => {
            let elements = items(&t["elements"]);
            let places: Vec<Value> = elements.iter().chain(items(&t["optional_elements"])).map(slot).collect();
            return json!({ "type": "array", "prefixItems": places, "items": t.get("rest").map_or(Value::Bool(false), slot), "minItems": elements.len() });
        }
        // A list the statement builds, or an array of Postgres's own; any other a database names is text there.
        ("array", None) => return json!({ "type": "array", "items": slot(&t["element"]) }),
        ("array", Some(_)) if postgres && bare_name(t).starts_with('_') => return json!({ "type": "array", "items": slot(&t["element"]), LEVELS: if nests_any_deep(t) { "deep" } else { "flat" } }),
        ("struct", _) if geometric(t).is_none() => {
            let fields = last_of_each_name(items(&t["fields"]));
            let name = |f: &Value| f["name"].as_str().unwrap_or_default().to_string();
            let properties: Map<String, Value> = fields.iter().map(|f| (name(f), slot(f))).collect();
            let required: Vec<String> = fields.iter().filter(|f| !is_true(&f["optional"])).map(|f| name(f)).collect();
            return json!({ "type": "object", "properties": properties, "required": required, "additionalProperties": t.get("extra").map_or(Value::Bool(false), slot) });
        }
        ("map", None) => return json!({ "type": "object", "additionalProperties": slot(&t["value"]) }),
        // An hstore is the object its column is, whose type is a client's own.
        ("map", Some(_)) => return json!({ "type": "object", "additionalProperties": { "type": ["string", "null"] }, LEAF: { "ts": render_type(t, reads.dialect, reads.codecs) } }),
        _ => {}
    }
    scalar(t, reads)
}

/// A number as JavaScript's `Number` reads its text.
fn number(text: &str) -> Value {
    match text.parse::<f64>() {
        Ok(n) if n.fract() == 0.0 && n.abs() < 9.2e18 => json!(n as i64),
        Ok(n) => json!(n),
        Err(_) => Value::Null,
    }
}

/// A scalar's schema inside a document, each JSON type its database may write one as a member of its
/// own (src/render.ts, `scalar`).
fn scalar(t: &Value, reads: Reads<'_>) -> Value {
    let Reads { dialect, codecs, .. } = reads;
    let (ts, column) = (render_type(t, dialect, codecs), column_kind(t, dialect));
    let list = match kind(t) {
        "enum" => Some(t.clone()),
        "literal" => Some(as_list(t)),
        _ => None,
    };
    let of = list.as_ref().map_or(t, |list| &list["type"]);
    let leaf_of = |ts: &str, ty: Option<&str>, more: Value, values: Option<Vec<Value>>| {
        let mut out = Map::new();
        out.extend(ty.map(|ty| ("type".to_string(), ty.into())));
        out.extend(values.map(|values| ("enum".to_string(), values.into())));
        let mut leaf = Map::from_iter([("ts".to_string(), Value::from(ts))]);
        leaf.extend(more.as_object().cloned().unwrap_or_default());
        out.insert(LEAF.into(), leaf.into());
        Value::Object(out)
    };
    let leaf = |ty: &str, more: Value, values: Option<Vec<Value>>| leaf_of(&ts, Some(ty), more, values);
    let listed = |read: &dyn Fn(&str) -> Value| list.as_ref().map(|list| items(&list["values"]).iter().map(|v| read(v["value"].as_str().unwrap_or_default())).collect::<Vec<_>>());
    // A list no number holds is its column's alone, whose BigInts say each value.
    let integers = || listed(&number).filter(|values| values.iter().all(|n| n.as_i64().is_some_and(|n| n.unsigned_abs() < 1 << 53)));
    // A truth value MySQL and SQLite write as its number.
    let truth = || leaf("integer", json!({ "reads": { "column": "bool", "of": "number" } }), listed(&|v| json!(i32::from(v == "true" || v == "1"))));
    let boolean = || leaf("boolean", json!({}), listed(&|v| json!(v == "true")));
    let non_finite = |more: Value| {
        let texts: Vec<Value> = NON_FINITE_TEXT.iter().filter(|text| dialect == Dialect::Postgres && is_true(&of[if **text == "NaN" { "nan" } else { "infinity" }])).map(|text| json!(text)).collect();
        (!texts.is_empty()).then(|| leaf_of(&ts, None, more, Some(texts)))
    };
    let either = |number: Value, text: Option<Value>| json!({ "anyOf": std::iter::once(number).chain(text).collect::<Vec<_>>() });
    match kind(of) {
        "boolean" => {
            return match dialect {
                Dialect::Mysql => json!({ "anyOf": [boolean(), truth()] }),
                Dialect::Sqlite => truth(),
                _ => boolean(),
            }
        }
        "integer" if column == "bool" => return truth(),
        // An oid is its text.
        "integer" if dialect == Dialect::Postgres && bare_name(of) == "oid" => return leaf("string", json!({ "reads": { "column": column } }), None),
        "integer" if column == "int8" => return leaf("integer", json!({ "wide": true, "reads": if is_true(&of["unsigned"]) { "unsigned" } else { "integer" } }), integers()),
        "integer" => return leaf("integer", if dialect == Dialect::Sqlite { json!({ "reads": "integer" }) } else { json!({}) }, integers()),
        "float" => return either(leaf("number", json!({ "fraction": true }), listed(&number)), non_finite(json!({ "reads": { "column": "float" } }))),
        "decimal" if reads.decimal.is_none() => return leaf("number", json!({ "fraction": true }), None),
        "decimal" => return either(leaf("number", json!({ "decimal": true }), None), non_finite(json!({ "decimal": true }))),
        // A SQLite column, by what a client reads its declared type as: a REAL it could not store as an INTEGER stays a number.
        "union" if dialect == Dialect::Sqlite => match column.as_str() {
            // A table that isn't STRICT stores the text 'true' in a BOOLEAN column as text.
            "bool" => return either(truth(), Some(leaf("string", json!({ "reads": { "column": "bool" } }), None))),
            "int8" => return leaf("number", json!({ "wide": true, "reads": "integer" }), None),
            "float" => return leaf("number", json!({ "fraction": true }), None),
            "int" => return leaf("number", json!({ "reads": "integer" }), None),
            "text" => {}
            _ => return json!({ "anyOf": [leaf_of("number", Some("number"), json!({ "reads": "integer" }), None), leaf_of("string", Some("string"), json!({}), None)] }),
        },
        // PostGIS and MySQL write a geometry as GeoJSON, which only a codec's column is too; a geography is its text.
        "geometry" if dialect != Dialect::Postgres || bare_name(of) == "geometry" => {
            return match plan_of(of, dialect, codecs, false) {
                // MySQL's GeoJSON names no SRID, so only a column that declares one says it.
                Some(_) if dialect == Dialect::Mysql && of.get("srid").is_none() => leaf_of(ts.strip_suffix(" & { srid: number }").unwrap_or(&ts), Some("object"), json!({}), None),
                Some(codec) => leaf("object", json!({ "reads": { "column": column, "codec": codec, "of": "object" } }), None),
                None => json!({ "type": "object", "properties": { "type": { "type": "string" }, "coordinates": {}, "geometries": {}, "bbox": {}, "crs": {} }, "required": ["type"], "additionalProperties": false }),
            }
        }
        _ => {}
    }
    let mut more = Map::new();
    more.extend(text_of(of, &column, reads).map(|at| ("reads".to_string(), at)));
    if is_wordless(kind(of)) {
        more.insert("wordless".into(), true.into());
    }
    leaf("string", more.into(), if kind(of) == "string" { listed(&|v| json!(v)) } else { None })
}

/// Whether no text of a kind spells NaN or an infinity as Postgres writes a decimal's (src/render.ts, `WORDS`).
fn is_wordless(kind: &str) -> bool {
    !matches!(kind, "string" | "opaque" | "xml")
}

/// What makes the text a database writes inside a document for a value of `t`, of the kind `column`,
/// that column's value (src/render.ts, `textOf`): a Temporal codec by itself, or the column's own
/// reader and its codecs. None where the text is the value.
fn text_of(t: &Value, column: &str, Reads { dialect, codecs, .. }: Reads<'_>) -> Option<Value> {
    let codec = plan_of(t, dialect, codecs, false);
    if codec.as_ref().and_then(Value::as_str).is_some_and(|codec| matches!(codec, "date" | "time" | "datetime" | "instant" | "zoned_datetime" | "duration")) {
        return codec;
    }
    // MySQL always writes six digits of a second, and SQL Server leaves out a fraction of zeros and
    // writes a zero offset as `Z` (src/render.ts, `MOMENTS`).
    let moment = match (dialect, kind(t)) {
        (Dialect::Mysql, "datetime" | "instant") | (Dialect::Sqlserver, "datetime") => Some("timestamp"),
        (Dialect::Mysql, "duration") | (Dialect::Sqlserver, "time") => Some("time"),
        (Dialect::Sqlserver, "zoned_datetime") => Some("timestamptz"),
        _ => None,
    };
    if let Some(moment) = moment {
        let digits = t.get("tick").and_then(Value::as_str).map_or(0, digits_of);
        return match digits {
            0 if dialect == Dialect::Sqlserver && kind(t) != "zoned_datetime" => None,
            0 => Some(json!({ "column": moment })),
            digits => Some(json!({ "column": moment, "digits": digits })),
        };
    }
    // Only Postgres writes a date in a style of its own.
    if codec.is_none() && (column == "text" || (column == "date" && dialect != Dialect::Postgres)) {
        return None;
    }
    let mut at = Map::from_iter([("column".to_string(), Value::from(column))]);
    at.extend(codec.map(|codec| ("codec".to_string(), codec)));
    Some(at.into())
}

/// The digits of a second a type keeps, from its tick (src/render.ts, `digitsOf`).
fn digits_of(tick: &str) -> usize {
    match tick.strip_prefix("1/") {
        Some("300") => 3,
        Some(parts) => parts.strip_prefix('1').filter(|zeros| !zeros.is_empty() && zeros.bytes().all(|b| b == b'0')).map_or(0, str::len),
        None => 0,
    }
}
