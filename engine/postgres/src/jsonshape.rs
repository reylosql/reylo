//! Nested JSON shapes, recovered from the SQL that builds them.
//!
//! A column built with `jsonb_build_object(…)` or `jsonb_agg(…)` describes as bare `jsonb` and
//! nothing more: the server reports the constructor's return type, never the shape it
//! constructed. The shape is not lost, though — the constructor's arguments are ordinary SQL
//! expressions in an ordinary `FROM` context, and the database can type those. So the build
//! reads the constructor out of the parse tree, synthesizes a statement that selects those
//! expressions as real columns, and describes it through the path every other statement takes.
//! The nested fields then get type oids with table-and-attribute provenance, which means the
//! same catalog `NOT NULL` and the same outer-join degradation apply inside the nested shape.
//!
//! Recognised: `json_build_object` / `jsonb_build_object`, `json_agg` / `jsonb_agg` and their
//! `_strict` forms, which leave a NULL item out, as SQL/JSON's `JSON_ARRAYAGG(…)` and
//! `JSON_ARRAY(SELECT …)` do by default, and `json_object_agg` / `jsonb_object_agg` and
//! `JSON_OBJECTAGG`, an object of one shape under any keys,
//! `coalesce(json[b]_agg(…), '[]')` — which is what makes a nested array non-null, as `'{}'`
//! does an object aggregate —
//! `to_json` / `to_jsonb` / `row_to_json` over a whole row, jsonb's `||` of two objects and `-` of
//! a key, `json_strip_nulls` / `jsonb_strip_nulls`, which like `JSON_OBJECT(… ABSENT ON NULL)`
//! leaves out a key whose value is null, a `CASE` or a `coalesce` whose values all build JSON, as
//! one of them, and any nesting of those. SQLite spells the first two `json_object` and
//! `json_group_array`, which are recognised too; it has no row constructor. Everything else is
//! JSON the build cannot explain — a stored column, a `||` of anything else, a function's return —
//! and nothing is claimed for it.
//!
//! This module is pure: `plan` reads the parse tree and synthesizes statement text, `resolve`
//! turns the describes of that text into the column's `Type`. The build owns the round trips.
//! A host may read it too, and render the `Type` to JSON Schema itself.

use crate::dialect::Dialect;
use crate::infer::{Empty, Trust};
use crate::levels::{Columns, Level, Withs};
use crate::literals::as_written;
use crate::pgtypes::{oid, TypeRegistry};
use crate::resolution::{self, Operand};
use crate::returning::Rows;
use crate::types::{DescribedColumn, Field, JsonType, Kind, Slot, TupleType, Type};
use syntax::postgres::protobuf::{self, node::Node as NodeEnum, AStar, ColumnRef, Node, ParseResult, RawStmt, ResTarget, SelectStmt};
use reylo_engine_core::kept::{kept, kept_beside};
use reylo_engine_core::literal::Literal;
use serde_json::Value;
use std::collections::{HashMap, HashSet};

/// `json_build_object(k, v, …)` and its jsonb twin: the main case. `json_object` is SQLite's
/// spelling of it; Postgres's own `json_object` takes arrays, whose string literals are no keys, so
/// the build reads it there as one value.
const OBJECT_FNS: &[&str] = &["json_build_object", "jsonb_build_object", "json_object"];
/// The same Postgres aggregates the trust and non-null checks read, plus SQLite's, which
/// answers `[]` rather than NULL over an empty group.
fn json_aggregate(name: &str) -> bool {
    crate::infer::POSTGRES_GROUPED_JSON.contains(&name) || name == "json_group_array"
}
/// A whole row, so the shape is the relation's own columns.
const ROW_FNS: &[&str] = &["to_json", "to_jsonb", "row_to_json"];
/// `json_build_array(a, b, …)` and its jsonb twin: an array of exactly those values, in order.
const TUPLE_FNS: &[&str] = &["json_build_array", "jsonb_build_array"];
/// `array_to_json(a)`: the JSON array of a Postgres array's elements, NULL for a NULL array.
const ARRAY_TO_JSON: &str = "array_to_json";
/// The calls whose object a jsonb `||` or `-` edits ([`edits`]): what they build is jsonb.
const JSONB_OBJECT_FNS: &[&str] = &["jsonb_build_object", "to_jsonb"];
/// Every operator name the shapes read on Postgres, for the trust check, as [`POSTGRES_FUNCTIONS`]
/// is of the functions: jsonb's `||` and `-`, which edit an object ([`edits`]).
pub const POSTGRES_OPERATORS: &[&str] = &["||", "-"];
/// `array_agg(x)`: a Postgres array of `x`, read as a shape only for a whole row of no type the
/// catalog has ([`Builder::anonymous_row`]).
const ARRAY_AGG: &str = "array_agg";
/// `json_strip_nulls(x)` and its jsonb twin: `x` without the keys whose value is a JSON `null`.
const STRIP_FNS: &[&str] = &["json_strip_nulls", "jsonb_strip_nulls"];
/// The functions the trust check needs in addition to [`crate::infer::POSTGRES_GROUPED_JSON`].
pub const POSTGRES_FUNCTIONS: &[&str] = &["json_build_object", "jsonb_build_object", "json_object", "json_group_array", "to_json", "to_jsonb", "row_to_json", "json_build_array", "jsonb_build_array", "array_to_json", "array_agg", "json_strip_nulls", "jsonb_strip_nulls"];

/// How many times one statement may read what a LATERAL subquery's target builds: each read may
/// read a LATERAL subquery inside it, so nested ones that each read the next twice would otherwise
/// cost exponentially.
const MAX_LATERAL: usize = 32;

pub use reylo_engine_core::shape::{Probe, Shape};

/// What one statement's JSON columns need: a shape per result column the build could explain,
/// and the statements to describe to fill it in.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Plan {
    /// Each target's place in the select list (or RETURNING list) → its shape, in that order. A
    /// target's place, not its name, says which result column it is ([`crate::infer::places`]):
    /// two columns may share a name, and a `*` before it moves it.
    pub columns: Vec<(usize, Shape)>,
    pub probes: Vec<Probe>,
    /// Per probe, for a `to_jsonb(alias)` one whose alias an outer join may null, the same read
    /// with the alias's row always there ([`row_present`]): its columns are the row's fields as
    /// they are where the object exists.
    pub present: Vec<Option<Probe>>,
    /// Per probe, whether every aggregate its values call belongs to a query of the statement every
    /// group of which holds a row ([`crate::infer::nonempty_input`]): the probe's own SELECT reads
    /// it over at least that group's rows, so its groups hold a row too ([`Trust::drafted`]).
    pub held: Vec<bool>,
    /// Per probe of the values in a branch of a CASE, whose WHERE holds what the branch does, the same one
    /// without it, for where the server takes it in neither form: a test may read a query around it, by
    /// a name the wider form reads as two columns.
    pub plain: Vec<Option<Probe>>,
    /// Per probe, the columns whose value may hold a NULL the probe never reads, which only matters inside
    /// an array it builds: a grouping set's (`ARRAY[a]` under `ROLLUP (a)`), a row's the statement may not
    /// have, or a set's that ran out.
    pub unsure: Vec<Vec<usize>>,
    /// Per probe, the columns `to_json` or `to_jsonb` writes, one of which stays JSON of no shape where it
    /// is a Postgres array: an array's type says nothing of how many dimensions it has, and either
    /// function is how a statement reads one of several.
    pub written: Vec<Vec<usize>>,
}

impl Plan {
    /// Every statement the plan may describe: its probes, then the reads of a row where it is
    /// there.
    pub fn statements(&self) -> impl Iterator<Item = &Probe> {
        self.probes.iter().chain(self.present.iter().flatten()).chain(self.plain.iter().flatten())
    }
}

/// One probe's describe, as the resolver needs it.
#[derive(Debug, Clone)]
pub struct Outcome {
    pub columns: Vec<DescribedColumn>,
    /// Whether the probe's own analysis saw an outer join, which is the one thing that can null
    /// a whole row under `to_jsonb(alias)`.
    pub outer_join: bool,
    /// For a `to_jsonb(alias)` probe, per column, whether it can be NULL in a row where the
    /// alias's row is there, as the plan's read of it with that row present says: an outer join
    /// nulls every column of a row it does not match, but a row that is there holds its own.
    /// `None` where the probe's own columns say it already.
    pub present: Option<Vec<bool>>,
    /// Per column, the JSON a WITH query or a derived table builds in it, for one the probe reads
    /// straight from such an item: it stands for the column's type. Empty where there is none.
    pub built: Vec<Option<Built>>,
    /// Per column, the values it holds, where they are all known ([`crate::literals`]).
    /// Empty where it says none.
    pub values: Vec<Option<Vec<Literal>>>,
}

/// The JSON a column read from a WITH query or a derived table holds, as that item's own
/// statement builds it: its type, whether the item's result never has it NULL, and the paths
/// inside it whose type the engine could not derive.
#[derive(Debug, Clone)]
pub struct Built {
    pub ty: Type,
    pub non_null: bool,
    pub unresolved: Vec<String>,
}

/// A resolved shape: the column's type, whether the column can be SQL NULL, and the paths
/// inside it whose type the engine could not derive.
#[derive(Debug, Clone)]
pub struct Resolved {
    pub ty: Type,
    pub non_null: bool,
    pub unresolved: Vec<String>,
}

/// Read one rewritten statement's JSON constructors. Nothing runs against the database here;
/// the probes come back as text for the build to describe. With `edited`, an object a jsonb `||` or
/// `-` edits ([`edits`]), or whose null keys are left out ([`stripped_arg`], `ABSENT ON NULL`), is
/// read as the object it makes, and without, as the one value it is ([`holds_edit`]).
pub fn plan(sql: &str, dialect: Dialect, trust: &Trust, columns: &Columns, edited: bool) -> Plan {
    crate::stack::run(|| plan_with(sql, dialect, trust, columns, edited, false))
}

/// Whether `sql` may hold an edit of an object ([`plan`]), which reads its shapes twice: without the
/// edits and then with them. An edit's operands take probes the statement's other JSON may need, and a
/// value of theirs may fail the probe it shares, so the second reading only adds to the first, where
/// [`refine`] says it does.
pub fn holds_edit(sql: &str) -> bool {
    use crate::analyze::{last_sval, visit};
    let named = |node: &Value, names: &str, known: &[&str]| last_sval(node.get(names)).is_some_and(|n| known.contains(&n));
    *kept("jsonshape::holds_edit", sql, || crate::stack::run(|| {
        let Ok(tree) = crate::stack::view(sql) else { return false };
        let mut holds = false;
        if let Ok(json) = tree.json() {
            visit(json, &mut |key, node| {
                holds |= match key {
                    // An edit's innermost operator stands after a call that builds jsonb.
                    "AExpr" => named(node, "name", POSTGRES_OPERATORS) && node.pointer("/lexpr/node/FuncCall").is_some_and(|f| named(f, "funcname", JSONB_OBJECT_FNS)),
                    "FuncCall" => named(node, "funcname", STRIP_FNS),
                    "JsonObjectConstructor" => node["absent_on_null"] == true,
                    _ => false,
                };
            });
        }
        holds
    }))
}

/// An unknown value or JSON with no shape or schema of its own.
pub(crate) fn untyped(ty: &Type) -> bool {
    matches!(ty.kind, Kind::Unknown | Kind::Json(JsonType { content: None, schema: None }))
}

/// An array of at most `len` items: JSON_ARRAY where a NULL item may be left out.
fn shifting_array(len: usize, items: Value) -> Type {
    Type::json_schema_of(serde_json::json!({ "type": "array", "items": items, "maxItems": len }))
}

/// Fill the parts of the first reading that were any JSON (an edit) or unknown. An edit's
/// probe can lose a type another probe found, so keep the first reading at that place alone,
/// not throughout the column. Returns whether the second reading added anything.
pub(crate) fn refine(was: &mut Type, now: &Type) -> bool {
    fn part(was: &mut Type, nullable: &mut bool, now: &Type, may_null: bool) -> bool {
        if !*nullable && may_null {
            return false;
        }
        let gained = refine(was, now);
        if *nullable && !may_null && (gained || was == now) {
            *nullable = false;
            return true;
        }
        gained
    }
    let slot = |was: &mut Slot, now: &Slot| part(&mut was.ty, &mut was.nullable, &now.ty, now.nullable);
    if untyped(now) {
        return false;
    }
    if untyped(was) {
        *was = now.clone();
        return true;
    }
    // An edit can type the items of JSON_ARRAY even when another item may be omitted.
    // It may also show every item is present. Only fill an array of anything with the
    // same bound, never replace a narrower schema a CHECK gave the column.
    if let Kind::Json(JsonType { content: None, schema: Some(_) }) = &was.kind {
        let array = match &now.kind {
            Kind::Json(JsonType { content: Some(c), .. }) if !c.nullable => &c.ty,
            _ => now,
        };
        let len = match &array.kind {
            Kind::Tuple(t) => Some(t.elements.len()),
            Kind::Json(JsonType { schema: Some(s), .. }) if s["type"] == "array" && s["items"].as_object().is_some_and(|o| !o.is_empty()) => {
                s["maxItems"].as_u64().and_then(|n| usize::try_from(n).ok())
            }
            _ => None,
        };
        if len.is_some_and(|n| was.kind == shifting_array(n, serde_json::json!({})).kind) {
            *was = now.clone();
            return true;
        }
    }
    // Each reading is sound alone, so one of several documents is the second's where each is one of the
    // first's or fills one in, which loses nothing: several may have been one while an edit in each was
    // JSON, a document that lists the constants of each among them.
    if let Kind::Union(after) = &now.kind {
        let before = match &was.kind {
            Kind::Union(before) => before.members.as_slice(),
            _ => std::slice::from_ref(&*was),
        };
        let fills = |member: &Type| {
            before.iter().any(|was| {
                let mut was = was.clone();
                refine(&mut was, member);
                was == *member || reylo_engine_core::shape::one_of(vec![was.clone(), member.clone()]) == was
            })
        };
        let gained = was != now && after.members.iter().all(fills);
        if gained {
            *was = now.clone();
        }
        return gained;
    }
    match (&mut was.kind, &now.kind) {
        (Kind::Json(JsonType { content: Some(was), .. }), Kind::Json(JsonType { content: Some(now), .. })) => slot(was, now),
        (Kind::Array(was), Kind::Array(now)) if was.size == now.size && was.distinct == now.distinct => slot(&mut was.element, &now.element),
        (Kind::Tuple(was), Kind::Tuple(now)) if was.elements.len() == now.elements.len() => {
            let mut gained = false;
            for (a, b) in was.elements.iter_mut().zip(&now.elements) {
                gained |= slot(a, b);
            }
            gained
        }
        (Kind::Struct(was), Kind::Struct(now)) if was.fields.len() == now.fields.len() && was.patterns == now.patterns && was.extra.is_some() == now.extra.is_some() => {
            if !was.fields.iter().zip(&now.fields).all(|(a, b)| a.name == b.name && a.optional == b.optional) {
                return false;
            }
            let mut gained = false;
            for (a, b) in was.fields.iter_mut().zip(&now.fields) {
                gained |= part(&mut a.ty, &mut a.nullable, &b.ty, b.nullable);
            }
            if let (Some(a), Some(b)) = (&mut was.extra, &now.extra) {
                gained |= slot(a, b);
            }
            gained
        }
        _ => false,
    }
}

/// Whether [`plan`] reads the columns of the statement's relations: for a scalar subquery, whose
/// aggregate may be the outer query's ([`crate::levels`]), and for `to_json`, `to_jsonb`, `array_to_json` and
/// `row_to_json`, whose bare argument is a whole row only where it is no column.
pub fn needs_columns(sql: &str) -> bool {
    *kept("jsonshape::needs_columns", sql, || crate::stack::run(|| needs_columns_here(sql)))
}

fn needs_columns_here(sql: &str) -> bool {
    let whole_row = crate::analyze::analyze(sql).is_ok_and(|parsed| parsed.functions.iter().any(|f| matches!(f.as_str(), "to_json" | "to_jsonb" | "row_to_json" | "array_to_json")));
    whole_row || crate::levels::needed(sql)
}

/// Every probe [`plan`] may ask for, whatever the trust check and the relations' columns turn out
/// to say: what a host can describe ahead of them, in its first round.
pub fn probes_ahead(sql: &str) -> Vec<Probe> {
    kept("jsonshape::probes_ahead", sql, || crate::stack::run(|| probes_ahead_here(sql))).as_ref().clone()
}

fn probes_ahead_here(sql: &str) -> Vec<Probe> {
    let plan = |edited| plan_with(sql, Dialect::Postgres, &Trust::default(), &Columns::default(), edited, true);
    let edited = holds_edit(sql).then(|| plan(true));
    std::iter::once(plan(false)).chain(edited).flat_map(|p| p.statements().cloned().collect::<Vec<_>>()).collect()
}

fn plan_with(sql: &str, dialect: Dialect, trust: &Trust, columns: &Columns, edited: bool, ahead: bool) -> Plan {
    kept_beside("jsonshape::plan", sql, &(dialect, trust.clone(), columns.clone(), edited, ahead), || plan_here(sql, dialect, trust, columns, edited, ahead)).as_ref().clone()
}

fn plan_here(sql: &str, dialect: Dialect, trust: &Trust, columns: &Columns, edited: bool, ahead: bool) -> Plan {
    let Ok(parsed) = crate::stack::view(sql) else { return Plan::default() };
    let version = parsed.protobuf.version;
    let Some(top) = parsed.protobuf.stmts.first().and_then(|s| s.stmt.as_deref()).and_then(|n| n.node.as_ref()) else {
        return Plan::default();
    };
    let Some((targets, from, with)) = top_context(top) else { return Plan::default() };
    // A write whose WITH clause has a query named like its target writes the table, where a probe
    // carrying the clause would read the query by that name: its shapes are left as they are.
    if target_named_by_with(top, with) {
        return Plan::default();
    }
    // Every row the select list reads passed the WHERE, so the top context's probe filters by it.
    let filter = match top {
        NodeEnum::SelectStmt(s) => s.where_clause.as_deref().cloned(),
        _ => None,
    };
    let withs = vec![Withs::default().with(with, columns)];
    let fields = parsed.json().map(crate::infer::row_fields).unwrap_or_default();
    // The statement as the tree's JSON holds it, which the rules that read it as JSON read there.
    let statement = parsed.statement_json();
    // A plain GROUP BY, which a probe of the select list's own expressions can carry.
    let grouping_sets = matches!(top, NodeEnum::SelectStmt(s) if has_grouping_sets(s));
    let grouped = matches!(top, NodeEnum::SelectStmt(s) if !s.group_clause.is_empty() && !grouping_sets);
    // A statement that groups or aggregates keeps every expression of its select list outside an
    // aggregate's arguments valid under its GROUP BY, which a probe of them carries; the
    // arguments themselves go in a probe without one. A GROUP BY that may name a column of the
    // select list ([`names_output`]) would name one of the probe's own, so it is none a probe can
    // carry.
    let group: Option<Vec<Node>> = match top {
        NodeEnum::SelectStmt(s) if grouped && !s.group_clause.iter().any(|g| names_output(g, targets)) => Some(s.group_clause.clone()),
        NodeEnum::SelectStmt(s) if s.group_clause.is_empty() && aggregating(targets, dialect, trust, &fields, &Level::of(&from, &withs[0], columns), columns) => Some(Vec::new()),
        _ => None,
    };
    let windows = match top {
        NodeEnum::SelectStmt(s) => s.window_clause.clone(),
        _ => Vec::new(),
    };
    let untested = match top {
        NodeEnum::SelectStmt(s) if crate::infer::untested(s, statement, trust, Some(&Level::of(&from, &withs[0], columns))) => std::iter::once(0).collect(),
        _ => HashSet::new(),
    };
    let nonempty = matches!(top, NodeEnum::SelectStmt(s) if dialect == Dialect::Postgres && crate::infer::statement_nonempty_input(s, trust));
    let lockstep = crate::infer::targets_lockstep(top, targets, statement, dialect, trust);
    let rows = Rows::of(top);
    let two_rows = rows.as_ref().is_some_and(|rows| rows.names_one(targets));
    let mut builder = Builder { stack: vec![Frame { nonempty, windows, lockstep, ..Frame::new(0, from, filter) }], dialect, trust, columns, withs, rows, edited, ahead, next_ctx: 0, drafts: Vec::new(), groups: group.into_iter().map(|g| (0, g)).collect(), opened: HashMap::new(), in_aggregate: 0, grouping_sets, under_aggregate: false, branches: if two_rows { 0 } else { crate::branches::MAX }, laterals: 0, fields, untested };
    let mut columns: Vec<(usize, Shape)> = Vec::new();
    for (place, target) in targets.iter().enumerate() {
        let Some(NodeEnum::ResTarget(rt)) = target.node.as_ref() else { continue };
        let Some(val) = rt.val.as_deref() else { continue };
        if !is_constructor(val, edited) && !builder.reads_lateral(val) && !builder.reads_anonymous_row(val) {
            continue;
        }
        // A target read as one value is left to the statement's own describe, which reads it already.
        let mark = builder.mark();
        match builder.walk(val) {
            shape if one_value(&shape) && !(value_read(&shape).is_some() && writes_value(val, trust)) => builder.rewind(mark),
            shape => columns.push((place, shape)),
        }
    }
    // A probe that reads one of the statement's own CTEs carries them, so a constructor reading
    // one still resolves ([`select_text`]).
    let text = |from: &[Node], inner: Option<usize>, d: &Draft| match inner {
        Some(at) => wrapped_text(version, &d.items, &from[..at], &from[at..], d.filter.as_ref(), with),
        None => {
            // What a window call reads of the grouped rows may aggregate too, and reads a column
            // beside its aggregate only under the GROUP BY: a probe that holds such a value is
            // refused without it.
            let group = match d.grouped {
                true => builder.groups.get(&d.ctx),
                false => builder.groups.get(builder.opened.get(&d.ctx).unwrap_or(&d.ctx)).filter(|_| d.aggregates && d.items.iter().any(|i| builder.reads_beside_aggregates(i))),
            };
            let group = group.map_or(&[][..], Vec::as_slice);
            grouped_select_text(version, &d.items, from, d.filter.as_ref(), group, with)
        }
    };
    // A probe that reads the wider FROM wraps the FROM where its constructor stands where that
    // reads a query around it in a join's ON ([`Draft::inner`]).
    let own = |d: &Draft| d.inner.filter(|_| d.widened);
    let probe = |d: &Draft| Probe { sql: text(&d.from, own(d), d).unwrap_or_default(), wider: d.wider.as_ref().and_then(|f| text(f, d.inner, d)) };
    let probes = builder.drafts.iter().map(&probe).collect();
    let present = builder
        .drafts
        .iter()
        .map(|d| {
            let alias = d.row.as_deref()?;
            let (from, wider) = (row_present(&d.from, alias), d.wider.as_ref().and_then(|w| row_present(w, alias)));
            if from.is_none() && wider.is_none() {
                return None;
            }
            let from = from.unwrap_or_else(|| d.from.clone());
            let wider = wider.or_else(|| d.wider.clone());
            Some(Probe { sql: text(&from, own(d), d).unwrap_or_default(), wider: wider.as_ref().and_then(|f| text(f, d.inner, d)) })
        })
        .collect();
    let held = builder.drafts.iter().map(|d| d.held).collect();
    let plain = builder.drafts.iter().map(|d| Some(probe(&Draft { filter: d.plain.clone()?, ..d.clone() }))).collect();
    let (unsure, written) = builder.drafts.into_iter().map(|d| (d.unsure, d.written)).unzip();
    Plan { columns, probes, present, held, plain, unsure, written }
}

/// Turn one shape plus its probes' describes into the column's type.
pub fn resolve(shape: &Shape, probes: &[Option<Outcome>], registry: &TypeRegistry, param_oids: &[u32]) -> Resolved {
    let mut unresolved = Vec::new();
    let ctx = ResolveCtx { probes, registry, param_oids, document: true };
    let (ty, non_null) = ctx.node(shape, "", &mut unresolved);
    Resolved { ty: document(as_json_holds(ty, registry)), non_null, unresolved }
}

/// A resolved type as JSON holds its values, at any depth: a type with a cast of its own to JSON
/// as the JSON that cast writes, and a slot that may hold JSON's null nullable. A struct keeps every
/// field, two of one name included, which the result's naming rules refuse
/// ([`crate::analysis::repeated_field`]). Applied once a whole type is resolved, to a document
/// and to each item of an array whose positions may shift.
fn as_json_holds(ty: Type, registry: &TypeRegistry) -> Type {
    let mut ty = registry.through_json_casts(ty);
    json_null_slots(&mut ty);
    ty
}

/// Make every slot inside a document's content, at any depth, that may hold JSON's null nullable:
/// a field of a row or an element of an array the statement puts in it whose type is JSON it did
/// not build ([`may_be_json_null`]), which a document holds as a null, whatever `NOT NULL` or
/// `CHECK` keeps SQL's NULL out of the column the value comes from.
fn json_null_slots(ty: &mut Type) {
    each_slot(ty, &|nullable, ty| {
        *nullable |= may_be_json_null(ty);
        json_null_slots(ty);
    });
}

/// An edit that leaves a repeated key says nothing of that object. Other objects in the
/// same document still have their own fields, including the ones beside that object.
fn hide_repeated(ty: &mut Type) {
    if crate::analysis::repeated_field(ty).is_none() {
        return;
    }
    each_slot(ty, &|_, child| hide_repeated(child));
    if crate::analysis::repeated_field(ty).is_some() {
        *ty = Type::json();
    }
}

/// Each immediate slot of a document a statement built, or of each document it may be.
fn each_slot(ty: &mut Type, slot: &dyn Fn(&mut bool, &mut Type)) {
    match &mut ty.kind {
        Kind::Struct(record) => {
            for field in &mut record.fields {
                slot(&mut field.nullable, &mut field.ty);
            }
            if let Some(extra) = record.extra.as_mut() {
                slot(&mut extra.nullable, &mut extra.ty);
            }
        }
        Kind::Array(array) => slot(&mut array.element.nullable, &mut array.element.ty),
        Kind::Tuple(tuple) => tuple.elements.iter_mut().for_each(|s| slot(&mut s.nullable, &mut s.ty)),
        Kind::Map(map) => slot(&mut map.value.nullable, &mut map.value.ty),
        Kind::Json(JsonType { content: Some(content), .. }) => slot(&mut content.nullable, &mut content.ty),
        Kind::Union(union) => union.members.iter_mut().for_each(|member| each_slot(member, slot)),
        _ => {}
    }
}

/// Turn the shape of a whole row of no type the catalog has, or of an array of such rows, at a SQL
/// position into the column's type, under Postgres's names for it: `record`, and `_record` for an
/// array, of any depth as every Postgres array is ([`Builder::anonymous_row`]). `None` where the
/// shape resolves to no row's fields, or to no array of them: the describe's type stands then.
pub fn resolve_row(shape: &Shape, probes: &[Option<Outcome>], registry: &TypeRegistry, param_oids: &[u32]) -> Option<Resolved> {
    let mut unresolved = Vec::new();
    let ctx = ResolveCtx { probes, registry, param_oids, document: false };
    let (ty, non_null) = ctx.node(shape, "", &mut unresolved);
    let ty = match ty.kind {
        Kind::Struct(_) => ty.named("record"),
        // One dimension: a row is no array, so nothing in it can add another.
        Kind::Array(array) if matches!(array.element.ty.kind, Kind::Struct(_)) => {
            let element = Slot { ty: array.element.ty.named("record"), nullable: array.element.nullable };
            Type::new(Kind::Array(crate::types::ArrayType { element: Box::new(element), ..array })).named("_record")
        }
        _ => return None,
    };
    Some(Resolved { ty, non_null, unresolved })
}

/// A JSON document of `content`, what a shape resolves to inside one: a document as it is, and
/// anything else, an object, an array or a SQL value, the content of a document that holds it.
pub fn document(content: Type) -> Type {
    if content.is_json() {
        content
    } else {
        Type::json_of(Slot::non_null(content))
    }
}

/// What a document holds, as a value inside another document: the content a statement built, or
/// the document itself (any JSON, or the values a schema admits).
pub fn content(ty: Type) -> Type {
    match ty.kind {
        Kind::Json(JsonType { content: Some(content), .. }) => content.ty,
        kind => Type { kind, ..ty },
    }
}

/// Whether a type is a JSON array a statement built (`json_agg`).
pub fn is_list(ty: &Type) -> bool {
    matches!(&ty.kind, Kind::Json(JsonType { content: Some(c), .. }) if matches!(c.ty.kind, Kind::Array(_)))
}

/// Whether a type is a JSON object of any keys a statement built (`json_object_agg`), which an
/// empty object is one of.
pub fn is_record(ty: &Type) -> bool {
    matches!(&ty.kind, Kind::Json(JsonType { content: Some(c), .. }) if reylo_engine_core::shape::is_record(&c.ty))
}

/// Every oid a resolved shape reads, so the host can be asked for the ones the registry lacks.
pub fn oids(shape: &Shape, probes: &[Option<Outcome>], param_oids: &[u32], out: &mut Vec<u32>) {
    match shape {
        Shape::Object { fields, .. } => fields.iter().for_each(|(_, s)| oids(s, probes, param_oids, out)),
        Shape::Array { items, .. } | Shape::Record { values: items, .. } => oids(items, probes, param_oids, out),
        Shape::Tuple { items, .. } | Shape::Choice { arms: items, .. } => items.iter().for_each(|s| oids(s, probes, param_oids, out)),
        Shape::Nullable(inner) | Shape::Without { object: inner, .. } | Shape::Stripped(inner) => oids(inner, probes, param_oids, out),
        Shape::Merge { left, right } | Shape::NullWith { shape: left, column: right } => {
            oids(left, probes, param_oids, out);
            oids(right, probes, param_oids, out);
        }
        Shape::Column { probe, index } => {
            if let Some(col) = probes.get(*probe).and_then(|o| o.as_ref()).and_then(|o| o.columns.get(*index)) {
                out.push(col.type_oid);
            }
        }
        Shape::Row { probe } => {
            if let Some(o) = probes.get(*probe).and_then(|o| o.as_ref()) {
                out.extend(o.columns.iter().map(|c| c.type_oid));
            }
        }
        Shape::RowOrValue { row, value } => {
            if let Some(row) = row {
                oids(&Shape::Row { probe: *row }, probes, param_oids, out);
            }
            oids(value, probes, param_oids, out);
        }
        Shape::Guarded { shape, .. } => oids(shape, probes, param_oids, out),
        Shape::Param(n) => out.extend(param_oids.get((*n as usize).saturating_sub(1)).copied()),
        Shape::Unknown => {}
    }
}

/// Whether a select list aggregates outside any subquery, so that without a GROUP BY every
/// expression of it outside an aggregate's arguments is one row's.
fn aggregating(targets: &[Node], dialect: Dialect, trust: &Trust, fields: &HashSet<String>, from: &Level, columns: &Columns) -> bool {
    targets.iter().any(|t| match t.node.as_ref() {
        Some(NodeEnum::ResTarget(rt)) => rt.val.as_deref().is_some_and(|v| crate::infer::aggregates(v, dialect, trust, None, Some(fields), &|n| from.column_type(n, columns)) || constructs_aggregate(v)),
        _ => false,
    })
}

/// Whether a GROUP BY item may name a column of the select list rather than an expression over
/// the FROM: a position (`GROUP BY 1`), or a bare name that is a target's own, its alias or the
/// name Postgres derives for one that is no bare column (`lower(p.title) AS t … GROUP BY t`).
/// Postgres takes a bare name for a column of the FROM first, which the planning cannot see, so
/// a name that is both counts too: it only leaves the probe without the GROUP BY.
fn names_output(item: &Node, targets: &[Node]) -> bool {
    match item.node.as_ref() {
        Some(NodeEnum::AConst(_)) => true,
        Some(NodeEnum::ColumnRef(c)) if c.fields.len() == 1 => {
            let Some(NodeEnum::String(name)) = c.fields[0].node.as_ref() else { return false };
            // A bare column with no alias goes by its own name, which reads that column whether
            // Postgres takes the name for the FROM's or the select list's.
            let own = |rt: &ResTarget| rt.name.is_empty() && matches!(rt.val.as_deref().and_then(|v| v.node.as_ref()), Some(NodeEnum::ColumnRef(_)));
            targets.iter().any(|t| matches!(t.node.as_ref(), Some(NodeEnum::ResTarget(rt)) if !own(rt) && certain_name(rt).is_none_or(|n| n == name.sval)))
        }
        _ => false,
    }
}

/// Whether a JSON constructor aggregates at the top of the statement: `jsonb_agg(…)`, or an
/// aggregate as one of `jsonb_build_object`'s values.
fn constructs_aggregate(expr: &Node) -> bool {
    match expr.node.as_ref() {
        Some(NodeEnum::FuncCall(f)) if f.over.is_none() => {
            let name = func_name(f).unwrap_or_default();
            json_aggregate(&name) || f.agg_star || f.agg_distinct || f.agg_within_group || !f.agg_order.is_empty() || f.agg_filter.is_some() || f.args.iter().any(constructs_aggregate)
        }
        Some(NodeEnum::CoalesceExpr(c)) => c.args.iter().any(constructs_aggregate),
        Some(NodeEnum::TypeCast(t)) => t.arg.as_deref().is_some_and(constructs_aggregate),
        _ => sql_json_aggregate(expr).is_some_and(|a| a.constructor.over.is_none()),
    }
}

/// The parts of a SQL/JSON aggregate the shape and row count read. Only the object has a key.
/// Postgres runs the built-in by its oid, which no function of a user's can stand for.
pub(crate) struct SqlJsonAggregate<'a> {
    node: &'a NodeEnum,
    pub constructor: &'a protobuf::JsonAggConstructor,
    pub key: Option<&'a Node>,
    pub value: &'a protobuf::JsonValueExpr,
    skips_nulls: bool,
}

impl SqlJsonAggregate<'_> {
    /// Only the owner check needs the whole call, without its node tag.
    pub fn call(&self) -> Option<Value> {
        serde_json::to_value(self.node).ok()?.as_object_mut()?.values_mut().next().map(Value::take)
    }
}

pub(crate) fn sql_json_aggregate(expr: &Node) -> Option<SqlJsonAggregate<'_>> {
    let node = expr.node.as_ref()?;
    match node {
        NodeEnum::JsonArrayAgg(a) => Some(SqlJsonAggregate {
            node, constructor: a.constructor.as_deref()?, key: None, value: a.arg.as_deref()?, skips_nulls: a.absent_on_null,
        }),
        NodeEnum::JsonObjectAgg(a) => {
            let arg = a.arg.as_deref()?;
            Some(SqlJsonAggregate {
                node, constructor: a.constructor.as_deref()?, key: Some(arg.key.as_deref()?), value: arg.value.as_deref()?, skips_nulls: a.absent_on_null,
            })
        }
        _ => None,
    }
}

/// Whether a type is one the shape machinery speaks for: a JSON column and nothing else.
pub fn is_json(registry: &TypeRegistry, type_oid: u32) -> bool {
    matches!(registry.resolve_domain(type_oid), oid::JSON | oid::JSONB)
}

// ---------------------------------------------------------------------------------------------
// Recognition
// ---------------------------------------------------------------------------------------------

struct Builder<'a> {
    /// The queries on the way to where the walk stands, outermost first; the innermost is the last.
    stack: Vec<Frame>,
    dialect: Dialect,
    trust: &'a Trust,
    /// The columns of the statement's relations, and the WITH queries in scope at each entry of
    /// `stack`: what says whose an aggregate in a scalar subquery is, and whether a bare name is
    /// a column ([`crate::levels`]).
    columns: &'a Columns,
    withs: Vec<Withs>,
    /// The old and the new row a RETURNING list can name where the builder stands
    /// ([`crate::returning`]); none in a SELECT.
    rows: Option<Rows>,
    /// Whether an edit of an object is read as the object it makes ([`plan`]).
    edited: bool,
    /// Planning ahead of the columns: every probe they could allow is drafted.
    ahead: bool,
    next_ctx: usize,
    drafts: Vec<Draft>,
    /// For each query that groups or aggregates, by its context id, its GROUP BY (empty for one
    /// that only aggregates): what the probe of its own expressions outside an aggregate carries.
    /// The top statement's is context 0's, and a subquery's its own ([`Builder::nested_target`]).
    groups: HashMap<usize, Vec<Node>>,
    /// By the context of a part of a select list read apart (a window's FILTER, a defaulted aggregate),
    /// the context whose GROUP BY a probe there carries where a value needs it: the query's, for a
    /// window, which reads its grouped rows.
    opened: HashMap<usize, usize>,
    /// How many aggregates of the query the walk stands in it is inside the arguments of.
    in_aggregate: usize,
    /// Whether the top statement groups by grouping sets, which null a grouping column in the
    /// super-aggregate rows: what it reads is NULL there, but for an aggregate's argument, which
    /// is read from the rows before they are grouped.
    grouping_sets: bool,
    /// Whether the builder stands in the argument of a plain aggregate of the top statement.
    under_aggregate: bool,
    /// How many more branches of a CASE are read by a probe of their own, of [`crate::branches::MAX`]: none
    /// in a RETURNING that names its old or its new row, which a probe reads as one.
    branches: usize,
    /// How many LATERAL subqueries' targets have been read, which [`MAX_LATERAL`] bounds.
    laterals: usize,
    /// The columns the statement's own rows may have ([`crate::infer::row_fields`]).
    fields: HashSet<String>,
    /// The contexts of a SELECT that may return a row its WHERE never passed
    /// ([`crate::infer::untested`]), which reads its rows only inside its own aggregates
    /// ([`Builder::reads`]).
    untested: HashSet<usize>,
}

/// A query on the way to where the walk stands ([`Builder::stack`]).
#[derive(Clone)]
struct Frame {
    /// Its id: two sibling subqueries sit at the same depth and select from different relations,
    /// so keying a probe on the depth alone would pool their columns.
    ctx: usize,
    from: Vec<Node>,
    /// Its WHERE, which every row it reads passed.
    filter: Option<Node>,
    /// For the context of an aggregate's argument, the aggregate's FILTER, which every row the
    /// argument is read in passed, wherever those rows come from.
    aggregate_filter: Option<Node>,
    /// What holds of its row in each branch of a CASE the walk stands in ([`Builder::branch`]).
    given: Vec<Node>,
    /// How many of the aggregates it owns the walk stands in the arguments of
    /// ([`crate::levels::owner`]).
    owned: usize,
    /// Whether the walk came to it through a FROM item of the query above, a LATERAL subquery,
    /// where Postgres takes no aggregate of that query.
    from_item: bool,
    /// Whether every group its own aggregates read holds a row ([`crate::infer::nonempty_input`]).
    nonempty: bool,
    /// Its `WINDOW` clause, which `OVER w` names a window of.
    windows: Vec<Node>,
    /// A shorter set in this query's targets can be padded with NULL by a longer one
    /// in its ORDER BY, which a probe of the value alone never sees.
    lockstep: bool,
}

impl Frame {
    fn new(ctx: usize, from: Vec<Node>, filter: Option<Node>) -> Frame {
        Frame { ctx, from, filter, aggregate_filter: None, given: Vec::new(), owned: 0, from_item: false, nonempty: false, windows: Vec::new(), lockstep: false }
    }
}

/// A target of a LATERAL subquery that builds JSON ([`Builder::lateral_target`]).
struct Lateral {
    /// The subquery's statement.
    body: SelectStmt,
    target: Node,
    /// Whether an outer join of the FROM that reads the subquery can null it.
    nulled: bool,
    /// The name the subquery goes by.
    alias: String,
}

#[derive(Clone)]
struct Draft {
    ctx: usize,
    /// For a `to_jsonb(alias)` probe, whose every column is one field, the alias.
    row: Option<String>,
    from: Vec<Node>,
    /// The condition every row the context reads passed: the statement's WHERE, and an
    /// aggregate's FILTER for what it aggregates; and for a value in a branch of a CASE, what holds
    /// there.
    filter: Option<Node>,
    /// The condition without what holds in the branch, where that is part of it.
    plain: Option<Option<Node>>,
    /// Every enclosing `FROM`, outermost first, then this one, for a correlated constructor.
    wider: Option<Vec<Node>>,
    /// Where in `wider` this `FROM` begins, where a join of it reads a query around it in its ON,
    /// which no item beside the join can stand in for: the probe then reads it in a LATERAL
    /// subquery of its own, where what is around it is a query around it again.
    inner: Option<usize>,
    /// Whether the probe carries the top statement's GROUP BY ([`Builder::group`]).
    grouped: bool,
    /// Whether its values call an aggregate ([`Builder::read_over`]).
    aggregates: bool,
    /// Whether every aggregate they call belongs to a query every group of which holds a row
    /// ([`Plan::held`]).
    held: bool,
    /// The places in `items` of [`Plan::unsure`].
    unsure: Vec<usize>,
    /// The places in `items` of [`Plan::written`].
    written: Vec<usize>,
    /// For values whose windows read what their calls alone do not, the probe the calls alone belong
    /// in, which they are read apart from ([`Builder::leaf`]).
    home: Option<Box<Draft>>,
    /// Whether the probe reads its FROM with every enclosing one already, for a bare name the
    /// FROM alone would read as something else ([`Builder::renamed_in_probe`]).
    widened: bool,
    items: Vec<Node>,
}

impl Draft {
    /// Whether a value of `other` goes in this probe: one that reads the same FROM, narrowed the
    /// same way, apart from the same one where either is.
    fn shares(&self, other: &Draft) -> bool {
        let apart = match (&self.home, &other.home) {
            (None, None) => true,
            (Some(home), Some(other)) => home.shares(other),
            _ => false,
        };
        apart && self.ctx == other.ctx && self.row.is_none() && other.row.is_none() && self.grouped == other.grouped && self.aggregates == other.aggregates && self.held == other.held && self.widened == other.widened && self.from == other.from && self.filter == other.filter && self.wider == other.wider
    }
}

/// Where the drafts stood at one point of the walk ([`Builder::mark`]): how many there were, and how
/// many values each held.
struct Mark {
    drafts: usize,
    items: Vec<usize>,
}

/// An aggregate call that builds JSON, as the walk reads it, whichever syntax wrote it: a
/// function's (`json_agg(x)`, `json_object_agg(k, x)`, `array_agg(x)`) or SQL/JSON's
/// (`JSON_OBJECTAGG(k : x)`, `JSON_ARRAYAGG(x)`).
struct Aggregation<'a> {
    /// What it collects, `x`: `None` for a value `FORMAT JSON` parses as JSON, of no shape the build
    /// reads.
    value: Option<&'a Node>,
    filter: Option<&'a Node>,
    over: Option<&'a protobuf::WindowDef>,
    /// The call as its JSON holds it, whose arguments, ORDER BY and FILTER say whose aggregate it is
    /// ([`crate::levels::owner`]).
    call: Option<Value>,
}

impl<'a> Aggregation<'a> {
    fn of_call(f: &'a protobuf::FuncCall) -> Aggregation<'a> {
        Aggregation { value: f.args.last(), filter: f.agg_filter.as_deref(), over: f.over.as_deref(), call: serde_json::to_value(f).ok() }
    }

    fn of_json(a: &SqlJsonAggregate<'a>) -> Aggregation<'a> {
        Aggregation { value: json_value_expr(a.value), filter: a.constructor.agg_filter.as_deref(), over: a.constructor.over.as_deref(), call: a.call() }
    }
}

impl Builder<'_> {
    fn walk(&mut self, expr: &Node) -> Shape {
        let shape = self.build(expr);
        // A grouping set nulls a grouping expression in its super-aggregate rows, and an object
        // or an array the statement builds may be one (`GROUP BY ROLLUP (o)`), as may one inside
        // it: nothing built there is non-null.
        if self.nulled_by_grouping() {
            force_nullable(shape)
        } else {
            shape
        }
    }

    fn build(&mut self, expr: &Node) -> Shape {
        match expr.node.as_ref() {
            Some(NodeEnum::FuncCall(f)) => {
                // A constructor is the built-in one: a name qualified with a schema is somebody
                // else's function, and so may be an unqualified one a user also defined
                // (`jsonb_build_object(text, text)` matches a call better than the built-in).
                let Some(name) = crate::infer::builtin_name(&f.funcname).filter(|n| self.trust.builtin(n)) else { return self.leaf(expr) };
                // Postgres's own `json_object` takes arrays of keys and values, or one array of both.
                if self.dialect == Dialect::Postgres && name == "json_object" {
                    return self.leaf(expr);
                }
                if OBJECT_FNS.contains(&name.as_str()) {
                    if f.args.len() % 2 != 0 {
                        return Shape::Unknown;
                    }
                    let mut fields = Vec::with_capacity(f.args.len() / 2);
                    for pair in f.args.chunks(2) {
                        let Some(key) = string_const(&pair[0]) else { return Shape::Unknown };
                        let value = self.walk(&pair[1]);
                        set_field(&mut fields, key, value);
                    }
                    Shape::Object { fields, non_null: true, skips_nulls: false }
                } else if let Some(arity) = self.aggregate_arity(&name, f) {
                    if f.args.len() != arity {
                        return Shape::Unknown;
                    }
                    let (values, has_a_row) = self.collect(&Aggregation::of_call(f));
                    let non_null = name == "json_group_array" || (self.dialect == Dialect::Postgres && has_a_row);
                    let values = Box::new(values);
                    if arity == 2 {
                        Shape::Record { values, non_null, skips_nulls: name.ends_with("_strict") }
                    } else {
                        Shape::Array { items: values, non_null, distinct: f.agg_distinct, skips_nulls: name.ends_with("_strict") }
                    }
                } else if self.dialect == Dialect::Postgres && TUPLE_FNS.contains(&name.as_str()) {
                    // `VARIADIC` passes the items as one array, which the build does not read.
                    if f.func_variadic {
                        return Shape::Unknown;
                    }
                    Shape::Tuple { items: f.args.iter().map(|a| self.walk(a)).collect(), non_null: true, skips_nulls: false }
                } else if self.dialect == Dialect::Postgres && name == ARRAY_TO_JSON {
                    self.array_to_json(f)
                } else if self.edited && STRIP_FNS.contains(&name.as_str()) {
                    self.strip(f, expr)
                } else if ROW_FNS.contains(&name.as_str()) {
                    // A bare name is a column before it is a FROM item, of the innermost query
                    // that has one of that name: it is the item's whole row only when no FROM in
                    // scope has such a column, for certain.
                    // `u.*` says the whole row outright.
                    match f.args.first() {
                        Some(arg) if f.args.len() == 1 => match star_alias(arg).or_else(|| bare_alias(arg).filter(|alias| self.no_column(alias))) {
                            Some(alias) => self.whole(&alias),
                            None if name != "row_to_json" => self.written(arg),
                            None => Shape::Unknown,
                        },
                        _ => Shape::Unknown,
                    }
                } else {
                    self.leaf(expr)
                }
            }
            // `JSON_OBJECT(k: v, …)` builds an object of its literal keys, a NULL value written as a
            // JSON `null`, or its key left out under `ABSENT ON NULL`. A value `FORMAT JSON` is
            // parsed as JSON, of no shape the build reads.
            Some(NodeEnum::JsonObjectConstructor(c)) if self.dialect == Dialect::Postgres => {
                if !returns_json(c.output.as_ref()) {
                    return self.leaf(expr);
                }
                if c.absent_on_null && !self.edited {
                    return Shape::Unknown;
                }
                let mut fields = Vec::with_capacity(c.exprs.len());
                for pair in &c.exprs {
                    let Some(NodeEnum::JsonKeyValue(kv)) = pair.node.as_ref() else { return Shape::Unknown };
                    let (Some(key), Some(value)) = (kv.key.as_deref().and_then(string_const), kv.value.as_deref()) else { return Shape::Unknown };
                    let value = self.json_value(value);
                    set_field(&mut fields, key, value);
                }
                Shape::Object { fields, non_null: true, skips_nulls: c.absent_on_null }
            }
            // `JSON_ARRAY(a, b, …)` builds an array of its values, leaving a NULL one out unless
            // `NULL ON NULL` writes it as a JSON `null`.
            Some(NodeEnum::JsonArrayConstructor(c)) if self.dialect == Dialect::Postgres => {
                if !returns_json(c.output.as_ref()) {
                    return self.leaf(expr);
                }
                let mut items = Vec::with_capacity(c.exprs.len());
                for item in &c.exprs {
                    let Some(NodeEnum::JsonValueExpr(value)) = item.node.as_ref() else { return Shape::Unknown };
                    items.push(self.json_value(value));
                }
                Shape::Tuple { items, non_null: true, skips_nulls: c.absent_on_null }
            }
            Some(NodeEnum::JsonObjectAgg(_) | NodeEnum::JsonArrayAgg(_)) if self.dialect == Dialect::Postgres && self.trust.sql_json_aggregates() => {
                let Some(a) = sql_json_aggregate(expr) else { return Shape::Unknown };
                if !returns_json(a.constructor.output.as_ref()) {
                    return self.leaf(expr);
                }
                let (values, non_null) = self.collect(&Aggregation::of_json(&a));
                if a.key.is_some() {
                    Shape::Record { values: Box::new(values), non_null, skips_nulls: a.skips_nulls }
                } else {
                    Shape::Array { items: Box::new(values), non_null, distinct: false, skips_nulls: a.skips_nulls }
                }
            }
            // `JSON_ARRAY(SELECT x …)` is `(SELECT JSON_ARRAYAGG(x) FROM (SELECT x …) q)`: the values
            // of `x` that are not NULL. Over no rows it returns NULL before Postgres 19, [] since.
            Some(NodeEnum::JsonArrayQueryConstructor(c)) if self.dialect == Dialect::Postgres && self.trust.sql_json_aggregates() => {
                if !returns_json(c.output.as_ref()) {
                    return self.leaf(expr);
                }
                let items = if parses_json(c.format.as_ref()) {
                    Shape::Unknown
                } else {
                    let Some(items) = c.query.as_deref().and_then(as_select).and_then(|select| self.query_target(select)) else { return Shape::Unknown };
                    items
                };
                Shape::Array { items: Box::new(items), non_null: self.trust.empty_json_array(), distinct: false, skips_nulls: c.absent_on_null }
            }
            // `coalesce(x, …)` is `x` where `x` stands alone or is never NULL. Where every value it
            // may reach builds JSON, it is the first of them that is not NULL ([`Builder::coalesced`]).
            // Under any other default it may be that default, of any shape, so it is one value the
            // build reads as it is.
            Some(NodeEnum::CoalesceExpr(c)) => {
                // A NULL before `x` is no value, though its type may be the whole's where `x` is no JSON.
                let Some(at) = c.args.iter().position(|a| !is_null_const(a)) else { return self.leaf(expr) };
                let values = &c.args[at..];
                // What the walks draft goes unread where the whole is one value.
                let mark = self.mark();
                let head = match (self.walk(&values[0]), &values[1..]) {
                    (shape, []) if at == 0 => return shape,
                    (shape, _) if never_null(&shape) => return shape,
                    // A placeholder is the whole's type under a default that cannot widen it, and it
                    // resolves nullable. Under any other one the whole is no probe's to read, since a
                    // probe binds nothing: `coalesce($1::int, 1.5)` is a numeric.
                    (shape @ Shape::Param(_), defaults) if at == 0 && defaults.iter().all(keeps_param_type) => return shape,
                    // An `x` the build cannot explain leaves the whole unexplained too, and it
                    // costs no probe: one may aggregate in a way no probe without a GROUP BY takes.
                    (Shape::Unknown, _) if at == 0 => {
                        self.rewind(mark);
                        return Shape::Unknown;
                    }
                    (shape, _) => shape,
                };
                if let Some(shape) = self.coalesced(values, head) {
                    return shape;
                }
                self.rewind(mark);
                // An aggregate there goes in a probe of its own, under a context id of its
                // own over the same `FROM`: a probe without the statement's GROUP BY
                // would fail beside a bare column of the context's own probe. Where the
                // statement's own expressions have a probe that carries it, that one does.
                // It is read under the same GROUP BY, where it needs one.
                let from = Level::of(&self.stack[self.stack.len() - 1].from, self.withs.last().unwrap_or(&Withs::default()), self.columns);
                if !crate::infer::aggregates(expr, self.dialect, self.trust, None, Some(&self.fields), &|n| from.column_type(n, self.columns)) || self.outside_aggregates(self.stack.len() - 1) {
                    return self.leaf(expr);
                }
                let top = self.stack.len() - 1;
                let apart = self.apart(self.stack[top].ctx);
                let ctx = std::mem::replace(&mut self.stack[top].ctx, apart);
                let shape = self.leaf(expr);
                self.stack[top].ctx = ctx;
                shape
            }
            // `u.*` as a value, a function's argument (`jsonb_agg(u.*)`, `jsonb_build_object('u',
            // u.*)`), is the whole row, as `u` is: never the row's columns one by one, which is
            // what it would be in a probe's select list.
            Some(NodeEnum::ColumnRef(_)) if star_alias(expr).is_some() => self.whole(&star_alias(expr).expect("a star alias")),
            // A column of a LATERAL subquery that the subquery builds: the shape of what it builds
            // there. A WITH query's or another subquery's is a statement of its own, which the
            // probe reading the column follows ([`Outcome::built`]). A bare name that is no column
            // but an item's (`jsonb_agg(s)`) is the item's whole row, as `s.*` is, where the row is
            // of no type the catalog has: a derived table's or a WITH query's describes as
            // `record`, of no fields, where its probe's columns are its fields.
            Some(NodeEnum::ColumnRef(_)) => match self.lateral_target(expr) {
                Some(lateral) => self.lateral(lateral),
                None if self.anonymous_row(expr) => self.whole(&bare_alias(expr).expect("an item's alias")),
                None => self.leaf(expr),
            },
            // A CASE whose every branch that is not NULL builds JSON: the branch it takes, NULL where
            // it may take a NULL one.
            Some(NodeEnum::CaseExpr(c)) => {
                let mark = self.mark();
                match crate::branches::branches(c).filter(|_| case_builds(c, self.edited)).and_then(|branches| Some((self.alternatives(&branches)?, branches))) {
                    Some((arms, branches)) => self.or_null(one_of(arms, false), &branches),
                    None => {
                        self.rewind(mark);
                        self.leaf(expr)
                    }
                }
            }
            // A cast to JSON of what the statement builds is that value, in its shape. Of anything
            // else (a text column, a literal, a parameter) it is JSON the build knows nothing of:
            // the cast is then the value to read, of type `json` or `jsonb`, never its operand's,
            // and it may be JSON's null (`'null'::jsonb`), which a document holds as a null.
            Some(NodeEnum::TypeCast(t)) => match (t.arg.as_deref(), casts_to_json(t)) {
                (Some(arg), true) => {
                    // What the walk drafts for the operand goes unread where the cast is the value.
                    let mark = self.mark();
                    match self.walk(arg) {
                        shape if builds(&shape) => shape,
                        _ => {
                            self.rewind(mark);
                            Shape::Nullable(Box::new(self.leaf(expr)))
                        }
                    }
                }
                _ => self.leaf(expr),
            },
            // `array(select c from (…) c)`: `{}` over no rows, never NULL, as `array_to_json` of it reads it.
            Some(NodeEnum::SubLink(s)) if s.sub_link_type == protobuf::SubLinkType::ArraySublink as i32 && self.array_of_rows(s) => {
                let Some(items) = s.subselect.as_deref().and_then(as_select).and_then(|select| self.query_target(select)) else { return Shape::Unknown };
                Shape::Array { items: Box::new(items), non_null: true, distinct: false, skips_nulls: false }
            }
            Some(NodeEnum::SubLink(s)) if s.sub_link_type != protobuf::SubLinkType::ExprSublink as i32 => self.leaf(expr),
            Some(NodeEnum::SubLink(s)) => {
                let Some(select) = s.subselect.as_deref().and_then(as_select) else { return Shape::Unknown };
                // A probe carries the statement's WITH, so a subquery's own WITH, whose queries
                // hide the statement's and its tables of their names, is no context a probe can
                // stand in; nor is a subquery's grouping set, which nulls what it groups by.
                if select.with_clause.is_some() || (has_grouping_sets(select) && !crate::infer::empty_group(select, self.dialect)) {
                    return Shape::Unknown;
                }
                let Some(inner) = single_target(select).and_then(|rt| rt.val.as_deref()) else { return Shape::Unknown };
                let (shape, level) = self.subquery_target(select, inner);
                // A scalar subquery with a FROM needs an empty group or an aggregate of its own
                // (one over columns of a query around it is that query's, `levels`); anything
                // else can match nothing and hand back NULL, whatever its value is.
                let grouped = || crate::infer::aggregates(inner, self.dialect, self.trust, Some(&level), Some(&self.fields), &|n| level.column_type(n, self.columns));
                if crate::infer::one_row(select, inner, self.dialect, self.trust) || (crate::infer::keeps_one_row(select, inner, self.dialect, self.trust) && grouped()) {
                    shape
                } else {
                    force_nullable(shape)
                }
            }
            // A LATERAL subquery's is the column its FROM shows, one value.
            Some(NodeEnum::AExpr(a)) if self.edited && edits(a) && !self.stack.iter().any(|f| f.from_item) => {
                // What the walk drafts for its operands goes unread where the whole is one value.
                let mark = self.mark();
                self.object(expr).unwrap_or_else(|| {
                    self.rewind(mark);
                    self.leaf(expr)
                })
            }
            _ => self.leaf(expr),
        }
    }

    /// Where the drafts stand, to go back to with [`Builder::rewind`].
    fn mark(&self) -> Mark {
        Mark { drafts: self.drafts.len(), items: self.drafts.iter().map(|d| d.items.len()).collect() }
    }

    /// Back to where the drafts stood at `mark`, so that what the walk drafted since goes unread. The
    /// LATERAL reads it made still count ([`MAX_LATERAL`]), which bounds the work of every walk, those
    /// undone included.
    fn rewind(&mut self, mark: Mark) {
        self.drafts.truncate(mark.drafts);
        for (draft, items) in self.drafts.iter_mut().zip(mark.items) {
            draft.items.truncate(items);
            draft.unsure.retain(|&at| at < items);
            draft.written.retain(|&at| at < items);
        }
    }

    /// What each of a CASE's branches that is not NULL builds, each walked once, where every one is a
    /// value a choice may take ([`alternative`]). `None` where one is no such value, and the caller undoes
    /// what the walks drafted.
    fn alternatives(&mut self, branches: &[crate::branches::Branch]) -> Option<Vec<Shape>> {
        // A test that aggregates, or reads a window, is none a probe's WHERE takes.
        let depth = self.stack.len() - 1;
        let given = crate::branches::given(branches, |test| crate::infer::reads_one_row(test, self.trust) && !self.renamed_in_probe(test, depth));
        let built = branches.iter().zip(given).filter_map(|(branch, given)| Some((branch.value.filter(|value| !is_null_const(value))?, given)));
        built.map(|(value, given)| Some(self.branch(value, given)).filter(alternative)).collect()
    }

    /// A CASE of `branches` that builds `shape`, NULL where it takes a NULL one: one written so, or its
    /// missing `ELSE`, which is `ELSE NULL`. No row takes that where the `WHEN`s name every value a column
    /// keeps to ([`crate::implied::listed`]), but one the column is NULL in.
    fn or_null(&mut self, shape: Shape, branches: &[crate::branches::Branch]) -> Shape {
        if branches.iter().any(|branch| branch.value.is_some_and(is_null_const)) {
            return force_nullable(shape);
        }
        if branches.last().is_none_or(|branch| branch.value.is_some()) {
            return shape;
        }
        let failed: Vec<&Node> = branches.iter().filter_map(|branch| branch.failed.as_ref()).collect();
        let exhausted = self.stack.last().filter(|_| self.columns.lists()).and_then(|frame| {
            let level = Level::of(&frame.from, self.withs.last().unwrap_or(&Withs::default()), self.columns);
            crate::implied::exhausted(&level, self.columns, self.trust, &failed)
        });
        match exhausted {
            Some(column) => Shape::NullWith { shape: Box::new(shape), column: Box::new(self.leaf(column)) },
            None => force_nullable(shape),
        }
    }

    /// What a branch of a CASE builds, where each of `given` is TRUE of the row.
    fn branch(&mut self, arm: &Node, given: Vec<Node>) -> Shape {
        let depth = self.stack.len() - 1;
        let around = self.stack[depth].given.len();
        self.stack[depth].given.extend(given.into_iter().filter(|_| self.branches > 0));
        self.branches = self.branches.saturating_sub(1);
        let shape = self.walk(arm);
        self.stack[depth].given.truncate(around);
        shape
    }

    /// `coalesce(x, …)` where `head`, the shape of `x`, may be NULL: the first of its values that is
    /// not NULL, where every one it may reach builds JSON ([`is_constructor`]) and is a value a
    /// choice may take ([`alternative`]), each walked once. A NULL value is none of them, and the last
    /// it may reach is one never NULL, or the empty value after an aggregate, which is that aggregate
    /// where it is NULL ([`filled`]). `None` where a value is no such value; the caller undoes what
    /// the walks drafted.
    fn coalesced(&mut self, values: &[Node], head: Shape) -> Option<Shape> {
        if !alternative(&head) {
            return None;
        }
        let mut arms = vec![(&values[0], head)];
        for value in &values[1..] {
            let (node, last) = arms.last_mut().expect("the first value");
            if never_null(last) {
                break;
            }
            if let Some(full) = filled(last, node, value) {
                *last = full;
                break;
            }
            if is_null_const(value) {
                continue;
            }
            if !is_constructor(value, self.edited) {
                return None;
            }
            let shape = self.walk(value);
            if !alternative(&shape) {
                return None;
            }
            arms.push((value, shape));
        }
        Some(one_of(arms.into_iter().map(|(_, shape)| shape).collect(), true))
    }

    /// The arity of an aggregate whose items the walk reads. Besides JSON's, `array_agg(s)` of
    /// an item whose row has no type of the catalog's builds an array of those rows.
    fn aggregate_arity(&self, name: &str, f: &protobuf::FuncCall) -> Option<usize> {
        match self.dialect {
            Dialect::Postgres if name == ARRAY_AGG && f.args.len() == 1 && !f.agg_star && !f.func_variadic && self.anonymous_row(&f.args[0]) => Some(1),
            Dialect::Postgres => crate::infer::json_aggregate_arity(name),
            Dialect::Sqlite if name == "json_group_array" => Some(1),
            _ => None,
        }
    }

    /// The object an edit ([`edits`]) or an operand of one is: what a constructor builds or a whole
    /// row ([`builds_object`]), or what a jsonb `||` or `-` makes of two such where the operator is
    /// the built-in for jsonb. None for anything else: a user's operator, and an operand that builds
    /// no object (`to_jsonb(5)`, whose `||` is an array).
    fn object(&mut self, expr: &Node) -> Option<Shape> {
        let Some(NodeEnum::AExpr(a)) = expr.node.as_ref() else {
            let shape = self.walk(expr);
            return builds_object(&shape).then_some(shape);
        };
        // `jsonb || jsonb`, and `jsonb - text`, which an untyped key resolves to among `-`'s
        // overloads for jsonb, as a string literal prefers text.
        let trust = self.trust;
        let resolves = |name: &str, right: Operand| trust.resolves(resolution::Kind::Infix, name, &[Operand::Is(oid::JSONB), right]).is_some();
        match edit(a)? {
            Edit::Merge(left, right) if resolves("||", Operand::Is(oid::JSONB)) => {
                let left = Box::new(self.object(left)?);
                Some(Shape::Merge { left, right: Box::new(self.object(right)?) })
            }
            Edit::Without(object, key) if resolves("-", Operand::Unknown) => Some(Shape::Without { object: Box::new(self.object(object)?), key }),
            _ => None,
        }
    }

    /// `json[b]_strip_nulls(x)` of an `x` that is a JSON constructor ([`is_constructor`]) or a LATERAL
    /// subquery's column that builds JSON: what `x` builds, without its null keys. Of any other `x`
    /// the call is one value: it parses a literal and applies a user's cast to JSON, which no probe
    /// of `x` shows.
    fn strip(&mut self, f: &protobuf::FuncCall, expr: &Node) -> Shape {
        let Some(arg) = stripped_arg(f).filter(|arg| is_constructor(arg, self.edited) || self.reads_lateral(arg)) else { return self.leaf(expr) };
        // What the walk drafts for `x` goes unread where the call is the value.
        let mark = self.mark();
        match self.walk(arg) {
            shape if alternative(&shape) => Shape::Stripped(Box::new(shape)),
            _ => {
                self.rewind(mark);
                self.leaf(expr)
            }
        }
    }

    /// One value of `JSON_OBJECT` or `JSON_ARRAY`: its expression's shape, or nothing for one
    /// `FORMAT JSON` parses as JSON.
    fn json_value(&mut self, value: &protobuf::JsonValueExpr) -> Shape {
        match json_value_expr(value) {
            Some(raw) => self.walk(raw),
            None => Shape::Unknown,
        }
    }

    /// `array_to_json(ARRAY(SELECT x …))`, an array of the values of `x`, never NULL, and
    /// `array_to_json(array_agg(x))`, as `json_agg(x)` is. `array_to_json` of any other array, and
    /// its form with `pretty`, which is NULL for a NULL `pretty`, are values the build reads as
    /// they are.
    fn array_to_json(&mut self, f: &protobuf::FuncCall) -> Shape {
        let [arg] = f.args.as_slice() else { return Shape::Unknown };
        match arg.node.as_ref() {
            Some(NodeEnum::SubLink(s)) if s.sub_link_type == protobuf::SubLinkType::ArraySublink as i32 => {
                let Some(items) = s.subselect.as_deref().and_then(as_select).and_then(|select| self.query_target(select)) else { return Shape::Unknown };
                Shape::Array { items: Box::new(items), non_null: true, distinct: false, skips_nulls: false }
            }
            Some(NodeEnum::FuncCall(inner)) if crate::infer::builtin_name(&inner.funcname).is_some_and(|n| n == "array_agg" && self.trust.builtin(&n)) && inner.args.len() == 1 && !inner.func_variadic && !inner.agg_star => {
                let (items, non_null) = self.collect(&Aggregation::of_call(inner));
                Shape::Array { items: Box::new(items), non_null, distinct: inner.agg_distinct, skips_nulls: false }
            }
            _ => self.leaf(&Node { node: Some(NodeEnum::FuncCall(Box::new(f.clone()))) }),
        }
    }

    /// What `to_json(x)` or `to_jsonb(x)` writes of an `x` that is no whole row: what a field of an object
    /// holds of it, and NULL for a NULL, but for a Postgres array ([`Plan::written`]).
    fn written(&mut self, arg: &Node) -> Shape {
        if matches!(arg.node.as_ref(), Some(NodeEnum::SubLink(s)) if s.sub_link_type == protobuf::SubLinkType::ArraySublink as i32) {
            return Shape::Unknown;
        }
        let shape = self.walk(arg);
        if let Some((probe, index)) = value_read(&shape) {
            self.drafts[probe].written.push(index);
        }
        shape
    }

    /// What an aggregate call collects ([`Builder::aggregated`]), and whether it is never NULL: it
    /// has a row to collect, NULL inputs and all, and no FILTER to leave it none. An aggregate of a
    /// query every group of which holds a row ([`Builder::call_has_rows`]) has one, and so does a
    /// window call over a frame that always holds the current row. The windows are the top
    /// statement's.
    fn collect(&mut self, aggregation: &Aggregation) -> (Shape, bool) {
        let has_a_row = match aggregation.over {
            Some(over) => self.stack.len() == 1 && crate::infer::frame_holds_current_row(over, &self.stack[0].windows),
            None => aggregation.call.as_ref().is_some_and(|call| self.call_has_rows(call)),
        };
        // A plain aggregate of the top statement reads its argument from the rows before a
        // grouping set nulls them; a window call reads the grouped rows.
        let outer = self.under_aggregate;
        self.under_aggregate |= aggregation.over.is_none() && self.stack.len() == 1;
        let shape = self.aggregated(aggregation);
        self.under_aggregate = outer;
        (shape, has_a_row && aggregation.filter.is_none())
    }

    /// The shape of what `json_agg(x)` and its kin aggregate: `x`, the call's last argument, as
    /// `json_object_agg(k, x)`'s values are. Whose aggregate it is reads the whole call, a key too.
    fn aggregated(&mut self, aggregation: &Aggregation) -> Shape {
        let Some(value) = aggregation.value else { return Shape::Unknown };
        let depth = self.stack.len() - 1;
        // Its argument is read in the rows of the query that owns it, which passed that query's
        // WHERE; a window's in its query's rows, its output.
        let owner = if aggregation.over.is_none() { aggregation.call.as_ref().and_then(|call| self.owner(call)) } else { None };
        if let Some(at) = owner {
            self.stack[at].owned += 1;
        }
        // It reads other rows than the one a CASE around it tested.
        let given = std::mem::take(&mut self.stack[depth].given);
        // Only rows its FILTER passes reach its argument, whoever owns it: it is read in a context
        // of its own whose probe filters by it too, so `FILTER (WHERE p.id IS NOT NULL)` over a
        // LEFT JOIN reads `p` as a row that exists. The rows are the query's own, passed by its
        // WHERE and inner joins, only where the query owns the aggregate, or the query reads its
        // rows and it is a window.
        let items = match aggregation.filter {
            None => {
                self.in_aggregate += 1;
                let items = self.walk(value);
                self.in_aggregate -= 1;
                items
            }
            Some(filter) => {
                let own_rows = owner == Some(depth) || (aggregation.over.is_some() && self.reads(depth));
                let top = &self.stack[depth];
                self.next_ctx += 1;
                let frame = Frame { aggregate_filter: Some(filter.clone()), ..Frame::new(self.next_ctx, top.from.clone(), top.filter.clone()) };
                if !own_rows {
                    self.untested.insert(self.next_ctx);
                }
                // A window's FILTER reads the grouped rows, by their own columns and no aggregate, and
                // what the window reads there is read under the GROUP BY.
                if aggregation.over.is_some() {
                    self.opened.insert(self.next_ctx, top.ctx);
                }
                self.stack.push(frame);
                self.withs.push(self.withs.last().cloned().unwrap_or_default());
                let items = self.walk(value);
                self.withs.pop();
                self.stack.pop();
                items
            }
        };
        self.stack[depth].given = given;
        if let Some(at) = owner {
            self.stack[at].owned -= 1;
        }
        items
    }

    /// The shape of what a query's one target reads, in the query's own context ([`Builder::target`]):
    /// the items of `ARRAY(SELECT x …)` and of `JSON_ARRAY(SELECT x …)`. `None` where the walk
    /// cannot read it ([`reads_one_target`]).
    fn query_target(&mut self, select: &SelectStmt) -> Option<Shape> {
        if !reads_one_target(select) {
            return None;
        }
        let inner = single_target(select)?.val.as_deref()?;
        Some(self.subquery_target(select, inner).0)
    }

    /// A scalar or array subquery reads its target under its own FROM, even inside an aggregate.
    fn subquery_target(&mut self, select: &SelectStmt, inner: &Node) -> (Shape, Level) {
        let withs = self.withs.last().cloned().unwrap_or_default();
        let level = Level::of(&select.from_clause, &withs, self.columns).within(self.levels());
        self.next_ctx += 1;
        self.enter(select, &level, false);
        self.withs.push(withs);
        let rows = self.rows.take();
        self.rows = rows.as_ref().map(|r| r.under(&select.from_clause));
        let shape = self.nested_target(select, inner, &level);
        self.rows = rows;
        self.withs.pop();
        self.stack.pop();
        (shape, level)
    }

    /// Whether a value read where the builder stands may be NULL for a grouping set.
    fn nulled_by_grouping(&self) -> bool {
        self.grouping_sets && !self.under_aggregate
    }

    /// The JSON a column of a LATERAL subquery builds, where `expr` names one: `x.col` of such a
    /// subquery in the FROM where the builder stands whose target `col` is a JSON constructor, or
    /// a bare `col` of the one item a FROM holds. Nothing where the subquery is a set operation,
    /// selects a `*`, groups by grouping sets, or has a WITH of its own, which its probes could not
    /// carry, nor where two of its columns go by the name, which Postgres refuses.
    fn lateral_target(&self, expr: &Node) -> Option<Lateral> {
        let Some(NodeEnum::ColumnRef(c)) = expr.node.as_ref() else { return None };
        let names: Vec<&str> = c.fields.iter().map(|f| match f.node.as_ref() {
            Some(NodeEnum::String(s)) => Some(s.sval.as_str()),
            _ => None,
        }).collect::<Option<Vec<_>>>()?;
        let (alias, column) = match names.as_slice() {
            [column] => (None, *column),
            [alias, column] => (Some(*alias), *column),
            _ => return None,
        };
        let from = &self.stack.last()?.from;
        let mut items = Vec::new();
        for item in from {
            from_items(item, false, &mut items);
        }
        let (item, nulled) = match alias {
            Some(alias) => {
                let mut named = items.iter().filter(|(item, _)| item_alias(item).as_deref() == Some(alias));
                match (named.next(), named.next()) {
                    (Some(found), None) => *found,
                    _ => return None,
                }
            }
            None => match items.as_slice() {
                [only] if from.len() == 1 => *only,
                _ => return None,
            },
        };
        let Some(NodeEnum::RangeSubselect(r)) = item.node.as_ref() else { return None };
        if !r.lateral {
            return None;
        }
        let body = r.subquery.as_deref().and_then(as_select)?.clone();
        let set_op = body.op != protobuf::SetOperation::SetopNone as i32 && body.op != 0;
        // A `*`, `x.*` or `(row).*` moves the columns after it, which the alias's column list renames by their place.
        let star = body.target_list.iter().any(|t| matches!(t.node.as_ref(), Some(NodeEnum::ResTarget(rt)) if rt.val.as_deref().is_some_and(crate::infer::spreads)));
        if body.with_clause.is_some() || set_op || star || has_grouping_sets(&body) {
            return None;
        }
        let names = column_names(&body, &[alias_columns(r.alias.as_ref())])?;
        let mut hits = names.iter().enumerate().filter(|(_, n)| n.as_deref() == Some(column));
        let (Some((at, _)), None) = (hits.next(), hits.next()) else { return None };
        let target = match body.target_list.get(at)?.node.as_ref()? {
            NodeEnum::ResTarget(rt) => rt.val.as_deref()?.clone(),
            _ => return None,
        };
        let alias = r.alias.as_ref()?.aliasname.clone();
        is_constructor(&target, self.edited).then_some(Lateral { body, target, nulled, alias })
    }

    /// Whether `expr` is a column of a LATERAL subquery that builds JSON ([`Builder::lateral_target`]),
    /// alone, under a cast to JSON or `json[b]_strip_nulls`, or first in a `coalesce`
    /// (`coalesce(x.items, '[]')`).
    fn reads_lateral(&self, expr: &Node) -> bool {
        match expr.node.as_ref() {
            Some(NodeEnum::CoalesceExpr(c)) => c.args.first().is_some_and(|first| self.reads_lateral(first)),
            Some(NodeEnum::TypeCast(t)) => casts_to_json(t) && t.arg.as_deref().is_some_and(|arg| self.reads_lateral(arg)),
            Some(NodeEnum::FuncCall(f)) => self.edited && stripped_arg(f).is_some_and(|arg| self.reads_lateral(arg)),
            _ => self.lateral_target(expr).is_some(),
        }
    }

    /// What a LATERAL subquery's target builds, read in the subquery's own context: its FROM and
    /// WHERE, with every FROM around it for its correlated columns. An outer join that can null
    /// the subquery, or a grouping set of the statement, makes the value nullable.
    fn lateral(&mut self, l: Lateral) -> Shape {
        self.laterals += 1;
        if self.laterals > MAX_LATERAL {
            return Shape::Unknown;
        }
        let nulled = l.nulled || self.nulled_by_grouping();
        let withs = self.withs.last().cloned().unwrap_or_default();
        // A correlated column of the subquery is one of an item left of it, which is all it can
        // read: the wider probe reads those alone, since the join that reads the subquery, an
        // outer one above all, would null the subquery's own relations there.
        let parent = self.stack.len() - 1;
        let around = self.stack[parent].from.clone();
        if let Some(left) = left_of(&around, &l.alias) {
            self.stack[parent].from = left;
        }
        self.next_ctx += 1;
        let level = Level::of(&l.body.from_clause, &withs, self.columns);
        self.enter(&l.body, &level, true);
        self.withs.push(withs);
        let rows = self.rows.take();
        // The subquery's rows are its own, which no grouping set of the statement's nulls.
        let (grouping_sets, under_aggregate) = (self.grouping_sets, self.under_aggregate);
        self.grouping_sets = false;
        let shape = self.nested_target(&l.body, &l.target, &level);
        self.grouping_sets = grouping_sets;
        self.under_aggregate = under_aggregate;
        self.rows = rows;
        self.withs.pop();
        self.stack.pop();
        self.stack[parent].from = around;
        if nulled {
            force_nullable(shape)
        } else {
            shape
        }
    }

    /// A whole row by its alias: the old or the new row of a RETURNING is the target relation's
    /// row, or NULL where the statement has no such row.
    fn whole(&mut self, alias: &str) -> Shape {
        let Some((target, missing)) = self.rows.as_ref().and_then(|r| r.whole(alias)).map(|(target, missing)| (target.to_string(), missing)) else { return self.row_or_value(alias) };
        let row = self.row(&target);
        if missing { force_nullable(row) } else { row }
    }

    /// `alias.*`, where the alias may be a function's: a function that returns one value of no
    /// row type gives that value for it (`makeWholeRowVar`), which its row's describe does not
    /// tell from a row of one column. So the same reference read as a value says which it is:
    /// `coalesce` of one argument is that argument, and reads `alias.*` as an expression does.
    /// Its type also names the row's fields where an alias renames the item's columns: a row of a
    /// named type (a table's, a view's, a function's that returns one) keeps the type's own names,
    /// which `alias.*` in a select list does not show.
    fn row_or_value(&mut self, alias: &str) -> Shape {
        let row = self.row(alias);
        let (Shape::Row { probe }, true) = (&row, self.one_function(alias) || self.renamed(alias)) else { return row };
        let probe = *probe;
        let star = star_of(alias);
        let whole = Node { node: Some(NodeEnum::CoalesceExpr(Box::new(protobuf::CoalesceExpr { args: vec![star], location: -1, ..Default::default() }))) };
        // Whether a function's value is NULL is not read: it is a value the function returned.
        let value = force_nullable(self.leaf(&whole));
        Shape::RowOrValue { row: Some(probe), value: Box::new(value) }
    }

    /// What a query's one target reads. As a value a star (`s.*`) is its item's row
    /// ([`Builder::whole`]), but in a select list it is the item's columns: the value of the one
    /// column it must have there, of a type the build doesn't read. Over a function that returns no
    /// row, that column is the value it returns, which its star reads as a value too.
    fn target(&mut self, target: &Node) -> Shape {
        match (self.walk(target), star_alias(target)) {
            (shape, None) | (shape @ Shape::Unknown, _) => shape,
            (Shape::RowOrValue { value, .. }, _) => Shape::RowOrValue { row: None, value },
            _ => Shape::Nullable(Box::new(Shape::Unknown)),
        }
    }

    /// Whether the innermost FROM with an item of this name reads it from one function with no
    /// ordinality column: any other item's whole row is a row, whatever it holds.
    fn one_function(&self, alias: &str) -> bool {
        self.stack.iter().rev().find_map(|f| f.from.iter().find_map(|item| function_item(item, alias))).unwrap_or(false)
    }

    /// Whether the innermost FROM with an item of this name gives a table or a function its own
    /// names for their columns (`comments c (a, b)`).
    fn renamed(&self, alias: &str) -> bool {
        self.stack.iter().rev().find_map(|f| f.from.iter().find_map(|item| renamed_item(item, alias))).unwrap_or(false)
    }

    /// One value expression, as a column of the probe for the constructor's own `FROM` context,
    /// narrowed by each query on the way to it whose rows it is read over ([`Builder::read_over`]).
    fn leaf(&mut self, expr: &Node) -> Shape {
        // A star expands to several columns of the probe, so it cannot be one of them.
        if crate::infer::spreads(expr) {
            return Shape::Unknown;
        }
        if let Some(n) = param_number(expr) {
            return Shape::Param(n);
        }
        // A probe holds no WINDOW clause, so a window the expression names is written in it.
        let depth = self.stack.len() - 1;
        let inline = crate::infer::windows_inline(expr, &self.stack[depth].windows);
        let (named, expr) = (expr, inline.as_ref().unwrap_or(expr));
        // EXISTS is true or false whatever its subquery reads: a placeholder, or a row no probe has.
        let expr = &without_exists(expr);
        // A probe binds nothing, so an expression reading a placeholder cannot go in one, nor can one
        // that calls a function over a window in a place none is written in, nor one whose subquery reads
        // a RETURNING's old or new row. `x IN (SELECT …)` is true or false like EXISTS, or NULL.
        let unread = |rows: &Rows| qualifiers(&rows.rewrite(expr, &|name| self.no_column(name)).0).iter().any(|name| rows.whole(name).is_some());
        if contains_param(expr) || (!self.stack[depth].windows.is_empty() && names_window(expr)) || self.rows.as_ref().is_some_and(unread) {
            return if tests_subquery(expr) { force_nullable(self.leaf(&exists_nothing())) } else { Shape::Unknown };
        }
        // An expression of a query's own outside its aggregates' arguments may aggregate, so it
        // goes in the probe that carries the query's GROUP BY. A bare column is valid without it,
        // and stays beside the arguments.
        let grouped = self.outside_aggregates(depth) && !matches!(expr.node, Some(NodeEnum::ColumnRef(_)));
        let draft = |expr: &Node| {
            let (read_over, aggregates, held) = self.read_over(expr);
            let given = !self.stack[depth].given.is_empty() && crate::infer::reads_one_row(expr, self.trust);
            let mut draft = Draft { grouped, aggregates, held, ..self.drafted(&read_over, None, given) };
            // A bare name the probe over this FROM alone would read as something else is read over
            // this FROM and every one around it, as one: a column there is a column before an item's
            // row, as in the statement. So is a value that names an item of one around, apart from
            // those read over this FROM alone, whose bare names two items may show there.
            if self.renamed_in_probe(expr, depth) || (draft.wider.is_some() && self.reads_around(expr, depth)) {
                draft.from = draft.wider.take()?;
                draft.widened = true;
            }
            Some(draft)
        };
        let Some(mut wanted) = draft(expr) else { return Shape::Unknown };
        // A window may aggregate or name a column of a FROM around, where its call alone does not. The
        // server may refuse that beside the values read so, as a column of the window that no GROUP BY
        // of the probe holds, so the value is read apart from them.
        wanted.home = inline.as_ref().and_then(|_| draft(named)).filter(|home| !home.shares(&wanted)).map(Box::new);
        // A value of both an aggregate and a column is valid only under its GROUP BY, which no probe can
        // carry where it may name a column of the select list ([`names_output`]), nor where the probe
        // may read the FROMs around its query too ([`Draft::wider`]), whose names the GROUP BY may then
        // read otherwise, or which the value may read a column of. There it has a probe of its own, so
        // that it costs no other value its type; anywhere else its probe carries the GROUP BY.
        if wanted.aggregates && !grouped && self.reads_beside_aggregates(expr) && (wanted.wider.is_some() || wanted.widened || !self.groups.contains_key(self.opened.get(&wanted.ctx).unwrap_or(&wanted.ctx))) {
            wanted.ctx = self.apart(wanted.ctx);
        }
        // A RETURNING's old and new rows are no relation a probe can select from: the expression
        // reads the target relation's columns in their place, and is NULL where it reads a row
        // the statement may not have.
        let (expr, missing) = match &self.rows {
            Some(rows) => rows.rewrite(expr, &|name| self.no_column(name)),
            None => (expr.clone(), false),
        };
        // Values whose probes would read the same FROM, narrowed the same way, share one.
        let probe = match self.drafts.iter().position(|d| d.shares(&wanted)) {
            Some(i) => i,
            None => self.push_draft(wanted),
        };
        let index = self.drafts[probe].items.len();
        let in_step = self.stack[depth].lockstep && crate::infer::set_calls(&expr, self.trust) > 0;
        // A column is NULL whole, and what else reads one may hold its NULL inside.
        let nulled = missing || in_step || self.nulled_by_grouping();
        if nulled && !matches!(expr.node, Some(NodeEnum::ColumnRef(_))) {
            self.drafts[probe].unsure.push(index);
        }
        self.drafts[probe].items.push(expr);
        let shape = Shape::Column { probe, index };
        if nulled {
            Shape::Nullable(Box::new(shape))
        } else {
            shape
        }
    }

    /// A context id of its own over what `ctx` reads, whose probe carries the query's GROUP BY where a
    /// value needs it ([`Builder::opened`]).
    fn apart(&mut self, ctx: usize) -> usize {
        self.next_ctx += 1;
        let query = *self.opened.get(&ctx).unwrap_or(&ctx);
        self.opened.insert(self.next_ctx, query);
        self.next_ctx
    }

    /// Whether the walk stands in the select list of the query at `at` that groups or aggregates,
    /// outside the arguments of its aggregates.
    fn outside_aggregates(&self, at: usize) -> bool {
        let inside = if at == self.stack.len() - 1 { self.in_aggregate > 0 } else { self.stack[at].owned > 0 };
        !inside && self.groups.contains_key(&self.stack[at].ctx)
    }

    /// Whether a plain aggregate where the walk stands, as its JSON holds it, has a row in every
    /// group: the query that owns it ([`Builder::owner`]) holds one in each ([`Frame::nonempty`]).
    /// One of a query around a subquery reads that query's rows, whatever the subquery's groups
    /// hold.
    fn call_has_rows(&self, call: &Value) -> bool {
        let depth = self.stack.len() - 1;
        self.owner(call).is_some_and(|at| self.stack[at].nonempty && self.trust.keeps_owner(at, depth))
    }

    /// The target is outside its own aggregates. Where every call is its own the whole target
    /// may share its GROUP BY. Otherwise only a probe of its own calls that needs the grouping
    /// (`id + sum(cost)`) can carry it: an outer aggregate must not read the subquery's groups.
    fn nested_target(&mut self, select: &SelectStmt, inner: &Node, level: &Level) -> Shape {
        let ctx = self.next_ctx;
        let first = self.drafts.len();
        let group = match self.group_of(select, level) {
            Some(keys) if level.owns_every_call(inner) => {
                self.groups.insert(ctx, keys);
                None
            }
            other => other,
        };
        let in_aggregate = std::mem::take(&mut self.in_aggregate);
        let shape = self.target(inner);
        self.in_aggregate = in_aggregate;
        if let Some(group) = group.filter(|g| !g.is_empty()) {
            // The mixed expressions already have probes of their own ([`Builder::leaf`]).
            for i in first..self.drafts.len() {
                let d = &self.drafts[i];
                if self.opened.get(&d.ctx) == Some(&ctx) && d.aggregates && d.items.iter().any(|x| self.reads_beside_aggregates(x)) && d.items.iter().all(|x| level.owns_every_call(x)) {
                    self.groups.insert(d.ctx, group.clone());
                    self.drafts[i].grouped = true;
                }
            }
        }
        shape
    }

    /// The GROUP BY a query's own expressions are read under: its own, where it names no column of
    /// its select list, or none where it aggregates without one.
    fn group_of(&self, select: &SelectStmt, level: &Level) -> Option<Vec<Node>> {
        if crate::infer::empty_group(select, self.dialect) {
            return Some(Vec::new());
        }
        if !select.group_clause.is_empty() {
            return (!has_grouping_sets(select) && !select.group_clause.iter().any(|g| names_output(g, &select.target_list))).then(|| select.group_clause.clone());
        }
        aggregating(&select.target_list, self.dialect, self.trust, &self.fields, level, self.columns).then(Vec::new)
    }

    /// Whether a bare name in `expr` may read something else in the probe at `at` than in the
    /// statement. The probe reads it over that FROM alone, so a name that may be a column of a FROM
    /// around that one, and is no column of this one for certain, may be the whole row of an item
    /// here or in a subquery of `expr` in the probe (`p` of `posts p` inside a query over `users`,
    /// which has a column `p`): a name is a column of any FROM in scope before it is an item's row.
    fn renamed_in_probe(&self, expr: &Node, at: usize) -> bool {
        let from = &self.stack[at].from;
        if self.ahead || at == 0 || from.is_empty() {
            return false;
        }
        let names = bare_names(expr);
        if names.is_empty() {
            return false;
        }
        let here = Level::of(from, &self.withs[at], self.columns);
        // An aggregate's FILTER reads the same FROM again, which is no FROM around it.
        let around: Vec<Level> = self.stack[..at].iter().zip(&self.withs).filter(|(f, _)| f.from != *from).map(|(f, withs)| Level::of(&f.from, withs, self.columns)).collect();
        names.iter().any(|n| !here.shows(n) && around.iter().any(|l| !l.lacks(n)))
    }

    /// Whether `expr` qualifies a name by an item of a FROM around the one at `at`, and by none of that
    /// FROM's own (`p.id` in a subquery over `posts`), which a probe over that FROM alone cannot read.
    fn reads_around(&self, expr: &Node, at: usize) -> bool {
        if at == 0 || self.stack[at].from.is_empty() {
            return false;
        }
        let names = qualifiers(expr);
        let level = |at: usize| Level::of(&self.stack[at].from, &self.withs[at], self.columns);
        !names.is_empty() && {
            let (here, around): (Level, Vec<Level>) = (level(at), (0..at).map(level).collect());
            names.iter().any(|name| here.names(name) == Some(false) && around.iter().any(|l| l.names(name) == Some(true)))
        }
    }

    /// Whether `expr` is a bare name that is no column but the whole row of an item whose row is of
    /// no type the catalog has (`s` of a derived table `s`), which describes as `record`, of no
    /// fields, and which a probe of `s.*` reads field by field. A table's row describes as the
    /// table's type, with its columns.
    fn anonymous_row(&self, expr: &Node) -> bool {
        bare_alias(expr).is_some_and(|alias| self.levels().iter().any(|level| level.names_anonymous(&alias)) && self.no_column(&alias))
    }

    /// Whether a target of the statement's own is such a row at a SQL position, which the describe
    /// types `record` or `record[]` ([`Builder::anonymous_row`]): the row itself, an `array_agg` of
    /// it, under a `coalesce`, or as a scalar subquery's one target over its own FROM.
    fn reads_anonymous_row(&self, expr: &Node) -> bool {
        match expr.node.as_ref() {
            Some(NodeEnum::ColumnRef(_)) => self.anonymous_row(expr),
            Some(NodeEnum::FuncCall(f)) => is_array_agg(expr) && f.args.first().is_some_and(|a| self.anonymous_row(a)),
            Some(NodeEnum::CoalesceExpr(c)) => c.args.first().is_some_and(|a| self.reads_anonymous_row(a)),
            // `array(select c from (…) c)`: an array of the whole rows of its own FROM.
            Some(NodeEnum::SubLink(s)) if s.sub_link_type == protobuf::SubLinkType::ArraySublink as i32 => self.array_of_rows(s),
            Some(NodeEnum::SubLink(s)) if s.sub_link_type == protobuf::SubLinkType::ExprSublink as i32 => {
                let Some(select) = s.subselect.as_deref().and_then(as_select).filter(|s| s.with_clause.is_none()) else { return false };
                let Some(inner) = single_target(select).and_then(|rt| rt.val.as_deref()) else { return false };
                let level = Level::of(&select.from_clause, self.withs.last().unwrap_or(&Withs::default()), self.columns);
                let row = |a: &Node| bare_alias(a).is_some_and(|alias| level.names_anonymous(&alias) && level.lacks(&alias));
                match inner.node.as_ref() {
                    Some(NodeEnum::FuncCall(f)) => is_array_agg(inner) && f.args.first().is_some_and(row),
                    Some(NodeEnum::CoalesceExpr(c)) => c.args.first().is_some_and(|a| is_array_agg(a) && matches!(a.node.as_ref(), Some(NodeEnum::FuncCall(f)) if f.args.first().is_some_and(row))),
                    _ => row(inner),
                }
            }
            _ => false,
        }
    }

    /// Whether an `ARRAY(SELECT c FROM … c)` collects the whole rows of an item of its own FROM whose row is of no type the catalog has, where the name is no column of that FROM.
    fn array_of_rows(&self, s: &protobuf::SubLink) -> bool {
        let Some(select) = s.subselect.as_deref().and_then(as_select).filter(|s| reads_one_target(s)) else { return false };
        let Some(inner) = single_target(select).and_then(|rt| rt.val.as_deref()) else { return false };
        let level = Level::of(&select.from_clause, self.withs.last().unwrap_or(&Withs::default()), self.columns);
        // A name that is a column of any FROM in scope is that column, before an item's whole row.
        bare_alias(inner).is_some_and(|alias| level.names(&alias) == Some(true) && level.lacks(&alias) && !self.ahead && self.no_column(&alias))
    }

    /// Whether no FROM in scope shows a column of this name, for certain.
    fn no_column(&self, name: &str) -> bool {
        self.ahead || self.levels().iter().all(|level| level.lacks(name))
    }

    /// The FROM of each query on the way to where the walk stands, outermost first.
    fn levels(&self) -> Vec<Level> {
        self.stack.iter().zip(&self.withs).map(|(f, withs)| Level::of(&f.from, withs, self.columns)).collect()
    }

    /// `to_jsonb(u)`: a probe of its own, selecting `u.*`, so the row's own columns are the shape.
    fn row(&mut self, alias: &str) -> Shape {
        // A grouping set nulls the grouping columns of a row, which a probe's row type never shows.
        if self.nulled_by_grouping() {
            return Shape::Unknown;
        }
        let star = star_of(alias);
        let draft = self.drafted(&self.read_over(&star).0, Some(alias.to_string()), true);
        let probe = self.push_draft(draft);
        self.drafts[probe].items.push(star);
        Shape::Row { probe }
    }

    /// Opens the context of a nested SELECT, numbered `next_ctx`: untested where it may return a
    /// row its WHERE never passed ([`crate::infer::untested`]), and with its WHERE where it is a
    /// FROM item (`from_item`).
    fn enter(&mut self, select: &SelectStmt, level: &Level, from_item: bool) {
        if crate::infer::untested(select, None, self.trust, Some(level)) {
            self.untested.insert(self.next_ctx);
        }
        let filter = select.where_clause.as_deref().filter(|_| from_item).cloned();
        let nonempty = self.dialect == Dialect::Postgres && crate::infer::nonempty_input(select, self.trust, Some(level));
        let lockstep = crate::infer::select_lockstep(select, self.dialect, self.trust);
        self.stack.push(Frame { from_item, nonempty, lockstep, windows: select.window_clause.clone(), ..Frame::new(self.next_ctx, select.from_clause.clone(), filter) });
    }

    /// The query on the way to where the walk stands that owns an aggregate call, as its JSON
    /// holds it ([`crate::levels::owner`]). Postgres takes no aggregate in a query's FROM that is
    /// that query's, so no query whose FROM the walk went down through owns it: where that is
    /// every query around, the innermost one does.
    fn owner(&self, call: &Value) -> Option<usize> {
        let depth = self.stack.len() - 1;
        let through_from = |at: usize| at < depth && self.stack[at + 1].from_item;
        if (0..depth).all(through_from) {
            return Some(depth);
        }
        crate::levels::owner(call, &self.levels()).filter(|&at| !through_from(at))
    }

    /// Whether the value where the walk stands is read over the rows of the query at `at`, which
    /// passed its WHERE and its inner joins' ON: a query that returns no row its WHERE never passed
    /// always is, and an untested one only inside the arguments of an aggregate it owns
    /// ([`crate::infer::untested`]).
    fn reads(&self, at: usize) -> bool {
        self.stack[at].owned > 0 || !self.untested.contains(&self.stack[at].ctx)
    }

    /// Per query on the way to where the walk stands, outermost first, whether `expr` there is read
    /// over that query's rows: where the query reads its rows ([`Builder::reads`]), or owns an
    /// aggregate `expr` calls outside its subqueries, whose arguments it reads them for. And
    /// whether `expr` calls an aggregate for certain, which no probe of a value that calls none
    /// can hold beside it without the GROUP BY that value has none of. And whether every call that
    /// may aggregate there belongs to a query every group of which holds a row
    /// ([`Builder::call_has_rows`]), where one surely aggregates.
    fn read_over(&self, expr: &Node) -> (Vec<bool>, bool, bool) {
        fn calls<'v>(v: &'v Value, out: &mut Vec<(&'v str, &'v Value)>) {
            match v {
                Value::Object(map) => {
                    for (key, child) in map {
                        match key.as_str() {
                            "SubLink" => {
                                if let Some(test) = child.get("testexpr") {
                                    calls(test, out);
                                }
                            }
                            "JsonArrayQueryConstructor" => {}
                            key if crate::levels::windowed(key, child).is_some() => {
                                out.push((key, child));
                                calls(child, out);
                            }
                            _ => calls(child, out),
                        }
                    }
                }
                Value::Array(items) => items.iter().for_each(|i| calls(i, out)),
                _ => {}
            }
        }
        let tree = serde_json::to_value(expr).unwrap_or_default();
        let mut found = Vec::new();
        calls(&tree, &mut found);
        // A call that is no window's is an aggregate by its syntax where SQL/JSON's, and by its name
        // where a function's, which may or surely aggregate.
        let aggregate = |(key, call): &(&str, &Value), surely: bool| {
            crate::levels::windowed(key, call) == Some(false) && match *key {
                "FuncCall" if surely => crate::infer::surely_aggregate(call, self.trust),
                "FuncCall" => crate::infer::may_aggregate(call, self.trust),
                _ => !surely || self.trust.sql_json_aggregates(),
            }
        };
        let held = found.iter().filter(|c| aggregate(*c, false)).all(|(_, call)| self.call_has_rows(call));
        let aggregates: Vec<&Value> = found.iter().filter(|c| aggregate(*c, true)).map(|(_, call)| *call).collect();
        let owners: Vec<usize> = aggregates.iter().filter_map(|f| self.owner(f)).collect();
        ((0..self.stack.len()).map(|at| self.reads(at) || owners.contains(&at)).collect(), !aggregates.is_empty(), held && !aggregates.is_empty())
    }

    /// Whether `expr` reads a column of its own query beside a call that surely aggregates there: each
    /// outside every query nested in it, and the column outside every call that may aggregate. A
    /// type's modifier (`geometry(Point)`) is written as a column and is none.
    fn reads_beside_aggregates(&self, expr: &Node) -> bool {
        fn read(v: &Value, trust: &Trust, found: &mut (bool, bool)) {
            match v {
                Value::Object(map) => {
                    for (key, child) in map {
                        match key.as_str() {
                            "ColumnRef" => found.0 = true,
                            "SubLink" => child.get("testexpr").into_iter().for_each(|test| read(test, trust, found)),
                            "SelectStmt" | "typmods" => {}
                            "JsonArrayAgg" | "JsonObjectAgg" if crate::levels::windowed(key, child) == Some(false) => found.1 |= trust.sql_json_aggregates(),
                            "FuncCall" if crate::infer::surely_aggregate(child, trust) => found.1 = true,
                            "FuncCall" if crate::infer::may_aggregate(child, trust) => {}
                            _ => read(child, trust, found),
                        }
                    }
                }
                Value::Array(items) => items.iter().for_each(|i| read(i, trust, found)),
                _ => {}
            }
        }
        let mut found = (false, false);
        if let Ok(tree) = serde_json::to_value(expr) {
            read(&tree, self.trust, &mut found);
        }
        found == (true, true)
    }

    /// The probe of the query where the walk stands: its FROM, and for a correlated value every FROM
    /// around it. A query whose rows the value is not read over (`read_over`) narrows nothing
    /// there: its WHERE is left out and its inner joins are read as LEFT joins, while its FROM
    /// stays for the columns of queries around it the value names. What a CASE around the value holds of
    /// its row (`given`) holds whatever rows the query reads.
    fn drafted(&self, read_over: &[bool], row: Option<String>, given: bool) -> Draft {
        let depth = self.stack.len() - 1;
        let Frame { ctx, from, filter, aggregate_filter, given: held, .. } = &self.stack[depth];
        let (ctx, from) = (*ctx, from.clone());
        let around: Vec<Node> = filter.iter().filter(|_| read_over[depth]).chain(aggregate_filter).cloned().collect();
        let plain = (given && !held.is_empty()).then(|| crate::branches::all(around.clone()));
        let filter = crate::branches::all(around.into_iter().chain(held.iter().filter(|_| plain.is_some()).cloned()).collect());
        let narrowing = |at: usize, item: Node| if read_over[at] { item } else { untested_joins(item) };
        // The FROMs around come first, outermost first, and each subquery of one inside the top
        // statement's is LATERAL: one may read a query around it (`(SELECT … FROM (SELECT … WHERE
        // c.post_id = p.id) c)`), which in the probe is an item left of it. An aggregate's FILTER
        // reads its FROM again, which is no FROM around it.
        let mut wider: Vec<Node> = Vec::new();
        for (d, around) in self.stack[..depth].iter().enumerate() {
            if around.from != from {
                wider.extend(around.from.iter().cloned().map(|item| narrowing(d, item)).map(|item| if d == 0 { item } else { lateral_item(item) }));
            }
        }
        // Wrapped, the FROM keeps its subqueries as they are: one made LATERAL there would read an
        // item beside it before a query around it.
        let inner = (depth > 0 && !wider.is_empty() && from.iter().any(correlated_on)).then_some(wider.len());
        let from: Vec<Node> = from.into_iter().map(|item| narrowing(depth, item)).collect();
        wider.extend(from.iter().cloned().map(|item| if depth == 0 || inner.is_some() { item } else { lateral_item(item) }));
        // A subquery with no `FROM` of its own only ever resolves against the enclosing one.
        let (from, wider) = if from.is_empty() && !wider.is_empty() { (wider, None) } else { (from, Some(wider)) };
        let wider = wider.filter(|w| w.len() != from.len());
        let inner = inner.filter(|_| wider.is_some());
        Draft { ctx, row, from, filter, plain, wider, inner, grouped: false, aggregates: false, held: false, home: None, widened: false, items: Vec::new(), unsure: Vec::new(), written: Vec::new() }
    }

    /// A probe to describe. A statement has as many as the contexts and the whole rows it writes, so
    /// that no column's types cost another's.
    fn push_draft(&mut self, draft: Draft) -> usize {
        self.drafts.push(draft);
        self.drafts.len() - 1
    }
}

/// The target list, `FROM` context, and `WITH` clause the top statement's result columns live in:
/// the statement's own lists, but for a write's `FROM`, which holds its target too.
pub fn top_context(top: &NodeEnum) -> Option<(&[Node], Vec<Node>, Option<&protobuf::WithClause>)> {
    match top {
        NodeEnum::SelectStmt(s) => {
            // A set operation hides which arm produced a column; the build degrades there anyway.
            if s.op != protobuf::SetOperation::SetopNone as i32 && s.op != 0 {
                return None;
            }
            Some((&s.target_list, s.from_clause.clone(), s.with_clause.as_ref()))
        }
        NodeEnum::InsertStmt(s) => {
            Some((returning(&s.returning_clause), relation_from(s.relation.as_ref(), &[]), s.with_clause.as_ref()))
        }
        NodeEnum::UpdateStmt(s) => {
            Some((returning(&s.returning_clause), relation_from(s.relation.as_ref(), &s.from_clause), s.with_clause.as_ref()))
        }
        NodeEnum::DeleteStmt(s) => {
            Some((returning(&s.returning_clause), relation_from(s.relation.as_ref(), &s.using_clause), s.with_clause.as_ref()))
        }
        // A MERGE's RETURNING reads the target and the source, and the source is no row at all
        // where the MERGE acts on a target row the source does not match.
        NodeEnum::MergeStmt(s) => {
            let source: Vec<Node> = s.source_relation.as_deref().cloned().into_iter().collect();
            Some((returning(&s.returning_clause), Rows::of(top)?.from(s.relation.as_ref()?, &source), s.with_clause.as_ref()))
        }
        _ => None,
    }
}

/// Whether a write's target goes by the name of one of its WITH queries, which a probe carrying
/// the clause would read in place of the table.
pub(crate) fn target_named_by_with(top: &NodeEnum, with: Option<&protobuf::WithClause>) -> bool {
    let relation = match top {
        NodeEnum::InsertStmt(s) => s.relation.as_ref(),
        NodeEnum::UpdateStmt(s) => s.relation.as_ref(),
        NodeEnum::DeleteStmt(s) => s.relation.as_ref(),
        NodeEnum::MergeStmt(s) => s.relation.as_ref(),
        _ => None,
    };
    let (Some(relation), Some(with)) = (relation, with) else { return false };
    relation.schemaname.is_empty() && with.ctes.iter().any(|c| matches!(c.node.as_ref(), Some(NodeEnum::CommonTableExpr(c)) if c.ctename == relation.relname))
}

/// A RETURNING clause's expressions: PostgreSQL 18 holds them beside the clause's `WITH (OLD AS …,
/// NEW AS …)` options, where earlier parsers had the bare list.
pub(crate) fn returning(clause: &Option<protobuf::ReturningClause>) -> &[Node] {
    clause.as_ref().map_or(&[], |c| &c.exprs)
}

/// A DML statement's `RETURNING` reads the target relation plus whatever it joined in.
fn relation_from(relation: Option<&protobuf::RangeVar>, extra: &[Node]) -> Vec<Node> {
    let mut out = Vec::new();
    if let Some(r) = relation {
        out.push(Node { node: Some(NodeEnum::RangeVar(r.clone())) });
    }
    out.extend(extra.iter().cloned());
    out
}

/// Whether a SELECT groups by grouping sets: `ROLLUP`, `CUBE` or `GROUPING SETS`.
pub(crate) fn has_grouping_sets(s: &SelectStmt) -> bool {
    s.group_clause.iter().any(|g| matches!(g.node, Some(NodeEnum::GroupingSet(_))))
}

/// Whether this expression is a JSON constructor the build speaks for, rather than an ordinary
/// expression that happens to be typed json: with `edited`, an edit of an object too ([`edits`]).
fn is_constructor(expr: &Node, edited: bool) -> bool {
    match expr.node.as_ref() {
        Some(NodeEnum::FuncCall(f)) => {
            let name = func_name(f).unwrap_or_default();
            OBJECT_FNS.contains(&name.as_str()) || json_aggregate(&name) || ROW_FNS.contains(&name.as_str()) || TUPLE_FNS.contains(&name.as_str()) || name == ARRAY_TO_JSON || (edited && stripped_arg(f).is_some_and(|a| is_constructor(a, edited)))
        }
        Some(NodeEnum::JsonObjectConstructor(_) | NodeEnum::JsonArrayConstructor(_) | NodeEnum::JsonObjectAgg(_) | NodeEnum::JsonArrayAgg(_) | NodeEnum::JsonArrayQueryConstructor(_)) => true,
        Some(NodeEnum::CoalesceExpr(c)) => c.args.iter().find(|a| !is_null_const(a)).is_some_and(|a| is_constructor(a, edited)),
        Some(NodeEnum::TypeCast(t)) => casts_to_json(t) && t.arg.as_deref().is_some_and(|a| is_constructor(a, edited)),
        Some(NodeEnum::CaseExpr(c)) => case_builds(c, edited),
        Some(NodeEnum::AExpr(a)) => edited && edits(a),
        Some(NodeEnum::SubLink(s)) => {
            s.sub_link_type == protobuf::SubLinkType::ExprSublink as i32
                && s.subselect
                    .as_deref()
                    .and_then(as_select)
                    .and_then(single_target)
                    .and_then(|rt| rt.val.clone())
                    .is_some_and(|v| is_constructor(&v, edited))
        }
        _ => false,
    }
}

/// The `x` of `json[b]_strip_nulls(x)`. Postgres 18's second argument strips the null items of arrays
/// too, whatever its value is, and an argument by name or `VARIADIC` is no plain call.
fn stripped_arg(f: &protobuf::FuncCall) -> Option<&Node> {
    match f.args.as_slice() {
        [arg] if func_name(f).is_some_and(|n| STRIP_FNS.contains(&n.as_str())) && !f.func_variadic && !matches!(arg.node, Some(NodeEnum::NamedArgExpr(_))) => Some(arg),
        _ => None,
    }
}

/// Whether an expression is the built-in `to_json(x)` or `to_jsonb(x)`, whose shape is that of `x` as JSON
/// holds it, where a value of `x`'s own type is one the describe reads.
fn writes_value(expr: &Node, trust: &Trust) -> bool {
    let Some(NodeEnum::FuncCall(f)) = expr.node.as_ref() else { return false };
    f.args.len() == 1 && crate::infer::builtin_name(&f.funcname).is_some_and(|name| ["to_json", "to_jsonb"].contains(&name.as_str()) && trust.builtin(&name))
}

/// An operator jsonb edits an object by ([`edits`]).
enum Edit<'n> {
    /// `a || b`.
    Merge(&'n Node, &'n Node),
    /// `a - 'key'`.
    Without(&'n Node, String),
}

/// `a || b`, or `a - 'key'` for a string literal every server reads alike ([`as_written`]).
fn edit(a: &protobuf::AExpr) -> Option<Edit<'_>> {
    if a.kind != protobuf::AExprKind::AexprOp as i32 {
        return None;
    }
    let (left, right) = (a.lexpr.as_deref()?, a.rexpr.as_deref()?);
    match crate::infer::builtin_name(&a.name)?.as_str() {
        "||" => Some(Edit::Merge(left, right)),
        "-" => Some(Edit::Without(left, string_const(right).filter(|key| as_written(key))?)),
        _ => None,
    }
}

/// Whether an operator edits objects: [`edit`]'s operators over calls that build jsonb
/// ([`JSONB_OBJECT_FNS`]) and nothing else, so never arithmetic or text. What each call builds is
/// read where it is walked ([`Builder::object`]).
fn edits(a: &protobuf::AExpr) -> bool {
    let operand = |node: &Node| match node.node.as_ref() {
        Some(NodeEnum::FuncCall(f)) => !f.func_variadic && crate::infer::builtin_name(&f.funcname).is_some_and(|n| JSONB_OBJECT_FNS.contains(&n.as_str())),
        Some(NodeEnum::AExpr(a)) => edits(a),
        _ => false,
    };
    match edit(a) {
        Some(Edit::Merge(left, right)) => operand(right) && operand(left),
        Some(Edit::Without(object, _)) => operand(object),
        None => false,
    }
}

/// Whether a shape is an object a jsonb `||` or `-` can edit: one a constructor builds under keys
/// every server reads alike ([`as_written`]), since a key read as another would be replaced or kept
/// by mistake, a whole row, which may resolve to one value of a function's ([`Shape::RowOrValue`]),
/// and an edit of one. Whether it resolves to an object of known keys is the resolution's to say.
fn builds_object(shape: &Shape) -> bool {
    match shape {
        Shape::Object { fields, .. } => fields.iter().all(|(key, _)| as_written(key)),
        Shape::Row { .. } | Shape::RowOrValue { .. } | Shape::Merge { .. } | Shape::Without { .. } => true,
        Shape::Nullable(inner) | Shape::NullWith { shape: inner, .. } => builds_object(inner),
        _ => false,
    }
}

/// Whether `expr` is a one-argument `array_agg(…)`, not a window's.
fn is_array_agg(expr: &Node) -> bool {
    matches!(expr.node.as_ref(), Some(NodeEnum::FuncCall(f)) if func_name(f).is_some_and(|n| n == ARRAY_AGG) && f.args.len() == 1 && !f.agg_star && !f.func_variadic && f.over.is_none())
}

/// Whether `expr` is an empty Postgres array: `'{}'`, under casts.
pub(crate) fn is_empty_sql_array(expr: &Node) -> bool {
    match expr.node.as_ref() {
        Some(NodeEnum::AConst(c)) => matches!(&c.val, Some(protobuf::a_const::Val::Sval(s)) if s.sval == "{}"),
        Some(NodeEnum::TypeCast(t)) => t.arg.as_deref().is_some_and(is_empty_sql_array),
        _ => false,
    }
}

/// The items of a FROM entry, joins flattened, each with whether an outer join nulls it.
fn from_items<'n>(node: &'n Node, nulled: bool, out: &mut Vec<(&'n Node, bool)>) {
    match node.node.as_ref() {
        Some(NodeEnum::JoinExpr(j)) if j.alias.is_none() => {
            use protobuf::JoinType;
            let (left, right) = match j.jointype {
                t if t == JoinType::JoinLeft as i32 => (nulled, true),
                t if t == JoinType::JoinRight as i32 => (true, nulled),
                t if t == JoinType::JoinFull as i32 => (true, true),
                _ => (nulled, nulled),
            };
            for (side, nulled) in [(j.larg.as_deref(), left), (j.rarg.as_deref(), right)] {
                if let Some(side) = side {
                    from_items(side, nulled, out);
                }
            }
        }
        Some(_) => out.push((node, nulled)),
        None => {}
    }
}

/// A FROM item with every subquery in it, joins followed, made LATERAL: it then reads the items
/// left of it as it read the queries around it, where a name it means is found the same way. A
/// name the probe would find twice, an item of the same alias or a column two of them have, fails
/// it rather than reading another.
fn lateral_item(mut node: Node) -> Node {
    match node.node.as_mut() {
        Some(NodeEnum::RangeSubselect(r)) => r.lateral = true,
        Some(NodeEnum::JoinExpr(j)) => {
            for side in [&mut j.larg, &mut j.rarg] {
                if let Some(inner) = side.take() {
                    *side = Some(Box::new(lateral_item(*inner)));
                }
            }
        }
        _ => {}
    }
    node
}

/// Whether a FROM item is a join whose ON reads an item no join in it holds: one of a query
/// around it, as Postgres reads a name the join does not have. A name in a subquery of the ON is
/// that subquery's own to find.
fn correlated_on(node: &Node) -> bool {
    fn items(node: &Node, names: &mut Vec<String>, quals: &mut Vec<Value>) {
        match node.node.as_ref() {
            Some(NodeEnum::JoinExpr(j)) => {
                names.extend(j.alias.as_ref().map(|a| a.aliasname.clone()));
                quals.extend(j.quals.as_deref().and_then(|q| serde_json::to_value(q).ok()));
                for side in [j.larg.as_deref(), j.rarg.as_deref()].into_iter().flatten() {
                    items(side, names, quals);
                }
            }
            Some(_) => names.extend(item_alias(node)),
            None => {}
        }
    }
    fn qualifiers(v: &Value, out: &mut Vec<String>) {
        match v {
            Value::Object(map) => {
                if let Some(Value::Array(fields)) = map.get("ColumnRef").and_then(|c| c.get("fields")) {
                    let names: Vec<&str> = fields.iter().filter_map(|f| f.get("node")?.get("String")?.get("sval")?.as_str()).collect();
                    if names.len() >= 2 && names.len() == fields.len() {
                        out.push(names[names.len() - 2].to_string());
                    }
                }
                map.iter().filter(|(k, _)| k.as_str() != "SubLink").for_each(|(_, child)| qualifiers(child, out));
            }
            Value::Array(children) => children.iter().for_each(|child| qualifiers(child, out)),
            _ => {}
        }
    }
    if !matches!(node.node, Some(NodeEnum::JoinExpr(_))) {
        return false;
    }
    let (mut names, mut quals) = (Vec::new(), Vec::new());
    items(node, &mut names, &mut quals);
    let mut read = Vec::new();
    quals.iter().for_each(|q| qualifiers(q, &mut read));
    read.iter().any(|q| !names.contains(q))
}

/// The FROM items left of the LATERAL subquery `alias`: the entries before the one holding it, and
/// in that entry the left side of the join whose right side it is. `None` where the subquery is
/// none of those, a join's left side say, which reads nothing left of it in that entry.
fn left_of(from: &[Node], alias: &str) -> Option<Vec<Node>> {
    fn is_it(node: &Node, alias: &str) -> bool {
        matches!(node.node.as_ref(), Some(NodeEnum::RangeSubselect(r)) if r.alias.as_ref().is_some_and(|a| a.aliasname == alias))
    }
    fn left_in(node: &Node, alias: &str) -> Option<Option<Node>> {
        if is_it(node, alias) {
            return Some(None);
        }
        let Some(NodeEnum::JoinExpr(j)) = node.node.as_ref() else { return None };
        // A join with an alias of its own hides the items inside it, as `from_items` reads them.
        if j.alias.is_some() {
            return None;
        }
        if j.rarg.as_deref().is_some_and(|r| is_it(r, alias)) {
            return Some(Some(j.larg.as_deref()?.clone()));
        }
        left_in(j.larg.as_deref()?, alias).filter(|left| left.is_some())
    }
    let at = from.iter().position(|item| left_in(item, alias).is_some())?;
    let mut left: Vec<Node> = from[..at].to_vec();
    left.extend(left_in(&from[at], alias)?);
    Some(left)
}

/// `alias.*`.
fn star_of(alias: &str) -> Node {
    Node {
        node: Some(NodeEnum::ColumnRef(ColumnRef {
            fields: vec![string_node(alias), Node { node: Some(NodeEnum::AStar(AStar {})) }],
            location: -1,
        })),
    }
}

/// Of the item of a FROM that goes by `alias`, inside the joins of `node` where it is one, whether
/// it reads one function with no ordinality column; `None` where no item goes by it. A join with
/// an alias of its own hides the names inside it.
fn function_item(node: &Node, alias: &str) -> Option<bool> {
    let named = |a: Option<&protobuf::Alias>| a.is_some_and(|a| a.aliasname == alias);
    match node.node.as_ref()? {
        NodeEnum::RangeFunction(f) => match &f.alias {
            Some(a) => a.aliasname == alias,
            None => crate::infer::function_item_name(f).as_deref() == Some(alias),
        }
        .then_some(f.functions.len() == 1 && !f.ordinality),
        NodeEnum::JoinExpr(j) if j.alias.is_some() => named(j.alias.as_ref()).then_some(false),
        NodeEnum::JoinExpr(j) => j.larg.as_deref().and_then(|n| function_item(n, alias)).or_else(|| j.rarg.as_deref().and_then(|n| function_item(n, alias))),
        _ => (item_alias(node).as_deref() == Some(alias)).then_some(false),
    }
}

/// Of the item of a FROM that goes by `alias`, as [`function_item`] finds it, whether its alias
/// names columns of a table or a function, whose row may keep its type's names for them.
fn renamed_item(node: &Node, alias: &str) -> Option<bool> {
    let named = |a: Option<&protobuf::Alias>| a.is_some_and(|a| a.aliasname == alias);
    let renames = |a: Option<&protobuf::Alias>| a.is_some_and(|a| !a.colnames.is_empty());
    match node.node.as_ref()? {
        NodeEnum::RangeVar(rv) => (item_alias(node).as_deref() == Some(alias)).then(|| renames(rv.alias.as_ref())),
        NodeEnum::RangeTableSample(t) => renamed_item(t.relation.as_deref()?, alias),
        NodeEnum::RangeFunction(f) => match &f.alias {
            Some(a) => (a.aliasname == alias).then(|| renames(Some(a))),
            None => (crate::infer::function_item_name(f).as_deref() == Some(alias)).then_some(false),
        },
        NodeEnum::JoinExpr(j) if j.alias.is_some() => named(j.alias.as_ref()).then_some(false),
        NodeEnum::JoinExpr(j) => j.larg.as_deref().and_then(|n| renamed_item(n, alias)).or_else(|| j.rarg.as_deref().and_then(|n| renamed_item(n, alias))),
        _ => (item_alias(node).as_deref() == Some(alias)).then_some(false),
    }
}

/// The name a FROM item goes by: its alias, or a table's own name.
fn item_alias(node: &Node) -> Option<String> {
    match node.node.as_ref()? {
        NodeEnum::RangeVar(rv) => Some(rv.alias.as_ref().map_or(rv.relname.clone(), |a| a.aliasname.clone())),
        NodeEnum::RangeSubselect(r) => r.alias.as_ref().map(|a| a.aliasname.clone()),
        NodeEnum::RangeFunction(f) => f.alias.as_ref().map(|a| a.aliasname.clone()),
        _ => None,
    }
}

/// The columns an alias's column list names, which rename a FROM item's first ones.
fn alias_columns(alias: Option<&protobuf::Alias>) -> Vec<Node> {
    alias.map(|a| a.colnames.clone()).unwrap_or_default()
}

/// The names a FROM item's columns go by: its statement's targets, renamed in order by each
/// column list, which renames the first ones. A name that is `None` is not known. Nothing where a
/// list names more columns than there are, which Postgres refuses.
fn column_names(body: &SelectStmt, lists: &[Vec<Node>]) -> Option<Vec<Option<String>>> {
    let mut names: Vec<Option<String>> = body
        .target_list
        .iter()
        .map(|t| match t.node.as_ref() {
            Some(NodeEnum::ResTarget(rt)) => certain_name(rt),
            _ => None,
        })
        .collect();
    for list in lists {
        if list.len() > names.len() {
            return None;
        }
        for (name, given) in names.iter_mut().zip(list) {
            *name = Some(last_string(std::slice::from_ref(given))?);
        }
    }
    Some(names)
}

/// Whether every branch of a CASE that is not NULL builds JSON ([`is_constructor`]), and there is one.
fn case_builds(c: &protobuf::CaseExpr, edited: bool) -> bool {
    let mut arms = crate::branches::values(c).flatten().filter(|value| !is_null_const(value)).peekable();
    arms.peek().is_some() && arms.all(|value| is_constructor(value, edited))
}

/// The value a CASE or a `coalesce` takes among `arms` ([`Shape::Choice`]), a lone one itself.
fn one_of(mut arms: Vec<Shape>, first: bool) -> Shape {
    if arms.len() == 1 { arms.remove(0) } else { Shape::Choice { arms, first } }
}

/// `shape`, an aggregate's, as `coalesce` reads it under `default`, the empty value of its kind, which
/// it takes where `value` is NULL (`coalesce(x, '[]')`): that array, or that object of any keys, never
/// NULL, without its null keys or not. A typed empty array is the type both take, and a cast to it
/// may make two elements one (`int8` to `float8`); a document or a bare `'{}'` casts nothing.
fn filled(shape: &Shape, value: &Node, default: &Node) -> Option<Shape> {
    match shape {
        Shape::Record { values, skips_nulls, .. } if Empty::of(default) == Some(Empty::Object) => Some(Shape::Record { values: values.clone(), non_null: true, skips_nulls: *skips_nulls }),
        Shape::Array { items, distinct, skips_nulls, .. } if Empty::of(default) == Some(Empty::Array) || (is_array_agg(value) && is_empty_sql_array(default)) => {
            let casts = is_array_agg(value) && !matches!(default.node.as_ref(), Some(NodeEnum::AConst(_)));
            Some(Shape::Array { items: items.clone(), non_null: true, distinct: *distinct && !casts, skips_nulls: *skips_nulls })
        }
        Shape::Stripped(inner) => filled(inner, value, default).map(|full| Shape::Stripped(Box::new(full))),
        Shape::NullWith { shape, .. } => filled(shape, value, default),
        _ => None,
    }
}

/// Whether a target's shape reads it as one value, or as nothing: what the statement's own describe
/// reads already.
fn one_value(shape: &Shape) -> bool {
    match shape {
        Shape::Column { .. } | Shape::Unknown => true,
        Shape::Nullable(inner) | Shape::NullWith { shape: inner, .. } => one_value(inner),
        _ => false,
    }
}

/// The probe and the place in it of the one value a shape is, NULL or not.
fn value_read(shape: &Shape) -> Option<(usize, usize)> {
    match shape {
        Shape::Column { probe, index } => Some((*probe, *index)),
        Shape::Nullable(inner) | Shape::NullWith { shape: inner, .. } => value_read(inner),
        _ => None,
    }
}

/// Whether a shape is a constructor's that is never NULL, an edit of such, or a choice of them that
/// never is: a CASE's every branch, or one value of a `coalesce`.
fn never_null(shape: &Shape) -> bool {
    match shape {
        Shape::Object { non_null, .. } | Shape::Array { non_null, .. } | Shape::Record { non_null, .. } | Shape::Tuple { non_null, .. } => *non_null,
        Shape::Merge { left, right } => never_null(left) && never_null(right),
        Shape::Without { object: inner, .. } | Shape::Stripped(inner) => never_null(inner),
        Shape::Choice { arms, first: false } => arms.iter().all(never_null),
        Shape::Choice { arms, first: true } => arms.iter().any(never_null),
        _ => false,
    }
}

/// A NULL constant, under casts.
pub(crate) fn is_null_const(node: &Node) -> bool {
    match node.node.as_ref() {
        Some(NodeEnum::AConst(c)) => c.isnull,
        Some(NodeEnum::TypeCast(t)) => t.arg.as_deref().is_some_and(is_null_const),
        _ => false,
    }
}

fn force_nullable(shape: Shape) -> Shape {
    match shape {
        Shape::Object { fields, skips_nulls, .. } => Shape::Object { fields, non_null: false, skips_nulls },
        Shape::Array { items, distinct, skips_nulls, .. } => Shape::Array { items, non_null: false, distinct, skips_nulls },
        Shape::Record { values, skips_nulls, .. } => Shape::Record { values, non_null: false, skips_nulls },
        Shape::Tuple { items, skips_nulls, .. } => Shape::Tuple { items, non_null: false, skips_nulls },
        Shape::Stripped(inner) => Shape::Stripped(Box::new(force_nullable(*inner))),
        Shape::Unknown | Shape::Nullable(_) => shape,
        Shape::NullWith { shape, .. } => force_nullable(*shape),
        // A column, a whole row or a parameter says nothing of the row it is read from.
        other => Shape::Nullable(Box::new(other)),
    }
}

// ---------------------------------------------------------------------------------------------
// Synthesis
// ---------------------------------------------------------------------------------------------

/// `SELECT <items> FROM <from>`, deparsed by the same library that parsed the original. The
/// statement is only ever prepared, never executed, so it needs no `WHERE` to stay cheap.
pub(crate) fn select_text(version: i32, items: &[Node], from: &[Node], filter: Option<&Node>, with: Option<&protobuf::WithClause>) -> Option<String> {
    grouped_select_text(version, items, from, filter, &[], with)
}

/// Per target of `sql`'s select list, or of a write's RETURNING list ([`top_context`]), that is a
/// `*`, `x.*` or `(row).*` ([`crate::infer::spreads`]): the statement returning it alone, whose
/// describe has as many columns as it expands to. `None` for every other target, and for one that
/// reads a placeholder.
pub(crate) fn star_probes(sql: &str) -> Vec<Option<String>> {
    kept("jsonshape::star_probes", sql, || crate::stack::run(|| {
        let Ok(parsed) = crate::stack::view(sql) else { return Vec::new() };
        let [stmt] = parsed.protobuf.stmts.as_slice() else { return Vec::new() };
        let Some(top) = stmt.stmt.as_deref().and_then(|n| n.node.as_ref()) else { return Vec::new() };
        let Some((targets, from, with)) = top_context(top) else { return Vec::new() };
        let mut write = None;
        targets
            .iter()
            .map(|target| {
                let Some(NodeEnum::ResTarget(rt)) = target.node.as_ref() else { return None };
                // A placeholder the probe writes as an untyped NULL may resolve another overload of
                // a call, of another width (`(f($1)).*`): such a `*`'s width is left unknown.
                let val = rt.val.as_deref().filter(|v| crate::infer::spreads(v) && !contains_param(*v))?;
                if matches!(top, NodeEnum::SelectStmt(_)) {
                    return select_text(parsed.protobuf.version, std::slice::from_ref(val), &from, None, with);
                }
                // Keep a write a write: in a SELECT its target could read a WITH query of the
                // same name instead. Describe never executes it, and keeps OLD and NEW in scope.
                let write = write.get_or_insert_with(|| parsed.protobuf.clone());
                let clause = match write.stmts[0].stmt.as_mut()?.node.as_mut()? {
                    NodeEnum::InsertStmt(s) => &mut s.returning_clause,
                    NodeEnum::UpdateStmt(s) => &mut s.returning_clause,
                    NodeEnum::DeleteStmt(s) => &mut s.returning_clause,
                    NodeEnum::MergeStmt(s) => &mut s.returning_clause,
                    _ => return None,
                };
                clause.as_mut()?.exprs = vec![target.clone()];
                crate::stack::deparse(write).ok()
            })
            .collect()
    })).as_ref().clone()
}

/// `SELECT <name>.* FROM <the statement's FROM>`, whose describe has the columns of the FROM item
/// that goes by `name`, as a `*` of the statement shows them ([`crate::infer::ItemRead::Star`]).
pub(crate) fn item_star_probe(sql: &str, name: &str) -> Option<String> {
    kept_beside("jsonshape::item_star_probe", sql, &name.to_string(), || crate::stack::run(|| {
        let parsed = crate::stack::view(sql).ok()?;
        let top = parsed.protobuf.stmts.first()?.stmt.as_deref()?.node.as_ref()?;
        let (_, from, with) = top_context(top)?;
        // A write whose target goes by a WITH query's name: the probe would read the query.
        if target_named_by_with(top, with) {
            return None;
        }
        select_text(parsed.protobuf.version, &[star_of(name)], &from, None, with)
    })).as_ref().clone()
}

/// `SELECT <name>.<column> FROM <the statement's FROM> WHERE <its WHERE>`: the statement's one
/// column of the FROM item that goes by `name`, read as the statement reads it.
pub(crate) fn column_probe(sql: &str, name: &str, column: &str) -> Option<String> {
    crate::stack::run(|| {
        let parsed = crate::stack::view(sql).ok()?;
        let top = parsed.protobuf.stmts.first()?.stmt.as_deref()?.node.as_ref()?;
        let NodeEnum::SelectStmt(select) = top else { return None };
        let (_, from, with) = top_context(top)?;
        let reference = Node { node: Some(NodeEnum::ColumnRef(ColumnRef { fields: vec![string_node(name), string_node(column)], location: -1 })) };
        select_text(parsed.protobuf.version, &[reference], &from, select.where_clause.as_deref(), with)
    })
}

/// The alias of the subquery [`wrapped_text`] reads its columns from.
const WRAPPED: &str = "reylo_probe";

/// `SELECT * FROM <around>, LATERAL (SELECT <items> FROM <from>) AS reylo_probe`: a probe whose
/// FROM reads the items of `around` as a subquery reads a query around it.
fn wrapped_text(version: i32, items: &[Node], around: &[Node], from: &[Node], filter: Option<&Node>, with: Option<&protobuf::WithClause>) -> Option<String> {
    let (items, filter, _) = without_params(version, items, filter, &[])?;
    let inner = select_stmt(&items, from, filter.as_ref(), &[])?;
    let mut outer = around.to_vec();
    outer.push(Node {
        node: Some(NodeEnum::RangeSubselect(Box::new(protobuf::RangeSubselect {
            lateral: true,
            subquery: Some(Box::new(Node { node: Some(NodeEnum::SelectStmt(Box::new(inner))) })),
            alias: Some(protobuf::Alias { aliasname: WRAPPED.to_string(), colnames: Vec::new() }),
        }))),
    });
    let star = Node { node: Some(NodeEnum::ColumnRef(ColumnRef { fields: vec![string_node(WRAPPED), Node { node: Some(NodeEnum::AStar(AStar {})) }], location: -1 })) };
    grouped_select_text(version, &[star], &outer, None, &[], with)
}

/// `SELECT <items> FROM <from> WHERE <filter> GROUP BY <group>`, each item named by its position.
fn select_stmt(items: &[Node], from: &[Node], filter: Option<&Node>, group: &[Node]) -> Option<SelectStmt> {
    if items.is_empty() {
        return None;
    }
    let target_list = items
        .iter()
        .enumerate()
        .map(|(i, val)| Node {
            node: Some(NodeEnum::ResTarget(Box::new(ResTarget {
                // A star cannot take an alias; everything else gets a positional one, since the
                // shape maps back by position.
                name: if is_star(val) { String::new() } else { format!("a{i}") },
                indirection: Vec::new(),
                val: Some(Box::new(val.clone())),
                location: -1,
            }))),
        })
        .collect();
    // Every enumerated field has to carry a value the deparser knows: a protobuf zero means
    // "unset", and the parser asserts rather than guessing.
    Some(SelectStmt {
        target_list,
        from_clause: from.to_vec(),
        where_clause: filter.map(|f| Box::new(f.clone())),
        group_clause: group.to_vec(),
        op: protobuf::SetOperation::SetopNone as i32,
        limit_option: protobuf::LimitOption::Default as i32,
        ..Default::default()
    })
}

/// [`select_text`] with a GROUP BY.
fn grouped_select_text(version: i32, items: &[Node], from: &[Node], filter: Option<&Node>, group: &[Node], with: Option<&protobuf::WithClause>) -> Option<String> {
    let (items, filter, group) = without_params(version, items, filter, group)?;
    let mut select = select_stmt(&items, from, filter.as_ref(), &group)?;
    // The statement's WITH queries go with a probe that reads one, and with nothing else, so a
    // probe that reads none can be described before the statement is. They keep their
    // placeholders, as its FROM items do ([`without_params`]).
    if let Some(with) = with.filter(|w| reads_with(&select, w)) {
        select.with_clause = Some(with.clone());
    }
    deparse_select(version, &select)
}

/// A SELECT as the library that parsed the statement prints it.
fn deparse_select(version: i32, select: &SelectStmt) -> Option<String> {
    let result = ParseResult {
        version,
        stmts: vec![RawStmt {
            stmt: Some(Box::new(Node { node: Some(NodeEnum::SelectStmt(Box::new(select.clone()))) })),
            stmt_location: 0,
            stmt_len: 0,
        }],
    };
    crate::stack::deparse(&result).ok()
}

/// A probe's select list, condition and GROUP BY with every placeholder in them written as a NULL of no
/// type ([`without_placeholders`]). A probe binds nothing, so a placeholder in its condition is NULL there:
/// a test that is strict in a column stays strict (`u.id = NULL`), which is all the probe reads of it, and a condition
/// the server cannot type proves nothing, the probe failing to describe. Its FROM items and WITH
/// queries keep their placeholders, which the describe pins to the types the statement's own
/// describe gave them: an item that reads one is then the very text the statement's own read of
/// it settled. Written NULL, it would be another statement, in which a `CASE` whose other branch
/// is the placeholder reads as one whose other branch is NULL, and a column selecting it as NULL.
fn without_params(version: i32, items: &[Node], filter: Option<&Node>, group: &[Node]) -> Option<(Vec<Node>, Option<Node>, Vec<Node>)> {
    let text = deparse_select(version, &select_stmt(items, &[], filter, group)?)?;
    let nulled = without_placeholders(&text);
    if nulled == text {
        return Some((items.to_vec(), filter.cloned(), group.to_vec()));
    }
    let parsed = crate::stack::parse(&nulled).ok()?;
    let Some(NodeEnum::SelectStmt(select)) = parsed.protobuf.stmts.into_iter().next().and_then(|s| s.stmt).and_then(|n| n.node) else { return None };
    let items: Vec<Node> = select.target_list.into_iter().map(|t| match t.node {
        Some(NodeEnum::ResTarget(rt)) => rt.val.map(|v| *v),
        _ => None,
    }).collect::<Option<_>>()?;
    Some((items, select.where_clause.map(|w| *w), select.group_clause))
}

/// Whether `select` names one of the queries of `with`: a relation by the name of one, without a
/// schema, anywhere in it. A subquery's own WITH query of that name is read as one too, which
/// only ever carries the clause where it is not needed.
fn reads_with(select: &SelectStmt, with: &protobuf::WithClause) -> bool {
    let names: Vec<&str> = with.ctes.iter().filter_map(|c| match c.node.as_ref() {
        Some(NodeEnum::CommonTableExpr(c)) => Some(c.ctename.as_str()),
        _ => None,
    }).collect();
    reads_named(select, &names)
}

/// Whether `tree` names a relation by one of `names`, without a schema, anywhere in it.
pub(crate) fn reads_named<S: AsRef<str>>(tree: &impl serde::Serialize, names: &[S]) -> bool {
    fn hunt<S: AsRef<str>>(v: &Value, names: &[S]) -> bool {
        match v {
            Value::Object(map) => {
                let named = map.get("RangeVar").is_some_and(|r| {
                    r.get("schemaname").and_then(Value::as_str).is_none_or(str::is_empty) && r.get("relname").and_then(Value::as_str).is_some_and(|n| names.iter().any(|name| name.as_ref() == n))
                });
                named || map.values().any(|child| hunt(child, names))
            }
            Value::Array(items) => items.iter().any(|child| hunt(child, names)),
            _ => false,
        }
    }
    serde_json::to_value(tree).is_ok_and(|v| hunt(&v, names))
}

/// `sql` with every `$n` outside strings, quoted identifiers and comments written as `NULL::unknown`:
/// the server reads it as a bare `NULL`, and no rule here as one the statement writes. A `CASE` whose other
/// branch is NULL is NULL for a column its first is, and one whose other branch is a placeholder is not.
pub(crate) fn without_placeholders(sql: &str) -> String {
    let Ok(lexed) = crate::lex::lex(sql, crate::dialect::Dialect::Postgres) else { return sql.to_string() };
    let mut out = String::with_capacity(sql.len());
    let mut at = 0;
    for p in &lexed.placeholders {
        out.push_str(&sql[at..p.start]);
        out.push_str("NULL::unknown");
        at = p.end;
    }
    out.push_str(&sql[at..]);
    out
}

// ---------------------------------------------------------------------------------------------
// Resolution
// ---------------------------------------------------------------------------------------------

struct ResolveCtx<'a> {
    probes: &'a [Option<Outcome>],
    registry: &'a TypeRegistry,
    param_oids: &'a [u32],
    /// Whether the shape is read as JSON, where a row is an object; a row at a SQL position is read
    /// by position, every field in its place.
    document: bool,
}

/// Whether a value of the type may be JSON's null: JSON the statement did not build, unless the
/// JSON Schema a CHECK holds it to refuses null.
fn may_be_json_null(ty: &Type) -> bool {
    matches!(&ty.kind, Kind::Json(JsonType { content: None, .. })) && ty.schema().is_none_or(|schema| crate::schema_type::admits(&schema, &Value::Null))
}

impl ResolveCtx<'_> {
    /// The probe's column a `RowOrValue`'s value reads.
    fn whole_value(&self, value: &Shape) -> Option<&DescribedColumn> {
        match value {
            Shape::Nullable(inner) | Shape::NullWith { shape: inner, .. } => self.whole_value(inner),
            Shape::Column { probe, index } => self.probes.get(*probe)?.as_ref()?.columns.get(*index),
            _ => None,
        }
    }

    /// The field names of the composite type a column is of, through a domain; `None` for a
    /// `record`, or a type the registry does not hold.
    fn field_names(&self, col: &DescribedColumn) -> Option<Vec<String>> {
        let t = self.registry.get(self.registry.resolve_domain(col.type_oid))?;
        (t.kind == crate::pgtypes::TypeKind::Composite && col.type_oid != oid::RECORD && !t.fields.is_empty()).then(|| t.fields.iter().map(|f| f.name.clone()).collect())
    }

    /// Whether a value of this column is a row: `record`, a composite type, or a domain over one.
    fn is_row(&self, col: &DescribedColumn) -> bool {
        col.type_oid == oid::RECORD || self.registry.get(self.registry.resolve_domain(col.type_oid)).is_some_and(|t| t.kind == crate::pgtypes::TypeKind::Composite)
    }

    /// A probe's column as a type, as a result column gets one, a document's narrowed to the values it
    /// holds.
    fn column(&self, col: &DescribedColumn, values: Option<&[Literal]>) -> Type {
        let ty = crate::postgres::column_type(col, self.registry);
        let held = values.filter(|_| self.document && crate::postgres::holds_constants(col, self.registry));
        held.and_then(|values| reylo_engine_core::literal::narrow_inside(&ty, values)).unwrap_or(ty)
    }

    /// The fields of the object an edit or an operand of one is, with whether the value can never be
    /// null: `a || b` is NULL where either is, and holds `b`'s fields over `a`'s, and `a - 'key'` is
    /// NULL where `a` is, and holds `a`'s but `key`. No fields where an operand is no object of known
    /// keys ([`keys`]): a function's one value, or a probe that failed.
    fn object(&self, shape: &Shape, path: &str, unresolved: &mut Vec<String>) -> (Option<Vec<Field>>, bool) {
        match shape {
            Shape::Merge { left, right } => {
                let ((left, left_non_null), (right, right_non_null)) = (self.object(left, path, unresolved), self.object(right, path, unresolved));
                let fields = left.zip(right).map(|(mut fields, over)| {
                    let replaced: HashSet<&str> = over.iter().map(|f| f.name.as_str()).collect();
                    fields.retain(|f| !replaced.contains(f.name.as_str()));
                    fields.extend(over);
                    fields
                });
                (fields, left_non_null && right_non_null)
            }
            Shape::Without { object, key } => {
                let (object, non_null) = self.object(object, path, unresolved);
                (object.map(|mut fields| {
                    fields.retain(|f| f.name != *key);
                    fields
                }), non_null)
            }
            _ => {
                let (ty, non_null) = self.node(shape, path, unresolved);
                (keys(ty), non_null)
            }
        }
    }

    /// A value of `ty` with its null keys left out, as `leave` does. A value of a type with a cast of
    /// its own to JSON is read as what the cast writes first, which may be a null. Of an object that
    /// names a key twice, which value it holds turns on which are null, so it is any JSON.
    fn without_nulls(&self, ty: Type, leave: fn(&mut Type)) -> Type {
        let mut ty = as_json_holds(ty, self.registry);
        leave(&mut ty);
        hide_repeated(&mut ty);
        ty
    }

    /// One shape as (type, whether the value can never be null).
    fn node(&self, shape: &Shape, path: &str, unresolved: &mut Vec<String>) -> (Type, bool) {
        match shape {
            Shape::Object { fields, non_null, skips_nulls } => {
                let fields = fields
                    .iter()
                    .map(|(key, value)| {
                        let (ty, non_null) = self.node(value, &join(path, key), unresolved);
                        Field::new(key.clone(), ty, !non_null)
                    })
                    .collect();
                let ty = Type::structure(fields);
                (if *skips_nulls { self.without_nulls(ty, leave_out) } else { ty }, *non_null)
            }
            // An object of any keys: a struct of no fields beside them, each value in one slot.
            Shape::Record { values, non_null, skips_nulls } => {
                let (of, values_non_null) = self.node(values, &join(path, "*"), unresolved);
                if *skips_nulls && always_null(&of) {
                    return (Type::structure(Vec::new()), *non_null);
                }
                (reylo_engine_core::shape::record(Slot::new(of, !values_non_null && !skips_nulls)), *non_null)
            }
            // An array that leaves a NULL item out holds none of SQL's, though an item may still be
            // JSON's `null`, which a document holds as one ([`json_null_slots`]).
            Shape::Array { items, non_null, distinct, skips_nulls } => {
                let (of, items_non_null) = self.node(items, &join(path, "[]"), unresolved);
                if *skips_nulls && always_null(&of) {
                    return (reylo_engine_core::shape::empty_array(), *non_null);
                }
                (crate::postgres::with_distinct(Type::array(Slot::new(of, !items_non_null && !skips_nulls)), *distinct), *non_null)
            }
            // Keep fixed positions as slots until the edits have been read, like an object's
            // fields. Where NULL items are left out and one may be NULL, the places shift:
            // an array of any of the items, as many at most.
            Shape::Tuple { items, non_null, skips_nulls } => {
                use reylo_engine_core::schema::SchemaOptions;
                let mut elements: Vec<_> = items.iter().map(|item| {
                    let (ty, present) = self.node(item, &join(path, "[]"), unresolved);
                    Slot::new(ty, !present)
                }).collect();
                if *skips_nulls {
                    elements.retain(|s| !always_null(&s.ty));
                    if elements.is_empty() {
                        return (reylo_engine_core::shape::empty_array(), *non_null);
                    }
                }
                let len = elements.len();
                if !*skips_nulls || !elements.iter().any(|s| s.nullable) {
                    return (Type::new(Kind::Tuple(TupleType { elements, ..TupleType::default() })), *non_null);
                }
                let mut members = Vec::new();
                for item in elements {
                    let ty = as_json_holds(item.ty, self.registry);
                    let bases = self.registry.domain_bases(&ty.names());
                    let member = ty.renamed(&|name| bases.get(name).cloned()).json_schema(SchemaOptions::in_json(Dialect::Postgres));
                    if !members.contains(&member) {
                        members.push(member);
                    }
                }
                let one = if members.iter().any(|m| m.as_object().is_some_and(|o| o.is_empty())) {
                    serde_json::json!({})
                } else if members.len() == 1 {
                    members.remove(0)
                } else {
                    serde_json::json!({ "anyOf": members })
                };
                (shifting_array(len, one), *non_null)
            }
            Shape::Column { probe, index } => match self.probes.get(*probe).and_then(|o| o.as_ref()).and_then(|o| Some((o.columns.get(*index)?, o.built.get(*index).and_then(Option::as_ref), o.values.get(*index).and_then(Option::as_deref)))) {
                // JSON a WITH query or a derived table builds, NULL where the item's row has it so
                // or a join here nulls the item. A path the item could not type goes under this
                // one, a path inside its array (`[].tags`) as this module writes its own.
                Some((col, Some(built), _)) => {
                    unresolved.extend(built.unresolved.iter().map(|p| match p.as_str() {
                        WHOLE => display_path(path),
                        p if p.starts_with("[]") => display_path(&format!("{path}{p}")),
                        p => display_path(&join(path, p)),
                    }));
                    (content(built.ty.clone()), built.non_null && !col.nullable)
                }
                // A json or jsonb value may be JSON's null (`'null'::jsonb`), which a document holds
                // as a null, whatever the column's NOT NULL says; at the top it is the column's value.
                Some((col, None, values)) if col.type_oid != oid::UNKNOWN => {
                    let ty = self.column(col, values);
                    let json_null = self.document && !path.is_empty() && may_be_json_null(&ty);
                    // A NULL the statement tests is not one is NULL all the same, in no row.
                    let non_null = !col.nullable && !json_null && !always_null(&ty);
                    (ty, non_null)
                }
                _ => {
                    unresolved.push(display_path(path));
                    (Type::unknown(), false)
                }
            },
            Shape::Row { probe } => match self.probes.get(*probe).and_then(|o| o.as_ref()) {
                Some(outcome) => {
                    let fields = outcome
                        .columns
                        .iter()
                        .enumerate()
                        .map(|(i, col)| {
                            // A field the item builds, a nested array of rows: what it builds, NULL only where that is.
                            let present = outcome.present.as_ref().and_then(|p| p.get(i)).is_none_or(|nullable| *nullable);
                            if let Some(built) = outcome.built.get(i).and_then(Option::as_ref).filter(|b| !b.ty.is_json()) {
                                // NULL where the item builds it so, or where a join pads the item that holds it.
                                return Field::new(col.name.clone(), built.ty.clone(), !built.non_null || (col.nullable && present));
                            }
                            let ty = if col.type_oid == oid::UNKNOWN {
                                unresolved.push(display_path(&join(path, &col.name)));
                                Type::unknown()
                            } else {
                                self.column(col, outcome.values.get(i).and_then(Option::as_deref))
                            };
                            // A field is as the read with the row there has it: the outer join that
                            // nulls the object nulls none of a row that exists. In a document, a json
                            // or jsonb column's JSON null is a null too.
                            let present = outcome.present.as_ref().and_then(|p| p.get(i)).is_none_or(|nullable| *nullable);
                            let json_null = self.document && may_be_json_null(&ty);
                            Field::new(col.name.clone(), ty, (col.nullable && present) || json_null)
                        })
                        .collect();
                    // An outer join can null the whole row, which is then every column NULL: a
                    // column the probe proved non-null says the row is there.
                    (Type::structure(fields), !outcome.outer_join || outcome.columns.iter().any(|c| !c.nullable))
                }
                None => {
                    unresolved.push(display_path(path));
                    (Type::unknown(), false)
                }
            },
            Shape::Guarded { shape, .. } => self.node(shape, path, unresolved),
            Shape::RowOrValue { row: None, value } => match self.whole_value(value).is_some_and(|col| !self.is_row(col)) {
                true => self.node(value, path, unresolved),
                false => self.node(&Shape::Unknown, path, unresolved),
            },
            Shape::RowOrValue { row: Some(row), value } => match self.whole_value(value).map(|col| (self.is_row(col), self.field_names(col))) {
                // A row of a named type keeps its type's names, whatever an alias calls its columns;
                // a `record`'s are the ones its columns go by.
                Some((true, Some(names))) => match self.node(&Shape::Row { probe: *row }, path, unresolved) {
                    (Type { kind: Kind::Struct(record), .. }, non_null) if record.fields.len() == names.len() => {
                        let fields = record.fields.into_iter().zip(names).map(|(field, name)| Field { name, ..field }).collect();
                        (Type::structure(fields), non_null)
                    }
                    (Type { kind: Kind::Struct(_), .. }, _) => {
                        unresolved.push(display_path(path));
                        (Type::unknown(), false)
                    }
                    other => other,
                },
                // Only a `record` takes the names its columns go by; a named type whose fields the
                // registry cannot give has names the build does not know.
                Some((true, None)) if self.whole_value(value).is_some_and(|col| col.type_oid == oid::RECORD) => self.node(&Shape::Row { probe: *row }, path, unresolved),
                Some((true, None)) => {
                    unresolved.push(display_path(path));
                    (Type::unknown(), false)
                }
                Some((false, _)) => self.node(value, path, unresolved),
                None => {
                    unresolved.push(display_path(path));
                    (Type::unknown(), false)
                }
            },
            // An edit that leaves an object naming a key twice, a row of two columns of one name,
            // is JSON and no error, as it is where the edit is not read.
            Shape::Merge { .. } | Shape::Without { .. } => {
                let (fields, non_null) = self.object(shape, path, unresolved);
                let mut ty = fields.map(Type::structure).unwrap_or_else(|| self.registry.render(oid::JSONB));
                hide_repeated(&mut ty);
                (ty, non_null)
            }
            Shape::Stripped(inner) => {
                let (ty, non_null) = self.node(inner, path, unresolved);
                (self.without_nulls(ty, strip), non_null)
            }
            // A placeholder carries the type the statement's own describe gave it; whether it
            // arrived null is the caller's business, so the field stays nullable.
            Shape::Nullable(inner) => (self.node(inner, path, unresolved).0, false),
            Shape::NullWith { shape, column } => {
                let (ty, non_null) = self.node(shape, path, unresolved);
                (ty, non_null && self.node(column, path, &mut Vec::new()).1)
            }
            // One of several values, each as the JSON it holds: a CASE's is NULL where the branch it
            // takes is, and a `coalesce`'s only where every value is, none read past the first that
            // never is.
            Shape::Choice { arms, first } => {
                let (mut members, mut lost) = (Vec::with_capacity(arms.len()), Vec::new());
                let mut non_null = !*first;
                for arm in arms {
                    let (ty, arm_non_null) = self.node(arm, path, &mut lost);
                    members.push(content(ty));
                    if !*first {
                        non_null &= arm_non_null;
                    } else if arm_non_null {
                        non_null = true;
                        break;
                    }
                }
                // Two branches may leave the same path untyped.
                for path in lost {
                    if !unresolved.contains(&path) {
                        unresolved.push(path);
                    }
                }
                // A member that claims nothing, any JSON or a value of no known type, holds every other.
                (match members.iter().position(untyped) {
                    Some(at) => members.swap_remove(at),
                    None => reylo_engine_core::shape::one_of(members),
                }, non_null)
            }
            Shape::Param(n) => match self.param_oids.get((*n as usize).saturating_sub(1)) {
                Some(o) => (self.registry.render(*o), false),
                None => {
                    unresolved.push(display_path(path));
                    (Type::unknown(), false)
                }
            },
            Shape::Unknown => {
                unresolved.push(display_path(path));
                (Type::unknown(), false)
            }
        }
    }
}

/// Whether a value is the NULL the statement writes there, which what leaves a null out always does.
fn always_null(ty: &Type) -> bool {
    matches!(ty.kind, Kind::Null)
}

/// An object without its own null keys: each is absent then, and where it is there null only as a
/// value of its type may be whatever leaves a null out (`ABSENT ON NULL` returning `json` keeps a
/// JSON `null`). One that is always null is never there.
fn leave_out(ty: &mut Type) {
    // JSON the statement did not build, or a value of no known type, as one a user's cast writes.
    let may_hold_null = |ty: &Type| ty.is_unknown() || may_be_json_null(ty);
    let Kind::Struct(record) = &mut ty.kind else { return };
    // One beside another key of its name may be the value that name holds ([`hide_repeated`]).
    let names: HashSet<String> = record.fields.iter().map(|field| field.name.clone()).collect();
    if names.len() == record.fields.len() {
        record.fields.retain(|field| !always_null(&field.ty));
    }
    record.extra.take_if(|extra| always_null(&extra.ty));
    for field in &mut record.fields {
        let null = may_hold_null(&field.ty);
        field.optional |= field.nullable || null;
        field.nullable = null;
    }
    if let Some(extra) = &mut record.extra {
        extra.nullable &= may_hold_null(&extra.ty);
    }
}

/// A document as `json[b]_strip_nulls` leaves it ([`Shape::Stripped`]): each object in it, at any
/// depth, without its null keys. Two items of an array, or two alternatives, that differed only by
/// such a key are alike now, and an object a JSON Schema describes may no longer keep to it.
fn strip(ty: &mut Type) {
    leave_out(ty);
    match &mut ty.kind {
        Kind::Array(array) => array.distinct = false,
        Kind::Json(json) => json.schema = json.schema.take().filter(crate::schema_type::is_scalar),
        // One with a name is a type's own (`inet`), and holds no object.
        Kind::Union(union) if ty.label.is_none() => {
            let mut members = std::mem::take(&mut union.members);
            members.iter_mut().for_each(strip);
            *ty = Type::union(members);
            return;
        }
        _ => {}
    }
    each_slot(ty, &|_, inner| strip(inner));
}

/// The fields of an object of exactly these keys: a struct with no pattern, no keys beyond them
/// and none that may be absent.
fn keys(ty: Type) -> Option<Vec<Field>> {
    match ty.kind {
        Kind::Struct(s) if s.patterns.is_empty() && s.extra.is_none() && s.fields.iter().all(|f| !f.optional) => Some(s.fields),
        _ => None,
    }
}

fn join(path: &str, key: &str) -> String {
    if path.is_empty() {
        key.to_string()
    } else if key == "[]" {
        format!("{path}[]")
    } else {
        format!("{path}.{key}")
    }
}

/// The path [`display_path`] gives the value itself.
const WHOLE: &str = "the whole value";

fn display_path(path: &str) -> String {
    if path.is_empty() {
        WHOLE.to_string()
    } else {
        path.to_string()
    }
}

// ---------------------------------------------------------------------------------------------
// Parse-tree helpers
// ---------------------------------------------------------------------------------------------

/// A FROM item with every inner join in it that tests a condition, an ON, a USING or a NATURAL
/// one, read as a LEFT join, so that the condition narrows nothing on the side it keeps. Each
/// subquery is a query of its own, and keeps its joins.
fn untested_joins(mut node: Node) -> Node {
    if let Some(NodeEnum::JoinExpr(j)) = node.node.as_mut() {
        if j.jointype == protobuf::JoinType::JoinInner as i32 && (j.quals.is_some() || !j.using_clause.is_empty() || j.is_natural) {
            j.jointype = protobuf::JoinType::JoinLeft as i32;
        }
        for side in [&mut j.larg, &mut j.rarg] {
            if let Some(n) = side.take() {
                *side = Some(Box::new(untested_joins(*n)));
            }
        }
    }
    node
}

/// `from` with each outer join that may null `alias`'s row made one that keeps the row: a LEFT
/// JOIN with the alias on its right side, or a RIGHT JOIN with it on its left, an inner one, and a
/// FULL JOIN one that preserves the alias's side. The rows where the alias's row is there are the
/// same rows: an outer join puts its nullable side's row only beside a row its ON held for, as an
/// inner join does, and a FULL JOIN's side keeps every row of its own either way. `None` where no
/// join can null the alias, or none of `from` goes by it.
pub(crate) fn row_present(from: &[Node], alias: &str) -> Option<Vec<Node>> {
    use protobuf::JoinType;
    /// Whether `node` holds the item `alias` names, making the joins above it keep its row.
    fn keep(node: &mut Node, alias: &str, changed: &mut bool) -> bool {
        let named = |a: Option<&protobuf::Alias>| a.is_some_and(|a| a.aliasname == alias);
        match node.node.as_mut() {
            Some(NodeEnum::RangeVar(rv)) => rv.alias.as_ref().map_or(rv.relname.as_str(), |a| a.aliasname.as_str()) == alias,
            Some(NodeEnum::RangeTableSample(t)) => t.relation.as_deref_mut().is_some_and(|r| keep(r, alias, changed)),
            Some(NodeEnum::RangeSubselect(r)) => named(r.alias.as_ref()),
            Some(NodeEnum::RangeFunction(r)) => named(r.alias.as_ref()),
            Some(NodeEnum::RangeTableFunc(r)) => named(r.alias.as_ref()),
            // A join with an alias of its own hides the names inside it.
            Some(NodeEnum::JoinExpr(j)) if j.alias.is_some() => named(j.alias.as_ref()),
            Some(NodeEnum::JoinExpr(j)) => {
                let left = j.larg.as_deref_mut().is_some_and(|n| keep(n, alias, changed));
                let right = j.rarg.as_deref_mut().is_some_and(|n| keep(n, alias, changed));
                let kept = match JoinType::try_from(j.jointype) {
                    Ok(JoinType::JoinLeft) if right => Some(JoinType::JoinInner),
                    Ok(JoinType::JoinRight) if left => Some(JoinType::JoinInner),
                    Ok(JoinType::JoinFull) if left => Some(JoinType::JoinLeft),
                    Ok(JoinType::JoinFull) if right => Some(JoinType::JoinRight),
                    _ => None,
                };
                if let Some(kept) = kept {
                    j.jointype = kept as i32;
                    *changed = true;
                }
                left || right
            }
            _ => false,
        }
    }
    let mut from = from.to_vec();
    let mut changed = false;
    for item in &mut from {
        keep(item, alias, &mut changed);
    }
    changed.then_some(from)
}

pub fn as_select(node: &Node) -> Option<&SelectStmt> {
    match node.node.as_ref()? {
        NodeEnum::SelectStmt(s) => Some(s),
        _ => None,
    }
}

/// Whether the walk can read what a query collects from its one target alone: a query with no WITH
/// of its own, which no probe carries, no grouping sets, which null what they group by, and no
/// VALUES list or set operation, whose rows no one target reads.
fn reads_one_target(select: &SelectStmt) -> bool {
    select.with_clause.is_none() && !has_grouping_sets(select) && select.values_lists.is_empty() && select.op == protobuf::SetOperation::SetopNone as i32
}

pub(crate) fn single_target(select: &SelectStmt) -> Option<&ResTarget> {
    if select.target_list.len() != 1 {
        return None;
    }
    match select.target_list[0].node.as_ref()? {
        NodeEnum::ResTarget(rt) => Some(rt),
        _ => None,
    }
}

/// The name of a single output column, if known. An expanding target ignores its alias.
pub(crate) fn certain_name(rt: &ResTarget) -> Option<String> {
    let value = rt.val.as_deref()?;
    if crate::infer::spreads(value) {
        return None;
    }
    if !rt.name.is_empty() {
        return Some(rt.name.clone());
    }
    implicit_name(value).map(|(name, _)| name)
}

/// The name Postgres gives an entry of a select list that has no alias, with its strength as
/// Postgres's `FigureColname` ranks it (0 for `?column?`, 1 for a type's or `case`, 2 for a name
/// of its own); `None` for an expression whose name the engine does not read, which may be any.
fn implicit_name(node: &Node) -> Option<(String, u8)> {
    let unnamed = || Some(("?column?".to_string(), 0));
    match node.node.as_ref()? {
        NodeEnum::ColumnRef(c) => Some((last_string(&c.fields)?, 2)),
        NodeEnum::FuncCall(f) => Some((last_string(&f.funcname)?, 2)),
        NodeEnum::AExpr(e) if e.kind == protobuf::AExprKind::AexprNullif as i32 => Some(("nullif".into(), 2)),
        NodeEnum::AExpr(_) | NodeEnum::AConst(_) | NodeEnum::BoolExpr(_) | NodeEnum::ParamRef(_) | NodeEnum::NullTest(_) | NodeEnum::BooleanTest(_) => unnamed(),
        NodeEnum::TypeCast(t) => match implicit_name(t.arg.as_deref()?)? {
            (name, 2) => Some((name, 2)),
            _ => Some((last_string(&t.type_name.as_ref()?.names)?, 1)),
        },
        NodeEnum::CollateClause(c) => implicit_name(c.arg.as_deref()?),
        NodeEnum::CaseExpr(c) => match c.defresult.as_deref() {
            None => Some(("case".into(), 1)),
            Some(d) => match implicit_name(d)? {
                (name, 2) => Some((name, 2)),
                _ => Some(("case".into(), 1)),
            },
        },
        NodeEnum::CoalesceExpr(_) => Some(("coalesce".into(), 2)),
        NodeEnum::AArrayExpr(_) => Some(("array".into(), 2)),
        NodeEnum::RowExpr(_) => Some(("row".into(), 2)),
        NodeEnum::GroupingFunc(_) => Some(("grouping".into(), 2)),
        NodeEnum::MinMaxExpr(m) => Some((if m.op == protobuf::MinMaxOp::IsGreatest as i32 { "greatest" } else { "least" }.into(), 2)),
        NodeEnum::SqlvalueFunction(v) => Some((crate::infer::sql_value_function_name(v)?.to_string(), 2)),
        // A scalar subquery contributes its analyzed output name at full strength, even a
        // cast's type. Never upgrade a guess about an unknown expression or a star to a name.
        NodeEnum::SubLink(l) if l.sub_link_type == protobuf::SubLinkType::ExprSublink as i32 => {
            let rt = single_target(as_select(l.subselect.as_deref()?)?)?;
            Some((certain_name(rt)?, 2))
        }
        NodeEnum::SubLink(l) if l.sub_link_type == protobuf::SubLinkType::ExistsSublink as i32 => Some(("exists".into(), 2)),
        NodeEnum::SubLink(l) if l.sub_link_type == protobuf::SubLinkType::ArraySublink as i32 => Some(("array".into(), 2)),
        _ => None,
    }
}

fn func_name(f: &protobuf::FuncCall) -> Option<String> {
    last_string(&f.funcname)
}

pub(crate) fn last_string(nodes: &[Node]) -> Option<String> {
    match nodes.last()?.node.as_ref()? {
        NodeEnum::String(s) => Some(s.sval.clone()),
        _ => None,
    }
}

fn string_node(value: &str) -> Node {
    Node { node: Some(NodeEnum::String(protobuf::String { sval: value.to_string() })) }
}

pub(crate) fn is_star(node: &Node) -> bool {
    match node.node.as_ref() {
        Some(NodeEnum::ColumnRef(c)) => {
            c.fields.last().is_some_and(|f| matches!(f.node.as_ref(), Some(NodeEnum::AStar(_))))
        }
        _ => false,
    }
}

/// A key and its value added to an object's fields. A key given twice stays twice, which the
/// result's naming rules refuse ([`crate::analysis::repeated_field`]).
fn set_field(fields: &mut Vec<(String, Shape)>, key: String, value: Shape) {
    fields.push((key, value));
}

/// A literal string, which is the only thing a key may be.
fn string_const(node: &Node) -> Option<String> {
    match node.node.as_ref()? {
        NodeEnum::AConst(c) if !c.isnull => match c.val.as_ref()? {
            protobuf::a_const::Val::Sval(s) => Some(s.sval.clone()),
            _ => None,
        },
        _ => None,
    }
}

/// A default that leaves a `coalesce` over a placeholder the placeholder's type, as JSON writes it:
/// a NULL or an untyped string, which take that type, and an integer or a boolean, which coalesce
/// only with a type of their own kind (`int2` widens to `int4`, an integer all the same).
fn keeps_param_type(node: &Node) -> bool {
    use protobuf::a_const::Val;
    matches!(node.node.as_ref(), Some(NodeEnum::AConst(c)) if c.isnull || matches!(c.val, Some(Val::Sval(_) | Val::Ival(_) | Val::Boolval(_))))
}

/// The expression a SQL/JSON value reads: none for one written `FORMAT JSON`, which parses it as
/// JSON, of no shape the build reads.
fn json_value_expr(value: &protobuf::JsonValueExpr) -> Option<&Node> {
    value.raw_expr.as_deref().filter(|_| !parses_json(value.format.as_ref()))
}

/// Whether a SQL/JSON value is written `FORMAT JSON`, which parses text as JSON: a value of no
/// shape the build reads.
fn parses_json(format: Option<&protobuf::JsonFormat>) -> bool {
    format.is_some_and(|f| f.format_type != protobuf::JsonFormatType::JsFormatDefault as i32 && f.format_type != protobuf::JsonFormatType::Undefined as i32)
}

/// Whether `JSON_OBJECT` or `JSON_ARRAY` returns JSON: by default, or `RETURNING json` or `jsonb`.
fn returns_json(output: Option<&protobuf::JsonOutput>) -> bool {
    output.and_then(|o| o.type_name.as_ref()).is_none_or(|t| t.array_bounds.is_empty() && crate::infer::builtin_name(&t.names).is_some_and(|n| n == "json" || n == "jsonb"))
}

/// Whether a shape is JSON the statement builds, alone, where it may be NULL (a scalar subquery's),
/// without its null keys, or as every value of a choice. A value read as it is (a column, a
/// placeholder), nullable or not, is none: a leaf is nullable under grouping sets, in a RETURNING's
/// old or new row and beside a set-returning call. Nor is a whole row, whose shape a cast to JSON
/// does not keep.
fn builds(shape: &Shape) -> bool {
    match shape {
        Shape::Object { .. } | Shape::Array { .. } | Shape::Record { .. } | Shape::Tuple { .. } | Shape::Merge { .. } | Shape::Without { .. } => true,
        Shape::Choice { arms, .. } => arms.iter().all(builds),
        Shape::Nullable(inner) | Shape::NullWith { shape: inner, .. } | Shape::Stripped(inner) => builds(inner),
        _ => false,
    }
}

/// Whether a shape is a value a choice may take ([`Shape::Choice`]): JSON the statement builds
/// ([`builds`]), or a whole row's (`to_jsonb(u)`), NULL where it may be, or a choice of either.
fn alternative(shape: &Shape) -> bool {
    match shape {
        Shape::Row { .. } | Shape::RowOrValue { row: Some(_), .. } => true,
        Shape::Choice { arms, .. } => arms.iter().all(alternative),
        Shape::Nullable(inner) | Shape::NullWith { shape: inner, .. } | Shape::Stripped(inner) => alternative(inner),
        shape => builds(shape),
    }
}

/// Whether a cast is to `json` or `jsonb` itself: `x::jsonb[]` is an array of them, and a type of
/// either name in another schema is somebody else's.
fn casts_to_json(t: &protobuf::TypeCast) -> bool {
    t.type_name.as_ref().and_then(crate::infer::scalar_name).is_some_and(|n| n == "json" || n == "jsonb")
}

/// The `u` of `u.*`, a whole row by its alias.
fn star_alias(node: &Node) -> Option<String> {
    match node.node.as_ref()? {
        NodeEnum::ColumnRef(c) if c.fields.len() == 2 && is_star(node) => last_string(&c.fields[..1]),
        _ => None,
    }
}

/// Every name a column reference of one field in `expr` reads, inside its subqueries too.
fn bare_names(expr: &Node) -> Vec<String> {
    fn sval(v: &Value) -> Option<&str> {
        match v {
            Value::Object(map) => map.iter().find_map(|(key, child)| if key == "sval" { child.as_str() } else { sval(child) }),
            _ => None,
        }
    }
    fn walk(v: &Value, out: &mut Vec<String>) {
        match v {
            Value::Object(map) => {
                for (key, child) in map {
                    let one = child.get("fields").and_then(Value::as_array).filter(|f| key == "ColumnRef" && f.len() == 1);
                    match one.and_then(|f| sval(&f[0])) {
                        Some(name) => out.push(name.to_string()),
                        None => walk(child, out),
                    }
                }
            }
            Value::Array(items) => items.iter().for_each(|i| walk(i, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    if let Ok(tree) = serde_json::to_value(expr) {
        walk(&tree, &mut out);
    }
    out
}

/// A bare `u`, the alias form `to_jsonb` takes for a whole row.
fn bare_alias(node: &Node) -> Option<String> {
    match node.node.as_ref()? {
        NodeEnum::ColumnRef(c) if c.fields.len() == 1 => last_string(&c.fields),
        _ => None,
    }
}

/// The placeholder this expression is, alone or under the one cast that types it: its type is then
/// the value's. Under a second cast the value is of that cast's type (`$1::int::text` is a text),
/// which no describe of the statement reports for the placeholder.
fn param_number(node: &Node) -> Option<i32> {
    match node.node.as_ref()? {
        NodeEnum::ParamRef(p) => Some(p.number),
        NodeEnum::TypeCast(t) => match t.arg.as_deref()?.node.as_ref()? {
            NodeEnum::ParamRef(p) => Some(p.number),
            _ => None,
        },
        _ => None,
    }
}

/// Whether a placeholder appears anywhere below this node.
fn contains_param<T: serde::Serialize>(node: &T) -> bool {
    fn hunt(v: &Value) -> bool {
        match v {
            Value::Object(map) => map.contains_key("ParamRef") || map.values().any(hunt),
            Value::Array(items) => items.iter().any(hunt),
            _ => false,
        }
    }
    serde_json::to_value(node).is_ok_and(|v| hunt(&v))
}

/// `EXISTS (SELECT)`, true or false and reading nothing.
fn exists_nothing() -> Node {
    let nothing = Node { node: Some(NodeEnum::SelectStmt(Box::default())) };
    Node { node: Some(NodeEnum::SubLink(Box::new(protobuf::SubLink { sub_link_type: protobuf::SubLinkType::ExistsSublink as i32, subselect: Some(Box::new(nothing)), location: -1, ..Default::default() }))) }
}

/// `expr` with each EXISTS outside its other subqueries reading nothing.
fn without_exists(expr: &Node) -> Node {
    let mut out = expr.clone();
    crate::returning::visit(&mut out, &mut |node| {
        if matches!(node, NodeEnum::SubLink(s) if s.sub_link_type == protobuf::SubLinkType::ExistsSublink as i32) {
            *node = exists_nothing().node.expect("a subquery");
        }
    });
    out
}

/// Whether an expression is `x IN (SELECT …)`, or `x op ANY` or `ALL (SELECT …)`, under a NOT or not.
fn tests_subquery(expr: &Node) -> bool {
    match expr.node.as_ref() {
        Some(NodeEnum::BoolExpr(b)) => b.boolop == protobuf::BoolExprType::NotExpr as i32 && b.args.iter().all(tests_subquery),
        Some(NodeEnum::SubLink(s)) => crate::infer::quantified(s),
        _ => false,
    }
}

/// The first name of each qualified one in an expression, its subqueries' included.
fn qualifiers(expr: &Node) -> Vec<String> {
    fn walk(v: &Value, out: &mut Vec<String>) {
        match v {
            Value::Object(map) => map.iter().for_each(|(key, child)| match child.get("fields").and_then(Value::as_array) {
                Some(fields) if key == "ColumnRef" => out.extend(fields.first().filter(|_| fields.len() > 1).and_then(|f| f.pointer("/node/String/sval")?.as_str()).map(String::from)),
                _ => walk(child, out),
            }),
            Value::Array(items) => items.iter().for_each(|i| walk(i, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    if let Ok(tree) = serde_json::to_value(expr) {
        walk(&tree, &mut out);
    }
    out
}

/// Whether an expression calls a function over a window by a name, outside its subqueries, whose
/// windows are their own.
fn names_window(expr: &Node) -> bool {
    fn hunt(v: &Value) -> bool {
        match v {
            Value::Object(map) => map.iter().any(|(key, child)| match key.as_str() {
                "over" => ["name", "refname"].iter().any(|name| child.get(name).and_then(Value::as_str).is_some_and(|n| !n.is_empty())),
                "subselect" => false,
                _ => hunt(child),
            }),
            Value::Array(items) => items.iter().any(hunt),
            _ => false,
        }
    }
    serde_json::to_value(expr).is_ok_and(|v| hunt(&v))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shapes(sql: &str) -> Plan {
        let columns: Columns = [("users", vec!["id", "email", "name", "doc"]), ("posts", vec!["id", "author_id", "title", "body"]), ("comments", vec!["id", "post_id", "body", "created_at"])].into_iter().collect();
        plan(sql, Dialect::Postgres, &Trust::default(), &columns, false)
    }

    #[test]
    fn a_correlated_derived_table_is_read_after_the_queries_around_it() {
        // The derived table reads `p` of the query around it, which the wider probe holds as an
        // item left of it: LATERAL, the derived table reads it there.
        let p = shapes(
            "SELECT p.id, (SELECT coalesce(json_agg(json_build_object('id', c.id)), '[]')
                FROM (SELECT c.id FROM comments c WHERE c.post_id = p.id LIMIT 2) c) AS comments
             FROM posts p",
        );
        assert_eq!(p.probes[0].sql, "SELECT c.id AS a0 FROM (SELECT c.id FROM comments c WHERE c.post_id = p.id LIMIT 2) c");
        assert_eq!(p.probes[0].wider.as_deref(), Some("SELECT c.id AS a0 FROM posts p, LATERAL (SELECT c.id FROM comments c WHERE c.post_id = p.id LIMIT 2) c"));
    }

    #[test]
    fn a_join_that_reads_a_query_around_it_in_its_on_is_read_in_a_lateral_subquery() {
        // No item beside a join is in scope in its ON, so the FROM is a subquery of the probe's.
        let p = shapes(
            "SELECT p.id, (SELECT json_agg(json_build_object('id', c.id, 'name', u.name))
                FROM comments c JOIN users u ON u.id = c.user_id AND c.post_id = p.id) AS comments
             FROM posts p",
        );
        assert_eq!(
            p.probes[0].wider.as_deref(),
            Some("SELECT reylo_probe.* FROM posts p, LATERAL (SELECT c.id AS a0, u.name AS a1 FROM comments c JOIN users u ON u.id = c.user_id AND c.post_id = p.id) reylo_probe")
        );
        // A join whose ON reads its own items alone is no such join.
        let p = shapes(
            "SELECT p.id, (SELECT json_agg(json_build_object('id', c.id, 'name', u.name))
                FROM comments c JOIN users u ON u.id = c.user_id WHERE c.post_id = p.id) AS comments
             FROM posts p",
        );
        assert_eq!(p.probes[0].wider.as_deref(), Some("SELECT c.id AS a0, u.name AS a1 FROM posts p, comments c JOIN users u ON u.id = c.user_id"));
    }

    #[test]
    fn a_nested_aggregate_becomes_one_probe_over_the_subquery() {
        let p = shapes(
            "SELECT p.id, p.title,
               (SELECT coalesce(jsonb_agg(jsonb_build_object('id', c.id, 'body', c.body) ORDER BY c.created_at), '[]'::jsonb)
                FROM comments c WHERE c.post_id = p.id) AS comments
             FROM posts p",
        );
        assert_eq!(p.probes.len(), 1);
        assert_eq!(p.probes[0].sql, "SELECT c.id AS a0, c.body AS a1 FROM comments c");
        assert_eq!(p.probes[0].wider.as_deref(), Some("SELECT c.id AS a0, c.body AS a1 FROM posts p, comments c"));
        assert_eq!(p.columns.len(), 1);
        let (place, shape) = &p.columns[0];
        assert_eq!(*place, 2, "the third target");
        let Shape::Array { items, non_null, .. } = shape else { panic!("{shape:?}") };
        assert!(non_null, "coalesce(…, '[]') makes the array non-null");
        assert_eq!(
            **items,
            Shape::Object {
                fields: vec![
                    ("id".into(), Shape::Column { probe: 0, index: 0 }),
                    ("body".into(), Shape::Column { probe: 0, index: 1 }),
                ],
                non_null: true,
                skips_nulls: false,
            }
        );
    }

    #[test]
    fn an_aggregate_beside_a_column_is_probed_under_the_group_by() {
        let probes = |sql: &str| shapes(sql).probes.into_iter().map(|p| p.sql).collect::<Vec<_>>();
        // The statement's own expressions under its GROUP BY, its bare columns and the arguments
        // of its aggregates without it.
        assert_eq!(
            probes("SELECT jsonb_build_object('name', u.name, 'n', count(p.id), 'titles', jsonb_agg(p.title)) AS j FROM users u JOIN posts p ON p.author_id = u.id GROUP BY u.id"),
            vec![
                "SELECT u.name AS a0, p.title AS a1 FROM users u JOIN posts p ON p.author_id = u.id",
                "SELECT count(p.id) AS a0 FROM users u JOIN posts p ON p.author_id = u.id GROUP BY u.id",
            ]
        );
        // A statement that aggregates without a GROUP BY probes its aggregates without one.
        assert_eq!(
            probes("SELECT jsonb_build_object('titles', jsonb_agg(p.title), 'n', count(*)) AS j FROM posts p"),
            vec!["SELECT p.title AS a0 FROM posts p", "SELECT count(*) AS a0 FROM posts p"]
        );
        // One that neither groups nor aggregates keeps its one probe, and a GROUP BY by position
        // or by a name of the select list names the probe's own columns, so it is not carried.
        assert_eq!(probes("SELECT jsonb_build_object('n', lower(u.name), 'id', u.id) AS j FROM users u"), vec!["SELECT lower(u.name) AS a0, u.id AS a1 FROM users u"]);
        // A value that aggregates and one that doesn't then go in probes apart, each valid alone.
        assert_eq!(probes("SELECT jsonb_build_object('n', count(*), 'name', u.name) AS j FROM users u GROUP BY 1"), vec!["SELECT count(*) AS a0 FROM users u", "SELECT u.name AS a0 FROM users u"]);
        assert_eq!(
            probes("SELECT jsonb_build_object('n', count(*), 'm', max(p.title)) AS j, lower(p.title) AS t FROM posts p GROUP BY t"),
            vec!["SELECT count(*) AS a0, max(p.title) AS a1 FROM posts p"]
        );
        assert_eq!(probes("SELECT jsonb_build_object('n', count(*)) AS j, lower(p.title) FROM posts p GROUP BY lower"), vec!["SELECT count(*) AS a0 FROM posts p"]);
        // A bare name no target carries, or a column's own, is the FROM's, and is carried.
        assert_eq!(
            probes("SELECT jsonb_build_object('n', count(*)) AS j, p.title FROM posts p GROUP BY title"),
            vec!["SELECT count(*) AS a0 FROM posts p GROUP BY title"]
        );
    }

    #[test]
    fn an_aggregate_under_a_plain_group_by_is_an_array() {
        let non_null = |sql: &str| match &shapes(sql).columns[0].1 {
            Shape::Array { non_null, .. } => *non_null,
            shape => panic!("{sql}: {shape:?}"),
        };
        // Every group has a row, and a NULL input is a JSON null in the array.
        assert!(non_null("SELECT jsonb_agg(p.title ORDER BY p.id) AS titles FROM posts p GROUP BY p.author_id"));
        assert!(non_null("SELECT json_agg(p) AS rows FROM users u LEFT JOIN posts p ON p.author_id = u.id GROUP BY u.id"));
        // Nested in an object of the grouped statement's own, the aggregate is still its own.
        let p = shapes("SELECT jsonb_build_object('titles', jsonb_agg(p.title)) AS o FROM posts p GROUP BY p.author_id");
        let Shape::Object { fields, .. } = &p.columns[0].1 else { panic!() };
        assert!(matches!(fields[0].1, Shape::Array { non_null: true, .. }));
        // A FILTER can leave a group no rows, a window frame can be empty, a grouping set's row
        // may aggregate none, and without a GROUP BY there may be no rows at all.
        assert!(!non_null("SELECT jsonb_agg(p.title) FILTER (WHERE p.id > 1) AS titles FROM posts p GROUP BY p.author_id"));
        assert!(!non_null("SELECT jsonb_agg(p.title) OVER (ROWS BETWEEN 1 FOLLOWING AND 1 FOLLOWING) AS next FROM posts p GROUP BY p.title"));
        assert!(!non_null("SELECT jsonb_agg(p.title) AS titles FROM posts p GROUP BY ROLLUP (p.author_id)"));
        assert!(!non_null("SELECT jsonb_agg(p.title) AS titles FROM posts p GROUP BY GROUPING SETS ((p.author_id), ())"));
        assert!(!non_null("SELECT jsonb_agg(p.title) AS titles FROM posts p"));
        // Inside a subquery the aggregate may be the outer query's, and a grouped subquery may
        // find no group.
        assert!(!non_null("SELECT (SELECT jsonb_agg(c.body) FROM comments c WHERE c.post_id = p.id GROUP BY c.post_id) AS bodies FROM posts p GROUP BY p.id"));
        // A group holds a row where a FROM that always holds one feeds it, and where a HAVING
        // keeps only groups that count one.
        assert!(non_null("SELECT jsonb_agg(1) AS ones"));
        assert!(non_null("SELECT jsonb_agg(x) AS xs FROM (VALUES (1), (2)) v (x)"));
        assert!(non_null("SELECT jsonb_agg(p.title) AS titles FROM posts p HAVING count(*) > 0"));
        assert!(non_null("SELECT jsonb_agg(p.title) AS titles FROM posts p HAVING max(p.id) > 0 AND 1 <= count(p.id)"));
        assert!(!non_null("SELECT jsonb_agg(p.title) AS titles FROM posts p HAVING count(*) >= 0"));
        assert!(!non_null("SELECT jsonb_agg(p.title) AS titles FROM posts p HAVING count(*) > 0 OR max(p.id) IS NULL"));
        assert!(!non_null("SELECT jsonb_agg(x) AS xs FROM (VALUES (1), (2)) v (x) WHERE x > 1"));
        // An aggregate of the query around a subquery has that query's rows.
        let field = |sql: &str| match &shapes(sql).columns[0].1 {
            Shape::Object { fields, .. } => matches!(fields[0].1, Shape::Array { non_null: true, .. }),
            shape => panic!("{sql}: {shape:?}"),
        };
        assert!(field("SELECT jsonb_build_object('titles', (SELECT jsonb_agg(p.title))) AS o FROM posts p GROUP BY p.author_id"));
        assert!(!field("SELECT jsonb_build_object('titles', (SELECT jsonb_agg(p.title))) AS o FROM posts p"));
        assert!(!field("SELECT jsonb_build_object('titles', (SELECT jsonb_agg(p.title) FROM (VALUES (1)) v (x))) AS o FROM posts p"));
        // A value that calls an aggregate is read by a probe, which is told whether the groups of
        // the queries its aggregates belong to hold a row.
        let held = |sql: &str| shapes(sql).held;
        assert_eq!(held("SELECT jsonb_build_object('total', sum(1)) AS o"), vec![true]);
        assert_eq!(held("SELECT jsonb_build_object('total', sum(p.id)) AS o FROM posts p HAVING count(*) > 0"), vec![true]);
        assert_eq!(held("SELECT jsonb_build_object('total', sum(x)) AS o FROM (VALUES (1)) v (x) WHERE x > 5"), vec![false]);
        assert_eq!(held("SELECT jsonb_build_object('total', (SELECT sum(x) FROM (VALUES (1)) v (x) WHERE x > 5)) AS o"), vec![false]);
        assert_eq!(held("SELECT jsonb_build_object('total', (SELECT sum(p.id))) AS o FROM posts p GROUP BY p.author_id"), vec![true]);
        assert_eq!(held("SELECT jsonb_build_object('total', (SELECT sum(p.id))) AS o FROM posts p"), vec![false]);
        assert_eq!(held("SELECT jsonb_build_object('title', p.title) AS o FROM posts p"), vec![false]);
        // A drafted FROM may hold that query's, whose aggregate the GROUP BY beside it never groups.
        let columns: Columns = [("posts", vec!["id", "author_id", "title", "body"])].into_iter().collect();
        let drafted = Trust { drafted: Some(false), ..Trust::default() };
        let drafted = plan("SELECT jsonb_build_object('titles', (SELECT jsonb_agg(p.title))) AS o FROM posts p GROUP BY p.author_id", Dialect::Postgres, &drafted, &columns, false);
        assert!(matches!(&drafted.columns[0].1, Shape::Object { fields, .. } if matches!(fields[0].1, Shape::Array { non_null: false, .. })), "{:?}", drafted.columns);
    }

    #[test]
    fn a_window_call_reads_the_grouped_rows() {
        let probes = |sql: &str| shapes(sql).probes.into_iter().map(|p| p.sql).collect::<Vec<_>>();
        // A column beside an aggregate there is the GROUP BY's to allow: without it the server refuses
        // the probe, and every value the probe holds loses its type.
        assert_eq!(
            probes("SELECT jsonb_agg(max(p.title)) OVER () AS a, jsonb_agg(count(*) + p.id) OVER () AS b, jsonb_build_object('n', count(*)) AS o FROM posts p GROUP BY p.id, p.title"),
            ["SELECT max(p.title) AS a0, count(*) + p.id AS a1 FROM posts p GROUP BY p.id, p.title", "SELECT count(*) AS a0 FROM posts p GROUP BY p.id, p.title"]
        );
        assert_eq!(
            probes("SELECT jsonb_agg(count(*) + p.id) FILTER (WHERE p.id > 1) OVER () AS a FROM posts p GROUP BY p.id"),
            ["SELECT count(*) + p.id AS a0 FROM posts p WHERE p.id > 1 GROUP BY p.id"]
        );
        // What needs no GROUP BY there is read as it was, its bare columns beside the rest, and so is
        // a LATERAL subquery's select list under a filtered aggregate.
        assert_eq!(
            probes("SELECT jsonb_agg(max(p.title)) FILTER (WHERE p.id > 1) OVER () AS a, jsonb_agg(jsonb_build_object('k', p.id, 'v', p.id + 1)) FILTER (WHERE p.id > 1) OVER () AS b FROM posts p GROUP BY p.id, $1"),
            ["SELECT max(p.title) AS a0 FROM posts p WHERE p.id > 1", "SELECT p.id AS a0, p.id + 1 AS a1 FROM posts p WHERE p.id > 1"]
        );
        assert_eq!(
            probes("SELECT jsonb_agg(l.doc) FILTER (WHERE true) AS a FROM posts p, LATERAL (SELECT jsonb_build_object('hi', coalesce(max(c.id), 0), 'lo', coalesce(min(c.id), 0)) AS doc FROM comments c GROUP BY c.post_id) l"),
            ["SELECT COALESCE(max(c.id), 0) AS a0, COALESCE(min(c.id), 0) AS a1 FROM comments c GROUP BY c.post_id"]
        );
        assert_eq!(
            probes("SELECT jsonb_agg(coalesce(count(*) + p.id, 0)) FILTER (WHERE p.id > 1) OVER () AS a FROM posts p GROUP BY p.id"),
            ["SELECT COALESCE(count(*) + p.id, 0) AS a0 FROM posts p WHERE p.id > 1 GROUP BY p.id"]
        );
        assert_eq!(
            probes("SELECT jsonb_agg(coalesce(count(*) + p.id, 0)) OVER () AS a, jsonb_agg(p.id) OVER () AS b FROM posts p GROUP BY p.id"),
            ["SELECT COALESCE(count(*) + p.id, 0) AS a0 FROM posts p GROUP BY p.id", "SELECT p.id AS a0 FROM posts p"]
        );
        // An aggregate alone is valid without the GROUP BY, which may name what a probe does not hold,
        // such as a column of the select list. So is one beside a subquery's own columns, another
        // aggregate's or a type's modifier, and a column beside a subquery's own aggregate.
        for value in ["max(p.title)", "max(p.title) || (SELECT c.body FROM comments c LIMIT 1)", "max(p.title) || JSON_ARRAY(SELECT c.body FROM comments c)::text", "max(p.title) || JSON_ARRAYAGG(p.title)::text", "max(p.body)::geometry(point)", "p.title || JSON_ARRAY(SELECT max(c.body) FROM comments c)::text"] {
            let own = probes(&format!("SELECT jsonb_agg({value}) OVER () AS a FROM posts p GROUP BY p.id"));
            assert!(own.len() == 1 && !own[0].contains("GROUP BY"), "{own:?}");
        }
        for call in ["jsonb_agg(count(*) + p.id) OVER ()", "jsonb_object_agg(p.title, count(*) + p.id) OVER ()"] {
            let p = shapes(&format!("SELECT {call} AS counts, jsonb_build_object('n', max(p.title)) AS o FROM posts p GROUP BY p.id, p.title"));
            assert_eq!(p.probes.iter().map(|q| q.sql.as_str()).collect::<Vec<_>>(), ["SELECT count(*) + p.id AS a0 FROM posts p GROUP BY p.id, p.title", "SELECT max(p.title) AS a0 FROM posts p GROUP BY p.id, p.title"], "{call}");
            // Grouped by a name the select list gives, no probe can carry it, and the value that is
            // refused without it has a probe of its own.
            let p = shapes(&format!("SELECT p.id AS g, jsonb_build_object('n', max(p.title)) AS o, {call} AS counts, jsonb_agg(min(p.title)) OVER () AS m FROM posts p GROUP BY g, p.title"));
            assert_eq!(p.probes.iter().map(|q| q.sql.as_str()).collect::<Vec<_>>(), ["SELECT max(p.title) AS a0, min(p.title) AS a1 FROM posts p", "SELECT count(*) + p.id AS a0 FROM posts p"], "{call}");
        }
        // Where the GROUP BY can carry it, it stays with the rest, whose probe carries it for them too:
        // a subquery's read of the grouped column is valid only under it.
        assert_eq!(
            probes("SELECT jsonb_agg(count(*) + (SELECT p.id)) OVER () AS a, jsonb_agg(count(*) + p.id) OVER () AS b FROM posts p GROUP BY p.id"),
            ["SELECT count(*) + (SELECT p.id) AS a0, count(*) + p.id AS a1 FROM posts p GROUP BY p.id"]
        );
        // A correlated subquery's probe may be read over the FROMs around it too, where its GROUP BY may
        // name another column, so a mixed value there has a probe of its own.
        let p = shapes("SELECT s.doc FROM users u CROSS JOIN LATERAL (SELECT jsonb_build_object('top', jsonb_agg(max(p.id)) OVER (), 'counts', jsonb_object_agg(p.title, count(*) + p.id) OVER ()) AS doc FROM posts p WHERE p.author_id = u.id GROUP BY id, title) s");
        assert!(p.probes.iter().any(|q| q.sql == "SELECT max(p.id) AS a0 FROM posts p WHERE p.author_id = u.id"), "{:?}", p.probes);
        // In a subquery it may read a column of the query around, which the subquery's GROUP BY does not
        // hold, so it has a probe of its own there too.
        let p = shapes("SELECT (SELECT jsonb_build_object('n', count(*), 'sums', jsonb_agg(max(c.id) + p.id) OVER (), 'top', jsonb_agg(max(c.id)) OVER ()) FROM comments c GROUP BY c.post_id LIMIT 1) AS o FROM posts p");
        assert_eq!(p.probes.iter().map(|q| q.sql.as_str()).collect::<Vec<_>>(), ["SELECT count(*) AS a0 FROM comments c GROUP BY c.post_id", "SELECT max(c.id) + p.id AS a0 FROM posts p, comments c GROUP BY c.post_id", "SELECT max(c.id) AS a0 FROM comments c"]);
    }

    /// A value that names an item of a FROM around its query is read over both, apart from the query's own
    /// values: beside them a bare name both FROMs show, as `id`, would be refused, and cost each its type.
    #[test]
    fn a_value_of_a_from_around_is_probed_apart() {
        let p = shapes("SELECT (SELECT jsonb_agg(jsonb_build_object('id', id, 'team', p.name, 'in', p.id IN (SELECT author_id FROM posts), 'title', c.title)) FROM comments c) AS j FROM people p");
        assert_eq!(p.probes.iter().map(|q| q.sql.as_str()).collect::<Vec<_>>(), ["SELECT id AS a0, c.title AS a1 FROM comments c", "SELECT p.name AS a0, p.id IN (SELECT author_id FROM posts) AS a1 FROM people p, comments c"]);
    }

    #[test]
    fn a_scalar_subquery_probes_its_aggregates_under_its_own_group_by() {
        let probes = |sql: &str| shapes(sql).probes.into_iter().map(|p| p.sql).collect::<Vec<_>>();
        // The subquery's own expressions under its GROUP BY, its bare columns without it.
        assert_eq!(
            probes("SELECT (SELECT jsonb_build_object('name', u.name, 'posts', count(*)) FROM users u JOIN posts p ON p.author_id = u.id GROUP BY u.id ORDER BY count(*) DESC LIMIT 1) AS j"),
            vec!["SELECT u.name AS a0 FROM users u JOIN posts p ON p.author_id = u.id", "SELECT count(*) AS a0 FROM users u JOIN posts p ON p.author_id = u.id GROUP BY u.id"]
        );
        // One that aggregates without a GROUP BY probes its aggregates' arguments apart, inside
        // an aggregate of the statement's too.
        assert_eq!(
            probes("SELECT count(*) AS n, (SELECT jsonb_build_object('titles', jsonb_agg(p.title), 'n', count(*)) FROM posts p) AS j FROM users"),
            vec!["SELECT p.title AS a0 FROM posts p", "SELECT count(*) AS a0 FROM posts p"]
        );
        // An aggregate of the query around the subquery is one value for all of its rows, never
        // grouped by its GROUP BY, and in a probe apart from the subquery's bare column.
        assert_eq!(
            probes("SELECT (SELECT jsonb_build_object('title', p.title, 'name', max(u.name)) FROM posts p GROUP BY p.title LIMIT 1) AS j FROM users u"),
            vec!["SELECT p.title AS a0 FROM posts p", "SELECT max(u.name) AS a0 FROM users u, posts p"]
        );
        // Inside a subquery that groups, every group has a row.
        let p = shapes("SELECT (SELECT jsonb_build_object('titles', jsonb_agg(p.title)) FROM users u JOIN posts p ON p.author_id = u.id GROUP BY u.id LIMIT 1) AS j");
        let Shape::Object { fields, non_null: false, skips_nulls: false } = &p.columns[0].1 else { panic!("{:?}", p.columns) };
        assert!(matches!(fields[0].1, Shape::Array { non_null: true, .. }), "{fields:?}");
    }

    #[test]
    fn a_subquery_that_does_not_aggregate_is_nullable() {
        // One row is not guaranteed, so the object can come back NULL even though the
        // constructor itself never does.
        let p = shapes("SELECT (SELECT jsonb_build_object('n', u.name) FROM users u WHERE u.id = p.author_id) AS author FROM posts p");
        let Shape::Object { non_null, .. } = &p.columns[0].1 else { panic!("{:?}", p.columns) };
        assert!(!non_null);
        // A GROUP BY takes the single-row guarantee away from an aggregate too.
        let g = shapes("SELECT (SELECT jsonb_agg(c.id) FROM comments c GROUP BY c.post_id) AS cs FROM posts p");
        assert!(matches!(&g.columns[0].1, Shape::Array { non_null: false, .. }));
        // So do a LIMIT or an OFFSET, which can skip the one row, and a window, which is no
        // aggregate at all.
        for sql in [
            "SELECT (SELECT coalesce(jsonb_agg(c.id), '[]'::jsonb) FROM comments c LIMIT 0) AS cs FROM posts p",
            "SELECT (SELECT coalesce(jsonb_agg(c.id), '[]'::jsonb) FROM comments c OFFSET 1) AS cs FROM posts p",
            "SELECT (SELECT coalesce(jsonb_agg(c.id) OVER (), '[]'::jsonb) FROM comments c) AS cs FROM posts p",
        ] {
            assert!(matches!(&shapes(sql).columns[0].1, Shape::Array { non_null: false, .. }), "{sql}");
        }
    }

    #[test]
    fn a_top_level_object_is_non_null_and_probes_the_outer_from() {
        let p = shapes("SELECT jsonb_build_object('id', p.id, 'name', u.name) AS post FROM posts p JOIN users u ON u.id = p.author_id");
        assert_eq!(p.probes.len(), 1);
        assert_eq!(p.probes[0].sql, "SELECT p.id AS a0, u.name AS a1 FROM posts p JOIN users u ON u.id = p.author_id");
        assert_eq!(p.probes[0].wider, None);
        assert!(matches!(&p.columns[0].1, Shape::Object { non_null: true, .. }));
    }

    #[test]
    fn objects_nest_inside_objects_on_one_probe() {
        let p = shapes("SELECT jsonb_build_object('id', p.id, 'author', jsonb_build_object('name', u.name)) AS post FROM posts p, users u");
        assert_eq!(p.probes.len(), 1);
        assert_eq!(p.probes[0].sql, "SELECT p.id AS a0, u.name AS a1 FROM posts p, users u");
        let Shape::Object { fields, .. } = &p.columns[0].1 else { panic!() };
        assert_eq!(fields[1].0, "author");
        assert!(matches!(&fields[1].1, Shape::Object { non_null: true, .. }));
    }

    #[test]
    fn an_aggregate_inside_an_object_gets_its_own_probe() {
        let p = shapes(
            "SELECT jsonb_build_object(
               'id', p.id,
               'comments', (SELECT coalesce(jsonb_agg(jsonb_build_object('body', c.body)), '[]'::jsonb) FROM comments c WHERE c.post_id = p.id)
             ) AS post FROM posts p",
        );
        assert_eq!(p.probes.len(), 2);
        assert_eq!(p.probes[0].sql, "SELECT p.id AS a0 FROM posts p");
        assert_eq!(p.probes[1].sql, "SELECT c.body AS a0 FROM comments c");
        let Shape::Object { fields, .. } = &p.columns[0].1 else { panic!() };
        assert!(matches!(&fields[1].1, Shape::Array { non_null: true, .. }));
    }

    #[test]
    fn a_named_window_is_probed_as_the_same_window_written_inline() {
        // Whatever the statement around it, so the two plan the same probes of the same values.
        let same = |named: &str, inline: &str| {
            let (a, b) = (shapes(named), shapes(inline));
            assert!(!b.probes.is_empty() && b.probes.iter().all(|p| p.sql.contains("SELECT")), "{inline}");
            assert_eq!(a, b, "{named}");
        };
        let rank = |over: &str| format!("jsonb_build_object('rank', rank() OVER {over}, 'id', u.id) AS o");
        same(&format!("SELECT {} FROM users u WINDOW w AS (ORDER BY u.id)", rank("w")), &format!("SELECT {} FROM users u", rank("(ORDER BY u.id)")));
        // A copy, a chain and a frame, and a window no value names.
        same(&format!("SELECT {} FROM users u WINDOW v AS (ORDER BY $1), w AS (PARTITION BY u.name)", rank("(w ORDER BY u.id)")), &format!("SELECT {} FROM users u", rank("(PARTITION BY u.name ORDER BY u.id)")));
        same(&format!("SELECT {} FROM users u WINDOW w AS (PARTITION BY u.name ORDER BY u.id), v AS (w ROWS BETWEEN 1 PRECEDING AND CURRENT ROW)", rank("v")), &format!("SELECT {} FROM users u", rank("(PARTITION BY u.name ORDER BY u.id ROWS BETWEEN 1 PRECEDING AND CURRENT ROW)")));
        // However many windows stand between a window and the partitioning and ordering it copies.
        let chain: String = (1..20_000).map(|n| format!(", w{n} AS (w{})", n - 1)).collect();
        same(&format!("SELECT {} FROM users u WINDOW w0 AS (PARTITION BY u.name ORDER BY u.id){chain}", rank("(w19999 ROWS 2 PRECEDING)")), &format!("SELECT {} FROM users u", rank("(PARTITION BY u.name ORDER BY u.id ROWS 2 PRECEDING)")));
        // What the window reads and its call alone does not, an aggregate or a column of a FROM around,
        // is read in a probe apart: the server may refuse it, and nothing beside it, a value that
        // aggregates least of all, loses its type with it.
        let probes = |sql: &str| shapes(sql).probes.into_iter().map(|p| p.sql).collect::<Vec<_>>();
        assert_eq!(probes("SELECT u.name, jsonb_build_object('n', count(*), 'rank', rank() OVER w, 'name', u.name) AS o FROM users u GROUP BY 1 WINDOW w AS (ORDER BY count(*), u.name)"), ["SELECT count(*) AS a0 FROM users u", "SELECT rank() OVER (ORDER BY count(*), u.name) AS a0 FROM users u", "SELECT u.name AS a0 FROM users u"]);
        assert_eq!(probes("SELECT jsonb_build_object('n', count(*), 'rank', rank() OVER w, 'name', upper(u.name)) AS o FROM users u GROUP BY u.name WINDOW w AS (ORDER BY count(*), u.name)"), ["SELECT count(*) AS a0 FROM users u GROUP BY u.name", "SELECT rank() OVER (ORDER BY count(*), u.name) AS a0 FROM users u GROUP BY u.name", "SELECT upper(u.name) AS a0 FROM users u GROUP BY u.name"]);
        // However many columns follow it, beside a value of its call's probe and without one, the value
        // and every one of them are typed.
        for (beside, rest) in [("", 8), (", 'up', upper(u.name)", 8), (", 'n', count(*)", 7), (", 'n', count(*)", 40)] {
            let columns: Vec<String> = (0..rest).map(|n| format!("(SELECT jsonb_build_object('t', p.title) FROM posts p LIMIT 1) AS c{n}")).collect();
            let wide = |order: &str| shapes(&format!("SELECT jsonb_build_object('rank', rank() OVER w{beside}) AS o, {} FROM users u GROUP BY u.name WINDOW w AS (ORDER BY {order})", columns.join(", "))).columns.len();
            assert_eq!((wide("count(*)"), wide("u.name")), (rest + 1, rest + 1), "{beside} {rest}");
        }
        // A window named where none is written in costs that value alone.
        assert_eq!(probes("SELECT jsonb_build_object('j', json_scalar(rank() OVER w), 'id', u.id) AS o FROM users u WINDOW w AS (ORDER BY u.id)"), ["SELECT u.id AS a0 FROM users u"]);
        // A placeholder in the window costs the value that names it and no other.
        same(&format!("SELECT {} FROM users u WINDOW w AS (ORDER BY u.id + $1)", rank("w")), &format!("SELECT {} FROM users u", rank("(ORDER BY u.id + $1)")));
        // A subquery names windows of its own.
        same("SELECT (SELECT jsonb_build_object('r', rank() OVER w) FROM posts p WINDOW w AS (ORDER BY p.id) LIMIT 1) AS o FROM users u WINDOW w AS (ORDER BY u.name)", "SELECT (SELECT jsonb_build_object('r', rank() OVER (ORDER BY p.id)) FROM posts p LIMIT 1) AS o FROM users u");
    }

    #[test]
    fn a_coalesce_of_values_that_build_json_is_the_first_that_is_not_null() {
        let first = |sql: &str| shapes(sql).columns.into_iter().next().map(|(_, s)| s);
        let found = "(SELECT jsonb_build_object('title', p.title) FROM posts p WHERE p.author_id = u.id LIMIT 1)";
        assert!(matches!(first(&format!("SELECT coalesce({found}, jsonb_build_object('id', u.id)) AS o FROM users u")), Some(Shape::Choice { first: true, arms }) if arms.len() == 2));
        // A value never NULL is the last it reads: what follows it is neither walked nor probed.
        let p = shapes(&format!("SELECT coalesce({found}, jsonb_build_object('id', u.id), jsonb_build_object('email', u.email)) AS o FROM users u"));
        assert!(matches!(&p.columns[0].1, Shape::Choice { arms, .. } if arms.len() == 2));
        assert!(p.probes.iter().all(|q| !q.sql.contains("email")), "{:?}", p.probes);
        // A NULL value is none of them; `'[]'` after an array is that array where it is NULL.
        assert!(matches!(first(&format!("SELECT coalesce({found}, NULL, jsonb_build_object('id', u.id)) AS o FROM users u")), Some(Shape::Choice { arms, .. }) if arms.len() == 2));
        assert!(matches!(first("SELECT coalesce(jsonb_agg(p.id), '[]') AS o FROM posts p"), Some(Shape::Array { non_null: true, .. })));
        let nested = "(SELECT jsonb_agg(p.id) FROM posts p WHERE p.author_id = u.id)";
        assert!(matches!(first(&format!("SELECT coalesce({nested}, {nested}, '[]') AS o FROM users u")), Some(Shape::Choice { arms, .. }) if matches!(arms[1], Shape::Array { non_null: true, .. })));
        // So is `'{}'` after an object aggregate that object, and a default the whole may be.
        let titles = "jsonb_object_agg(p.id, p.title)";
        assert!(matches!(first(&format!("SELECT coalesce({titles}, '{{}}') AS o FROM posts p")), Some(Shape::Record { non_null: true, .. })));
        assert!(matches!(first(&format!("SELECT coalesce({titles}, jsonb_build_object('none', true)) AS o FROM posts p")), Some(Shape::Choice { arms, .. }) if matches!(arms[..], [Shape::Record { .. }, Shape::Object { .. }])));
        assert!(matches!(first(&format!("SELECT coalesce(NULL::jsonb, {found}, jsonb_build_object('id', u.id)) AS o FROM users u")), Some(Shape::Choice { arms, .. }) if arms.len() == 2));
        assert!(matches!(first("SELECT coalesce(NULL, jsonb_agg(p.id)) AS o FROM posts p"), Some(Shape::Array { non_null: false, .. })));
        // Before a value that is no JSON, its type is the whole's: `coalesce(NULL::numeric, id)` is a numeric.
        let p = shapes("SELECT jsonb_build_object('n', coalesce(NULL::numeric, u.id)) AS o FROM users u");
        assert_eq!(p.probes.iter().map(|q| q.sql.as_str()).collect::<Vec<_>>(), ["SELECT COALESCE(NULL::numeric, u.id) AS a0 FROM users u"]);
        // A choice of whole rows is a value of another.
        let rows = "coalesce((SELECT to_jsonb(p) FROM posts p WHERE p.author_id = u.id LIMIT 1), jsonb_build_object('miss', true))";
        assert!(matches!(first(&format!("SELECT CASE WHEN u.id = 1 THEN {rows} ELSE jsonb_build_array(u.id) END AS o FROM users u")), Some(Shape::Choice { arms, .. }) if matches!(&arms[0], Shape::Choice { .. })));
        // A value the build cannot explain leaves the whole one value, with nothing the others drafted.
        let q = shapes(&format!("SELECT jsonb_build_object('d', coalesce({found}, u.doc)) AS o FROM users u"));
        assert!(matches!(&q.columns[0].1, Shape::Object { fields, .. } if fields[0].1 == Shape::Column { probe: 0, index: 0 }));
        assert_eq!(q.probes.len(), 1, "{:?}", q.probes);
    }

    #[test]
    fn a_target_read_as_one_value_is_left_to_the_describe() {
        let found = |i: usize| format!("(SELECT jsonb_build_object('title', p.title) FROM posts p WHERE p.id = {i})");
        let q = shapes(&format!("SELECT {} AS p, coalesce({}, u.doc) AS d FROM users u", found(1), found(2)));
        assert_eq!(q.columns.iter().map(|(at, _)| *at).collect::<Vec<_>>(), [0]);
        assert_eq!(q.probes.len(), 1, "{:?}", q.probes);
    }

    #[test]
    fn a_coalesce_read_as_one_value_probes_an_aggregate_apart() {
        // Under `'{}'` the whole aggregate is one value, which a probe beside `title` would fail:
        // it has no GROUP BY.
        let p = shapes("SELECT jsonb_build_object('ids', coalesce(jsonb_agg(p.id), '{}'), 'titles', jsonb_agg(p.title)) AS o FROM posts p");
        assert_eq!(p.probes.iter().map(|q| q.sql.as_str()).collect::<Vec<_>>(), ["SELECT COALESCE(jsonb_agg(p.id), '{}') AS a0 FROM posts p", "SELECT p.title AS a0 FROM posts p"]);
        let Shape::Object { fields, .. } = &p.columns[0].1 else { panic!() };
        assert_eq!(fields[0].1, Shape::Column { probe: 0, index: 0 });
        // One that does not aggregate stays on its context's probe, so it costs no probe of its own.
        let q = shapes("SELECT jsonb_build_object('id', u.id, 'name', coalesce(u.name, u.email), 'doc', coalesce(u.doc, '{}')) AS o FROM users u");
        assert_eq!(q.probes.iter().map(|q| q.sql.as_str()).collect::<Vec<_>>(), ["SELECT u.id AS a0, COALESCE(u.name, u.email) AS a1, COALESCE(u.doc, '{}') AS a2 FROM users u"]);
        // One over a value `to_jsonb` writes is one value as well.
        let r = shapes("SELECT jsonb_build_object('name', u.name, 'titles', coalesce(to_jsonb(array_agg(p.title)), '[]')) AS o FROM users u JOIN posts p ON p.author_id = u.id GROUP BY u.name");
        assert_eq!(
            r.probes.iter().map(|q| q.sql.as_str()).collect::<Vec<_>>(),
            ["SELECT u.name AS a0 FROM users u JOIN posts p ON p.author_id = u.id", "SELECT COALESCE(to_jsonb(array_agg(p.title)), '[]') AS a0 FROM users u JOIN posts p ON p.author_id = u.id GROUP BY u.name"]
        );
        let Shape::Object { fields, .. } = &r.columns[0].1 else { panic!() };
        assert_eq!(fields[1].1, Shape::Column { probe: 1, index: 0 });
    }

    #[test]
    fn a_whole_row_with_no_probe_answered_is_no_row_at_a_sql_position() {
        let registry = TypeRegistry::with_builtins();
        let row = Shape::Row { probe: 0 };
        let rows = Shape::Array { items: Box::new(row.clone()), non_null: false, distinct: false, skips_nulls: false };
        // A probe the engine never ran, or one past its budget: the describe's type stands.
        for shape in [&row, &rows] {
            assert!(resolve_row(shape, &[None], &registry, &[]).is_none(), "{shape:?}");
            assert!(resolve_row(shape, &[], &registry, &[]).is_none(), "{shape:?}");
        }
    }

    #[test]
    fn a_key_given_twice_stays_twice() {
        let column = |index| Shape::Column { probe: 0, index };
        let fields = vec![("id".to_string(), column(0)), ("name".to_string(), column(1)), ("id".to_string(), column(2))];
        for sql in ["SELECT jsonb_build_object('id', u.id, 'name', u.name, 'id', u.email) AS o FROM users u", "SELECT json_build_object('id', u.id, 'name', u.name, 'id', u.email) AS o FROM users u", "SELECT JSON_OBJECT('id': u.id, 'name': u.name, 'id': u.email) AS o FROM users u"] {
            assert_eq!(shapes(sql).columns[0].1, Shape::Object { fields: fields.clone(), non_null: true, skips_nulls: false }, "{sql}");
        }
    }

    #[test]
    fn postgres_own_json_object_reads_its_strings_as_no_keys() {
        // As a target it is one value, the describe's; inside a document a column of the probe.
        let p = shapes("SELECT json_object('{a}', '{b}') AS o");
        assert!(p.columns.is_empty() && p.probes.is_empty());
        let p = shapes("SELECT jsonb_build_object('o', json_object('{a}', '{b}')) AS o");
        assert!(matches!(&p.columns[0].1, Shape::Object { fields, .. } if fields[0].1 == Shape::Column { probe: 0, index: 0 }));
    }

    #[test]
    fn a_function_item_s_whole_row_may_be_its_one_value() {
        let nullable = |shape: Shape| Shape::Nullable(Box::new(shape));
        for sql in ["SELECT to_jsonb(f.*) AS o FROM many_bodies(1) f", "SELECT to_jsonb(f.*) AS o FROM rows from (many_bodies(1)) f", "SELECT to_jsonb(many_bodies.*) AS o FROM many_bodies(1)", "SELECT to_jsonb(f.*) AS o FROM users u JOIN many_bodies(u.id) f ON true"] {
            let p = shapes(sql);
            let row_probe = p.probes.iter().position(|probe| probe.sql.contains(".*")).expect("a probe of the star");
            let value_probe = p.probes.iter().position(|probe| probe.sql.contains("COALESCE(")).expect("a probe of the value");
            assert_eq!(p.columns[0].1, Shape::RowOrValue { row: Some(row_probe), value: Box::new(nullable(Shape::Column { probe: value_probe, index: 0 })) }, "{sql}");
        }
        // WITH ORDINALITY, two functions, or any other item's whole row is a row.
        for sql in ["SELECT to_jsonb(f.*) AS o FROM many_bodies(1) WITH ORDINALITY f", "SELECT to_jsonb(f.*) AS o FROM rows from (many_bodies(1), many_bodies(2)) f", "SELECT to_jsonb(u.*) AS o FROM users u"] {
            assert_eq!(shapes(sql).columns[0].1, Shape::Row { probe: 0 }, "{sql}");
        }
        // An alias that renames a table's or a function's columns reads the row's type for its
        // names; a subquery's renamed columns are its row's own.
        for sql in ["SELECT to_jsonb(c) AS o FROM users c (a, b)", "SELECT to_jsonb(c.*) AS o FROM users c (a)", "SELECT to_jsonb(c.*) AS o FROM many_bodies(1) c (a)"] {
            assert!(matches!(shapes(sql).columns[0].1, Shape::RowOrValue { .. }), "{sql}");
        }
        assert_eq!(shapes("SELECT to_jsonb(s) AS o FROM (SELECT 1 AS x) s (y)").columns[0].1, Shape::Row { probe: 0 });
        // A subquery's item of that name hides a function around it.
        assert!(!format!("{:?}", shapes("SELECT (SELECT to_jsonb(f.*) FROM users f) AS o FROM many_bodies(1) f").columns[0].1).contains("RowOrValue"));
    }

    #[test]
    fn a_whole_row_probes_the_star() {
        let p = shapes("SELECT to_jsonb(u) AS author FROM users u");
        assert_eq!(p.probes[0].sql, "SELECT u.* FROM users u");
        assert_eq!(p.columns[0].1, Shape::Row { probe: 0 });
        // `u.*` as a function's argument is the whole row too, never the row's first column,
        // under an aggregate, its FILTER, an object and `to_jsonb` alike.
        for sql in [
            "SELECT jsonb_agg(u.*) AS authors FROM users u",
            "SELECT json_agg(u.*) FILTER (WHERE u.id IS NOT NULL) AS authors FROM users u",
        ] {
            let p = shapes(sql);
            assert_eq!(p.columns[0].1, Shape::Array { items: Box::new(Shape::Row { probe: 0 }), non_null: false, distinct: false, skips_nulls: false }, "{sql}");
            assert!(p.probes[0].sql.starts_with("SELECT u.* FROM users u"), "{sql}: {}", p.probes[0].sql);
        }
        let o = shapes("SELECT jsonb_build_object('author', u.*) AS j FROM users u");
        assert_eq!(o.columns[0].1, Shape::Object { fields: vec![("author".into(), Shape::Row { probe: 0 })], non_null: true, skips_nulls: false });
        assert_eq!(shapes("SELECT to_jsonb(u.*) AS author FROM users u").columns[0].1, Shape::Row { probe: 0 });
        let r = shapes("SELECT row_to_json(u) AS author FROM users u");
        assert_eq!(r.columns[0].1, Shape::Row { probe: 0 });
        // A bare name is a column before it is a FROM item: `doc` is a column of `users`, here
        // and from inside a subquery over another table, so neither call is a whole row. Nor is
        // one where a FROM in scope does not say its columns.
        for sql in [
            "SELECT to_jsonb(doc) AS author FROM users doc",
            "SELECT (SELECT to_jsonb(doc) FROM posts doc LIMIT 1) AS post FROM users",
            "SELECT to_jsonb(u) AS author FROM users u, generate_series(1, 2) g",
            "SELECT to_jsonb(u) AS author FROM unlisted u",
            "SELECT to_jsonb(ctid) AS author FROM users ctid",
        ] {
            assert!(shapes(sql).columns.iter().all(|(_, shape)| value_read(shape).is_some()), "{sql}");
        }
        assert_eq!(probes_ahead("SELECT to_jsonb(u) AS author FROM unlisted u")[0].sql, "SELECT u.* FROM unlisted u");
        // A bare name of an item whose row is of no type the catalog has, a derived table's or a
        // WITH query's, is its whole row wherever it stands, which describes as `record`; a
        // table's describes as the table's type and stays a value of its own.
        for sql in ["SELECT jsonb_agg(s) AS rows FROM (SELECT id, title FROM posts) s", "WITH s AS (SELECT id, title FROM posts) SELECT jsonb_agg(s) AS rows FROM s"] {
            let p = shapes(sql);
            assert_eq!(p.columns[0].1, Shape::Array { items: Box::new(Shape::Row { probe: 0 }), non_null: false, distinct: false, skips_nulls: false }, "{sql}");
            assert!(p.probes[0].sql.contains("SELECT s.* FROM"), "{sql}: {}", p.probes[0].sql);
        }
        assert_ne!(shapes("SELECT jsonb_agg(u) AS rows FROM users u").columns[0].1, Shape::Array { items: Box::new(Shape::Row { probe: 0 }), non_null: false, distinct: false, skips_nulls: false });
        // So is one at a SQL position, alone, under `array_agg` (`coalesce(…, '{}')` never NULL),
        // and as a scalar subquery's one target, which the describe types `record` or `record[]`.
        assert_eq!(shapes("SELECT s FROM (SELECT id FROM posts) s").columns[0].1, Shape::Row { probe: 0 });
        assert_eq!(shapes("SELECT coalesce(array_agg(s), '{}') AS rows FROM (SELECT id FROM posts) s").columns[0].1, Shape::Array { items: Box::new(Shape::Row { probe: 0 }), non_null: true, distinct: false, skips_nulls: false });
        assert!(matches!(shapes("SELECT u.id, (SELECT array_agg(c) FROM (SELECT id FROM comments) c) AS cs FROM users u").columns[0].1, Shape::Array { .. }));
        // A bare name that is a column is the column, however an item is called.
        assert!(shapes("SELECT array_agg(id) AS ids FROM (SELECT id FROM posts) id").columns.is_empty());
        assert!(needs_columns("SELECT to_jsonb(u) AS author FROM users u") && needs_columns("SELECT row_to_json(u) FROM users u"));
        assert!(needs_columns("SELECT (SELECT json_agg(p.id) FROM posts p) AS ids") && !needs_columns("SELECT json_agg(p.id) AS ids FROM posts p"));
        // A call is one by its name in the tree, however it is spelled, and a word in a string or
        // a table's name is none.
        assert!(needs_columns(r#"SELECT U&"\0074o_json"(u) FROM users u"#));
        assert!(!needs_columns("SELECT 'to_json' AS label FROM to_json_cache"));
    }

    #[test]
    fn a_scalar_subquery_that_may_find_no_row_is_nullable_whatever_its_value() {
        let registry = TypeRegistry::with_builtins();
        let found = vec![column("a0", oid::TEXT, "text", false)];
        let resolved = |sql: &str| resolve(&shapes(sql).columns[0].1, &[Some(Outcome { columns: found.clone(), outer_join: false, present: None, built: Vec::new(), values: Vec::new() })], &registry, &[]);
        // Whether the column is nullable, and whether the first field of the object it is.
        let whole = |sql: &str| !resolved(sql).non_null;
        let field = |sql: &str| match content(resolved(sql).ty).kind {
            Kind::Struct(r) => r.fields[0].nullable,
            other => panic!("{other:?}"),
        };
        // A column, a whole row and an aggregate of the query around the subquery.
        assert!(field("SELECT json_build_object('first', (SELECT p.title FROM posts p WHERE p.author_id = u.id LIMIT 1)) AS o FROM users u"));
        assert!(field("SELECT json_build_object('first', (SELECT p.title FROM posts p WHERE p.id = u.id)) AS o FROM users u"));
        assert!(whole("SELECT (SELECT to_jsonb(p) FROM posts p WHERE p.author_id = u.id LIMIT 1) AS o FROM users u"));
        assert!(field("SELECT json_build_object('n', (SELECT count(name) FROM posts WHERE false)) AS o FROM users u"));
        assert!(field("SELECT json_build_object('n', (SELECT count(u.id) FROM posts WHERE false)) AS o FROM users u"));
        assert!(whole("SELECT (SELECT coalesce(json_agg(name), '[]') FROM posts WHERE false) AS o FROM users u"));
        // An aggregate of its own is one row.
        assert!(!field("SELECT json_build_object('n', (SELECT count(*) FROM posts p WHERE p.author_id = u.id)) AS o FROM users u"));
        assert!(!field("SELECT json_build_object('n', (SELECT count(title) FROM posts WHERE author_id = u.id)) AS o FROM users u"));
        assert!(!whole("SELECT (SELECT coalesce(json_agg(title), '[]') FROM posts WHERE false) AS o FROM users u"));
        assert!(!whole("SELECT to_jsonb(p) AS o FROM posts p"));
        // A user's function of an aggregate's name is not one.
        let trust = Trust { shadowed: ["count".to_string()].into_iter().collect(), ..Trust::default() };
        let p = plan("SELECT json_build_object('n', (SELECT count(*) FROM posts)) AS o FROM users u", Dialect::Postgres, &trust, &Columns::default(), false);
        let Shape::Object { fields, .. } = &p.columns[0].1 else { panic!() };
        assert!(matches!(fields[0].1, Shape::Nullable(_)));
    }

    #[test]
    fn an_array_built_of_values_is_a_tuple_of_them() {
        let tuple = |sql: &str| match shapes(sql).columns.into_iter().next().map(|(_, s)| s) {
            Some(Shape::Tuple { items, non_null, skips_nulls }) => Some((items.len(), non_null, skips_nulls)),
            _ => None,
        };
        assert_eq!(tuple("SELECT json_build_array(1, u.name) AS a FROM users u"), Some((2, true, false)));
        assert_eq!(tuple("SELECT jsonb_build_array() AS a"), Some((0, true, false)));
        assert_eq!(tuple("SELECT json_build_array(VARIADIC ARRAY[1, 2]) AS a"), None);
        // JSON_ARRAY leaves a NULL value out unless NULL ON NULL writes it.
        assert_eq!(tuple("SELECT JSON_ARRAY(1, u.name) AS a FROM users u"), Some((2, true, true)));
        assert_eq!(tuple("SELECT JSON_ARRAY(1, u.name NULL ON NULL) AS a FROM users u"), Some((2, true, false)));
        assert_eq!(tuple("SELECT JSON_ARRAY(1 RETURNING text) AS a"), None);
        // JSON_OBJECT of literal keys is an object, unless a NULL value's key may be left out, which
        // the reading of edits reads.
        assert!(matches!(&shapes("SELECT JSON_OBJECT('n': u.name, 'id': u.id) AS o FROM users u").columns[0].1, Shape::Object { fields, non_null: true, skips_nulls: false } if fields.len() == 2));
        assert!(shapes("SELECT JSON_OBJECT('n': u.name ABSENT ON NULL) AS o FROM users u").columns.is_empty());
        assert!(matches!(&shapes("SELECT JSON_OBJECT('n': u.name FORMAT JSON) AS o FROM users u").columns[0].1, Shape::Object { fields, .. } if fields[0].1 == Shape::Unknown));
        // array_to_json of ARRAY(SELECT …) is an array of the subquery's values, never NULL; of
        // array_agg, as json_agg is.
        assert!(matches!(&shapes("SELECT array_to_json(ARRAY(SELECT p.title FROM posts p)) AS t").columns[0].1, Shape::Array { non_null: true, .. }));
        assert!(matches!(&shapes("SELECT array_to_json(array_agg(p.title)) AS t FROM posts p").columns[0].1, Shape::Array { non_null: false, .. }));
        assert!(matches!(&shapes("SELECT p.user_id, array_to_json(array_agg(p.title)) AS t FROM posts p GROUP BY p.user_id").columns[0].1, Shape::Array { non_null: true, .. }));
    }

    #[test]
    fn a_strict_or_sql_json_aggregate_is_an_array_that_leaves_null_values_out() {
        let array = |sql: &str| match shapes(sql).columns.into_iter().next().map(|(_, s)| s) {
            Some(Shape::Array { items, non_null, distinct, skips_nulls }) => Some((*items, non_null, distinct, skips_nulls)),
            Some(shape) => panic!("{sql}: {shape:?}"),
            None => None,
        };
        let value = Shape::Column { probe: 0, index: 0 };
        for sql in [
            "SELECT json_agg_strict(p.title) AS t FROM posts p",
            "SELECT jsonb_agg_strict(p.title) AS t FROM posts p",
            "SELECT JSON_ARRAYAGG(p.title) AS t FROM posts p",
            "SELECT JSON_ARRAYAGG(p.title ORDER BY p.id ABSENT ON NULL RETURNING jsonb) AS t FROM posts p",
        ] {
            assert_eq!(array(sql), Some((value.clone(), false, false, true)), "{sql}");
            assert_eq!(shapes(sql).probes[0].sql, "SELECT p.title AS a0 FROM posts p", "{sql}");
        }
        // NULL ON NULL writes a NULL as JSON's null, as json_agg does.
        assert_eq!(array("SELECT JSON_ARRAYAGG(p.title NULL ON NULL) AS t FROM posts p"), Some((value.clone(), false, false, false)));
        // Never NULL where every group holds a row, a group of NULLs alone an empty array, unless a
        // FILTER leaves it none.
        assert_eq!(array("SELECT JSON_ARRAYAGG(p.title ORDER BY p.id) AS t FROM posts p GROUP BY p.author_id"), Some((value.clone(), true, false, true)));
        assert_eq!(array("SELECT jsonb_agg_strict(DISTINCT p.title) AS t FROM posts p GROUP BY p.author_id"), Some((value.clone(), true, true, true)));
        assert_eq!(array("SELECT JSON_ARRAYAGG(x.n) AS t FROM (VALUES (1), (NULL)) x(n)"), Some((value.clone(), true, false, true)));
        assert!(matches!(array("SELECT JSON_ARRAYAGG(p.title) OVER (PARTITION BY p.author_id) AS t FROM posts p"), Some((_, true, _, true))));
        for sql in [
            "SELECT JSON_ARRAYAGG(p.title) FILTER (WHERE p.id > 1) AS t FROM posts p GROUP BY p.author_id",
            "SELECT JSON_ARRAYAGG(p.title) AS t FROM posts p GROUP BY ROLLUP (p.author_id)",
            "SELECT JSON_ARRAYAGG(p.title) OVER (ROWS BETWEEN 1 FOLLOWING AND 1 FOLLOWING) AS t FROM posts p",
        ] {
            assert!(matches!(array(sql), Some((_, false, _, true))), "{sql}");
        }
        // An empty array under '[]', its NULLs left out all the same.
        assert_eq!(array("SELECT coalesce(JSON_ARRAYAGG(p.title), '[]') AS t FROM posts p"), Some((value.clone(), true, false, true)));
        // A value FORMAT JSON parses as JSON is of no shape the build reads; a RETURNING that is no
        // JSON is a value a probe reads.
        assert_eq!(array("SELECT JSON_ARRAYAGG(p.body FORMAT JSON) AS t FROM posts p"), Some((Shape::Unknown, false, false, true)));
        let text = shapes("SELECT jsonb_build_object('t', JSON_ARRAYAGG(p.title RETURNING text)) AS o FROM posts p");
        assert!(matches!(&text.columns[0].1, Shape::Object { fields, .. } if matches!(fields[0].1, Shape::Column { .. })), "{text:?}");
        // The values of a JSON_ARRAY(SELECT …) query that are not NULL, and NULL over no row before 19.
        assert_eq!(array("SELECT JSON_ARRAY(SELECT p.title FROM posts p ORDER BY p.id) AS t"), Some((value.clone(), false, false, true)));
        assert_eq!(shapes("SELECT JSON_ARRAY(SELECT p.title FROM posts p ORDER BY p.id) AS t").probes[0].sql, "SELECT p.title AS a0 FROM posts p");
        assert!(matches!(array("SELECT JSON_ARRAY(SELECT jsonb_build_object('t', p.title) FROM posts p WHERE p.author_id = u.id RETURNING jsonb) AS t FROM users u"), Some((Shape::Object { non_null: true, .. }, false, false, true))));
        assert_eq!(array("SELECT JSON_ARRAY(SELECT p.body FROM posts p FORMAT JSON) AS t"), Some((Shape::Unknown, false, false, true)));
        // A query of a WITH of its own, grouping sets, a set operation or a VALUES list is no one
        // target the build reads.
        for sql in [
            "SELECT JSON_ARRAY(WITH x AS (SELECT 1 AS n) SELECT n FROM x) AS t",
            "SELECT JSON_ARRAY(SELECT p.title FROM posts p GROUP BY ROLLUP (p.title)) AS t",
            "SELECT JSON_ARRAY(SELECT p.title FROM posts p UNION SELECT u.name FROM users u) AS t",
            "SELECT JSON_ARRAY(VALUES (1), (2)) AS t",
        ] {
            assert_eq!(array(sql), None, "{sql}");
        }
        // Inside an object, a scalar subquery of the aggregate alone is one row.
        let Shape::Object { fields, .. } = &shapes("SELECT jsonb_build_object('a', (SELECT JSON_ARRAYAGG(x.n) FROM (VALUES (1), (NULL)) x(n))) AS o").columns[0].1 else { panic!() };
        assert!(matches!(fields[0].1, Shape::Array { non_null: true, skips_nulls: true, .. }), "{fields:?}");
    }

    #[test]
    fn a_query_of_json_array_is_a_scope_of_its_own() {
        // `h` is the inner query's own, so nothing says the aggregate is the statement's, whose one
        // row would hold a row: it is the subquery's over `posts x`, which may have none.
        let p = shapes("SELECT (SELECT jsonb_build_object('n', count(*), 'titles', JSON_ARRAYAGG(JSON_ARRAY(SELECT h.title FROM posts h))) FROM posts x WHERE x.id < 0) AS doc");
        let Some((_, Shape::Object { fields, .. })) = p.columns.first() else { panic!("{:?}", p.columns) };
        assert!(matches!(fields[1].1, Shape::Array { non_null: false, .. }), "{fields:?}");
    }

    #[test]
    fn an_aggregate_of_a_query_around_a_subquery_has_that_querys_rows() {
        // JSON_ARRAYAGG(u.name) in a subquery reads only the query around it, whose groups each
        // hold a row: an aggregate of that query, never NULL there.
        let p = shapes("SELECT u.id, jsonb_build_object('a', (SELECT JSON_ARRAYAGG(u.name))) AS o FROM users u GROUP BY u.id");
        let Shape::Object { fields, .. } = &p.columns[0].1 else { panic!("{:?}", p.columns) };
        assert!(matches!(fields[0].1, Shape::Array { non_null: true, .. }), "{fields:?}");
        // One of the subquery's own reads its rows, which may be none.
        let p = shapes("SELECT u.id, jsonb_build_object('a', (SELECT JSON_ARRAYAGG(p.title) FROM posts p WHERE p.author_id = u.id)) AS o FROM users u GROUP BY u.id");
        let Shape::Object { fields, .. } = &p.columns[0].1 else { panic!("{:?}", p.columns) };
        assert!(matches!(fields[0].1, Shape::Array { non_null: false, .. }), "{fields:?}");
    }

    #[test]
    fn a_star_target_of_a_query_is_its_items_column_and_never_the_row() {
        for sql in ["SELECT array_to_json(ARRAY(SELECT p.* FROM posts p)) AS t", "SELECT array_to_json(ARRAY(SELECT s.* FROM (SELECT p.id FROM posts p) s)) AS t"] {
            let Shape::Array { items, non_null: true, .. } = &shapes(sql).columns[0].1 else { panic!("{sql}") };
            assert_eq!(**items, Shape::Nullable(Box::new(Shape::Unknown)), "{sql}");
        }
        // JSON_ARRAY(SELECT …) reads its query's one target the same way.
        let Shape::Array { items, non_null: false, .. } = &shapes("SELECT JSON_ARRAY(SELECT s.* FROM (SELECT p.id FROM posts p) s) AS t").columns[0].1 else { panic!("JSON_ARRAY") };
        assert_eq!(**items, Shape::Nullable(Box::new(Shape::Unknown)));
        let field = |sql: &str| match &shapes(sql).columns[0].1 {
            Shape::Object { fields, .. } => fields[0].1.clone(),
            shape => panic!("{sql}: {shape:?}"),
        };
        assert_eq!(field("SELECT jsonb_build_object('v', (SELECT p.* FROM posts p LIMIT 1)) AS o"), Shape::Nullable(Box::new(Shape::Unknown)));
        // Under a default the whole is one value, whose type its probe describes.
        assert!(matches!(field("SELECT jsonb_build_object('v', coalesce((SELECT s.* FROM (SELECT p.id FROM posts p) s LIMIT 1), 0)) AS o"), Shape::Column { .. }));
        // The one value a function returns is that value.
        let shape = field("SELECT jsonb_build_object('v', (SELECT g.* FROM generate_series(1, 1) g)) AS o");
        assert!(matches!(&shape, Shape::Nullable(value) if matches!(**value, Shape::RowOrValue { row: None, .. })), "{shape:?}");
        // Its row as a value is the row all the same.
        let shape = field("SELECT jsonb_build_object('v', (SELECT to_jsonb(p.*) FROM posts p LIMIT 1)) AS o");
        assert!(matches!(&shape, Shape::Nullable(value) if matches!(**value, Shape::Row { .. })), "{shape:?}");
        // A star left unread, as a grouping set leaves one, costs its default no probe.
        let grouped = "SELECT jsonb_build_object('v', coalesce((SELECT s.* FROM (SELECT p.id FROM posts p) s LIMIT 1), 0)) AS o FROM posts q GROUP BY ROLLUP (q.title)";
        assert_eq!(field(grouped), Shape::Unknown);
        assert!(shapes(grouped).probes.is_empty());
    }

    #[test]
    fn a_constructor_is_the_built_in_one_only() {
        // A name qualified with a schema is that schema's function, and a name a user has also
        // defined may resolve to theirs: both are read as any other expression, the statement's own
        // describe for a target, and a column of the probe inside a document.
        let leaf = |p: &Plan| p.columns.is_empty() && p.probes.is_empty();
        assert!(leaf(&shapes("SELECT app.json_build_object('a', u.name) AS o FROM users u")));
        assert!(leaf(&shapes("SELECT app.to_jsonb(u) AS o FROM users u")));
        assert!(matches!(&shapes("SELECT json_build_object('o', app.to_jsonb(u)) AS o FROM users u").columns[0].1, Shape::Object { fields, .. } if matches!(fields[0].1, Shape::Column { .. })));
        assert!(matches!(shapes("SELECT pg_catalog.json_build_object('a', u.name) AS o FROM users u").columns[0].1, Shape::Object { .. }));
        let trust = Trust { shadowed: ["jsonb_build_object", "to_jsonb", "json_agg", "jsonb_agg", "json_agg_strict", "jsonb_agg_strict", "jsonb_object_agg"].into_iter().map(String::from).collect(), ..Trust::default() };
        let columns: Columns = [("users", vec!["id", "name"])].into_iter().collect();
        for sql in [
            "SELECT jsonb_build_object('a', u.name) AS o FROM users u",
            "SELECT to_jsonb(u) AS o FROM users u",
            "SELECT json_agg(u.name) AS o FROM users u",
            "SELECT json_agg_strict(u.name) AS o FROM users u",
            "SELECT jsonb_agg_strict(u.name) AS o FROM users u",
            "SELECT jsonb_object_agg(u.id, u.name) AS o FROM users u",
        ] {
            assert!(leaf(&plan(sql, Dialect::Postgres, &trust, &columns, false)), "{sql}");
        }
        // SQL/JSON's aggregate is the built-in by its oid, whatever a user defined of its name.
        for sql in ["SELECT JSON_ARRAYAGG(u.name) AS o FROM users u", "SELECT JSON_ARRAYAGG(u.name NULL ON NULL RETURNING jsonb) AS o FROM users u"] {
            assert!(matches!(plan(sql, Dialect::Postgres, &trust, &columns, false).columns[0].1, Shape::Array { .. }), "{sql}");
        }
        assert!(crate::infer::postgres_function_names().contains(&"jsonb_agg_strict"));
        // The subquery is one row by an aggregate only where the name is the built-in's.
        let p = plan("SELECT json_build_object('o', (SELECT coalesce(json_agg(u.name), '[]') FROM users u)) AS o", Dialect::Postgres, &trust, &columns, false);
        assert!(matches!(&p.columns[0].1, Shape::Object { fields, .. } if matches!(fields[0].1, Shape::Nullable(_))), "{:?}", p.columns);
        assert!(crate::infer::postgres_function_names().contains(&"jsonb_build_object"));
        // So is a cast to a type of JSON's name in another schema: what it holds is that type's.
        let p = shapes("SELECT jsonb_build_object('k', CASE WHEN u.id > 1 THEN jsonb_build_object('a', u.id)::app.jsonb ELSE jsonb_build_object('b', u.id)::pg_catalog.jsonb END) AS o FROM users u");
        assert!(matches!(&p.columns[0].1, Shape::Object { fields, .. } if matches!(fields[0].1, Shape::Column { .. })), "{:?}", p.columns);
        let p = shapes("SELECT jsonb_build_object('k', jsonb_build_object('a', u.id)::pg_catalog.jsonb) AS o FROM users u");
        assert!(matches!(&p.columns[0].1, Shape::Object { fields, .. } if matches!(fields[0].1, Shape::Object { .. })), "{:?}", p.columns);
    }

    #[test]
    fn returning_probes_the_written_relation() {
        let p = shapes("INSERT INTO comments (body) VALUES ('x') RETURNING jsonb_build_object('id', id) AS created");
        assert_eq!(p.probes[0].sql, "SELECT id AS a0 FROM comments");
    }

    #[test]
    fn returning_reads_the_old_and_the_new_row_as_the_written_relations() {
        let fields = |p: &Plan| match &p.columns[0].1 {
            Shape::Object { fields, non_null: true, skips_nulls: false } => fields.iter().map(|(_, shape)| shape.clone()).collect::<Vec<_>>(),
            other => panic!("not an object: {other:?}"),
        };
        let nullable = |shape: Shape| Shape::Nullable(Box::new(shape));
        // PostgreSQL 18: an UPDATE has both rows, and a probe reads each as the written relation's.
        let u = shapes("UPDATE users SET name = 'x' RETURNING WITH (OLD AS o, NEW AS n) jsonb_build_object('was', o.name, 'is', upper(n.name), 'row', to_jsonb(o)) AS change");
        assert_eq!(u.probes.iter().map(|p| p.sql.as_str()).collect::<Vec<_>>(), ["SELECT users.name AS a0, upper(users.name) AS a1 FROM users", "SELECT users.* FROM users"]);
        assert_eq!(fields(&u), [Shape::Column { probe: 0, index: 0 }, Shape::Column { probe: 0, index: 1 }, Shape::Row { probe: 1 }]);
        // An INSERT has no old row: what reads it is NULL, whatever the relation's columns say.
        let i = shapes("INSERT INTO users (name) VALUES ('x') RETURNING jsonb_build_object('was', old.name, 'is', new.name, 'row', to_jsonb(old), 'up', upper(old.name)) AS change");
        assert_eq!(i.probes[0].sql, "SELECT users.name AS a0, users.name AS a1, upper(users.name) AS a2 FROM users");
        assert_eq!(fields(&i), [nullable(Shape::Column { probe: 0, index: 0 }), Shape::Column { probe: 0, index: 1 }, nullable(Shape::Row { probe: 1 }), nullable(Shape::Column { probe: 0, index: 2 })]);
        // A bare name is a column before it is a row: `doc` is a column of `users`.
        let c = shapes("UPDATE users SET name = 'x' RETURNING WITH (OLD AS doc) jsonb_build_object('row', to_jsonb(doc), 'was', doc.name) AS change");
        assert_eq!(fields(&c), [Shape::Column { probe: 0, index: 0 }, Shape::Column { probe: 0, index: 1 }]);
        assert_eq!(c.probes[0].sql, "SELECT doc AS a0, users.name AS a1 FROM users");
        // A relation of the name is the one read, the target's own alias and a subquery's FROM item.
        let named = shapes("DELETE FROM users AS new WHERE id = 1 RETURNING jsonb_build_object('name', new.name, 'row', to_jsonb(new)) AS gone");
        assert_eq!(named.probes.iter().map(|p| p.sql.as_str()).collect::<Vec<_>>(), ["SELECT new.name AS a0 FROM users new", "SELECT new.* FROM users new"]);
        assert_eq!(fields(&named), [Shape::Column { probe: 0, index: 0 }, Shape::Row { probe: 1 }]);
        let inner = shapes("DELETE FROM users WHERE id = 1 RETURNING jsonb_build_object('posts', (SELECT jsonb_agg(jsonb_build_object('title', new.title, 'author', old.name, 'now', (SELECT new.name))) FROM posts new WHERE new.author_id = old.id)) AS gone");
        assert_eq!(inner.probes[0].sql, "SELECT new.title AS a0, users.name AS a1 FROM posts new");
        assert_eq!(inner.probes[0].wider.as_deref(), Some("SELECT new.title AS a0, users.name AS a1 FROM users, posts new"));
        // A MERGE reads its source through an outer join where it acts without a source row.
        let m = shapes("MERGE INTO users u USING posts s ON u.id = s.author_id WHEN MATCHED THEN UPDATE SET name = s.title WHEN NOT MATCHED BY SOURCE THEN DELETE RETURNING jsonb_build_object('title', s.title, 'was', old.name, 'is', new.name) AS change");
        assert_eq!(m.probes[0].sql, "SELECT s.title AS a0, u.name AS a1, u.name AS a2 FROM users u LEFT JOIN posts s ON false");
        assert_eq!(fields(&m), [nullable(Shape::Column { probe: 0, index: 0 }), Shape::Column { probe: 0, index: 1 }, nullable(Shape::Column { probe: 0, index: 2 })]);
    }

    #[test]
    fn jsonb_the_build_cannot_explain_is_left_alone() {
        // A stored column, a concatenation, and an unrecognised function are not shapes.
        assert!(shapes("SELECT a.raw FROM addresses a").columns.is_empty());
        assert!(shapes("SELECT a.raw || '{}'::jsonb AS merged FROM addresses a").columns.is_empty());
        assert!(shapes("SELECT jsonb_path_query_array(a.raw, '$') AS x FROM addresses a").columns.is_empty());
        // A non-literal key is not a shape either.
        assert!(shapes("SELECT jsonb_build_object(t.title, t.id) AS x FROM todos t").columns.is_empty());
        assert!(shapes("SELECT jsonb_build_object('a') AS x FROM todos t").columns.is_empty());
    }

    #[test]
    fn a_placeholder_leaf_takes_the_statements_own_parameter_type() {
        let p = shapes("SELECT jsonb_build_object('q', $1::text, 'id', t.id) AS x FROM todos t");
        let Shape::Object { fields, .. } = &p.columns[0].1 else { panic!() };
        assert_eq!(fields[0].1, Shape::Param(1));
        assert_eq!(fields[1].1, Shape::Column { probe: 0, index: 0 });
        assert_eq!(p.probes[0].sql, "SELECT t.id AS a0 FROM todos t");
        // Under a default that cannot widen it, a coalesce of one is the placeholder; under a
        // decimal it is a numeric, which no probe can read.
        let c = shapes("SELECT jsonb_build_object('q', coalesce($1::text, 'd'), 'n', coalesce($2::int, 0, NULL), 'x', coalesce($3::int, 1.5)) AS x FROM todos t");
        let Shape::Object { fields, .. } = &c.columns[0].1 else { panic!() };
        assert_eq!(fields.iter().map(|f| f.1.clone()).collect::<Vec<_>>(), [Shape::Param(1), Shape::Param(2), Shape::Unknown]);
        // An expression merely containing one cannot go in a probe, which binds nothing.
        let q = shapes("SELECT jsonb_build_object('q', 'x' || $1::text) AS x FROM todos t");
        let Shape::Object { fields, .. } = &q.columns[0].1 else { panic!() };
        assert_eq!(fields[0].1, Shape::Unknown);
        assert!(q.probes.is_empty());
    }

    #[test]
    fn an_aggregates_filter_filters_the_probe_of_what_it_aggregates() {
        let p = shapes("SELECT u.id, json_agg(json_build_object('id', p.id, 'title', p.title)) FILTER (WHERE p.id IS NOT NULL) AS posts FROM users u LEFT JOIN posts p ON p.author_id = u.id WHERE u.org = $1 GROUP BY u.id");
        assert_eq!(p.probes[0].sql, "SELECT p.id AS a0, p.title AS a1 FROM users u LEFT JOIN posts p ON p.author_id = u.id WHERE u.org = NULL::unknown AND p.id IS NOT NULL");
        // Without a FILTER the aggregate reads the statement's own context.
        let q = shapes("SELECT json_agg(p.title) AS t FROM posts p WHERE p.score > 0");
        assert_eq!(q.probes[0].sql, "SELECT p.title AS a0 FROM posts p WHERE p.score > 0");
    }

    #[test]
    fn a_cte_travels_with_the_probe_that_reads_it() {
        let p = shapes("WITH recent AS (SELECT id, body FROM comments) SELECT jsonb_build_object('b', r.body) AS x FROM recent r");
        assert_eq!(p.probes[0].sql, "WITH recent AS (SELECT id, body FROM comments) SELECT r.body AS a0 FROM recent r");
        // Its placeholders stay, for the describe to pin; the probe's own condition reads NULL.
        let q = shapes("WITH input AS (SELECT $1::uuid AS id) SELECT jsonb_build_object('b', c.body) AS x FROM comments c, input i WHERE c.id = i.id AND c.at > $2");
        assert_eq!(q.probes[0].sql, "WITH input AS (SELECT $1::uuid AS id) SELECT c.body AS a0 FROM comments c, input i WHERE c.id = i.id AND c.at > NULL::unknown");
        // A probe that reads none of them goes without, and so binds nothing.
        let r = shapes("WITH input AS (SELECT $1::uuid AS id) SELECT (SELECT json_agg(json_build_object('b', c.body)) FROM comments c) AS x FROM input i");
        assert_eq!(r.probes[0].sql, "SELECT c.body AS a0 FROM comments c");
        // A write to a table its WITH clause names a query after reads the table, not the query.
        assert!(shapes("WITH users AS (SELECT $1::int AS id) UPDATE users SET name = 'x' RETURNING jsonb_build_object('n', name) AS j").columns.is_empty());
        // `public.input` is the table, whatever the WITH clause calls `input`.
        let s = shapes("WITH input AS (SELECT $1::uuid AS id) SELECT jsonb_build_object('b', c.body) AS x FROM public.input c");
        assert_eq!(s.probes[0].sql, "SELECT c.body AS a0 FROM public.input c");
    }

    #[test]
    fn a_derived_table_keeps_its_placeholders_in_a_probe() {
        // Written NULL, the CASE would read as one whose other branch is NULL, of the object's shape.
        let p = shapes("SELECT json_build_object('k', x.o) AS o FROM (SELECT CASE WHEN a > 100 THEN jsonb_build_object('a', a) ELSE $1::jsonb END AS o FROM t) x WHERE x.o IS DISTINCT FROM $2");
        assert_eq!(p.probes[0].sql, "SELECT x.o AS a0 FROM (SELECT CASE WHEN a > 100 THEN jsonb_build_object('a', a) ELSE $1::jsonb END AS o FROM t) x WHERE x.o IS DISTINCT FROM NULL::unknown");
        // So does a join's condition, which is part of the FROM.
        let q = shapes("SELECT json_build_object('a', u.id) AS o FROM users u JOIN posts p ON p.author_id = u.id AND p.score > $1");
        assert_eq!(q.probes[0].sql, "SELECT u.id AS a0 FROM users u JOIN posts p ON p.author_id = u.id AND p.score > $1");
    }

    #[test]
    fn a_lateral_subquery_is_read_in_its_own_context_and_the_items_left_of_it() {
        let p = shapes("SELECT u.id, x.items FROM users u LEFT JOIN LATERAL (SELECT jsonb_agg(jsonb_build_object('sku', p.sku)) AS items FROM products p WHERE p.org_id = u.org_id) x ON true");
        assert_eq!(p.columns.len(), 1);
        assert_eq!(p.columns[0].0, 1, "the second target");
        // On the nullable side of a LEFT JOIN, the whole value may be NULL.
        assert!(matches!(&p.columns[0].1, Shape::Array { non_null: false, .. }));
        assert_eq!(p.probes[0].sql, "SELECT p.sku AS a0 FROM products p WHERE p.org_id = u.org_id");
        // The wider probe reads what the subquery can: the items left of it, and not the join.
        assert_eq!(p.probes[0].wider.as_deref(), Some("SELECT p.sku AS a0 FROM users u, products p WHERE p.org_id = u.org_id"));
        let p = shapes("SELECT x.o FROM orgs o, users u CROSS JOIN LATERAL (SELECT jsonb_build_object('n', u.name) AS o) x, teams t");
        assert_eq!(p.probes[0].sql, "SELECT u.name AS a0 FROM orgs o, users u");
        // A join with an alias of its own hides a subquery of the same name inside it.
        let p = shapes("SELECT x.o FROM (orgs u CROSS JOIN LATERAL (SELECT 1 AS o) x) j, users u CROSS JOIN LATERAL (SELECT jsonb_build_object('n', u.name) AS o) x");
        assert_eq!(p.probes[0].sql, "SELECT u.name AS a0 FROM (orgs u CROSS JOIN LATERAL (SELECT 1 AS o) x ) j, users u");
        // A subquery that is no LATERAL one is a statement of its own, which the probe follows.
        let p = shapes("SELECT x.o FROM (SELECT jsonb_build_object('n', name) AS o FROM users) x");
        assert!(p.columns.is_empty());
        // Its column list renames its columns in order, and two of a name are none.
        let p = shapes("SELECT x.b FROM users u CROSS JOIN LATERAL (SELECT jsonb_build_object('n', u.name) AS a, '{}'::jsonb AS b) x (b, a)");
        assert!(matches!(&p.columns[0].1, Shape::Object { .. }));
        assert!(shapes("SELECT x.a FROM users u CROSS JOIN LATERAL (SELECT jsonb_build_object('n', u.name) AS a, jsonb_build_object('m', 1) AS a) x").columns.is_empty());
    }

    #[test]
    fn a_case_whose_branches_build_json_is_the_branch_it_takes() {
        let first = |sql: &str| shapes(sql).columns.into_iter().next().map(|(_, s)| s);
        // One branch that builds, the others NULL: that branch, nullable.
        assert!(matches!(first("SELECT CASE WHEN id > 1 THEN jsonb_build_object('a', 1) END AS o FROM t"), Some(Shape::Object { non_null: false, .. })));
        assert!(matches!(first("SELECT CASE WHEN id > 1 THEN NULL ELSE jsonb_build_object('a', 1) END AS o FROM t"), Some(Shape::Object { non_null: false, .. })));
        // Several that build: one of them, NULL where a branch is NULL or no ELSE is.
        assert!(matches!(first("SELECT CASE WHEN id > 1 THEN jsonb_build_object('a', 1) ELSE jsonb_build_array(2) END AS o FROM t"), Some(Shape::Choice { first: false, arms }) if arms.len() == 2));
        assert!(matches!(first("SELECT CASE WHEN id > 1 THEN jsonb_build_object('a', 1) WHEN id > 0 THEN jsonb_build_array(2) END AS o FROM t"), Some(Shape::Nullable(inner)) if matches!(*inner, Shape::Choice { .. })));
        assert!(matches!(first("SELECT CASE id WHEN 1 THEN jsonb_build_object('a', 1) WHEN 2 THEN NULL ELSE to_jsonb(u) END AS o FROM users u"), Some(Shape::Nullable(inner)) if matches!(&*inner, Shape::Choice { arms, .. } if matches!(arms[1], Shape::Row { .. }))));
        // A branch of JSON the build cannot explain, JSON's null among it, leaves the whole one value.
        assert!(matches!(first("SELECT CASE WHEN id > 1 THEN jsonb_build_object('a', 1) ELSE '{}' END AS o FROM t"), None));
        assert!(matches!(first("SELECT CASE WHEN id > 1 THEN jsonb_build_object('a', 1) ELSE 'null'::jsonb END AS o FROM t"), None));
        // So does one whose walk finds no shape, with nothing the other branches drafted.
        let p = shapes("SELECT jsonb_build_object('o', CASE WHEN u.id > 1 THEN jsonb_build_object('a', u.email) ELSE jsonb_build_object('b') END) AS o FROM users u");
        assert_eq!(p.probes.iter().map(|q| q.sql.as_str()).collect::<Vec<_>>(), ["SELECT CASE WHEN u.id > 1 THEN jsonb_build_object('a', u.email) ELSE jsonb_build_object('b') END AS a0 FROM users u"]);
        // One branch or several, a value the build cannot explain is the whole CASE's.
        let p = shapes("SELECT jsonb_build_object('k', CASE WHEN u.id > 1 THEN to_jsonb(u.name) END) AS o FROM users u");
        assert!(matches!(&p.columns[0].1, Shape::Object { fields, .. } if matches!(fields[0].1, Shape::Column { .. })), "{:?}", p.columns);
        // A CASE whose ELSE builds goes by the constructor's name, one whose ELSE is NULL by `case`.
        assert_eq!(first_name("SELECT CASE WHEN id > 1 THEN NULL ELSE jsonb_build_object('a', 1) END FROM t").as_deref(), Some("jsonb_build_object"));
        assert_eq!(first_name("SELECT CASE WHEN id > 1 THEN jsonb_build_object('a', 1) END FROM t").as_deref(), Some("case"));
    }

    /// The name Postgres gives the first target of `sql`, as [`certain_name`] reads it.
    fn first_name(sql: &str) -> Option<String> {
        let parsed = crate::stack::parse(sql).unwrap();
        let Some(NodeEnum::SelectStmt(s)) = parsed.protobuf.stmts[0].stmt.as_deref().and_then(|n| n.node.as_ref()) else { panic!("{sql}") };
        let Some(NodeEnum::ResTarget(rt)) = s.target_list[0].node.as_ref() else { panic!("{sql}") };
        certain_name(rt)
    }

    #[test]
    fn a_target_without_an_alias_goes_by_the_name_postgres_gives_it() {
        assert_eq!(first_name("SELECT jsonb_build_object('k', 1)::jsonb FROM team").as_deref(), Some("jsonb_build_object"));
        assert_eq!(first_name("SELECT coalesce(jsonb_agg(id), '[]')::json FROM team").as_deref(), Some("coalesce"));
        assert_eq!(first_name("SELECT (SELECT jsonb_agg(id) AS ids FROM team)::jsonb").as_deref(), Some("ids"));
        assert_eq!(first_name("SELECT (SELECT jsonb_agg(id) FROM team)").as_deref(), Some("jsonb_agg"));
        assert_eq!(first_name("SELECT jsonb_build_object('a', t.id) FROM todos t").as_deref(), Some("jsonb_build_object"));
        assert_eq!(first_name("SELECT coalesce(jsonb_agg(t.id), '[]'::jsonb) FROM todos t").as_deref(), Some("coalesce"));
    }

    #[test]
    fn a_set_operation_is_left_to_the_existing_degradation() {
        assert!(shapes("SELECT jsonb_build_object('a', t.id) AS x FROM todos t UNION ALL SELECT jsonb_build_object('a', t.id) FROM todos t")
            .columns
            .is_empty());
    }

    #[test]
    fn a_star_is_probed_alone_over_the_statements_from_unless_it_reads_a_placeholder() {
        let probes = star_probes("SELECT $1::int AS seed, (f($1)).*, t.*, jsonb_build_object('x', 1) AS j FROM t WHERE t.id = $2");
        assert_eq!(probes, [None, None, Some("SELECT t.* FROM t".to_string()), None]);
    }

    #[test]
    fn returning_stars_keep_the_write_target_and_the_names_of_both_rows() {
        for write in [
            "INSERT INTO t SELECT id FROM t",
            "UPDATE t SET id = $1",
            "DELETE FROM t",
            "MERGE INTO t d USING t s ON d.id = s.id WHEN MATCHED THEN DELETE",
        ] {
            let sql = |list: &str| format!("WITH t AS (SELECT 1 AS id) {write} RETURNING WITH (OLD AS o, NEW AS n) {list}");
            let alone = |star| Some(crate::stack::deparse(&crate::stack::parse(&sql(star)).unwrap().protobuf).unwrap());
            assert_eq!(star_probes(&sql("o.*, 1, n.*")), [alone("o.*"), None, alone("n.*")], "{write}");
        }
    }

    #[test]
    fn an_unaliased_constructor_has_its_shape_at_its_place() {
        assert_eq!(shapes("SELECT t.*, jsonb_build_object('a', t.id) FROM todos t").columns[0].0, 1);
    }

    #[test]
    fn sibling_subqueries_get_a_probe_each() {
        // Both sit one level down, but they select from different relations: pooling their
        // value expressions onto one probe would type each against the other's `FROM`.
        let p = shapes(
            "SELECT jsonb_build_object(
               'comments', (SELECT jsonb_agg(c.body) FROM comments c WHERE c.post_id = p.id),
               'author', (SELECT jsonb_agg(u.name) FROM users u WHERE u.id = p.author_id)
             ) AS x FROM posts p",
        );
        assert_eq!(p.probes.len(), 2);
        assert_eq!(p.probes[0].sql, "SELECT c.body AS a0 FROM comments c");
        assert_eq!(p.probes[1].sql, "SELECT u.name AS a0 FROM users u");
        let Shape::Object { fields, .. } = &p.columns[0].1 else { panic!() };
        assert_eq!(fields[0].1, Shape::Array { items: Box::new(Shape::Column { probe: 0, index: 0 }), non_null: false, distinct: false, skips_nulls: false });
        assert_eq!(fields[1].1, Shape::Array { items: Box::new(Shape::Column { probe: 1, index: 0 }), non_null: false, distinct: false, skips_nulls: false });
    }

    #[test]
    fn a_wide_statement_types_every_column() {
        // No column takes another's probes, as a sibling column or as a sibling field of one object.
        for context in [
            "jsonb_agg(u.*)", "jsonb_object_agg(u.id, u.*)",
            "(SELECT jsonb_agg(p.title) FROM posts p WHERE p.id > {i})", "jsonb_agg(u.name) FILTER (WHERE u.id > {i})",
            "(SELECT jsonb_object_agg(p.id, p.title) FROM posts p WHERE p.id > {i})", "jsonb_object_agg(u.id, u.name) FILTER (WHERE u.id > {i})",
            "JSON_ARRAY(SELECT p.title FROM posts p WHERE p.id > {i})", "JSON_ARRAYAGG(u.name) FILTER (WHERE u.id > {i})",
            "json_agg_strict(u.name) FILTER (WHERE u.id > {i})", "jsonb_agg_strict(u.name) FILTER (WHERE u.id > {i})",
        ] {
            for n in [4, 9, 40] {
                let values: Vec<String> = (0..n).map(|i| context.replace("{i}", &i.to_string())).collect();
                let columns: Vec<String> = values.iter().enumerate().map(|(i, v)| format!("{v} AS c{i}")).collect();
                let p = shapes(&format!("SELECT {}, jsonb_build_object('n', max(u.id)) AS last FROM users u", columns.join(", ")));
                assert_eq!(p.columns.len(), n + 1, "{context} {n}");
                assert!(matches!(&p.columns[n].1, Shape::Object { fields, .. } if matches!(fields[0].1, Shape::Column { .. })), "{context} {n}");
                let fields: Vec<String> = values.iter().enumerate().map(|(i, v)| format!("'c{i}', {v}")).collect();
                let p = shapes(&format!("SELECT jsonb_build_object('n', max(u.id), {}) AS o FROM users u", fields.join(", ")));
                assert!(matches!(&p.columns[..], [(0, Shape::Object { fields, .. })] if fields.len() == n + 1), "{context} {n}");
            }
        }
    }

    // Resolution. The shape's types come back as reylo's `Type`; the JSON Schema spelling of each
    // (a nullable field, an `int8` inside a JSON document) is the renderer's, not the resolver's.

    const NUMERIC: u32 = 1700;
    const BYTEA: u32 = 17;

    fn column(name: &str, type_oid: u32, type_name: &str, nullable: bool) -> DescribedColumn {
        DescribedColumn { name: name.into(), type_oid, typmod: -1, type_name: type_name.into(), nullable, nullable_items: None, distinct_items: false, nested: None, values: None, document: None, document_unsure: false, non_finite: Default::default(), facts: Default::default(), whole_row: false, own_row: false }
    }

    #[test]
    fn resolution_maps_described_columns_back_onto_the_shape() {
        let registry = TypeRegistry::with_builtins();
        let p = shapes(
            "SELECT (SELECT coalesce(jsonb_agg(jsonb_build_object('id', c.id, 'body', c.body, 'score', c.score)), '[]'::jsonb)
                     FROM comments c) AS comments FROM posts p",
        );
        let outcome = Outcome {
            columns: vec![
                column("a0", oid::UUID, "uuid", false),
                column("a1", oid::TEXT, "text", false),
                column("a2", oid::INT4, "int4", true),
            ],
            outer_join: false,
            present: None,
            built: Vec::new(),
            values: Vec::new(),
        };
        let r = resolve(&p.columns[0].1, &[Some(outcome)], &registry, &[]);
        assert!(r.non_null);
        assert!(r.unresolved.is_empty());
        assert_eq!(r.ty.short(), "json ({ id: uuid, body: text(¬NUL), score: int4? })[]");
    }

    #[test]
    fn a_choice_resolves_to_one_of_its_values() {
        let registry = TypeRegistry::with_builtins();
        let outcome = |columns| Some(Outcome { columns, outer_join: false, present: None, built: Vec::new(), values: Vec::new() });
        let resolved = |sql: &str, outcomes: &[Option<Outcome>]| resolve(&shapes(sql).columns[0].1, outcomes, &registry, &[]);
        let users = || outcome(vec![column("a0", oid::INT8, "int8", false), column("a1", oid::TEXT, "text", true)]);
        // Each branch is read in the rows that take it.
        let apart = [outcome(vec![column("a0", oid::INT8, "int8", false)]), outcome(vec![column("a0", oid::TEXT, "text", true)])];
        // A CASE is NULL only where a branch it may take is.
        let r = resolved("SELECT CASE WHEN u.id > 1 THEN jsonb_build_object('id', u.id) ELSE jsonb_build_object('name', u.name) END AS o FROM users u", &apart);
        assert!(r.non_null);
        assert_eq!(r.ty.short(), "json { id: int8 } | { name: text(¬NUL)? }");
        let r = resolved("SELECT CASE WHEN u.id > 1 THEN jsonb_build_object('id', u.id) WHEN u.id > 0 THEN NULL ELSE jsonb_build_object('name', u.name) END AS o FROM users u", &apart);
        assert!(!r.non_null);
        // A `coalesce` is NULL only where every value is, and reads none past one that never is.
        let found = "(SELECT jsonb_build_object('title', p.title) FROM posts p WHERE p.author_id = u.id LIMIT 1)";
        let titles = || outcome(vec![column("a0", oid::TEXT, "text", false)]);
        let r = resolved(&format!("SELECT coalesce({found}, jsonb_build_object('id', u.id)) AS o FROM users u"), &[titles(), users()]);
        assert!(r.non_null);
        assert_eq!(r.ty.short(), "json { title: text(¬NUL) } | { id: int8 }");
        let r = resolved(&format!("SELECT coalesce({found}, {found}) AS o FROM users u"), &[titles(), titles()]);
        assert!(!r.non_null);
        // Two values that leave one path untyped name it once.
        let r = resolved("SELECT CASE WHEN u.id > 1 THEN jsonb_build_object('id', u.id) ELSE jsonb_build_object('id', u.name) END AS o FROM users u", &[None]);
        assert_eq!(r.unresolved, vec!["id"]);
    }

    #[test]
    fn a_probe_that_could_not_be_described_names_the_paths_it_lost() {
        let registry = TypeRegistry::with_builtins();
        let p = shapes("SELECT jsonb_build_object('id', p.id, 'title', p.title) AS post FROM posts p");
        let r = resolve(&p.columns[0].1, &[None], &registry, &[]);
        assert_eq!(r.unresolved, vec!["id", "title"]);
        assert_eq!(r.ty.short(), "json { id: unknown?, title: unknown? }");
        // The keys are still the SQL's own, and the object is still never null.
        assert!(r.non_null);
    }

    #[test]
    fn a_renamed_row_takes_its_types_names_or_none() {
        let registry = TypeRegistry::with_builtins();
        let outcome = |columns: Vec<DescribedColumn>| Some(Outcome { columns, outer_join: false, present: None, built: Vec::new(), values: Vec::new() });
        let shape = Shape::RowOrValue { row: Some(0), value: Box::new(Shape::Nullable(Box::new(Shape::Column { probe: 1, index: 0 }))) };
        let row = || outcome(vec![column("a", oid::INT8, "int8", false), column("name", oid::TEXT, "text", false)]);
        // A `record` takes the names its columns go by.
        let record = resolve(&shape, &[row(), outcome(vec![column("coalesce", oid::RECORD, "record", true)])], &registry, &[]);
        assert_eq!(record.ty.short(), "json { a: int8, name: text(¬NUL) }");
        // A named row type whose fields the registry cannot give is no row whose names the build
        // knows: the alias's names are never a named type's.
        let mut registry = registry;
        registry.insert_rows(&[vec![serde_json::json!(987_654), serde_json::json!("teams"), serde_json::json!("c")]]);
        let named = resolve(&shape, &[row(), outcome(vec![column("coalesce", 987_654, "teams", true)])], &registry, &[]);
        assert!(!named.unresolved.is_empty() && !named.ty.short().contains("a: int8"), "{}", named.ty.short());
    }

    #[test]
    fn a_column_sqlite_cannot_type_is_reported_not_guessed() {
        let registry = TypeRegistry::with_builtins();
        let p = shapes("SELECT json_build_object('id', c.id, 'n', length(c.body)) AS x FROM comments c");
        let outcome = Outcome {
            columns: vec![column("a0", oid::UUID, "uuid", false), column("a1", oid::UNKNOWN, "unknown", true)],
            outer_join: false,
            present: None,
            built: Vec::new(),
            values: Vec::new(),
        };
        let r = resolve(&p.columns[0].1, &[Some(outcome)], &registry, &[]);
        assert_eq!(r.unresolved, vec!["n"]);
        assert_eq!(r.ty.short(), "json { id: uuid, n: unknown? }");
    }

    /// A value the database wrote into the JSON document is still the column's own type here; how
    /// it is spelled inside JSON (an `int8` or a `numeric` as a JSON number, a `bytea` as `\x…`
    /// hex) is the renderer's rule, which `Type::json_schema` in `schema.rs` states and its tests pin.
    #[test]
    fn a_leaf_inside_a_constructor_takes_the_databases_json_spelling() {
        let registry = TypeRegistry::with_builtins();
        let p = shapes("SELECT jsonb_build_object('n', c.n, 'amount', c.amount, 'blob', c.blob) AS x FROM c");
        let outcome = Outcome {
            columns: vec![column("a0", oid::INT8, "int8", false), column("a1", NUMERIC, "numeric", false), column("a2", BYTEA, "bytea", false)],
            outer_join: false,
            present: None,
            built: Vec::new(),
            values: Vec::new(),
        };
        let r = resolve(&p.columns[0].1, &[Some(outcome)], &registry, &[]);
        assert!(r.unresolved.is_empty());
        assert_eq!(r.ty.short(), "json { n: int8, amount: numeric, blob: bytea }");
    }

    #[test]
    fn a_row_shape_becomes_the_relations_own_columns() {
        let registry = TypeRegistry::with_builtins();
        let p = shapes("SELECT to_jsonb(u) AS author FROM users u");
        let columns = vec![column("id", oid::UUID, "uuid", false), column("name", oid::TEXT, "text", true)];
        let r = resolve(&p.columns[0].1, &[Some(Outcome { columns: columns.clone(), outer_join: false, present: None, built: Vec::new(), values: Vec::new() })], &registry, &[]);
        assert!(r.non_null);
        assert_eq!(r.ty.short(), "json { id: uuid, name: text(¬NUL)? }");
        // An outer join in the probe's own analysis is what can null the whole row, unless a
        // column it proved non-null says the row is there (an unmatched row is every column NULL).
        let r = resolve(&p.columns[0].1, &[Some(Outcome { columns: columns.clone(), outer_join: true, present: None, built: Vec::new(), values: Vec::new() })], &registry, &[]);
        assert!(r.non_null);
        let nullable: Vec<_> = columns.into_iter().map(|c| DescribedColumn { nullable: true, ..c }).collect();
        let r = resolve(&p.columns[0].1, &[Some(Outcome { columns: nullable.clone(), outer_join: true, present: None, built: Vec::new(), values: Vec::new() })], &registry, &[]);
        assert!(!r.non_null);
        assert_eq!(r.ty.short(), "json { id: uuid?, name: text(¬NUL)? }");
        // The read with the row there gives the fields of an object that exists their own.
        let r = resolve(&p.columns[0].1, &[Some(Outcome { columns: nullable, outer_join: true, present: Some(vec![false, true]), built: Vec::new(), values: Vec::new() })], &registry, &[]);
        assert!(!r.non_null);
        assert_eq!(r.ty.short(), "json { id: uuid, name: text(¬NUL)? }");
    }

    #[test]
    fn a_bare_name_a_probe_would_read_as_a_row_is_read_over_every_from() {
        // `name` is a column of `users`, which the statement reads it as; over `posts name` alone
        // it would be the whole row of `posts`.
        let p = shapes("SELECT (SELECT jsonb_agg(name) FROM posts name WHERE name.id = 1) AS j FROM users");
        assert_eq!(p.probes.iter().map(|p| p.sql.as_str()).collect::<Vec<_>>(), ["SELECT name AS a0 FROM users, posts name"]);
        // Inside an expression too, and beside a leaf that keeps the narrow probe.
        let p = shapes("SELECT (SELECT jsonb_build_object('n', lower(name), 't', name.title) FROM posts name LIMIT 1) AS j FROM users");
        assert_eq!(p.probes.iter().map(|p| p.sql.as_str()).collect::<Vec<_>>(), ["SELECT lower(name) AS a0 FROM users, posts name", "SELECT name.title AS a0 FROM posts name"]);
        // So is one in a subquery inside, whose own FROM has an item of the name.
        let p = shapes("SELECT (SELECT jsonb_build_object('n', (SELECT count(name) FROM comments name)) FROM posts p LIMIT 1) AS j FROM users");
        assert_eq!(p.probes.iter().map(|p| p.sql.as_str()).collect::<Vec<_>>(), ["SELECT count(name) AS a0 FROM users, posts p, comments name"]);
        // A name of a column here, or of no column around, is read as it is.
        let p = shapes("SELECT (SELECT jsonb_agg(title) FROM posts title) AS j FROM users");
        assert_eq!(p.probes.iter().map(|p| p.sql.as_str()).collect::<Vec<_>>(), ["SELECT title AS a0 FROM posts title"]);
        let p = shapes("SELECT (SELECT jsonb_agg(c.body) FROM comments c) AS j FROM users");
        assert_eq!(p.probes.iter().map(|p| p.sql.as_str()).collect::<Vec<_>>(), ["SELECT c.body AS a0 FROM comments c"]);
    }

    #[test]
    fn a_row_an_outer_join_may_null_is_read_again_with_the_row_there() {
        let present = |sql: &str| shapes(sql).present.into_iter().map(|p| p.map(|p| p.sql)).collect::<Vec<_>>();
        assert_eq!(present("SELECT to_jsonb(p) AS j FROM users u LEFT JOIN posts p ON p.user_id = u.id"), [Some("SELECT p.* FROM users u JOIN posts p ON p.user_id = u.id".to_string())]);
        assert_eq!(present("SELECT to_jsonb(u) AS j FROM users u RIGHT JOIN posts p ON p.user_id = u.id"), [Some("SELECT u.* FROM users u JOIN posts p ON p.user_id = u.id".to_string())]);
        // A FULL JOIN keeps every row of the alias's side, matched or not.
        assert_eq!(present("SELECT to_jsonb(u) AS j FROM users u FULL JOIN posts p ON p.user_id = u.id"), [Some("SELECT u.* FROM users u LEFT JOIN posts p ON p.user_id = u.id".to_string())]);
        assert_eq!(present("SELECT to_jsonb(p) AS j FROM users u FULL JOIN posts p ON p.user_id = u.id"), [Some("SELECT p.* FROM users u RIGHT JOIN posts p ON p.user_id = u.id".to_string())]);
        // Every join above the alias that nulls it, and none that does not.
        assert_eq!(
            present("SELECT to_jsonb(c) AS j FROM users u LEFT JOIN (posts p LEFT JOIN comments c ON c.post_id = p.id) ON p.author_id = u.id LEFT JOIN users m ON m.id = u.id"),
            [Some("SELECT c.* FROM users u JOIN (posts p JOIN comments c ON c.post_id = p.id) ON p.author_id = u.id LEFT JOIN users m ON m.id = u.id".to_string())]
        );
        assert_eq!(present("SELECT to_jsonb(y) AS j FROM users x LEFT JOIN users y ON y.id > x.id"), [Some("SELECT y.* FROM users x JOIN users y ON y.id > x.id".to_string())]);
        // The preserved side, a join with an alias that hides the name, and no join at all: no read.
        assert_eq!(present("SELECT to_jsonb(u) AS j FROM users u LEFT JOIN posts p ON p.user_id = u.id"), [None]);
        assert_eq!(present("SELECT to_jsonb(j) AS j FROM users u LEFT JOIN (posts p JOIN comments c ON c.post_id = p.id) AS j ON true"), [Some("SELECT j.* FROM users u JOIN (posts p JOIN comments c ON c.post_id = p.id ) j ON true".to_string())]);
        assert_eq!(present("SELECT to_jsonb(u) AS j FROM users u"), [None]);
        assert_eq!(present("SELECT jsonb_build_object('id', p.id) AS j FROM users u LEFT JOIN posts p ON p.user_id = u.id"), [None]);
        // A sampled table by its alias.
        assert!(present("SELECT to_jsonb(p) AS j FROM users u LEFT JOIN posts p TABLESAMPLE SYSTEM (50) ON p.user_id = u.id")[0].as_deref().is_some_and(|sql| sql.contains("JOIN posts p TABLESAMPLE") && !sql.contains("LEFT")));
        // A derived table by its alias.
        assert_eq!(present("SELECT to_jsonb(d) AS j FROM users u LEFT JOIN (SELECT 1 AS n) d ON true"), [Some("SELECT d.* FROM users u JOIN (SELECT 1 AS n) d ON true".to_string())]);
    }

    #[test]
    fn an_object_aggregate_is_an_object_of_its_values() {
        let record = |sql: &str| match shapes(sql).columns.into_iter().next() {
            Some((_, Shape::Record { values, non_null, .. })) => Some((*values, non_null)),
            Some((_, shape)) => panic!("{sql}: {shape:?}"),
            None => None,
        };
        let value = Shape::Column { probe: 0, index: 0 };
        // The value is probed, never the key, which is text whatever it reads.
        let p = shapes("SELECT jsonb_object_agg(p.id, p.title) AS t FROM posts p");
        assert_eq!(p.probes.iter().map(|q| q.sql.as_str()).collect::<Vec<_>>(), ["SELECT p.title AS a0 FROM posts p"]);
        assert_eq!(shapes("SELECT json_objectagg(p.id : p.title returning jsonb) AS t FROM posts p"), p);
        for call in ["json_objectagg(p.id : p.title absent on null)", "jsonb_object_agg_strict(p.id, p.title)", "json_object_agg_unique_strict(p.id, p.title)"] {
            let plan = shapes(&format!("SELECT coalesce({call}, '{{}}') AS t FROM posts p"));
            assert!(matches!(plan.columns.first(), Some((_, Shape::Record { skips_nulls: true, non_null: true, .. }))), "{call}");
        }
        assert_eq!(record("SELECT json_object_agg(p.id, p.title) AS t FROM posts p"), Some((value.clone(), false)));
        // NULL over no rows, as an array aggregate is: never NULL where every group has a row,
        // nor under an empty object.
        assert_eq!(record("SELECT jsonb_object_agg(p.id, p.title) AS t FROM posts p GROUP BY p.author_id"), Some((value.clone(), true)));
        assert_eq!(record("SELECT json_objectagg(p.id : p.title) AS t FROM posts p GROUP BY p.author_id"), Some((value.clone(), true)));
        for fallback in ["'{}'", "'{}'::jsonb", "'{}'::json"] {
            assert_eq!(record(&format!("SELECT coalesce(jsonb_object_agg(p.id, p.title), {fallback}) AS t FROM posts p")), Some((value.clone(), true)), "{fallback}");
        }
        for sql in [
            "SELECT jsonb_object_agg(p.id, p.title) FILTER (WHERE p.id > 1) AS t FROM posts p GROUP BY p.author_id",
            "SELECT jsonb_object_agg(p.id, p.title) AS t FROM posts p GROUP BY ROLLUP (p.author_id)",
            "SELECT jsonb_object_agg(p.id, p.title) OVER (ROWS BETWEEN 1 FOLLOWING AND 1 FOLLOWING) AS t FROM posts p",
        ] {
            assert!(matches!(record(sql), Some((_, false))), "{sql}");
        }
        // A NULL fallback is no value, so the whole is the object, NULL over no rows still.
        assert_eq!(record("SELECT coalesce(jsonb_object_agg(p.id, p.title), NULL) AS t FROM posts p"), Some((value.clone(), false)));
        // Any other fallback may be the value, of any shape.
        for fallback in ["'[]'", "'{\"a\": 1}'", "'{}'::text", "jsonb_build_object()"] {
            assert!(!matches!(shapes(&format!("SELECT coalesce(jsonb_object_agg(p.id, p.title), {fallback}) AS t FROM posts p")).columns.first(), Some((_, Shape::Record { .. }))), "{fallback}");
        }
        // Its values may be built too.
        let Some((Shape::Object { fields, non_null: true, skips_nulls: false }, false)) = record("SELECT jsonb_object_agg(p.id, jsonb_build_object('t', p.title)) AS t FROM posts p") else { panic!() };
        assert_eq!(fields, vec![("t".to_string(), value)]);
        // A call of another arity is no object aggregate.
        assert_eq!(record("SELECT jsonb_object_agg(p.title) AS t FROM posts p"), None);
    }

    #[test]
    fn an_object_aggregate_resolves_to_its_values_under_any_key() {
        use crate::types::StructType;
        let registry = TypeRegistry::with_builtins();
        let p = shapes("SELECT jsonb_object_agg(u.id, u.doc) AS t, jsonb_object_agg(u.id, u.name) AS n FROM users u GROUP BY u.email");
        let outcome = Outcome { columns: vec![column("a0", oid::JSONB, "jsonb", false), column("a1", oid::TEXT, "text", false)], outer_join: false, present: None, built: vec![None, None], values: Vec::new() };
        let extra = |shape: &Shape| {
            let r = resolve(shape, &[Some(outcome.clone())], &registry, &[]);
            assert!(r.non_null);
            let Kind::Json(JsonType { content: Some(content), .. }) = r.ty.kind else { panic!("{:?}", r.ty) };
            let Kind::Struct(StructType { fields, patterns, extra: Some(extra) }) = content.ty.kind else { panic!("{:?}", content.ty) };
            assert!(fields.is_empty() && patterns.is_empty());
            *extra
        };
        // A jsonb value its column keeps NOT NULL may still be JSON's null, as a document holds it.
        assert!(extra(&p.columns[0].1).nullable);
        let text = extra(&p.columns[1].1);
        assert!(!text.nullable && matches!(text.ty.kind, Kind::String(_)), "{text:?}");
    }

    #[test]
    fn an_array_that_leaves_null_values_out_holds_no_sql_null_but_may_hold_json_null() {
        let registry = TypeRegistry::with_builtins();
        let p = shapes("SELECT JSON_ARRAYAGG(u.name) AS n, jsonb_agg_strict(u.doc) AS d, JSON_ARRAYAGG(u.name NULL ON NULL) AS w FROM users u GROUP BY u.email");
        assert_eq!(p.probes.len(), 1, "{:?}", p.probes);
        let outcome = Outcome { columns: vec![column("a0", oid::TEXT, "text", true), column("a1", oid::JSONB, "jsonb", true), column("a2", oid::TEXT, "text", true)], outer_join: false, present: None, built: vec![None, None, None], values: Vec::new() };
        let element = |shape: &Shape| {
            let r = resolve(shape, &[Some(outcome.clone())], &registry, &[]);
            assert!(r.non_null);
            let Kind::Json(JsonType { content: Some(content), .. }) = r.ty.kind else { panic!("{:?}", r.ty) };
            let Kind::Array(array) = content.ty.kind else { panic!("{:?}", content.ty) };
            *array.element
        };
        // A NULL name is left out.
        let name = element(&p.columns[0].1);
        assert!(!name.nullable && matches!(name.ty.kind, Kind::String(_)), "{name:?}");
        // A jsonb value may still be JSON's null, which is no SQL NULL.
        assert!(element(&p.columns[1].1).nullable);
        // NULL ON NULL writes a NULL name as JSON's null.
        assert!(element(&p.columns[2].1).nullable);
    }

    #[test]
    fn a_path_an_item_could_not_type_goes_under_the_path_that_reads_it() {
        let registry = TypeRegistry::with_builtins();
        let p = shapes("SELECT jsonb_build_object('posts', ps.posts) AS author FROM ps");
        let item = Type::json_of(Slot::non_null(Type::array(Slot::non_null(Type::structure(vec![Field::new("tags", Type::unknown(), true)])))));
        let built = Built { ty: item, non_null: true, unresolved: vec!["[].tags".into(), "[]".into(), WHOLE.into()] };
        let outcome = Outcome { columns: vec![column("a0", oid::JSONB, "jsonb", false)], outer_join: false, present: None, built: vec![Some(built)], values: Vec::new() };
        let r = resolve(&p.columns[0].1, &[Some(outcome)], &registry, &[]);
        assert_eq!(r.unresolved, vec!["posts[].tags", "posts[]", "posts"]);
    }
    /// The shapes with the statement's edits of objects read ([`holds_edit`]).
    fn edited(sql: &str) -> Plan {
        let columns: Columns = [("users", vec!["id", "email", "name", "doc"]), ("posts", vec!["id", "author_id", "title", "body"])].into_iter().collect();
        plan(sql, Dialect::Postgres, &Trust::default(), &columns, true)
    }

    #[test]
    fn jsonbs_operators_edit_the_objects_its_constructors_build() {
        let without = |object: Shape, key: &str| Shape::Without { object: Box::new(object), key: key.into() };
        let merge = |left: Shape, right: Shape| Shape::Merge { left: Box::new(left), right: Box::new(right) };
        let object = |key: &str, probe: usize, index: usize| Shape::Object { fields: vec![(key.into(), Shape::Column { probe, index })], non_null: true, skips_nulls: false };
        let without_doc = || without(Shape::Row { probe: 0 }, "doc");
        // Keys taken off a whole row, and an object laid over that: each operand as it builds, under
        // the operator. Inside a constructor, an aggregate, a scalar subquery and a CASE too, and
        // under a cast to jsonb.
        for (sql, shape) in [
            ("SELECT to_jsonb(u) - 'doc' - 'email' AS o FROM users u", without(without_doc(), "email")),
            ("SELECT (to_jsonb(u) - 'doc') || jsonb_build_object('doc', u.name) AS o FROM users u", merge(without_doc(), object("doc", 1, 0))),
            ("SELECT jsonb_build_object('u', to_jsonb(u) - 'doc') AS o FROM users u", Shape::Object { fields: vec![("u".into(), without_doc())], non_null: true, skips_nulls: false }),
            ("SELECT JSON_OBJECT('u': to_jsonb(u) - 'doc') AS o FROM users u", Shape::Object { fields: vec![("u".into(), without_doc())], non_null: true, skips_nulls: false }),
            ("SELECT jsonb_agg(to_jsonb(u) || jsonb_build_object('n', 1)) AS o FROM users u", Shape::Array { items: Box::new(merge(Shape::Row { probe: 0 }, object("n", 1, 0))), non_null: false, distinct: false, skips_nulls: false }),
            ("SELECT (SELECT to_jsonb(u) - 'doc' FROM users u WHERE u.id = p.author_id) AS o FROM posts p", Shape::Nullable(Box::new(without_doc()))),
            ("SELECT CASE WHEN u.id > 1 THEN to_jsonb(u) - 'doc' END AS o FROM users u", Shape::Nullable(Box::new(without_doc()))),
            ("SELECT (jsonb_build_object('a', 1) || jsonb_build_object('b', 2))::jsonb AS o", merge(object("a", 0, 0), object("b", 0, 1))),
        ] {
            assert!(holds_edit(sql), "{sql}");
            assert_eq!(edited(sql).columns, vec![(0, shape)], "{sql}");
        }
        // Read without its edits, a statement has the shapes and the probes it has where each is a
        // value of its own.
        for target in ["{}", "jsonb_build_object('v', {}, 'id', u.id)", "coalesce({}, '{}')", "CASE WHEN u.id > 1 THEN {} END", "jsonb_agg({})"] {
            let target = |value: &str| shapes(&format!("SELECT {} AS o, jsonb_build_object('id', u.id) AS p FROM users u", target.replacen("{}", value, 1)));
            let (read, value) = (target("to_jsonb(u) - 'doc'"), target("u.doc"));
            assert_eq!(read.columns, value.columns);
            assert_eq!(read.probes.iter().map(|p| p.sql.replace("to_jsonb(u) - 'doc'", "u.doc")).collect::<Vec<_>>(), value.probes.iter().map(|p| p.sql.clone()).collect::<Vec<_>>());
        }
        // Anything else is no edit: a key that is no literal, an operand that is no call of jsonb's
        // constructors, another operator, an operator or a call a schema names, arithmetic and text.
        for value in [
            "to_jsonb(u) - u.name",
            "to_jsonb(u) - 'doc'::text",
            // `standard_conforming_strings = off` reads a backslash in a key otherwise.
            "to_jsonb(u) - 'a\\b'",
            "to_jsonb(u) || u.doc",
            "json_build_object('a', 1)::jsonb - 'a'",
            "jsonb_build_array(1) || jsonb_build_object('a', 1)",
            "to_jsonb(u) #- '{doc}'",
            "app.to_jsonb(u) - 'doc'",
            "to_jsonb(u) OPERATOR(app.-) 'doc'",
            "(u.id - 1) - '1'",
            "(u.name || ' ') || (u.email || '!')",
        ] {
            let sql = format!("SELECT {value} AS o FROM users u");
            assert!(edited(&sql).columns.is_empty(), "{sql}");
        }
        for value in ["(u.id - 1) - '1'", "u.doc - 'a'", "jsonb_build_object('next', u.id - 1, 'name', u.name || u.email)"] {
            assert!(!holds_edit(&format!("SELECT {value} AS o FROM users u")), "{value}");
        }
        // An operand that builds no object, or one under a key a server may read as another, leaves
        // the whole one value, and so does a LATERAL subquery's, the column its FROM shows.
        for value in ["to_jsonb(u.id) || jsonb_build_object('a', u.name)", "jsonb_build_object('a', u.name) - 'a' || to_jsonb(u.name)", "to_jsonb(u) || jsonb_build_object('a\\b', u.name)"] {
            let p = edited(&format!("SELECT jsonb_build_object('v', {value}, 'id', u.id) AS o FROM users u"));
            assert_eq!(p.columns, vec![(0, Shape::Object { fields: vec![("v".into(), Shape::Column { probe: 0, index: 0 }), ("id".into(), Shape::Column { probe: 0, index: 1 })], non_null: true, skips_nulls: false })], "{value}");
            assert_eq!(p.probes.len(), 1, "{value}");
        }
        let p = edited("SELECT l.o, l.p FROM posts p, LATERAL (SELECT to_jsonb(u) - 'doc' AS o, jsonb_build_object('u', to_jsonb(u) - 'doc') AS p FROM users u WHERE u.id = p.author_id) l");
        assert!(matches!(&p.columns[..], [(1, Shape::Object { fields, .. })] if matches!(fields[0].1, Shape::Column { .. })), "{:?}", p.columns);
        // A sampled table is the table it samples: an alias that renames its columns leaves its
        // whole row the names of the table's type.
        let sampled = edited("SELECT to_jsonb(c) - 'id' AS o FROM users c (a) TABLESAMPLE SYSTEM (100)");
        assert!(matches!(&sampled.columns[..], [(_, Shape::Without { object, .. })] if matches!(**object, Shape::RowOrValue { .. })), "{:?}", sampled.columns);
        // A user's operator or constructor of the name may be the one, which builds what it likes.
        let columns: Columns = [("users", vec!["id", "name", "doc"])].into_iter().collect();
        for (name, sql) in [
            ("||", "SELECT to_jsonb(u) || jsonb_build_object('a', 1) AS o FROM users u"),
            ("-", "SELECT to_jsonb(u) - 'doc' AS o FROM users u"),
            ("-", "SELECT (to_jsonb(u) - 'doc') || jsonb_build_object('a', 1) AS o FROM users u"),
            ("to_jsonb", "SELECT to_jsonb(u) - 'doc' AS o FROM users u"),
        ] {
            let trust = Trust { shadowed: [name.to_string()].into_iter().collect(), ..Trust::default() };
            let p = plan(sql, Dialect::Postgres, &trust, &columns, true);
            assert!(p.columns.is_empty(), "{name}: {sql}: {:?}", p.columns);
        }
        // An edit is a value a choice may take, where the edits are read.
        let sql = "SELECT CASE WHEN u.id > 1 THEN to_jsonb(u) - 'doc' ELSE jsonb_build_object('n', 1) END AS o FROM users u";
        assert_eq!(edited(sql).columns, vec![(0, Shape::Choice { arms: vec![without_doc(), object("n", 1, 0)], first: false })]);
        assert!(shapes(sql).columns.is_empty());
        // One of objects never NULL is never NULL, so what follows it in a coalesce is never read.
        let sql = "SELECT coalesce(jsonb_build_object('a', 1) || jsonb_build_object('b', 2), u.doc) AS o FROM users u";
        assert_eq!(edited(sql).columns, vec![(0, merge(object("a", 0, 0), object("b", 0, 1)))]);
    }

    #[test]
    fn an_edit_fills_only_the_parts_the_first_reading_could_not_type() {
        let structure = |fields: &[(&str, Type, bool)]| Type::structure(fields.iter().map(|(name, ty, nullable)| Field::new(*name, ty.clone(), *nullable)).collect());
        let registry = TypeRegistry::with_builtins();
        let (int, text) = (registry.render(oid::INT4), registry.render(oid::TEXT));
        let built = |ty: &Type| document(ty.clone());
        let was = structure(&[("edit", Type::json(), true), ("id", int.clone(), false), ("name", text.clone(), true)]);
        let now = structure(&[("edit", structure(&[("n", int.clone(), false)]), false), ("id", int.clone(), false), ("name", text.clone(), false)]);
        let refined = |was: &Type, now: &Type| {
            let mut out = was.clone();
            assert_eq!(refine(&mut out, now), &out != was);
            out
        };
        // JSON of any kind is now an object, and a field is NULL where it was or never.
        let record = reylo_engine_core::shape::record;
        let (was_values, now_values) = (record(Slot::nullable(was.clone())), record(Slot::non_null(now.clone())));
        for (was, now) in [(&was, &now), (&built(&was), &built(&now)), (&Type::array(Slot::nullable(was.clone())), &Type::array(Slot::non_null(now.clone()))), (&was_values, &now_values), (&Type::json(), &built(&now)), (&Type::unknown(), &int)] {
            assert_eq!(&refined(was, now), now);
            assert_eq!(&refined(now, was), now);
            assert_eq!(&refined(now, now), now);
        }
        // A lost or changed type beside the edit stays as it was, without costing the edit its type.
        let filled = structure(&[("edit", int.clone(), false), ("id", int.clone(), false), ("name", text.clone(), true)]);
        for now in [
            structure(&[("edit", int.clone(), false), ("id", text.clone(), false), ("name", text.clone(), true)]),
            structure(&[("edit", int.clone(), false), ("id", Type::json(), false), ("name", text.clone(), true)]),
            structure(&[("edit", int.clone(), false), ("id", int.clone(), true), ("name", text.clone(), true)]),
        ] {
            assert_eq!(refined(&was, &now), filled);
        }
        // Only match fields of the same object.
        for now in [
            structure(&[("edit", int.clone(), false), ("key", int.clone(), false), ("name", text.clone(), true)]),
            structure(&[("edit", int.clone(), false), ("id", int.clone(), false)]),
            Type::json(),
        ] {
            assert_eq!(refined(&was, &now), was);
        }
        let known = record(Slot::non_null(int.clone()));
        assert_eq!(refined(&known, &record(Slot::non_null(text))), known);
        let tuple = |a, b| Type::new(Kind::Tuple(TupleType { elements: vec![Slot::non_null(a), Slot::non_null(b)], ..TupleType::default() }));
        let fixed = tuple(int.clone(), int.clone());
        let any = shifting_array(2, serde_json::json!({}));
        let strings = shifting_array(2, serde_json::json!({ "type": "string" }));
        assert_eq!(refined(&any, &fixed), fixed);
        assert_eq!(refined(&any, &built(&fixed)), built(&fixed));
        assert_eq!(refined(&any, &strings), strings);
        assert_eq!(refined(&any, &any), any);
        assert_eq!(refined(&strings, &any), strings);
        assert_eq!(refined(&shifting_array(1, serde_json::json!({})), &strings), shifting_array(1, serde_json::json!({})));
        assert_eq!(refined(&strings, &fixed), strings);
        assert_eq!(refined(&fixed, &any), fixed);
        // One of several documents is filled where that loses nothing of any of them, two an edit in
        // each left one document among them.
        let either = |a: &Type, b: &Type| Type::union(vec![a.clone(), b.clone()]);
        let (user, other) = (|ty: &Type| structure(&[("user", ty.clone(), false)]), structure(&[("other", int.clone(), false)]));
        let (any, first, second) = (user(&Type::json()), user(&structure(&[("n", int.clone(), false)])), user(&structure(&[("s", strings.clone(), false)])));
        assert_eq!(refined(&either(&any, &other), &either(&first, &other)), either(&first, &other));
        assert_eq!(refined(&any, &either(&first, &second)), either(&first, &second));
        assert_eq!(refined(&either(&any, &other), &Type::union(vec![first.clone(), second.clone(), other.clone()])), Type::union(vec![first.clone(), second.clone(), other.clone()]));
        assert_eq!(refined(&either(&first, &other), &either(&any, &other)), either(&first, &other));
        let lost = structure(&[("other", Type::json(), false)]);
        assert_eq!(refined(&either(&any, &other), &either(&first, &lost)), either(&any, &other));
        assert_eq!(refined(&tuple(known.clone(), was_values), &tuple(Type::json(), now_values.clone())), tuple(known, now_values));
    }

    #[test]
    fn an_edited_object_holds_the_keys_its_operator_leaves() {
        use crate::types::StructType;
        let registry = TypeRegistry::with_builtins();
        let outcome = |columns: Vec<DescribedColumn>, outer_join: bool| Some(Outcome { columns, outer_join, present: None, built: Vec::new(), values: Vec::new() });
        let row = |nullable: bool| outcome(vec![column("id", oid::INT8, "int8", nullable), column("name", oid::TEXT, "text", true), column("doc", oid::INT4, "int4", nullable)], nullable);
        let values = || outcome(vec![column("a0", oid::BOOL, "bool", true), column("a1", oid::INT4, "int4", false)], false);
        // The right operand's value wins where both have a key, nullable or not, and the key taken
        // off is gone.
        let p = edited("SELECT (to_jsonb(u) - 'doc') || jsonb_build_object('name', u.ok, 'n', 1) AS o FROM users u");
        let r = resolve(&p.columns[0].1, &[row(false), values()], &registry, &[]);
        assert!(r.non_null && r.unresolved.is_empty());
        assert_eq!(r.ty.short(), "json { id: int8, name: bool?, n: int4 }");
        // NULL where an operand is: a row an outer join may leave out.
        let r = resolve(&p.columns[0].1, &[row(true), values()], &registry, &[]);
        assert!(!r.non_null);
        // An operand that resolves to no object of known keys leaves the whole the jsonb it is: a
        // function's one value, and an object of more keys than its fields or one that may lack one.
        let jsonb = |r: &Resolved| matches!(r.ty.kind, Kind::Json(JsonType { content: None, .. }));
        let value = Shape::Without { object: Box::new(Shape::RowOrValue { row: Some(0), value: Box::new(Shape::Nullable(Box::new(Shape::Column { probe: 1, index: 0 }))) }), key: "a".into() };
        let r = resolve(&value, &[row(false), outcome(vec![column("coalesce", oid::INT4, "int4", true)], false)], &registry, &[]);
        assert!(jsonb(&r) && !r.non_null, "{:?}", r.ty);
        // A row of two columns of one name is no error of the edit's. Where it leaves both,
        // only that row is any JSON.
        let joined = || outcome(vec![column("id", oid::INT8, "int8", false), column("name", oid::TEXT, "text", false), column("id", oid::INT4, "int4", false)], false);
        let left = |key: &str| resolve(&Shape::Without { object: Box::new(Shape::Row { probe: 0 }), key: key.into() }, &[joined()], &registry, &[]);
        assert!(jsonb(&left("name")) && left("name").non_null);
        assert_eq!(left("id").ty.short(), "json { name: text(¬NUL) }");
        let inside = Shape::Without { object: Box::new(Shape::Object { fields: vec![("s".into(), Shape::Row { probe: 0 })], non_null: true, skips_nulls: false }), key: "k".into() };
        assert_eq!(resolve(&inside, &[joined()], &registry, &[]).ty.short(), "json { s: json? }");
        let field = |optional: bool| Field { optional, ..Field::new("a", Type::json(), false) };
        let open = Type::new(Kind::Struct(StructType { fields: vec![field(false)], patterns: Vec::new(), extra: Some(Box::new(Slot::non_null(Type::json()))) }));
        assert!(keys(open).is_none() && keys(Type::structure(vec![field(true)])).is_none() && keys(Type::structure(vec![field(false)])).is_some());
    }

    #[test]
    fn a_strip_or_absent_on_null_is_read_over_what_the_statement_builds() {
        let first = |sql: &str| edited(sql).columns.into_iter().next().map(|(_, s)| s);
        let column = |index| Shape::Column { probe: 0, index };
        let object = |skips_nulls| Shape::Object { fields: vec![("id".into(), column(0)), ("name".into(), column(1))], non_null: true, skips_nulls };
        let stripped = |shape: Shape| Shape::Stripped(Box::new(shape));
        // Each is an edit, which the first reading leaves the one value it is, so that it takes no
        // probe the statement's other JSON is read through.
        for value in ["jsonb_strip_nulls(jsonb_build_object('id', u.id))", "JSON_OBJECT('id': u.id ABSENT ON NULL)"] {
            let sql = format!("SELECT {value} AS o, jsonb_build_object('k', {value}, 'n', u.name) AS n FROM users u");
            assert!(holds_edit(&sql), "{sql}");
            let p = shapes(&sql);
            assert!(matches!(&p.columns[..], [(1, Shape::Object { fields, .. })] if matches!(fields[0].1, Shape::Column { .. } | Shape::Unknown)), "{sql}: {:?}", p.columns);
        }
        assert!(!holds_edit("SELECT JSON_OBJECT('id': u.id) AS o, jsonb_build_object('n', u.name) AS n FROM users u"));
        for returning in ["", " RETURNING json", " RETURNING jsonb"] {
            let sql = format!("SELECT JSON_OBJECT('id': u.id, 'name': u.name ABSENT ON NULL{returning}) AS o FROM users u");
            assert_eq!(first(&sql), Some(object(true)), "{sql}");
        }
        assert_eq!(first("SELECT JSON_OBJECT('id': u.id, 'name': u.name NULL ON NULL RETURNING jsonb) AS o FROM users u"), Some(object(false)));
        assert_eq!(first("SELECT JSON_OBJECT('id': u.id ABSENT ON NULL RETURNING text) AS o FROM users u"), None);
        for strip in ["jsonb_strip_nulls(jsonb_build_object", "json_strip_nulls(json_build_object", "pg_catalog.jsonb_strip_nulls(jsonb_build_object"] {
            let sql = format!("SELECT {strip}('id', u.id, 'name', u.name)) AS o FROM users u");
            assert_eq!(first(&sql), Some(stripped(object(false))), "{sql}");
        }
        assert_eq!(first("SELECT jsonb_strip_nulls(JSON_OBJECT('id': u.id, 'name': u.name ABSENT ON NULL RETURNING jsonb)) AS o FROM users u"), Some(stripped(object(true))));
        // Every other shape is read the same inside one: a whole row, an edit, one that may be NULL.
        let inside = |sql: &str| match first(sql) {
            Some(Shape::Stripped(shape)) => *shape,
            other => panic!("{sql}: {other:?}"),
        };
        assert!(matches!(inside("SELECT jsonb_strip_nulls(to_jsonb(u)) AS o FROM users u"), Shape::Row { .. }));
        assert!(matches!(inside("SELECT jsonb_strip_nulls(to_jsonb(u) - 'doc') AS o FROM users u"), Shape::Without { .. }));
        assert!(matches!(inside("SELECT jsonb_strip_nulls(to_jsonb(u) || jsonb_build_object('n', u.id)) AS o FROM users u"), Shape::Merge { .. }));
        assert!(matches!(inside("SELECT jsonb_strip_nulls(CASE WHEN u.id > 1 THEN to_jsonb(u) END) AS o FROM users u"), Shape::Nullable(row) if matches!(*row, Shape::Row { .. })));
        assert!(matches!(inside("SELECT jsonb_strip_nulls(CASE WHEN u.id > 1 THEN jsonb_build_object('a', u.id) ELSE jsonb_build_object('b', u.id) END) AS o FROM users u"), Shape::Choice { .. }));
        assert!(matches!(inside("SELECT jsonb_strip_nulls(coalesce(jsonb_agg(u.id), '[]')) AS o FROM users u"), Shape::Array { non_null: true, .. }));
        // So is one in each value of a CASE or a `coalesce`, whose empty default fills it.
        assert!(matches!(first("SELECT CASE WHEN u.id > 1 THEN jsonb_strip_nulls(jsonb_build_object('a', u.name)) ELSE JSON_OBJECT('b': u.name ABSENT ON NULL RETURNING jsonb) END AS o FROM users u"), Some(Shape::Choice { arms, .. }) if matches!(arms[..], [Shape::Stripped(_), Shape::Object { skips_nulls: true, .. }])));
        assert!(matches!(inside("SELECT coalesce(jsonb_strip_nulls(jsonb_agg(jsonb_build_object('n', u.name))), '[]') AS o FROM users u"), Shape::Array { non_null: true, .. }));
        assert!(matches!(inside("SELECT coalesce(jsonb_strip_nulls(jsonb_object_agg(u.id, u.name)), '{}') AS o FROM users u"), Shape::Record { non_null: true, .. }));
        assert!(matches!(inside("SELECT jsonb_strip_nulls(x.o) AS o FROM users u CROSS JOIN LATERAL (SELECT jsonb_build_object('n', u.name) AS o) x"), Shape::Object { .. }));
        // The form that strips arrays too, an argument by name, and a value the statement did not
        // build are one value, which the describe reads: a literal is parsed as JSON where its probe
        // reads text, and a bare row is JSON only through a cast a user wrote.
        for value in [
            "jsonb_strip_nulls(jsonb_build_object('id', u.id), true)",
            "jsonb_strip_nulls(jsonb_build_object('id', u.id), false)",
            "jsonb_strip_nulls(target => jsonb_build_object('id', u.id))",
            "jsonb_strip_nulls(jsonb_build_object(u.name, u.id))",
            "jsonb_strip_nulls(u.doc)",
            "jsonb_strip_nulls('{\"a\": null}')",
            "app.jsonb_strip_nulls(jsonb_build_object('id', u.id))",
        ] {
            assert_eq!(first(&format!("SELECT {value} AS o FROM users u")), None, "{value}");
            assert!(matches!(first(&format!("SELECT jsonb_build_object('k', {value}) AS o FROM users u")), Some(Shape::Object { fields, .. }) if fields[0].1 == column(0)), "{value}");
        }
        for value in ["jsonb_strip_nulls(u.*)", "jsonb_strip_nulls(u)"] {
            assert!(matches!(first(&format!("SELECT jsonb_build_object('k', {value}) AS o FROM users u")), Some(Shape::Object { fields, .. }) if matches!(fields[0].1, Shape::Column { .. } | Shape::Unknown)), "{value}");
        }
        // An edit's operand is a call that builds a whole object: one that may leave a key out says
        // nothing of the key it would replace.
        assert_eq!(first("SELECT to_jsonb(u) || jsonb_strip_nulls(jsonb_build_object('name', u.email)) AS o FROM users u"), None);
        // A name a user has also defined may be theirs.
        let trust = Trust { shadowed: ["jsonb_strip_nulls".to_string()].into_iter().collect(), ..Trust::default() };
        let columns: Columns = [("users", vec!["id", "name"])].into_iter().collect();
        assert!(plan("SELECT jsonb_strip_nulls(jsonb_build_object('id', u.id)) AS o FROM users u", Dialect::Postgres, &trust, &columns, false).columns.is_empty());
    }

    #[test]
    fn a_key_a_null_value_leaves_out_is_optional() {
        let registry = TypeRegistry::with_builtins();
        let outcome = |columns: Vec<DescribedColumn>| Some(Outcome { columns, outer_join: false, present: None, built: Vec::new(), values: Vec::new() });
        let read = |sql: &str, columns: Vec<DescribedColumn>| {
            let r = resolve(&edited(sql).columns[0].1, &[outcome(columns)], &registry, &[]);
            (r.ty.short(), r.non_null)
        };
        let user = || vec![column("a0", oid::UUID, "uuid", false), column("a1", oid::TEXT, "text", true), column("a2", oid::JSONB, "jsonb", false)];
        // A key whose value may be NULL may be absent, and is never null where it is there. JSON the
        // statement did not build may be a JSON `null`, which is left out too, or kept as one.
        let doc = "json { id: uuid, name?: text(¬NUL), doc?: jsonb? }";
        assert_eq!(read("SELECT JSON_OBJECT('id': u.id, 'name': u.name, 'doc': u.doc ABSENT ON NULL) AS o FROM users u", user()), (doc.to_string(), true));
        assert_eq!(read("SELECT jsonb_strip_nulls(jsonb_build_object('id', u.id, 'name', u.name, 'doc', u.doc)) AS o FROM users u", user()), (doc.to_string(), true));
        // `ABSENT ON NULL` leaves out the object's own keys alone, and a strip those of every object
        // in it, inside arrays too, which keep their own null items.
        let names = |n: usize| (0..n).map(|i| column(&format!("a{i}"), oid::TEXT, "text", true)).collect::<Vec<_>>();
        assert_eq!(read("SELECT JSON_OBJECT('in': jsonb_build_object('name', u.name) ABSENT ON NULL RETURNING jsonb) AS o FROM users u", names(1)).0, "json { in: { name: text(¬NUL)? } }");
        assert_eq!(
            read("SELECT jsonb_strip_nulls(jsonb_build_object('in', jsonb_build_object('name', u.name), 'list', jsonb_build_array(u.name, jsonb_build_object('name', u.name)))) AS o FROM users u", names(3)).0,
            "json { in: { name?: text(¬NUL) }, list: (text(¬NUL)?, { name?: text(¬NUL) }) }"
        );
        assert_eq!(read("SELECT jsonb_strip_nulls(jsonb_object_agg(u.id, u.name)) AS o FROM users u", names(1)).0, "json { *: text(¬NUL) }");
        assert_eq!(read("SELECT jsonb_strip_nulls(to_jsonb(u) - 'doc') AS o FROM users u", vec![column("id", oid::UUID, "uuid", false), column("name", oid::TEXT, "text", true), column("doc", oid::TEXT, "text", true)]).0, "json { id: uuid, name?: text(¬NUL) }");
        // Two values that differed by such a key alone are alike without it: the items of a DISTINCT
        // array, and the alternatives of a CASE.
        assert_eq!(read("SELECT jsonb_strip_nulls(jsonb_agg(DISTINCT jsonb_build_object('name', u.name))) AS o FROM users u", names(1)).0, "json ({ name?: text(¬NUL) })[]");
        assert_eq!(read("SELECT jsonb_strip_nulls(jsonb_agg(DISTINCT u.name)) AS o FROM users u", names(1)).0, "json text(¬NUL)?[]");
        let branches = "CASE WHEN u.id > 1 THEN jsonb_build_object('n', u.name) ELSE JSON_OBJECT('n': u.email ABSENT ON NULL RETURNING jsonb) END";
        // Each branch has a probe of its own.
        let apart = |sql: &str| resolve(&edited(sql).columns[0].1, &[outcome(names(1)), outcome(names(1))], &registry, &[]).ty.short();
        assert_eq!(apart(&format!("SELECT {branches} AS o FROM users u")), "json { n: text(¬NUL)? } | { n?: text(¬NUL) }");
        assert_eq!(apart(&format!("SELECT jsonb_strip_nulls({branches}) AS o FROM users u")), "json { n?: text(¬NUL) }");
        // A key or an item that is always NULL is never there.
        let written = |sql: &str, nulls: &[bool]| {
            let columns = nulls.iter().enumerate().map(|(i, null)| column(&format!("a{i}"), oid::TEXT, "text", *null)).collect();
            let constants = nulls.iter().map(|null| null.then(Vec::new)).collect();
            let ty = resolve(&edited(sql).columns[0].1, &[Some(Outcome { columns, outer_join: false, present: None, built: Vec::new(), values: constants })], &registry, &[]).ty;
            ty.check().unwrap();
            ty.short()
        };
        for (sql, nulls, ty) in [
            ("JSON_OBJECT('a': NULL, 'n': u.name ABSENT ON NULL)", &[true, false][..], "json { n: text(¬NUL) }"),
            ("jsonb_strip_nulls(jsonb_build_object('a', NULL, 'in', jsonb_build_object('b', NULL)))", &[true, true], "json { in: {  } }"),
            ("jsonb_strip_nulls(jsonb_build_object('a', u.name, 'a', NULL))", &[false, true], "json"),
            ("jsonb_strip_nulls(jsonb_build_array(NULL, u.name))", &[true, false], "json (null?, text(¬NUL))"),
            ("jsonb_strip_nulls(jsonb_object_agg(u.id, NULL::text))", &[true], "json {  }"),
            ("jsonb_object_agg_strict(u.id, NULL::text)", &[true], "json {  }"),
            ("JSON_ARRAY(NULL, u.name)", &[true, false], "json (text(¬NUL))"),
            ("JSON_ARRAY(NULL)", &[true], "json never[]"),
            ("JSON_ARRAYAGG(NULL::text)", &[true], "json never[]"),
            ("JSON_ARRAYAGG(NULL::text NULL ON NULL)", &[true], "json null?[]"),
        ] {
            assert_eq!(written(&format!("SELECT {sql} AS o FROM users u"), nulls), ty, "{sql}");
        }
        // A value of a type with a cast of its own to JSON may be written as a JSON `null`, NOT NULL
        // as it is.
        let mut cast = TypeRegistry::with_builtins();
        cast.insert_rows(&[vec![serde_json::json!(987_655), serde_json::json!("mood"), serde_json::json!("e"), serde_json::json!(0), serde_json::json!(0), serde_json::json!(["calm", "busy"]), serde_json::json!(""), Value::Null, Value::Null, Value::Null, serde_json::json!(0), Value::Null, serde_json::json!(","), serde_json::json!("public"), serde_json::json!(0), serde_json::json!(-1), Value::Null, Value::Null, serde_json::json!(true)]]);
        for sql in ["SELECT jsonb_strip_nulls(jsonb_build_object('feel', u.name)) AS o FROM users u", "SELECT JSON_OBJECT('feel': u.name ABSENT ON NULL RETURNING jsonb) AS o FROM users u"] {
            let r = resolve(&edited(sql).columns[0].1, &[outcome(vec![column("a0", 987_655, "mood", false)])], &cast, &[]);
            assert_eq!(r.ty.short(), "json { feel?: unknown? }", "{sql}");
        }
        // Which of two values under one key is kept turns on which are null, so that object is any
        // JSON, and no error.
        assert_eq!(read("SELECT JSON_OBJECT('k': u.id, 'k': u.name ABSENT ON NULL) AS o FROM users u", names(2)), ("json".to_string(), true));
        assert_eq!(read("SELECT jsonb_strip_nulls(jsonb_build_object('id', u.id, 'in', jsonb_build_object('k', u.name, 'k', u.id))) AS o FROM users u", names(3)).0, "json { id?: text(¬NUL), in: json? }");
    }
}
