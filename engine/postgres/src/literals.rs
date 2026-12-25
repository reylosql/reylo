//! The values a statement's result columns hold: for each column, the literals every value of it is
//! one of, NULL aside, where they are all known. An expression's are those of what it picks a value
//! from, never one it computes:
//!
//! - A constant the statement writes is itself (spec/README.md rule 2). It is a value the parser reads
//!   in full ([`reylo_engine_core::literal::Literal`]): a string with no backslash in it, which
//!   `standard_conforming_strings = off` would read otherwise, a number, `true` and `false`.
//! - A table's column is each value its CHECKs list ([`crate::implied::listed`]), or each label of the enum
//!   it is of, which a cast to `text` writes as it is; and a column of a view, a WITH query or a derived
//!   table is what that query gives it. The WHERE of the query that reads it leaves out those it is FALSE
//!   of ([`reylo_engine_core::implied::passing`]), and so does the WHEN of a `case` around it.
//! - A `case`, a `coalesce`, `greatest`, `least`, `nullif`, `min`, `max` and a scalar subquery is one of
//!   the values it picks from, a set operation's column either arm's, a `values` list's each row's, and a
//!   cast to a built-in type without a modifier what it casts, where it keeps that as written.
//!
//! Each goes with its type ([`Known`]), since what stands beside a constant may be what types it: `'01'`
//! beside an integer is 1.
//!
//! The type the server describes the column as narrows to them, or keeps every value where one is no
//! value it holds unchanged ([`reylo_engine_core::literal::narrow`]).

use crate::cardinality::conjuncts_of;
use crate::infer::Trust;
use crate::levels::{items, Columns, Level, Withs};
use crate::pgtypes::oid;
use crate::resolution::{Kind, Operand};
use reylo_engine_core::literal::{any_of, Literal};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use syntax::postgres::protobuf::{self, a_const::Val, node::Node as N, AConst, AExprKind, Node, SelectStmt, SubLinkType};

/// The values an expression is one of, NULL aside, or `None` where it may hold another.
type Values = Option<Vec<Literal>>;

/// What an expression is known to hold.
#[derive(Clone)]
struct Known {
    values: Vec<Literal>,
    /// Its type: none for a string constant or a NULL written with none, which what stands beside it types.
    ty: Option<u32>,
    /// Whether it is a constant or a table's column, or made of those alone by what gives one value
    /// wherever it is computed: Postgres may compute an expression of a subquery again after the WHERE
    /// around it tested it, and a scalar subquery may then find another row.
    stable: bool,
}

impl Known {
    fn of(value: Literal, ty: Option<u32>) -> Known {
        Known { values: vec![value], ty, stable: true }
    }

    /// One of several, where one type reads each as it is.
    fn any(each: impl Iterator<Item = Option<Known>>) -> Option<Known> {
        let mut every = Vec::new();
        let mut of = Known { values: Vec::new(), ty: None, stable: true };
        for known in each {
            let known = known?;
            of.ty = match (of.ty, known.ty) {
                (ty, None) | (None, ty) => ty,
                (Some(a), Some(b)) => Some(common(a, b)?),
            };
            of.stable &= known.stable;
            every.push(Some(known.values));
        }
        of.values = any_of(every)?;
        // A string constant beside a value of another type is read as one of that type.
        let read = of.ty.is_some_and(|ty| !strings(ty)) && of.values.iter().any(|value| matches!(value, Literal::Text(_)));
        (!read).then_some(of)
    }
}

/// Whether a type holds a string as it is written.
fn strings(ty: u32) -> bool {
    matches!(ty, oid::TEXT | oid::VARCHAR)
}

/// The type two others' values are both read as unchanged, of those the values here are of.
fn common(a: u32, b: u32) -> Option<u32> {
    const NUMBERS: &[u32] = &[oid::INT2, oid::INT4, oid::INT8, oid::NUMERIC, oid::FLOAT8];
    let rank = |ty: u32| NUMBERS.iter().position(|number| *number == ty);
    match (rank(a), rank(b)) {
        _ if a == b => Some(a),
        (Some(x), Some(y)) => Some(NUMBERS[x.max(y)]),
        _ if strings(a) && strings(b) => Some(oid::TEXT),
        _ => None,
    }
}

/// What the catalog says that the values rest on.
#[derive(Clone, Copy)]
pub(crate) struct Reads<'c> {
    pub columns: &'c Columns,
    /// Each view's statement, by its name as a statement writes it.
    pub views: &'c HashMap<String, String>,
    /// The relations the statement writes and may return rows of that they do not hold.
    pub written: &'c HashSet<String>,
    pub trust: &'c Trust,
    /// The labels of an enum type, by its oid.
    pub labels: &'c dyn Fn(u32) -> Option<Vec<String>>,
    /// Whether a WHERE leaves out the values it is FALSE of.
    pub tested: bool,
}

/// Each result column's values, in order, and whether a WHERE left one out, where every column's place is
/// known; `None` where the statement returns no rows of its own targets.
pub(crate) fn columns(sql: &str, reads: Reads) -> Option<(Vec<Values>, bool)> {
    let relations = Relations { reads, views: RefCell::default(), tables: RefCell::default(), narrowed: Cell::new(false) };
    relations.columns(sql).map(|columns| (columns.into_iter().map(|known| known.map(|known| known.values)).collect(), relations.narrowed.get()))
}

/// The columns of the relations a statement reads, each relation's read once.
struct Relations<'c> {
    reads: Reads<'c>,
    views: RefCell<HashMap<String, Option<Rc<Vec<Option<Known>>>>>>,
    tables: RefCell<HashMap<String, Rc<Vec<(String, Vec<Literal>)>>>>,
    /// Whether a WHERE left out a value of a column.
    narrowed: Cell<bool>,
}

impl Relations<'_> {
    fn columns(&self, sql: &str) -> Option<Vec<Option<Known>>> {
        let parsed = crate::stack::view(sql).ok()?;
        let [stmt] = parsed.protobuf.stmts.as_slice() else { return None };
        let top = stmt.stmt.as_deref()?.node.as_ref()?;
        let reader = Reader { relations: self, queries: RefCell::default(), known: RefCell::default(), given: RefCell::default() };
        if let N::SelectStmt(s) = top {
            let scope = Rc::new(Scope::default());
            return (0..reader.width(s, &scope)?).map(|at| Some(reader.column(s, &scope, at))).collect();
        }
        let (targets, from, with) = crate::jsonshape::top_context(top)?;
        let scope = Scope::default().with(with, self.reads.columns);
        // A MERGE's RETURNING reads a target row or a source row that has no other, in an order of its own.
        let query = match top {
            N::MergeStmt(_) => Query::over(targets, &[], None, scope, self.reads.columns, Some(top)),
            _ => Query::over(targets, &from, None, scope, self.reads.columns, Some(top)),
        };
        Some(query.columns.as_ref()?.iter().map(|read| reader.read(read, &query)).collect())
    }

    /// The values of each column of the view `relation`, none of them known where it reads itself.
    fn view(&self, relation: &str) -> Option<Rc<Vec<Option<Known>>>> {
        if let Some(known) = self.views.borrow().get(relation) {
            return known.clone();
        }
        self.views.borrow_mut().insert(relation.to_string(), None);
        let read = self.columns(self.reads.views.get(relation)?).map(Rc::new);
        self.views.borrow_mut().insert(relation.to_string(), read.clone());
        read
    }

    /// The values of the column at `position` of the table `relation`, by its CHECKs.
    fn table(&self, relation: &str, position: usize) -> Values {
        let mut tables = self.tables.borrow_mut();
        if !tables.contains_key(relation) {
            tables.insert(relation.to_string(), Rc::new(crate::implied::listed(self.reads.columns, relation, self.reads.trust)));
        }
        let name = self.reads.columns.of(relation)?.get(position)?;
        tables[relation].iter().find(|(column, _)| column == name).map(|(_, values)| values.clone())
    }
}

/// The WITH queries in scope where a query stands, the innermost last, each with how many of them it
/// sees itself.
#[derive(Default)]
struct Scope<'q> {
    withs: Withs,
    queries: Vec<(&'q protobuf::CommonTableExpr, usize)>,
}

impl<'q> Scope<'q> {
    fn with(&self, clause: Option<&'q protobuf::WithClause>, columns: &Columns) -> Rc<Scope<'q>> {
        let mut queries = self.queries.clone();
        let ctes = clause.into_iter().flat_map(|c| &c.ctes).filter_map(|c| match c.node.as_ref() {
            Some(N::CommonTableExpr(c)) => Some(c.as_ref()),
            _ => None,
        });
        queries.extend(ctes.enumerate().map(|(i, cte)| (cte, self.queries.len() + i)));
        // A recursive clause's queries see each other, and themselves.
        let all = queries.len();
        if clause.is_some_and(|c| c.recursive) {
            queries[self.queries.len()..].iter_mut().for_each(|(_, sees)| *sees = all);
        }
        Rc::new(Scope { withs: self.withs.with(clause, columns), queries })
    }

    /// The statement of the WITH query a name reads, and the scope it stands in.
    fn query(&self, name: &str) -> Option<(&'q SelectStmt, Rc<Scope<'q>>)> {
        let (cte, sees) = self.queries.iter().rev().find(|(cte, _)| cte.ctename == name)?;
        let select = cte.ctequery.as_deref().and_then(crate::jsonshape::as_select)?;
        Some((select, Rc::new(Scope { withs: self.withs.first(*sees), queries: self.queries[..*sees].to_vec() })))
    }
}

/// What a result column is: an expression, or, of a `*`, a column of an item of the FROM ([`Level::place_of`]).
enum Read<'q> {
    Of(&'q Node),
    Place(usize, usize),
}

/// One SELECT without a set operation, or a write's RETURNING.
struct Query<'q> {
    scope: Rc<Scope<'q>>,
    level: Level,
    items: Vec<&'q Node>,
    /// Each result column, where the FROM's columns say how many a `*` is.
    columns: Option<Vec<Read<'q>>>,
    /// The tests each row the SELECT returns passed. A write may change the row after its WHERE.
    tests: Vec<&'q Node>,
}

impl<'q> Query<'q> {
    fn over(targets: &'q [Node], from: &'q [Node], filter: Option<&'q Node>, scope: Rc<Scope<'q>>, columns: &Columns, write: Option<&N>) -> Query<'q> {
        let level = Level::with_joins(from, &scope.withs, columns, write, &mut |_, _| {});
        let mut read = Some(Vec::with_capacity(targets.len()));
        for target in targets {
            let value = match target.node.as_ref() {
                Some(N::ResTarget(t)) => t.val.as_deref(),
                _ => None,
            };
            read = read.zip(value).and_then(|(mut read, value)| {
                if crate::infer::spreads(value) {
                    let Some((names, None)) = fields(value).and_then(|fields| Some((fields[..fields.len() - 1].iter().copied().collect::<Option<Vec<_>>>()?, fields[fields.len() - 1]))) else { return None };
                    read.extend(level.star_places(&names)?.into_iter().map(|(item, at)| Read::Place(item, at)));
                } else {
                    read.push(Read::Of(value));
                }
                Some(read)
            });
        }
        Query { scope, level, items: items(from), columns: read, tests: filter.map(conjuncts_of).unwrap_or_default() }
    }

    /// The item of the FROM a column reference reads, and which of its columns.
    fn place(&self, node: &Node) -> Option<(usize, usize)> {
        let names = fields(node)?.into_iter().collect::<Option<Vec<_>>>()?;
        let (column, qualifier) = names.split_last()?;
        self.level.place_of(qualifier, column)
    }
}

/// The parts of a column reference's name, with `None` for a `*`.
fn fields(node: &Node) -> Option<Vec<Option<&str>>> {
    let N::ColumnRef(c) = node.node.as_ref()? else { return None };
    c.fields.iter().map(|f| match f.node.as_ref()? {
        N::String(s) => Some(Some(s.sval.as_str())),
        N::AStar(_) => Some(None),
        _ => None,
    }).collect()
}

/// Reads the values of one statement's expressions.
struct Reader<'q, 'r> {
    relations: &'r Relations<'r>,
    /// Each SELECT read so far, by its address in the tree.
    queries: RefCell<HashMap<*const SelectStmt, Rc<Query<'q>>>>,
    /// Each query's columns read so far, `None` while one is being read, as a recursive query's is where
    /// it reads itself.
    known: RefCell<HashMap<(*const SelectStmt, usize), Option<Known>>>,
    /// What holds in each branch of a `case` the reader stands in, and which query's row it tests.
    given: RefCell<Vec<(*const Query<'q>, Node)>>,
}

impl<'q> Reader<'q, '_> {
    /// How many columns a query returns.
    fn width(&self, s: &'q SelectStmt, scope: &Rc<Scope<'q>>) -> Option<usize> {
        if let Some(left) = s.larg.as_deref() {
            return self.width(left, &self.scope(s, scope));
        }
        match s.values_lists.first() {
            Some(row) => Some(row_of(row)?.len()),
            None => Some(self.query(s, scope).columns.as_ref()?.len()),
        }
    }

    fn scope(&self, s: &'q SelectStmt, scope: &Rc<Scope<'q>>) -> Rc<Scope<'q>> {
        match s.with_clause.as_ref() {
            Some(clause) => scope.with(Some(clause), self.relations.reads.columns),
            None => scope.clone(),
        }
    }

    fn query(&self, s: &'q SelectStmt, scope: &Rc<Scope<'q>>) -> Rc<Query<'q>> {
        if let Some(query) = self.queries.borrow().get(&std::ptr::from_ref(s)) {
            return query.clone();
        }
        let query = Rc::new(Query::over(&s.target_list, &s.from_clause, s.where_clause.as_deref(), self.scope(s, scope), self.relations.reads.columns, None));
        self.queries.borrow_mut().insert(s, query.clone());
        query
    }

    /// What column `at` of a query's result holds. A string of no type is a `text` there.
    fn column(&self, s: &'q SelectStmt, scope: &Rc<Scope<'q>>, at: usize) -> Option<Known> {
        let key = (std::ptr::from_ref(s), at);
        if let Some(known) = self.known.borrow().get(&key) {
            return known.clone();
        }
        self.known.borrow_mut().insert(key, None);
        let known = self.result(s, scope, at).map(|known| Known { ty: known.ty.or((!known.values.is_empty()).then_some(oid::TEXT)), ..known });
        self.known.borrow_mut().insert(key, known.clone());
        known
    }

    fn result(&self, s: &'q SelectStmt, scope: &Rc<Scope<'q>>, at: usize) -> Option<Known> {
        // An INTERSECT and an EXCEPT compare the arms' rows, and may return the right one's writing of an
        // equal value.
        if let (Some(left), Some(right)) = (s.larg.as_deref(), s.rarg.as_deref()) {
            let scope = self.scope(s, scope);
            return Known::any([left, right].into_iter().map(|arm| self.column(arm, &scope, at)));
        }
        let query = self.query(s, scope);
        if s.values_lists.is_empty() {
            return self.read(query.columns.as_ref()?.get(at)?, &query);
        }
        Known::any(s.values_lists.iter().map(|row| self.expr(row_of(row)?.get(at)?, &query)))
    }

    fn read(&self, read: &Read<'q>, query: &Query<'q>) -> Option<Known> {
        match read {
            Read::Of(node) => self.expr(node, query),
            Read::Place(item, at) => self.shown(query, *item, *at),
        }
    }

    /// What a column of an item of the FROM holds in the rows the query's tests leave.
    fn shown(&self, query: &Query<'q>, item: usize, at: usize) -> Option<Known> {
        let Reads { columns, views, written, trust, labels, tested } = self.relations.reads;
        let known = match (query.items.get(item)?.node.as_ref()?, query.level.relation_at(item)) {
            (N::RangeVar(_), Some(relation)) if written.contains(relation) => return None,
            (N::RangeVar(_), Some(relation)) if views.contains_key(relation) => self.relations.view(relation)?.get(at)?.clone()?,
            (N::RangeVar(_), Some(relation)) => {
                let ty = columns.type_at(relation, at)?;
                let values = self.relations.table(relation, at).or_else(|| Some(labels(ty)?.into_iter().map(Literal::Text).collect()))?;
                Known { values, ty: Some(ty), stable: true }
            }
            (N::RangeVar(table), None) => {
                let (select, scope) = query.scope.query(&table.relname)?;
                self.column(select, &scope, at)?
            }
            (N::RangeSubselect(sub), _) => self.column(sub.subquery.as_deref().and_then(crate::jsonshape::as_select)?, &query.scope, at)?,
            _ => return None,
        };
        let Some(ty) = known.ty.filter(|_| tested && known.stable) else { return Some(known) };
        let count = known.values.len();
        let given = self.given.borrow();
        let tests: Vec<&Node> = query.tests.iter().copied().chain(given.iter().filter(|(of, _)| std::ptr::eq(*of, query)).map(|(_, test)| test)).collect();
        let values = crate::implied::passing(known.values, &tests, ty, trust, &|node| query.place(node) == Some((item, at)));
        self.relations.narrowed.set(self.relations.narrowed.get() || values.len() < count);
        Some(Known { values, ..known })
    }

    fn expr(&self, node: &'q Node, query: &Query<'q>) -> Option<Known> {
        let trust = self.relations.reads.trust;
        let any = |args: &'q [Node]| Known::any(args.iter().map(|arg| self.expr(arg, query)));
        match node.node.as_ref()? {
            N::AConst(c) if c.isnull => Some(Known { values: Vec::new(), ty: None, stable: true }),
            N::AConst(c) => {
                let value = constant(c)?;
                let ty = match (&value, c.val.as_ref()?) {
                    (Literal::Boolean(_), _) => Some(oid::BOOL),
                    (_, Val::Ival(_)) => Some(oid::INT4),
                    (Literal::Number(n), _) => Some(if n.parse::<i64>().is_ok() { oid::INT8 } else { oid::NUMERIC }),
                    (Literal::Text(_), _) => None,
                };
                Some(Known::of(value, ty))
            }
            N::ColumnRef(_) => {
                let (item, at) = query.place(node)?;
                self.shown(query, item, at)
            }
            N::TypeCast(cast) => {
                let name = cast.type_name.as_ref()?;
                if !name.typmods.is_empty() || !name.array_bounds.is_empty() || name.setof || name.pct_type {
                    return None;
                }
                // Only a type that keeps a constant as written, NULL's too: `null::"char"` makes the
                // type a union's other arms are read as, which cuts `'abc'` to `'a'`.
                let (name, target) = crate::infer::builtin_name(&name.names).and_then(|name| KEEPS.iter().find(|(kept, _)| *kept == name)).copied()?;
                let known = self.expr(cast.arg.as_deref()?, query)?;
                if let Some(ty) = known.ty {
                    // A cast from one type to another that keeps each value, and the built-in one, where a
                    // user may have made another: a double to a `numeric` rounds, `0.30000000000000004` to 0.3.
                    let keeps = match common(ty, target) {
                        Some(_) => ty != oid::FLOAT8 || target == oid::FLOAT8,
                        None => strings(target) && ty >= crate::implied::FIRST_USER_OID,
                    };
                    trust.resolves(Kind::Cast, name, &[Operand::Is(ty)]).filter(|_| keeps)?;
                }
                let values = known.values.into_iter().map(|value| cast_to(name, value)).collect::<Option<_>>()?;
                Some(Known { values, ty: Some(target), stable: known.stable })
            }
            // A comparison under a collation of the database's own may take two strings for one.
            N::CollateClause(c) if trust.deterministic_only || matches!(crate::infer::builtin_name(&c.collname).as_deref(), Some("C" | "POSIX")) => self.expr(c.arg.as_deref()?, query),
            N::CaseExpr(c) => {
                let results = crate::branches::branches(c)?.into_iter().filter_map(|branch| {
                    let value = branch.value?;
                    let around = self.given.borrow().len();
                    self.given.borrow_mut().extend(branch.given.into_iter().map(|test| (std::ptr::from_ref(query), test)));
                    let known = self.expr(value, query);
                    self.given.borrow_mut().truncate(around);
                    Some(known)
                });
                Some(Known { stable: false, ..Known::any(results)? })
            }
            N::CoalesceExpr(c) => any(&c.args),
            N::MinMaxExpr(m) => any(&m.args),
            N::AExpr(e) if e.kind == AExprKind::AexprNullif as i32 => {
                let known = self.expr(e.lexpr.as_deref()?, query)?;
                // What it is compared with types a string of no type, and may convert it.
                let beside = e.rexpr.as_deref()?;
                let typed = |ty: u32| match beside.node.as_ref() {
                    Some(N::AConst(_) | N::ParamRef(_)) => Some(ty),
                    _ => common(ty, query.level.column_type(beside, self.relations.reads.columns).or_else(|| self.expr(beside, query)?.ty)?),
                };
                let stable = known.stable && matches!(beside.node, Some(N::AConst(_) | N::ParamRef(_) | N::ColumnRef(_)));
                (known.values.is_empty() || known.ty.and_then(typed).is_some()).then_some(Known { stable, ..known })
            }
            N::FuncCall(call) => {
                let ([arg], name) = (call.args.as_slice(), crate::infer::builtin_name(&call.funcname)?) else { return None };
                if !matches!(name.as_str(), "min" | "max") {
                    return None;
                }
                // A window reads other rows than the one a `case` around it tested.
                let given = call.over.as_ref().map(|_| self.given.take());
                let known = self.expr(arg, query);
                given.into_iter().for_each(|given| _ = self.given.replace(given));
                let known = known?;
                trust.resolves(Kind::Function, &name, &[Operand::Is(known.ty.unwrap_or(oid::TEXT))])?;
                Some(Known { stable: false, ..known })
            }
            N::SubLink(link) if link.sub_link_type == SubLinkType::ExprSublink as i32 => {
                let known = self.column(link.subselect.as_deref().and_then(crate::jsonshape::as_select)?, &query.scope, 0)?;
                Some(Known { stable: false, ..known })
            }
            _ => None,
        }
    }
}

/// The values of a `values` list's row, where none stands for several, as `(row).*` does for as many
/// as the row has fields, none at all included.
fn row_of(row: &Node) -> Option<&[Node]> {
    let N::List(row) = row.node.as_ref()? else { return None };
    (!row.items.iter().any(crate::infer::spreads)).then_some(&row.items)
}

/// Whether every server reads a string constant as the parser does: one with no backslash in it,
/// which `standard_conforming_strings = off` reads otherwise (`'a\\b'` as `a\b`).
pub(crate) fn as_written(text: &str) -> bool {
    !text.contains('\\')
}

/// The value a constant the parser reads in full is.
pub(crate) fn constant(c: &AConst) -> Option<Literal> {
    Some(match c.val.as_ref()? {
        Val::Ival(i) => Literal::Number(i.ival.to_string()),
        Val::Fval(f) => Literal::Number(f.fval.clone()),
        Val::Boolval(b) => Literal::Boolean(b.boolval),
        Val::Sval(s) if as_written(&s.sval) => Literal::Text(s.sval.clone()),
        _ => return None,
    })
}

/// The built-in types a constant may be cast to and keep its value as written ([`cast_to`]).
const KEEPS: &[(&str, u32)] = &[("text", oid::TEXT), ("varchar", oid::VARCHAR), ("int2", oid::INT2), ("int4", oid::INT4), ("int8", oid::INT8), ("numeric", oid::NUMERIC), ("float8", oid::FLOAT8), ("bool", oid::BOOL)];

/// A constant cast to a built-in type, where the cast keeps the value as written: a string to a
/// string, a whole number written in digits to an integer, and a number to `numeric` or a double.
/// A cast to `real` rounds to fewer digits than a client may read it with, one to an integer
/// rounds a fraction, and one to a string of a number writes the server's text of it.
fn cast_to(target: &str, l: Literal) -> Option<Literal> {
    let plain = |s: &str, fraction: bool| {
        let digits = s.strip_prefix('-').unwrap_or(s);
        let (whole, rest) = digits.split_once('.').map_or((digits, None), |(w, f)| (w, Some(f)));
        !whole.is_empty() && whole.bytes().all(|b| b.is_ascii_digit()) && rest.is_none_or(|f| fraction && !f.is_empty() && f.bytes().all(|b| b.is_ascii_digit()))
    };
    match (target, l) {
        ("text" | "varchar", l @ Literal::Text(_)) => Some(l),
        ("int2" | "int4" | "int8", Literal::Number(n)) if plain(&n, false) => Some(Literal::Number(n)),
        ("int2" | "int4" | "int8", Literal::Text(s)) if plain(&s, false) => Some(Literal::Number(s)),
        ("numeric" | "float8", l @ Literal::Number(_)) => Some(l),
        ("numeric" | "float8", Literal::Text(s)) if plain(&s, true) => Some(Literal::Number(s)),
        ("bool", l @ Literal::Boolean(_)) => Some(l),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn columns(sql: &str) -> Option<Vec<Values>> {
        super::columns(sql, Reads { columns: &Columns::default(), views: &HashMap::new(), written: &HashSet::new(), trust: &Trust::default(), labels: &|_| None, tested: true }).map(|(columns, _)| columns)
    }

    fn shown(sql: &str) -> Vec<Option<Vec<String>>> {
        written(columns(sql).expect("columns"))
    }

    fn written(columns: Vec<Values>) -> Vec<Option<Vec<String>>> {
        columns.into_iter().map(|c| c.map(|ls| ls.into_iter().map(|l| match l {
            Literal::Text(s) => format!("'{s}'"),
            Literal::Number(n) => n,
            Literal::Boolean(b) => b.to_string(),
        }).collect())).collect()
    }

    fn v(values: &[&str]) -> Option<Vec<String>> {
        Some(values.iter().map(|s| s.to_string()).collect())
    }

    #[test]
    fn each_constant_a_statement_writes() {
        assert_eq!(shown("select 'user' as kind, 1 as n, -2.50 as d, true as t, null as z, id from users"), [v(&["'user'"]), v(&["1"]), v(&["-2.50"]), v(&["true"]), v(&[]), None]);
        // Each arm of a union, the left of an intersect or an except, and each row of a values list.
        assert_eq!(shown("select 'user' as kind, id from users union all select 'org', id from orgs"), [v(&["'user'", "'org'"]), None]);
        assert_eq!(shown("select 'a' as k intersect select 'b' except select 'c'"), [v(&["'a'", "'b'", "'c'"])]);
        assert_eq!(shown("select 'a' as k union select k from t"), [None]);
        assert_eq!(shown("values (1, 'a'), (2, null)"), [v(&["1", "2"]), v(&["'a'"])]);
        // A case whose every result is one, and a collation, which keeps the value.
        assert_eq!(shown("select case when x then 'a' when y then 'b' end as k, case when x then 'a' else name end as m from t"), [v(&["'a'", "'b'"]), None]);
        assert_eq!(shown("select 'a' collate \"C\" as k"), [v(&["'a'"])]);
        // RETURNING lists.
        assert_eq!(shown("insert into t (id) values (1) returning id, 'created' as status"), [None, v(&["'created'"])]);
        // A `*` stands for columns the targets do not list.
        assert_eq!(columns("select 'a' as k, * from t"), None);
        assert_eq!(columns("select 'a' as k, (r).* from t"), None);
    }

    #[test]
    fn a_cast_keeps_a_constant_only_as_written() {
        assert_eq!(shown("select 1::int8 as a, '7'::integer as b, 1.5::integer as c, '1.50'::numeric as d, 0.1::double precision as e, 0.1::real as f, 1::text as g"), [v(&["1"]), v(&["7"]), None, v(&["1.50"]), v(&["0.1"]), None, None]);
        // A modifier rounds or cuts it, and a type of the user's or an extension's reads it as its own.
        assert_eq!(shown("select 'abc'::varchar(2) as a, 1.55::numeric(3,1) as b, 'x'::mood as c, 'a'::varchar as d, 'x'::public.text as e"), [None, None, None, v(&["'a'"]), None]);
        // A NULL cast to a type that would change the other arms' values, and a cast of a cast.
        assert_eq!(shown("select 'abc' as v union all select null::\"char\" union all select null::name"), [None]);
        assert_eq!(shown("select 0.30000000000000004::float8::numeric as a, null::text as b"), [None, v(&[])]);
        // A string with a backslash, which the server's settings may read otherwise, and a bit string.
        assert_eq!(shown("select 'a\\b' as a, E'a\\nb' as b, B'101' as c, 'it''s' as d"), [None, v(&["'a\nb'"]), None, v(&["'it's'"])]);
    }
    /// What a statement's columns hold over a catalog of `orgs`, `notes` and a view of both.
    fn held(sql: &str) -> Vec<Option<Vec<String>>> {
        use serde_json::json;
        let columns = Columns::from_rows(&[
            vec![json!("orgs"), json!(["id", "status", "tier", "live", "code"]), json!([23, 25, 1043, 21, 1042]), json!(vec![true; 5]), json!(false), json!([23, 25, 1043, 21, 1042]), json!([
                "status = ANY (ARRAY['draft'::text, 'live'::text])",
                "tier IS NULL OR (tier::text = ANY (ARRAY['free'::character varying, 'paid'::character varying]::text[]))",
                "live = ANY (ARRAY[0, 1])",
                "code = ANY (ARRAY['a'::bpchar, 'b'::bpchar])",
            ])],
            vec![json!("notes"), json!(["id", "org_id", "status", "level"]), json!([23, 23, 25, 16700]), json!(vec![true; 4]), json!(false), json!([23, 23, 25, 16700]), json!(["status = ANY (ARRAY['live'::text, 'gone'::text])"])],
            vec![json!("feed"), json!(["id", "status", "live"]), json!([23, 25, 21]), json!(vec![true; 3]), json!(false), json!([23, 25, 21]), json!([])],
            vec![json!("loop"), json!(["status"]), json!([25]), json!([true]), json!(false), json!([25]), json!([])],
        ]);
        let views = HashMap::from([("feed".to_string(), "SELECT id, status, live FROM orgs WHERE live = 1".to_string()), ("loop".to_string(), "SELECT status FROM loop".to_string())]);
        let trust = Trust::default();
        written(super::columns(sql, Reads { columns: &columns, views: &views, written: &HashSet::from(["ruled".to_string()]), trust: &trust, labels: &|oid| (oid == 16700).then(|| vec!["low".into(), "high".into()]), tested: true }).expect("columns").0)
    }

    #[test]
    fn a_column_holds_what_its_checks_list() {
        let (status, tier, live) = (v(&["'draft'", "'live'"]), v(&["'free'", "'paid'"]), v(&["0", "1"]));
        // A `char` pads what it lists.
        assert_eq!(held("select * from orgs"), [None, status.clone(), tier.clone(), live.clone(), None]);
        assert_eq!(held("select o.live, o.status::text from orgs o"), [live.clone(), status.clone()]);
        assert_eq!(held("select live::text, upper(status), status || 'x' from orgs"), [None, None, None]);
        assert_eq!(held("select level::text, (level::text)::varchar, level::text::int4 from notes where level <> 'low'"), [v(&["'high'"]), v(&["'high'"]), None]);
        // Through a WITH query, a derived table, a view, an alias's column list and a scalar subquery.
        assert_eq!(held("with a as (select * from orgs), b as (select status as s from a) select s from b"), [status.clone()]);
        assert_eq!(held("select x.a, x.b from (select status, live from orgs) x (a, b)"), [status.clone(), live.clone()]);
        assert_eq!(held("select status, live from feed"), [status.clone(), v(&["1"])]);
        assert_eq!(held("select (select status from orgs limit 1) from notes"), [status.clone()]);
        assert_eq!(held("select o.status, n.status from orgs o left join notes n on n.org_id = o.id"), [status.clone(), v(&["'live'", "'gone'"])]);
        // A query that reads itself, and a name two items show.
        assert_eq!(held("select status from loop"), [None]);
        assert_eq!(held("with recursive r as (select status from orgs union all select status from r) select status from r"), [None]);
        assert_eq!(held("insert into orgs (id) values (1) returning status, live"), [status.clone(), live]);
        assert_eq!(held("select 1 from orgs, lateral (select orgs.status) x"), [v(&["1"])]);
    }

    #[test]
    fn an_expression_holds_what_it_picks_from() {
        let both = v(&["'draft'", "'live'", "'gone'"]);
        assert_eq!(held("select status from orgs union all select status from notes"), [both.clone()]);
        assert_eq!(held("select x.kind, x.status from (select 'org' as kind, status from orgs union select 'note', status from notes) x"), [v(&["'org'", "'note'"]), both.clone()]);
        assert_eq!(held("select coalesce(n.status, 'none'), greatest(n.status, o.status), nullif(n.status, 'gone') from orgs o left join notes n on n.org_id = o.id"), [v(&["'live'", "'gone'", "'none'"]), v(&["'live'", "'gone'", "'draft'"]), v(&["'live'", "'gone'"])]);
        assert_eq!(held("select min(status), max(live), count(status), case when id = 1 then status else 'x' end from orgs"), [v(&["'draft'", "'live'"]), v(&["0", "1"]), None, v(&["'draft'", "'live'", "'x'"])]);
        assert_eq!(held("select coalesce(status, $1), case when id = 1 then status else tier || '' end from orgs"), [None, None]);
        assert_eq!(held("select kind from (values ('a', 1), ('b', 2)) x (kind, n)"), [v(&["'a'", "'b'"])]);
    }

    #[test]
    fn a_constant_is_read_as_what_types_it() {
        // An integer, a date and a single character read a string of no type as their own.
        for sql in ["nullif('01', id)::text", "coalesce('01', null::int4)::text", "nullif('a ', code)::text", "nullif('ordinary', status)", "case when true then '01' else null::int4 end"] {
            assert_eq!(held(&format!("select {sql} from orgs")), [None], "{sql}");
        }
        assert_eq!(held("select b::text from (select 'yes' as b except select live from orgs) x"), [None]);
        assert_eq!(held("select '01' union select 1"), [None]);
        // A double rounds as it is read as another type, however far from the cast it is written.
        assert_eq!(held("select n::numeric, n::float8 from (select 0.30000000000000004::float8 as n) x"), [None, v(&["0.30000000000000004"])]);
        assert_eq!(held("select coalesce(0.30000000000000004::float8)::numeric, (select 0.1::float8)::numeric from orgs"), [None, None]);
        assert_eq!(held("select nullif(status, 'live'), nullif(status, $1), nullif(live, id), (case when id = 1 then status end)::varchar from orgs"), [v(&["'draft'", "'live'"]), v(&["'draft'", "'live'"]), v(&["0", "1"]), v(&["'draft'", "'live'"])]);
        assert_eq!(held("select status from orgs intersect select status from notes"), [v(&["'draft'", "'live'", "'gone'"])]);
    }

    #[test]
    fn a_where_leaves_out_the_values_it_is_false_of() {
        for test in ["status = 'live'", "'live' = status", "status in ('live', 'other')", "status <> 'draft'", "o.status = 'live' and o.id = 1", "status not in ('draft')"] {
            assert_eq!(held(&format!("select status, tier from orgs o where {test}")), [v(&["'live'"]), v(&["'free'", "'paid'"])], "{test}");
        }
        assert_eq!(held("select live from orgs where live = 1"), [v(&["1"])]);
        assert_eq!(held("select status from (select status from orgs) x where status = 'live'"), [v(&["'live'"])]);
        assert_eq!(held("select kind from (select 'org' as kind from orgs union all select 'note' from notes) x where kind = 'org'"), [v(&["'org'"])]);
        assert_eq!(held("select max(status) from orgs where status = 'live'"), [v(&["'live'"])]);
        // One a subquery computes, which Postgres may compute again after the test.
        assert_eq!(held("select s from (select (select status from orgs limit 1) as s) x where s = 'live'"), [v(&["'draft'", "'live'"])]);
        assert_eq!(held("select s from (select coalesce(status, 'none') as s from orgs) x where s = 'live'"), [v(&["'live'"])]);
        // The number it is, however it is written.
        assert_eq!(held("select n from (select '007'::int4 as n union all select 8) x where n in (7, 8)"), [v(&["007", "8"])]);
        // Another table's column, a parameter, an OR with another column's test, and a value the CHECK
        // refuses, which no row holds.
        for test in ["n.status = 'live'", "o.status = $1", "o.status = 'live' or o.id = 1", "o.status = 'gone'", "lower(o.status) = 'live'"] {
            assert_eq!(held(&format!("select o.status from orgs o join notes n on n.org_id = o.id where {test}")), [v(&["'draft'", "'live'"])], "{test}");
        }
        // The row a write returns is the one it wrote, not the one its WHERE read.
        assert_eq!(held("update orgs set status = 'draft' where status = 'live' returning status"), [v(&["'draft'", "'live'"])]);
    }
}
