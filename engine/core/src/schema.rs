//! JSON Schema as a rendering of the type model: what a value of a [`Type`] looks like once it is
//! JSON. A spelling's format tells a client which decoder a value needs, so each one is stated
//! even where JSON has a native type.
//!
//! One type reads two ways, by where the value stands. A value the caller decodes itself (a
//! result column, a parameter) takes the caller's representation: `int8` as a digit string
//! unless [`SchemaOptions::int8_as_number`], `numeric` as a string, `bytea` as base64. A value
//! the database already serialized into a JSON document ([`SchemaOptions::in_json`]) is the JSON
//! that database's writer wrote ([`written`]): on Postgres `int8` and `numeric` as JSON numbers
//! and `bytea` as its text (`\x…` hex by default), on MySQL a `DATETIME` with a space and binary
//! data as `base64:type15:…`. There a format is the standard's name (JSON Schema's, or the OpenAPI
//! registry's) where the text is the standard's own, and otherwise the database's and its type's,
//! `postgres-timestamptz` or `mysql-datetime` ([`own_text`]). A value the writer writes no JSON for that a type states (a SQLite
//! blob, which it reads as JSONB) refuses the statement ([`refused`]).

use crate::dialect::Dialect;
use crate::types::{Field, GeometrySubtype, GeometryType, IntegerType, JsonType, Kind, Slot, StructType, Type, UnionType, UuidType};
use serde_json::{json, Map, Value};

/// Where a value stands and how the caller encodes what it decodes itself.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SchemaOptions {
    /// `int8` as a JSON number rather than a digit string where the caller decodes it (a
    /// host's `encoding.int8: number`). Inside a JSON document it is a number either way.
    pub int8_as_number: bool,
    /// The value is inside a JSON document this database wrote, whose writer writes each value
    /// its own way.
    pub in_json: Option<Dialect>,
    /// The value is one the caller passes (a parameter), not one the database returns: an
    /// array's elements are then non-null unless the statement says otherwise, where a result's
    /// may be null unless the statement shows they are not.
    pub input: bool,
}

impl SchemaOptions {
    /// A value inside a JSON document `dialect` wrote, where `int8_as_number` has nothing to decide.
    pub const fn in_json(dialect: Dialect) -> SchemaOptions {
        SchemaOptions { int8_as_number: false, in_json: Some(dialect), input: false }
    }

    /// A value the caller decodes itself: a result column, a parameter.
    pub fn wire(int8_as_number: bool) -> SchemaOptions {
        SchemaOptions { int8_as_number, in_json: None, input: false }
    }

    /// The same options for a value the caller passes.
    pub fn as_input(self) -> SchemaOptions {
        SchemaOptions { input: true, ..self }
    }

    /// The same options for a value inside a JSON document: one Postgres wrote, unless the value
    /// stands in a document another database wrote.
    pub fn inside_json(self) -> SchemaOptions {
        SchemaOptions { in_json: Some(self.in_json.unwrap_or(Dialect::Postgres)), ..self }
    }
}

/// The JSON Schema of the JSON `dialect` writes for a document a statement built, of `content`:
/// each value inside it as that database's JSON writer writes it.
pub fn written(content: &Slot, dialect: Dialect) -> Value {
    slot_schema(content, SchemaOptions::in_json(dialect))
}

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

/// A structured parameter's member: an array there keeps NULL elements, which the run time binds,
/// so an array a statement built with NULL elements goes back into a row; a top-level array
/// parameter's elements stay strict.
fn member_schema(ty: &Type, opts: SchemaOptions) -> Value {
    match &ty.kind {
        Kind::Array(a) if opts.input => json!({"type": "array", "items": if matches!(a.element.ty.kind, Kind::Never) { nothing() } else { nullable(member_schema(&a.element.ty, opts)) }}),
        _ => ty.json_schema(opts),
    }
}

/// A built-in type's name, which is its label: a type of another schema has its schema in its label
/// (`public.point`), so that a composite of the user's named so is no geometric type.
fn builtin_name(ty: &Type) -> &str {
    ty.label.as_deref().unwrap_or("")
}

/// The type's name without the schema that qualifies it: `hstore` of `public.hstore`.
fn bare_name(ty: &Type) -> &str {
    ty.label.as_deref().map(|n| n.rsplit('.').next().unwrap_or(n)).unwrap_or("")
}

/// The Postgres types whose form inside a JSON document their kind does not say, and which Postgres
/// writes there as their text, having no cast to JSON: types the format structures (a bit string, a
/// vector, a geometric type, a network address) and built-in system types, and the extensions'
/// on Neon and Supabase (PostGIS's others, cube, seg, isn, intarray, h3, hll, ip4r, pgx_ulid,
/// prefix, rdkit, roaringbitmap, semver, unit, VectorChord). An extension's type named nowhere
/// here may have a cast to JSON, so inside a document it is any JSON value.
pub const POSTGRES_TEXT_IN_JSON: &[&str] = &[
    "bit", "varbit", "vector", "halfvec", "sparsevec", "point", "line", "lseg", "box", "path", "polygon", "circle", "inet", "cidr", "money", "tsvector", "tsquery", "regclass", "regtype", "ltree", "lquery", "ltxtquery",
    "oid", "pg_lsn", "jsonpath", "xid", "xid8", "oid8", "regdatabase", "regproc", "regprocedure", "regoper", "regoperator", "regnamespace", "regrole", "regcollation", "regconfig", "regdictionary",
    "tid", "cid", "aclitem", "refcursor", "pg_snapshot", "txid_snapshot",
    "geography", "box2d", "box3d", "spheroid", "raster", "cube", "seg", "ean13", "isbn", "isbn13", "ismn", "ismn13", "issn", "issn13", "upc", "query_int", "h3index", "hll", "hll_hashval",
    "ip4", "ip4r", "ip6", "ip6r", "ipaddress", "iprange", "ulid", "prefix_range", "mol", "qmol", "xqmol", "reaction", "bfp", "sfp", "roaringbitmap", "s3vec",
    "semver", "semverrange", "semvermultirange", "unit", "unitrange", "unitmultirange", "rabitq8", "rabitq4",
];

/// Whether Postgres writes a value of `ty` inside a JSON document as its text, where its kind would
/// say a number, an array, an object or several: an oid, and each type `POSTGRES_TEXT_IN_JSON`
/// names. A built-in structure (a geometric type, a bit string, a network address) is known by its
/// own label, which a type of another schema never has, since the engine qualifies one: a composite
/// of the user's named `public.point` is an object of its fields there. An extension's type is known
/// by its name in whatever schema it was created in.
pub fn postgres_text_in_json(ty: &Type) -> bool {
    let name = bare_name(ty);
    match &ty.kind {
        Kind::Integer(_) => name == "oid",
        Kind::Array(_) if matches!(name, "vector" | "halfvec" | "sparsevec") => true,
        Kind::Array(_) | Kind::Struct(_) | Kind::Union(_) => POSTGRES_TEXT_IN_JSON.contains(&builtin_name(ty)),
        Kind::Opaque | Kind::Geometry(_) | Kind::Map(_) | Kind::ZonedDateTime(_) => POSTGRES_TEXT_IN_JSON.contains(&name),
        _ => false,
    }
}

/// The integers of a union that has a wider one.
fn mysql_narrower(u: &UnionType) -> impl Iterator<Item = &Type> {
    let bits = |m: &Type| if let Kind::Integer(i) = &m.kind { i.bits } else { None };
    let widest = u.members.iter().filter_map(bits).max();
    u.members.iter().filter(move |m| bits(m).is_some() && bits(m) < widest)
}

/// An integer's format: OpenAPI's `int32` or `int64` where its range fits one, an unsigned type
/// needing a bit more, and none past 64 bits, as an unsigned 64-bit integer reaches.
fn integer_format(i: &IntegerType) -> Option<&'static str> {
    // An integer of no stated width has no format.
    match i.bits? + u32::from(i.unsigned) {
        ..=32 => Some("int32"),
        ..=64 => Some("int64"),
        _ => None,
    }
}

/// A schema no value meets: a union of no members, which JSON Schema 2020-12 has no empty `anyOf` for.
fn nothing() -> Value {
    json!({"not": {}})
}

/// A value the database writes as its text, where its own JSON form is a string too. A note of
/// the engine's on what a database wrote goes in `$comment`, which JSON Schema keeps for notes
/// to a schema's readers, and `description` holds the comment the database keeps on a column.
fn text_of(ty: &Type) -> Value {
    json!({"type": "string", "$comment": format!("pg type {}", ty.label.as_deref().unwrap_or(ty.kind.name()))})
}

/// A slot's schema: its type's, admitting null where the slot may hold it.
fn slot_schema(s: &Slot, opts: SchemaOptions) -> Value {
    let schema = s.ty.json_schema(opts);
    if s.nullable { nullable(schema) } else { schema }
}

/// A date's or a timestamp's format and, beside it, infinity, which Postgres writes as the text
/// `infinity` or `-infinity`.
fn beside_format(format: &str, infinity: bool) -> Value {
    let mut forms = vec![json!({"type": "string", "format": format})];
    if infinity {
        forms.push(json!({"enum": ["infinity", "-infinity"]}));
    }
    if forms.len() == 1 { forms.remove(0) } else { json!({"anyOf": forms}) }
}

/// The values JSON writes as text when a float or a decimal holds them.
fn non_finite(infinity: bool, nan: bool) -> Vec<&'static str> {
    let mut out = Vec::new();
    if nan {
        out.push("NaN");
    }
    if infinity {
        out.extend(["Infinity", "-Infinity"]);
    }
    out
}

/// The diagnostic code of a statement whose JSON document holds a value its database writes no
/// JSON for that a type states ([`refused`]).
pub const UNWRITTEN: u32 = 25;

/// What a database's JSON writer does with a value inside a document it builds ([`in_document`]).
enum Inside {
    /// It writes the value as this JSON Schema says.
    Written(Value),
    /// It writes the value as its parts, or as the same JSON a caller's would be: an array, a row,
    /// a tuple, an enum, a union, a table and a document answer for their parts.
    Parts,
    /// It writes something no type states: text that isn't JSON, another value, or an error as
    /// the statement runs. The message says why, and what to write instead.
    Refused(String),
}

/// What `dialect` writes inside a JSON document for a value of `ty`: the one table of each
/// database's JSON writer, which every document an analysis carries is written by, and refused by
/// where a value has no JSON the writer keeps ([`refused`]). The docs page of each database states
/// the same writer's changes to a value (`site/content/docs/<database>.mdx`).
fn in_document(ty: &Type, dialect: Dialect) -> Inside {
    use Inside::{Parts, Refused, Written};
    match dialect {
        Dialect::Postgres => match &ty.kind {
            // A type the format structures, a geometric type among them, or one Postgres has no
            // cast to JSON for: its text.
            _ if postgres_text_in_json(ty) => Written(own_text(dialect, bare_name(ty))),
            // An hstore is an object of its keys, each value text or null.
            Kind::Map(_) if bare_name(ty) == "hstore" => Written(json!({"type": "object", "additionalProperties": {"type": ["string", "null"]}})),
            // A curve or a polyhedral surface, which GeoJSON has no form for: PostGIS's cast to JSON
            // fails on every row that holds one.
            Kind::Geometry(GeometryType { subtype: Some(subtype), .. }) if bare_name(ty) == "geometry" && no_geojson(*subtype).is_some() => Refused(format!(
                "PostGIS writes no GeoJSON for a {} and fails as the statement runs: write {}",
                no_geojson(*subtype).unwrap_or_default(),
                // A polyhedral surface has no lines to stroke it into.
                if *subtype == GeometrySubtype::Polyhedralsurface { "ST_AsText(shape) for its text" } else { "ST_CurveToLine(shape) for its lines, or ST_AsText(shape) for its text" },
            )),
            // PostGIS writes a geometry through its cast to JSON, as GeoJSON: a TIN as a
            // GeometryCollection and a triangle as a Polygon.
            Kind::Geometry(_) if bare_name(ty) == "geometry" => Written(geojson()),
            // A row whose columns were not read (a subquery's): an object of them.
            Kind::Opaque if bare_name(ty) == "record" => Written(json!({"type": "object"})),
            // An extension's type of no form the engine knows, which may have a cast to JSON, and a
            // tagged union, which no Postgres type is: any JSON value.
            Kind::Opaque | Kind::Geometry(_) | Kind::Map(_) => Written(json!({"$comment": format!("pg type {}", ty.label.as_deref().unwrap_or(ty.kind.name()))})),
            Kind::TaggedUnion(_) => Written(json!({})),
            // JSON has no number for a non-finite value, which Postgres writes as text.
            Kind::Float(f) => Written(beside_text(json!({"type": "number", "format": if f.exponent_bits <= 8 { "float" } else { "double" }}), non_finite(f.infinity, f.nan))),
            Kind::Decimal(d) => Written(beside_text(json!({"type": "number", "format": "decimal"}), non_finite(d.infinity, d.nan))),
            // Its text in the session's `bytea_output`: `\x` and hex by default, octal escapes
            // under `escape`. `bytea` is the format's own name for that text, which a reader
            // decodes in either form.
            Kind::Bytes(_) if !matches!(bare_name(ty), "macaddr" | "macaddr8") => Written(json!({"type": "string", "format": "bytea"})),
            // A date or a timestamp in XSD's style, its year of four digits or more and ` BC` after
            // one before the year 1, its fraction where it isn't zero, an offset in hours and
            // minutes and its seconds where they aren't zero (its hours in three digits as far as a
            // POSIX zone's summer reaches, `+168:59`); an infinity as its text; a time as its
            // type's text; a UUID in lowercase. No RFC 3339 form writes all of them.
            Kind::Date(d) => Written(own_form(dialect, "date", &or_infinity(&format!("{PG_DATE}( BC)?"), d.infinity))),
            Kind::DateTime(d) => Written(own_form(dialect, "timestamp", &or_infinity(&format!("{PG_DATE}T{PG_TIME}( BC)?"), d.infinity))),
            Kind::Instant(i) => Written(own_form(dialect, "timestamptz", &or_infinity(&format!("{PG_DATE}T{PG_TIME}[+-][0-9]{{2,3}}:[0-9]{{2}}(:[0-9]{{2}})?( BC)?"), i.infinity))),
            Kind::Time(t) if t.offset => Written(own_form(dialect, "timetz", &format!("^{PG_TIME}[+-][0-9]{{2,3}}(:[0-9]{{2}}(:[0-9]{{2}})?)?$"))),
            Kind::Time(_) => Written(own_form(dialect, "time", &format!("^{PG_TIME}$"))),
            // An interval in the session's `intervalstyle`, a MAC address, XML, and a range of
            // Postgres's own: the type's text. A range a schema defines is named by no format.
            Kind::Duration(_) => Written(own_text(dialect, "interval")),
            Kind::Bytes(_) | Kind::Xml(_) => Written(own_text(dialect, bare_name(ty))),
            Kind::Range(_) | Kind::Multirange(_) if !matches!(builtin_name(ty), "" | "record") && !builtin_name(ty).contains('.') => Written(own_text(dialect, builtin_name(ty))),
            Kind::Uuid(_) => Written(json!({"type": "string", "format": "uuid", "pattern": "^[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$"})),
            _ => Parts,
        },
        Dialect::Mysql => match &ty.kind {
            // Text in a character set of two bytes or more a character (`ucs2`, `utf16`,
            // `utf16le`, `utf32`) MySQL writes as its bytes, unconverted, which a client reads as
            // UTF-8: an `ENUM`'s or a `SET`'s too.
            _ if mysql_unconverted(ty) => Refused("MySQL writes text in a UTF-16 or UTF-32 character set into a JSON document as its bytes, which loses every character past ASCII: convert it first, as in CONVERT(name USING utf8mb4)".into()),
            // An integer the server may answer as an INT or as a BIGINT is one number there, and any INT is a
            // BIGINT too.
            Kind::Union(u) if ty.label.is_none() && mysql_narrower(u).next().is_some() => {
                let narrower: Vec<&Type> = mysql_narrower(u).collect();
                let kept = u.members.iter().filter(|m| !narrower.contains(m)).cloned().collect();
                Written(Type::union(kept).json_schema(SchemaOptions::in_json(dialect)))
            }
            // A SET is its members joined by commas.
            Kind::Array(a) if a.distinct && ty.label.as_deref() == Some("set") => Written(json!({"type": "string"})),
            // Binary data, a BIT among it, is its protocol type and its base64, `base64:type15:AQI=`.
            // An argument of another type that `coalesce` picks beside binary ones is written as its
            // own type is, so no pattern holds of what a binary expression writes.
            Kind::Bytes(_) => Written(own_text(dialect, if ty.label.is_some() { bare_name(ty) } else { "blob" })),
            // A BIT(1) is a truth value to a client, as a column of one is, so its format says so.
            Kind::Array(a) if builtin_name(ty) == "bit" => Written(own_form(dialect, if a.size.as_ref().is_some_and(|s| s.exact == Some(1)) { "bit(1)" } else { "bit" }, MYSQL_BINARY)),
            // A DATETIME or a TIMESTAMP with a space and its fraction, which RFC 3339's `date-time`
            // refuses. A TIMESTAMP is in the session's zone, which its text leaves out.
            Kind::DateTime(_) => Written(own_form(dialect, "datetime", MYSQL_DATETIME)),
            Kind::Instant(_) => Written(own_form(dialect, "timestamp", MYSQL_DATETIME)),
            // A TIME, which runs past a day, with its fraction.
            Kind::Time(_) | Kind::Duration(_) => Written(own_form(dialect, "time", "^-?[0-9]{2,}:[0-9]{2}:[0-9]{2}(\\.[0-9]+)?$")),
            // A DATE as its text, a zero date among them, which is no RFC 3339 date.
            Kind::Date(_) => Written(own_form(dialect, "date", "^[0-9]{4}-[0-9]{2}-[0-9]{2}$")),
            Kind::Geometry(_) => Written(geojson()),
            Kind::Float(f) => Written(json!({"type": "number", "format": if f.exponent_bits <= 8 { "float" } else { "double" }})),
            Kind::Decimal(_) => Written(json!({"type": "number", "format": "decimal"})),
            // A type of no form the engine knows: any JSON value.
            Kind::Opaque | Kind::TaggedUnion(_) => Written(json!({})),
            _ => Parts,
        },
        // SQLite writes a value as its storage class: a number or text. A REAL is a number of 15
        // significant digits before SQLite 3.53, which then rounds it, so no float's width is
        // claimed. A blob it reads as JSONB, whose header it checks only in part: as `true` for
        // `x'01'`, and as text that isn't JSON for many others.
        Dialect::Sqlite => match &ty.kind {
            Kind::Float(_) | Kind::Decimal(_) => Written(json!({"type": "number"})),
            // A 64-bit column's value, which SQLite holds to no integer: a REAL it could not store as
            // one stays a number. A client reads it as the 64-bit integer its type names.
            Kind::Union(_) if sqlite_int8_declared(builtin_name(ty)) => Written(json!({"type": "number", "format": "int64"})),
            // Any other integer is SQLite's own INTEGER, of up to 64 bits as well, and no client's
            // 64-bit integer by its type's name.
            Kind::Integer(_) if !sqlite_int8_declared(builtin_name(ty)) => Written(json!({"type": "integer", "format": "sqlite-integer"})),
            // A truth value it computes is 1 or 0.
            Kind::Boolean(_) => Written(json!({"type": "integer", "format": "sqlite-integer"})),
            Kind::Bytes(_) => Refused("SQLite reads a blob inside a JSON document as JSONB, which writes another value or text that isn't JSON: write hex(value) for its bytes, or json(value) for a column that holds JSONB".into()),
            Kind::Integer(_) | Kind::String(_) | Kind::Null | Kind::Never | Kind::Unknown => Parts,
            Kind::Enum(_) | Kind::Literal(_) | Kind::Array(_) | Kind::Tuple(_) | Kind::Struct(_) | Kind::Json(_) | Kind::Table(_) | Kind::Union(_) | Kind::Intersection(_) | Kind::TaggedUnion(_) => Parts,
            _ => Written(json!({})),
        },
        Dialect::Sqlserver => match &ty.kind {
            // A uniqueidentifier in upper case.
            Kind::Uuid(_) => Written(json!({"type": "string", "format": "uuid", "pattern": "^[0-9A-F]{8}(-[0-9A-F]{4}){3}-[0-9A-F]{12}$"})),
            // A date and time, and a time, as RFC 3339 writes one without an offset, which the
            // OpenAPI registry names. A DATE and a DATETIMEOFFSET are RFC 3339's own.
            Kind::DateTime(_) => Written(json!({"type": "string", "format": "date-time-local"})),
            Kind::Time(_) => Written(json!({"type": "string", "format": "time-local"})),
            // A float of 16 significant digits, and a real of 8, a digit short of what each needs
            // to be read back as itself: a number, of no float's width.
            Kind::Float(_) => Written(json!({"type": "number", "$comment": "rounded to 16 significant digits, a real to 8"})),
            Kind::Decimal(_) => Written(json!({"type": "number", "format": "decimal"})),
            Kind::Xml(_) => Written(json!({"type": "string"})),
            // A CLR type: SQL Server 2025 refuses one as the statement runs, and 2022 writes an
            // empty XML element in its place.
            Kind::Opaque if matches!(bare_name(ty), "hierarchyid" | "geometry" | "geography") => Refused(format!(
                "SQL Server writes no JSON for a {} inside json_object() or json_array(): SQL Server 2025 refuses it as the statement runs, and 2022 writes an empty XML string. Write its text instead, as in {}",
                bare_name(ty),
                if bare_name(ty) == "hierarchyid" { "path.ToString()" } else { "shape.STAsText()" },
            )),
            Kind::Opaque | Kind::TaggedUnion(_) => Written(json!({})),
            _ => Parts,
        },
        // ClickHouse's JSON writers (`toJSONString`, `formatRow`) follow the session's output
        // settings (`output_format_json_quote_64bit_integers`, `date_time_output_format`, …), which
        // the engine does not set, and it types no document a statement builds: a value of any
        // type but a structure is any JSON there.
        Dialect::Clickhouse => match &ty.kind {
            Kind::Enum(_) | Kind::Literal(_) | Kind::Array(_) | Kind::Tuple(_) | Kind::Struct(_) | Kind::Json(_) | Kind::Table(_) | Kind::Union(_) | Kind::Intersection(_) | Kind::Null | Kind::Never => Parts,
            _ => Written(json!({})),
        },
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

/// Whether MySQL writes a value of `ty` into a JSON document unconverted: text, an `ENUM`'s or a
/// `SET`'s members among it, in a set whose every character takes two bytes or more, which the
/// engine marks by its encoding inside a document's content (its analysis carries no such type).
fn mysql_unconverted(ty: &Type) -> bool {
    match &ty.kind {
        Kind::String(t) => matches!(t.encoding.as_deref(), Some("UTF-16" | "UTF-32")),
        Kind::Enum(e) | Kind::Literal(e) => mysql_unconverted(&e.ty),
        Kind::Array(a) if a.distinct && ty.label.as_deref() == Some("set") => mysql_unconverted(&a.element.ty),
        _ => false,
    }
}

/// Each type `ty` holds a value of inside it, where a writer writes it as its parts ([`Inside::Parts`]).
fn parts(ty: &Type) -> Vec<&Type> {
    match &ty.kind {
        Kind::Enum(e) | Kind::Literal(e) => vec![&e.ty],
        Kind::Array(a) => vec![&a.element.ty],
        Kind::Range(r) | Kind::Multirange(r) => vec![&r.subtype],
        Kind::Tuple(t) => t.elements.iter().chain(&t.optional_elements).chain(t.rest.as_deref()).map(|s| &s.ty).collect(),
        Kind::Struct(s) => s.fields.iter().map(|f| &f.ty).chain(s.patterns.iter().map(|p| &p.ty)).chain(s.extra.as_deref().map(|e| &e.ty)).collect(),
        Kind::Map(m) => vec![&m.key.ty, &m.value.ty],
        Kind::Table(t) => t.columns.iter().map(|c| &c.ty).collect(),
        Kind::Union(u) | Kind::Intersection(u) => u.members.iter().collect(),
        Kind::TaggedUnion(t) => t.alternatives.iter().map(|a| &a.ty).collect(),
        Kind::Json(JsonType { content: Some(content), .. }) => vec![&content.ty],
        _ => Vec::new(),
    }
}

/// Why `dialect` cannot write a value of `ty` inside a JSON document it builds, where it holds one
/// it writes nothing for that a type states ([`Inside::Refused`]); none where it writes them all.
fn refusal(ty: &Type, dialect: Dialect) -> Option<String> {
    match in_document(ty, dialect) {
        Inside::Refused(why) => Some(why),
        Inside::Written(_) => None,
        Inside::Parts => parts(ty).into_iter().find_map(|part| refusal(part, dialect)),
    }
}

/// Why a document a value of `ty` holds, at any depth, cannot be written as `dialect` writes it
/// ([`refusal`]), each domain inside a document read as its base ([`Type::renamed`]); none where
/// every one can.
pub fn refused(ty: &Type, dialect: Dialect, bases: &impl Fn(&str) -> Option<String>) -> Option<String> {
    match &ty.kind {
        Kind::Json(JsonType { content: Some(content), .. }) => refusal(&content.ty.clone().renamed(bases), dialect),
        _ => parts(ty).into_iter().find_map(|part| refused(part, dialect, bases)),
    }
}

/// The date and the time of day of a Postgres date or timestamp's text inside a document.
const PG_DATE: &str = "[0-9]{4,}-[0-9]{2}-[0-9]{2}";
const PG_TIME: &str = "[0-9]{2}:[0-9]{2}:[0-9]{2}(\\.[0-9]+)?";

/// MySQL's text of a DATETIME or a TIMESTAMP, and of binary data, inside a document.
const MYSQL_DATETIME: &str = "^[0-9]{4}-[0-9]{2}-[0-9]{2} [0-9]{2}:[0-9]{2}:[0-9]{2}(\\.[0-9]+)?$";
const MYSQL_BINARY: &str = "^base64:type[0-9]+:";

/// Text only `dialect` writes, for a value of its type `name`: the format's name is the two, since
/// one type's name is another text on another database (`date`, `time`, `timestamp`), and neither
/// may be the standard's that the name alone would say.
fn own_text(dialect: Dialect, name: &str) -> Value {
    json!({"type": "string", "format": format!("{}-{name}", dialect.name())})
}

/// The same, of the form `pattern` matches.
fn own_form(dialect: Dialect, name: &str, pattern: &str) -> Value {
    let mut text = own_text(dialect, name);
    text["pattern"] = json!(pattern);
    text
}

/// The pattern of a Postgres date's or a timestamp's text, `infinity` or `-infinity` where it may be.
fn or_infinity(form: &str, infinity: bool) -> String {
    if infinity { format!("^({form}|-?infinity)$") } else { format!("^{form}$") }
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

/// A GeoJSON geometry, as PostGIS and MySQL write a spatial value inside a document.
fn geojson() -> Value {
    json!({
        "type": "object",
        "properties": {"type": {"type": "string"}, "coordinates": {}, "geometries": {}, "bbox": {}, "crs": {}},
        "required": ["type"],
        "additionalProperties": false,
        "$comment": "a GeoJSON geometry"
    })
}

/// A number's schema, and beside it the text a non-finite value is written as.
fn beside_text(number: Value, text: Vec<&'static str>) -> Value {
    if text.is_empty() { number } else { json!({"anyOf": [number, {"enum": text}]}) }
}

/// An integer's least and greatest value, to 64 bits.
fn integer_bounds(i: &IntegerType) -> Option<(i128, i128)> {
    match (i.bits?, i.unsigned) {
        (bits @ 1..=64, true) => Some((0, i128::from(u64::MAX >> (64 - bits)))),
        (bits @ 1..=64, false) => Some((i128::from(i64::MIN >> (64 - bits)), i128::from(i64::MAX >> (64 - bits)))),
        _ => None,
    }
}

/// The OpenAPI format registry's name for an integer's width, `int8` to `uint64`.
pub const WIDTH_FORMATS: [&str; 8] = ["int8", "uint8", "int16", "uint16", "int32", "uint32", "int64", "uint64"];
fn width_format(i: &IntegerType) -> Option<&'static str> {
    let at = match i.bits? {
        8 => 0,
        16 => 2,
        32 => 4,
        64 => 6,
        _ => return None,
    };
    Some(WIDTH_FORMATS[at + usize::from(i.unsigned)])
}

/// A JSON Schema in one short line, as [`Type::short`] writes a type: an object's keys
/// (`{ id: int64, name?: string }`, and `*: T` for its others), an array's items (`string[]`,
/// `[int32, string]`), a union (`number | 'NaN'`), a value that may be null with `?`, an integer by
/// its width's format (`int64`, `uint8`), else by its bounds where they are a width's and else by
/// them, a format of a database's own by itself (`postgres-timestamptz`), any other or a pattern in
/// parentheses, and any JSON as `any`.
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

/// Whether a format is a database's own ([`own_text`]).
fn is_own(format: &str) -> bool {
    [Dialect::Postgres, Dialect::Mysql, Dialect::Sqlite].iter().any(|d| format.strip_prefix(d.name()).is_some_and(|name| name.starts_with('-')))
}

/// One of a schema's JSON types in short ([`short`]).
fn kind_short(kind: &str, m: &Map<String, Value>) -> String {
    let format = m.get("format").and_then(Value::as_str);
    match kind {
        "string" | "integer" if format.is_some_and(is_own) => format.unwrap_or_default().into(),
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

impl Type {
    /// The JSON Schema of a value of this type, standing where `opts` says.
    pub fn json_schema(&self, opts: SchemaOptions) -> Value {
        match opts.in_json.map(|dialect| in_document(self, dialect)) {
            Some(Inside::Written(form)) => return form,
            // No analysis carries a document that holds such a value ([`refused`]).
            Some(Inside::Refused(_)) => return nothing(),
            Some(Inside::Parts) | None => {}
        }
        match &self.kind {
            Kind::Boolean(_) => json!({"type": "boolean"}),
            // An enum's or a literal's values as its base writes them, over its base's schema where
            // that is one kind: a boolean or a number as itself, over the number's where its text for
            // NaN stands beside it, and any other as its text.
            Kind::Enum(e) | Kind::Literal(e) => {
                let mut base = e.ty.json_schema(opts);
                let kind = |s: &Value| s.get("type").and_then(Value::as_str).map(str::to_owned);
                let number = |s: &Value| matches!(kind(s).as_deref(), Some("integer" | "number"));
                let read = |v: &str| serde_json::from_str::<serde_json::Number>(v).ok().map(Value::Number);
                if let Some(at) = base.get("anyOf").and_then(Value::as_array).and_then(|members| members.iter().position(number)) {
                    if e.texts().all(|v| read(v).is_some()) {
                        base = base["anyOf"][at].take();
                    }
                }
                let truth = matches!(e.ty.kind, Kind::Boolean(_));
                let as_json = |v: &str| match kind(&base).as_deref() {
                    Some("boolean") => Value::Bool(v == "true"),
                    Some("integer") if truth => json!(i32::from(v == "true")),
                    Some("integer" | "number") => read(v).unwrap_or_else(|| v.into()),
                    _ => v.into(),
                };
                let values: Vec<Value> = e.texts().map(as_json).collect();
                match &mut base {
                    Value::Object(map) if !map.contains_key("anyOf") => {
                        map.insert("enum".into(), Value::Array(values));
                        base
                    }
                    _ => json!({"enum": values}),
                }
            }
            // An oid is not one of the numbers JSON has a number for: Postgres writes its text.
            Kind::Integer(_) if bare_name(self) == "oid" => text_of(self),
            // Inside a document, a number: its width as the OpenAPI format registry names it, and
            // its bounds, which a validator asserts where it asserts no format, but a bound past
            // 2^53 where the format says it, which a JavaScript reader writes back as no integer.
            Kind::Integer(i) if opts.in_json.is_some() => {
                let mut schema = json!({"type": "integer"});
                let width = width_format(i);
                if let Some(width) = width {
                    schema["format"] = json!(width);
                }
                if let Some((min, max)) = integer_bounds(i) {
                    let exact = |n: i128| width.is_none() || n.unsigned_abs() <= (1 << 53) - 1;
                    for (key, bound) in [("minimum", min), ("maximum", max)] {
                        if exact(bound) {
                            schema[key] = json!(bound);
                        }
                    }
                } else if i.unsigned {
                    schema["minimum"] = json!(0);
                }
                schema
            }
            // A wide integer is its digits where the caller decodes it, unless `int8_as_number`.
            Kind::Integer(i) => {
                let format = integer_format(i);
                let digits = format != Some("int32") && !opts.int8_as_number;
                let mut schema = json!({"type": if digits { "string" } else { "integer" }});
                if let Some(format) = format {
                    schema["format"] = json!(format);
                }
                schema
            }
            Kind::Float(f) => json!({"type": "number", "format": if f.exponent_bits <= 8 { "float" } else { "double" }}),
            Kind::Decimal(_) if opts.in_json.is_some() => json!({"type": "number", "format": "decimal"}),
            Kind::Decimal(_) => json!({"type": "string", "format": "decimal"}),
            Kind::String(t) => match &t.pattern {
                Some(pattern) => json!({"type": "string", "pattern": pattern}),
                None => json!({"type": "string"}),
            },
            Kind::Uuid(UuidType { versions: None }) => json!({"type": "string", "format": "uuid"}),
            // RFC 9562's text form, its version digit one of its versions and its variant fixed.
            Kind::Uuid(UuidType { versions: Some(versions) }) => {
                let digits: String = versions.iter().map(|v| format!("{v:x}")).collect();
                let digit = if digits.len() == 1 { digits } else { format!("[{digits}]") };
                json!({"type": "string", "format": "uuid", "pattern": format!("^[0-9a-fA-F]{{8}}-[0-9a-fA-F]{{4}}-{digit}[0-9a-fA-F]{{3}}-[89abAB][0-9a-fA-F]{{3}}-[0-9a-fA-F]{{12}}$")})
            }
            // JSON Schema's `date-time` and `time` are RFC 3339's, which need a UTC offset: a value
            // that keeps one takes the format, and a wall-clock value, which is no instant, does not.
            // A time that reaches 24:00:00, as Postgres's do, is past RFC 3339's too.
            Kind::Instant(i) => beside_format("date-time", i.infinity),
            Kind::ZonedDateTime(z) if z.offset_only => beside_format("date-time", z.infinity),
            Kind::ZonedDateTime(_) => json!({"type": "string", "$comment": "a date and time with its time zone, a region or an offset"}),
            Kind::DateTime(_) => json!({"type": "string", "$comment": "a date and time without a time zone, as the database wrote it (2026-10-20T10:00:00.123456)"}),
            Kind::Date(d) => beside_format("date", d.infinity),
            Kind::Time(t) if t.offset && t.bounds.max.as_deref() != Some("24:00:00") => json!({"type": "string", "format": "time"}),
            Kind::Time(t) if t.offset => text_of(self),
            Kind::Time(_) => json!({"type": "string", "$comment": "a time of day without a time zone (10:00:00.5)"}),
            Kind::Bytes(_) if matches!(bare_name(self), "macaddr" | "macaddr8") => text_of(self),
            // `format: byte` is the table's word; `contentEncoding` is the JSON Schema 2020-12
            // spelling of the same base64, kept beside it for validators.
            Kind::Bytes(_) => json!({"type": "string", "format": "byte", "contentEncoding": "base64"}),
            // A bit string and pgvector's vectors are their text to a client.
            Kind::Array(_) if matches!(builtin_name(self), "bit" | "varbit") || matches!(bare_name(self), "vector" | "halfvec" | "sparsevec") => text_of(self),
            Kind::Array(a) => {
                let items = a.element.ty.json_schema(opts);
                // A parameter's elements are strict; a result's may be NULL unless the statement
                // shows they are not.
                let nulls = a.element.nullable && !opts.input;
                json!({"type": "array", "items": if nulls { nullable(items) } else { items }})
            }
            // A row's fields stand where the row does. A field that may be null is spelled as an
            // `anyOf` with null in a record with a name (a composite, an anonymous `record`), and is
            // widened as `nullable` widens any value in one without (an object a statement built).
            Kind::Struct(r) => {
                let mut schema = object(&r.fields, opts.input, |f| {
                    let schema = f.ty.json_schema(opts);
                    match (f.nullable, self.label.is_some()) {
                        (false, _) => schema,
                        (true, true) => json!({"anyOf": [schema, {"type": "null"}]}),
                        (true, false) => nullable(schema),
                    }
                });
                // A pattern field's keys, as JSON Schema's `patternProperties` matches them; a key
                // two fields of one pattern cover holds a value both allow.
                let mut patterns: Map<String, Value> = Map::new();
                for p in &r.patterns {
                    let (key, slot) = (p.pattern.clone(), slot_schema(&Slot::new(p.ty.clone(), p.nullable), opts));
                    let both = match patterns.remove(&key) {
                        Some(before) => json!({"allOf": [before, slot]}),
                        None => slot,
                    };
                    patterns.insert(key, both);
                }
                if !patterns.is_empty() {
                    schema["patternProperties"] = Value::Object(patterns);
                }
                schema["additionalProperties"] = r.extra.as_ref().map_or(Value::Bool(false), |extra| slot_schema(extra, opts));
                schema
            }
            // A table nested in a value as an array of objects, a row each.
            Kind::Table(t) => json!({"type": "array", "items": closed(object(&t.columns, opts.input, |c| slot_schema(&c.slot(), opts)))}),
            // The JSON itself, as the engine wrote its schema: what a statement built, as its
            // database wrote it there, or the values a CHECK's JSON Schema admits; else any JSON,
            // null included.
            Kind::Json(JsonType { schema: Some(_), .. }) => self.schema().unwrap_or(Value::Bool(true)),
            // What a statement built, which no analysis has written yet: its keys and items are
            // inside the document.
            Kind::Json(JsonType { content: Some(content), .. }) => {
                let schema = content.ty.json_schema(opts.inside_json());
                if content.nullable { nullable(schema) } else { schema }
            }
            Kind::Json(_) | Kind::Unknown => json!({}),
            // A named type is its descriptor's, which a type's schema cannot reach: it claims nothing.
            Kind::Ref(_) => json!({}),
            Kind::Null => json!({"type": "null"}),
            Kind::Never => nothing(),
            Kind::Map(_) if bare_name(self) == "hstore" => text_of(self),
            // A map as its entries, each a key and its value, in order.
            Kind::Map(m) => {
                let entry = json!({"type": "object", "properties": {"key": slot_schema(&m.key, opts), "value": slot_schema(&m.value, opts)}, "required": ["key", "value"], "additionalProperties": false});
                json!({"type": "array", "items": entry})
            }
            // A tuple as a list of its values, each of its own type: its elements, then its
            // optional ones, then any number of its rest.
            Kind::Tuple(t) => {
                let items: Vec<Value> = t.elements.iter().chain(&t.optional_elements).map(|e| slot_schema(e, opts)).collect();
                let rest = t.rest.as_ref().map_or(Value::Bool(false), |r| slot_schema(r, opts));
                // JSON Schema 2020-12 refuses an empty `prefixItems`, so a tuple of none is `items` alone.
                let mut schema = json!({"type": "array", "items": rest, "minItems": t.elements.len()});
                if !items.is_empty() {
                    schema["prefixItems"] = Value::Array(items);
                }
                if t.rest.is_none() {
                    schema["maxItems"] = json!(t.elements.len() + t.optional_elements.len());
                }
                schema
            }
            // A tagged union as a client returns one: its tag and its value, `{ tag, value }`.
            Kind::TaggedUnion(t) if t.alternatives.is_empty() => nothing(),
            Kind::TaggedUnion(t) => json!({"anyOf": t.alternatives.iter().map(|a| {
                let value = a.ty.json_schema(opts);
                json!({"type": "object", "properties": {"tag": {"const": a.tag}, "value": if a.nullable { nullable(value) } else { value }}, "required": ["tag", "value"], "additionalProperties": false})
            }).collect::<Vec<_>>()}),
            Kind::Union(_) if matches!(builtin_name(self), "inet" | "cidr") => text_of(self),
            // One of several types, the execution's or each value's; of none, no value, and every
            // value of an intersection of none.
            // Of its members, those a value may be.
            Kind::Union(u) => match u.members.iter().map(|m| m.json_schema(opts)).filter(|s| *s != Value::Bool(false) && *s != nothing()).collect::<Vec<_>>() {
                members if members.is_empty() => nothing(),
                members => json!({"anyOf": members}),
            },
            Kind::Intersection(u) if u.members.is_empty() => json!({}),
            Kind::Intersection(u) => json!({"allOf": u.members.iter().map(|m| m.json_schema(opts)).collect::<Vec<_>>()}),
            // Every other type is a plain string, which is how Postgres prints it, named in the
            // description.
            _ => text_of(self),
        }
    }

    /// The JSON Schema of what the caller passes for a structured parameter of this type (a
    /// record, or an array of them): each key's value as it passes a parameter of that type.
    pub fn rows_schema(&self, opts: SchemaOptions) -> Value {
        let row = |r: &StructType| {
            let mut properties = Map::new();
            let mut required = Vec::new();
            for f in &r.fields {
                let schema = member_schema(&f.ty, opts);
                properties.insert(f.name.clone(), if f.nullable { nullable(schema) } else { schema });
                // What the caller passes is written, so a read-only key may be left out.
                if !f.optional && !f.read_only {
                    required.push(json!(f.name));
                }
            }
            json!({"type": "object", "properties": properties, "required": required, "additionalProperties": false})
        };
        match &self.kind {
            Kind::Struct(r) => row(r),
            Kind::Array(a) => match &a.element.ty.kind {
                Kind::Struct(r) => json!({"type": "array", "items": row(r)}),
                _ => self.json_schema(opts),
            },
            _ => self.json_schema(opts),
        }
    }
}

/// An object of `fields`, each spelled by `field` with its title and its comment, every key required
/// but one the object may leave out; of a name given twice, the last, as JSON reads such an object.
fn object(fields: &[Field], input: bool, field: impl Fn(&Field) -> Value) -> Value {
    let mut properties = Map::new();
    let mut required = Vec::with_capacity(fields.len());
    for f in fields {
        let mut schema = field(f);
        if let Value::Object(keywords) = &mut schema {
            if let Some(title) = &f.title {
                keywords.insert("title".into(), json!(title));
            }
            if let Some(comment) = &f.comment {
                keywords.insert("description".into(), json!(comment));
            }
            if f.read_only {
                keywords.insert("readOnly".into(), Value::Bool(true));
            }
            if f.write_only {
                keywords.insert("writeOnly".into(), Value::Bool(true));
            }
        }
        properties.insert(f.name.clone(), schema);
        required.retain(|name| name != &json!(f.name));
        // A key one direction leaves out is required only in the other: a read-only key in what
        // is read, a write-only one in what is written.
        let left_out = if input { f.read_only } else { f.write_only };
        if !f.optional && !left_out {
            required.push(json!(f.name));
        }
    }
    json!({"type": "object", "properties": properties, "required": required})
}

/// An object schema that holds no key it does not name.
fn closed(mut schema: Value) -> Value {
    schema["additionalProperties"] = Value::Bool(false);
    schema
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{DecimalType, FloatType, Slot};

    const WIRE: SchemaOptions = SchemaOptions { int8_as_number: false, in_json: None, input: false };
    const INT8N: SchemaOptions = SchemaOptions { int8_as_number: true, in_json: None, input: false };
    const IN_JSON: SchemaOptions = SchemaOptions::in_json(Dialect::Postgres);

    /// A 64-bit integer inside a document: a JSON number of its width.
    fn int64() -> Value {
        json!({"type": "integer", "format": "int64"})
    }

    fn numeric() -> Type {
        Type::decimal(DecimalType { infinity: true, nan: true, ..DecimalType::default() }).named("numeric")
    }

    fn float8() -> Type {
        Type::new(Kind::Float(FloatType { exponent_bits: 11, mantissa_bits: 52, infinity: true, nan: true, ..FloatType::default() })).named("float8")
    }

    fn field(name: &str, ty: Type, nullable: bool) -> Field {
        Field::new(name, ty, nullable)
    }

    #[test]
    fn each_kind_follows_the_encoding_table() {
        for (ty, wire) in [
            (Type::boolean(), json!({"type": "boolean"})),
            (Type::integer(16), json!({"type": "integer", "format": "int32"})),
            (Type::integer(32), json!({"type": "integer", "format": "int32"})),
            (Type::integer(64), json!({"type": "string", "format": "int64"})),
            (Type::single(), json!({"type": "number", "format": "float"})),
            (float8(), json!({"type": "number", "format": "double"})),
            (numeric(), json!({"type": "string", "format": "decimal"})),
            (Type::string().named("varchar"), json!({"type": "string"})),
            (Type::uuid(), json!({"type": "string", "format": "uuid"})),
            (Kind::Uuid(UuidType { versions: Some(vec![7]) }).into(), json!({"type": "string", "format": "uuid", "pattern": "^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-7[0-9a-fA-F]{3}-[89abAB][0-9a-fA-F]{3}-[0-9a-fA-F]{12}$"})),
            (Kind::Uuid(UuidType { versions: Some(vec![4, 7]) }).into(), json!({"type": "string", "format": "uuid", "pattern": "^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[47][0-9a-fA-F]{3}-[89abAB][0-9a-fA-F]{3}-[0-9a-fA-F]{12}$"})),
            (Type::null(), json!({"type": "null"})),
            (Type::never(), json!({"not": {}})),
            (Type::bytes().named("bytea"), json!({"type": "string", "format": "byte", "contentEncoding": "base64"})),
            (Type::unknown(), json!({})),
            (Type::opaque("ltree"), json!({"type": "string", "$comment": "pg type ltree"})),
        ] {
            assert_eq!(ty.json_schema(WIRE), wire, "{ty:?}");
        }
        let either = Type::union(vec![Type::integer(32), Type::double()]);
        assert_eq!(either.json_schema(WIRE), json!({"anyOf": [{"type": "integer", "format": "int32"}, {"type": "number", "format": "double"}]}));
    }

    /// RFC 3339's `date-time` and `time`, which JSON Schema's formats name, need an offset, so
    /// only a value that keeps one takes them.
    #[test]
    fn only_a_time_with_an_offset_takes_rfc_3339s_formats() {
        use crate::types::{Bounds, DateTimeType, DateType, InstantType, TimeType, ZonedDateTimeType, MICROSECOND};
        let tick = || MICROSECOND.to_string();
        // Postgres writes an infinite date or timestamp as the text `infinity`, which no date format admits.
        let infinite = |schema: Value| json!({"anyOf": [schema, {"enum": ["infinity", "-infinity"]}]});
        let time = |offset: bool, max: Option<&str>| Type::new(Kind::Time(TimeType { tick: Some(tick()), offset, bounds: Bounds { max: max.map(Into::into), ..Bounds::default() } }));
        let wall = json!({"type": "string", "$comment": "a date and time without a time zone, as the database wrote it (2026-10-20T10:00:00.123456)"});
        for opts in [WIRE, WIRE.as_input()] {
            assert_eq!(Type::new(Kind::DateTime(DateTimeType { tick: Some(tick()), ..DateTimeType::default() })).named("timestamp").json_schema(opts), wall);
            assert_eq!(Type::new(Kind::Instant(InstantType { tick: Some(tick()), ..InstantType::default() })).named("timestamptz").json_schema(opts), json!({"type": "string", "format": "date-time"}));
            assert_eq!(Type::new(Kind::ZonedDateTime(ZonedDateTimeType { tick: Some(tick()), offset_only: true, ..ZonedDateTimeType::default() })).json_schema(opts), json!({"type": "string", "format": "date-time"}));
            assert_eq!(Type::new(Kind::Instant(InstantType { tick: Some(tick()), infinity: true, ..InstantType::default() })).named("timestamptz").json_schema(opts), infinite(json!({"type": "string", "format": "date-time"})));
            assert_eq!(Type::new(Kind::Date(DateType { infinity: true, ..DateType::default() })).named("date").json_schema(opts), infinite(json!({"type": "string", "format": "date"})));
            assert_eq!(Type::new(Kind::Date(DateType::default())).named("date").json_schema(opts), json!({"type": "string", "format": "date"}));
            assert_eq!(Type::new(Kind::ZonedDateTime(ZonedDateTimeType { tick: Some(tick()), ..ZonedDateTimeType::default() })).json_schema(opts), json!({"type": "string", "$comment": "a date and time with its time zone, a region or an offset"}));
            assert_eq!(time(false, Some("24:00:00")).named("time").json_schema(opts), json!({"type": "string", "$comment": "a time of day without a time zone (10:00:00.5)"}));
            assert_eq!(time(false, None).json_schema(opts), json!({"type": "string", "$comment": "a time of day without a time zone (10:00:00.5)"}));
            // Postgres's timetz reaches 24:00:00.
            assert_eq!(time(true, Some("24:00:00")).named("timetz").json_schema(opts), json!({"type": "string", "$comment": "pg type timetz"}));
            assert_eq!(time(true, None).json_schema(opts), json!({"type": "string", "format": "time"}));
        }
    }

    #[test]
    fn int8_as_number_changes_only_int8_where_the_caller_decodes() {
        assert_eq!(Type::integer(64).json_schema(INT8N), json!({"type": "integer", "format": "int64"}));
        assert_eq!(numeric().json_schema(INT8N), json!({"type": "string", "format": "decimal"}));
    }

    #[test]
    fn inside_json_the_database_spells_int8_numeric_and_bytea() {
        assert_eq!(Type::integer(64).json_schema(IN_JSON), int64());
        // A non-finite float or decimal is text inside a document: `{"f": "Infinity"}`.
        assert_eq!(numeric().json_schema(IN_JSON), json!({"anyOf": [{"type": "number", "format": "decimal"}, {"enum": ["NaN", "Infinity", "-Infinity"]}]}));
        assert_eq!(float8().json_schema(IN_JSON), json!({"anyOf": [{"type": "number", "format": "double"}, {"enum": ["NaN", "Infinity", "-Infinity"]}]}));
        // A decimal that holds no infinity, `numeric(10,2)`, writes only NaN as text.
        let sized = Type::decimal(DecimalType { precision: Some(10), min_scale: Some(2), max_scale: Some(2), nan: true, ..DecimalType::default() });
        assert_eq!(sized.json_schema(IN_JSON), json!({"anyOf": [{"type": "number", "format": "decimal"}, {"enum": ["NaN"]}]}));
        assert_eq!(Type::bytes().json_schema(IN_JSON), json!({"type": "string", "format": "bytea"}));
        assert_eq!(Type::opaque("oid").json_schema(IN_JSON)["type"], json!("string"));
        assert_eq!(Type::unsigned(32).named("oid").json_schema(IN_JSON)["type"], json!("string"));
    }

    #[test]
    fn inside_json_an_hstore_is_an_object_of_nullable_text() {
        let hstore = Type::new(Kind::Map(crate::types::MapType { key: Box::new(Slot::non_null(Type::string())), value: Box::new(Slot::nullable(Type::string())), size: None })).named("public.hstore");
        assert_eq!(hstore.json_schema(IN_JSON), json!({"type": "object", "additionalProperties": {"type": ["string", "null"]}}));
        assert_eq!(hstore.json_schema(WIRE), json!({"type": "string", "$comment": "pg type public.hstore"}));
    }

    #[test]
    fn arrays_json_and_unknown() {
        let mood = Type::string_of(vec!["ok".into(), "sad".into()]).named("public.mood");
        assert_eq!(mood.json_schema(WIRE), json!({"type": "string", "enum": ["ok", "sad"]}));
        // A literal of a number or a truth value as JSON writes it, an int8's as its text where the caller decodes it.
        assert_eq!(Type::one_of(Type::integer(32), vec!["1".into()]).json_schema(WIRE), json!({"type": "integer", "format": "int32", "enum": [1]}));
        assert_eq!(Type::one_of(Type::integer(64), vec!["1".into()]).json_schema(WIRE), json!({"type": "string", "format": "int64", "enum": ["1"]}));
        assert_eq!(Type::one_of(Type::boolean(), vec!["true".into()]).json_schema(WIRE), json!({"type": "boolean", "enum": [true]}));
        // Inside a document, of a number written beside the text of its NaN: each value one of the number's.
        assert_eq!(Type::one_of(float8(), vec!["1.5".into(), "2".into()]).json_schema(IN_JSON), json!({"type": "number", "format": "double", "enum": [1.5, 2]}));
        // A result's elements may be NULL, as any Postgres array's may, unless the statement shows
        // they are not; a parameter's are strict.
        let ints = Type::array(Slot::nullable(Type::integer(32)));
        assert_eq!(ints.json_schema(WIRE), json!({"type": "array", "items": {"anyOf": [{"type": "integer", "format": "int32"}, {"type": "null"}]}}));
        assert_eq!(ints.json_schema(WIRE.as_input()), json!({"type": "array", "items": {"type": "integer", "format": "int32"}}));
        let strict = Type::array(Slot::non_null(Type::integer(64)));
        assert_eq!(strict.json_schema(IN_JSON)["items"], int64());
        assert_eq!(strict.json_schema(WIRE)["items"], json!({"type": "string", "format": "int64"}));
        // A structured parameter's member keeps its array's NULL elements, which the run time binds.
        let texts = Type::array(Slot::nullable(Type::string()));
        let member = Type::structure(vec![field("tags", texts, false)]);
        assert_eq!(member.rows_schema(WIRE.as_input())["properties"]["tags"], json!({"type": "array", "items": {"type": ["string", "null"]}}));
        assert_eq!(Type::json().json_schema(WIRE), json!({}));
        let checked = json!({"type": "object", "properties": {"a": {"type": "string"}}, "additionalProperties": true});
        assert_eq!(Type::json_schema_of(checked.clone()).json_schema(WIRE), checked);
        assert_eq!(Type::unknown().json_schema(IN_JSON), json!({}));
    }

    #[test]
    fn a_rows_fields_stand_where_the_row_does() {
        let users = Type::structure(vec![field("id", Type::integer(64), false), field("name", Type::string(), true), field("meta", Type::json(), true)]).named("public.users");
        assert_eq!(
            users.json_schema(WIRE),
            json!({
                "type": "object",
                "properties": {
                    "id": {"type": "string", "format": "int64"},
                    "name": {"anyOf": [{"type": "string"}, {"type": "null"}]},
                    "meta": {"anyOf": [{}, {"type": "null"}]},
                },
                "required": ["id", "name", "meta"],
                "additionalProperties": false,
            })
        );
        assert_eq!(users.json_schema(IN_JSON)["properties"]["id"], int64());
        assert_eq!(users.json_schema(INT8N)["properties"]["id"], json!({"type": "integer", "format": "int64"}));
        let many = Type::array(Slot::nullable(users.clone()));
        assert_eq!(many.json_schema(WIRE), json!({"type": "array", "items": nullable(users.json_schema(WIRE))}));
        assert_eq!(many.json_schema(WIRE.as_input()), json!({"type": "array", "items": users.json_schema(WIRE)}));
    }

    #[test]
    fn a_constructors_keys_and_items_are_inside_the_document() {
        let post = Type::structure(vec![field("id", Type::integer(64), false), field("title", Type::string(), true), field("body", Type::unknown(), true), field("blob", Type::bytes(), false)]);
        let expected = json!({
            "type": "object",
            "properties": {
                "id": int64(),
                "title": {"type": ["string", "null"]},
                "body": {},
                "blob": {"type": "string", "format": "bytea"},
            },
            "required": ["id", "title", "body", "blob"],
            "additionalProperties": false,
        });
        // The same whatever `int8_as_number` says.
        let built = Type::json_of(Slot::non_null(post.clone()));
        assert_eq!(built.json_schema(WIRE), expected);
        assert_eq!(built.json_schema(INT8N), expected);
        let list = Type::json_of(Slot::non_null(Type::array(Slot::nullable(numeric()))));
        assert_eq!(list.json_schema(WIRE), json!({"type": "array", "items": {"anyOf": [{"anyOf": [{"type": "number", "format": "decimal"}, {"enum": ["NaN", "Infinity", "-Infinity"]}]}, {"type": "null"}]}}));
        let posts = Type::json_of(Slot::non_null(Type::array(Slot::non_null(post))));
        assert_eq!(posts.json_schema(WIRE), json!({"type": "array", "items": expected}));
        // A key that is always null admits null alone, which `type` names once.
        let none = Type::json_of(Slot::non_null(Type::structure(vec![field("a", Type::null(), true)])));
        assert_eq!(none.json_schema(WIRE)["properties"]["a"], json!({"type": "null"}));
    }

    #[test]
    fn a_tuple_struct_extra_and_pattern_read_as_json_schema_writes_them() {
        let tuple = Type::new(Kind::Tuple(crate::types::TupleType { elements: vec![Slot::non_null(Type::string())], optional_elements: vec![Slot::nullable(Type::integer(32))], rest: None }));
        assert_eq!(tuple.json_schema(WIRE), json!({"type": "array", "prefixItems": [{"type": "string"}, {"anyOf": [{"type": "integer", "format": "int32"}, {"type": "null"}]}], "items": false, "minItems": 1, "maxItems": 2}));
        let open = Type::new(Kind::Struct(StructType { fields: vec![field("a", Type::integer(32), false)], patterns: Vec::new(), extra: Some(Box::new(Slot::non_null(Type::string()))) }));
        assert_eq!(open.json_schema(WIRE)["additionalProperties"], json!({"type": "string"}));
        // Patterns are ECMA-262 already and pass through to JSON Schema verbatim.
        let patterned: Type = serde_json::from_value(json!({"kind": "string", "pattern": "^[^@]+@[^@]+$"})).unwrap();
        assert_eq!(patterned.json_schema(WIRE), json!({"type": "string", "pattern": "^[^@]+@[^@]+$"}));
        let prefixed: Type = serde_json::from_value(json!({"kind": "struct", "fields": [{"pattern": "^x-", "type": {"kind": "string"}}]})).unwrap();
        assert_eq!(prefixed.json_schema(WIRE)["patternProperties"], json!({"^x-": {"type": "string"}}));
        // `never` renders as `{"not": {}}` outside and inside JSON documents on every dialect,
        // and an array of `never` in a structured parameter stays non-nullable (`items: {"not": {}}`).
        for dialect in [Dialect::Postgres, Dialect::Mysql, Dialect::Sqlite, Dialect::Sqlserver, Dialect::Clickhouse] {
            assert_eq!(Type::never().json_schema(SchemaOptions::in_json(dialect)), json!({"not": {}}), "{dialect:?}");
        }
        let empty_arr = Type::structure(vec![field("xs", Type::array(Slot::non_null(Type::never())), false)]);
        assert_eq!(empty_arr.rows_schema(WIRE.as_input())["properties"]["xs"], json!({"type": "array", "items": {"not": {}}}));
    }

    /// Outside a document, OpenAPI's `int64` holds a signed 64-bit integer: an unsigned one of 64
    /// bits, which MySQL's BIGINT UNSIGNED and ClickHouse's UInt64 reach, takes no format, nor does
    /// a wider one. Inside one, each width the registry names takes its own, `uint64` among them.
    /// A key one direction leaves out is required only in the other, and says which it is.
    #[test]
    fn a_read_only_or_write_only_field_is_required_in_one_direction() {
        let user: Type = serde_json::from_value(json!({"kind": "struct", "fields": [
            {"name": "id", "type": {"kind": "string"}, "read_only": true},
            {"name": "password", "type": {"kind": "string"}, "write_only": true}
        ]})).unwrap();
        let read = user.json_schema(WIRE);
        assert_eq!((&read["required"], &read["properties"]["id"]["readOnly"]), (&json!(["id"]), &json!(true)));
        let written = user.json_schema(WIRE.as_input());
        assert_eq!((&written["required"], &written["properties"]["password"]["writeOnly"]), (&json!(["password"]), &json!(true)));
        assert_eq!(user.rows_schema(WIRE.as_input())["required"], json!(["password"]));
    }

    #[test]
    fn an_integers_width_is_its_format() {
        let unsigned = |bits: u32| Type::new(Kind::Integer(IntegerType { bits: Some(bits), unsigned: true, ..IntegerType::default() }));
        assert_eq!(unsigned(32).json_schema(IN_JSON), json!({"type": "integer", "format": "uint32", "minimum": 0, "maximum": u32::MAX}));
        // A bound past 2^53 is the format's alone: a JavaScript reader would round it.
        assert_eq!(unsigned(64).json_schema(IN_JSON), json!({"type": "integer", "format": "uint64", "minimum": 0}));
        // A width the registry names no format for keeps its bounds.
        assert_eq!(Type::integer(24).json_schema(IN_JSON), json!({"type": "integer", "minimum": -8388608, "maximum": 8388607}));
        assert_eq!(unsigned(64).json_schema(WIRE), json!({"type": "string"}));
        assert_eq!(unsigned(64).json_schema(INT8N), json!({"type": "integer"}));
        assert_eq!(Type::integer(128).json_schema(IN_JSON), json!({"type": "integer"}));
        assert_eq!(Type::integer(64).json_schema(IN_JSON), int64());
    }

    /// JSON Schema 2020-12 refuses an empty `prefixItems`, `anyOf` and `allOf`.
    #[test]
    fn a_container_of_nothing_is_a_schema_still() {
        use crate::types::{TaggedUnionType, TupleType, UnionType};
        let tuple = Type::new(Kind::Tuple(TupleType { elements: vec![], optional_elements: vec![], rest: None }));
        assert_eq!(tuple.json_schema(IN_JSON), json!({"type": "array", "items": false, "minItems": 0, "maxItems": 0}));
        assert_eq!(Type::new(Kind::Union(UnionType { members: vec![] })).json_schema(WIRE), json!({"not": {}}));
        assert_eq!(Type::new(Kind::Intersection(UnionType { members: vec![] })).json_schema(WIRE), json!({}));
        assert_eq!(Type::new(Kind::TaggedUnion(TaggedUnionType { alternatives: vec![] })).json_schema(WIRE), json!({"not": {}}));
    }

    /// Inside a document Postgres writes a type with no cast to JSON as its text; an extension's
    /// type named nowhere may have a cast, so it is any JSON value there, and its text elsewhere.
    #[test]
    fn inside_json_a_type_of_no_known_form_is_any_json() {
        assert_eq!(Type::opaque("ltree").json_schema(IN_JSON), json!({"type": "string", "format": "postgres-ltree"}));
        assert_eq!(Type::opaque("money").json_schema(IN_JSON), json!({"type": "string", "format": "postgres-money"}));
        assert_eq!(Type::opaque("public.unheard_of").json_schema(IN_JSON), json!({"$comment": "pg type public.unheard_of"}));
        assert_eq!(Type::opaque("public.unheard_of").json_schema(WIRE), json!({"type": "string", "$comment": "pg type public.unheard_of"}));
        // A built-in structure is known by its own label, which a composite of the user's, whose label is qualified, never has.
        let point = |name: &str| Type::structure(vec![field("x", Type::double(), false)]).named(name);
        assert_eq!(point("point").json_schema(IN_JSON), json!({"type": "string", "format": "postgres-point"}));
        assert_eq!(point("public.point").json_schema(IN_JSON)["type"], json!("object"));
    }

    /// Each database's JSON writer writes a value its own way inside a document it builds.
    #[test]
    fn inside_json_each_database_writes_its_own_json() {
        use crate::types::{ArrayType, DateTimeType, InstantType, MICROSECOND};
        let instant = Type::new(Kind::Instant(InstantType { tick: Some(MICROSECOND.into()), ..InstantType::default() })).named("timestamp");
        let wall = Type::new(Kind::DateTime(DateTimeType { tick: Some(MICROSECOND.into()), ..DateTimeType::default() })).named("datetime");
        let mysql = SchemaOptions::in_json(Dialect::Mysql);
        // MySQL writes a DATETIME or a TIMESTAMP with a space, which RFC 3339 refuses.
        for (ty, format) in [(&instant, "mysql-timestamp"), (&wall, "mysql-datetime")] {
            assert_eq!(ty.json_schema(mysql), json!({"type": "string", "format": format, "pattern": "^[0-9]{4}-[0-9]{2}-[0-9]{2} [0-9]{2}:[0-9]{2}:[0-9]{2}(\\.[0-9]+)?$"}));
        }
        // SQL Server writes one as RFC 3339 does without its offset.
        assert_eq!(wall.json_schema(SchemaOptions::in_json(Dialect::Sqlserver)), json!({"type": "string", "format": "date-time-local"}));
        assert_eq!(instant.json_schema(SchemaOptions::in_json(Dialect::Sqlserver)), json!({"type": "string", "format": "date-time"}));
        assert_eq!(Type::bytes().named("varbinary").json_schema(mysql), json!({"type": "string", "format": "mysql-varbinary"}));
        let set = Type::new(Kind::Array(ArrayType { distinct: true, ..ArrayType::of(Slot::non_null(Type::string())) })).named("set");
        assert_eq!(set.json_schema(mysql), json!({"type": "string"}));
        // MySQL has no NaN, and SQLite writes an infinity as the number 9e999.
        assert_eq!(float8().json_schema(mysql), json!({"type": "number", "format": "double"}));
        assert_eq!(float8().json_schema(SchemaOptions::in_json(Dialect::Sqlite)), json!({"type": "number"}));
        // SQL Server writes binary data as base64.
        assert_eq!(Type::bytes().json_schema(SchemaOptions::in_json(Dialect::Sqlserver)), json!({"type": "string", "format": "byte", "contentEncoding": "base64"}));
        // SQL Server rounds a float to 16 significant digits and a real to 8, which no float's width holds.
        assert_eq!(float8().json_schema(SchemaOptions::in_json(Dialect::Sqlserver))["format"], Value::Null);
        // ClickHouse writes by settings the engine does not set: any JSON value.
        assert_eq!(float8().json_schema(SchemaOptions::in_json(Dialect::Clickhouse)), json!({}));
        assert_eq!(Type::bytes().json_schema(SchemaOptions::in_json(Dialect::Clickhouse)), json!({}));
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

    /// What the TypeScript printer once held in a table of its own, now the engine's: each value
    /// as its database's writer writes it inside a document.
    #[test]
    fn inside_json_each_writer_answers_for_its_own_types() {
        use crate::types::{TaggedUnionType, ZonedDateTimeType};
        // Postgres 19's oid8 and regdatabase, a pgvector vector, an isbn and a point are their text.
        for name in ["oid8", "regdatabase", "vector", "halfvec", "sparsevec", "geography", "cube", "seg", "isbn", "semver", "ulid"] {
            assert_eq!(Type::opaque(name).json_schema(IN_JSON)["type"], json!("string"), "{name}");
        }
        // PostGIS writes GeoJSON.
        let geometry = Type::new(Kind::Geometry(crate::types::GeometryType::default())).named("geometry");
        assert_eq!(geometry.json_schema(IN_JSON)["required"], json!(["type"]));
        // On MySQL a truth value may be `true` or 1, and a type of no known form is any JSON value.
        let mysql = SchemaOptions::in_json(Dialect::Mysql);
        assert_eq!(Type::union(vec![Type::boolean(), Type::integer(64)]).json_schema(mysql)["anyOf"][0], json!({"type": "boolean"}));
        assert_eq!(Type::opaque("mystery").json_schema(mysql), json!({}));
        // A tagged union is no form a database writes into a document.
        let choice = Type::new(Kind::TaggedUnion(TaggedUnionType { alternatives: vec![] }));
        for dialect in [Dialect::Postgres, Dialect::Mysql, Dialect::Sqlserver] {
            assert_eq!(choice.json_schema(SchemaOptions::in_json(dialect)), json!({}));
        }
        // SQL Server writes a datetimeoffset as RFC 3339.
        let offset = Type::new(Kind::ZonedDateTime(ZonedDateTimeType { tick: Some("1/10000000".into()), offset_only: true, ..ZonedDateTimeType::default() })).named("datetimeoffset");
        assert_eq!(offset.json_schema(SchemaOptions::in_json(Dialect::Sqlserver)), json!({"type": "string", "format": "date-time"}));
        // SQLite's INTEGER that may hold a REAL is either number, and only a column declared a 64-bit
        // integer is one by its format, whichever it holds.
        let sqlite = SchemaOptions::in_json(Dialect::Sqlite);
        let either = |name: &str| Type::union(vec![Type::integer(64), Type::double()]).named(name).json_schema(sqlite);
        assert_eq!(either("INTEGER"), json!({"anyOf": [{"type": "integer", "format": "sqlite-integer"}, {"type": "number"}]}));
        assert_eq!(either("unsigned  big int(20)"), json!({"type": "number", "format": "int64"}));
        assert_eq!(Type::integer(64).json_schema(sqlite), json!({"type": "integer", "format": "sqlite-integer"}));
        assert_eq!(Type::integer(64).named("BIGINT").json_schema(sqlite), int64());
        // A box and a range are their text.
        let point = Type::structure(vec![field("x", Type::double(), false), field("y", Type::double(), false)]);
        assert_eq!(Type::structure(vec![field("high", point.clone(), false), field("low", point, false)]).named("box").json_schema(IN_JSON)["type"], json!("string"));
        let range = |name: &str| Type::new(Kind::Range(crate::types::RangeType { subtype: Box::new(Type::integer(32)) })).named(name).json_schema(IN_JSON);
        assert_eq!(range("int4range"), json!({"type": "string", "format": "postgres-int4range"}));
        // A range a schema defines is its text too, of a name that says nothing to a reader.
        assert_eq!(range("public.floors"), json!({"type": "string", "$comment": "pg type public.floors"}));
        assert_eq!(Type::bytes().named("macaddr").json_schema(IN_JSON), json!({"type": "string", "format": "postgres-macaddr"}));
        assert_eq!(Type::new(Kind::Duration(crate::types::DurationType { max: None, tick: None, infinity: true })).named("interval").json_schema(IN_JSON), json!({"type": "string", "format": "postgres-interval"}));
        // A row whose columns were not read is an object of them; two keys of one name keep the last.
        assert_eq!(Type::opaque("record").json_schema(IN_JSON), json!({"type": "object"}));
        let twice = Type::structure(vec![field("x", Type::string(), false), field("x", Type::integer(32), true)]);
        assert_eq!(twice.json_schema(IN_JSON)["properties"]["x"]["anyOf"][1], json!({"type": "null"}));
        assert_eq!(twice.json_schema(IN_JSON)["required"], json!(["x"]));
    }

    /// Postgres writes a date, a timestamp and a time inside a document in forms no RFC 3339
    /// format admits all of: a BC year, a five-digit one, an offset with seconds or of more than a day.
    #[test]
    fn inside_json_postgres_writes_its_dates_as_their_text() {
        use crate::types::{DateTimeType, DateType, InstantType, TimeType, MICROSECOND};
        let pattern = |ty: Type| {
            let schema = ty.json_schema(IN_JSON);
            assert!(schema["format"].as_str().unwrap().starts_with("postgres-"), "{schema}");
            let re = regex::Regex::new(schema["pattern"].as_str().unwrap()).unwrap();
            move |text: &str| re.is_match(text)
        };
        let date = pattern(Type::new(Kind::Date(DateType { infinity: true, ..DateType::default() })));
        let timestamp = pattern(Type::new(Kind::DateTime(DateTimeType { tick: Some(MICROSECOND.into()), infinity: true, ..DateTimeType::default() })));
        let instant = pattern(Type::new(Kind::Instant(InstantType { tick: Some(MICROSECOND.into()), infinity: true, ..InstantType::default() })));
        let time = pattern(Type::new(Kind::Time(TimeType { tick: Some(MICROSECOND.into()), ..TimeType::default() })));
        let timetz = pattern(Type::new(Kind::Time(TimeType { tick: Some(MICROSECOND.into()), offset: true, ..TimeType::default() })));
        for (form, good, bad) in [
            (&date, &["2026-01-01", "0044-03-15 BC", "294276-12-31"][..], &["2026-01-01T00:00:00", "26-01-01"][..]),
            (&timestamp, &["2026-01-01T12:00:00", "2026-01-01T12:00:00.5", "4714-11-24T00:00:00 BC"][..], &["2026-01-01 12:00:00", "2026-01-01T12:00:00+00:00"][..]),
            (&instant, &["2025-12-31T22:30:00-08:00", "1799-12-31T19:03:58-04:56:02", "0044-03-15T12:00:00-07:52:58 BC", "2026-07-08T12:59:00+168:59"][..], &["2026-01-01T12:00:00", "2026-01-01T12:00:00Z", "2026-01-01T12:00:00+1000:00"][..]),
            (&time, &["12:00:00", "24:00:00", "12:00:00.25"][..], &["12:00:00+05:30", "12:00"][..]),
            (&timetz, &["12:00:00+00", "12:00:00.25+05:30", "12:00:00-04:56:02"][..], &["12:00:00"][..]),
        ] {
            for text in good {
                assert!(form(text), "{text}");
            }
            for text in bad {
                assert!(!form(text), "{text}");
            }
        }
    }

    /// A document a statement built is described by what its database writes there: a closed
    /// object of its keys, a key it may leave out not required, a key's comment its description.
    #[test]
    fn a_built_document_is_written_as_its_database_writes_it() {
        let mut maybe = field("maybe", Type::string(), false);
        maybe.optional = true;
        let mut noted = field("noted", Type::boolean(), false);
        noted.comment = Some("Set by the importer".into());
        let row = Slot::non_null(Type::structure(vec![field("n", float8(), false), maybe, noted]));
        assert_eq!(
            written(&row, Dialect::Postgres),
            json!({
                "type": "object",
                "properties": {
                    "n": {"anyOf": [{"type": "number", "format": "double"}, {"enum": ["NaN", "Infinity", "-Infinity"]}]},
                    "maybe": {"type": "string"},
                    "noted": {"type": "boolean", "description": "Set by the importer"},
                },
                "required": ["n", "noted"],
                "additionalProperties": false,
            })
        );
        assert_eq!(written(&row, Dialect::Mysql)["properties"]["n"], json!({"type": "number", "format": "double"}));
        // The analysis carries the schema, and the engine keeps its own reading beside it.
        let built = Type::json_of(row.clone()).with_documents_written(Dialect::Postgres, &|_| None);
        assert_eq!(built.schema(), Some(written(&row, Dialect::Postgres)));
        assert!(matches!(&built.kind, Kind::Json(JsonType { content: Some(_), .. })));
        assert_eq!(serde_json::to_value(&built).unwrap()["schema"]["$schema"], json!(crate::types::CANONICAL_SCHEMA));
        assert!(serde_json::to_value(&built).unwrap().get("content").is_none());
        // A document inside an array of them is written too.
        let many = Type::array(Slot::non_null(Type::json_of(row))).with_documents_written(Dialect::Sqlite, &|_| None);
        let Kind::Array(a) = &many.kind else { unreachable!() };
        assert_eq!(a.element.ty.schema().unwrap()["properties"]["n"], json!({"type": "number"}));
    }

    /// A schema in short reads as a type does in short.
    #[test]
    fn a_schema_in_short() {
        let row = Slot::non_null(Type::structure(vec![field("id", Type::integer(64), false), field("n", float8(), true), field("tags", Type::array(Slot::nullable(Type::string())), false)]));
        assert_eq!(short(&written(&row, Dialect::Postgres)), "{ id: int64, n: (number(double) | 'NaN' | 'Infinity' | '-Infinity')?, tags: string?[] }");
        assert_eq!(short(&json!({"type": "object", "properties": {"a": {"type": "string", "format": "uuid"}}, "required": [], "additionalProperties": {"type": "integer"}})), "{ a?: string(uuid), *: integer }");
        assert_eq!(short(&json!({"type": "array", "prefixItems": [{"type": "integer", "minimum": 0, "maximum": 255}, {"type": ["string", "null"]}], "items": false})), "[uint8, string?]");
        assert_eq!(short(&json!({"type": "integer", "minimum": 1, "maximum": 10})), "integer(1..10)");
        assert_eq!(short(&json!({"type": "integer", "format": "uint64", "minimum": 0})), "uint64");
        // A database's own format is a name by itself, whatever pattern stands beside it.
        assert_eq!(short(&json!({"type": "string", "format": "mysql-date", "pattern": "^[0-9-]+$"})), "mysql-date");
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
