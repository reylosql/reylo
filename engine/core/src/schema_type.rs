//! The type a JSON Schema gives a JSON value: a column that a CHECK holds to a schema
//! (`jsonb_matches_schema('…', doc)` on Postgres, `json_schema_valid('…', doc)` on MySQL) holds only
//! values the database's validator accepted.
//!
//! The validator decides which values reach the column, so the type is a superset of the values
//! it accepts: a keyword narrows the type only where the validator enforces it, under the draft it
//! applies ([`Validator`]). A keyword that only checks (`minLength`, `pattern`, `uniqueItems`, the
//! dependencies, `contains`) narrows nothing, and so does a keyword whose effect no type can state
//! exactly (`not` of anything but whole JSON types). A `format` narrows nothing either, since few
//! validators check one, but says what a value is meant to be read as, so the type keeps the ones a
//! client has a type for ([`declared`]), wherever every value there is of one. Where a reading is in doubt
//! — an unknown draft, a reference that does not resolve, a schema too deep or too large to read —
//! the type is any value, which every value fits. Where the validator may apply one of several
//! drafts, the type is the union of each draft's reading.
//!
//! The answer is JSON Schema again, in a small canonical vocabulary that every printer of Reylo's
//! reads ([`type_schema`]): `true`, `false`, `{}`, `type` (one name or a list), `enum`, `anyOf`, an
//! array's `prefixItems`, `items` and `minItems`, an object's `properties`, `required` and
//! `additionalProperties`, which is always stated, so that `true` there says the object may hold
//! other keys, and a `format`. [`admits`] checks a value against it.

use serde_json::{json, Map, Number, Value};
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::hash::Hash;

/// How deeply a schema is read: a subschema below this depth is any value.
const MAX_DEPTH: usize = 64;
/// How many subschemas one reading reads, references followed again included: past it, any value.
const MAX_READS: usize = 20_000;
/// How many steps the reading of one column's schemas takes: each type it unites, intersects, compares
/// or copies is one, and so is each literal such a type holds. Past it, any value. A schema's size does
/// not bound them: a reference reads its definition again where it stands, and a union compares each
/// pair of its members, whole.
const MAX_STEPS: usize = 5_000_000;
/// How many object or array shapes a union keeps before it widens them to any object or array.
const MAX_SHAPES: usize = 32;
/// How deeply the text of a schema may nest before it is read at all.
const MAX_TEXT_DEPTH: usize = 512;

/// A JSON Schema draft, as a validator applies it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Draft {
    Four,
    Six,
    Seven,
    /// 2019-09.
    Nineteen,
    /// 2020-12.
    Twenty,
}

impl Draft {
    pub const ALL: [Draft; 5] = [Draft::Four, Draft::Six, Draft::Seven, Draft::Nineteen, Draft::Twenty];

    /// The draft a `$schema` URI names, read loosely: either scheme, with or without the empty
    /// fragment. A validator may know only some of these spellings ([`Validator::known`]).
    pub fn named(uri: &str) -> Option<Draft> {
        let uri = uri.trim().trim_end_matches('#');
        let rest = uri.strip_prefix("http://").or_else(|| uri.strip_prefix("https://"))?;
        match rest {
            "json-schema.org/draft-04/schema" => Some(Draft::Four),
            "json-schema.org/draft-06/schema" => Some(Draft::Six),
            "json-schema.org/draft-07/schema" => Some(Draft::Seven),
            "json-schema.org/draft/2019-09/schema" => Some(Draft::Nineteen),
            "json-schema.org/draft/2020-12/schema" => Some(Draft::Twenty),
            _ => None,
        }
    }
}

/// How a database's validator reads a schema: which draft it applies, and how.
#[derive(Debug, Clone, PartialEq)]
pub struct Validator {
    /// The `$schema` values the validator recognizes, exactly as written, and the draft each
    /// selects.
    pub known: &'static [(&'static str, Draft)],
    /// The drafts it may apply to a schema with no `$schema`, or with one it does not recognize.
    /// More than one where the validator's version leaves it open.
    pub fallback: &'static [Draft],
    /// Whether, under 2019-09 and 2020-12, the keywords beside a `$ref` apply as well, as those
    /// drafts say. Through draft 7 they are ignored whatever this says.
    pub ref_siblings: bool,
    /// Whether a JSON Pointer with a `$` in it resolves. RapidJSON's (MySQL's) does not resolve
    /// `#/$defs/s`, and the node then admits anything.
    pub dollar_pointers: bool,
    /// Whether a root `openapi` or `swagger` key, with no `$schema`, switches the validator to
    /// OpenAPI's reading (RapidJSON's: `nullable` admits null, and some keywords are dropped),
    /// which the engine does not follow: such a schema admits any value.
    pub openapi_roots: bool,
    /// Whether the validator enforces an array's prefix: a list under `items` with
    /// `additionalItems`, or `prefixItems`. adunstan's `json_schema_validate` enforces neither, and
    /// reads `items` only as a schema object (`items: false` admits anything there).
    pub tuples: bool,
    /// Whether it enforces `patternProperties`; one that does not still exempts the keys a
    /// pattern matches from `additionalProperties`, so those keys may hold anything.
    pub patterns: bool,
    /// Whether it resolves only a JSON Pointer into the root (`#/…`), and a reference by an
    /// identifier or an anchor admits anything (gavinwahl's postgres-json-schema).
    pub pointer_refs_only: bool,
    /// Whether a name `required` or `dependencies` lists is a property of its own, which holds any value
    /// where `properties` doesn't name it, whatever `additionalProperties` says (RapidJSON's).
    pub listed_names: bool,
}

/// A validator that applies its draft as the specification says, from which each profile below
/// departs.
const SPEC: Validator = Validator {
    known: &[],
    fallback: &[],
    ref_siblings: false,
    dollar_pointers: true,
    openapi_roots: false,
    tuples: true,
    patterns: true,
    pointer_refs_only: false,
    listed_names: false,
};

impl Validator {
    /// The drafts the validator may apply to `schema`. A `$schema` it recognizes picks one; a
    /// spelling of a draft it selects otherwise, which it may or may not recognize, adds that
    /// draft to the fallback; anything else is the fallback.
    pub fn drafts(&self, schema: &Value) -> Vec<Draft> {
        let Some(uri) = schema.get("$schema").and_then(Value::as_str) else { return self.fallback.to_vec() };
        if let Some((_, draft)) = self.known.iter().find(|(known, _)| *known == uri) {
            return vec![*draft];
        }
        let mut drafts = self.fallback.to_vec();
        if let Some(draft) = Draft::named(uri).filter(|d| self.known.iter().any(|(_, k)| k == d)) {
            if !drafts.contains(&draft) {
                drafts.push(draft);
            }
        }
        drafts
    }
}

/// Reylo's own check of a schema a statement writes in a parameter's column list (`meta
/// json('…')`): 2020-12, as the specification says, whatever `$schema` says, since the decision of
/// 2026-10-12 takes JSON Schema 2020-12 in its entirety (`wiki/typed-json-params.md`).
pub const REYLO: Validator = Validator { fallback: &[Draft::Twenty], ..SPEC };

/// MySQL's `JSON_SCHEMA_VALID` (8.0.17 and later): RapidJSON's draft 4 validator, whatever `$schema`
/// says. It leaves a pointer with a `$` in it unresolved, reads a root `openapi` or `swagger` key as
/// OpenAPI, and exempts the names `required` and `dependencies` list from `additionalProperties`
/// (measured on 8.0.46, 8.4.11, 9.7.2 and 26.7.0: `wiki/json-schema-checks/mysql/`).
pub const MYSQL: Validator = Validator { fallback: &[Draft::Four], dollar_pointers: false, openapi_roots: true, listed_names: true, ..SPEC };

/// The `$schema` values the Rust `jsonschema` crate recognizes without its 2019-09 and 2020-12
/// features: draft 4, 6 and 7 exactly as their meta-schemas name themselves.
const DRAFTS_4_6_7: &[(&str, Draft)] = &[
    ("http://json-schema.org/draft-04/schema#", Draft::Four),
    ("http://json-schema.org/draft-06/schema#", Draft::Six),
    ("http://json-schema.org/draft-07/schema#", Draft::Seven),
];

/// The Rust `jsonschema` crate 0.16 and 0.17 as pg_jsonschema 0.1.0 to 0.3.3 and sqlite-jsonschema
/// call it: draft 7 for any `$schema` but draft 4's, 6's and 7's own, and the keywords beside a
/// `$ref` ignored in every draft.
pub const JSONSCHEMA_0_17: Validator = Validator { known: DRAFTS_4_6_7, fallback: &[Draft::Seven], ..SPEC };

/// sqlite-jsonschema 0.2.3's `jsonschema_matches` (the only SQLite JSON Schema validator; it
/// has not changed since 2023-08): the crate 0.16.1 (measured: `wiki/json-schema-checks/sqlite/`).
pub const SQLITE_JSONSCHEMA: Validator = JSONSCHEMA_0_17;

/// The `jsonschema` crate 0.37 as pg_jsonschema 0.3.4 calls it: 2020-12 by default, each draft by
/// its own URIs, with or without the empty fragment, and the keywords beside a `$ref` applied from
/// 2019-09 on. An unknown `$schema` is an error on every row.
pub const JSONSCHEMA_0_37: Validator = Validator {
    known: &[
        ("http://json-schema.org/draft-04/schema#", Draft::Four),
        ("http://json-schema.org/draft-04/schema", Draft::Four),
        ("http://json-schema.org/draft-06/schema#", Draft::Six),
        ("http://json-schema.org/draft-06/schema", Draft::Six),
        ("http://json-schema.org/draft-07/schema#", Draft::Seven),
        ("http://json-schema.org/draft-07/schema", Draft::Seven),
        ("https://json-schema.org/draft-07/schema#", Draft::Seven),
        ("https://json-schema.org/draft/2019-09/schema", Draft::Nineteen),
        ("https://json-schema.org/draft/2019-09/schema#", Draft::Nineteen),
        ("https://json-schema.org/draft/2020-12/schema", Draft::Twenty),
        ("https://json-schema.org/draft/2020-12/schema#", Draft::Twenty),
    ],
    fallback: &[Draft::Twenty],
    ref_siblings: true,
    ..SPEC
};

/// Supabase's pg_jsonschema, at any version: the crate 0.17's reading or 0.37's. The version the
/// catalog records does not say which code runs (Supabase's images point every version at one
/// library), so a schema is read both ways (measured: `wiki/json-schema-checks/postgres/`).
pub const PG_JSONSCHEMA: &[&Validator] = &[&JSONSCHEMA_0_17, &JSONSCHEMA_0_37];

/// Tembo's (now theory's) `jsonschema` extension, the boon crate: the draft a `$schema` names, and
/// for a schema with none whichever draft the session's `jsonschema.default_draft` names, which
/// any session may set.
pub const BOON: Validator = Validator {
    known: &[
        ("http://json-schema.org/draft-04/schema#", Draft::Four),
        ("http://json-schema.org/draft-06/schema#", Draft::Six),
        ("http://json-schema.org/draft-07/schema#", Draft::Seven),
        ("https://json-schema.org/draft/2019-09/schema", Draft::Nineteen),
        ("https://json-schema.org/draft/2020-12/schema", Draft::Twenty),
    ],
    fallback: &[Draft::Four, Draft::Six, Draft::Seven, Draft::Nineteen, Draft::Twenty],
    ref_siblings: true,
    ..SPEC
};

/// gavinwahl's postgres-json-schema (PL/pgSQL): a subset of draft 4, `$schema` ignored, and only a
/// `#/…` pointer resolved.
pub const GAVINWAHL: Validator = Validator { fallback: &[Draft::Four], pointer_refs_only: true, ..SPEC };

/// furstenheim's is_jsonb_valid: `is_jsonb_valid` reads draft 4, `is_jsonb_valid_draft_v7` draft 7,
/// whatever `$schema` says.
pub const IS_JSONB_VALID_4: Validator = Validator { fallback: &[Draft::Four], ..SPEC };
pub const IS_JSONB_VALID_7: Validator = Validator { fallback: &[Draft::Seven], ..SPEC };

/// adunstan's json_schema_validate: most of draft 7, `$schema` ignored, with no tuples and no
/// `patternProperties`.
pub const ADUNSTAN: Validator = Validator { fallback: &[Draft::Seven], tuples: false, patterns: false, ..SPEC };

/// The validators behind a function a Postgres CHECK calls, by the extension that defines it (the
/// same names mean different validators in pg_jsonschema and theory's `jsonschema`), with the
/// number of arguments the call takes and the positions of the schema and the document among
/// them; `None` for a function the engine does not know as one. Every one of them is STRICT, or
/// returns true or false for a value that is not NULL. A schema is read under each validator of
/// the list, and its values are those any of them admits.
pub fn postgres_validator(function: &str, extension: &str) -> Option<(&'static [&'static Validator], usize, usize, usize)> {
    Some(match (extension, function) {
        ("pg_jsonschema", "json_matches_schema" | "jsonb_matches_schema") => (PG_JSONSCHEMA, 2, 0, 1),
        ("jsonschema", "json_matches_schema" | "jsonb_matches_schema") => (&[&BOON], 2, 0, 1),
        ("jsonschema", "jsonschema_validates") => (&[&BOON], 2, 1, 0),
        ("postgres-json-schema", "validate_json_schema") => (&[&GAVINWAHL], 2, 0, 1),
        ("is_jsonb_valid", "is_jsonb_valid") => (&[&IS_JSONB_VALID_4], 2, 0, 1),
        ("is_jsonb_valid", "is_jsonb_valid_draft_v7") => (&[&IS_JSONB_VALID_7], 2, 0, 1),
        ("json_schema_validate", "jsonschema_is_valid") => (&[&ADUNSTAN], 2, 1, 0),
        _ => return None,
    })
}

thread_local! {
    /// The steps left of [`MAX_STEPS`] to the reading under way.
    static STEPS: Cell<usize> = const { Cell::new(MAX_STEPS) };
}

/// Whether the reading under way has `steps` left, which this takes.
fn spend(steps: usize) -> bool {
    STEPS.with(|left| {
        let after = left.get().checked_sub(steps);
        left.set(after.unwrap_or(0));
        after.is_some()
    })
}

/// The steps a text takes: one, and one more for each 64 bytes of it.
fn text_steps(text: &str) -> usize {
    1 + text.len() / 64
}

/// A literal of one of JSON's types, and the steps it takes.
trait Literal: Clone {
    fn steps(&self) -> usize {
        1
    }
}

impl Literal for bool {}
impl Literal for Number {}
impl Literal for String {
    fn steps(&self) -> usize {
        text_steps(self)
    }
}

/// The steps a list of literals takes.
fn list_steps<T: Literal>(list: &[T]) -> usize {
    list.iter().map(T::steps).sum()
}

/// The canonical schema of the values `schema` admits under `validator`, or a superset of them.
pub fn type_schema(schema: &Value, validator: &Validator) -> Value {
    type_schema_any(schema, &[validator])
}

/// The canonical schema of the values `schema` admits under any of `validators`.
pub fn type_schema_any(schema: &Value, validators: &[&Validator]) -> Value {
    STEPS.set(MAX_STEPS);
    emit(&read_any(schema, validators))
}

fn read_any(schema: &Value, validators: &[&Validator]) -> Ty {
    validators.iter().map(|v| read_schema(schema, v)).reduce(|a, b| a.union(&b)).unwrap_or_else(Ty::any)
}

/// The canonical schema of the values every schema of `texts` admits under its validator, as the
/// CHECKs of one column give them: `None` where that is any value, for texts that say nothing the
/// engine reads or are not JSON.
pub fn checked_type(texts: &[(String, &[&Validator])]) -> Option<Value> {
    STEPS.set(MAX_STEPS);
    let mut ty = Ty::any();
    for (text, validators) in texts {
        if text_depth(text) > MAX_TEXT_DEPTH {
            continue;
        }
        if let Ok(schema) = serde_json::from_str::<Value>(text) {
            ty = ty.and(&read_any(&schema, validators));
        }
    }
    (!ty.is_any()).then(|| emit(&ty))
}

/// The canonical schema of the values every one of these canonical schemas admits: `false` for none.
pub fn meet<'a>(schemas: impl IntoIterator<Item = &'a Value>) -> Value {
    STEPS.set(MAX_STEPS);
    emit(&schemas.into_iter().fold(Ty::any(), |ty, schema| ty.and(&read_any(schema, &[&REYLO]))))
}

/// The canonical schema of the values this one admits but for JSON's null.
pub fn non_null(schema: &Value) -> Value {
    meet([schema, &json!({ "type": ["object", "array", "string", "number", "boolean"] })])
}

/// [`type_schema`] of a schema given as text, as a CHECK carries it; `None` for text that is not
/// JSON, or nests deeper than the engine reads.
pub fn type_schema_text(text: &str, validator: &Validator) -> Option<Value> {
    if text_depth(text) > MAX_TEXT_DEPTH {
        return None;
    }
    let schema: Value = serde_json::from_str(text).ok()?;
    Some(type_schema(&schema, validator))
}

fn read_schema(schema: &Value, validator: &Validator) -> Ty {
    if validator.openapi_roots && schema.get("$schema").is_none() && (schema.get("openapi").is_some() || schema.get("swagger").is_some()) {
        return Ty::any();
    }
    let mut out: Option<Ty> = None;
    for draft in validator.drafts(schema) {
        let ty = Reader::new(schema, draft, validator).read_root();
        out = Some(match out {
            Some(prior) => prior.union(&ty),
            None => ty,
        });
    }
    out.unwrap_or_else(Ty::any)
}

/// How deeply JSON text nests, strings skipped.
fn text_depth(text: &str) -> usize {
    let (mut depth, mut max, mut in_string, mut escaped) = (0usize, 0usize, false, false);
    for c in text.chars() {
        if in_string {
            match c {
                _ if escaped => escaped = false,
                '\\' => escaped = true,
                '"' => in_string = false,
                _ => {}
            }
            continue;
        }
        match c {
            '"' => in_string = true,
            '[' | '{' => {
                depth += 1;
                max = max.max(depth);
            }
            ']' | '}' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    max
}

// ---------------------------------------------------------------------------------------------
// The type: per JSON type, which of its values
// ---------------------------------------------------------------------------------------------

/// Which values of a JSON type with no inner structure: none, all, or these.
#[derive(Debug, Clone, PartialEq)]
enum Lits<T> {
    No,
    All,
    Some(Vec<T>),
}

/// Which numbers: none, all of each of these kinds, no one of which holds another ([`Numbers::holds`]),
/// or these.
#[derive(Debug, Clone, PartialEq)]
enum Num {
    No,
    All(Vec<Numbers>),
    Some(Vec<Number>),
}

/// Every number or every integer, of the `format` a schema declares for them where it does
/// ([`declared`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Numbers {
    integer: bool,
    format: Option<&'static str>,
}

impl Numbers {
    const ANY: Numbers = Numbers { integer: false, format: None };
    const INTEGERS: Numbers = Numbers { integer: true, format: None };

    /// Whether each of `other` is one of these, and read as it is there: a 64-bit integer beside
    /// other numbers is one a client must not round, so it stays apart from them.
    fn holds(self, other: Numbers) -> bool {
        self.format == other.format && (!self.integer || other.integer)
    }

    /// Whether `n` is one of these, and of their format.
    fn admits(self, n: &Number) -> bool {
        let whole = || n.as_f64().filter(|f| f.fract() == 0.0);
        match self.format {
            Some("int64") => n.is_i64() || !n.is_u64() && whole().is_some_and(|f| f.abs() < 9_223_372_036_854_775_808.0),
            Some("uint64") => n.is_u64() || !n.is_i64() && whole().is_some_and(|f| (0.0..18_446_744_073_709_551_616.0).contains(&f)),
            _ => !self.integer || is_integer(n),
        }
    }
}

/// Which arrays or objects: all of them, or a union of shapes (none where it is empty).
#[derive(Debug, Clone, PartialEq)]
enum Shapes<S> {
    All,
    Some(Vec<S>),
}

/// A set of JSON values, per JSON type.
#[derive(Debug, PartialEq)]
struct Ty {
    null: bool,
    boolean: Lits<bool>,
    number: Num,
    string: Lits<String>,
    /// The format a schema declares for the strings ([`declared`]), where they are all of them.
    text: Option<&'static str>,
    arrays: Shapes<Arr>,
    objects: Shapes<Obj>,
}

/// The formats kept of a value of the JSON type `kind`, each one a client may have a type for: JSON
/// Schema's own of an instant, a date and a duration, and the OpenAPI registry's of a date and time
/// and a time with no offset and of a 64-bit integer. JSON Schema's `time` is one with an offset,
/// which no client's type of a time of day holds.
fn declared(kind: &str, format: &str) -> Option<&'static str> {
    let formats: &[&'static str] = match kind {
        "string" => &["date-time", "date-time-local", "date", "time-local", "duration"],
        "integer" => &["int64", "uint64"],
        _ => &[],
    };
    formats.iter().copied().find(|f| *f == format)
}

/// The format of a union of text of two: the one both have, and none where they differ, since a
/// value of the union may be of either.
fn format_union(a: Option<&'static str>, b: Option<&'static str>) -> Option<&'static str> {
    a.filter(|_| a == b)
}

/// The format of values that two schemas hold: the one either declares, and none where they
/// declare two.
fn format_and(a: Option<&'static str>, b: Option<&'static str>) -> Option<&'static str> {
    if a.is_some() && b.is_some() { format_union(a, b) } else { a.or(b) }
}

/// Arrays whose element `i` is `prefix[i]`, or `rest` past the prefix, and which hold at least
/// `min` elements.
#[derive(Debug, Clone, PartialEq)]
struct Arr {
    prefix: Vec<Ty>,
    rest: Box<Ty>,
    min: u64,
}

/// Objects whose key `name` holds `ty` (and must be there where `required`), and whose every
/// other key holds `rest`.
#[derive(Debug, Clone, PartialEq)]
struct Obj {
    props: Vec<Prop>,
    rest: Box<Ty>,
}

#[derive(Debug, Clone, PartialEq)]
struct Prop {
    name: String,
    ty: Ty,
    required: bool,
}

/// A copy is a step of the reading ([`MAX_STEPS`]), as every type inside it is, and past the last one
/// it is any value, which holds what it copies.
impl Clone for Ty {
    fn clone(&self) -> Ty {
        if !spend(1 + self.number.steps() + self.string.steps()) {
            return Ty::any();
        }
        let Ty { null, boolean, number, string, text, arrays, objects } = self;
        Ty { null: *null, boolean: boolean.clone(), number: number.clone(), string: string.clone(), text: *text, arrays: arrays.clone(), objects: objects.clone() }
    }
}

impl<T: Literal> Lits<T> {
    fn steps(&self) -> usize {
        if let Lits::Some(list) = self { list_steps(list) } else { 0 }
    }
}

impl Num {
    fn steps(&self) -> usize {
        if let Num::Some(list) = self { list_steps(list) } else { 0 }
    }

    fn all(kind: Numbers) -> Num {
        Num::All(vec![kind])
    }

    /// Every number of any of `kinds`, each that another holds left out.
    fn union(kinds: impl Iterator<Item = Numbers>) -> Num {
        let mut kept: Vec<Numbers> = Vec::new();
        for kind in kinds {
            if !kept.iter().any(|k| k.holds(kind)) {
                kept.retain(|k| !kind.holds(*k));
                kept.push(kind);
            }
        }
        kept.sort();
        Num::All(kept)
    }

    /// Whether every number is one of these.
    fn is_any(&self) -> bool {
        matches!(self, Num::All(kinds) if kinds.contains(&Numbers::ANY))
    }
}

impl Ty {
    fn any() -> Ty {
        Ty { null: true, boolean: Lits::All, number: Num::all(Numbers::ANY), string: Lits::All, text: None, arrays: Shapes::All, objects: Shapes::All }
    }

    fn never() -> Ty {
        Ty { null: false, boolean: Lits::No, number: Num::No, string: Lits::No, text: None, arrays: Shapes::Some(Vec::new()), objects: Shapes::Some(Vec::new()) }
    }

    fn is_any(&self) -> bool {
        // Any number is one whatever format is declared for some beside it.
        self.number.is_any() && self.null && self.boolean == Lits::All && self.string == Lits::All && self.text.is_none() && self.arrays == Shapes::All && self.objects == Shapes::All
    }

    fn is_never(&self) -> bool {
        *self == Ty::never()
    }

    /// Any value of the JSON type `name`; `None` for a name that is no JSON type.
    fn kind(name: &str) -> Option<Ty> {
        let none = Ty::never();
        Some(match name {
            "null" => Ty { null: true, ..none },
            "boolean" => Ty { boolean: Lits::All, ..none },
            "integer" => Ty { number: Num::all(Numbers::INTEGERS), ..none },
            "number" => Ty { number: Num::all(Numbers::ANY), ..none },
            "string" => Ty { string: Lits::All, ..none },
            "array" => Ty { arrays: Shapes::All, ..none },
            "object" => Ty { objects: Shapes::All, ..none },
            _ => return None,
        })
    }

    /// Exactly the value `v`.
    fn literal(v: &Value, depth: usize) -> Ty {
        if depth > MAX_DEPTH || !spend(v.as_str().map_or(1, text_steps)) {
            return Ty::any();
        }
        let none = Ty::never();
        match v {
            Value::Null => Ty { null: true, ..none },
            Value::Bool(b) => Ty { boolean: Lits::Some(vec![*b]), ..none },
            Value::Number(n) => Ty { number: Num::Some(vec![n.clone()]), ..none },
            Value::String(s) => Ty { string: Lits::Some(vec![s.clone()]), ..none },
            Value::Array(items) => {
                let prefix = items.iter().map(|x| Ty::literal(x, depth + 1)).collect();
                Ty { arrays: Arr::shapes(Arr::new(prefix, Ty::never(), items.len() as u64, None)), ..none }
            }
            Value::Object(map) => {
                let props = map.iter().map(|(k, x)| Prop { name: k.clone(), ty: Ty::literal(x, depth + 1), required: true }).collect();
                Ty { objects: Obj::shapes(Obj::new(props, Ty::never())), ..none }
            }
        }
    }

    /// Any of `values`, put together by halves, so that a long list is not copied for each value of it.
    fn literals(values: &[Value], depth: usize) -> Ty {
        match values {
            [] => Ty::never(),
            [value] => Ty::literal(value, depth),
            _ => {
                let (before, after) = values.split_at(values.len() / 2);
                Ty::literals(before, depth).union(&Ty::literals(after, depth))
            }
        }
    }

    /// Every value outside `self`, when `self` is whole JSON types (each one all or nothing):
    /// the complement of anything finer is no set a type states.
    fn complement(&self) -> Option<Ty> {
        let whole = matches!(self.boolean, Lits::No | Lits::All)
            && (self.number == Num::No || self.number.is_any())
            && matches!(self.string, Lits::No | Lits::All)
            && matches!(&self.arrays, Shapes::All) | matches!(&self.arrays, Shapes::Some(v) if v.is_empty())
            && matches!(&self.objects, Shapes::All) | matches!(&self.objects, Shapes::Some(v) if v.is_empty());
        if !whole {
            return None;
        }
        Some(Ty {
            null: !self.null,
            boolean: if self.boolean == Lits::All { Lits::No } else { Lits::All },
            number: if self.number == Num::No { Num::all(Numbers::ANY) } else { Num::No },
            string: if self.string == Lits::All { Lits::No } else { Lits::All },
            text: None,
            arrays: if self.arrays == Shapes::All { Shapes::Some(Vec::new()) } else { Shapes::All },
            objects: if self.objects == Shapes::All { Shapes::Some(Vec::new()) } else { Shapes::All },
        })
    }

    fn union(&self, other: &Ty) -> Ty {
        if !spend(1) {
            return Ty::any();
        }
        Ty {
            null: self.null || other.null,
            boolean: lits_union(&self.boolean, &other.boolean),
            number: num_union(&self.number, &other.number),
            string: lits_union(&self.string, &other.string),
            // The strings of one alone keep its format.
            text: match (&self.string, &other.string) {
                (Lits::No, _) => other.text,
                (_, Lits::No) => self.text,
                _ => format_union(self.text, other.text),
            },
            arrays: shapes_union(&self.arrays, &other.arrays, Arr::widen, Arr::holds),
            objects: shapes_union(&self.objects, &other.objects, |_| Shapes::All, Obj::holds),
        }
    }

    fn and(&self, other: &Ty) -> Ty {
        if !spend(1) {
            return Ty::any();
        }
        Ty {
            null: self.null && other.null,
            boolean: lits_and(&self.boolean, &other.boolean),
            number: num_and(&self.number, &other.number),
            string: lits_and(&self.string, &other.string),
            text: format_and(self.text, other.text).filter(|_| self.string == Lits::All && other.string == Lits::All),
            arrays: shapes_and(&self.arrays, &other.arrays, Arr::and),
            objects: shapes_and(&self.objects, &other.objects, Obj::and),
        }
    }
}

fn lits_union<T: Literal + Eq + Hash>(a: &Lits<T>, b: &Lits<T>) -> Lits<T> {
    if !spend(a.steps() + b.steps()) {
        return Lits::All;
    }
    match (a, b) {
        (Lits::No, x) | (x, Lits::No) => x.clone(),
        (Lits::All, _) | (_, Lits::All) => Lits::All,
        (Lits::Some(x), Lits::Some(y)) => {
            let held: HashSet<&T> = x.iter().collect();
            Lits::Some(x.iter().chain(y.iter().filter(|v| !held.contains(v))).cloned().collect())
        }
    }
}

fn lits_and<T: Literal + Eq + Hash>(a: &Lits<T>, b: &Lits<T>) -> Lits<T> {
    if !spend(a.steps() + b.steps()) {
        return Lits::All;
    }
    match (a, b) {
        (Lits::No, _) | (_, Lits::No) => Lits::No,
        (Lits::All, x) | (x, Lits::All) => x.clone(),
        (Lits::Some(x), Lits::Some(y)) => {
            let held: HashSet<&T> = y.iter().collect();
            let kept: Vec<T> = x.iter().filter(|v| held.contains(v)).cloned().collect();
            if kept.is_empty() {
                Lits::No
            } else {
                Lits::Some(kept)
            }
        }
    }
}

fn num_union(a: &Num, b: &Num) -> Num {
    if !spend(a.steps() + b.steps()) {
        return Num::all(Numbers::ANY);
    }
    match (a, b) {
        (Num::No, x) | (x, Num::No) => x.clone(),
        (Num::All(x), Num::All(y)) => Num::union(x.iter().chain(y).copied()),
        // A listed number none of the kinds holds is one of its own kind.
        (Num::All(kinds), Num::Some(l)) | (Num::Some(l), Num::All(kinds)) => {
            let beside = l.iter().filter(|n| !kinds.iter().any(|kind| kind.admits(n))).map(|n| if is_integer(n) { Numbers::INTEGERS } else { Numbers::ANY });
            Num::union(kinds.iter().copied().chain(beside))
        }
        (Num::Some(x), Num::Some(y)) => {
            let held = holding(x);
            Num::Some(x.iter().chain(y.iter().filter(|v| !held(v))).cloned().collect())
        }
    }
}

fn num_and(a: &Num, b: &Num) -> Num {
    let kept = |l: Vec<Number>| if l.is_empty() { Num::No } else { Num::Some(l) };
    if !spend(a.steps() + b.steps()) {
        return Num::all(Numbers::ANY);
    }
    match (a, b) {
        (Num::No, _) | (_, Num::No) => Num::No,
        (Num::All(x), Num::All(y)) => Num::union(x.iter().flat_map(|p| y.iter().map(|q| Numbers { integer: p.integer || q.integer, format: format_and(p.format, q.format) }))),
        (Num::All(kinds), Num::Some(l)) | (Num::Some(l), Num::All(kinds)) => kept(l.iter().filter(|n| kinds.iter().any(|kind| !kind.integer || is_integer(n))).cloned().collect()),
        (Num::Some(x), Num::Some(y)) => {
            let held = holding(y);
            kept(x.iter().filter(|v| held(v)).cloned().collect())
        }
    }
}

/// Two JSON numbers are equal by value, as JSON Schema compares them: `1` is `1.0`.
fn num_eq(a: &Number, b: &Number) -> bool {
    match (a.as_i64(), b.as_i64(), a.as_u64(), b.as_u64()) {
        (Some(x), Some(y), _, _) => x == y,
        (_, _, Some(x), Some(y)) => x == y,
        _ if (a.is_f64() || b.is_f64()) => a.as_f64() == b.as_f64(),
        _ => false,
    }
}

/// Whether one of `list` is a number's equal ([`num_eq`]), looked for among those of its nearest float,
/// which equal numbers share.
fn holding(list: &[Number]) -> impl Fn(&Number) -> bool + '_ {
    let nearest = |n: &Number| n.as_f64().map(|f| (f + 0.0).to_bits());
    let mut near: HashMap<Option<u64>, Vec<&Number>> = HashMap::new();
    for n in list {
        near.entry(nearest(n)).or_default().push(n);
    }
    move |n| near.get(&nearest(n)).is_some_and(|same| same.iter().any(|m| num_eq(m, n)))
}

/// An integer by value: `1.0` is one.
fn is_integer(n: &Number) -> bool {
    n.is_i64() || n.is_u64() || n.as_f64().is_some_and(|f| f.is_finite() && f.fract() == 0.0)
}

/// The union of two sets of shapes, leaving out a shape another one holds; past [`MAX_SHAPES`]
/// they widen into one.
fn shapes_union<S: Clone + PartialEq>(a: &Shapes<S>, b: &Shapes<S>, widen: impl Fn(&[S]) -> Shapes<S>, holds: impl Fn(&S, &S) -> bool) -> Shapes<S> {
    let (Shapes::Some(a), Shapes::Some(b)) = (a, b) else { return Shapes::All };
    let mut out: Vec<S> = Vec::new();
    for s in a.iter().chain(b) {
        if out.iter().any(|kept| holds(kept, s)) {
            continue;
        }
        out.retain(|kept| !holds(s, kept));
        out.push(s.clone());
    }
    if out.len() > MAX_SHAPES {
        return widen(&out);
    }
    Shapes::Some(out)
}

/// Whether every value of `b` is one of `a`'s, and read as it is there, as far as the structure
/// shows; `false` where it cannot tell. Text of no format is read as it stands, so `a`'s may be read
/// by a format only where `b`'s is by the same one, and a number of a format stays apart from one of
/// none ([`Numbers::holds`]).
fn holds(a: &Ty, b: &Ty) -> bool {
    if !spend(1) {
        return false;
    }
    fn lits<T: Eq + Hash>(x: &Lits<T>, y: &Lits<T>) -> bool {
        match (x, y) {
            (_, Lits::No) | (Lits::All, _) => true,
            (Lits::Some(x), Lits::Some(y)) => {
                let held: HashSet<&T> = x.iter().collect();
                spend(x.len() + y.len()) && y.iter().all(|v| held.contains(v))
            }
            _ => false,
        }
    }
    let numbers = match (&a.number, &b.number) {
        (_, Num::No) => true,
        (Num::All(x), Num::All(y)) => y.iter().all(|q| x.iter().any(|p| p.holds(*q))),
        (Num::All(kinds), Num::Some(l)) => l.iter().all(|n| kinds.iter().any(|kind| kind.format.is_none() && kind.admits(n))),
        (Num::Some(x), Num::Some(y)) => spend(x.len() + y.len()) && y.iter().all(holding(x)),
        _ => false,
    };
    let shapes = |x: &Shapes<Arr>, y: &Shapes<Arr>| match (x, y) {
        (Shapes::All, _) => true,
        (Shapes::Some(_), Shapes::All) => false,
        (Shapes::Some(x), Shapes::Some(y)) => y.iter().all(|q| x.iter().any(|p| Arr::holds(p, q))),
    };
    let objects = match (&a.objects, &b.objects) {
        (Shapes::All, _) => true,
        (Shapes::Some(_), Shapes::All) => false,
        (Shapes::Some(x), Shapes::Some(y)) => y.iter().all(|q| x.iter().any(|p| Obj::holds(p, q))),
    };
    let text = a.text.is_none() || a.text == b.text || b.string == Lits::No;
    (a.null || !b.null) && lits(&a.boolean, &b.boolean) && numbers && lits(&a.string, &b.string) && text && shapes(&a.arrays, &b.arrays) && objects
}

/// The intersection of two sets of shapes, member by member. One that would take too many pairs
/// is left as the first, a superset of it.
fn shapes_and<S: Clone + PartialEq>(a: &Shapes<S>, b: &Shapes<S>, and: impl Fn(&S, &S) -> Shapes<S>) -> Shapes<S> {
    let (x, y) = match (a, b) {
        (Shapes::All, other) | (other, Shapes::All) => return other.clone(),
        (Shapes::Some(x), Shapes::Some(y)) => (x, y),
    };
    if x.len() * y.len() > MAX_SHAPES * 2 {
        return a.clone();
    }
    let mut out: Vec<S> = Vec::new();
    for p in x {
        for q in y {
            match and(p, q) {
                Shapes::All => return Shapes::All,
                Shapes::Some(zs) => {
                    for z in zs {
                        if !out.contains(&z) {
                            out.push(z);
                        }
                    }
                }
            }
        }
    }
    Shapes::Some(out)
}

impl Arr {
    /// A shape as a set of shapes: none for no shape, all for one that admits every array.
    fn shapes(shape: Option<Arr>) -> Shapes<Arr> {
        match shape {
            Some(a) if a.prefix.is_empty() && a.min == 0 && a.rest.is_any() => Shapes::All,
            Some(a) => Shapes::Some(vec![a]),
            None => Shapes::Some(Vec::new()),
        }
    }

    /// The shape, normalized, or `None` where no array has it: an element it requires can be no
    /// value. `max` is `maxItems`, which ends the array where it falls within the prefix.
    fn new(mut prefix: Vec<Ty>, mut rest: Ty, min: u64, max: Option<u64>) -> Option<Arr> {
        if let Some(max) = max {
            if max < min {
                return None;
            }
            if max <= prefix.len() as u64 {
                prefix.truncate(max as usize);
                rest = Ty::never();
            }
        }
        // An element that can be no value: a required one leaves no array, an optional one ends
        // the array before it.
        if let Some(i) = prefix.iter().position(Ty::is_never) {
            if (i as u64) < min {
                return None;
            }
            prefix.truncate(i);
            rest = Ty::never();
        }
        if rest.is_never() && min > prefix.len() as u64 {
            return None;
        }
        // An optional element no different from the rest is the rest.
        while prefix.len() as u64 > min && prefix.last() == Some(&rest) {
            prefix.pop();
        }
        Some(Arr { prefix, rest: Box::new(rest), min })
    }

    fn at(&self, i: usize) -> &Ty {
        self.prefix.get(i).unwrap_or(&self.rest)
    }

    fn and(a: &Arr, b: &Arr) -> Shapes<Arr> {
        let n = a.prefix.len().max(b.prefix.len());
        let prefix = (0..n).map(|i| a.at(i).and(b.at(i))).collect();
        Arr::shapes(Arr::new(prefix, a.rest.and(&b.rest), a.min.max(b.min), None))
    }

    /// Whether every array of shape `b` has shape `a`.
    fn holds(a: &Arr, b: &Arr) -> bool {
        let n = a.prefix.len().max(b.prefix.len());
        a.min <= b.min && (0..n).all(|i| holds(a.at(i), b.at(i))) && holds(&a.rest, &b.rest)
    }

    /// One shape over all of `shapes`: arrays of any of their elements.
    fn widen(shapes: &[Arr]) -> Shapes<Arr> {
        let mut element = Ty::never();
        for s in shapes {
            for t in s.prefix.iter().chain(std::iter::once(&*s.rest)) {
                element = element.union(t);
            }
        }
        Arr::shapes(Some(Arr { prefix: Vec::new(), rest: Box::new(element), min: 0 }))
    }
}

impl Obj {
    /// A shape as a set of shapes: none for no shape, all for one that admits every object.
    fn shapes(shape: Option<Obj>) -> Shapes<Obj> {
        match shape {
            Some(o) if o.rest.is_any() && o.props.iter().all(|p| !p.required && p.ty.is_any()) => Shapes::All,
            Some(o) => Shapes::Some(vec![o]),
            None => Shapes::Some(Vec::new()),
        }
    }

    /// The shape, or `None` where no object has it: a key it requires can hold no value.
    fn new(props: Vec<Prop>, rest: Ty) -> Option<Obj> {
        if props.iter().any(|p| p.required && p.ty.is_never()) {
            return None;
        }
        Some(Obj { props, rest: Box::new(rest) })
    }

    /// Each key `a` or `b` names, once, `a`'s first, with what each says of it.
    fn keys<'o>(a: &'o Obj, b: &'o Obj) -> Vec<(&'o str, Option<&'o Prop>, Option<&'o Prop>)> {
        fn index(o: &Obj) -> HashMap<&str, &Prop> {
            o.props.iter().map(|p| (p.name.as_str(), p)).collect()
        }
        let (of_a, of_b) = (index(a), index(b));
        let named = a.props.iter().map(|p| (p.name.as_str(), Some(p), of_b.get(p.name.as_str()).copied()));
        named.chain(b.props.iter().filter(|p| !of_a.contains_key(p.name.as_str())).map(|p| (p.name.as_str(), None, Some(p)))).collect()
    }

    /// What a key holds: `prop`'s type, or that of the keys the object does not name.
    fn ty<'o>(&'o self, prop: Option<&'o Prop>) -> &'o Ty {
        prop.map_or(&self.rest, |p| &p.ty)
    }

    /// Whether every object of shape `b` has shape `a`: each key `a` requires `b` requires, and
    /// every key holds in `a` what it may hold in `b`.
    fn holds(a: &Obj, b: &Obj) -> bool {
        let required = |p: Option<&Prop>| p.is_some_and(|p| p.required);
        let keys = Obj::keys(a, b);
        keys.iter().all(|&(_, x, y)| !required(x) || required(y)) && keys.iter().all(|&(_, x, y)| holds(a.ty(x), b.ty(y))) && holds(&a.rest, &b.rest)
    }

    fn and(a: &Obj, b: &Obj) -> Shapes<Obj> {
        let props = Obj::keys(a, b).into_iter().map(|(name, x, y)| Prop {
            name: name.to_string(),
            ty: a.ty(x).and(b.ty(y)),
            required: x.is_some_and(|p| p.required) || y.is_some_and(|p| p.required),
        });
        Obj::shapes(Obj::new(props.collect(), a.rest.and(&b.rest)))
    }
}

// ---------------------------------------------------------------------------------------------
// Reading a schema under one draft
// ---------------------------------------------------------------------------------------------

/// The base URI a schema's relative references resolve against when it names none.
const DEFAULT_BASE: &str = "reylo:///schema.json";

/// Keywords that annotate and constrain nothing.
const ANNOTATIONS: &[&str] = &["title", "description", "$comment", "examples", "default", "deprecated", "readOnly", "writeOnly"];

/// Where a subschema's references resolve: its base URI, `None` where an identifier could not be
/// read, and every reference there is any value.
#[derive(Clone)]
struct Base {
    uri: Option<String>,
}

struct Reader<'a> {
    root: &'a Value,
    draft: Draft,
    validator: &'a Validator,
    /// Every schema resource by its absolute URI, and every anchor by its resource and name.
    resources: HashMap<String, &'a Value>,
    anchors: HashMap<(String, String), &'a Value>,
    /// The reference targets being read: one met again is a recursive type, cut to any value there.
    following: Vec<*const Value>,
    reads: usize,
}

impl<'a> Reader<'a> {
    fn new(root: &'a Value, draft: Draft, validator: &'a Validator) -> Reader<'a> {
        let mut reader = Reader { root, draft, validator, resources: HashMap::new(), anchors: HashMap::new(), following: Vec::new(), reads: 0 };
        let base = reader.root_base();
        if let Some(uri) = &base.uri {
            reader.resources.insert(uri.clone(), root);
        }
        reader.index(root, base.uri.clone(), 0);
        reader
    }

    fn root_base(&self) -> Base {
        let at_default = Base { uri: Some(DEFAULT_BASE.to_string()) };
        match self.root.as_object() {
            Some(map) => self.enter(map, &at_default),
            None => at_default,
        }
    }

    fn id_key(&self) -> &'static str {
        if self.draft == Draft::Four {
            "id"
        } else {
            "$id"
        }
    }

    /// The base inside `node`: a new resource where its identifier names one, else `base`.
    fn enter(&self, map: &'a Map<String, Value>, base: &Base) -> Base {
        match map.get(self.id_key()).and_then(Value::as_str) {
            Some(id) if !id.starts_with('#') => match base.uri.as_deref().and_then(|b| resolve(b, id)) {
                Some(uri) => Base { uri: Some(without_fragment(&uri).to_string()) },
                None => Base { uri: None },
            },
            _ => base.clone(),
        }
    }

    /// Record every resource and anchor below `node`, whose base URI is `base`.
    fn index(&mut self, node: &'a Value, base: Option<String>, depth: usize) {
        let Some(map) = node.as_object() else { return };
        if depth > MAX_DEPTH {
            return;
        }
        let mut base = base;
        if let Some(id) = map.get(self.id_key()).and_then(Value::as_str) {
            let resolved = base.as_deref().and_then(|b| resolve(b, id));
            match (id.strip_prefix('#'), resolved) {
                // Through draft 7 an identifier that is a fragment alone names an anchor.
                (Some(name), _) if self.draft <= Draft::Seven => {
                    if let Some(b) = &base {
                        self.anchors.insert((b.clone(), name.to_string()), node);
                    }
                }
                (Some(_), _) => {}
                (None, Some(uri)) => {
                    let doc = without_fragment(&uri).to_string();
                    self.resources.entry(doc.clone()).or_insert(node);
                    if let Some(name) = fragment(&uri).filter(|f| !f.is_empty() && !f.starts_with('/')) {
                        self.anchors.insert((doc.clone(), name.to_string()), node);
                    }
                    base = Some(doc);
                }
                (None, None) => base = None,
            }
        }
        if self.draft >= Draft::Nineteen {
            for key in ["$anchor", "$dynamicAnchor"] {
                if let (Some(name), Some(b)) = (map.get(key).and_then(Value::as_str), &base) {
                    self.anchors.insert((b.clone(), name.to_string()), node);
                }
            }
        }
        for child in subschemas(map) {
            self.index(child, base.clone(), depth + 1);
        }
    }

    fn read_root(&mut self) -> Ty {
        let base = Base { uri: Some(DEFAULT_BASE.to_string()) };
        self.read(self.root, &base, 0)
    }

    fn read(&mut self, node: &'a Value, base: &Base, depth: usize) -> Ty {
        self.reads += 1;
        if depth > MAX_DEPTH || self.reads > MAX_READS || !spend(1) {
            return Ty::any();
        }
        let map = match node {
            Value::Bool(true) => return Ty::any(),
            // A boolean schema is a draft 6 word; draft 4 reads none.
            Value::Bool(false) if self.draft >= Draft::Six => return Ty::never(),
            Value::Object(map) => map,
            _ => return Ty::any(),
        };
        let here = self.enter(map, base);
        // A `$ref` that is no string resolves nowhere, and its node admits anything.
        if map.get("$ref").is_some_and(|r| !r.is_string()) {
            return Ty::any();
        }
        let reference = map.get("$ref").and_then(Value::as_str);
        if let Some(r) = reference {
            if self.draft <= Draft::Seven {
                // The keywords beside the reference, its identifier included, are ignored: one
                // that names a base would resolve the reference otherwise in some validators.
                if map.contains_key(self.id_key()) {
                    return Ty::any();
                }
                return self.follow(r, base, depth);
            }
            if !self.validator.ref_siblings {
                return self.follow(r, &here, depth);
            }
        }
        let mut acc = match reference {
            Some(r) => self.follow(r, &here, depth),
            None => Ty::any(),
        };
        let and = |acc: &mut Ty, t: Ty| *acc = acc.and(&t);
        if let Some(t) = map.get("type") {
            and(&mut acc, types(t, map.get("format").and_then(Value::as_str)));
        }
        if let Some(Value::Array(values)) = map.get("enum").filter(|v| v.as_array().is_some_and(|a| !a.is_empty())) {
            and(&mut acc, Ty::literals(values, depth));
        }
        if self.draft >= Draft::Six {
            if let Some(v) = map.get("const") {
                and(&mut acc, Ty::literal(v, depth));
            }
        }
        if ["properties", "required", "additionalProperties", "patternProperties"].iter().any(|k| map.contains_key(*k)) {
            let t = self.object(map, &here, depth);
            and(&mut acc, t);
        }
        if ["items", "prefixItems", "additionalItems", "minItems", "maxItems"].iter().any(|k| map.contains_key(*k)) {
            let t = self.array(map, &here, depth);
            and(&mut acc, t);
        }
        if let Some(Value::Array(all)) = map.get("allOf") {
            for s in all {
                if acc.is_never() {
                    return acc;
                }
                let t = self.read(s, &here, depth + 1);
                and(&mut acc, t);
            }
        }
        for key in ["anyOf", "oneOf"] {
            if let Some(Value::Array(members)) = map.get(key).filter(|v| v.as_array().is_some_and(|a| !a.is_empty())) {
                let mut t = Ty::never();
                for s in members {
                    t = t.union(&self.read(s, &here, depth + 1));
                }
                and(&mut acc, t);
            }
        }
        // `not` of whole JSON types removes them; of anything finer it removes values a type
        // cannot single out, and says nothing.
        if let Some(complement) = map.get("not").and_then(|n| self.exact_kinds(n)).and_then(|k| k.complement()) {
            and(&mut acc, complement);
        }
        if self.draft >= Draft::Seven {
            if let Some(condition) = map.get("if") {
                let then = map.get("then").map(|s| self.read(s, &here, depth + 1));
                let otherwise = map.get("else").map(|s| self.read(s, &here, depth + 1));
                let exact = self.exact_kinds(condition);
                let t = match (exact.and_then(|k| Some((k.complement()?, k))), then, otherwise) {
                    // A condition that is whole JSON types splits the values exactly.
                    (Some((outside, inside)), then, otherwise) => inside.and(&then.unwrap_or_else(Ty::any)).union(&outside.and(&otherwise.unwrap_or_else(Ty::any))),
                    // Any other condition: the value meets one branch or the other.
                    (None, Some(then), Some(otherwise)) => then.union(&otherwise),
                    _ => Ty::any(),
                };
                and(&mut acc, t);
            }
        }
        acc
    }

    /// What `additionalProperties` or `additionalItems` admits: a boolean there is the keyword's
    /// own value in every draft, draft 4's included, where no other place takes one.
    fn keyword_schema(&mut self, schema: Option<&'a Value>, base: &Base, depth: usize) -> Ty {
        match schema {
            None | Some(Value::Bool(true)) => Ty::any(),
            Some(Value::Bool(false)) => Ty::never(),
            Some(s) => self.read(s, base, depth + 1),
        }
    }

    /// What a subschema admits when it states that exactly: `true`, `false`, or whole JSON
    /// types beside annotations alone. `None` for anything that also checks.
    fn exact_kinds(&self, node: &Value) -> Option<Ty> {
        match node {
            Value::Bool(true) => Some(Ty::any()),
            Value::Bool(false) if self.draft >= Draft::Six => Some(Ty::never()),
            Value::Object(map) => {
                if map.keys().any(|k| k != "type" && !ANNOTATIONS.contains(&k.as_str())) {
                    return None;
                }
                match map.get("type") {
                    None => Some(Ty::any()),
                    Some(Value::String(t)) if t != "integer" => Ty::kind(t),
                    Some(Value::Array(ts)) if !ts.is_empty() => ts.iter().try_fold(Ty::never(), |acc, t| match t.as_str() {
                        Some(t) if t != "integer" => Some(acc.union(&Ty::kind(t)?)),
                        _ => None,
                    }),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// The objects `properties`, `required`, `additionalProperties` and `patternProperties` admit,
    /// beside every value of another type. A key no property names holds what
    /// `additionalProperties` or one of the patterns admits, whichever applies to it.
    fn object(&mut self, map: &'a Map<String, Value>, base: &Base, depth: usize) -> Ty {
        let mut required: Vec<&str> = map.get("required").and_then(Value::as_array).map(|r| r.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
        let mut names: HashSet<&str> = HashSet::new();
        required.retain(|name| names.insert(name));
        let mut rest = self.keyword_schema(map.get("additionalProperties"), base, depth);
        if let Some(Value::Object(patterns)) = map.get("patternProperties").filter(|p| p.as_object().is_some_and(|p| !p.is_empty())) {
            // A validator that does not check the patterns still exempts their keys.
            if !self.validator.patterns {
                rest = Ty::any();
            }
            for s in patterns.values() {
                if rest.is_any() {
                    break;
                }
                rest = rest.union(&self.read(s, base, depth + 1));
            }
        }
        let mut props: Vec<Prop> = Vec::new();
        let properties = map.get("properties").and_then(Value::as_object);
        for (name, s) in properties.into_iter().flatten() {
            let ty = self.read(s, base, depth + 1);
            props.push(Prop { name: name.clone(), ty, required: names.contains(name.as_str()) });
        }
        let declared = |name: &str| properties.is_some_and(|p| p.contains_key(name));
        let unnamed = if self.validator.listed_names { Ty::any() } else { rest.clone() };
        for name in required {
            if !declared(name) {
                spend(text_steps(name));
                props.push(Prop { name: name.to_string(), ty: unnamed.clone(), required: true });
            }
        }
        let dependencies = map.get("dependencies").and_then(Value::as_object).filter(|_| self.validator.listed_names);
        for (name, needed) in dependencies.into_iter().flatten() {
            for name in std::iter::once(name.as_str()).chain(needed.as_array().into_iter().flatten().filter_map(Value::as_str)) {
                if names.insert(name) && !declared(name) {
                    spend(text_steps(name));
                    props.push(Prop { name: name.to_string(), ty: Ty::any(), required: false });
                }
            }
        }
        Ty { objects: Obj::shapes(Obj::new(props, rest)), ..Ty::any() }
    }

    /// The arrays the array keywords admit, beside every value of another type: draft 2020-12's
    /// `prefixItems` and `items`, or earlier drafts' `items` (a list is the prefix) and
    /// `additionalItems`, with `minItems` and `maxItems`.
    fn array(&mut self, map: &'a Map<String, Value>, base: &Base, depth: usize) -> Ty {
        let (prefix, rest) = if !self.validator.tuples {
            match map.get("items") {
                Some(s) if s.is_object() => (Vec::new(), self.read(s, base, depth + 1)),
                _ => (Vec::new(), Ty::any()),
            }
        } else if self.draft <= Draft::Nineteen {
            match map.get("items") {
                Some(Value::Array(items)) => {
                    let prefix = items.iter().map(|s| self.read(s, base, depth + 1)).collect();
                    let rest = self.keyword_schema(map.get("additionalItems"), base, depth);
                    (prefix, rest)
                }
                Some(s) => (Vec::new(), self.read(s, base, depth + 1)),
                None => (Vec::new(), Ty::any()),
            }
        } else {
            let prefix = map.get("prefixItems").and_then(Value::as_array).map(|items| items.iter().map(|s| self.read(s, base, depth + 1)).collect()).unwrap_or_default();
            let rest = match map.get("items") {
                Some(s) if !s.is_array() => self.read(s, base, depth + 1),
                _ => Ty::any(),
            };
            (prefix, rest)
        };
        let min = map.get("minItems").and_then(Value::as_u64).unwrap_or(0);
        let max = map.get("maxItems").and_then(Value::as_u64);
        Ty { arrays: Arr::shapes(Arr::new(prefix, rest, min, max)), ..Ty::any() }
    }

    /// What the reference `r` admits, read from `base`. A reference that does not resolve to a
    /// subschema of this document is any value: the validator may fetch it, or refuse it.
    fn follow(&mut self, r: &str, base: &Base, depth: usize) -> Ty {
        let Some(target) = self.target(r, base) else { return Ty::any() };
        let (node, resource_uri) = target;
        let key = node as *const Value;
        if self.following.contains(&key) {
            return Ty::any();
        }
        self.following.push(key);
        let t = self.read(node, &Base { uri: Some(resource_uri) }, depth + 1);
        self.following.pop();
        t
    }

    fn target(&self, r: &str, base: &Base) -> Option<(&'a Value, String)> {
        if self.validator.pointer_refs_only && !(r == "#" || r.starts_with("#/")) {
            return None;
        }
        let uri = resolve(base.uri.as_deref()?, r)?;
        let doc = without_fragment(&uri).to_string();
        let resource = *self.resources.get(&doc)?;
        let node = match fragment(&uri).unwrap_or("") {
            "" => resource,
            f if f.starts_with('/') && f.contains('$') && !self.validator.dollar_pointers => return None,
            f if f.starts_with('/') => pointer(resource, &percent_decode(f)?, self.id_key())?,
            name => *self.anchors.get(&(doc.clone(), percent_decode(name)?))?,
        };
        Some((node, doc))
    }
}

/// The subschemas of a schema object, wherever any draft puts them.
fn subschemas(map: &Map<String, Value>) -> Vec<&Value> {
    let mut out = Vec::new();
    for key in ["properties", "patternProperties", "definitions", "$defs", "dependentSchemas", "dependencies"] {
        if let Some(Value::Object(m)) = map.get(key) {
            out.extend(m.values().filter(|v| v.is_object() || v.is_boolean()));
        }
    }
    for key in ["additionalProperties", "additionalItems", "items", "contains", "propertyNames", "not", "if", "then", "else", "unevaluatedItems", "unevaluatedProperties", "contentSchema"] {
        match map.get(key) {
            Some(v @ (Value::Object(_) | Value::Bool(_))) => out.push(v),
            Some(Value::Array(items)) if key == "items" => out.extend(items.iter()),
            _ => {}
        }
    }
    for key in ["allOf", "anyOf", "oneOf", "prefixItems"] {
        if let Some(Value::Array(items)) = map.get(key) {
            out.extend(items.iter());
        }
    }
    out
}

/// The values of a `type`, one name or a list, of the `format` beside it where the type keeps it
/// ([`declared`]).
fn types(t: &Value, format: Option<&str>) -> Ty {
    let kind = |name: &str| {
        let mut ty = Ty::kind(name)?;
        let format = format.and_then(|f| declared(name, f));
        match &mut ty.number {
            Num::All(kinds) => kinds.iter_mut().for_each(|kind| kind.format = format),
            _ => ty.text = format,
        }
        Some(ty)
    };
    match t {
        Value::String(name) => kind(name).unwrap_or_else(Ty::any),
        Value::Array(names) if !names.is_empty() => names.iter().try_fold(Ty::never(), |acc, n| Some(acc.union(&kind(n.as_str()?)?))).unwrap_or_else(Ty::any),
        _ => Ty::any(),
    }
}

/// The node a JSON Pointer names inside `resource`. One that passes through another resource,
/// a subschema with an identifier of its own, is not followed: its base would change on the way.
fn pointer<'a>(resource: &'a Value, path: &str, id_key: &str) -> Option<&'a Value> {
    let mut node = resource;
    let segments: Vec<String> = path.split('/').skip(1).map(|s| s.replace("~1", "/").replace("~0", "~")).collect();
    for (i, segment) in segments.iter().enumerate() {
        if i > 0 && node.get(id_key).and_then(Value::as_str).is_some_and(|id| !id.starts_with('#')) {
            return None;
        }
        node = match node {
            Value::Object(map) => map.get(segment)?,
            Value::Array(items) => items.get(segment.parse::<usize>().ok()?)?,
            _ => return None,
        };
    }
    Some(node)
}

fn percent_decode(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = s.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn without_fragment(uri: &str) -> &str {
    uri.split_once('#').map_or(uri, |(u, _)| u)
}

fn fragment(uri: &str) -> Option<&str> {
    uri.split_once('#').map(|(_, f)| f)
}

/// A URI reference resolved against an absolute base, by RFC 3986 §5.2. `None` where the base is
/// not absolute.
fn resolve(base: &str, reference: &str) -> Option<String> {
    let r = Parts::of(reference);
    let b = Parts::of(base);
    b.scheme?;
    let (scheme, authority, path, query);
    if r.scheme.is_some() {
        (scheme, authority, path, query) = (r.scheme, r.authority, remove_dots(r.path), r.query);
    } else if r.authority.is_some() {
        (scheme, authority, path, query) = (b.scheme, r.authority, remove_dots(r.path), r.query);
    } else if r.path.is_empty() {
        (scheme, authority, path, query) = (b.scheme, b.authority, b.path.to_string(), r.query.or(b.query));
    } else if r.path.starts_with('/') {
        (scheme, authority, path, query) = (b.scheme, b.authority, remove_dots(r.path), r.query);
    } else {
        let merged = if b.authority.is_some() && b.path.is_empty() {
            format!("/{}", r.path)
        } else {
            match b.path.rfind('/') {
                Some(i) => format!("{}{}", &b.path[..=i], r.path),
                None => r.path.to_string(),
            }
        };
        (scheme, authority, path, query) = (b.scheme, b.authority, remove_dots(&merged), r.query);
    }
    let mut out = format!("{}:", scheme?);
    if let Some(a) = authority {
        out.push_str("//");
        out.push_str(a);
    }
    out.push_str(&path);
    if let Some(q) = query {
        out.push('?');
        out.push_str(q);
    }
    if let Some(f) = r.fragment {
        out.push('#');
        out.push_str(f);
    }
    Some(out)
}

struct Parts<'a> {
    scheme: Option<&'a str>,
    authority: Option<&'a str>,
    path: &'a str,
    query: Option<&'a str>,
    fragment: Option<&'a str>,
}

impl<'a> Parts<'a> {
    fn of(uri: &'a str) -> Parts<'a> {
        let (rest, fragment) = match uri.split_once('#') {
            Some((r, f)) => (r, Some(f)),
            None => (uri, None),
        };
        let (rest, query) = match rest.split_once('?') {
            Some((r, q)) => (r, Some(q)),
            None => (rest, None),
        };
        let scheme_end = rest.find(':').filter(|&i| {
            let s = &rest[..i];
            !s.is_empty() && s.chars().next().is_some_and(|c| c.is_ascii_alphabetic()) && s.chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))
        });
        let (scheme, rest) = match scheme_end {
            Some(i) => (Some(&rest[..i]), &rest[i + 1..]),
            None => (None, rest),
        };
        let (authority, path) = match rest.strip_prefix("//") {
            Some(r) => match r.find('/') {
                Some(i) => (Some(&r[..i]), &r[i..]),
                None => (Some(r), ""),
            },
            None => (None, rest),
        };
        Parts { scheme, authority, path, query, fragment }
    }
}

fn remove_dots(path: &str) -> String {
    let mut out: Vec<&str> = Vec::new();
    let absolute = path.starts_with('/');
    let segments: Vec<&str> = path.split('/').collect();
    let last = segments.len().saturating_sub(1);
    for (i, segment) in segments.iter().enumerate() {
        match *segment {
            "." => {
                if i == last {
                    out.push("");
                }
            }
            ".." => {
                if out.len() > usize::from(absolute) {
                    out.pop();
                }
                if i == last {
                    out.push("");
                }
            }
            s => out.push(s),
        }
    }
    let joined = out.join("/");
    if absolute && !joined.starts_with('/') {
        format!("/{joined}")
    } else {
        joined
    }
}

// ---------------------------------------------------------------------------------------------
// The canonical schema
// ---------------------------------------------------------------------------------------------

fn emit(ty: &Ty) -> Value {
    if ty.is_any() {
        return json!({});
    }
    if ty.is_never() {
        return json!(false);
    }
    // The members in the order a TypeScript union is written: the literals, the scalar types, the
    // arrays, the objects, and null last, as in `"auto" | number | { w: number } | null`. Types
    // side by side are one `type` list.
    let mut literals: Vec<Value> = Vec::new();
    let mut scalars: Vec<Member> = Vec::new();
    let of = |kind, format: Option<&'static str>| format.map_or_else(|| Member::Types(vec![kind]), |format| Member::Formatted(vec![kind], format));
    match &ty.string {
        Lits::All => scalars.push(of("string", ty.text)),
        Lits::Some(values) => literals.extend(values.iter().map(|s| json!(s))),
        Lits::No => {}
    }
    match &ty.number {
        Num::All(kinds) => scalars.extend(kinds.iter().map(|kind| of(if kind.integer { "integer" } else { "number" }, kind.format))),
        Num::Some(values) => literals.extend(values.iter().map(|n| Value::Number(n.clone()))),
        Num::No => {}
    }
    match &ty.boolean {
        Lits::All => scalars.push(of("boolean", None)),
        Lits::Some(values) => literals.extend(values.iter().map(|b| json!(b))),
        Lits::No => {}
    }
    let mut members: Vec<Member> = Vec::new();
    if !literals.is_empty() {
        members.push(Member::Enum(literals));
    }
    members.extend(scalars);
    match &ty.arrays {
        Shapes::All => members.push(Member::Types(vec!["array"])),
        Shapes::Some(shapes) => members.extend(shapes.iter().map(|a| Member::Shape(emit_array(a)))),
    }
    match &ty.objects {
        Shapes::All => members.push(Member::Types(vec!["object"])),
        Shapes::Some(shapes) => members.extend(shapes.iter().map(|o| Member::Shape(emit_object(o)))),
    }
    let mut members = members.into_iter().fold(Vec::new(), |mut merged: Vec<Member>, member| {
        match (merged.last_mut(), member) {
            (Some(Member::Types(before)), Member::Types(more)) => before.extend(more),
            (_, member) => merged.push(member),
        }
        merged
    });
    // A null joins the list before it, `"a" | null` one `enum` and `string | null` one `type`, and
    // follows a shape on its own.
    if ty.null {
        match members.last_mut() {
            Some(Member::Enum(values)) => values.push(Value::Null),
            Some(Member::Types(types) | Member::Formatted(types, _)) => types.push("null"),
            _ => members.push(Member::Types(vec!["null"])),
        }
    }
    let mut members: Vec<Value> = members.into_iter().map(Member::emit).collect();
    if members.len() == 1 {
        members.pop().expect("one member")
    } else {
        json!({ "anyOf": members })
    }
}

/// One member of a union the canonical schema writes.
enum Member {
    Enum(Vec<Value>),
    Types(Vec<&'static str>),
    /// One type, null beside it or not, of the format the schema declares for it.
    Formatted(Vec<&'static str>, &'static str),
    Shape(Value),
}

impl Member {
    fn emit(self) -> Value {
        let listed = |types: Vec<&str>| if types.len() == 1 { json!(types[0]) } else { json!(types) };
        match self {
            Member::Enum(values) => json!({ "enum": values }),
            Member::Types(types) => json!({ "type": listed(types) }),
            Member::Formatted(types, format) => json!({ "type": listed(types), "format": format }),
            Member::Shape(shape) => shape,
        }
    }
}

fn emit_array(a: &Arr) -> Value {
    let mut out = Map::new();
    out.insert("type".into(), json!("array"));
    if !a.prefix.is_empty() {
        out.insert("prefixItems".into(), Value::Array(a.prefix.iter().map(emit).collect()));
    }
    if !a.rest.is_any() {
        out.insert("items".into(), emit(&a.rest));
    }
    if a.min > 0 {
        out.insert("minItems".into(), json!(a.min));
    }
    Value::Object(out)
}

fn emit_object(o: &Obj) -> Value {
    let mut out = Map::new();
    out.insert("type".into(), json!("object"));
    if !o.props.is_empty() {
        out.insert("properties".into(), Value::Object(o.props.iter().map(|p| (p.name.clone(), emit(&p.ty))).collect()));
    }
    let required: Vec<Value> = o.props.iter().filter(|p| p.required).map(|p| json!(p.name)).collect();
    if !required.is_empty() {
        out.insert("required".into(), Value::Array(required));
    }
    out.insert("additionalProperties".into(), if o.rest.is_any() { json!(true) } else { emit(&o.rest) });
    Value::Object(out)
}

/// One step of a read of a JSON value: an operator's, a function's or a subscript's, each one call that
/// reads the value the step before it gave, as Postgres takes it (`jsonfuncs.c`), or a leg of a path of
/// MySQL's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JsonStep {
    /// `-> 'k'`, `->> 'k'`: an object's member at the key, and on anything else no value.
    Key(String),
    /// `-> 0`, `->> -1`: an array's element at the index, counted from the end where it is
    /// negative, and on anything else no value, but for a scalar of `jsonb`, which keeps it as the
    /// one element of an array (`JB_ROOT_IS_ARRAY`), so `0` and `-1` read it.
    Element(i32),
    /// `#> '{a,0}'`, `#>>`: one call that reads each text in turn, an object's member at it, or an
    /// array's element where it reads as an integer ([`Index`]), and a scalar gives no value.
    Path(Vec<String>),
    /// `json[b]_extract_path[_text]` and a subscript of `jsonb`, which read as `#>` does.
    Extract(Vec<String>),
    /// `[0]`, `[last]` in a path of MySQL's: an array's element, `last` being `-1`. MySQL reads any
    /// other value as an array of itself alone, so only a schema of arrays says what it gives.
    Cell(i32),
}

/// What a value a canonical schema ([`type_schema`]) admits holds after `steps`: the canonical
/// schema of the values found there, and whether one is found for certain, every step finding a
/// value. A step that finds none is answered with SQL NULL, so it narrows nothing but that
/// certainty. `jsonb` says the value is `jsonb`, whose objects hold a key once, as MySQL's do, and
/// not the text of `json`, which reads otherwise ([`JsonStep`], [`at_call`]). `as_written` says every
/// server reads the steps' keys as they are written; without it only objects are read, by an
/// operator's keys ([`JsonStep::Key`], [`JsonStep::Path`]). `None` where a reading is in doubt, and
/// where the schema holds anything but the canonical vocabulary.
pub fn at_steps(schema: &Value, steps: &[JsonStep], jsonb: bool, as_written: bool) -> Option<(Value, bool)> {
    let mut at = schema.clone();
    let mut found = true;
    for step in steps {
        let (next, certain) = match step {
            JsonStep::Key(key) => at_read(&at, &Read { key: Some(key), index: Index::No, itself: false })?,
            JsonStep::Path(keys) => at_call(&at, keys, jsonb, as_written)?,
            _ if !as_written => return None,
            JsonStep::Element(n) => at_read(&at, &Read { key: None, index: Index::At(*n), itself: jsonb && matches!(n, 0 | -1) })?,
            JsonStep::Extract(keys) => at_call(&at, keys, jsonb, true)?,
            JsonStep::Cell(n) if arrays_alone(&at) => at_read(&at, &Read { key: None, index: Index::At(*n), itself: false })?,
            JsonStep::Cell(_) => return None,
        };
        at = next;
        found &= certain;
    }
    Some((at, found))
}

/// Whether a canonical schema admits arrays and no other value.
fn arrays_alone(schema: &Value) -> bool {
    match (schema.get("anyOf"), schema.get("enum")) {
        (Some(Value::Array(members)), _) => members.iter().all(arrays_alone),
        (_, Some(Value::Array(values))) => values.iter().all(Value::is_array),
        _ => schema.get("type").is_some_and(|kind| kind == "array"),
    }
}

/// The strings a canonical schema keeps a value to, in an `enum` or a union of them, each once, and
/// whether it admits JSON's null beside them; `None` where it admits another value, or no string.
pub fn listed_strings(schema: &Value) -> Option<(Vec<String>, bool)> {
    fn collect(schema: &Value, strings: &mut Vec<String>, null: &mut bool) -> Option<()> {
        if let Some(members) = schema.get("anyOf").and_then(Value::as_array) {
            return members.iter().try_for_each(|m| collect(m, strings, null));
        }
        for value in schema.get("enum")?.as_array()? {
            match value {
                Value::String(s) if strings.contains(s) => {}
                Value::String(s) => strings.push(s.clone()),
                Value::Null => *null = true,
                _ => return None,
            }
        }
        Some(())
    }
    let (mut strings, mut null) = (Vec::new(), false);
    collect(schema, &mut strings, &mut null)?;
    (!strings.is_empty()).then_some((strings, null))
}

/// Whether a canonical schema admits strings, numbers, booleans and null alone.
pub fn is_scalar(schema: &Value) -> bool {
    let scalar = |ty: &Value| ty.as_str().is_some_and(|ty| !matches!(ty, "object" | "array"));
    match (schema.get("anyOf").and_then(Value::as_array), &schema["type"]) {
        (Some(members), _) => members.iter().all(is_scalar),
        (None, Value::Array(types)) => types.iter().all(scalar),
        (None, ty) => scalar(ty) || schema.get("enum").is_some(),
    }
}

/// One call of a [`JsonStep::Path`] or a [`JsonStep::Extract`]. `json` is read as text, the whole
/// path in one pass (`get_worker`), and in two ways that `jsonb`'s reading is not. Of a key an object
/// holds twice it takes the value of the last place the whole path matches, where the validator read
/// the last key's value alone: a later key must then find a value for certain for the one read to be
/// the one the validator read, unless the first finds none, since no key the validator did not read
/// is in the text either. And below the first key, the first array met at a depth counts a negative
/// index there from its own end, whichever array it is (`get_array_start`), so such an index is in
/// doubt, as every one is of a key not read as it is written.
fn at_call(schema: &Value, keys: &[String], jsonb: bool, as_written: bool) -> Option<(Value, bool)> {
    let mut at = schema.clone();
    let mut found = true;
    let mut later = true;
    let mut none = false;
    for (i, key) in keys.iter().enumerate() {
        let index = match Index::of(key) {
            Index::At(n) if n < 0 && i > 0 && !jsonb => Index::Doubt,
            _ if !as_written && Index::digits(key).is_some() => Index::Doubt,
            index => index,
        };
        let (next, certain) = at_read(&at, &Read { key: Some(key), index, itself: false })?;
        at = next;
        found &= certain;
        if i == 0 {
            none = at == Value::Bool(false);
        } else {
            later &= certain;
        }
    }
    if !jsonb && !later && !none {
        return Some((Value::Bool(true), false));
    }
    Some((at, found))
}

/// How Postgres reads a text of a path on an array (`strtoint`): leading space, a sign, then digits
/// and nothing after them, in `int4`'s range but for its least value, which reads no element.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Index {
    At(i32),
    /// No index: it reads no element.
    No,
    /// The text may read as an index or not: a locale may count a byte past ASCII as a space
    /// before the digits.
    Doubt,
}

impl Index {
    fn of(text: &str) -> Index {
        match Index::digits(text).map(str::parse::<i32>) {
            Some(Ok(i32::MIN) | Err(_)) => Index::No,
            Some(Ok(n)) => Index::At(n),
            None if Index::digits(text.trim_start_matches(|c: char| !c.is_ascii() || Index::space(c))).is_some() => Index::Doubt,
            None => Index::No,
        }
    }

    /// The sign and digits of a text that is nothing else after its leading space, in range or not.
    fn digits(text: &str) -> Option<&str> {
        let rest = text.trim_start_matches(Index::space);
        let digits = rest.strip_prefix(['+', '-']).unwrap_or(rest);
        (!digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())).then_some(rest)
    }

    fn space(c: char) -> bool {
        matches!(c, ' ' | '\t' | '\n' | '\x0b' | '\x0c' | '\r')
    }
}

/// What one step reads ([`at_steps`]): an object's member at `key`, an array's element at
/// `index`, and with `itself` a scalar, read as its own element.
struct Read<'a> {
    key: Option<&'a str>,
    index: Index,
    itself: bool,
}

/// One read of [`at_steps`] on a canonical schema.
fn at_read(schema: &Value, read: &Read) -> Option<(Value, bool)> {
    let map = match schema {
        Value::Bool(true) => return Some((Value::Bool(true), false)),
        Value::Bool(false) => return Some((Value::Bool(false), false)),
        Value::Object(map) if map.is_empty() => return Some((Value::Bool(true), false)),
        Value::Object(map) => map,
        _ => return None,
    };
    if let Some(Value::Array(members)) = map.get("anyOf") {
        let mut found = !members.is_empty();
        let mut values = Vec::new();
        for member in members {
            let (value, certain) = at_read(member, read)?;
            found &= certain;
            values.push(value);
        }
        return Some((any_of(values), found));
    }
    if map.contains_key("not") {
        return None;
    }
    if let Some(Value::Array(values)) = map.get("enum") {
        let mut found = !values.is_empty();
        let mut held: Vec<Value> = Vec::new();
        for value in values {
            let at = match value {
                Value::Object(fields) => read.key.and_then(|key| fields.get(key)),
                Value::Array(items) => match read.index {
                    Index::At(n) => element(items, n),
                    Index::No => None,
                    Index::Doubt => return None,
                },
                scalar => read.itself.then_some(scalar),
            };
            match at {
                Some(v) if !held.iter().any(|h| json_eq(h, v)) => held.push(v.clone()),
                Some(_) => {}
                None => found = false,
            }
        }
        return Some((if held.is_empty() { Value::Bool(false) } else { json!({ "enum": held }) }, found));
    }
    let kinds: Vec<&str> = match map.get("type") {
        Some(Value::String(t)) => vec![t.as_str()],
        Some(Value::Array(ts)) => ts.iter().filter_map(Value::as_str).collect(),
        _ => return Some((Value::Bool(true), false)),
    };
    let mut found = !kinds.is_empty();
    let mut values = Vec::new();
    let mut scalars = Vec::new();
    for kind in kinds {
        match kind {
            "object" => match read.key {
                Some(key) => {
                    let declared = map.get("properties").and_then(Value::as_object).and_then(|p| p.get(key));
                    values.push(declared.or_else(|| map.get("additionalProperties")).cloned().unwrap_or(Value::Bool(true)));
                    found &= map.get("required").and_then(Value::as_array).is_some_and(|r| r.iter().any(|k| k.as_str() == Some(key)));
                }
                None => found = false,
            },
            "array" => match read.index {
                Index::At(n) => {
                    let (value, certain) = at_index(map, n);
                    values.push(value);
                    found &= certain;
                }
                Index::No => found = false,
                Index::Doubt => return None,
            },
            scalar if read.itself => scalars.push(scalar),
            _ => found = false,
        }
    }
    if !scalars.is_empty() {
        let mut itself = json!({ "type": if let [one] = scalars.as_slice() { json!(one) } else { json!(scalars) } });
        if let Some(format) = map.get("format") {
            itself["format"] = format.clone();
        }
        values.push(itself);
    }
    Some((any_of(values), found))
}

/// An array's element at `index` ([`at_read`]): the type its `prefixItems` or `items` gives that
/// place, counted from the end where `index` is negative, over every length that `minItems` and
/// a closed `items` allow; there for certain where every array is that long.
fn at_index(map: &Map<String, Value>, index: i32) -> (Value, bool) {
    let prefix = map.get("prefixItems").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]);
    let rest = map.get("items").unwrap_or(&Value::Bool(true));
    let min = map.get("minItems").and_then(Value::as_u64).unwrap_or(0);
    let Ok(at) = usize::try_from(index) else {
        // `-back` reads the place `length - back`, of a length at least `minItems`, and at most
        // the prefix's where `items` is closed.
        let back = index.unsigned_abs() as usize;
        let closed = *rest == Value::Bool(false);
        let mut values: Vec<Value> = prefix.iter().enumerate().filter(|(i, _)| i + back >= min as usize && (!closed || i + back <= prefix.len())).map(|(_, ty)| ty.clone()).collect();
        values.push(rest.clone());
        return (any_of(values), min >= back as u64);
    };
    (prefix.get(at).unwrap_or(rest).clone(), (at as u64) < min)
}

/// The element of a literal array at `index`, counted from the end where it is negative.
fn element(items: &[Value], index: i32) -> Option<&Value> {
    let at = match usize::try_from(index) {
        Ok(at) => at,
        Err(_) => items.len().checked_sub(index.unsigned_abs() as usize)?,
    };
    items.get(at)
}

/// The canonical union of `members`: `true` when one admits anything, none of the `false` ones.
fn any_of(members: Vec<Value>) -> Value {
    let mut kept: Vec<Value> = Vec::new();
    for member in members {
        match member {
            Value::Bool(true) => return Value::Bool(true),
            Value::Object(ref m) if m.is_empty() => return Value::Bool(true),
            Value::Bool(false) => {}
            member if kept.contains(&member) => {}
            member => kept.push(member),
        }
    }
    match kept.len() {
        0 => Value::Bool(false),
        1 => kept.pop().unwrap_or(Value::Bool(false)),
        _ => json!({ "anyOf": kept }),
    }
}

/// The one schema that canonical schemas alike but for their formats are, with each format any of them
/// declares and the others don't gainsay: a format only says what a client gives, the JSON it is
/// written as being the same. `None` where they differ in anything else.
pub fn alike<'a>(schemas: impl IntoIterator<Item = &'a Value>) -> Option<Value> {
    /// Two maps of the same keys but for `apart`, each value `of` the two.
    fn zipped(a: &Map<String, Value>, b: &Map<String, Value>, apart: Option<&str>, of: impl Fn(&str, &Value, &Value) -> Option<Value>) -> Option<Map<String, Value>> {
        let named = |m: &Map<String, Value>| m.keys().filter(|key| Some(key.as_str()) != apart).count();
        if named(a) != named(b) {
            return None;
        }
        a.iter().filter(|(key, _)| Some(key.as_str()) != apart).map(|(key, v)| Some((key.clone(), of(key, v, b.get(key)?)?))).collect()
    }
    fn joint(a: &Value, b: &Value) -> Option<Value> {
        let (Value::Object(x), Value::Object(y)) = (a, b) else { return (a == b).then(|| a.clone()) };
        let mut out = zipped(x, y, Some("format"), |key, a, b| match (key, a, b) {
            // A key here is a value's own, whatever its name.
            ("properties" | "patternProperties", Value::Object(a), Value::Object(b)) => zipped(a, b, None, |_, a, b| joint(a, b)).map(Value::Object),
            ("anyOf" | "prefixItems", Value::Array(a), Value::Array(b)) if a.len() == b.len() => a.iter().zip(b).map(|(a, b)| joint(a, b)).collect(),
            ("items" | "additionalProperties" | "not", ..) => joint(a, b),
            _ => (a == b).then(|| a.clone()),
        })?;
        let format = match (x.get("format"), y.get("format")) {
            (Some(f), Some(g)) => (f == g).then_some(f),
            (f, g) => f.or(g),
        };
        out.extend(format.map(|f| ("format".to_string(), f.clone())));
        Some(Value::Object(out))
    }
    let mut schemas = schemas.into_iter();
    let first = schemas.next()?.clone();
    schemas.try_fold(first, |joined, schema| joint(&joined, schema))
}

/// Whether `value` is one of the values a canonical schema ([`type_schema`]) admits.
pub fn admits(schema: &Value, value: &Value) -> bool {
    let map = match schema {
        Value::Bool(b) => return *b,
        Value::Object(map) => map,
        _ => return true,
    };
    if let Some(Value::Array(members)) = map.get("anyOf") {
        return members.iter().any(|m| admits(m, value));
    }
    if let Some(Value::Array(values)) = map.get("enum") {
        return values.iter().any(|v| json_eq(v, value));
    }
    if let Some(n) = map.get("not") {
        return !admits(n, value);
    }
    let kinds: Vec<&str> = match map.get("type") {
        Some(Value::String(t)) => vec![t.as_str()],
        Some(Value::Array(ts)) => ts.iter().filter_map(Value::as_str).collect(),
        _ => return true,
    };
    kinds.iter().any(|kind| match (*kind, value) {
        ("null", Value::Null) | ("boolean", Value::Bool(_)) | ("string", Value::String(_)) | ("number", Value::Number(_)) => true,
        ("integer", Value::Number(n)) => is_integer(n),
        ("array", Value::Array(items)) => {
            let prefix = map.get("prefixItems").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]);
            let rest = map.get("items").unwrap_or(&Value::Bool(true));
            let min = map.get("minItems").and_then(Value::as_u64).unwrap_or(0);
            items.len() as u64 >= min && items.iter().enumerate().all(|(i, item)| admits(prefix.get(i).unwrap_or(rest), item))
        }
        ("object", Value::Object(fields)) => {
            let properties = map.get("properties").and_then(Value::as_object);
            let required = map.get("required").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]);
            let rest = map.get("additionalProperties").unwrap_or(&Value::Bool(true));
            required.iter().filter_map(Value::as_str).all(|k| fields.contains_key(k))
                && fields.iter().all(|(k, v)| admits(properties.and_then(|p| p.get(k)).unwrap_or(rest), v))
        }
        _ => false,
    })
}

/// JSON equality as JSON Schema's `enum` and `const` read it: numbers by value, objects by their
/// keys whatever their order.
fn json_eq(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => num_eq(x, y),
        (Value::Array(x), Value::Array(y)) => x.len() == y.len() && x.iter().zip(y).all(|(p, q)| json_eq(p, q)),
        (Value::Object(x), Value::Object(y)) => x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| json_eq(v, w))),
        _ => a == b,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A validator that applies the draft a schema names, and 2020-12 otherwise.
    const SPEC: Validator = Validator { fallback: &[Draft::Twenty], ref_siblings: true, ..BOON };
    const DRAFT4: Validator = Validator { fallback: &[Draft::Four], ..super::SPEC };
    const DRAFT7: Validator = Validator { fallback: &[Draft::Seven], ..super::SPEC };

    fn ty(schema: Value) -> Value {
        type_schema(&schema, &SPEC)
    }

    #[test]
    fn a_plain_object() {
        let schema = json!({"type": "object", "properties": {"name": {"type": "string"}, "age": {"type": ["integer", "null"]}}, "required": ["name"]});
        assert_eq!(ty(schema), json!({"type": "object", "properties": {"name": {"type": "string"}, "age": {"type": ["integer", "null"]}}, "required": ["name"], "additionalProperties": true}));
    }

    #[test]
    fn a_declared_format_is_kept_where_every_value_there_is_of_it() {
        let declared = |ty: Value, format: &str| json!({"type": ty, "format": format});
        let of = |ty: &str, format: &str| json!({"type": ty, "format": format});
        for format in ["date-time", "date-time-local", "date", "time-local", "duration"] {
            assert_eq!(ty(of("string", format)), declared(json!("string"), format));
        }
        assert_eq!(ty(json!({"type": ["integer", "null"], "format": "int64", "minimum": 0})), declared(json!(["integer", "null"]), "int64"));
        assert_eq!(ty(of("integer", "uint64")), declared(json!("integer"), "uint64"));
        // One no client has a type for, one of another JSON type, and one beside no type.
        for (kind, format) in [("string", "email"), ("string", "uuid"), ("string", "time"), ("string", "int64"), ("integer", "int32"), ("integer", "date"), ("number", "int64")] {
            assert_eq!(ty(of(kind, format)), json!({"type": kind}), "{format}");
        }
        assert_eq!(ty(json!({"format": "date-time"})), json!({}));
        // Beside another JSON type, which it says nothing of.
        assert_eq!(ty(json!({"type": ["string", "integer", "boolean", "null"], "format": "int64"})), json!({"anyOf": [{"type": "string"}, declared(json!("integer"), "int64"), {"type": ["boolean", "null"]}]}));
        // A union keeps it where each of its strings is of it, and values both schemas hold where either declares it.
        let (instant, text) = (of("string", "date-time"), json!({"type": "string"}));
        assert_eq!(ty(json!({"anyOf": [instant, {"type": "string", "format": "date-time", "minLength": 3}, {"type": "null"}]})), declared(json!(["string", "null"]), "date-time"));
        for other in [text.clone(), of("string", "date"), json!({"const": "never"})] {
            assert_eq!(ty(json!({"anyOf": [instant, other]})), text, "{other}");
        }
        assert_eq!(ty(json!({"allOf": [text, instant]})), declared(json!("string"), "date-time"));
        assert_eq!(ty(json!({"allOf": [of("string", "date"), instant]})), text);
        assert_eq!(ty(json!({"type": "string", "format": "date-time", "enum": ["a"]})), json!({"enum": ["a"]}));
        // An object whose value is of any text holds one whose value is of a format, and not the other way round.
        let object = |at: &Value| json!({"type": "object", "properties": {"at": at}, "required": ["at"], "additionalProperties": false});
        for members in [[&instant, &text], [&text, &instant]] {
            assert_eq!(ty(json!({"anyOf": members.map(object)})), object(&text));
        }
        assert_eq!(ty(json!({"anyOf": [object(&instant), object(&of("string", "date"))]}))["anyOf"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn a_read_keeps_the_format_of_what_it_reads() {
        let doc = ty(json!({"type": "object", "properties": {"id": {"type": "integer", "format": "int64"}, "at": {"type": ["string", "null"], "format": "date-time"}}, "required": ["id"]}));
        let id = json!({"type": "integer", "format": "int64"});
        assert_eq!(at_steps(&doc, &[JsonStep::Key("id".into())], true, true), Some((id.clone(), true)));
        // A scalar of jsonb reads as the one element of an array.
        assert_eq!(at_steps(&doc, &[JsonStep::Key("id".into()), JsonStep::Element(0)], true, true), Some((id, true)));
        assert_eq!(at_steps(&doc, &[JsonStep::Key("at".into())], true, true), Some((json!({"type": ["string", "null"], "format": "date-time"}), false)));
    }

    #[test]
    fn schemas_alike_but_for_their_formats_are_one_with_every_format() {
        let object = |at: Value, id: Value| ty(json!({"type": "object", "properties": {"at": at, "id": id}}));
        let (text, instant, date) = (json!({"type": "string"}), json!({"type": "string", "format": "date-time"}), json!({"type": "string", "format": "date"}));
        let (integer, int64) = (json!({"type": "integer"}), json!({"type": "integer", "format": "int64"}));
        let all = object(instant.clone(), int64.clone());
        for (a, b) in [(object(instant.clone(), integer.clone()), object(text.clone(), int64.clone())), (object(text.clone(), integer.clone()), all.clone()), (all.clone(), all.clone())] {
            assert_eq!(alike([&a, &b]), Some(all.clone()));
            assert_eq!(alike([&b, &a]), Some(all.clone()));
        }
        // Text of two formats is read by neither.
        assert_eq!(alike([&object(instant, int64.clone()), &object(date, int64)]), Some(object(text.clone(), json!({"type": "integer", "format": "int64"}))));
        // A key named `format` is a value like any other.
        let named = |v: &Value| ty(json!({"type": "object", "properties": {"format": v}}));
        assert_eq!(alike([&named(&integer), &named(&text)]), None);
        for (a, b) in [(ty(text.clone()), ty(integer.clone())), (object(text.clone(), integer.clone()), ty(json!({"type": "object", "properties": {"at": text}}))), (json!({"enum": ["a"]}), json!({"enum": ["a", "b"]}))] {
            assert_eq!(alike([&a, &b]), None);
        }
    }

    #[test]
    fn a_64_bit_integer_stays_apart_from_the_other_numbers_beside_it() {
        let (number, integer) = (json!({"type": "number"}), json!({"type": "integer"}));
        let (int64, uint64) = (json!({"type": "integer", "format": "int64"}), json!({"type": "integer", "format": "uint64"}));
        for (members, apart) in [([&number, &int64], [&number, &int64]), ([&int64, &integer], [&integer, &int64]), ([&uint64, &int64], [&int64, &uint64])] {
            assert_eq!(ty(json!({"anyOf": members})), json!({"anyOf": apart}));
        }
        assert_eq!(ty(json!({"anyOf": [int64, integer, number]})), json!({"anyOf": [number, int64]}));
        // A listed number is one of them where it is of their format.
        assert_eq!(ty(json!({"anyOf": [int64, {"enum": [-1, 2.0]}]})), int64);
        assert_eq!(ty(json!({"anyOf": [uint64, {"const": -1}]})), json!({"anyOf": [integer, uint64]}));
        assert_eq!(ty(json!({"anyOf": [int64, {"const": 0.5}]})), json!({"anyOf": [number, int64]}));
        // So is an object of one from an object of the other, and a list.
        let object = |v: &Value| json!({"type": "object", "properties": {"v": v}, "required": ["v"], "additionalProperties": false});
        let list = |v: &Value| json!({"type": "array", "items": v});
        for of in [&object as &dyn Fn(&Value) -> Value, &list] {
            assert_eq!(ty(json!({"anyOf": [of(&number), of(&int64)]})), json!({"anyOf": [of(&number), of(&int64)]}));
        }
        // Values both schemas hold are of the format, and any JSON beside one is any JSON.
        assert_eq!(ty(json!({"allOf": [{"anyOf": [number, int64]}, integer]})), json!({"anyOf": [integer, int64]}));
        assert_eq!(ty(json!({"anyOf": [int64, {}]})), json!({}));
    }

    #[test]
    fn a_closed_object_and_a_map() {
        assert_eq!(
            ty(json!({"type": "object", "properties": {"a": {"const": 1}}, "additionalProperties": false})),
            json!({"type": "object", "properties": {"a": {"enum": [1]}}, "additionalProperties": false})
        );
        assert_eq!(ty(json!({"type": "object", "additionalProperties": {"type": "string"}})), json!({"type": "object", "additionalProperties": {"type": "string"}}));
        // A pattern's keys are not additional ones: they may hold what the pattern admits.
        assert_eq!(
            ty(json!({"type": "object", "patternProperties": {"^x": {"type": "string"}}, "additionalProperties": false})),
            json!({"type": "object", "additionalProperties": {"type": "string"}})
        );
    }

    #[test]
    fn keywords_apply_to_their_own_type_only() {
        // `required` with no `type` says nothing of a string.
        assert_eq!(
            ty(json!({"required": ["a"]})),
            json!({"anyOf": [{"type": ["string", "number", "boolean", "array"]}, {"type": "object", "properties": {"a": {}}, "required": ["a"], "additionalProperties": true}, {"type": "null"}]})
        );
        assert_eq!(ty(json!({"minLength": 2, "pattern": "^a", "format": "email"})), json!({}));
    }

    #[test]
    fn enums_and_types_intersect() {
        assert_eq!(ty(json!({"type": "string", "enum": ["a", 1, "b", null]})), json!({"enum": ["a", "b"]}));
        assert_eq!(ty(json!({"enum": ["a", 1, null, true]})), json!({"enum": ["a", 1, true, null]}));
        assert_eq!(ty(json!({"type": "integer", "enum": [1.0, 1.5]})), json!({"enum": [1.0]}));
        assert_eq!(ty(json!({"enum": [{"a": 1}, [1, "x"]]})), json!({"anyOf": [
            {"type": "array", "prefixItems": [{"enum": [1]}, {"enum": ["x"]}], "items": false, "minItems": 2},
            {"type": "object", "properties": {"a": {"enum": [1]}}, "required": ["a"], "additionalProperties": false}
        ]}));
    }

    #[test]
    fn unions_and_intersections() {
        let tagged = json!({"oneOf": [
            {"type": "object", "properties": {"kind": {"const": "a"}, "x": {"type": "number"}}, "required": ["kind", "x"]},
            {"type": "object", "properties": {"kind": {"const": "b"}}, "required": ["kind"]}
        ]});
        assert_eq!(
            ty(tagged),
            json!({"anyOf": [
                {"type": "object", "properties": {"kind": {"enum": ["a"]}, "x": {"type": "number"}}, "required": ["kind", "x"], "additionalProperties": true},
                {"type": "object", "properties": {"kind": {"enum": ["b"]}}, "required": ["kind"], "additionalProperties": true}
            ]})
        );
        // allOf merges objects; a key one member closes off and another requires leaves nothing.
        assert_eq!(
            ty(json!({"allOf": [{"type": "object", "properties": {"a": {"type": "string"}}}, {"required": ["a"], "properties": {"b": {"type": "integer"}}}]})),
            json!({"type": "object", "properties": {"a": {"type": "string"}, "b": {"type": "integer"}}, "required": ["a"], "additionalProperties": true})
        );
        assert_eq!(ty(json!({"allOf": [{"type": "object", "additionalProperties": false}, {"type": "object", "required": ["a"]}]})), json!(false));
        assert_eq!(ty(json!({"allOf": [{"type": "string"}, {"type": "number"}]})), json!(false));
    }

    #[test]
    fn a_union_leaves_out_what_another_member_holds() {
        // Draft 4 reads no `const`, so its reading holds the others'.
        let boon = type_schema_any(&json!({"type": "object", "properties": {"k": {"const": "x"}}, "required": ["k"]}), &[&BOON]);
        assert_eq!(boon, json!({"type": "object", "properties": {"k": {}}, "required": ["k"], "additionalProperties": true}));
        // The empty array is a tuple of two optional elements too.
        let pairs = json!({"$schema": "https://json-schema.org/draft/2020-12/schema", "type": "array", "prefixItems": [{"type": "string"}, {"type": "integer"}], "items": false});
        assert_eq!(type_schema_any(&pairs, PG_JSONSCHEMA), json!({"type": "array", "prefixItems": [{"type": "string"}, {"type": "integer"}], "items": false}));
        assert_eq!(ty(json!({"anyOf": [{"enum": ["a"]}, {"type": "string"}, {"enum": [1]}, {"type": "integer"}]})), json!({"type": ["string", "integer"]}));
    }

    #[test]
    fn unions_list_literals_scalars_arrays_objects_then_null() {
        let wh = json!({"type": "object", "properties": {"w": {"type": "integer"}}, "required": ["w"], "additionalProperties": false});
        assert_eq!(ty(json!({"anyOf": [wh.clone(), {"const": "auto"}]})), json!({"anyOf": [{"enum": ["auto"]}, wh.clone()]}));
        assert_eq!(ty(json!({"anyOf": [{"type": "array", "items": {"type": "string"}}, {"type": "string"}]})), json!({"anyOf": [{"type": "string"}, {"type": "array", "items": {"type": "string"}}]}));
        // A null follows a shape on its own, and joins a list before it.
        assert_eq!(ty(json!({"anyOf": [wh.clone(), {"enum": ["auto", null]}]})), json!({"anyOf": [{"enum": ["auto"]}, wh.clone(), {"type": "null"}]}));
        assert_eq!(ty(json!({"enum": ["auto", null]})), json!({"enum": ["auto", null]}));
        assert_eq!(ty(json!({"anyOf": [{"enum": ["auto"]}, {"type": ["integer", "null"]}]})), json!({"anyOf": [{"enum": ["auto"]}, {"type": ["integer", "null"]}]}));
    }

    #[test]
    fn not_removes_whole_types_only() {
        assert_eq!(ty(json!({"not": {"type": "null"}})), json!({"type": ["string", "number", "boolean", "array", "object"]}));
        // `not` of a string of length 3 or more leaves short strings: nothing is removed.
        assert_eq!(ty(json!({"type": "string", "not": {"type": "string", "minLength": 3}})), json!({"type": "string"}));
        assert_eq!(ty(json!({"not": {}})), json!(false));
    }

    #[test]
    fn conditionals() {
        // A condition on whole types splits exactly.
        assert_eq!(ty(json!({"if": {"type": "string"}, "then": {"enum": ["a"]}, "else": {"type": "null"}})), json!({"enum": ["a", null]}));
        // Any other condition: one branch or the other.
        assert_eq!(ty(json!({"if": {"minLength": 2}, "then": {"type": "string"}, "else": {"type": "integer"}})), json!({"type": ["string", "integer"]}));
        assert_eq!(ty(json!({"if": {"minLength": 2}, "then": {"type": "string"}})), json!({}));
        // Draft 4 has no conditionals.
        assert_eq!(type_schema(&json!({"if": {"type": "string"}, "then": false, "else": false}), &DRAFT4), json!({}));
    }

    #[test]
    fn arrays_and_tuples_by_draft() {
        let tuple = json!({"items": [{"type": "string"}, {"type": "integer"}], "additionalItems": false, "minItems": 1});
        assert_eq!(
            type_schema(&tuple, &DRAFT7),
            json!({"anyOf": [{"type": ["string", "number", "boolean"]}, {"type": "array", "prefixItems": [{"type": "string"}, {"type": "integer"}], "items": false, "minItems": 1}, {"type": ["object", "null"]}]})
        );
        // In 2020-12 a list under `items` is no keyword of the draft, and `prefixItems` is.
        assert_eq!(ty(json!({"type": "array", "items": [{"type": "string"}]})), json!({"type": "array"}));
        assert_eq!(
            ty(json!({"type": "array", "prefixItems": [{"type": "string"}], "items": {"type": "number"}})),
            json!({"type": "array", "prefixItems": [{"type": "string"}], "items": {"type": "number"}})
        );
        assert_eq!(ty(json!({"type": "array", "items": {"type": "string"}, "maxItems": 0})), json!({"type": "array", "items": false}));
        assert_eq!(ty(json!({"type": "array", "items": false, "minItems": 1})), json!(false));
    }

    #[test]
    fn references() {
        let schema = json!({"$defs": {"s": {"type": "string"}}, "type": "object", "properties": {"a": {"$ref": "#/$defs/s"}}});
        assert_eq!(ty(schema), json!({"type": "object", "properties": {"a": {"type": "string"}}, "additionalProperties": true}));
        // Recursion is cut to any value where it comes back.
        let tree = json!({"type": "object", "properties": {"children": {"type": "array", "items": {"$ref": "#"}}}});
        assert_eq!(
            ty(tree),
            json!({"type": "object", "properties": {"children": {"type": "array", "items": {"type": "object", "properties": {"children": {"type": "array"}}, "additionalProperties": true}}}, "additionalProperties": true})
        );
        // Through draft 7 the keywords beside a reference are ignored; later they apply.
        let beside = json!({"definitions": {"i": {"type": ["integer", "string"]}}, "$ref": "#/definitions/i", "type": "string"});
        assert_eq!(type_schema(&beside, &DRAFT7), json!({"type": ["string", "integer"]}));
        assert_eq!(ty(beside), json!({"type": "string"}));
        // An anchor, an embedded identifier, and what does not resolve.
        assert_eq!(ty(json!({"$defs": {"s": {"$anchor": "S", "type": "string"}}, "$ref": "#S"})), json!({"type": "string"}));
        assert_eq!(ty(json!({"$defs": {"s": {"$id": "http://x.test/s", "type": "string"}}, "$ref": "http://x.test/s"})), json!({"type": "string"}));
        assert_eq!(ty(json!({"$id": "http://x.test/root", "$defs": {"s": {"$id": "s", "type": "string"}}, "$ref": "s"})), json!({"type": "string"}));
        assert_eq!(ty(json!({"$ref": "http://127.0.0.1:9/nothing.json"})), json!({}));
        assert_eq!(ty(json!({"$ref": "#/definitions/nope"})), json!({}));
        // A pointer inside another resource resolves against that resource.
        let nested = json!({"$defs": {"r": {"$id": "http://x.test/r", "$defs": {"t": {"type": "integer"}}, "$ref": "#/$defs/t"}}, "properties": {"a": {"$ref": "http://x.test/r"}}, "type": "object"});
        assert_eq!(ty(nested), json!({"type": "object", "properties": {"a": {"type": "integer"}}, "additionalProperties": true}));
    }

    #[test]
    fn drafts_by_schema_keyword() {
        let named = |uri: &str| json!({"$schema": uri, "const": "a"});
        // Draft 4 has no `const`; draft 6 does.
        assert_eq!(type_schema(&named("http://json-schema.org/draft-04/schema#"), &SPEC), json!({}));
        assert_eq!(type_schema(&named("http://json-schema.org/draft-06/schema#"), &SPEC), json!({"enum": ["a"]}));
        // A spelling the validator may not recognize reads both ways: as the draft it names, and
        // as the fallback.
        let loose = Validator { known: &[("http://json-schema.org/draft-04/schema#", Draft::Four)], fallback: &[Draft::Seven], ..super::SPEC };
        assert_eq!(loose.drafts(&json!({"$schema": "https://json-schema.org/draft-04/schema"})), vec![Draft::Seven, Draft::Four]);
        assert_eq!(type_schema(&named("https://json-schema.org/draft-04/schema"), &loose), json!({}));
        assert_eq!(loose.drafts(&json!({"$schema": "http://example.com/meta"})), vec![Draft::Seven]);
    }

    #[test]
    fn boolean_schemas_by_draft() {
        assert_eq!(ty(json!({"type": "object", "properties": {"a": false}})), json!({"type": "object", "properties": {"a": false}, "additionalProperties": true}));
        // Draft 4 reads no boolean schema: the key may hold anything, so this is any object.
        assert_eq!(type_schema(&json!({"type": "object", "properties": {"a": false}}), &DRAFT4), json!({"type": "object"}));
        // Except as the value of `additionalProperties` and `additionalItems`, which draft 4 takes.
        assert_eq!(type_schema(&json!({"type": "object", "additionalProperties": false}), &DRAFT4), json!({"type": "object", "additionalProperties": false}));
        assert_eq!(
            type_schema(&json!({"type": "array", "items": [{"type": "string"}], "additionalItems": false}), &DRAFT4),
            json!({"type": "array", "prefixItems": [{"type": "string"}], "items": false})
        );
    }

    #[test]
    fn what_rapidjson_leaves_unresolved_admits_anything() {
        let mysql = MYSQL;
        assert_eq!(type_schema(&json!({"$defs": {"s": {"type": "string"}}, "$ref": "#/$defs/s"}), &mysql), json!({}));
        assert_eq!(type_schema(&json!({"definitions": {"s": {"type": "string"}}, "$ref": "#/definitions/s"}), &mysql), json!({"type": "string"}));
        assert_eq!(type_schema(&json!({"openapi": "3.0.0", "type": "string", "nullable": true}), &mysql), json!({}));
        assert_eq!(type_schema(&json!({"openapi": "3.0.0", "$schema": "http://json-schema.org/draft-04/schema#", "type": "string"}), &mysql), json!({"type": "string"}));
        assert_eq!(type_schema(&json!({"$ref": 1, "type": "string"}), &mysql), json!({}));
    }

    #[test]
    fn what_a_canonical_schema_admits() {
        let schema = ty(json!({"type": "object", "properties": {"a": {"type": "string"}, "t": {"prefixItems": [{"type": "integer"}], "items": false, "type": "array"}}, "required": ["a"], "additionalProperties": {"type": "boolean"}}));
        assert!(admits(&schema, &json!({"a": "x"})));
        assert!(admits(&schema, &json!({"a": "x", "t": [1.0], "z": true})));
        assert!(admits(&schema, &json!({"a": "x", "t": []})));
        assert!(!admits(&schema, &json!({"a": "x", "t": [1, 2]})));
        assert!(!admits(&schema, &json!({"a": "x", "z": 1})));
        assert!(!admits(&schema, &json!({"t": [1]})));
        assert!(!admits(&schema, &json!(null)));
        assert!(admits(&json!({"enum": [1, {"a": [2]}]}), &json!({"a": [2.0]})));
        assert!(!admits(&json!(false), &json!(null)));
    }

    #[test]
    fn uris_resolve_by_rfc_3986() {
        assert_eq!(resolve("http://a/b/c/d;p?q", "g").as_deref(), Some("http://a/b/c/g"));
        assert_eq!(resolve("http://a/b/c/d;p?q", "../g").as_deref(), Some("http://a/b/g"));
        assert_eq!(resolve("http://a/b/c/d;p?q", "#s").as_deref(), Some("http://a/b/c/d;p?q#s"));
        assert_eq!(resolve("http://a/b/c/d;p?q", "//g").as_deref(), Some("http://g"));
        assert_eq!(resolve("http://a/b/c/d;p?q", "/./g").as_deref(), Some("http://a/g"));
        assert_eq!(resolve(DEFAULT_BASE, "#/$defs/a").as_deref(), Some("reylo:///schema.json#/$defs/a"));
        assert_eq!(resolve("relative", "g"), None);
    }

    #[test]
    fn a_path_of_keys_reads_the_object_at_each_step() {
        let doc = type_schema(
            &json!({
                "type": "object",
                "properties": {
                    "name": {"type": "string"},
                    "size": {"type": ["integer", "null"]},
                    "owner": {"type": "object", "properties": {"id": {"type": "integer"}}, "required": ["id"]},
                    "meta": {"type": ["object", "null"], "properties": {"note": {"type": "string"}}, "required": ["note"]},
                    "tags": {"type": "array", "items": {"type": "string"}}
                },
                "required": ["name", "size", "owner"],
                "additionalProperties": {"type": "boolean"}
            }),
            &SPEC,
        );
        let keys = |path: &[&str]| path.iter().map(|k| JsonStep::Key(k.to_string())).collect::<Vec<_>>();
        let at = |path: &[&str]| at_steps(&doc, &keys(path), true, true);
        // A required key of an object, and one below it: there for certain.
        assert_eq!(at(&["name"]), Some((json!({"type": "string"}), true)));
        assert_eq!(at(&["owner", "id"]), Some((json!({"type": "integer"}), true)));
        // A JSON null is a value the key holds.
        assert_eq!(at(&["size"]), Some((json!({"type": ["integer", "null"]}), true)));
        // A key left optional, one under a value that may be null, and one no property names.
        assert_eq!(at(&["tags"]), Some((json!({"type": "array", "items": {"type": "string"}}), false)));
        assert_eq!(at(&["meta", "note"]), Some((json!({"type": "string"}), false)));
        assert_eq!(at(&["other"]), Some((json!({"type": "boolean"}), false)));
        // A key on a string or an array finds nothing, a digit's included: `->` reads no element.
        assert_eq!(at(&["name", "x"]), Some((json!(false), false)));
        assert_eq!(at(&["tags", "0"]), Some((json!(false), false)));
        assert_eq!(at(&[]), Some((doc.clone(), true)));
        // A union reads each member; an enum of objects, the values each holds.
        let union = json!({"anyOf": [{"type": "object", "properties": {"t": {"enum": ["a"]}}, "required": ["t"], "additionalProperties": false}, {"type": "object", "properties": {"t": {"enum": ["b"]}}, "required": ["t"], "additionalProperties": false}]});
        assert_eq!(at_steps(&union, &keys(&["t"]), true, true), Some((json!({"anyOf": [{"enum": ["a"]}, {"enum": ["b"]}]}), true)));
        assert_eq!(at_steps(&union, &keys(&["u"]), true, true), Some((json!(false), false)));
        assert_eq!(at_steps(&json!({"enum": [{"k": 1}, {"k": 1}, {"j": 2}]}), &keys(&["k"]), true, true), Some((json!({"enum": [1]}), false)));
        assert_eq!(at_steps(&json!(true), &keys(&["k"]), true, true), Some((json!(true), false)));
        assert_eq!(at_steps(&json!({"not": {"type": "string"}}), &keys(&["k"]), true, true), None);
        // Keys that may not be read as they are written read an object's members all the same, one
        // by one or as a path; one whose digits may read an array's element, in range or not, and a
        // step of any other kind read nothing.
        let path = |path: &[&str]| JsonStep::Path(path.iter().map(|k| k.to_string()).collect());
        for read in [&["name"][..], &["owner", "id"], &["size"], &["meta", "note"], &["name", "0"], &["tags", "1 "], &["tags", "é"]] {
            assert_eq!(at_steps(&doc, &keys(read), true, false), at(read), "{read:?}");
            assert_eq!(at_steps(&doc, &[path(read)], true, false), at(read), "{read:?}");
        }
        assert_eq!(at_steps(&doc, &keys(&["tags", "0"]), true, false), Some((json!(false), false)));
        for key in ["0", "-1", "+0", " 1", "\t-2", "99999999999"] {
            assert_eq!(at_steps(&doc, &[path(&["tags", key])], true, false), None, "{key:?}");
        }
        assert_eq!(at_steps(&doc, &[JsonStep::Key("tags".into()), JsonStep::Element(0)], true, false), None);
        assert_eq!(at_steps(&doc, &[JsonStep::Extract(vec!["name".into()])], true, false), None);
    }

    #[test]
    fn a_name_mysqls_validator_finds_listed_holds_any_value() {
        let mysql = |schema: Value| type_schema(&schema, &MYSQL);
        let closed = json!({"type": "object", "properties": {"name": {"type": "string"}}, "required": ["name", "email"], "additionalProperties": false});
        assert_eq!(mysql(closed.clone()), json!({"type": "object", "properties": {"name": {"type": "string"}, "email": {}}, "required": ["name", "email"], "additionalProperties": false}));
        // As the specification says, `additionalProperties` refuses it, so no object has both.
        assert_eq!(type_schema(&closed, &SPEC), json!(false));
        let needs = json!({"type": "object", "properties": {"card": {"type": "string"}}, "dependencies": {"card": ["zip"], "note": {}}, "additionalProperties": false});
        assert_eq!(mysql(needs), json!({"type": "object", "properties": {"card": {"type": "string"}, "zip": {}, "note": {}}, "additionalProperties": false}));
    }

    #[test]
    fn an_index_of_mysqls_reads_only_what_the_schema_says_is_an_array() {
        let list = json!({"type": "array", "items": {"type": "integer"}, "minItems": 1});
        let read = |value: Value, n: i32| at_steps(&ty(value), &[JsonStep::Cell(n)], true, true);
        assert_eq!(read(list.clone(), 0), Some((json!({"type": "integer"}), true)));
        assert_eq!(read(list.clone(), -1), Some((json!({"type": "integer"}), true)));
        assert_eq!(read(list.clone(), 1), Some((json!({"type": "integer"}), false)));
        assert_eq!(read(json!({"anyOf": [list, {"type": "array", "items": {"type": "string"}}]}), 0), Some((json!({"anyOf": [{"type": "integer"}, {"type": "string"}]}), false)));
        assert_eq!(read(json!({"enum": [["a", 1], ["b"]]}), 0), Some((json!({"anyOf": [{"enum": ["a"]}, {"enum": ["b"]}]}), true)));
        // `$[0]` of any other value is that value.
        for other in [json!({}), json!({"type": "object"}), json!({"type": ["array", "null"]}), json!({"enum": [["a"], "a"]}), json!({"type": "string"}), json!({"items": {"type": "string"}})] {
            assert_eq!(read(other.clone(), 0), None, "{other}");
        }
    }

    #[test]
    fn canonical_schemas_meet_in_the_values_each_admits() {
        let open = ty(json!({"type": "object", "properties": {"status": {"enum": ["open", "shipped"]}, "n": {"type": "integer"}}, "required": ["status"]}));
        let kept = ty(json!({"type": "object", "properties": {"status": {"enum": ["open"]}, "at": {"type": "string", "format": "date-time"}}, "required": ["at"]}));
        assert_eq!(meet([&open, &kept]), ty(json!({"allOf": [open, kept]})));
        // One alone is itself, whatever draft it was written under, and none is any JSON.
        for alone in [&open, &kept, &ty(json!({"type": "array", "prefixItems": [{"type": "integer", "format": "int64"}], "items": false})), &ty(json!({"not": {"type": "string"}}))] {
            assert_eq!(meet([alone]), *alone);
        }
        assert_eq!(meet([]), json!({}));
        assert_eq!(meet([&open, &ty(json!({"type": "array"}))]), json!(false));
        // JSON's null alone is taken out, and nothing else is changed.
        assert_eq!(non_null(&open), open);
        assert_eq!(non_null(&ty(json!({"type": ["object", "null"], "properties": {"a": {"type": ["integer", "null"]}}}))), ty(json!({"type": "object", "properties": {"a": {"type": ["integer", "null"]}}})));
        assert_eq!(non_null(&ty(json!({"enum": ["a", 1, null]}))), ty(json!({"enum": ["a", 1]})));
    }

    #[test]
    fn an_index_reads_an_array_at_every_length_it_may_have() {
        let doc = type_schema(
            &json!({
                "type": "object",
                "properties": {
                    "data": {"type": "array", "items": {"type": "object", "properties": {"kind": {"enum": ["open", "closed"]}}, "required": ["kind"]}, "minItems": 1},
                    "pair": {"type": "array", "prefixItems": [{"type": "string"}, {"type": "integer"}, {"type": "boolean"}], "items": false, "minItems": 2},
                    "tuple": {"type": "array", "prefixItems": [{"type": "integer"}, {"enum": ["a"]}], "items": {"type": "string"}, "minItems": 1},
                    "states": {"enum": [["open", 1], ["closed"]]},
                    "dict": {"type": "object", "properties": {"0": {"type": "integer"}, "-1": {"type": "boolean"}}, "required": ["0"], "additionalProperties": false},
                    "name": {"type": "string"},
                    "note": {"type": ["string", "null"]}
                },
                "required": ["data", "pair", "tuple", "states", "dict", "name", "note"],
                "additionalProperties": false
            }),
            &SPEC,
        );
        let kind = json!({"enum": ["open", "closed"]});
        let element = |key: &str, n: i32| at_steps(&doc, &[JsonStep::Key(key.into()), JsonStep::Element(n)], true, true);
        let path = |keys: &[&str], jsonb: bool| at_steps(&doc, &[JsonStep::Path(keys.iter().map(|k| k.to_string()).collect())], jsonb, true);
        // `minItems` holds the first element, and the last, for certain; a later one may be missing.
        assert_eq!(path(&["data", "0", "kind"], true), Some((kind.clone(), true)));
        assert_eq!(path(&["data", "-1", "kind"], true), Some((kind.clone(), true)));
        assert_eq!(path(&["data", "1", "kind"], true), Some((kind.clone(), false)));
        // A tuple's places, closed or not, from either end: `-1` of `pair` is the integer or the
        // boolean, as it holds two or three, and of `tuple` any place but its first.
        assert_eq!(element("pair", 1), Some((json!({"type": "integer"}), true)));
        assert_eq!(element("pair", 3), Some((json!(false), false)));
        assert_eq!(element("pair", -1), Some((json!({"anyOf": [{"type": "integer"}, {"type": "boolean"}]}), true)));
        assert_eq!(element("pair", -2), Some((json!({"anyOf": [{"type": "string"}, {"type": "integer"}]}), true)));
        assert_eq!(element("pair", -3), Some((json!({"type": "string"}), false)));
        assert_eq!(element("pair", -4), Some((json!(false), false)));
        assert_eq!(element("tuple", 0), Some((json!({"type": "integer"}), true)));
        assert_eq!(element("tuple", 5), Some((json!({"type": "string"}), false)));
        assert_eq!(element("tuple", -1), Some((json!({"anyOf": [{"type": "integer"}, {"enum": ["a"]}, {"type": "string"}]}), true)));
        assert_eq!(element("tuple", -2), Some((json!({"anyOf": [{"type": "integer"}, {"enum": ["a"]}, {"type": "string"}]}), false)));
        // An enum of arrays, which the canonical schema writes as tuples, element by element.
        assert_eq!(element("states", 0), Some((json!({"anyOf": [{"enum": ["open"]}, {"enum": ["closed"]}]}), true)));
        assert_eq!(element("states", 1), Some((json!({"enum": [1]}), false)));
        assert_eq!(element("states", -1), Some((json!({"anyOf": [{"enum": [1]}, {"enum": ["closed"]}]}), true)));
        let literal = json!({"enum": [["open", 1], ["closed"]]});
        assert_eq!(at_steps(&literal, &[JsonStep::Element(-1)], true, true), Some((json!({"enum": [1, "closed"]}), true)));
        assert_eq!(at_steps(&literal, &[JsonStep::Element(1)], true, true), Some((json!({"enum": [1]}), false)));
        assert_eq!(at_steps(&literal, &[JsonStep::Path(vec!["\u{a0}0".into()])], true, true), None);
        // A text reads an object's key as it is, and an array's element as `strtoint` reads it;
        // an integer `->` reads no object's key.
        assert_eq!(path(&["dict", "0"], true), Some((json!({"type": "integer"}), true)));
        assert_eq!(path(&["dict", "-1"], true), Some((json!({"type": "boolean"}), false)));
        assert_eq!(element("dict", 0), Some((json!(false), false)));
        for key in [" 1", "+1", "01", "\t+001"] {
            assert_eq!(path(&["pair", key], true), Some((json!({"type": "integer"}), true)), "{key:?}");
        }
        for key in ["1 ", "0x1", "1.0", "", "-", "2147483648", "-2147483648", "a"] {
            assert_eq!(path(&["pair", key], true), Some((json!(false), false)), "{key:?}");
        }
        // Past the scanner's spaces, a character outside ASCII may be a locale's space.
        assert_eq!(path(&["pair", "\u{a0}1"], true), None);
        assert_eq!(path(&["dict", "\u{a0}1"], true), Some((json!(false), false)));
        // A scalar finds nothing at a path or a key, but `jsonb` keeps one as the one element of
        // an array, which `-> 0` and `-> -1` read; `json` does not.
        assert_eq!(path(&["name", "0"], true), Some((json!(false), false)));
        assert_eq!(element("name", 0), Some((json!({"type": "string"}), true)));
        assert_eq!(element("note", -1), Some((json!({"type": ["string", "null"]}), true)));
        assert_eq!(element("name", 1), Some((json!(false), false)));
        assert_eq!(at_steps(&doc, &[JsonStep::Key("name".into()), JsonStep::Element(0)], false, true), Some((json!(false), false)));
        assert_eq!(at_steps(&json!({"enum": ["a", 1]}), &[JsonStep::Element(-1)], true, true), Some((json!({"enum": ["a", 1]}), true)));
    }

    #[test]
    fn a_path_of_json_holds_only_to_what_the_validator_read() {
        let doc = type_schema(
            &json!({
                "type": "object",
                "properties": {
                    "a": {"type": "object", "properties": {"b": {"type": "integer"}, "c": {"type": "integer"}}, "required": ["c"], "additionalProperties": false},
                    "rows": {"type": "array", "items": {"type": "array", "items": {"type": "integer"}, "minItems": 1}, "minItems": 1},
                    "name": {"type": "string"}
                },
                "required": ["a", "rows", "name"],
                "additionalProperties": false
            }),
            &SPEC,
        );
        let path = |keys: &[&str], jsonb: bool| at_steps(&doc, &[JsonStep::Path(keys.iter().map(|k| k.to_string()).collect())], jsonb, true);
        // `{"a": {"b": "x"}, "a": {"c": 1}}` holds `a.b` in the text, which the validator never
        // read: a later key it may not hold reads anything, a key it holds for certain its own.
        assert_eq!(path(&["a", "b"], true), Some((json!({"type": "integer"}), false)));
        assert_eq!(path(&["a", "b"], false), Some((json!(true), false)));
        assert_eq!(path(&["a", "c"], false), Some((json!({"type": "integer"}), true)));
        assert_eq!(path(&["name", "x"], false), Some((json!(true), false)));
        // A first key the validator holds no value at is not in the text either.
        assert_eq!(path(&["z", "x"], false), Some((json!(false), false)));
        // One step after another reads the value the one before gave, which the validator read.
        assert_eq!(at_steps(&doc, &[JsonStep::Key("a".into()), JsonStep::Path(vec!["b".into()])], false, true), Some((json!({"type": "integer"}), false)));
        // Below the first key, `json` counts a negative index from another array's end.
        assert_eq!(path(&["rows", "0", "-1"], true), Some((json!({"type": "integer"}), true)));
        assert_eq!(path(&["rows", "0", "-1"], false), None);
        assert_eq!(path(&["rows", "-1"], true), Some((json!({"type": "array", "items": {"type": "integer"}, "minItems": 1}), true)));
        assert_eq!(path(&["rows", "-1"], false), None);
        assert_eq!(path(&["-1"], false), Some((json!(false), false)));
        assert_eq!(at_steps(&doc, &[JsonStep::Path(vec!["rows".into(), "0".into()]), JsonStep::Path(vec!["-1".into()])], false, true), Some((json!({"type": "integer"}), true)));
    }

    #[test]
    fn a_scalar_schema_admits_no_object_and_no_array() {
        for scalar in [json!({"type": "string"}), json!({"type": ["integer", "null"]}), json!({"enum": ["a", 1, null]}), json!({"anyOf": [{"enum": ["a"]}, {"type": ["number", "null"]}]})] {
            assert!(is_scalar(&scalar), "{scalar}");
        }
        for other in [json!({}), json!({"type": ["string", "object"]}), json!({"type": "array", "items": {"type": "string"}}), json!({"anyOf": [{"enum": ["a"]}, {"type": "object", "properties": {}}]})] {
            assert!(!is_scalar(&other), "{other}");
        }
    }

    /// The steps the reading of `schema` takes, by two validators as a pg_jsonschema CHECK's is.
    fn steps(schema: &Value) -> usize {
        type_schema_any(schema, PG_JSONSCHEMA);
        MAX_STEPS - STEPS.get()
    }

    #[test]
    fn a_key_is_compared_once_however_deep_its_object_nests() {
        let nested = |levels: usize| (0..levels).fold(json!({"type": "string"}), |inner, _| json!({"type": "object", "properties": {"a": inner}, "required": ["a"]}));
        // Each level's reading copies the ones inside it, so twice the depth is four times the steps.
        let (short, long) = (steps(&nested(30)), steps(&nested(60)));
        assert!(long < 5 * short, "{short} steps at 30 levels, {long} at 60");
    }

    #[test]
    fn a_schema_of_any_shape_is_read_in_bounded_steps() {
        // Each definition refers twice to the one below, so the type doubles with each.
        let doubled = |levels: usize| {
            let mut defs: Map<String, Value> = (1..levels).map(|n| {
                let below = json!({"$ref": format!("#/$defs/d{}", n - 1)});
                (format!("d{n}"), json!({"type": "object", "properties": {"a": below, "b": below}}))
            }).collect();
            defs.insert("d0".into(), json!({"type": "string"}));
            json!({"$ref": format!("#/$defs/d{}", levels - 1), "$defs": defs})
        };
        assert!(steps(&doubled(8)) < 3 * steps(&doubled(7)));
        let shown = type_schema_any(&doubled(8), PG_JSONSCHEMA).to_string();
        assert_eq!(shown.matches(r#"{"type":"string"}"#).count(), 1 << 7);
        // One past the bound is an answer all the same, and so is each shape whose types multiply.
        let wide = |key: &str| json!({key: (0..40).map(|i| json!({"type": "object", "properties": {format!("k{i}"): {"$ref": "#/$defs/d9"}}, "required": [format!("k{i}")]})).collect::<Vec<_>>(), "$defs": doubled(10)["$defs"]});
        for schema in [doubled(40), wide("allOf"), wide("anyOf")] {
            let spent = steps(&schema);
            assert!(spent <= MAX_STEPS, "{spent} steps");
        }
        // Numbers are equal by value, however each is written.
        assert_eq!(type_schema(&json!({"enum": [1, 1.0, 9007199254740993i64, 9007199254740992i64, -0.0, 0]}), &SPEC), json!({"enum": [1, 9007199254740993i64, 9007199254740992i64, -0.0]}));
        // A list is not copied for each of its values, of strings or of numbers.
        let long: Vec<Value> = (0..20_000).flat_map(|i| [json!(i.to_string()), json!(i)]).collect();
        assert!(steps(&json!({ "enum": long })) < MAX_STEPS / 2);
        // An object nested in the keys it does not name is copied for each one it requires.
        let required = (0..7).fold(json!({"type": "string"}), |rest, _| json!({"required": (0..10).map(|i| format!("r{i}")).collect::<Vec<_>>(), "additionalProperties": rest}));
        assert_eq!(steps(&required), MAX_STEPS);
        // So is a list each of its keys takes whole, from a schema that lists none.
        let listed = json!({"allOf": [{"required": (0..2_300).map(|i| format!("r{i}")).collect::<Vec<_>>()}, {"additionalProperties": {"enum": (0..2_300).collect::<Vec<_>>()}}]});
        assert_eq!(steps(&listed), MAX_STEPS);
    }

    #[test]
    fn a_deep_or_malformed_text_is_not_read() {
        assert_eq!(type_schema_text("{\"type\": ", &SPEC), None);
        let deep = format!("{}{}", "[".repeat(600), "]".repeat(600));
        assert_eq!(type_schema_text(&deep, &SPEC), None);
        assert_eq!(type_schema_text(r#"{"type": "string", "pattern": "[{"}"#, &SPEC), Some(json!({"type": "string"})));
    }
}
