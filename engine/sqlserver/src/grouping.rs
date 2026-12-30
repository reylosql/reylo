//! How a SELECT groups its rows, which both how many rows it returns ([`crate::cardinality`]) and
//! which of its columns may be NULL ([`crate::nulls`]) turn on.
//!
//! With no `GROUP BY`, a SELECT that lists an aggregate of its own makes one row of all the rows it
//! reads, however many, and one that lists none a row of each: whose an aggregate in a subquery is,
//! the subquery's or a query's around it, is [`crate::levels`]'s to say. A plain `GROUP BY` makes
//! one row of each group, and every group holds a row it read, so it returns no more rows than it
//! reads. `ROLLUP`, `CUBE` and `GROUPING SETS` make a row of each group of each grouping set: a
//! row it reads counts in its own group and again in each total over it, the empty set `()` makes
//! a row over no rows at all, and in a total's row the columns it sums over are NULL. `GROUP BY
//! ALL` makes a group of every value the table holds, the WHERE's rows or not.

use crate::levels::Level;
use sqlparser::ast::{Expr, Function, GroupByExpr, Query, Select, SelectItem, Visit, Visitor};
use std::ops::ControlFlow;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Grouping {
    /// No `GROUP BY` and no aggregate of its own: a row of each row it reads.
    None,
    /// No `GROUP BY`, and an aggregate of its own in its list: one row of all the rows it reads.
    Whole,
    /// A `GROUP BY` of expressions: a row of each group, and every group holds a row.
    Plain,
    /// `ROLLUP`, `CUBE`, `GROUPING SETS` or `ALL`: more rows than it reads, a group may hold none,
    /// and a grouped column may be NULL.
    Sets,
}

/// How a SELECT that stands at `level` groups its rows.
pub fn of(s: &Select, level: Level) -> Grouping {
    match &s.group_by {
        GroupByExpr::All(_) => Grouping::Sets,
        GroupByExpr::Expressions(exprs, modifiers) if exprs.is_empty() && modifiers.is_empty() => {
            if level.owns(s, &aggregates(s)) {
                Grouping::Whole
            } else {
                Grouping::None
            }
        }
        GroupByExpr::Expressions(exprs, modifiers) => {
            // SQL Server's dialect reads `ROLLUP(…)` and `CUBE(…)` as calls.
            let sets = |e: &Expr| match strip(e) {
                Expr::Rollup(_) | Expr::Cube(_) | Expr::GroupingSets(_) | Expr::Tuple(_) => true,
                Expr::Function(f) => matches!(f.name.0.as_slice(), [only] if matches!(only.to_string().trim_matches(|c| c == '[' || c == ']').to_ascii_lowercase().as_str(), "rollup" | "cube" | "grouping")),
                _ => false,
            };
            if !modifiers.is_empty() || exprs.iter().any(sets) {
                Grouping::Sets
            } else {
                Grouping::Plain
            }
        }
    }
}

/// The aggregates the select list calls outside a window, by their built-in names
/// ([`crate::nulls::name_of`]). An item that holds a subquery is left out: the visit reaches into
/// it, and an aggregate there may be the subquery's.
fn aggregates(s: &Select) -> Vec<Function> {
    let mut found = Vec::new();
    for item in &s.projection {
        let (SelectItem::UnnamedExpr(e) | SelectItem::ExprWithAlias { expr: e, .. }) = item else { continue };
        if has_subquery(e) {
            continue;
        }
        let _ = sqlparser::ast::visit_expressions(e, |e| {
            if let Expr::Function(f) = e {
                if aggregate(f) {
                    found.push(f.clone());
                }
            }
            std::ops::ControlFlow::<()>::Continue(())
        });
    }
    found
}

/// A call that groups rows, not a window call.
pub(crate) fn aggregate(f: &Function) -> bool {
    const AGGREGATES: &[&str] = &["count", "count_big", "sum", "avg", "min", "max", "string_agg", "stdev", "stdevp", "var", "varp", "checksum_agg", "approx_count_distinct", "json_objectagg", "json_arrayagg"];
    f.over.is_none() && AGGREGATES.contains(&crate::nulls::name_of(f).as_str())
}

/// Whether an expression calls an aggregate, a subquery's among them.
pub(crate) fn calls_aggregate(e: &Expr) -> bool {
    sqlparser::ast::visit_expressions(e, |e| if matches!(e, Expr::Function(f) if aggregate(f)) { ControlFlow::Break(()) } else { ControlFlow::Continue(()) }).is_break()
}

/// Whether the select list may call an aggregate of the SELECT's own that [`aggregates`] leaves out: one beside
/// a subquery in its item, or inside one and over the SELECT's own columns alone.
pub(crate) fn hides_aggregate(s: &Select) -> bool {
    struct Calls {
        names: Vec<String>,
        depth: usize,
    }
    impl Visitor for Calls {
        type Break = ();
        fn pre_visit_query(&mut self, _: &Query) -> ControlFlow<()> {
            self.depth += 1;
            ControlFlow::Continue(())
        }
        fn post_visit_query(&mut self, _: &Query) -> ControlFlow<()> {
            self.depth -= 1;
            ControlFlow::Continue(())
        }
        fn pre_visit_expr(&mut self, e: &Expr) -> ControlFlow<()> {
            let reads = |f: &Function| sqlparser::ast::visit_expressions(f, |e| if matches!(e, Expr::CompoundIdentifier(_)) { ControlFlow::Break(()) } else { ControlFlow::Continue(()) }).is_break();
            match e {
                Expr::Function(f) if aggregate(f) && (self.depth == 0 || (reads(f) && crate::levels::qualified_by(f, &self.names))) => ControlFlow::Break(()),
                _ => ControlFlow::Continue(()),
            }
        }
    }
    s.projection.iter().any(|item| item.visit(&mut Calls { names: crate::levels::names(&s.from), depth: 0 }).is_break())
}

fn has_subquery(e: &Expr) -> bool {
    let mut found = false;
    let _ = sqlparser::ast::visit_expressions(e, |e| {
        if let Expr::Subquery(_) | Expr::Exists { .. } | Expr::InSubquery { .. } = e {
            found = true;
        }
        std::ops::ControlFlow::<()>::Continue(())
    });
    found
}

fn strip(e: &Expr) -> &Expr {
    match e {
        Expr::Nested(inner) => strip(inner),
        _ => e,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlparser::ast::{SetExpr, Statement};

    fn grouping(statement: Statement) -> Grouping {
        let Statement::Query(q) = statement else { panic!("{statement}") };
        let SetExpr::Select(s) = q.body.as_ref() else { panic!("{q}") };
        of(s, Level::Statement)
    }

    #[test]
    fn reads_rollup_and_cube_wherever_the_group_by_holds_them() {
        let tsql = |sql: &str| grouping(crate::batch::parse(sql).unwrap().pop().unwrap());
        assert_eq!(tsql("select n from t"), Grouping::None);
        assert_eq!(tsql("select count(*) as c from t"), Grouping::Whole);
        assert_eq!(tsql("select json_arrayagg(n order by n) as ns from t"), Grouping::Whole);
        assert_eq!(tsql("select json_objectagg(k : n) as ns from t"), Grouping::Whole);
        // A windowed aggregate, a function of the user's own and an aggregate inside a subquery
        // group nothing.
        for sql in ["select count(*) over () as c from t", "select dbo.max(n) as m from t", "select (select max(n) from u) as m from t"] {
            assert_eq!(tsql(sql), Grouping::None, "{sql}");
        }
        assert_eq!(tsql("select n, v from t group by n, v"), Grouping::Plain);
        // A function with a schema is the user's own.
        assert_eq!(tsql("select dbo.rollup(n) as r from t group by dbo.rollup(n)"), Grouping::Plain);
        for sql in ["select n from t group by rollup (n)", "select n, v from t group by CUBE(n, v)", "select n, v from t group by v, rollup(n)", "select n, v from t group by rollup((n, v))"] {
            assert_eq!(tsql(sql), Grouping::Sets, "{sql}");
        }
        // The forms the engine's parser does not read yet, as a parser that does reads them.
        let generic = |sql: &str| grouping(sqlparser::parser::Parser::parse_sql(&sqlparser::dialect::GenericDialect {}, sql).unwrap().pop().unwrap());
        for sql in ["select n from t group by grouping sets ((n), ())", "select n from t group by n with rollup", "select n from t group by n with cube", "select count(*) as c from t group by ()", "select n from t group by all"] {
            assert_eq!(generic(sql), Grouping::Sets, "{sql}");
        }
    }
}
