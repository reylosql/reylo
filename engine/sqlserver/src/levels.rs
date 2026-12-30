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
//! An aggregate that reads no column, or only columns qualified by a name the subquery's own FROM
//! gives, as that FROM writes it, is the subquery's. Any other is placed by the server, which
//! allows an aggregate in a subquery's WHERE only where the column it aggregates is an outer
//! reference (error 147 refuses it otherwise): the engine describes the statement with the
//! subquery's WHERE naming its aggregates (`… where sum(amount) is null and (…)`), and a refusal
//! with error 147 says one of them is the subquery's own. Until the server answers, and where it
//! says nothing else, the aggregates are the outer query's, which bounds nothing; the analysis
//! waits for every answer ([`Levels::settled`]).

use crate::host::Lazy;
use sqlparser::ast::{BinaryOperator, Expr, Function, Query, Select, SetExpr, Statement, TableFactor, TableWithJoins, Visit, VisitMut, Visitor, VisitorMut};
use std::cell::Cell;
use std::ops::ControlFlow;

/// Where a SELECT stands, which decides whose its aggregates are.
#[derive(Clone, Copy)]
pub enum Level<'a> {
    /// The statement itself: no query is around it, so every aggregate it lists is its own.
    Statement,
    /// A subquery of the statement the levels read.
    Subquery(&'a Levels<'a>),
}

/// The server's answers on where a subquery's aggregates belong, where its text cannot tell.
pub struct Levels<'a> {
    statement: Option<&'a Statement>,
    /// Whether the server refuses a statement with error 147, `None` until it has answered.
    refuses: Box<dyn Fn(&str) -> Lazy<bool> + 'a>,
    waiting: Cell<bool>,
}

impl<'a> Levels<'a> {
    /// The levels of `statement`'s subqueries, none where the analysis has no tree of it.
    pub fn new(statement: Option<&'a Statement>, refuses: impl Fn(&str) -> Lazy<bool> + 'a) -> Levels<'a> {
        Levels { statement, refuses: Box::new(refuses), waiting: Cell::new(false) }
    }

    /// Levels the text alone places: what it cannot place is the outer query's.
    #[cfg(test)]
    pub fn text() -> Levels<'static> {
        Levels::new(None, |_| Some(false))
    }

    /// `Some` once the server has answered every question asked of it.
    pub fn settled(&self) -> Lazy<()> {
        (!self.waiting.get()).then_some(())
    }
}

impl Level<'_> {
    /// Whether the SELECT owns one of `calls`, the aggregates its list calls. A subquery's is read
    /// where it stands in a select list, as every subquery a rule bounds does, at each level up:
    /// error 147 refuses an outer query's aggregate in a WHERE anywhere else too.
    pub fn owns(&self, s: &Select, calls: &[Function]) -> bool {
        let Level::Subquery(levels) = self else { return !calls.is_empty() };
        let names = names(&s.from);
        if calls.iter().any(|f| qualified_by(f, &names)) {
            return true;
        }
        let Some(asked) = levels.statement.filter(|_| !calls.is_empty()).and_then(|statement| naming(statement, s, calls)) else { return false };
        match (levels.refuses)(&asked) {
            Some(refused) => refused,
            None => {
                levels.waiting.set(true);
                false
            }
        }
    }
}

/// Whether every column an aggregate reads is qualified by one of the FROM's names, which makes it
/// the subquery's own whatever is around it: true of one that reads none. Only the forms that
/// certainly read no other column count, so a form any other column may hide in is the server's
/// to place: a variable or a parameter (`@n`, unquoted: `[@n]` is a column) and a literal read
/// none, but a placeholder (`$identity`) is a column; and a built-in function, its name of one
/// part, reads what its arguments read, where a name of several parts is a user's function or a
/// column's method, which the parser folds into the name (`c.doc.value(…)`).
pub(crate) fn qualified_by(f: &Function, names: &[String]) -> bool {
    let mut own = true;
    let _ = sqlparser::ast::visit_expressions(f, |e| {
        own &= match e {
            Expr::Identifier(i) => crate::reads::variable(i),
            Expr::CompoundIdentifier(parts) => parts.len() == 2 && names.contains(&parts[0].value),
            Expr::Function(f) => f.name.0.len() == 1,
            Expr::Value(v) => !matches!(v.value, sqlparser::ast::Value::Placeholder(_)),
            Expr::Nested(_) | Expr::BinaryOp { .. } | Expr::UnaryOp { .. } | Expr::Cast { .. } | Expr::Convert { .. } | Expr::Case { .. } | Expr::IsNull(_) | Expr::IsNotNull(_) | Expr::Between { .. } | Expr::InList { .. } | Expr::Like { .. } => true,
            _ => false,
        };
        ControlFlow::<()>::Continue(())
    });
    own
}

/// The statement with the subquery `s` is the body of asking, in its WHERE, whether its aggregates
/// are NULL: `None` where the statement holds no such subquery.
fn naming(statement: &Statement, s: &Select, calls: &[Function]) -> Option<String> {
    // The subquery is the statement's n-th query, in the order a visit meets them.
    struct Find<'s> {
        target: &'s Select,
        seen: usize,
    }
    impl Visitor for Find<'_> {
        type Break = usize;
        fn pre_visit_query(&mut self, q: &Query) -> ControlFlow<usize> {
            if matches!(q.body.as_ref(), SetExpr::Select(s) if std::ptr::eq(s.as_ref(), self.target)) {
                return ControlFlow::Break(self.seen);
            }
            self.seen += 1;
            ControlFlow::Continue(())
        }
    }
    struct Name<'c> {
        at: usize,
        seen: usize,
        calls: &'c [Function],
    }
    impl VisitorMut for Name<'_> {
        type Break = ();
        fn pre_visit_query(&mut self, q: &mut Query) -> ControlFlow<()> {
            if self.seen < self.at {
                self.seen += 1;
                return ControlFlow::Continue(());
            }
            if let SetExpr::Select(s) = q.body.as_mut() {
                let and = |left, right| Expr::BinaryOp { left: Box::new(left), op: BinaryOperator::And, right: Box::new(right) };
                let Some(named) = self.calls.iter().map(|f| Expr::IsNull(Box::new(Expr::Function(f.clone())))).reduce(and) else { return ControlFlow::Break(()) };
                s.selection = Some(match s.selection.take() {
                    Some(w) => and(named, Expr::Nested(Box::new(w))),
                    None => named,
                });
            }
            ControlFlow::Break(())
        }
    }
    let ControlFlow::Break(at) = Visit::visit(statement, &mut Find { target: s, seen: 0 }) else { return None };
    let mut asked = statement.clone();
    let _ = VisitMut::visit(&mut asked, &mut Name { at, seen: 0, calls });
    Some(asked.to_string())
}

/// The names a FROM gives its rows, as it writes them: each item's alias, else a table's last name,
/// and the items of a join in parentheses.
pub(crate) fn names(from: &[TableWithJoins]) -> Vec<String> {
    let mut out = Vec::new();
    for t in from {
        out.extend(name(&t.relation));
        t.joins.iter().for_each(|j| out.extend(name(&j.relation)));
    }
    out
}

/// The name a FROM item gives its rows, or those of a join's items.
pub(crate) fn name(t: &TableFactor) -> Vec<String> {
    match t {
        TableFactor::Table { alias: Some(a), .. }
        | TableFactor::Derived { alias: Some(a), .. }
        | TableFactor::Function { alias: Some(a), .. }
        | TableFactor::TableFunction { alias: Some(a), .. }
        | TableFactor::OpenJsonTable { alias: Some(a), .. }
        | TableFactor::NestedJoin { alias: Some(a), .. }
        | TableFactor::Pivot { alias: Some(a), .. }
        | TableFactor::Unpivot { alias: Some(a), .. } => vec![a.name.value.clone()],
        TableFactor::Table { name, .. } => name.0.last().and_then(|p| p.as_ident()).map(|i| i.value.clone()).into_iter().collect(),
        TableFactor::NestedJoin { table_with_joins, .. } => names(std::slice::from_ref(table_with_joins.as_ref())),
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::grouping::{self, Grouping};
    use sqlparser::ast::SelectItem;
    use std::cell::RefCell;

    /// How the subquery `sql`'s select list holds groups its rows, with the server refusing with
    /// error 147 as `refuses` says, the statements it was asked, and whether each was answered.
    fn grouped(sql: &str, refuses: Option<bool>) -> (Grouping, Vec<String>, bool) {
        let statement = crate::batch::parse(sql).unwrap().pop().unwrap();
        let asked = RefCell::new(Vec::new());
        let levels = Levels::new(Some(&statement), |sql| {
            asked.borrow_mut().push(sql.to_string());
            refuses
        });
        let Statement::Query(q) = &statement else { panic!() };
        let SetExpr::Select(top) = q.body.as_ref() else { panic!() };
        let sub = top.projection.iter().find_map(|item| match item {
            SelectItem::ExprWithAlias { expr: Expr::Subquery(q), .. } => Some(q),
            _ => None,
        });
        let SetExpr::Select(s) = sub.unwrap().body.as_ref() else { panic!() };
        let g = grouping::of(s, Level::Subquery(&levels));
        let settled = levels.settled().is_some();
        drop(levels);
        (g, asked.into_inner(), settled)
    }

    #[test]
    fn a_column_qualified_by_the_subquery_s_own_from_is_its_own() {
        for sub in ["select count(*) as n from orders o", "select count(*) as n, max(c.id) as m from orders o", "select max(o.amount) as m from dbo.orders o", "select max(orders.amount) as m from dbo.orders", "select max(@p_1) as m from orders o", "select sum(x.n) as s from (select 1 as n) x", "select max(upper(o.name)) as n from orders o", "select max(x.id) as m from (orders x join payments y on y.id = x.id)"] {
            assert_eq!(grouped(&format!("select ({sub}) as v from customers c"), None), (Grouping::Whole, vec![], true), "{sub}");
        }
    }

    #[test]
    fn the_server_places_any_other_column() {
        // The statement with the subquery's WHERE naming its aggregates, which the server refuses
        // with error 147 where one of them is the subquery's own.
        let (g, asked, settled) = grouped("select c.id, (select count(c.id) as n from orders o where o.customer_id = c.id) as n from customers c group by c.id", Some(false));
        assert_eq!((g, asked.len(), settled), (Grouping::None, 1, true));
        assert!(asked[0].starts_with("SELECT c.id, (SELECT count(c.id) AS n FROM orders") && asked[0].contains(" WHERE count(c.id) IS NULL AND (o.customer_id = c.id)) AS n FROM customers"), "{}", asked[0]);
        assert_eq!(grouped("select u.id, (select sum(amount) as total from payments where user_id = u.id) as t from users u", Some(true)).0, Grouping::Whole);
        // A FROM that reads the row around it, and no WHERE.
        let (g, asked, _) = grouped("select (select max(v) as m from (values (c.a), (c.b)) t (v)) as m from customers c", Some(true));
        assert!(g == Grouping::Whole && asked[0].contains(" WHERE max(v) IS NULL) AS m FROM customers"), "{asked:?}");
        // An alias in another case, a column's method, a user's function, a placeholder and a
        // column named like a variable may each be another query's.
        for sub in ["select max($identity) as m from orders o", "select max([@n]) as m from orders o", "select max(O.id) as m from orders o", "select max(c.doc.value('(/p/@n)[1]', 'int')) as n from orders o", "select max(o.doc.value('(/p/@n)[1]', 'int')) as n from orders o", "select max(dbo.twice(o.n)) as n from orders o"] {
            let (g, asked, _) = grouped(&format!("select ({sub}) as v from customers c"), Some(false));
            assert_eq!((g, asked.len()), (Grouping::None, 1), "{sub}");
        }
        // Until the server answers, nothing is its own, and the analysis waits.
        let (g, asked, settled) = grouped("select (select sum(amount) as t from payments) as t from users u", None);
        assert_eq!((g, asked.len(), settled), (Grouping::None, 1, false));
    }

    #[test]
    fn the_statement_and_a_select_with_no_aggregate_ask_nothing() {
        let Statement::Query(q) = crate::batch::parse("select max(name) as m from orders").unwrap().pop().unwrap() else { panic!() };
        let SetExpr::Select(s) = q.body.as_ref() else { panic!() };
        assert_eq!(grouping::of(s, Level::Statement), Grouping::Whole);
        assert_eq!(grouped("select (select o.id from orders o) as v from customers c", Some(true)), (Grouping::None, vec![], true));
    }
}
