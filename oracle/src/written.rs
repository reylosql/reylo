//! The JSON each database writes for a value inside a document it builds, as a JSON Schema: the
//! spellings a reader of the type descriptor takes, which the type never states (`spec/README.md`), and
//! which the oracle holds every document to. The docs page of each database states the same writer's
//! changes to a value (`site/content/docs/<database>.mdx`).

use reylo_engine_core::dialect::Dialect;
use reylo_engine_core::schema::{nullable, postgres_text_in_json};
use reylo_engine_core::types::{IntegerType, Kind, Slot, Type};
use serde_json::{json, Map, Value};

/// The JSON Schema of the JSON `dialect` writes for a document `value` was written into. A domain is
/// written as its base, whose name the rules key on ([`Type::renamed`]).
pub(crate) fn written(value: &Slot, dialect: Dialect) -> Value {
    let schema = of(&value.ty, dialect);
    if value.nullable { nullable(schema) } else { schema }
}

/// A value's schema: its database's own spelling of the type, or the one every database shares.
fn of(ty: &Type, dialect: Dialect) -> Value {
    let own = match dialect {
        Dialect::Postgres => by_postgres(ty),
        Dialect::Mysql => by_mysql(ty),
        Dialect::Sqlite => by_sqlite(ty),
        Dialect::Sqlserver => by_sqlserver(ty),
        // The engine types no document ClickHouse builds.
        Dialect::Clickhouse => Some(json!({})),
    };
    own.unwrap_or_else(|| by_every(ty, dialect))
}

/// The type's name without the schema that qualifies it: `hstore` of `public.hstore`.
fn bare_name(ty: &Type) -> &str {
    ty.label.as_deref().map(|n| n.rsplit('.').next().unwrap_or(n)).unwrap_or("")
}

/// The date and the time of day of a Postgres date or timestamp's text inside a document.
const PG_DATE: &str = "[0-9]{4,}-[0-9]{2}-[0-9]{2}";
const PG_TIME: &str = "[0-9]{2}:[0-9]{2}:[0-9]{2}(\\.[0-9]+)?";

fn by_postgres(ty: &Type) -> Option<Value> {
    let name = bare_name(ty);
    Some(match &ty.kind {
        // An array has as many levels as its value, which its type doesn't say. A list the statement
        // builds, which has no label, has its type's alone.
        Kind::Array(a) if name.starts_with('_') => json!({"type": "array", "items": {"anyOf": [written(&a.element, Dialect::Postgres), {"type": "array"}]}}),
        _ if postgres_text_in_json(ty) => text(),
        Kind::Map(_) if name == "hstore" => json!({"type": "object", "additionalProperties": {"type": ["string", "null"]}}),
        // PostGIS writes a geometry through its cast to JSON, a TIN as a GeometryCollection and a
        // triangle as a Polygon.
        Kind::Geometry(_) => geojson(),
        // JSON has no number for a non-finite value, which Postgres writes as text.
        Kind::Float(f) => beside_text(f.infinity, f.nan),
        Kind::Decimal(d) => beside_text(d.infinity, d.nan),
        // A date or a timestamp in XSD's style, its year of four digits or more and ` BC` after
        // one before the year 1, its fraction where it isn't zero, an offset in hours and
        // minutes and its seconds where they aren't zero (its hours in three digits as far as a
        // POSIX zone's summer reaches, `+168:59`); an infinity as its text; a time as its
        // type's text; a UUID in lowercase. No RFC 3339 form writes all of them.
        Kind::Date(d) => form(&or_infinity(&format!("{PG_DATE}( BC)?"), d.infinity)),
        Kind::DateTime(d) => form(&or_infinity(&format!("{PG_DATE}T{PG_TIME}( BC)?"), d.infinity)),
        Kind::Instant(i) => form(&or_infinity(&format!("{PG_DATE}T{PG_TIME}[+-][0-9]{{2,3}}:[0-9]{{2}}(:[0-9]{{2}})?( BC)?"), i.infinity)),
        Kind::Time(t) if t.offset => form(&format!("^{PG_TIME}[+-][0-9]{{2,3}}(:[0-9]{{2}}(:[0-9]{{2}})?)?$")),
        Kind::Time(_) => form(&format!("^{PG_TIME}$")),
        // An interval in the session's `intervalstyle`, bytes in its `bytea_output` (`\x` and hex by
        // default, octal escapes under `escape`), a MAC address, XML and a range: the type's text.
        Kind::Duration(_) | Kind::Bytes(_) | Kind::Xml(_) | Kind::Range(_) | Kind::Multirange(_) => text(),
        Kind::Uuid(_) => form("^[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$"),
        _ => return None,
    })
}

/// MySQL's text of a DATETIME or a TIMESTAMP, with a space and its fraction.
const MYSQL_DATETIME: &str = "^[0-9]{4}-[0-9]{2}-[0-9]{2} [0-9]{2}:[0-9]{2}:[0-9]{2}(\\.[0-9]+)?$";

fn by_mysql(ty: &Type) -> Option<Value> {
    Some(match &ty.kind {
        // An ENUM's label, or the empty string MySQL stores for a value it doesn't list, which a
        // client refuses as a column's. One label alone is what a test left, which none passes.
        Kind::Enum(e) if ty.label.as_deref() == Some("enum") => json!({"enum": e.texts().chain([""]).collect::<std::collections::BTreeSet<&str>>()}),
        // A SET is its members joined by commas.
        Kind::Array(a) if a.distinct && ty.label.as_deref() == Some("set") => text(),
        // Binary data, a BIT among it, is its protocol type and its base64, `base64:type15:AQI=`. An
        // argument of another type that `coalesce` picks beside binary ones is written as its own type
        // is, so no pattern holds of what a binary expression writes.
        Kind::Array(_) if ty.label.as_deref() == Some("bit") => form("^base64:type[0-9]+:"),
        Kind::Bytes(_) => text(),
        // A truth value the server computes, as `true` or as 1, by the function that gives it.
        Kind::Boolean(_) => json!({"anyOf": [{"type": "boolean"}, truth_number()]}),
        Kind::DateTime(_) | Kind::Instant(_) => form(MYSQL_DATETIME),
        // A TIME, which runs past a day, with its fraction.
        Kind::Time(_) | Kind::Duration(_) => form("^-?[0-9]{2,}:[0-9]{2}:[0-9]{2}(\\.[0-9]+)?$"),
        // A DATE as its text, a zero date among them, which is no RFC 3339 date.
        Kind::Date(_) => form("^[0-9]{4}-[0-9]{2}-[0-9]{2}$"),
        Kind::Geometry(_) => geojson(),
        // A type of no form the engine knows.
        Kind::Opaque => json!({}),
        _ => return None,
    })
}

/// SQLite writes a value as its storage class: a number or text. A REAL is a number of 15 significant
/// digits before SQLite 3.53, which then rounds it.
fn by_sqlite(ty: &Type) -> Option<Value> {
    Some(match &ty.kind {
        Kind::Boolean(_) => truth_number(),
        // The engine refuses a statement that writes one ([`reylo_engine_core::schema::refused`]).
        Kind::Bytes(_) => Value::Bool(false),
        _ => return None,
    })
}

/// SQL Server writes a float of 16 significant digits, and a real of 8, a digit short of what each needs
/// to be read back as itself.
fn by_sqlserver(ty: &Type) -> Option<Value> {
    let time = "[0-9]{2}:[0-9]{2}:[0-9]{2}(\\.[0-9]+)?";
    Some(match &ty.kind {
        // A uniqueidentifier in upper case.
        Kind::Uuid(_) => form("^[0-9A-F]{8}(-[0-9A-F]{4}){3}-[0-9A-F]{12}$"),
        Kind::Date(_) => form("^[0-9]{4}-[0-9]{2}-[0-9]{2}$"),
        Kind::DateTime(_) => form(&format!("^[0-9]{{4}}-[0-9]{{2}}-[0-9]{{2}}T{time}$")),
        Kind::ZonedDateTime(_) => form(&format!("^[0-9]{{4}}-[0-9]{{2}}-[0-9]{{2}}T{time}(Z|[+-][0-9]{{2}}:[0-9]{{2}})$")),
        Kind::Time(_) => form(&format!("^{time}$")),
        Kind::Bytes(_) => form("^[A-Za-z0-9+/]*={0,2}$"),
        Kind::Xml(_) => text(),
        Kind::Opaque => json!({}),
        _ => return None,
    })
}

/// A value as every database spells it, or as its parts.
fn by_every(ty: &Type, dialect: Dialect) -> Value {
    let slot = |s: &Slot| written(s, dialect);
    match &ty.kind {
        Kind::Boolean(_) => json!({"type": "boolean"}),
        Kind::Integer(i) => integer(i),
        Kind::Float(_) | Kind::Decimal(_) => json!({"type": "number"}),
        Kind::String(t) => t.pattern.as_deref().map_or_else(text, form),
        // Each listed value as its type's are written, a truth value in both forms where it has two.
        Kind::Enum(e) | Kind::Literal(e) => {
            let base = of(&e.ty, dialect);
            let one = |v: &str| {
                let number = serde_json::from_str::<serde_json::Number>(v).map(Value::Number);
                let truth = matches!(v, "true" | "false").then(|| [Value::Bool(v == "true"), json!(i32::from(v == "true"))]);
                truth.into_iter().flatten().chain(number).chain([json!(v)]).filter(|v| reylo_engine_core::schema_type::admits(&base, v)).collect::<Vec<_>>()
            };
            json!({"enum": e.texts().flat_map(one).collect::<Vec<_>>()})
        }
        Kind::Array(a) => json!({"type": "array", "items": slot(&a.element)}),
        Kind::Tuple(t) => {
            let places: Vec<Value> = t.elements.iter().chain(&t.optional_elements).map(slot).collect();
            json!({"type": "array", "prefixItems": places, "items": t.rest.as_deref().map_or(Value::Bool(false), slot), "minItems": t.elements.len()})
        }
        Kind::Struct(s) => {
            let properties: Map<String, Value> = s.fields.iter().map(|f| (f.name.clone(), slot(&f.slot()))).collect();
            let required: Vec<&str> = s.fields.iter().filter(|f| !f.optional).map(|f| f.name.as_str()).collect();
            json!({"type": "object", "properties": properties, "required": required, "additionalProperties": s.extra.as_deref().map_or(Value::Bool(false), slot)})
        }
        Kind::Map(m) => json!({"type": "object", "additionalProperties": slot(&m.value)}),
        Kind::Union(u) => json!({"anyOf": u.members.iter().map(|m| of(m, dialect)).collect::<Vec<_>>()}),
        Kind::Json(_) => ty.schema().unwrap_or_else(|| json!({})),
        Kind::Null => json!({"type": "null"}),
        Kind::Never => Value::Bool(false),
        // Any other is a kind no database writes there.
        _ => json!({}),
    }
}

/// An integer within its width.
fn integer(i: &IntegerType) -> Value {
    let mut schema = json!({"type": "integer"});
    if let Some(bits @ 1..=64) = i.bits {
        let (min, max) = if i.unsigned { (json!(0), json!(u64::MAX >> (64 - bits))) } else { (json!(i64::MIN >> (64 - bits)), json!(i64::MAX >> (64 - bits))) };
        schema["minimum"] = min;
        schema["maximum"] = max;
    } else if i.unsigned {
        schema["minimum"] = json!(0);
    }
    schema
}

/// Text of no form a pattern states.
fn text() -> Value {
    json!({"type": "string"})
}

/// Text of the form `pattern` matches.
fn form(pattern: &str) -> Value {
    json!({"type": "string", "pattern": pattern})
}

/// A truth value a database writes as a number.
fn truth_number() -> Value {
    json!({"type": "integer", "minimum": 0, "maximum": 1})
}

/// The pattern of a Postgres date's or a timestamp's text, `infinity` or `-infinity` where it may be.
fn or_infinity(form: &str, infinity: bool) -> String {
    if infinity { format!("^({form}|-?infinity)$") } else { format!("^{form}$") }
}

/// A number, and beside it the text a non-finite value is written as.
fn beside_text(infinity: bool, nan: bool) -> Value {
    let texts: Vec<&str> = nan.then_some("NaN").into_iter().chain(infinity.then_some(["Infinity", "-Infinity"]).into_iter().flatten()).collect();
    if texts.is_empty() { json!({"type": "number"}) } else { json!({"anyOf": [{"type": "number"}, {"enum": texts}]}) }
}

/// A GeoJSON geometry, as PostGIS and MySQL write a spatial value.
fn geojson() -> Value {
    json!({
        "type": "object",
        "properties": {"type": {"type": "string"}, "coordinates": {}, "geometries": {}, "bbox": {}, "crs": {}},
        "required": ["type"],
        "additionalProperties": false
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use reylo_engine_core::types::{ArrayType, DateTimeType, DateType, Field, FloatType, InstantType, TimeType, MICROSECOND};

    /// Whether `dialect` may write `json` for a value of `ty`.
    fn writes(dialect: Dialect, ty: &Type, json: Value) -> bool {
        crate::seed::schema_contradiction(&written(&Slot::non_null(ty.clone()), dialect), &json, "").is_none()
    }

    fn field(name: &str, ty: Type) -> Field {
        Field::new(name, ty, false)
    }

    #[test]
    fn each_database_writes_its_own_json() {
        use Dialect::{Clickhouse, Mysql, Postgres, Sqlite, Sqlserver};
        let float8 = Type::new(Kind::Float(FloatType { exponent_bits: 11, mantissa_bits: 52, infinity: true, nan: true, ..FloatType::default() })).named("float8");
        let wall = Type::new(Kind::DateTime(DateTimeType { tick: Some(MICROSECOND.into()), ..DateTimeType::default() }));
        let set = Type::new(Kind::Array(ArrayType { distinct: true, ..ArrayType::of(Slot::non_null(Type::string())) })).named("set");
        let label = |values: &[&str]| Type::string_of(values.iter().map(|v| v.to_string()).collect()).named("enum");
        let point = |name: &str| Type::structure(vec![field("x", Type::double())]).named(name);
        let yes = Type::one_of(Type::boolean(), vec!["true".into()]);
        for (dialect, ty, good, bad) in [
            (Postgres, &float8, vec![json!(1.5), json!("NaN"), json!("-Infinity")], vec![json!("nan"), json!(null)]),
            (Mysql, &float8, vec![json!(1.5)], vec![json!("NaN")]),
            (Postgres, &Type::unsigned(32).named("oid"), vec![json!("7")], vec![json!(7)]),
            (Postgres, &Type::integer(64), vec![json!(9007199254740993i64)], vec![json!("7"), json!(1.5)]),
            // A type of no form the format has is its text, whoever made it.
            (Postgres, &Type::opaque("public.unheard_of"), vec![json!("x")], vec![json!(1), json!({})]),
            // A built-in structure is its text, and a composite of its name an object.
            (Postgres, &point("point"), vec![json!("(1,2)")], vec![json!({"x": 1})]),
            (Postgres, &point("public.point"), vec![json!({"x": 1})], vec![json!("(1,2)")]),
            (Mysql, &wall, vec![json!("2026-01-01 10:00:00.000000")], vec![json!("2026-01-01T10:00:00")]),
            (Sqlserver, &wall, vec![json!("2026-01-01T10:00:00"), json!("2026-01-01T10:00:00.5")], vec![json!("2026-01-01 10:00:00")]),
            (Mysql, &set, vec![json!("x,y")], vec![json!(["x", "y"])]),
            (Mysql, &Type::boolean(), vec![json!(true), json!(1)], vec![json!(2), json!("1")]),
            (Mysql, &yes, vec![json!(true), json!(1)], vec![json!(false), json!(0)]),
            (Postgres, &yes, vec![json!(true)], vec![json!(1), json!(false)]),
            (Sqlite, &Type::boolean(), vec![json!(0)], vec![json!(true)]),
            // An ENUM may hold the empty string it lists nowhere, but not where a test left it one label.
            (Mysql, &label(&["b", "a"]), vec![json!("a"), json!("")], vec![json!("c")]),
            (Mysql, &label(&["a"]), vec![json!("a")], vec![json!("")]),
            (Clickhouse, &float8, vec![json!("1.5"), json!({})], vec![]),
        ] {
            for json in good {
                assert!(writes(dialect, ty, json.clone()), "{dialect:?} {}: {json}", ty.short());
            }
            for json in bad {
                assert!(!writes(dialect, ty, json.clone()), "{dialect:?} {}: {json}", ty.short());
            }
        }
    }

    #[test]
    fn an_array_of_postgres_s_own_has_the_levels_of_its_value_and_a_list_its_type_s() {
        let list = Type::array(Slot::nullable(Type::integer(32)));
        let array = list.clone().named("_int4");
        for (ty, deeper) in [(&list, false), (&array, true)] {
            assert!(writes(Dialect::Postgres, ty, json!([1, null])) && !writes(Dialect::Postgres, ty, json!(["1"])));
            assert_eq!(writes(Dialect::Postgres, ty, json!([[1], [2]])), deeper);
        }
        assert!(!writes(Dialect::Postgres, &reylo_engine_core::shape::empty_array(), json!([[]])));
    }

    #[test]
    fn a_built_object_holds_its_keys_alone() {
        let mut maybe = field("maybe", Type::string());
        maybe.optional = true;
        let row = Type::structure(vec![field("n", Type::integer(32)), maybe]);
        for (json, good) in [(json!({"n": 1}), true), (json!({"n": 1, "maybe": "x"}), true), (json!({"maybe": "x"}), false), (json!({"n": 1, "more": 1}), false), (json!({"n": null}), false)] {
            assert_eq!(writes(Dialect::Mysql, &row, json.clone()), good, "{json}");
        }
        let any = reylo_engine_core::shape::record(Slot::nullable(Type::string()));
        assert!(writes(Dialect::Sqlite, &any, json!({"a": null, "b": "x"})) && !writes(Dialect::Sqlite, &any, json!({"a": 1})));
    }

    /// Postgres writes a date, a timestamp and a time inside a document in forms no RFC 3339
    /// format admits all of: a BC year, a five-digit one, an offset with seconds or of more than a day.
    #[test]
    fn postgres_writes_its_dates_as_their_text() {
        let date = Type::new(Kind::Date(DateType { infinity: true, ..DateType::default() }));
        let timestamp = Type::new(Kind::DateTime(DateTimeType { tick: Some(MICROSECOND.into()), infinity: true, ..DateTimeType::default() }));
        let instant = Type::new(Kind::Instant(InstantType { tick: Some(MICROSECOND.into()), infinity: true, ..InstantType::default() }));
        let time = |offset: bool| Type::new(Kind::Time(TimeType { tick: Some(MICROSECOND.into()), offset, ..TimeType::default() }));
        for (ty, good, bad) in [
            (&date, &["2026-01-01", "0044-03-15 BC", "294276-12-31", "infinity"][..], &["2026-01-01T00:00:00", "26-01-01"][..]),
            (&timestamp, &["2026-01-01T12:00:00", "2026-01-01T12:00:00.5", "4714-11-24T00:00:00 BC", "-infinity"][..], &["2026-01-01 12:00:00", "2026-01-01T12:00:00+00:00"][..]),
            (&instant, &["2025-12-31T22:30:00-08:00", "1799-12-31T19:03:58-04:56:02", "0044-03-15T12:00:00-07:52:58 BC", "2026-07-08T12:59:00+168:59"][..], &["2026-01-01T12:00:00", "2026-01-01T12:00:00Z", "2026-01-01T12:00:00+1000:00"][..]),
            (&time(false), &["12:00:00", "24:00:00", "12:00:00.25"][..], &["12:00:00+05:30", "12:00"][..]),
            (&time(true), &["12:00:00+00", "12:00:00.25+05:30", "12:00:00-04:56:02"][..], &["12:00:00"][..]),
        ] {
            for text in good {
                assert!(writes(Dialect::Postgres, ty, json!(text)), "{text}");
            }
            for text in bad {
                assert!(!writes(Dialect::Postgres, ty, json!(text)), "{text}");
            }
        }
    }
}
