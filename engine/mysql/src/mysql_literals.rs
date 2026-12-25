//! The values a query's result columns hold: for each column, the literals every value of it is one of,
//! NULL aside, where they are all known. An expression's are those of what it picks a value from, never
//! one it computes:
//!
//! - A constant the query writes is itself (spec/README.md rule 2). It is a value the session reads in
//!   full, as the tree is read under its `sql_mode` ([`crate::mysql::analyze`] reads none otherwise): a
//!   quoted string, a number, `TRUE` and `FALSE`, which MySQL holds as 1 and 0, and a number's negation.
//!   A string with an introducer (`_latin1'a'`) or of the national set (`N'a'`) is the set's, and none.
//! - A table's column of whole numbers is each its CHECKs list ([`crate::implied::listed`]), but those the
//!   WHERE is FALSE of. A CHECK compares strings under the column's collation, which takes `'LIVE'` for
//!   `'live'` or `'live '` for it, so it lists none of a string column's.
//! - A column of a derived table, a WITH query or a view is what that query gives it.
//! - A `CASE`, an `IF`, a `COALESCE`, `GREATEST`, `LEAST`, `NULLIF`, `MIN`, `MAX` and a scalar subquery is
//!   one of the values it picks from, a `UNION`'s column either arm's, an `INTERSECT`'s or an `EXCEPT`'s
//!   the left's, and a `VALUES` list's each row's.
//!
//! The type the server describes the column as narrows to them, or keeps every value where one is no
//! value it holds unchanged ([`reylo_engine_core::literal::narrow`]).

use crate::mysql::{builtin, Keys};
use crate::mysql_keys::{ctes_of, finding, found_at, Cte, From, Placed, Source};
use reylo_engine_core::literal::{any_of, Literal};
use syntax::mysql::ast::{Expr, Function, FunctionArg, FunctionArgExpr, FunctionArguments, ObjectNamePart, Query, Select, SelectItem, SelectItemQualifiedWildcardKind, SetExpr, SetOperator, UnaryOperator, Value};

/// The values an expression is one of, NULL aside, or `None` where it may hold another.
type Values = Option<Vec<Literal>>;

/// A query's columns, each by its name in lower case, none for an expression the server names.
pub(crate) type Columns = Vec<(String, Values)>;

/// Each result column's values, in order, where the engine can name every one; `None` where it cannot.
pub(crate) fn columns(q: &Query, keys: &Keys) -> Option<Vec<Values>> {
    Some(finding(|| query(q, &[], false, keys))?.into_iter().map(|(_, values)| values).collect())
}

/// The columns of a query that sees the WITH queries `outer`, read once while a [`finding`] runs.
fn query(q: &Query, outer: &[Cte], enclosed: bool, keys: &Keys) -> Option<Columns> {
    found_at(|found| &mut found.values, std::ptr::from_ref(q) as usize, outer, enclosed, true, || body(&q.body, &ctes_of(q, outer), enclosed, keys))
}

fn body(set: &SetExpr, ctes: &[Cte], enclosed: bool, keys: &Keys) -> Option<Columns> {
    match set {
        SetExpr::Select(s) => {
            let from = From::read(s, ctes, enclosed, true, keys);
            let reads = Reads { select: s, from: &from, ctes, enclosed, keys };
            let mut out = Vec::with_capacity(s.projection.len());
            for item in &s.projection {
                match item {
                    SelectItem::UnnamedExpr(e) => out.push((name_of(e), reads.expr(e))),
                    SelectItem::ExprWithAlias { expr, alias } => out.push((alias.value.to_ascii_lowercase(), reads.expr(expr))),
                    SelectItem::Wildcard(_) if !from.merges_any() && from.refused.is_none() => {
                        for i in 0..from.items.len() {
                            out.extend(from.star(i)?.into_iter().map(|c| { let values = reads.column(i, &c); (c, values) }));
                        }
                    }
                    SelectItem::QualifiedWildcard(SelectItemQualifiedWildcardKind::ObjectName(name), _) if from.refused.is_none() => {
                        let [ObjectNamePart::Identifier(q)] = name.0.as_slice() else { return None };
                        let i = from.named(&q.value)?;
                        out.extend(from.star(i)?.into_iter().map(|c| { let values = reads.column(i, &c); (c, values) }));
                    }
                    _ => return None,
                }
            }
            Some(out)
        }
        SetExpr::Query(q) => query(q, ctes, enclosed, keys),
        SetExpr::SetOperation { left, op, right, .. } => {
            let (left, right) = (body(left, ctes, enclosed, keys)?, body(right, ctes, enclosed, keys)?);
            if left.len() != right.len() {
                return None;
            }
            // An INTERSECT's and an EXCEPT's rows are its left arm's, as that arm wrote them.
            if *op != SetOperator::Union {
                return Some(left);
            }
            Some(left.into_iter().zip(right).map(|((name, l), (_, r))| (name, any_of([l, r]))).collect())
        }
        SetExpr::Values(values) => {
            let width = values.rows.first()?.content.len();
            let column = |at: usize| any_of(values.rows.iter().map(|row| constant(row.content.get(at)?)));
            values.rows.iter().all(|row| row.content.len() == width).then(|| (0..width).map(|at| (format!("column_{at}"), column(at))).collect())
        }
        _ => None,
    }
}

/// The name the server gives a column of the select list, where a query around reads it by one.
fn name_of(e: &Expr) -> String {
    match e {
        Expr::Identifier(i) => i.value.to_ascii_lowercase(),
        Expr::CompoundIdentifier(parts) => parts.last().map_or_else(String::new, |i| i.value.to_ascii_lowercase()),
        _ => String::new(),
    }
}

/// The value of a constant, and none of NULL.
fn constant(e: &Expr) -> Values {
    match e {
        Expr::Value(v) => Some(match &v.value {
            Value::Null => Vec::new(),
            Value::Number(n, false) => vec![Literal::Number(n.clone())],
            Value::SingleQuotedString(s) | Value::DoubleQuotedString(s) => vec![Literal::Text(s.clone())],
            Value::Boolean(b) => vec![Literal::Boolean(*b)],
            _ => return None,
        }),
        Expr::UnaryOp { op: UnaryOperator::Minus, expr: inner } => match constant(inner)?.as_slice() {
            [Literal::Number(n)] => Some(vec![Literal::Number(match n.strip_prefix('-') {
                Some(positive) => positive.to_string(),
                None => format!("-{n}"),
            })]),
            _ => None,
        },
        Expr::Nested(inner) | Expr::Collate { expr: inner, .. } => constant(inner),
        _ => None,
    }
}

/// What the expressions of one SELECT read.
struct Reads<'r, 'a> {
    select: &'r Select,
    from: &'r From<'a>,
    ctes: &'r [Cte<'a>],
    enclosed: bool,
    keys: &'r Keys,
}

impl Reads<'_, '_> {
    fn expr(&self, e: &Expr) -> Values {
        match e {
            Expr::Nested(inner) | Expr::Collate { expr: inner, .. } => self.expr(inner),
            Expr::Case { conditions, else_result, .. } => any_of(conditions.iter().map(|when| self.expr(&when.result)).chain(else_result.as_deref().map(|e| self.expr(e)))),
            Expr::Function(f) => {
                let args = arguments(f)?;
                let picked: &[&Expr] = match (builtin(f).as_str(), args.as_slice()) {
                    ("coalesce" | "ifnull" | "greatest" | "least", args) => args,
                    ("nullif", [of, _]) => std::slice::from_ref(of),
                    ("if", [_, args @ ..]) if args.len() == 2 => args,
                    ("min" | "max", [_]) => &args,
                    _ => return None,
                };
                any_of(picked.iter().map(|e| self.expr(e)))
            }
            Expr::Subquery(q) => query(q, self.ctes, true, self.keys)?.swap_remove(0).1,
            Expr::Identifier(_) | Expr::CompoundIdentifier(_) if self.from.refused.is_none() => match self.from.place_expr(e)? {
                Placed::Item(i, column) => self.column(i, &column),
                _ => None,
            },
            _ => constant(e),
        }
    }

    /// The values of a column, in lower case, of item `i` of the FROM.
    fn column(&self, i: usize, column: &str) -> Values {
        let item = &self.from.items[i];
        let (columns, names) = match &item.source {
            Source::Table(table) => {
                let values = found_at(|found| &mut found.listed, std::ptr::from_ref(self.keys.table(table)?) as usize, &[], false, true, || crate::implied::listed(self.keys.table(table)?))?.into_iter().find(|(name, _)| name == column)?.1;
                return Some(crate::implied::passing(values, self.select.selection.as_ref(), &|e| matches!(self.from.place_expr(e), Some(Placed::Item(j, name)) if j == i && name == column)));
            }
            Source::Query(q, ctes, enclosed) => (query(q, ctes, *enclosed, self.keys)?, item.columns.as_slice()),
            Source::Lateral(q, ctes) => (query(q, ctes, true, self.keys)?, &[][..]),
            Source::Other => return None,
        };
        if !names.is_empty() {
            return columns.into_iter().nth(names.iter().position(|name| name == column)?)?.1;
        }
        let mut named = columns.into_iter().filter(|(name, _)| name == column);
        named.next().filter(|_| named.next().is_none())?.1
    }
}

/// A call's arguments, where each is an expression and no clause stands beside them.
fn arguments(f: &Function) -> Option<Vec<&Expr>> {
    let FunctionArguments::List(list) = &f.args else { return None };
    list.args.iter().map(|arg| match arg {
        FunctionArg::Unnamed(FunctionArgExpr::Expr(e)) => Some(e),
        _ => None,
    }).collect::<Option<_>>().filter(|_| list.clauses.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(sql: &str) -> Option<Vec<Option<Vec<String>>>> {
        shown_over(sql, &Keys::default())
    }

    fn shown_over(sql: &str, keys: &Keys) -> Option<Vec<Option<Vec<String>>>> {
        let Some(syntax::mysql::ast::Statement::Query(q)) = crate::mysql::parse_default(sql).unwrap().pop() else { panic!("no query") };
        columns(&q, keys).map(|cs| {
            cs.into_iter()
                .map(|c| {
                    c.map(|ls| {
                        ls.into_iter()
                            .map(|l| match l {
                                Literal::Text(s) => format!("'{s}'"),
                                Literal::Number(n) => n,
                                Literal::Boolean(b) => b.to_string(),
                            })
                            .collect()
                    })
                })
                .collect()
        })
    }

    fn v(values: &[&str]) -> Option<Vec<String>> {
        Some(values.iter().map(|s| s.to_string()).collect())
    }

    #[test]
    fn each_constant_a_query_writes() {
        assert_eq!(shown("select 'user' as kind, 1 as n, -2.50 as d, true as t, null as z, id from users"), Some(vec![v(&["'user'"]), v(&["1"]), v(&["-2.50"]), v(&["true"]), v(&[]), None]));
        assert_eq!(shown("select 'user' as kind, id from users union all select 'org', id from orgs"), Some(vec![v(&["'user'", "'org'"]), None]));
        assert_eq!(shown("(select 'a' as k) except select 'c'"), Some(vec![v(&["'a'"])]));
        assert_eq!(shown("values row(1, 'a'), row(2, null)"), Some(vec![v(&["1", "2"]), v(&["'a'"])]));
        assert_eq!(shown("select case when x then 'a' when y then 'b' end as k, case x when 1 then 'a' else name end as m from t"), Some(vec![v(&["'a'", "'b'"]), None]));
        assert_eq!(shown("select ('a' collate utf8mb4_bin) as k, - -1 as n, +1 as p"), Some(vec![v(&["'a'"]), v(&["1"]), v(&["1"])]));
        // A string of a character set's own, and a hexadecimal number, are the set's and its bytes.
        assert_eq!(shown("select _latin1'a' as a, N'b' as b, X'61' as c, 0x61 as d"), Some(vec![None, None, None, None]));
        // A `*` stands for columns the select list does not list.
        assert_eq!(shown("select 'a' as k, t.* from t"), None);
    }
}
