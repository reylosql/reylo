//! The JSON a SQL Server statement builds, typed: a scalar subquery that ends in `for json`, and
//! SQL Server 2022's `json_object` and `json_array`, and 2025's `json_objectagg` and `json_arrayagg`. Each is read
//! into a shape ([`Json`]) whose values are typed by a probe: a statement that selects them
//! over their own `FROM`, which the server describes. What SQL Server writes there (its
//! documentation of `FOR JSON` and of the constructors):
//!
//! - `for json path` writes an array of one object per row, keyed by each column's name; a name
//!   with dots (`[author.name]`) nests its last part in objects named by the others. A column
//!   whose value is NULL is left out of its object unless `include_null_values`, which writes it
//!   as `null`. `without_array_wrapper` writes the object alone, which is JSON only where the
//!   subquery returns at most one row, and `root('r')` wraps the whole in `{"r": …}`. Over no
//!   rows the subquery is NULL, which `isnull(…, '[]')` turns into an empty array.
//! - Inside it, a column that is itself a `for json` subquery, a `json_object` or `json_array`, or
//!   `json_query(…)` or `json_modify(…)`, is written as the JSON it holds; any other text as a string.
//!   A column of a view, a derived table or a WITH query that is one of these is JSON as well, by any
//!   name and through any number of them, and so is a table's computed column; the text of any other
//!   column of a table never is. So text of a document's own type that the server traces to no such
//!   column is left untyped ([`Json::Value`]).
//!   A document is `nvarchar(max)`, or `nvarchar(4000)` where `json_query` reads one from shorter text,
//!   and what an expression makes of one is JSON by that type and by what reads it ([`passed_on`]).
//! - `for json auto` is read as `path` where its `FROM` is one table and no name has a dot; with
//!   joins it nests each joined table's rows, which is left untyped.
//! - `json_object('k': v, …)` writes a NULL value as `null`, unless `absent on null` leaves its
//!   key out; `json_array(…)` leaves a NULL out, unless `null on null` writes it.
//!
//! A value written as a number, a string or `true` and `false` is typed by the SQL type it was
//! written from, as on the other databases, and the run time reads the document as it is.

use crate::levels::Levels;
use crate::sqlserver::Described1;
use reylo_engine_core::literal::{narrow_inside, Literal};
use reylo_engine_core::types::{Field, Kind, Slot, TupleType, Type};
use std::collections::HashSet;
use sqlparser::ast::{Expr, ForClause, ForJson, FunctionArg, FunctionArgExpr, FunctionArgOperator, FunctionArgumentClause, FunctionArguments, GroupByExpr, JsonNullClause, Query, SelectItem, SetExpr, Statement, TableWithJoins, Value};

/// A JSON value a statement builds.
#[derive(Debug, Clone, PartialEq)]
pub enum Json {
    /// An object of these keys; `nullable` where the whole may be SQL NULL. `dotted` for one a
    /// dotted name makes, which is left out where every key of it is.
    Object { keys: Vec<Key>, nullable: bool, dotted: bool },
    /// An object keyed by the rows of an aggregate, its value typed before grouping.
    Record { values: Box<Json>, absent_on_null: bool, nullable: bool },
    /// A row per item in `for json`, or the values `json_arrayagg` collects, omitting NULL by default.
    Array { items: Box<Json>, nullable: bool, skips_nulls: bool },
    /// `json_array(…)`: these values, in order, a NULL one left out where `skips_nulls`.
    Tuple { items: Vec<Json>, skips_nulls: bool, nullable: bool },
    /// A SQL value written as JSON, which may be NULL whatever its probe says where `nullable`.
    /// `columns` are those whose text it may pass on, itself where it is one: a document, where one of
    /// them is. `proof` is what may say the value is never NULL where the probe does not.
    Value { at: Asked, columns: Vec<Asked>, nullable: bool, proof: Option<Proof> },
    /// The NULL the statement writes there.
    Null,
    /// JSON nothing types, as `json_query` of a text column.
    Any { nullable: bool },
    /// JSON written as a string inside a document, as a `without_array_wrapper` subquery is.
    Text { nullable: bool },
}

/// A value a probe asks the server for: the probe, and the value's place among those it selects.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Asked {
    probe: usize,
    index: usize,
}

/// What the rules a result column is read by ([`crate::nulls`]) say of a value they may call never NULL.
#[derive(Debug, Clone, PartialEq)]
pub enum Proof {
    /// It never is.
    Never,
    /// It never is where the columns the rules look at hold no NULL: the ones the WHERE keeps none of
    /// (`kept`), and the ones a probe says it of. `nonempty` is whether its aggregates read a row.
    Where { value: Expr, nonempty: bool, kept: Vec<String>, asked: Vec<(String, Asked)> },
}

/// One key of an object.
#[derive(Debug, Clone, PartialEq)]
pub struct Key {
    pub name: String,
    pub value: Json,
    /// A NULL value leaves the key out rather than writing `null`.
    pub absent_on_null: bool,
    /// The key may be absent whatever its value, as from the empty object `isnull(…, '{}')` gives.
    pub absent: bool,
}

/// A statement's JSON: per item of its select list, its shape where it builds one, and the probes
/// that type their values.
#[derive(Debug, Default)]
pub struct Plan {
    pub columns: Vec<Option<Json>>,
    /// Per item, how many result columns it is: one, or `None` for a `*`, which is as many as it
    /// expands to. [`crate::analysis::places`] puts each item's shape in the column it is.
    pub widths: Vec<Option<usize>>,
    pub probes: Vec<String>,
}

/// The rows visible to a SELECT's expressions and correlated subqueries.
#[derive(Clone)]
struct Scope {
    from: String,
    names: Vec<String>,
    sets: bool,
}

#[derive(Clone)]
struct Level {
    scope: Scope,
    group_by: String,
    /// Whether each group holds an input row, as a plain one does. A total may have none.
    holds_row: bool,
    /// The result expressions share a probe, but for those that may aggregate an outer query's rows, which
    /// makes that query one total: they share another. An aggregate's inputs share an ungrouped one.
    probe: Option<usize>,
    totals: Option<usize>,
    inputs: Option<usize>,
    /// The levels around this one, nearest last, whose names a correlated value may read.
    outer: Vec<Scope>,
    /// The columns the WHERE keeps no NULL of, as it writes them, in the rows the SELECT returns, and in the
    /// ones it reads of its own FROM.
    kept: HashSet<String>,
    kept_rows: HashSet<String>,
}

impl Level {
    /// Whether the aggregates `e` calls read a row, as each group of this level holds one, and none may be an
    /// outer query's.
    fn reads_row(&self, e: &Expr) -> bool {
        self.holds_row && (self.outer.is_empty() || !calls_theirs(e, &self.scope.names))
    }

    fn nested(&self, select: &sqlparser::ast::Select) -> Level {
        let mut outer = self.outer.clone();
        outer.push(self.scope.clone());
        level(select, outer)
    }
}

struct Builder<'a> {
    /// Per probe: its level and its value expressions.
    probes: Vec<(Level, Vec<Expr>)>,
    /// Whose each subquery's aggregates are, which says whether it returns one row.
    levels: &'a Levels<'a>,
}

/// Reads the JSON a statement's result columns build, `levels` placing its subqueries' aggregates.
pub fn plan(statement: &Statement, levels: &Levels) -> Plan {
    let Statement::Query(q) = statement else { return Plan::default() };
    let SetExpr::Select(select) = q.body.as_ref() else { return Plan::default() };
    let widths = select.projection.iter().map(|item| (!matches!(item, SelectItem::Wildcard(_) | SelectItem::QualifiedWildcard(..))).then_some(1)).collect();
    let mut b = Builder { probes: Vec::new(), levels };
    let mut top = level(select, Vec::new());
    let columns: Vec<Option<Json>> = select.projection.iter().map(|item| item_expr(item).and_then(|e| b.shape(e, &mut top, true))).collect();
    // A probe reads the statement's `with` queries as the statement does.
    let with = q.with.as_ref().map(|w| format!("{w} ")).unwrap_or_default();
    Plan { columns, widths, probes: b.probes.iter().map(|(l, values)| format!("{with}{}", probe_sql(l, values))).collect() }
}

fn item_expr(item: &SelectItem) -> Option<&Expr> {
    match item {
        SelectItem::UnnamedExpr(e) | SelectItem::ExprWithAlias { expr: e, .. } => Some(e),
        _ => None,
    }
}

/// A `SELECT`'s scope, from its `FROM` and `GROUP BY`.
fn level(select: &sqlparser::ast::Select, outer: Vec<Scope>) -> Level {
    let (from, group_by) = (&select.from, &select.group_by);
    let nested = !outer.is_empty();
    let (grouping, holds_row) = crate::nulls::groups_at(select, nested);
    let sets = grouping == crate::grouping::Grouping::Sets;
    let names = crate::levels::names(from);
    let kept_rows = crate::nulls::kept(select).into_iter().filter(|column| crate::nulls::is_own(column, &names, nested)).map(Expr::to_string).collect();
    let group_by = match group_by {
        GroupByExpr::Expressions(e, m) if e.is_empty() && m.is_empty() => String::new(),
        g => format!(" {g}"),
    };
    let from = from.iter().map(TableWithJoins::to_string).collect::<Vec<_>>().join(", ");
    Level { scope: Scope { from, names, sets }, group_by, outer, holds_row, probe: None, totals: None, inputs: None, kept: crate::nulls::filtered_by(select, nested), kept_rows }
}

/// Whether an expression calls an aggregate that is not certain to be of the query whose FROM gives `names`
/// ([`crate::levels::qualified_by`]): it may group the rows of a query around that one.
pub(crate) fn calls_theirs(expr: &Expr, names: &[String]) -> bool {
    let calls = sqlparser::ast::visit_expressions(expr, |e| match e {
        Expr::Function(f) if crate::grouping::aggregate(f) && !crate::levels::qualified_by(f, names) => std::ops::ControlFlow::Break(()),
        _ => std::ops::ControlFlow::Continue(()),
    });
    calls.is_break()
}

/// Ask SQL Server to bind each name in its own scope. An outer column need not be
/// qualified, and can be read in the FROM itself, as in `(values (u.cost)) t(v)`.
/// APPLY exposes the enclosing rows without flattening their names into the inner FROM.
fn probe_sql(l: &Level, values: &[Expr]) -> String {
    let own = if l.scope.from.is_empty() { String::new() } else { format!(" FROM {}{}", l.scope.from, l.group_by) };
    let outer = l.outer.iter().rev().filter(|s| !s.from.is_empty());
    // SQL Server refuses an aggregate on the right of APPLY that groups the left's rows (4101). A value that
    // may call one is a scalar subquery of its own, which the server says may be NULL whatever it holds.
    let mut scopes = outer.clone();
    if let Some(first) = scopes.next_back().filter(|_| values.iter().any(|e| calls_theirs(e, &l.scope.names))) {
        let scalar = |e: &Expr| scopes.clone().fold(format!("(SELECT {e}{own})"), |sql, scope| format!("(SELECT {sql} FROM {})", scope.from));
        let items = values.iter().map(scalar).collect::<Vec<_>>().join(", ");
        return format!("SELECT {items} FROM {}", first.from);
    }
    let items = values.iter().enumerate().map(|(i, e)| format!("{e} AS [v{i}]")).collect::<Vec<_>>().join(", ");
    let mut sql = format!("SELECT {items}{own}");
    for Scope { from, names, .. } in outer {
        let mut alias = String::from("__reylo");
        while names.iter().any(|name| name.eq_ignore_ascii_case(&alias)) {
            alias.push('_');
        }
        sql = format!("SELECT [{alias}].* FROM {from} CROSS APPLY ({sql}) AS [{alias}]");
    }
    sql
}

impl Builder<'_> {
    /// Adds `e` to `level`'s probe, which this call makes where the level has none yet.
    fn ask(&mut self, e: &Expr, level: &mut Level) -> Asked {
        let theirs = level.outer.iter().any(|s| !s.from.is_empty()) && calls_theirs(e, &level.scope.names);
        let probe = (if theirs { level.totals } else { level.probe }).unwrap_or_else(|| {
            self.probes.push((level.clone(), Vec::new()));
            self.probes.len() - 1
        });
        *(if theirs { &mut level.totals } else { &mut level.probe }) = Some(probe);
        let values = &mut self.probes[probe].1;
        let index = values.iter().position(|value| value == e).unwrap_or(values.len());
        if index == values.len() {
            values.push(e.clone());
        }
        Asked { probe, index }
    }

    /// The SQL value `e` is, in `level`'s rows.
    fn value(&mut self, e: &Expr, level: &mut Level) -> Json {
        if matches!(e, Expr::Value(v) if v.value == Value::Null) {
            return Json::Null;
        }
        let at = self.ask(e, level);
        let mut passed = Vec::new();
        passed_on(e, false, &mut passed);
        // A column that a GROUP BY's own expression reads is one of the rows it groups alone.
        let columns = passed.into_iter().map(|column| if column == e { at } else if level.group_by.is_empty() { self.ask(column, level) } else { self.of_rows(level, |b, rows| b.ask(column, rows)) }).collect();
        let proof = self.proof(e, level);
        // Outer scopes expose their input rows, where a grouping set can supply a NULL in place of a
        // column of those rows, so, as in nulls::plan, don't narrow by that probe.
        Json::Value { at, columns, nullable: level.outer.iter().any(|s| s.sets) && proof != Some(Proof::Never), proof }
    }

    /// What may say `e` is never NULL ([`Proof`]), each column the rules need beside the WHERE's asked of the
    /// rows they read: none where no answer would have them say it, and for a column alone, whose own probe
    /// does.
    fn proof(&mut self, e: &Expr, level: &mut Level) -> Option<Proof> {
        // Grouping sets, this query's or one's around it, null a column whatever its rows hold.
        let sets = level.scope.sets || level.outer.iter().any(|s| s.sets);
        let nonempty = level.reads_row(e);
        if crate::nulls::never_null_by(e, nonempty, self.levels, &mut |column| !sets && level.kept.contains(&column.to_string())) {
            return Some(Proof::Never);
        }
        let (mut kept, mut needed) = (Vec::new(), Vec::new());
        let proves = !sets && crate::nulls::never_null_by(e, nonempty, self.levels, &mut |column| {
            let text = column.to_string();
            if level.kept.contains(&text) {
                kept.push(text);
            } else if matches!(column, Expr::Identifier(name) if crate::reads::variable(name)) {
                // The server says of any that it may be NULL.
                return false;
            } else if !needed.contains(column) {
                needed.push(column.clone());
            }
            true
        });
        if !proves || needed.first() == Some(e) {
            return None;
        }
        let grouped = !level.group_by.is_empty() || crate::grouping::calls_aggregate(e);
        let asked = needed.into_iter().map(|column| (column.to_string(), if grouped { self.of_rows(level, |b, rows| b.ask(&column, rows)) } else { self.ask(&column, level) })).collect();
        Some(Proof::Where { value: e.clone(), nonempty, kept, asked })
    }

    /// The JSON `e` builds, read at `level`; at the top, `None` where it builds none, or none a
    /// parse could read. Inside a document (`top` false), SQL Server writes as JSON a `for json`
    /// subquery, `json_query(…)`, `json_object`, `json_array` and `isnull` of one of them, which
    /// keeps its first argument's type, and every other expression as a value; a
    /// `without_array_wrapper` subquery's result is text there, written as a string.
    fn shape(&mut self, e: &Expr, level: &mut Level, top: bool) -> Option<Json> {
        match e {
            Expr::Nested(inner) => self.shape(inner, level, top),
            Expr::Subquery(q) if is_for_json(q) => {
                if !top && unwrapped(q) {
                    return Some(Json::Text { nullable: true });
                }
                match self.for_json(q, level) {
                    Some(s) => Some(s),
                    None if top => None,
                    None => Some(Json::Text { nullable: true }),
                }
            }
            // The subquery preserves its projection's JSON (or text), but a
            // scalar subquery that returns no row supplies NULL.
            Expr::Subquery(q) if q.with.is_none() && q.for_clause.is_none() => {
                let SetExpr::Select(select) = q.body.as_ref() else { return None };
                let [item] = select.projection.as_slice() else { return None };
                let (item, mut nested) = (item_expr(item)?, level.nested(select));
                let mut columns = Vec::new();
                let shape = match self.shape(item, &mut nested, top) {
                    None if !top && passed_on(item, false, &mut columns) => Json::Any { nullable: true },
                    None if !columns.is_empty() => self.value(item, &mut nested),
                    shape => shape?,
                };
                Some(set_nullable_owned(shape, true))
            }
            Expr::Function(f) => {
                let name = crate::nulls::name_of(f);
                let args: Vec<&FunctionArg> = match &f.args {
                    FunctionArguments::List(list) => list.args.iter().collect(),
                    _ => Vec::new(),
                };
                let clauses = match &f.args {
                    FunctionArguments::List(list) => list.clauses.as_slice(),
                    _ => &[],
                };
                match name.as_str() {
                    "json_objectagg" => {
                        let [FunctionArg::ExprNamed { arg: FunctionArgExpr::Expr(value), operator: FunctionArgOperator::Colon, .. }] = args.as_slice() else { return None };
                        let absent_on_null = clauses.iter().any(|c| matches!(c, FunctionArgumentClause::JsonNullClause(JsonNullClause::AbsentOnNull)));
                        Some(Json::Record { values: Box::new(self.aggregate_value(value, level)), absent_on_null, nullable: !level.reads_row(e) })
                    }
                    "json_object" => {
                        let absent = clauses.iter().any(|c| matches!(c, FunctionArgumentClause::JsonNullClause(JsonNullClause::AbsentOnNull)));
                        let mut keys = Vec::new();
                        for a in &args {
                            let FunctionArg::ExprNamed { name, arg: FunctionArgExpr::Expr(v), operator: FunctionArgOperator::Colon } = a else { return if top { None } else { Some(Json::Any { nullable: false }) } };
                            let Some(key) = text(name) else { return if top { None } else { Some(Json::Any { nullable: false }) } };
                            let value = self.embedded(v, level);
                            keys.push(Key { name: key, value, absent_on_null: absent, absent: false });
                        }
                        Some(Json::Object { keys, nullable: false, dotted: false })
                    }
                    "json_array" | "json_arrayagg" => {
                        let skips_nulls = !clauses.iter().any(|c| matches!(c, FunctionArgumentClause::JsonNullClause(JsonNullClause::NullOnNull)));
                        if name == "json_arrayagg" {
                            let [item] = args.as_slice() else { return None };
                            let items = Box::new(self.aggregate_value(arg(item)?, level));
                            return Some(Json::Array { items, nullable: !level.reads_row(e), skips_nulls });
                        }
                        let items: Option<Vec<Json>> = args.iter().map(|a| arg(a).map(|v| self.embedded(v, level))).collect();
                        Some(Json::Tuple { items: items?, skips_nulls, nullable: false })
                    }
                    // `json_query(x)` is the document `x` holds; a path picks part of it, which may be
                    // missing or no object or array, so NULL.
                    "json_query" => {
                        let inner = args.first().and_then(|a| arg(a))?;
                        let whole = args.len() == 1 || args.get(1).and_then(|a| arg(a)).and_then(text).is_some_and(|p| p.trim() == "$");
                        match self.shape(inner, level, true) {
                            Some(s) if whole => Some(s),
                            _ => Some(Json::Any { nullable: true }),
                        }
                    }
                    // The document it leaves, whatever it changed, or NULL.
                    "json_modify" if !top => Some(Json::Any { nullable: true }),
                    // `isnull(subquery, '[]')`: the empty document in place of the NULL over no
                    // rows. The empty object has none of the keys. Inside a document `coalesce`'s
                    // result is text, written as a value.
                    "isnull" | "coalesce" if args.len() == 2 && (top || name == "isnull") => {
                        let (first, empty) = (arg(args[0])?, arg(args[1])?);
                        let mut s = self.shape(first, level, top)?;
                        // Of a subquery's value it is a value too, or the document that one is.
                        if let Json::Value { columns, .. } = s {
                            let Json::Value { at, nullable, proof, .. } = self.value(e, level) else { return None };
                            return Some(Json::Value { at, columns, nullable, proof });
                        }
                        // Inside a document ISNULL preserves the first argument's JSON marker.
                        // A constructor that never returns NULL never writes its fallback.
                        if !top && !s.nullable() {
                            return Some(s);
                        }
                        match (&mut s, text(empty).as_deref()) {
                            (Json::Array { .. }, Some("[]")) | (Json::Record { .. }, Some("{}")) => {}
                            (Json::Object { keys, .. }, Some("{}")) => keys.iter_mut().for_each(|k| k.absent = true),
                            (Json::Text { .. }, fallback) => return Some(Json::Text { nullable: fallback.is_none() }),
                            // Another fallback can change the shape. It's still embedded as JSON,
                            // but a top-level result could be arbitrary text, not ours to parse.
                            (_, fallback) if !top => return Some(Json::Any { nullable: fallback.is_none() }),
                            _ => return None,
                        }
                        set_nullable(&mut s, false);
                        Some(s)
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// A value inside a document: the JSON it holds, or the SQL value written as JSON.
    fn embedded(&mut self, e: &Expr, level: &mut Level) -> Json {
        match self.shape(e, level, false) {
            Some(shape) => shape,
            None if passed_on(e, false, &mut Vec::new()) => Json::Any { nullable: true },
            None => self.value(e, level),
        }
    }

    /// The value of an aggregate is an input row's, before GROUP BY. Keep it apart even
    /// with no GROUP BY: a probe that also selects an aggregate cannot select its bare columns.
    fn aggregate_value(&mut self, e: &Expr, level: &mut Level) -> Json {
        self.of_rows(level, |b, rows| b.embedded(e, rows))
    }

    /// What `read` reads of `level`'s rows before its GROUP BY, in a probe of theirs.
    fn of_rows<T>(&mut self, level: &mut Level, read: impl FnOnce(&mut Self, &mut Level) -> T) -> T {
        let mut rows = Level { probe: level.inputs, totals: None, kept: level.kept_rows.clone(), ..level.clone() };
        rows.group_by.clear();
        rows.scope.sets = false;
        let value = read(self, &mut rows);
        level.inputs = rows.probe;
        value
    }

    /// A scalar subquery that ends in `for json`; `None` where what it writes may be no JSON
    /// document, as `without_array_wrapper` over several rows writes objects one after another.
    fn for_json(&mut self, q: &Query, around: &Level) -> Option<Json> {
        let Some(ForClause::Json { for_json, root, include_null_values, without_array_wrapper }) = &q.for_clause else { return Some(Json::Any { nullable: true }) };
        if *without_array_wrapper && !one_row(q, self.levels) {
            return None;
        }
        let SetExpr::Select(select) = q.body.as_ref() else { return Some(Json::Any { nullable: true }) };
        let mut level = around.nested(select);
        let names: Option<Vec<(Vec<String>, &Expr)>> = select
            .projection
            .iter()
            .map(|item| match item {
                SelectItem::ExprWithAlias { expr, alias } => Some((alias.value.split('.').map(String::from).collect(), expr)),
                SelectItem::UnnamedExpr(e @ Expr::Identifier(i)) => Some((vec![i.value.clone()], e)),
                SelectItem::UnnamedExpr(e @ Expr::CompoundIdentifier(parts)) => Some((vec![parts.last()?.value.clone()], e)),
                _ => None,
            })
            .collect();
        let Some(names) = names else { return Some(Json::Any { nullable: true }) };
        // AUTO nests each joined table's rows in an array of its own, and writes a dotted name as it is.
        if matches!(for_json, ForJson::Auto) && (select.from.len() != 1 || !select.from[0].joins.is_empty() || names.iter().any(|(path, _)| path.len() > 1)) {
            return Some(Json::Any { nullable: true });
        }
        let mut keys: Vec<Key> = Vec::new();
        for (path, e) in names {
            let value = self.embedded(e, &mut level);
            insert(&mut keys, &path, value, !*include_null_values);
        }
        let row = Json::Object { keys, nullable: false, dotted: false };
        let whole = if *without_array_wrapper { set_nullable_owned(row, true) } else { Json::Array { items: Box::new(row), nullable: true, skips_nulls: false } };
        Some(match root {
            Some(r) => Json::Object { keys: vec![Key { name: r.clone(), value: whole, absent_on_null: false, absent: false }], nullable: true, dotted: false },
            None => whole,
        })
    }
}

/// Puts `value` at `path` among `keys`, a dotted name's parts nesting it in objects by those names.
fn insert(keys: &mut Vec<Key>, path: &[String], value: Json, absent_on_null: bool) {
    let Some((first, rest)) = path.split_first() else { return };
    if rest.is_empty() {
        keys.push(Key { name: first.clone(), value, absent_on_null, absent: false });
        return;
    }
    if !keys.iter().any(|k| &k.name == first && matches!(k.value, Json::Object { dotted: true, .. })) {
        keys.push(Key { name: first.clone(), value: Json::Object { keys: Vec::new(), nullable: false, dotted: true }, absent_on_null, absent: false });
    }
    if let Some(Key { value: Json::Object { keys: inner, .. }, .. }) = keys.iter_mut().rev().find(|k| &k.name == first) {
        insert(inner, rest, value, absent_on_null);
    }
}

/// Whether a value may be a document one of the expressions in it builds, which it passes on: as JSON
/// or as its text, by the document's type and by what reads it. `columns` gains each column it passes on,
/// which may be a document too. The functions named give an argument back, and every other makes new text.
/// What `chosen` one of several (a CASE, `iif`, `choose`, `coalesce`) is the text of an `nvarchar(max)`
/// document, as every one is but `json_query`'s of shorter text.
fn passed_on<'e>(e: &'e Expr, chosen: bool, columns: &mut Vec<&'e Expr>) -> bool {
    let mut any = |inner: &mut dyn Iterator<Item = &'e Expr>, chosen: bool| inner.fold(false, |found, e| passed_on(e, chosen, columns) || found);
    match e {
        Expr::Nested(inner) | Expr::Cast { expr: inner, .. } | Expr::Convert { expr: inner, .. } | Expr::Collate { expr: inner, .. } => any(&mut std::iter::once(inner.as_ref()), chosen),
        Expr::Case { conditions, else_result, .. } => any(&mut conditions.iter().map(|c| &c.result).chain(else_result.as_deref()), true),
        Expr::Subquery(q) => is_for_json(q) && !unwrapped(q) && !chosen,
        Expr::Function(f) => {
            let FunctionArguments::List(list) = &f.args else { return false };
            let mut args = list.args.iter().filter_map(arg);
            match crate::nulls::name_of(f).as_str() {
                "json_query" => true,
                "json_modify" | "json_object" | "json_array" | "json_objectagg" | "json_arrayagg" => !chosen,
                "isnull" | "nullif" | "first_value" | "last_value" | "lag" | "lead" => any(&mut args.take(1), chosen),
                "greatest" | "least" => any(&mut args, chosen),
                "coalesce" => any(&mut args, true),
                "iif" | "choose" => any(&mut args.skip(1), true),
                _ => false,
            }
        }
        Expr::Identifier(name) => {
            columns.extend((!crate::reads::variable(name)).then_some(e));
            false
        }
        Expr::CompoundIdentifier(_) => {
            columns.push(e);
            false
        }
        _ => false,
    }
}

/// Whether a column may be a document: text of a document's type which the server traces to no table's
/// column but a computed one.
fn may_be_json(c: &Described1) -> bool {
    !c.stored && document_text(c)
}

/// Whether a column is of a document's type, `nvarchar(max)` or `nvarchar(4000)`: what is cast to any other
/// is text.
fn document_text(c: &Described1) -> bool {
    matches!(c.ty.max_length, -1 | 8000) && c.ty.name.starts_with("nvarchar")
}

fn is_for_json(q: &Query) -> bool {
    matches!(q.for_clause, Some(ForClause::Json { .. }))
}

/// Whether a `for json` subquery writes its rows without the array around them, which SQL Server
/// does not hold to be JSON.
fn unwrapped(q: &Query) -> bool {
    matches!(q.for_clause, Some(ForClause::Json { without_array_wrapper: true, .. }))
}

/// Whether a subquery returns at most one row on its face ([`crate::cardinality::on_face`]).
fn one_row(q: &Query, levels: &Levels) -> bool {
    let SetExpr::Select(s) = q.body.as_ref() else { return false };
    crate::cardinality::on_face(q, s, levels) != reylo_engine_core::types::Cardinality::Many
}

/// An argument written as an expression, as the statement holds it: a subquery among them is the
/// statement's own, whose place [`crate::levels`] finds it by.
fn arg(a: &FunctionArg) -> Option<&Expr> {
    match a {
        FunctionArg::Unnamed(FunctionArgExpr::Expr(e)) => Some(e),
        _ => None,
    }
}

/// A string literal's text, as a key or an empty document is written.
fn text(e: &Expr) -> Option<String> {
    match e {
        Expr::Value(v) => match &v.value {
            Value::SingleQuotedString(s) | Value::NationalStringLiteral(s) => Some(s.clone()),
            _ => None,
        },
        _ => None,
    }
}

fn set_nullable(s: &mut Json, to: bool) {
    match s {
        Json::Object { nullable, .. } | Json::Record { nullable, .. } | Json::Tuple { nullable, .. } | Json::Array { nullable, .. } | Json::Any { nullable } | Json::Text { nullable } | Json::Value { nullable, .. } => *nullable = to,
        Json::Null => {}
    }
}

fn set_nullable_owned(mut s: Json, to: bool) -> Json {
    set_nullable(&mut s, to);
    s
}

impl Json {
    /// Whether the whole may be SQL NULL.
    pub fn nullable(&self) -> bool {
        match self {
            Json::Object { nullable, .. } | Json::Record { nullable, .. } | Json::Tuple { nullable, .. } | Json::Array { nullable, .. } | Json::Any { nullable } | Json::Text { nullable } => *nullable,
            Json::Value { .. } | Json::Null => true,
        }
    }
}

/// What a probe says of the values it selects: their columns as the server describes them, none where it
/// refuses the probe, and the values each holds, where they are all known ([`crate::literals`]).
#[derive(Debug, Default)]
pub(crate) struct Probe {
    pub columns: Option<Vec<Described1>>,
    pub values: Vec<crate::literals::Values>,
}

impl Asked {
    /// What the probe says of the value: its column, and the values it holds.
    fn of(self, probes: &[Probe]) -> Option<(&Described1, Option<&[Literal]>)> {
        let probe = probes.get(self.probe)?;
        Some((probe.columns.as_ref()?.get(self.index)?, probe.values.get(self.index).and_then(Option::as_deref)))
    }
}

impl Probe {
    /// The probe of this text, as the server describes it.
    pub(crate) fn of(sql: &str, columns: Option<Vec<Described1>>) -> Probe {
        let statement = crate::batch::parse(sql).filter(|_| columns.is_some()).and_then(|mut statements| statements.pop());
        Probe { columns, values: statement.and_then(|statement| crate::literals::columns(&statement, None, false)).map(|(values, _)| values).unwrap_or_default() }
    }
}

impl Proof {
    /// Whether the rules call the value never NULL, by what the probes say of the columns it reads.
    fn holds(&self, probes: &[Probe], levels: &Levels) -> bool {
        let Proof::Where { value, nonempty, kept, asked } = self else { return true };
        crate::nulls::never_null_by(value, *nonempty, levels, &mut |column| {
            let text = column.to_string();
            kept.contains(&text) || asked.iter().any(|(asked, at)| *asked == text && at.of(probes).is_some_and(|(column, _)| !column.nullable))
        })
    }
}

/// The type of a shape, and whether it may be NULL, its values typed by what the probes say of them, `levels`
/// placing its subqueries' aggregates as its plan did.
pub(crate) fn resolve(shape: &Json, probes: &[Probe], levels: &Levels) -> (Type, bool) {
    match shape {
        Json::Object { keys, nullable, .. } => {
            let fields = keys
                .iter()
                .filter(|k| !never_there(k))
                .map(|k| {
                    let (ty, null) = resolve(&k.value, probes, levels);
                    // A key a NULL leaves out is never `null`.
                    Field { optional: vanishes(k, probes, levels), ..Field::new(k.name.clone(), ty, null && !k.absent_on_null) }
                })
                .collect();
            (Type::structure(fields), *nullable)
        }
        Json::Record { values, absent_on_null, nullable } => {
            if *absent_on_null && **values == Json::Null {
                return (Type::structure(Vec::new()), *nullable);
            }
            let (ty, null) = resolve(values, probes, levels);
            (reylo_engine_core::shape::record(Slot::new(ty, null && !absent_on_null)), *nullable)
        }
        Json::Array { items, nullable, skips_nulls } => {
            if *skips_nulls && **items == Json::Null {
                return (reylo_engine_core::shape::empty_array(), *nullable);
            }
            let (ty, null) = resolve(items, probes, levels);
            (Type::array(Slot::new(ty, null && !skips_nulls)), *nullable)
        }
        Json::Tuple { items, skips_nulls, nullable } => {
            let elements: Vec<(Type, bool)> = items.iter().filter(|i| !(*skips_nulls && **i == Json::Null)).map(|i| resolve(i, probes, levels)).collect();
            if elements.is_empty() && !items.is_empty() {
                return (reylo_engine_core::shape::empty_array(), *nullable);
            }
            // A NULL left out moves every value after it, so where one may be, the array is typed
            // by what any of its values may be.
            if *skips_nulls && elements.iter().any(|(_, null)| *null) {
                let types: Vec<Type> = elements.into_iter().map(|(ty, _)| ty).collect();
                let element = if types.len() == 1 { types.into_iter().next().unwrap() } else { Type::union(types) };
                return (Type::array(Slot::new(element, false)), *nullable);
            }
            let slots = elements.into_iter().map(|(ty, null)| Slot::new(ty, null && !skips_nulls)).collect();
            (Kind::Tuple(TupleType { elements: slots, optional_elements: Vec::new(), rest: None }).into(), *nullable)
        }
        Json::Value { at, columns, .. } if at.of(probes).is_some_and(|(value, _)| document_text(value)) && columns.iter().any(|at| at.of(probes).is_some_and(|(column, _)| may_be_json(column))) => (Type::json(), true),
        Json::Value { at, nullable, proof, .. } => match at.of(probes) {
            Some((c, values)) => {
                let ty = crate::types::of(&c.ty);
                (values.and_then(|values| narrow_inside(&ty, values)).unwrap_or(ty), *nullable || (c.nullable && !proof.as_ref().is_some_and(|proof| proof.holds(probes, levels))))
            }
            None => (Type::unknown(), true),
        },
        Json::Null => (Type::null(), true),
        Json::Any { nullable } => (Type::json(), *nullable),
        Json::Text { nullable } => (Type::string(), *nullable),
    }
}

/// Whether a key may be absent: one that may be whatever its value, one a NULL value leaves out,
/// and an object a dotted name makes whose every key may be, at any depth.
fn vanishes(k: &Key, probes: &[Probe], levels: &Levels) -> bool {
    k.absent || (k.absent_on_null && resolve(&k.value, probes, levels).1) || matches!(&k.value, Json::Object { keys, dotted: true, .. } if !keys.is_empty() && keys.iter().all(|inner| vanishes(inner, probes, levels)))
}

/// Whether a key is never there: one whose NULL value leaves it out, and an object a dotted name
/// makes of such keys alone.
fn never_there(k: &Key) -> bool {
    k.absent_on_null && match &k.value {
        Json::Null => true,
        Json::Object { keys, dotted: true, .. } => !keys.is_empty() && keys.iter().all(never_there),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlparser::dialect::MsSqlDialect;
    use sqlparser::parser::Parser;

    fn planned(sql: &str) -> Plan {
        plan(&Parser::parse_sql(&MsSqlDialect {}, sql).unwrap().pop().unwrap(), &Levels::text())
    }

    #[test]
    fn array_aggregates_read_the_rows_before_grouping() {
        let p = planned("select json_object('n': count(*)) as summary, json_arrayagg(price order by id) as prices, json_arrayagg(title null on null returning json) as titles from items group by tag");
        assert_eq!(p.probes, ["SELECT count(*) AS [v0] FROM items GROUP BY tag", "SELECT price AS [v0], title AS [v1] FROM items"]);
        assert_eq!(resolve(p.columns[1].as_ref().unwrap(), &[], &Levels::text()).0, Type::array(Slot::new(Type::unknown(), false)));
        assert_eq!(resolve(p.columns[2].as_ref().unwrap(), &[], &Levels::text()).0, Type::array(Slot::new(Type::unknown(), true)));
        assert_eq!(planned("select dbo.json_arrayagg(price) from items").columns, [None]);
        let p = planned("select user_id, json_objectagg(title : score) as by_title, json_arrayagg(id order by id) as ids, json_object('n': count(*)) as summary from posts group by user_id");
        assert_eq!(p.probes, ["SELECT score AS [v0], id AS [v1] FROM posts", "SELECT count(*) AS [v0] FROM posts GROUP BY user_id"]);
    }

    #[test]
    fn a_text_the_server_traces_to_no_table_may_be_a_document() {
        let text = |max_length: i64, stored: bool| Described1 { name: String::new(), nullable: false, ty: crate::types::Described { name: "nvarchar".into(), max_length, precision: 0, scale: 0, code_page: 0 }, stored };
        let typed = |sql: &str, columns: Vec<Described1>| {
            let p = planned(sql);
            let Some(Json::Object { keys, .. }) = &p.columns[0] else { panic!("{p:?}") };
            (p.probes.clone(), resolve(&keys[0].value, &[Probe { columns: Some(columns), values: Vec::new() }], &Levels::text()).0.short())
        };
        let doc = "select json_object('v': y.doc) as d from y";
        assert_eq!(typed(doc, vec![text(-1, false)]).1, "json");
        assert_ne!(typed(doc, vec![text(-1, true)]).1, "json");
        assert_ne!(typed(doc, vec![text(200, false)]).1, "json");
        // What passes the column on is asked of beside it, and its own text is no column's.
        let (probes, ty) = typed("select json_object('v': isnull(cast(y.doc as nvarchar(max)), '[]')) as d from y", vec![text(-1, false), text(-1, false)]);
        assert_eq!((probes, ty.as_str()), (vec!["SELECT isnull(CAST(y.doc AS NVARCHAR(MAX)), '[]') AS [v0], y.doc AS [v1] FROM y".to_string()], "json"));
        assert_ne!(typed("select json_object('v': isnull(y.doc, '')) as d from y", vec![text(-1, false), text(-1, true)]).1, "json");
        assert_ne!(typed("select json_object('v': concat(y.doc, '')) as d from y", vec![text(-1, false)]).1, "json");
        assert_eq!(typed(doc, vec![text(8000, false)]).1, "json");
        assert_ne!(typed("select json_object('v': cast(y.doc as nvarchar(200))) as d from y", vec![text(400, false), text(-1, false)]).1, "json");
        assert_eq!(typed("select json_object('v': coalesce(y.a, y.b)) as d from y", vec![text(-1, true), text(-1, true), text(8000, false)]).1, "json");
        // A document something else passes on is JSON or its text, and one a CASE picks its text, but for
        // `json_query`'s.
        assert_eq!(typed("select json_object('v': coalesce(json_query(y.doc), N'[]')) as d from y", Vec::new()).1, "json");
        assert_ne!(typed("select json_object('v': case when y.id > 1 then json_object('a': 1) end) as d from y", vec![text(-1, false)]).1, "json");
        assert_eq!(typed("select json_object('v': cast(json_query(y.doc) as nvarchar(max))) as d from y", Vec::new()).1, "json");
        assert_eq!(typed("select json_object('v': (select z.doc from z where z.id = y.id)) as d from y", vec![text(-1, false)]).1, "json");
    }

    #[test]
    fn a_column_an_expression_passes_on_is_asked_of_the_rows_before_grouping() {
        let p = planned("select (select cast(o.placed_at as date) as day, sum(o.total) as total from orders o group by cast(o.placed_at as date) for json path) as days");
        assert_eq!(p.probes, ["SELECT CAST(o.placed_at AS DATE) AS [v0], sum(o.total) AS [v1] FROM orders o GROUP BY CAST(o.placed_at AS DATE)", "SELECT o.placed_at AS [v0], o.total AS [v1] FROM orders o"]);
        // Every row is one with no GROUP BY.
        let p = planned("select (select isnull(o.region, 'none') as region, o.total from orders o for json path) as orders");
        assert_eq!(p.probes, ["SELECT isnull(o.region, 'none') AS [v0], o.region AS [v1], o.total AS [v2] FROM orders o"]);
    }

    #[test]
    fn a_value_is_never_null_by_the_rules_a_column_is_read_by() {
        let column = |nullable: bool| Described1 { name: String::new(), nullable, ty: crate::types::Described { name: "int".into(), max_length: 4, precision: 10, scale: 0, code_page: 0 }, stored: true };
        // Each key's name, `?` after one that may be missing, the probes answering as the server does: an
        // expression may be NULL, and `id` never is.
        let typed = |sql: &str| {
            let p = planned(sql);
            let probes: Vec<Probe> = p.probes.iter().map(|sql| Probe { columns: Some(sql.split(" AS [v").map(|item| column(!item.ends_with("id"))).collect()), values: Vec::new() }).collect();
            let Some(Json::Array { items, .. }) = &p.columns[0] else { panic!("{p:?}") };
            let Kind::Struct(row) = resolve(items, &probes, &Levels::text()).0.kind else { panic!("{p:?}") };
            (row.fields.iter().map(|f| format!("{}{}", f.name, if f.optional { "?" } else { "" })).collect::<Vec<_>>().join(" "), p.probes.len())
        };
        let ungrouped = "select (select abs(o.id) as a, abs(o.qty) as b, abs(o.note) as c, isnull(o.qty, 0) as d, 1 as e, o.note as f, o.qty as g from orders o where o.note > 1 for json path) as doc";
        assert_eq!(typed(ungrouped), ("a b? c d e f g?".to_string(), 1));
        // A column inside a group's expression is asked of the rows it groups.
        let grouped = "select (select o.region, count(*) as n, sum(o.id) as total, abs(o.id) as a from orders o group by o.region, abs(o.id) for json path) as doc";
        assert_eq!(typed(grouped), ("region? n total a".to_string(), 2));
        // So is an outer query's column, but a total returns its row over none, whatever its WHERE keeps.
        assert_eq!(typed("select (select o.id, count(*) as n, c.id, c.note as b from orders o where o.note = c.note group by o.id for json path) as doc from c").0, "id n id b");
        for total in ["", " having count(*) = 0"] {
            assert_eq!(typed(&format!("select (select c.note as b, count(*) as n from orders o where o.note = c.note{total} for json path) as doc from c")).0, "b? n");
        }
        assert_eq!(typed("select (select o.note as b, (select count(*) from t) as n from orders o where o.note > 1 for json path) as doc from c").0, "b n");
        // A total by an aggregate of its own in a query inside it, or by an outer query's in its HAVING.
        assert_eq!(typed("select (select c.note as b, (select max(o.id) from t) as n from orders o where o.note = c.note for json path) as doc from c").0, "b? n?");
        assert_eq!(typed("select (select sum(o.note) as s, c.note as b from orders o where o.note = c.note having count(c.id) > 0 for json path) as doc from c").0, "s? b?");
        assert_eq!(typed("select (select sum(o.note) as s, c.note as b from orders o where o.note = c.note having count(o.id) > 0 for json path) as doc from c").0, "s b");
        assert_eq!(typed("select (select o.region, count(*) as n from orders o group by o.region for json path) as doc").1, 1);
    }

    #[test]
    fn isnull_of_a_subquery_s_value_is_a_value() {
        let described = |name: &str, max_length: i64, stored: bool| Described1 { name: String::new(), nullable: false, ty: crate::types::Described { name: name.into(), max_length, precision: 10, scale: 2, code_page: 0 }, stored };
        let typed = |column: Described1, whole: Described1| {
            let p = planned("select json_object('v': isnull((select top 1 r.v from r where r.id = y.id), 0)) as d from y");
            let Some(Json::Object { keys, .. }) = &p.columns[0] else { panic!("{p:?}") };
            assert_eq!(p.probes, ["SELECT [__reylo].* FROM y CROSS APPLY (SELECT r.v AS [v0] FROM r) AS [__reylo]", "SELECT isnull((SELECT TOP 1 r.v FROM r WHERE r.id = y.id), 0) AS [v0] FROM y"]);
            resolve(&keys[0].value, &[column, whole].map(|c| Probe { columns: Some(vec![c]), values: Vec::new() }), &Levels::text()).0.short()
        };
        assert_eq!(typed(described("decimal(10,2)", 9, true), described("decimal(10,2)", 9, false)), crate::types::of(&described("decimal(10,2)", 9, true).ty).short());
        assert_eq!(typed(described("nvarchar(max)", -1, false), described("nvarchar(max)", -1, false)), "json");
    }

    #[test]
    fn isnull_keeps_the_embedded_document_not_its_sql_text() {
        let p = planned("select json_arrayagg(isnull(json_array(price), '[]')), json_object('v': isnull(json_arrayagg(id), '[0]')), isnull(json_arrayagg(id), 'text') from items");
        let Some(Json::Array { items, .. }) = &p.columns[0] else { panic!() };
        assert!(matches!(items.as_ref(), Json::Tuple { nullable: false, .. }));
        let Some(Json::Object { keys, .. }) = &p.columns[1] else { panic!() };
        assert_eq!(keys[0].value, Json::Any { nullable: false });
        assert_eq!(p.columns[2], None);
    }

    #[test]
    fn object_aggregates_read_their_values_before_grouping() {
        let p = planned("select json_objectagg(tag : cost) as a, json_objectagg(tag : json_object('v': qty) absent on null) as b, json_object('sum': sum(cost)) as c from amounts group by bucket");
        assert!(matches!(p.columns[0], Some(Json::Record { nullable: false, absent_on_null: false, .. })));
        assert!(matches!(p.columns[1], Some(Json::Record { nullable: false, absent_on_null: true, .. })));
        assert_eq!(p.probes, ["SELECT cost AS [v0], qty AS [v1] FROM amounts", "SELECT sum(cost) AS [v0] FROM amounts GROUP BY bucket"]);
        let p = planned("select json_objectagg(tag : cost) as a, coalesce(json_objectagg(tag : cost), '{}') as b from amounts");
        assert!(p.columns[0].as_ref().unwrap().nullable());
        assert!(!p.columns[1].as_ref().unwrap().nullable());
    }

    #[test]
    fn every_json_subquery_gets_its_own_probe() {
        let list = (0..12).map(|i| format!("(select id from t{i} for json path) as j{i}")).collect::<Vec<_>>();
        let p = planned(&format!("select {}", list.join(", ")));
        assert_eq!(p.probes.len(), 12);
        assert!(p.columns.iter().all(Option::is_some));
    }

    #[test]
    fn reads_for_json_path() {
        let p = planned("select u.id, (select p.id, p.title as [info.title], p.body from posts p where p.user_id = u.id order by p.id for json path) as posts from users u");
        assert_eq!(p.columns[0], None);
        let Some(Json::Array { items, nullable: true, .. }) = &p.columns[1] else { panic!("{:?}", p.columns[1]) };
        let Json::Object { keys, .. } = items.as_ref() else { panic!() };
        assert_eq!(keys.iter().map(|k| k.name.as_str()).collect::<Vec<_>>(), ["id", "info", "body"]);
        assert!(keys.iter().all(|k| k.absent_on_null));
        let Json::Object { keys: info, .. } = &keys[1].value else { panic!() };
        assert_eq!(info[0].name, "title");
        assert_eq!(p.probes, ["SELECT [__reylo].* FROM users u CROSS APPLY (SELECT p.id AS [v0], p.title AS [v1], p.body AS [v2] FROM posts p) AS [__reylo]"]);
    }

    #[test]
    fn reads_the_options_and_the_constructors() {
        let p = planned("select isnull((select id from t for json path, include_null_values), '[]') as a, (select top 1 id from t for json path, without_array_wrapper) as o, (select id from t for json path, root('rows')) as r, json_object('id': 1, 'n': @p_1 absent on null) as j, json_array(1, 2) as x, (select id from t for json path, without_array_wrapper) as many from t");
        let Some(Json::Array { items, nullable: false, .. }) = &p.columns[0] else { panic!("{:?}", p.columns[0]) };
        let Json::Object { keys, .. } = items.as_ref() else { panic!() };
        assert!(!keys[0].absent_on_null);
        assert!(matches!(&p.columns[1], Some(Json::Object { nullable: true, .. })));
        assert!(matches!(&p.columns[2], Some(Json::Object { keys, nullable: true, .. }) if keys[0].name == "rows"));
        assert!(matches!(&p.columns[3], Some(Json::Object { keys, nullable: false, .. }) if keys.len() == 2 && keys[1].absent_on_null));
        assert!(matches!(&p.columns[4], Some(Json::Tuple { skips_nulls: true, .. })));
        // Several objects with no array around them are no JSON document: the column stays text.
        assert_eq!(p.columns[5], None);
        // A `*` is the columns the other items leave, so the item after it keeps its shape.
        let starred = planned("select *, (select id from t for json path) as j from t");
        assert_eq!(starred.widths, [None, Some(1)]);
        assert!(matches!(starred.columns.as_slice(), [None, Some(Json::Array { .. })]));
    }

    #[test]
    fn a_written_null_is_null_or_left_out() {
        let typed = |sql: &str| {
            let p = planned(&format!("select {sql} as doc from t"));
            assert!(p.probes.iter().all(|probe| !probe.contains("NULL")), "{:?}", p.probes);
            let (ty, nullable) = resolve(p.columns[0].as_ref().unwrap(), &[], &Levels::text());
            ty.check().unwrap();
            assert!(!nullable || sql.starts_with('('), "{sql}");
            ty.short()
        };
        assert_eq!(typed("json_object('a': null)"), "{ a: null? }");
        assert_eq!(typed("json_object('a': null absent on null)"), "{  }");
        assert_eq!(typed("json_array(null, null null on null)"), "(null?, null?)");
        assert_eq!(typed("json_array(null)"), "never[]");
        assert_eq!(typed("(select null as a, null as [b.c], json_object('e': null) as [d.e], null as [d.f] from t for json path)"), "({ d: { e: { e: null? } } })[]");
        assert_eq!(typed("(select null as a, null as [b.c] from t for json path, include_null_values)"), "({ a: null?, b: { c: null? } })[]");
    }

    #[test]
    fn reads_what_sql_server_writes_inside_a_document() {
        let p = planned("select (select u.id, (select top 1 p.title from posts p for json path, without_array_wrapper) as first, json_query((select top 1 p.title from posts p for json path, without_array_wrapper)) as promoted, isnull((select p.id from posts p for json path), '[]') as wrapped, isnull((select top 1 p.id from posts p for json path, without_array_wrapper), '{}') as unwrapped from users u for json path) as doc, json_query(json_object('child': json_object('id': 1)), '$.child') as child, json_query(json_object('id': 1), '$') as whole, isnull((select top 1 id from t for json path, without_array_wrapper), '{}') as fallback from t");
        let Some(Json::Array { items, .. }) = &p.columns[0] else { panic!("{:?}", p.columns[0]) };
        let Json::Object { keys, .. } = items.as_ref() else { panic!() };
        // Unwrapped, it is text; through json_query, the object; through isnull, the array.
        assert!(matches!(keys[1].value, Json::Text { nullable: true }));
        assert!(matches!(keys[2].value, Json::Object { nullable: true, .. }));
        assert!(matches!(keys[3].value, Json::Array { nullable: false, .. }));
        // isnull of an unwrapped subquery stays text there, never NULL.
        assert!(matches!(keys[4].value, Json::Text { nullable: false }));
        // A path picks part of the document, which may be missing.
        assert!(matches!(p.columns[1], Some(Json::Any { nullable: true })));
        assert!(matches!(p.columns[2], Some(Json::Object { nullable: false, .. })));
        // The empty object has none of the keys.
        assert!(matches!(&p.columns[3], Some(Json::Object { keys, nullable: false, .. }) if keys.iter().all(|k| k.absent)));
    }

    #[test]
    fn an_aggregate_of_the_query_around_returns_no_one_object() {
        // The server refusing the subquery's aggregates in its WHERE as `refuses` says.
        let unwrapped = |sql: &str, refuses: bool| {
            let statement = Parser::parse_sql(&MsSqlDialect {}, &format!("select ({sql} for json path, without_array_wrapper) as doc from users u")).unwrap().pop().unwrap();
            let levels = Levels::new(Some(&statement), |_| Some(refuses));
            plan(&statement, &levels).columns.pop().unwrap()
        };
        // Its own aggregates: one row, one object, whatever the server says.
        assert!(matches!(unwrapped("select count(*) as n, max(p.at) as last from posts p where p.user_id = u.id", false), Some(Json::Object { .. })));
        // The query around's: a row per post, an object each, no one document.
        assert_eq!(unwrapped("select count(u.id) as n from posts p where p.user_id = u.id", false), None);
        // A bare column only the server places: in the subquery's FROM, or not.
        let sum = "select sum(score) as total from posts where user_id = u.id";
        assert!(matches!(unwrapped(sum, true), Some(Json::Object { .. })));
        assert_eq!(unwrapped(sum, false), None);
        // The subquery inside `isnull` and `json_query` is the one the server is asked of.
        for sql in ["select isnull((select sum(score) as total from posts where user_id = u.id for json path, without_array_wrapper), '{}') as doc from users u", "select json_query((select sum(score) as total from posts where user_id = u.id for json path, without_array_wrapper)) as doc from users u"] {
            let statement = Parser::parse_sql(&MsSqlDialect {}, sql).unwrap().pop().unwrap();
            let asked = std::cell::Cell::new(0);
            let levels = Levels::new(Some(&statement), |_| {
                asked.set(asked.get() + 1);
                Some(true)
            });
            assert!(matches!(plan(&statement, &levels).columns.as_slice(), [Some(Json::Object { .. })]), "{sql}");
            assert_eq!(asked.get(), 1, "{sql}");
        }
    }

    #[test]
    fn reads_with_queries_in_a_probe() {
        let p = planned("with recent as (select top 5 id, title from posts) select isnull((select r.id, r.title from recent r for json path), '[]') as recent_posts");
        assert_eq!(p.probes, ["WITH recent AS (SELECT TOP 5 id, title FROM posts) SELECT r.id AS [v0], r.title AS [v1] FROM recent r"]);
    }

    #[test]
    fn reads_a_correlated_value_over_the_rows_around_it() {
        let p = planned("select u.id, (select p.id, u.name as author from posts p where p.user_id = u.id for json path) as posts from users u");
        assert_eq!(p.probes, ["SELECT [__reylo].* FROM users u CROSS APPLY (SELECT p.id AS [v0], u.name AS [v1] FROM posts p) AS [__reylo]"]);
        let p = planned("select (select json_objectagg('cost':cost)) as costs from amounts __reylo");
        assert_eq!(p.probes, ["SELECT [__reylo_].* FROM amounts __reylo CROSS APPLY (SELECT cost AS [v0]) AS [__reylo_]"]);
        let p = planned("select (select sum(amount) as s, max(c.id) as m from orders o for json path) as doc from customers c");
        assert_eq!(p.probes, ["SELECT (SELECT sum(amount) FROM orders o), (SELECT max(c.id) FROM orders o) FROM customers c"]);
        // One surely the subquery's own stands beside its columns, whose NULLs the server then says, and one
        // that may be the outer query's is asked apart.
        let p = planned("select (select o.status, count(*) as n, sum(amount) as s, max(o.id) as m from orders o where o.customer_id = c.id group by o.status for json path) as doc from customers c");
        assert_eq!(p.probes[..2], ["SELECT [__reylo].* FROM customers c CROSS APPLY (SELECT o.status AS [v0], count(*) AS [v1], max(o.id) AS [v2] FROM orders o GROUP BY o.status) AS [__reylo]", "SELECT (SELECT sum(amount) FROM orders o GROUP BY o.status) FROM customers c"]);
    }
}
