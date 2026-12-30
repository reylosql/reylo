//! The vocabulary of nested JSON shapes, which every database's planner speaks: what a JSON
//! constructor builds, and the statements to describe to type its leaves. Each database plans and
//! resolves them over its own tree (`reylo-engine-postgres`'s `jsonshape`, `reylo-engine-mysql`'s
//! `mysql_shape`).

use crate::types::{EnumType, Field, FloatType, IntegerType, Kind, MapType, Slot, StringType, StructType, Type, UnionType};

/// A value the build recovered from a JSON constructor.
#[derive(Debug, Clone, PartialEq)]
pub enum Shape {
    /// `json[b]_build_object(k, v, …)`, with the keys in the order the SQL writes them. The
    /// constructor never returns SQL NULL, so `non_null` is true unless something above it —
    /// a scalar subquery that may match no row — can null the whole value. A NULL value is written
    /// as a JSON `null`, or, where `skips_nulls` (`JSON_OBJECT(… ABSENT ON NULL)`), its key is left
    /// out, as a JSON `null`'s is too where the constructor returns `jsonb`.
    Object { fields: Vec<(String, Shape)>, non_null: bool, skips_nulls: bool },
    /// `json[b]_agg(x)` and its kin. An aggregate over no rows is NULL, so `non_null` needs a row
    /// or a default like `coalesce(…, '[]'::jsonb)`. `distinct` for `json[b]_agg(DISTINCT x)`, which keeps one of
    /// each set of values its argument's equality finds equal, NULL among them. `skips_nulls` for
    /// one that leaves a NULL `x` out (`json[b]_agg_strict(x)`, `JSON_ARRAYAGG`'s default `ABSENT
    /// ON NULL`), so that no item is SQL's NULL, though one may still be JSON's `null`.
    Array { items: Box<Shape>, non_null: bool, distinct: bool, skips_nulls: bool },
    /// `json[b]_object_agg(k, v)` and `JSON_OBJECTAGG(k, v)`: an object of any keys, each holding
    /// a value of the shape `values`. An aggregate over no rows is NULL, so `non_null` is true only
    /// where it always has a row (a group of a plain GROUP BY, a window frame that holds the current
    /// row) or under a guard of an empty object (`coalesce(…, '{}')`). A strict aggregate or
    /// `ABSENT ON NULL` excludes SQL NULL from the inferred value type.
    Record { values: Box<Shape>, non_null: bool, skips_nulls: bool },
    /// `json[b]_build_array(a, b, …)` and `JSON_ARRAY(a, b, …)`: an array of exactly these values
    /// in order, a NULL one written as a JSON `null`, or, where `skips_nulls` (`ABSENT ON NULL`,
    /// `JSON_ARRAY`'s default), of the ones that are not NULL. The constructor never returns SQL
    /// NULL, so `non_null` is true unless something above it can null the whole value.
    Tuple { items: Vec<Shape>, non_null: bool, skips_nulls: bool },
    /// One value expression: column `index` of probe `probe`.
    Column { probe: usize, index: usize },
    /// A whole row: every column of probe `probe`, which selects `alias.*`.
    Row { probe: usize },
    /// `alias.*` on a function of the FROM: the row of probe `row` where `value`, the same
    /// reference read as one value, is of a row type, and that value where the function returns
    /// one of any other type. `row` is `None` in a query's select list, where `alias.*` is the
    /// row's columns and never the row.
    RowOrValue { row: Option<usize>, value: Box<Shape> },
    /// A bound parameter, `$n`; its type is the one the statement's own describe reported.
    Param(i32),
    /// The shape inside, or NULL: the value of a scalar subquery that may find no row, say.
    Nullable(Box<Shape>),
    /// `shape`, NULL where `column` is too: a `CASE` with no `ELSE` whose `WHEN`s name every value a CHECK
    /// lists for the column.
    NullWith { shape: Box<Shape>, column: Box<Shape> },
    /// One of `arms`, each JSON the statement builds: the branch a `CASE` takes, NULL where that
    /// one is, or, where `first`, the first that is not NULL, as `coalesce` takes it, NULL only
    /// where every one is. A `CASE` that may take a NULL branch is [`Shape::Nullable`] around it.
    Choice { arms: Vec<Shape>, first: bool },
    /// `a || b` of two objects: the keys of both, each holding `b`'s value where both have it.
    /// SQL NULL where either is.
    Merge { left: Box<Shape>, right: Box<Shape> },
    /// `a - 'key'` of an object: its keys but `key`. SQL NULL where `a` is.
    Without { object: Box<Shape>, key: String },
    /// `json[b]_strip_nulls(a)`: `a` with every key whose value is a JSON `null` left out, of each
    /// object at any depth, inside arrays too, which keep their own `null` items. SQL NULL where `a` is.
    Stripped(Box<Shape>),
    /// What a guard (`coalesce`, `ifnull`) around a constructor returns, where the guard's type may make
    /// the document something else: `shape` where the server types column `index` of probe `probe`, the
    /// guard, as JSON, or, where `parsed` by a cast to JSON, as text, and otherwise a value of its type.
    Guarded { shape: Box<Shape>, probe: usize, index: usize, parsed: bool },
    /// Nothing the build derived.
    Unknown,
}

/// The type of an object of any keys, each holding a value in the slot `values`, which a
/// [`Shape::Record`] resolves to: a map from its keys, which JSON writes as text.
pub fn record(values: Slot) -> Type {
    Type::new(Kind::Map(MapType { key: Box::new(Slot::non_null(Type::string())), value: Box::new(values), size: None }))
}

/// A JSON document of `value`, what a shape resolves to inside one: JSON as it is, and anything
/// else, an object, an array or a SQL value, what the document was written from.
pub fn document(value: Type) -> Type {
    if value.is_json() { value } else { Type::json_of(Slot::non_null(value)) }
}

/// What a document holds, as a value inside another document: what a statement wrote into it, or
/// JSON as it is (any JSON, or the values a schema admits).
pub fn content(ty: Type) -> Type {
    match ty.kind {
        Kind::JsonEncoded(document) => document.value.ty,
        kind => Type { kind, ..ty },
    }
}

/// A type with each document in it spelled as the format spells one, whichever database's engine
/// worked it out ([`spelled`]), and a document that is nothing but JSON as that JSON. The rules
/// that refuse a statement by its types (a name twice, a value of no faithful JSON) read them first.
pub fn settled(ty: Type) -> Type {
    let Kind::JsonEncoded(document) = &ty.kind else { return ty.map_slots(&|s| Slot { ty: settled(s.ty), ..s }) };
    let value = settled_inside((*document.value).clone());
    let kind = match value.ty.schema() {
        Some(schema) => Type::json_schema_of(if value.nullable { crate::schema::nullable(schema) } else { schema }).kind,
        None if value.ty.is_any_json() => value.ty.kind,
        None => Type::json_of(value).kind,
    };
    Type { kind, ..ty }
}

/// A slot inside a document ([`settled`]), which may be null where its type holds null itself.
fn settled_inside(slot: Slot) -> Slot {
    let ty = spelled(slot.ty.map_slots(&settled_inside));
    Slot { nullable: slot.nullable || matches!(ty.kind, Kind::Null) || may_be_json_null(&ty), ty }
}

/// Whether a value of the type may be JSON's null, which a document holds as a null whatever keeps SQL's
/// out of the column it comes from: JSON the statement did not build, unless its schema refuses null, or a
/// value of no known type, alone or as one of several.
pub fn may_be_json_null(ty: &Type) -> bool {
    ty.members().iter().any(|ty| ty.is_unknown() || (matches!(ty.kind, Kind::Json(_)) && ty.schema().is_none_or(|schema| crate::schema_type::admits(&schema, &serde_json::Value::Null))))
}

/// A type inside a document with each slot in it nullable where its value may be JSON's null.
fn null_told(ty: Type) -> Type {
    ty.map_slots(&|slot| {
        let ty = null_told(slot.ty);
        Slot { nullable: slot.nullable || may_be_json_null(&ty), ty }
    })
}

/// A type inside a document, those inside it spelled already: one of no known type is any JSON, which a
/// union names once beside what else may stand there; of what a column gives as text and Postgres writes otherwise, a
/// row whose fields no one knows is an object of any keys and a catalog's vector or `anyarray` its list,
/// as any JSON; an array of no positions is a list; and text names no encoding JSON's
/// own text doesn't have, as the text a statement was refused for does.
fn spelled(ty: Type) -> Type {
    match ty.kind {
        Kind::Unknown => Type::json(),
        Kind::Union(union) if ty.label.is_none() => {
            let (any, mut members): (Vec<Type>, Vec<Type>) = union.members.into_iter().partition(Type::is_any_json);
            members.extend((!any.is_empty()).then(Type::json));
            Type::union(members)
        }
        Kind::Opaque if ty.label.as_deref() == Some("record") => record(Slot::nullable(Type::json())),
        Kind::Opaque if matches!(ty.label.as_deref(), Some("int2vector" | "oidvector" | "anyarray")) => Type::json(),
        Kind::Struct(of) => last_of_each_name(of).map_or_else(Type::json, |of| Type { kind: Kind::Struct(of), ..ty }),
        Kind::Tuple(of) if of.elements.is_empty() && of.optional_elements.is_empty() => of.rest.map_or_else(empty_array, |rest| Type::array(*rest)),
        Kind::String(text) if text.names_encoding_alone() => Type { kind: Kind::String(StringType { encoding: None, ..text }), ..ty },
        kind => Type { kind, ..ty },
    }
}

/// An object with the last of each name's fields alone, as `JSON.parse` keeps them. None where the
/// last may be left out, since the value is then another's.
fn last_of_each_name(of: StructType) -> Option<StructType> {
    let mut kept: Vec<Field> = Vec::with_capacity(of.fields.len());
    for field in of.fields.into_iter().rev() {
        match kept.iter().find(|later| later.name == field.name) {
            Some(later) if later.optional => return None,
            Some(_) => {}
            None => kept.push(field),
        }
    }
    kept.reverse();
    Some(StructType { fields: kept, ..of })
}

/// The type of an array that never holds an item, as one of NULLs alone is where they are left out.
pub fn empty_array() -> Type {
    Type::array(Slot::non_null(Type::never()))
}

/// The type of a value that is one of `members`, each JSON the statement builds: a union of them,
/// where those that are the same but for the values a place in them lists are one, which lists the
/// values of each there. `{ kind: 'card', id: int4 }` and `{ kind: 'bank', id: int4 }` are
/// `{ kind: 'card' | 'bank', id: int4 }`, and `{ n: 0 }` beside `{ n: int4 }` is the second. One that
/// is always null in a place is another's only where that holds all it does: `{ n: null }` beside
/// `{ n: int4? }` is the second, and `{ kind: 'bank', n: null }` stays apart from
/// `{ kind: 'card', n: int4? }`, since its kind says that it has no `n`. A place that holds any JSON may be
/// null in each ([`may_be_json_null`]), so no two differ by whether the column it comes from may be.
pub fn one_of(members: Vec<Type>) -> Type {
    let mut kept: Vec<Type> = Vec::with_capacity(members.len());
    for member in members.iter().flat_map(|m| if m.label.is_none() { m.members() } else { std::slice::from_ref(m) }) {
        let member = null_told(member.clone());
        match kept.iter().enumerate().find_map(|(at, known)| Some((at, joined(known, &member).or_else(|| wider(known, &member))?))) {
            Some((at, ty)) => kept[at] = ty,
            None => kept.push(member),
        }
    }
    Type::union(kept)
}

/// Two types that are the same but for the values they list, at any depth of a document, as one
/// that lists both's, or every value of the type where one of them lists none.
fn joined(a: &Type, b: &Type) -> Option<Type> {
    if a == b {
        return Some(a.clone());
    }
    if a.list().is_some() || b.list().is_some() {
        return listed(a, b);
    }
    if around(a) != around(b) {
        return None;
    }
    let mut inside = a.inner().into_iter().zip(b.inner()).map(|(a, b)| joined(a, b)).collect::<Option<Vec<_>>>()?.into_iter();
    let both = with_inside(a, &mut |_| inside.next().expect("as many types inside as before"));
    Some(match both.kind {
        Kind::Union(UnionType { members }) if both.label.is_none() => Type::union(members),
        _ => both,
    })
}

/// The one of two documents that holds every value of the other, where each place the two differ in
/// is always null in the other, lists fewer values there, or is an empty list or object beside a list or a map.
fn wider(a: &Type, b: &Type) -> Option<Type> {
    fn holds(ty: &Type, other: &Type) -> bool {
        let emptied = match (&ty.kind, &other.kind) {
            (Kind::Array(a), Kind::Tuple(t)) => a.size.is_none() && t.elements.is_empty() && t.optional_elements.is_empty() && t.rest.is_none(),
            (Kind::Map(m), Kind::Struct(s)) => m.size.is_none() && s.fields.is_empty() && s.patterns.is_empty() && s.extra.is_none(),
            _ => false,
        };
        matches!(other.kind, Kind::Null) || (emptied && ty.label.is_none() && other.label.is_none()) || joined(ty, other).is_some_and(|both| both == *ty) || (!ty.inner().is_empty() && around(ty) == around(other) && ty.inner().into_iter().zip(other.inner()).all(|(ty, other)| holds(ty, other)))
    }
    [(a, b), (b, a)].into_iter().find(|(ty, other)| holds(ty, other)).map(|(ty, _)| ty.clone())
}

/// All of a type but the types inside it, whether each may be null among it.
fn around(ty: &Type) -> Type {
    with_inside(ty, &mut |_| Type::never())
}

/// A type with each type directly inside a document it is of, in the order of [`Type::inner`],
/// replaced by what `map` makes of it: an object's fields, an array's items, a union's members.
fn with_inside(ty: &Type, map: &mut dyn FnMut(&Type) -> Type) -> Type {
    let mut ty = ty.clone();
    let mut each = |inside: &mut Type| *inside = map(inside);
    match &mut ty.kind {
        Kind::Struct(s) => {
            s.fields.iter_mut().for_each(|f| each(&mut f.ty));
            s.patterns.iter_mut().for_each(|p| each(&mut p.ty));
            s.extra.iter_mut().for_each(|e| each(&mut e.ty));
        }
        Kind::Array(a) => each(&mut a.element.ty),
        Kind::Tuple(t) => t.elements.iter_mut().chain(&mut t.optional_elements).chain(t.rest.as_deref_mut()).for_each(|s| each(&mut s.ty)),
        Kind::Union(u) => u.members.iter_mut().for_each(each),
        Kind::Map(m) => [&mut m.key, &mut m.value].into_iter().for_each(|s| each(&mut s.ty)),
        Kind::JsonEncoded(j) => each(&mut j.value.ty),
        _ => {}
    }
    ty
}

/// Two types, one of which at least lists its values, as one: the type of the two that holds the
/// values of both, listing them where both do. A database may give a constant a type of its own
/// beside a column's (MySQL's `0` is a `bigint`, and its `'card'` a `varchar(4)`), and a float's
/// type holds a whole number a double keeps, which JSON writes as it writes a float's.
///
/// A type is sure to hold a value only where [`Type::holds`] reads all it is held to: not a pattern,
/// a format or a divisor, nor a float's precision below a double's, which rounds a longer number.
/// And two types are one only where a document writes both alike: it writes an `oid` as text, and a
/// type of the user's own, named with its schema, as a cast of its own to JSON may say.
fn listed(a: &Type, b: &Type) -> Option<Type> {
    if [a, b].iter().any(|ty| ty.names().iter().any(|name| name == "oid" || name.contains('.'))) {
        return None;
    }
    let sure = |ty: &Type| match &ty.kind {
        Kind::String(t) => t.pattern.is_none() && t.media_type.is_none(),
        Kind::Integer(IntegerType { multiple_of, .. }) => multiple_of.is_none(),
        Kind::Float(FloatType { exponent_bits, mantissa_bits, multiple_of, .. }) => (*exponent_bits, *mantissa_bits) == (11, 52) && multiple_of.is_none(),
        _ => true,
    };
    let holds = |(ty, other): &(&Type, &Type)| {
        let (of, beside) = (ty.base(), other.base());
        let kept = |value: &str| match (&of.kind, &beside.kind) {
            (Kind::Float(_), Kind::Integer(_)) => value.parse::<i128>().is_ok_and(|n| n as f64 as i128 == n),
            (of, beside) => std::mem::discriminant(of) == std::mem::discriminant(beside),
        };
        sure(of) && other.list().is_some_and(|list| list.texts().all(kept)) && [ty, other].into_iter().filter_map(|t| t.list()).all(|list| list.texts().all(|value| of.holds(value)))
    };
    let (ty, _) = [(a, b), (b, a)].into_iter().find(holds)?;
    let over = |of: &Type| Some(Type { kind: EnumType { ty: Box::new(ty.base().clone()), values: of.list()?.values.clone() }.into_kind(), ..of.clone() });
    Some(match (over(a), over(b)) {
        (Some(a), Some(b)) => Type::union(vec![a, b]),
        _ => ty.clone(),
    })
}

/// Whether a type is one [`record`] makes.
pub fn is_record(ty: &Type) -> bool {
    ty.label.is_none() && matches!(&ty.kind, Kind::Map(m) if matches!(m.key.ty.kind, Kind::String(_)))
}

/// A synthesized statement whose result columns are one constructor's value expressions.
#[derive(Debug, Clone, PartialEq)]
pub struct Probe {
    /// Over the constructor's own `FROM` clause.
    pub sql: String,
    /// The same target list over that `FROM` and every enclosing one, for a constructor that
    /// reads a correlated column the inner `FROM` alone cannot resolve. It is tried only when
    /// the narrow form fails, so a plain nested fetch costs exactly one extra describe.
    pub wider: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::literal::{narrow, Literal};
    use crate::types::{Size, TupleType};

    fn text(constant: &str) -> Type {
        narrow(&Type::string(), &[Literal::Text(constant.into())]).unwrap()
    }

    fn object(fields: &[(&str, Type)]) -> Type {
        Type::structure(fields.iter().map(|(name, ty)| Field::new(*name, ty.clone(), false)).collect())
    }

    #[test]
    fn a_document_is_spelled_one_way_whichever_engine_reads_it() {
        let checked = Type::json_schema_of(serde_json::json!({"type": "string"}));
        let may_be_null = Type::json_schema_of(serde_json::json!({"type": ["string", "null"]}));
        let built = |ty: Type| settled(Type::json_of(Slot::non_null(ty)).named("jsonb"));
        let value = object(&[("lost", Type::unknown()), ("stored", checked.clone()), ("null", may_be_null), ("either", Type::union(vec![Type::integer(32), Type::json()])), ("one", Type::union(vec![Type::integer(32), Type::string()]))]);
        let document = built(value.clone());
        document.check().unwrap();
        let Kind::JsonEncoded(of) = &document.kind else { panic!("{document:?}") };
        let Kind::Struct(of) = &of.value.ty.kind else { panic!("{document:?}") };
        let told: Vec<(&str, bool, bool)> = of.fields.iter().map(|f| (f.name.as_str(), f.nullable, f.ty.is_any_json())).collect();
        assert_eq!(told, [("lost", true, true), ("stored", false, false), ("null", true, false), ("either", true, false), ("one", false, false)]);
        // JSON of no schema stands once in a union, beside what else the value may be.
        let beside = built(Type::union(vec![Type::json().named("jsonb"), Type::integer(64), Type::unknown()]));
        assert_eq!(beside.short(), "jsonb int64 | json?");
        beside.check().unwrap();
        // Any depth, an array of documents among them, and nothing outside one.
        assert_eq!(settled(Type::array(Slot::non_null(Type::json_of(Slot::non_null(value))))).inner()[0], &Type { label: None, ..document.clone() });
        assert_eq!(settled(Type::unknown()), Type::unknown());
        // A document that is nothing but JSON is that JSON, under the document's own name.
        assert_eq!(built(Type::unknown()), Type::json().named("jsonb"));
        assert_eq!(built(checked.clone()), checked.clone().named("jsonb"));
        assert_eq!(settled(Type::json_of(Slot::nullable(checked))).schema(), Some(serde_json::json!({"type": ["string", "null"]})));
        // A name twice is the last's value, any JSON where the last may be left out, as deep as it is.
        let int = Type::integer(32);
        let named = |last: Field| built(object(&[("in", Type::structure(vec![Field::new("a", Type::string(), false), Field::new("b", int.clone(), false), last]))]));
        assert_eq!(named(Field::new("a", int.clone(), true)).short(), "jsonb { in: { b: int32, a: int32? } }");
        assert_eq!(named(Field { optional: true, ..Field::new("a", int.clone(), false) }).short(), "jsonb { in: json? }");
        assert_eq!(named(Field { optional: true, ..Field::new("c", int.clone(), false) }).short(), "jsonb { in: { a: string, b: int32, c?: int32 } }");
        // A row of no known fields is an object, and so is each of an array's.
        let row = || Type::opaque("record");
        assert_eq!(built(row()).short(), "jsonb map(string => json?)");
        assert_eq!(built(object(&[("rows", Type::array(Slot::nullable(row())))])).short(), "jsonb { rows: map(string => json?)?[] }");
        assert_eq!(settled(row()), row());
        assert_eq!(built(object(&[("keys", Type::opaque("int2vector")), ("path", Type::opaque("ltree"))])).short(), "jsonb { keys: json?, path: ltree }");
        // An array of no positions is a list, a lone null may be null, and text is JSON's own.
        let none = |rest: Option<Slot>| built(Kind::Tuple(TupleType { rest: rest.map(Box::new), ..TupleType::default() }).into());
        assert_eq!(none(None), built(empty_array()));
        assert_eq!(none(Some(Slot::nullable(int.clone()))), built(Type::array(Slot::nullable(int))));
        assert_eq!(built(Kind::Null.into()), Type::json_of(Slot::nullable(Kind::Null.into())).named("jsonb"));
        let wide: Type = Kind::String(StringType { encoding: Some("UTF-16".into()), ..StringType::default() }).into();
        assert_eq!(built(wide), built(Type::string()));
        // What no engine should give is refused.
        let twice = Type::json_of(Slot::non_null(object(&[("a", Type::boolean()), ("a", Type::integer(32))])));
        assert!(twice.check().unwrap_err().contains("names each key once"));
        assert!(Type::json_of(Slot::non_null(Type::array(Slot::nullable(Type::unknown())))).check().is_err());
        assert!(Type::json_of(Slot::nullable(Type::json())).check().is_err());
    }

    #[test]
    fn documents_the_same_but_for_the_values_they_list_are_one() {
        let int = Type::integer(32);
        let zero = narrow(&int, &[Literal::Number("0".into())]).unwrap();
        let shown = |members: &[Type]| one_of(members.to_vec()).short();
        let kind = |k: &str| object(&[("kind", text(k)), ("id", int.clone())]);
        assert_eq!(shown(&[kind("card"), kind("bank"), kind("card")]), "{ kind: string('card' | 'bank'), id: int32 }");
        // A place where one lists no value holds every value of the type.
        assert_eq!(shown(&[object(&[("n", zero.clone())]), object(&[("n", int.clone())])]), "{ n: int32 }");
        // Documents that differ in more stay apart, two that list the same value among them.
        let other = |k: &str| object(&[("kind", text(k)), ("iban", Type::string())]);
        assert_eq!(shown(&[kind("card"), other("card"), kind("bank")]), "{ kind: string('card' | 'bank'), id: int32 } | { kind: string('card'), iban: string }");
        let nullable = Type::structure(vec![Field::new("n", int.clone(), true)]);
        assert_eq!(shown(&[object(&[("n", zero)]), nullable]), "{ n: int32(0) } | { n: int32? }");
        // At any depth, an array's items, a tuple's and a union's members among them.
        let nested = |k: &str| object(&[("all", Type::array(Slot::non_null(kind(k)))), ("pair", Kind::Tuple(TupleType { elements: vec![Slot::non_null(text(k)), Slot::non_null(int.clone())], ..TupleType::default() }).into()), ("one", one_of(vec![kind(k), other(k)]))]);
        assert_eq!(
            shown(&[nested("card"), nested("bank")]),
            "{ all: ({ kind: string('card' | 'bank'), id: int32 })[], pair: (string('card' | 'bank'), int32), one: { kind: string('card' | 'bank'), id: int32 } | { kind: string('card' | 'bank'), iban: string } }"
        );
        // A constant of a type of its own is one of a column's values where the column's type holds it.
        let sized = |max: u64| Type::new(Kind::String(StringType { size: Some(Size { max: Some(max), ..Size::default() }), ..StringType::default() }));
        let constant = |k: &str| object(&[("k", narrow(&sized(k.len() as u64), &[Literal::Text(k.into())]).unwrap())]);
        assert_eq!(shown(&[constant("card"), constant("check")]), "{ k: string(≤5, 'card' | 'check') }");
        assert_eq!(shown(&[constant("card"), object(&[("k", sized(20))])]), "{ k: string(≤20) }");
        assert_eq!(shown(&[constant("card"), object(&[("k", sized(2))])]), "{ k: string(≤4, 'card') } | { k: string(≤2) }");
        let wide = |n: &str| object(&[("n", narrow(&Type::integer(64), &[Literal::Number(n.into())]).unwrap())]);
        assert_eq!(shown(&[wide("0"), object(&[("n", int.clone())])]), "{ n: int32 }");
        assert_eq!(shown(&[wide("4294967296"), object(&[("n", int.clone())])]), "{ n: int64(4294967296) } | { n: int32 }");
        // A whole number is one of a float's values, and no float is an integer's, which JSON may write otherwise.
        let float = Type::new(Kind::Float(FloatType { exponent_bits: 11, mantissa_bits: 52, ..FloatType::default() }));
        let real = |n: &str| object(&[("n", narrow(&float, &[Literal::Number(n.into())]).unwrap())]);
        assert_eq!(shown(&[wide("0"), object(&[("n", float.clone())])]), "{ n: float(11,52) }");
        assert_eq!(shown(&[wide("0"), real("1")]), "{ n: float(11,52, 0 | 1) }");
        assert_eq!(shown(&[real("1"), object(&[("n", int.clone())])]), "{ n: float(11,52, 1) } | { n: int32 }");
        // One past 2^53 is where a double keeps it, and else stays the integer it is.
        assert_eq!(shown(&[wide("9007199254740994"), object(&[("n", float.clone())])]), "{ n: float(11,52) }");
        assert_eq!(shown(&[wide("9007199254740993"), object(&[("n", float.clone())])]), "{ n: int64(9007199254740993) } | { n: float(11,52) }");
        // Nor is a constant sure to keep to a pattern or a divisor, which the check of a value reads neither of.
        let lower = Type::new(Kind::String(StringType { pattern: Some("^[a-z]+$".into()), ..StringType::default() }));
        assert_eq!(one_of(vec![object(&[("k", text("N/A"))]), object(&[("k", lower)])]).members().len(), 2);
        let fives = Type::new(Kind::Integer(IntegerType { bits: Some(64), multiple_of: Some("5".into()), ..IntegerType::default() }));
        // Nor is it one of a single-precision float's, which may hold no double of its digits, of an
        // oid's, which a document writes as text, or of a type of the user's own.
        let single = Type::new(Kind::Float(FloatType { exponent_bits: 8, mantissa_bits: 23, ..FloatType::default() }));
        let mood = Type::string_of(vec!["happy".into(), "sad".into()]).named("public.mood");
        for (constant, column) in [(wide("3"), object(&[("n", fives)])), (wide("16777217"), object(&[("n", single)])), (wide("0"), object(&[("n", Type::unsigned(32).named("oid"))])), (wide("0"), object(&[("n", Type::unsigned(32).named("public.ref"))])), (object(&[("m", text("none"))]), object(&[("m", mood)]))] {
            assert_eq!(one_of(vec![constant.clone(), column.clone()]).members().len(), 2, "{} beside {}", constant.short(), column.short());
        }
        // A place that is always null is one of the values another holds there, where that holds the rest.
        let last4 = |k: &str, ty: Type| Type::structure(vec![Field::new("kind", text(k), false), Field::new("last4", ty, true)]);
        assert_eq!(shown(&[last4("card", Type::null()), last4("card", Type::string())]), "{ kind: string('card'), last4: string? }");
        assert_eq!(shown(&[last4("card", Type::string()), last4("bank", Type::null()), last4("cash", Type::null())]), "{ kind: string('card'), last4: string? } | { kind: string('bank' | 'cash'), last4: null? }");
        assert_eq!(shown(&[object(&[("last4", Type::string())]), Type::structure(vec![Field::new("last4", Type::null(), true)])]), "{ last4: string } | { last4: null? }");
        assert_eq!(shown(&[Type::array(Slot::nullable(Type::null())), Type::array(Slot::nullable(int.clone()))]), "int32?[]");
        assert_eq!(shown(&[Type::null(), int.clone(), Type::null()]), "int32");
        // A place that holds any JSON may be null in each, whether the column it comes from may be or not.
        let holds = |k: &str, ty: Type, nullable: bool| Type::structure(vec![Field::new("kind", text(k), false), Field::new("data", ty, nullable)]);
        for any in [Type::json(), Type::unknown(), Type::union(vec![int.clone(), Type::json()])] {
            let merged = one_of(vec![holds("a", any.clone(), false), holds("b", any.clone(), true)]);
            assert_eq!(merged, Type::structure(vec![Field::new("kind", one_of(vec![text("a"), text("b")]), false), Field::new("data", any, true)]));
        }
        let checked = Type::json_schema_of(serde_json::json!({"type": "string"}));
        assert_eq!(one_of(vec![holds("a", checked.clone(), false), holds("b", checked, true)]).members().len(), 2);
        // Both booleans are the boolean, and what each joins to is a valid type.
        let flag = |b: bool| object(&[("ok", narrow(&Type::boolean(), &[Literal::Boolean(b)]).unwrap())]);
        assert_eq!(shown(&[flag(true), flag(false)]), "{ ok: boolean }");
        for ty in [one_of(vec![kind("card"), other("card"), kind("bank")]), one_of(vec![nested("card"), nested("bank")]), one_of(vec![constant("card"), constant("check")])] {
            ty.check().unwrap();
        }
    }
}
