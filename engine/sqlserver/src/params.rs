//! Which parameters may be bound wider than SQL Server deduced, and which the caller may pass
//! null for. As on the other databases, NULL is allowed for one cast to `nullable(…)` and one
//! written whole to a column that takes NULL, in an INSERT's VALUES or an UPDATE's SET. A test for
//! NULL (`:p is null`) or a fallback (`coalesce(:p, …)`) takes none on its own.

use crate::api::Scope;
use crate::host::{as_str, Host, Lazy};
use reylo_engine_core::host::as_bool;
use serde_json::{json, Value};
use sqlparser::ast::{AssignmentTarget, Expr, SetExpr, Statement, TableFactor, TableObject, Visit, Visitor};
use std::collections::{HashMap, HashSet};
use std::ops::ControlFlow;

/// Each column of the table `@P1` names, and whether it takes NULL, for a user table of this
/// database alone. A view's columns are left out: whether one takes NULL is the base table's, which
/// a column of an outer join's side reports as nullable all the same. A name with a database part
/// has an object id of that database's.
pub const TABLE_COLUMNS: &str = "select c.name, c.is_nullable from sys.columns c where c.object_id = object_id(@P1) and parsename(@P1, 3) is null and parsename(@P1, 4) is null and objectproperty(c.object_id, 'IsUserTable') = 1";

/// The columns of the table a statement writes, each by name with whether it takes NULL.
#[derive(Debug, Clone, Default)]
pub struct Columns {
    pub nullable: HashMap<String, bool>,
}

fn written_table(statement: &Statement) -> Option<String> {
    match statement {
        Statement::Insert(i) => match &i.table {
            TableObject::TableName(name) => Some(name.to_string()),
            _ => None,
        },
        Statement::Update(u) => match &u.table.relation {
            TableFactor::Table { name, args: None, .. } if u.table.joins.is_empty() && u.from.is_none() => Some(name.to_string()),
            _ => None,
        },
        _ => None,
    }
}

/// The columns of the table an INSERT or an UPDATE writes, asked where the statement is one.
pub fn columns(statement: &Statement, host: &Host) -> Lazy<Columns> {
    let Some(table) = written_table(statement) else { return Some(Columns::default()) };
    let rows = match host.query(TABLE_COLUMNS, vec![json!(table)], Scope::Statement)? {
        Ok(rows) => rows,
        Err(_) => return Some(Columns::default()),
    };
    let nullable = rows.iter().filter_map(|r| Some((r.first().and_then(as_str)?.to_string(), r.get(1).and_then(as_bool).or_else(|| r.get(1).and_then(Value::as_i64).map(|n| n != 0))?))).collect();
    Some(Columns { nullable })
}

/// The index a rewritten placeholder names (`@p_2` is the second parameter).
fn param_index(e: &Expr) -> Option<usize> {
    match e {
        Expr::Nested(inner) => param_index(inner),
        Expr::Identifier(i) if i.quote_style.is_none() => i.value.strip_prefix("@p_")?.parse::<usize>().ok()?.checked_sub(1),
        _ => None,
    }
}

fn param<'a>(e: &Expr, order: &'a [String]) -> Option<&'a String> {
    order.get(param_index(e)?)
}

/// Whether the parameter the server could not type is OPENJSON's document.
pub fn openjson(sql: &str, index: usize) -> bool {
    struct Document(usize);
    impl Visitor for Document {
        type Break = ();

        fn pre_visit_table_factor(&mut self, factor: &TableFactor) -> ControlFlow<()> {
            if let TableFactor::OpenJsonTable { json_expr, .. } = factor {
                if param_index(json_expr) == Some(self.0) {
                    return ControlFlow::Break(());
                }
            }
            ControlFlow::Continue(())
        }
    }
    crate::batch::parse(sql).is_some_and(|statements| statements.visit(&mut Document(index)).is_break())
}

/// The parameters the caller may pass null for, by name.
pub fn nullable(statement: &Statement, order: &[String], columns: Option<&Columns>) -> HashSet<String> {
    let mut out: HashSet<String> = HashSet::new();
    let Some(columns) = columns else { return out };
    let takes_null = |column: &str| columns.nullable.iter().any(|(c, n)| *n && c == column);
    writes(statement, |column, value| {
        if let Some(p) = param(value, order) {
            if takes_null(column) {
                out.insert(p.clone());
            }
        }
    });
    out
}

/// A wider declaration can change a result's type, as DATALENGTH of a MAX value returns bigint,
/// not int. Only widen when every occurrence goes straight into a comparison, a cast or a column:
/// the predicate, target type or column then fixes the result type. An unparsed use counts too.
pub fn widenable(statements: &[&Statement], order: &[String], lexed: &crate::lex::Lexed) -> HashSet<String> {
    use sqlparser::ast::BinaryOperator::{Eq, Gt, GtEq, Lt, LtEq, NotEq};
    let mut remaining = HashMap::new();
    for p in &lexed.placeholders {
        *remaining.entry(p.name.clone()).or_insert(0i32) += 1;
    }
    let mut consume = |e: &Expr| {
        if let Some(n) = param(e, order).and_then(|p| remaining.get_mut(p)) {
            *n -= 1;
        }
    };
    for &s in statements {
        writes(s, |_, value| consume(value));
        let _ = sqlparser::ast::visit_expressions(s, |e| {
            match e {
                Expr::Cast { expr, .. } | Expr::Convert { expr, data_type: Some(_), .. } => consume(expr),
                Expr::BinaryOp { left, op: Eq | NotEq | Gt | GtEq | Lt | LtEq, right } | Expr::Like { expr: left, pattern: right, .. } => {
                    consume(left);
                    consume(right);
                }
                Expr::InList { expr, list, .. } => {
                    consume(expr);
                    list.iter().for_each(&mut consume);
                }
                Expr::Between { expr, low, high, .. } => {
                    consume(expr);
                    consume(low);
                    consume(high);
                }
                _ => {}
            }
            ControlFlow::<()>::Continue(())
        });
    }
    remaining.into_iter().filter_map(|(name, n)| (n == 0).then_some(name)).collect()
}

/// Each assigned expression and its column name, empty for an INSERT without a column list.
fn writes(statement: &Statement, mut visit: impl FnMut(&str, &Expr)) {
    match statement {
        Statement::Insert(i) => {
            if let Some(SetExpr::Values(v)) = i.source.as_deref().map(|s| s.body.as_ref()) {
                for row in &v.rows {
                    for (index, value) in row.content.iter().enumerate() {
                        let column = i.columns.get(index).and_then(|column| column.0.last()).map(|p| p.to_string().trim_matches(|c| c == '[' || c == ']').to_string()).unwrap_or_default();
                        visit(&column, value);
                    }
                }
            }
        }
        Statement::Update(u) => {
            for a in &u.assignments {
                let AssignmentTarget::ColumnName(column) = &a.target else { continue };
                let column = column.0.last().map(|p| p.to_string().trim_matches(|c| c == '[' || c == ']').to_string()).unwrap_or_default();
                visit(&column, &a.value);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlparser::dialect::MsSqlDialect;
    use sqlparser::parser::Parser;

    fn parse(sql: &str) -> Statement {
        Parser::parse_sql(&MsSqlDialect {}, sql).unwrap().pop().unwrap()
    }

    #[test]
    fn every_use_must_admit_a_wider_binding() {
        use crate::lex::{lex, rewrite, Target};
        let sql = "select datalength(:a + 'x'), cast(:b as varchar(10)) from t where x = :a and y = :b and [@p_1] = :c";
        let lexed = lex(sql, crate::dialect::Dialect::Sqlserver).unwrap();
        let rewritten = rewrite(sql, &lexed, Target::AtNumbered);
        let s = parse(&rewritten.sql);
        assert_eq!(widenable(&[&s], &rewritten.order, &lexed), ["b".to_string(), "c".to_string()].into_iter().collect());
        assert!(widenable(&[], &rewritten.order, &lexed).is_empty());
    }

    #[test]
    fn a_parameter_written_to_a_nullable_column() {
        let order: Vec<String> = ["a", "b", "c", "d"].iter().map(|s| s.to_string()).collect();
        // A test for NULL or a fallback takes none on its own, as on the other databases.
        let s = parse("select id from t where (@p_1 is null or x = 1) and y = isnull(@p_2, 0) and z = coalesce(@p_3, @p_4)");
        assert!(nullable(&s, &order, None).is_empty());
        let columns = Columns { nullable: [("note".to_string(), true), ("name".to_string(), false)].into_iter().collect() };
        let s = parse("insert into t (name, note) values (@p_1, @p_2)");
        assert_eq!(nullable(&s, &order, Some(&columns)), ["b".to_string()].into_iter().collect());
        let s = parse("update t set note = @p_1, name = @p_2 where id = @p_3");
        assert_eq!(nullable(&s, &order, Some(&columns)), ["a".to_string()].into_iter().collect());
    }
}
