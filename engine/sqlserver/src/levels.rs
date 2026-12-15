//! Which query an aggregate in a subquery belongs to. SQL Server gives an aggregate whose argument
//! reads a column of a query around the subquery to that query, which aggregates it over its own
//! rows, and refuses one that reads any other column besides (error 8124); one that reads no column,
//! as `count(*)`, is the query's it stands in. So `count(c.id)` in a subquery over `orders` counts
//! the rows of the query that reads `customers c`: the subquery aggregates nothing of its own and
//! returns a row per row of `orders`, which `for json … without_array_wrapper` writes as an object
//! each, no one JSON document, and which as a scalar subquery is NULL where `orders` holds no row.
//! A rule that bounds a subquery's rows by what it lists reads them through [`crate::grouping`],
//! which asks [`Level::owns`].
//!
//! A column qualified by a name the subquery's own FROM gives, as that FROM writes it, is the
//! subquery's. Any other is placed by the server, above all an unqualified one, which SQL Server
//! finds in the innermost FROM that has a column of its name: the engine describes the aggregates
//! over the subquery's FROM alone (`SELECT sum(amount) FROM payments`), which compiles only where
//! every column they read is there. Until the server answers, and where it refuses, the aggregates
//! are the outer query's, which bounds nothing; the analysis waits for every answer
//! ([`Levels::settled`]).

use crate::host::Lazy;
use sqlparser::ast::{Expr, Function, Select, Statement, TableFactor, TableWithJoins};
use std::cell::Cell;

/// Where a SELECT stands, which decides whose its aggregates are.
#[derive(Clone, Copy)]
pub enum Level<'a> {
    /// The statement itself: no query is around it, so every aggregate it lists is its own.
    Statement,
    /// A subquery, whose aggregates the levels place.
    Subquery(&'a Levels<'a>),
}

/// The server's answers on where a subquery's aggregates belong, where its text cannot tell.
pub struct Levels<'a> {
    /// Whether the server compiles a probe, `None` until it has answered.
    compiles: Box<dyn Fn(&str) -> Lazy<bool> + 'a>,
    waiting: Cell<bool>,
}

impl<'a> Levels<'a> {
    pub fn new(compiles: impl Fn(&str) -> Lazy<bool> + 'a) -> Levels<'a> {
        Levels { compiles: Box::new(compiles), waiting: Cell::new(false) }
    }

    /// Levels the text alone places: what it cannot place is the outer query's.
    pub fn text() -> Levels<'static> {
        Levels::new(|_| Some(false))
    }

    /// `Some` once the server has answered every probe asked of it.
    pub fn settled(&self) -> Lazy<()> {
        (!self.waiting.get()).then_some(())
    }
}

impl Level<'_> {
    /// Whether the SELECT owns one of `calls`, the aggregates its list calls.
    pub fn owns(&self, s: &Select, calls: &[Function]) -> bool {
        let Level::Subquery(levels) = self else { return !calls.is_empty() };
        let names = names(&s.from);
        if calls.iter().any(|f| qualified_by(f, &names)) {
            return true;
        }
        // A subquery with no FROM reads a column only from the queries around it.
        if calls.is_empty() || s.from.is_empty() {
            return false;
        }
        let probe = format!("SELECT {} FROM {}", calls.iter().map(Function::to_string).collect::<Vec<_>>().join(", "), s.from.iter().map(TableWithJoins::to_string).collect::<Vec<_>>().join(", "));
        match (levels.compiles)(&probe) {
            Some(compiles) => compiles,
            None => {
                levels.waiting.set(true);
                false
            }
        }
    }
}

/// Whether every column an aggregate reads is qualified by one of the FROM's names, which makes it
/// the subquery's own whatever is around it: true of one that reads none. A variable or a parameter
/// (`@n`) is no column.
fn qualified_by(f: &Function, names: &[String]) -> bool {
    let mut own = true;
    let _ = sqlparser::ast::visit_expressions(f, |e| {
        match e {
            Expr::Identifier(i) if !i.value.starts_with('@') => own = false,
            Expr::CompoundIdentifier(parts) if !(parts.len() == 2 && names.contains(&parts[0].value)) => own = false,
            _ => {}
        }
        std::ops::ControlFlow::<()>::Continue(())
    });
    own
}

/// The names a FROM gives its rows, as it writes them: each item's alias, else a table's last name.
fn names(from: &[TableWithJoins]) -> Vec<String> {
    let mut out = Vec::new();
    for t in from {
        name(&t.relation, &mut out);
        for j in &t.joins {
            name(&j.relation, &mut out);
        }
    }
    out
}

fn name(t: &TableFactor, out: &mut Vec<String>) {
    match t {
        TableFactor::Table { alias: Some(a), .. }
        | TableFactor::Derived { alias: Some(a), .. }
        | TableFactor::Function { alias: Some(a), .. }
        | TableFactor::TableFunction { alias: Some(a), .. }
        | TableFactor::OpenJsonTable { alias: Some(a), .. }
        | TableFactor::NestedJoin { alias: Some(a), .. }
        | TableFactor::Pivot { alias: Some(a), .. }
        | TableFactor::Unpivot { alias: Some(a), .. } => out.push(a.name.value.clone()),
        TableFactor::Table { name, .. } => out.extend(name.0.last().and_then(|p| p.as_ident()).map(|i| i.value.clone())),
        TableFactor::NestedJoin { table_with_joins, .. } => out.extend(names(std::slice::from_ref(table_with_joins.as_ref()))),
        _ => {}
    }
}

/// The statement's WITH clause, as a probe of one of its subqueries starts.
pub(crate) fn with(statement: &Statement) -> String {
    match statement {
        Statement::Query(q) => q.with.as_ref().map(|w| format!("{w} ")).unwrap_or_default(),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::grouping::{self, Grouping};
    use sqlparser::ast::SetExpr;
    use std::cell::RefCell;

    /// How the subquery `sql` groups its rows, with the server answering `compiles` to each probe,
    /// and the probes it was asked.
    fn grouped(sql: &str, compiles: Option<bool>) -> (Grouping, Vec<String>, bool) {
        let asked = RefCell::new(Vec::new());
        let levels = Levels::new(|probe| {
            asked.borrow_mut().push(probe.to_string());
            compiles
        });
        let Statement::Query(q) = crate::batch::parse(sql).unwrap().pop().unwrap() else { panic!() };
        let SetExpr::Select(s) = q.body.as_ref() else { panic!() };
        let g = grouping::of(s, Level::Subquery(&levels));
        let settled = levels.settled().is_some();
        drop(levels);
        (g, asked.into_inner(), settled)
    }

    #[test]
    fn a_column_qualified_by_the_subquery_s_own_from_is_its_own() {
        for sql in ["select count(*) as n from orders o", "select count(*) as n, max(c.id) as m from orders o", "select max(o.amount) as m from dbo.orders o", "select max(orders.amount) as m from dbo.orders", "select max(@p_1) as m from orders o", "select sum(x.n) as s from (select 1 as n) x"] {
            assert_eq!(grouped(sql, None), (Grouping::Whole, vec![], true), "{sql}");
        }
    }

    #[test]
    fn the_server_places_any_other_column() {
        // Qualified by a name no FROM of its own gives: the server finds it outside, and refuses.
        let (g, asked, _) = grouped("select count(c.id) as n from orders o where o.customer_id = c.id", Some(false));
        assert_eq!((g, asked.as_slice()), (Grouping::None, ["SELECT count(c.id) FROM orders o".to_string()].as_slice()));
        // Unqualified: the server finds it in the subquery's FROM, or outside it.
        assert_eq!(grouped("select sum(amount) as total from payments where user_id = u.id", Some(true)).0, Grouping::Whole);
        assert_eq!(grouped("select max(name) as m from orders o", Some(false)).0, Grouping::None);
        // An alias written in another case than the FROM's may be another query's under a
        // case-sensitive collation.
        assert_eq!(grouped("select max(O.id) as m from orders o", Some(false)).1, ["SELECT max(O.id) FROM orders o"]);
        // Until the server answers, nothing is its own, and the analysis waits.
        assert_eq!(grouped("select sum(amount) as total from payments", None), (Grouping::None, vec!["SELECT sum(amount) FROM payments".to_string()], false));
    }

    #[test]
    fn a_subquery_with_no_from_owns_only_what_reads_no_column() {
        assert_eq!(grouped("select max(c.id) as m", Some(true)), (Grouping::None, vec![], true));
        assert_eq!(grouped("select count(*) as n", None), (Grouping::Whole, vec![], true));
    }

    #[test]
    fn the_statement_owns_every_aggregate_it_lists() {
        let Statement::Query(q) = crate::batch::parse("select max(name) as m from orders").unwrap().pop().unwrap() else { panic!() };
        let SetExpr::Select(s) = q.body.as_ref() else { panic!() };
        assert_eq!(grouping::of(s, Level::Statement), Grouping::Whole);
    }
}
