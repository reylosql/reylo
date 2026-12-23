//! The vocabulary of nested JSON shapes, which every database's planner speaks: what a JSON
//! constructor builds, and the statements to describe to type its leaves. Each database plans and
//! resolves them over its own tree (`reylo-engine-postgres`'s `jsonshape`, `reylo-engine-mysql`'s
//! `mysql_shape`).

use crate::types::{Kind, Slot, StructType, Type};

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
/// [`Shape::Record`] resolves to: a struct of no fields beside them.
pub fn record(values: Slot) -> Type {
    Type::new(Kind::Struct(StructType { fields: Vec::new(), patterns: Vec::new(), extra: Some(Box::new(values)) }))
}

/// Whether a type is one [`record`] makes.
pub fn is_record(ty: &Type) -> bool {
    matches!(&ty.kind, Kind::Struct(s) if s.fields.is_empty() && s.patterns.is_empty() && s.extra.is_some())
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
