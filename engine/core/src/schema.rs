//! JSON Schema as the engine writes one, and the values no JSON a database writes holds: each
//! database's writer has its own spelling of a value inside a document, which a reader of the type
//! descriptor takes (`spec/README.md`) and the oracle holds every document to, but for one it writes no
//! JSON for that a type states (a SQLite blob, which it reads as JSONB), whose statement is refused
//! ([`refused`]).

use crate::dialect::Dialect;
use crate::types::{GeometrySubtype, GeometryType, Kind, Type};
use serde_json::{json, Map, Value};

/// The schema admitting null as well: a bare `type` becomes the two-member list, unless it is
/// `null` already, and anything else an `anyOf` with null; the empty schema already admits
/// everything.
pub fn nullable(schema: Value) -> Value {
    match schema {
        Value::Object(map) if map.len() == 1 && map.contains_key("type") => match &map["type"] {
            Value::String(t) if t == "null" => Value::Object(map),
            Value::String(t) => json!({"type": [t, "null"]}),
            _ => json!({"anyOf": [Value::Object(map), {"type": "null"}]}),
        },
        Value::Object(map) if map.is_empty() => Value::Object(map),
        other => json!({"anyOf": [other, {"type": "null"}]}),
    }
}

/// The type's name without the schema that qualifies it: `hstore` of `public.hstore`.
fn bare_name(ty: &Type) -> &str {
    ty.label.as_deref().map(|n| n.rsplit('.').next().unwrap_or(n)).unwrap_or("")
}

/// The built-in types the format structures and Postgres writes inside a document as their text. Each is
/// known by its whole label, which a type of another schema never has, since the engine qualifies one: a
/// composite of the user's named `public.point` is an object of its fields there.
const POSTGRES_STRUCTURES: [&str; 11] = ["bit", "varbit", "point", "line", "lseg", "box", "path", "polygon", "circle", "inet", "cidr"];

/// Whether Postgres writes a value of `ty` inside a document as its text, where its kind would say a number,
/// an array, an object or several: an oid, a type the format structures, one of no form it has, and a
/// geography. A type with a cast of its own to JSON is any JSON by then.
pub fn postgres_text_in_json(ty: &Type) -> bool {
    let name = bare_name(ty);
    match &ty.kind {
        Kind::Opaque => true,
        Kind::Integer(_) => name == "oid",
        Kind::Geometry(_) => name == "geography",
        Kind::Array(_) if matches!(name, "vector" | "halfvec" | "sparsevec") => true,
        Kind::Array(_) | Kind::Struct(_) | Kind::Union(_) => ty.label.as_deref().is_some_and(|label| POSTGRES_STRUCTURES.contains(&label)),
        _ => false,
    }
}

/// The diagnostic code of a statement whose JSON document holds a value its database writes no
/// JSON for that a type states ([`refused`]).
pub const UNWRITTEN: u32 = 25;

/// Why `dialect` cannot write a value of `ty` inside a JSON document it builds, itself or a value
/// inside it: it writes text that isn't JSON or another value, or fails as the statement runs. The
/// message says what to write instead.
fn refusal(ty: &Type, dialect: Dialect) -> Option<String> {
    let own = match (dialect, &ty.kind) {
        // PostGIS's cast to JSON fails on every row that holds a curve or a polyhedral surface.
        (Dialect::Postgres, Kind::Geometry(GeometryType { subtype: Some(subtype), .. })) if bare_name(ty) == "geometry" => no_geojson(*subtype).map(|name| {
            format!(
                "PostGIS writes no GeoJSON for a {name} and fails as the statement runs: write {}",
                // A polyhedral surface has no lines to stroke it into.
                if *subtype == GeometrySubtype::Polyhedralsurface { "ST_AsText(shape) for its text" } else { "ST_CurveToLine(shape) for its lines, or ST_AsText(shape) for its text" },
            )
        }),
        // Text in a character set of two bytes or more a character (`ucs2`, `utf16`, `utf16le`,
        // `utf32`) MySQL writes as its bytes, unconverted, which a client reads as UTF-8: an `ENUM`'s
        // or a `SET`'s too.
        (Dialect::Mysql, Kind::String(text)) if matches!(text.encoding.as_deref(), Some("UTF-16" | "UTF-32")) => {
            Some("MySQL writes text in a UTF-16 or UTF-32 character set into a JSON document as its bytes, which loses every character past ASCII: convert it first, as in CONVERT(name USING utf8mb4)".into())
        }
        // SQLite checks JSONB's header only in part: `x'01'` is `true`, and many another no JSON.
        (Dialect::Sqlite, Kind::Bytes(_)) => {
            Some("SQLite reads a blob inside a JSON document as JSONB, which writes another value or text that isn't JSON: write hex(value) for its bytes, or json(value) for a column that holds JSONB".into())
        }
        // A CLR type: SQL Server 2025 refuses one as the statement runs, and 2022 writes an empty XML
        // element in its place.
        (Dialect::Sqlserver, Kind::Opaque) if matches!(bare_name(ty), "hierarchyid" | "geometry" | "geography") => Some(format!(
            "SQL Server writes no JSON for a {} inside json_object() or json_array(): SQL Server 2025 refuses it as the statement runs, and 2022 writes an empty XML string. Write its text instead, as in {}",
            bare_name(ty),
            if bare_name(ty) == "hierarchyid" { "path.ToString()" } else { "shape.STAsText()" },
        )),
        _ => None,
    };
    own.or_else(|| ty.inner().into_iter().find_map(|part| refusal(part, dialect)))
}

/// Why a document a value of `ty` holds, at any depth, cannot be written as `dialect` writes it
/// ([`refusal`]), each domain inside a document read as its base ([`Type::renamed`]); none where
/// every one can.
pub fn refused(ty: &Type, dialect: Dialect, bases: &impl Fn(&str) -> Option<String>) -> Option<String> {
    match &ty.kind {
        Kind::JsonEncoded(document) => refusal(&document.value.ty.clone().renamed(bases), dialect),
        _ => ty.inner().into_iter().find_map(|part| refused(part, dialect, bases)),
    }
}

/// PostGIS's name for a geometry of `subtype` that has no GeoJSON form, a curve or a polyhedral
/// surface; none for every other.
fn no_geojson(subtype: GeometrySubtype) -> Option<&'static str> {
    use GeometrySubtype::*;
    match subtype {
        Circularstring => Some("CircularString"),
        Compoundcurve => Some("CompoundCurve"),
        Curvepolygon => Some("CurvePolygon"),
        Multicurve => Some("MultiCurve"),
        Multisurface => Some("MultiSurface"),
        Polyhedralsurface => Some("PolyhedralSurface"),
        Point | Linestring | Polygon | Multipoint | Multilinestring | Multipolygon | Geometrycollection | Triangle | Tin => None,
    }
}

/// Whether a type SQLite declares names a 64-bit integer: `BIGINT`, `INT8` or `UNSIGNED BIG INT`, the
/// names SQLite's own documentation lists for one, in any case, with any spacing between words and
/// a size after it ignored (`bigint(20)`, as a MySQL dump writes it). `INTEGER`, `INT` and the
/// other integer names are SQLite's INTEGER, a `number`; so is the rowid, whatever its alias is
/// declared, since only `INTEGER PRIMARY KEY` is one.
pub fn sqlite_int8_declared(declared: &str) -> bool {
    let base = declared.split('(').next().unwrap_or("").split_whitespace().map(str::to_ascii_lowercase).collect::<Vec<_>>().join(" ");
    matches!(base.as_str(), "bigint" | "int8" | "unsigned big int")
}

/// The OpenAPI format registry's name for an integer's width, `int8` to `uint64`.
const WIDTH_FORMATS: [&str; 8] = ["int8", "uint8", "int16", "uint16", "int32", "uint32", "int64", "uint64"];

/// A JSON Schema in one short line, as [`Type::short`] writes a type: an object's keys
/// (`{ id: int64, name?: string }`, and `*: T` for its others), an array's items (`string[]`,
/// `[int32, string]`), a union (`number | 'NaN'`), a value that may be null with `?`, an integer by
/// its width's format (`int64`, `uint8`), else by its bounds where they are a width's and else by
/// them, any other format or a pattern in parentheses, and any JSON as `any`.
pub fn short(schema: &Value) -> String {
    let m = match schema {
        Value::Bool(false) => return "never".into(),
        Value::Object(m) => m,
        _ => return "any".into(),
    };
    if m.contains_key("not") {
        return "never".into();
    }
    let null = json!({"type": "null"});
    if let Some(Value::Array(members)) = m.get("anyOf") {
        let parts: Vec<String> = members.iter().filter(|s| **s != null).map(short).collect();
        return maybe_null(parts, members.contains(&null));
    }
    if let Some(Value::Array(values)) = m.get("enum") {
        return values.iter().map(|v| if let Value::String(s) = v { format!("'{}'", s.replace('\'', "''")) } else { v.to_string() }).collect::<Vec<_>>().join(" | ");
    }
    let kinds: Vec<&str> = match m.get("type") {
        Some(Value::String(t)) => vec![t.as_str()],
        Some(Value::Array(ts)) => ts.iter().filter_map(Value::as_str).collect(),
        _ => return "any".into(),
    };
    let parts: Vec<String> = kinds.iter().filter(|k| **k != "null").map(|k| kind_short(k, m)).collect();
    if parts.is_empty() {
        return "null".into();
    }
    maybe_null(parts, kinds.contains(&"null"))
}

/// Alternatives in one line, and `?` after them where null is one too.
fn maybe_null(parts: Vec<String>, null: bool) -> String {
    let joined = parts.join(" | ");
    match (null, joined.contains(" | ")) {
        (false, _) => joined,
        (true, true) => format!("({joined})?"),
        (true, false) => format!("{joined}?"),
    }
}

/// One of a schema's JSON types in short ([`short`]).
fn kind_short(kind: &str, m: &Map<String, Value>) -> String {
    let format = m.get("format").and_then(Value::as_str);
    match kind {
        "string" => match (format, m.get("pattern").and_then(Value::as_str)) {
            (_, Some(pattern)) => format!("string(/{pattern}/)"),
            (Some(format), None) => format!("string({format})"),
            (None, None) => "string".into(),
        },
        "integer" if format.is_some_and(|f| WIDTH_FORMATS.contains(&f)) => format.unwrap_or_default().into(),
        "integer" => {
            let bound = |key: &str| m.get(key).and_then(|v| v.as_i64().map(i128::from).or_else(|| v.as_u64().map(i128::from)));
            match (bound("minimum"), bound("maximum")) {
                (Some(min), Some(max)) => match (1..=64u32).find(|bits| (min, max) == (-(1i128 << (bits - 1)), (1i128 << (bits - 1)) - 1) || (min, max) == (0, (1i128 << bits) - 1)) {
                    Some(bits) if min < 0 => format!("int{bits}"),
                    Some(bits) => format!("uint{bits}"),
                    None => format!("integer({min}..{max})"),
                },
                _ => format.map_or_else(|| "integer".into(), |f| format!("integer({f})")),
            }
        }
        "number" => format.map_or_else(|| "number".into(), |f| format!("number({f})")),
        "array" => match m.get("prefixItems").and_then(Value::as_array) {
            Some(prefix) => {
                let mut items: Vec<String> = prefix.iter().map(short).collect();
                match m.get("items") {
                    Some(Value::Bool(false)) => {}
                    rest => items.push(format!("...{}", rest.map_or_else(|| "any".into(), short))),
                }
                format!("[{}]", items.join(", "))
            }
            None => {
                let items = m.get("items").map_or_else(|| "any".into(), short);
                if items.contains(' ') { format!("({items})[]") } else { format!("{items}[]") }
            }
        },
        "object" => {
            let required: Vec<&str> = m.get("required").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).collect();
            let mut fields: Vec<String> = m.get("properties").and_then(Value::as_object).into_iter().flatten().map(|(k, s)| format!("{k}{}: {}", if required.contains(&k.as_str()) { "" } else { "?" }, short(s))).collect();
            match m.get("additionalProperties") {
                Some(Value::Bool(false)) => {}
                Some(other) => fields.push(format!("*: {}", short(other))),
                None if fields.is_empty() => return "object".into(),
                None => fields.push("*: any".into()),
            }
            if fields.is_empty() { "{}".into() } else { format!("{{ {} }}", fields.join(", ")) }
        }
        other => other.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{Field, Slot};

    fn field(name: &str, ty: Type, nullable: bool) -> Field {
        Field::new(name, ty, nullable)
    }

    /// A value a database writes no JSON for that a type states is refused inside a document, at
    /// any depth, and only there.
    #[test]
    fn a_value_no_writer_writes_is_refused_inside_a_document() {
        use crate::types::{ArrayType, EnumType, EnumValue, StringType};
        let none = |_: &str| None;
        let inside = |ty: Type| Type::json_of(Slot::non_null(Type::structure(vec![field("v", ty, true)])));
        // SQLite reads a blob as JSONB.
        let blob = refused(&inside(Type::bytes()), Dialect::Sqlite, &none).unwrap();
        assert!(blob.contains("hex(value)") && blob.contains("json(value)"), "{blob}");
        assert_eq!(refused(&Type::bytes(), Dialect::Sqlite, &none), None);
        assert_eq!(refused(&inside(Type::string()), Dialect::Sqlite, &none), None);
        // An array of documents, and a document inside a document.
        assert!(refused(&Type::array(Slot::non_null(inside(Type::bytes()))), Dialect::Sqlite, &none).is_some());
        assert!(refused(&inside(inside(Type::bytes())), Dialect::Sqlite, &none).is_some());
        // MySQL writes UTF-16 and UTF-32 text as its bytes: a string's, an ENUM's and a SET's.
        let utf16 = Type::new(Kind::String(StringType { encoding: Some("UTF-16".into()), ..StringType::default() }));
        let utf32 = Type::new(Kind::String(StringType { encoding: Some("UTF-32".into()), ..StringType::default() }));
        let labels = Type::new(Kind::Literal(EnumType { ty: Box::new(utf32.clone()), values: vec![EnumValue { value: "x".into(), name: None }] }));
        let set = Type::new(Kind::Array(ArrayType { distinct: true, ..ArrayType::of(Slot::non_null(utf16.clone())) })).named("set");
        for ty in [utf16.clone(), labels, set] {
            assert!(refused(&inside(ty.clone()), Dialect::Mysql, &none).unwrap().contains("CONVERT("), "{ty:?}");
        }
        assert_eq!(refused(&inside(Type::string()), Dialect::Mysql, &none), None);
        assert_eq!(refused(&utf16, Dialect::Mysql, &none), None);
        // SQL Server writes no JSON for a CLR type.
        for (name, fix) in [("hierarchyid", "ToString()"), ("geometry", "STAsText()"), ("geography", "STAsText()")] {
            assert!(refused(&inside(Type::opaque(name)), Dialect::Sqlserver, &none).unwrap().contains(fix), "{name}");
        }
        assert_eq!(refused(&inside(Type::opaque("sql_variant")), Dialect::Sqlserver, &none), None);
        // PostGIS writes no GeoJSON for a curve or a polyhedral surface, and writes a TIN and a triangle.
        let geometry = |subtype| Type::new(Kind::Geometry(GeometryType { subtype: Some(subtype), ..GeometryType::default() })).named("public.geometry");
        assert!(refused(&inside(geometry(GeometrySubtype::Circularstring)), Dialect::Postgres, &none).unwrap().contains("CircularString"));
        assert!(!refused(&inside(geometry(GeometrySubtype::Polyhedralsurface)), Dialect::Postgres, &none).unwrap().contains("ST_CurveToLine"));
        for subtype in [GeometrySubtype::Point, GeometrySubtype::Tin, GeometrySubtype::Triangle] {
            assert_eq!(refused(&inside(geometry(subtype)), Dialect::Postgres, &none), None, "{subtype:?}");
        }
        // A domain is read as its base.
        assert!(refused(&inside(Type::opaque("public.place")), Dialect::Sqlserver, &|n: &str| (n == "public.place").then(|| "geometry".to_string())).is_some());
    }

    /// A schema in short reads as a type does in short.
    #[test]
    fn a_schema_in_short() {
        let row = json!({"type": "object", "properties": {"id": {"type": "integer", "format": "int64"}, "n": {"anyOf": [{"type": "number"}, {"enum": ["NaN"]}, {"type": "null"}]}, "tags": {"type": "array", "items": {"type": ["string", "null"]}}}, "required": ["id", "n", "tags"], "additionalProperties": false});
        assert_eq!(short(&row), "{ id: int64, n: (number | 'NaN')?, tags: string?[] }");
        assert_eq!(short(&json!({"type": "object", "properties": {"a": {"type": "string", "format": "uuid"}}, "required": [], "additionalProperties": {"type": "integer"}})), "{ a?: string(uuid), *: integer }");
        assert_eq!(short(&json!({"type": "array", "prefixItems": [{"type": "integer", "minimum": 0, "maximum": 255}, {"type": ["string", "null"]}], "items": false})), "[uint8, string?]");
        assert_eq!(short(&json!({"type": "integer", "minimum": 1, "maximum": 10})), "integer(1..10)");
        assert_eq!(short(&json!({"type": "integer", "format": "uint64", "minimum": 0})), "uint64");
        assert_eq!((short(&json!(true)), short(&json!({})), short(&json!(false)), short(&json!({"type": "object"}))), ("any".into(), "any".into(), "never".into(), "object".into()));
    }

    #[test]
    fn nullable_widens_a_bare_type_and_wraps_the_rest() {
        assert_eq!(nullable(json!({"type": "string"})), json!({"type": ["string", "null"]}));
        assert_eq!(nullable(json!({"type": "string", "format": "uuid"})), json!({"anyOf": [{"type": "string", "format": "uuid"}, {"type": "null"}]}));
        assert_eq!(nullable(json!({"type": ["string", "null"]})), json!({"anyOf": [{"type": ["string", "null"]}, {"type": "null"}]}));
        assert_eq!(nullable(json!({})), json!({}));
        assert_eq!(nullable(json!({"$ref": "#/components/schemas/X"})), json!({"anyOf": [{"$ref": "#/components/schemas/X"}, {"type": "null"}]}));
    }
}
