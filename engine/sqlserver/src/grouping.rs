//! How a SELECT groups its rows, which both how many rows it returns ([`crate::cardinality`]) and
//! which of its columns may be NULL ([`crate::nulls`]) turn on.
//!
//! A plain `GROUP BY` makes one row of each group, and every group holds a row it read, so it
//! returns no more rows than it reads. `ROLLUP`, `CUBE` and `GROUPING SETS` make a row of each
//! group of each grouping set: a row it reads counts in its own group and again in each total over
//! it, the empty set `()` makes a row over no rows at all, and in a total's row the columns it
//! sums over are NULL. `GROUP BY ALL` makes a group of every value the table holds, the WHERE's
//! rows or not.

use sqlparser::ast::{Expr, GroupByExpr, Select};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Grouping {
    /// No `GROUP BY`.
    None,
    /// A `GROUP BY` of expressions: a row of each group, and every group holds a row.
    Plain,
    /// `ROLLUP`, `CUBE`, `GROUPING SETS` or `ALL`: more rows than it reads, a group may hold none,
    /// and a grouped column may be NULL.
    Sets,
}

pub fn of(s: &Select) -> Grouping {
    match &s.group_by {
        GroupByExpr::All(_) => Grouping::Sets,
        GroupByExpr::Expressions(exprs, modifiers) if exprs.is_empty() && modifiers.is_empty() => Grouping::None,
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
        of(s)
    }

    #[test]
    fn reads_rollup_and_cube_wherever_the_group_by_holds_them() {
        let tsql = |sql: &str| grouping(crate::batch::parse(sql).unwrap().pop().unwrap());
        assert_eq!(tsql("select n from t"), Grouping::None);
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
