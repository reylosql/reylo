//! The values a statement's result columns hold: for each column, the literals every value of it is one
//! of, NULL aside, where they are all known. An expression's are those of what it picks a value from,
//! never one it computes:
//!
//! - A constant the statement writes is itself: a whole number, and a string, `N'…'` or one whose every
//!   character is ASCII, which each code page writes alike.
//! - A table's column of whole numbers is each its CHECKs list, but those the WHERE is FALSE of, where the
//!   statement's row count asks for the CHECKs ([`crate::implied::listed`]). A CHECK compares strings under
//!   the column's collation, which takes `'LIVE'` for `'live'` or `'live '` for it, so it lists none of a
//!   string column's.
//! - A column of a derived table or a WITH query is what that query gives it.
//! - A `case`, an `iif`, a `coalesce`, `greatest`, `least`, `nullif`, `min`, `max` and a scalar subquery is
//!   one of the values it picks from, a `union`'s column either arm's, an `intersect`'s or an `except`'s
//!   the left's, and a `values` list's each row's. An `isnull` is not: it cuts its second argument to its
//!   first's length.
//!
//! The type the server describes the column as narrows to them, or keeps every value where one is no
//! value it holds unchanged ([`reylo_engine_core::literal::narrow`]).

use crate::cardinality::Keys;
use crate::sqlserver::result_items;
use reylo_engine_core::literal::{any_of, Literal};
use sqlparser::ast::{Cte, Expr, Function, FunctionArg, FunctionArgExpr, FunctionArguments, ObjectNamePart, Query, Select, SelectItem, SelectItemQualifiedWildcardKind, SetExpr, SetOperator, Statement, TableAlias, TableFactor, UnaryOperator, Value};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;

/// The values an expression is one of, NULL aside, or `None` where it may hold another.
pub(crate) type Values = Option<Vec<Literal>>;

/// A query's columns, each by its name, none for an expression with no name.
type Columns = Vec<(String, Values)>;

/// Each result column's values, in order, and whether a WHERE, where they are `tested`, left one out;
/// `None` where the engine cannot name every column. `keys` holds the CHECKs of the tables the statement
/// reads, where its row count asked for them.
pub(crate) fn columns(statement: &Statement, keys: Option<&Keys>, tested: bool) -> Option<(Vec<Values>, bool)> {
    let (listed, narrowed) = keys.map(|keys| crate::implied::listed(statement, keys, tested)).unwrap_or_default();
    let mut reader = Reader { ctes: Vec::new(), sees: Cell::new(0), lone: crate::nulls::lone_select(statement).map(|(_, s)| s), listed, known: RefCell::default() };
    let Statement::Query(q) = statement else {
        let written = result_items(statement)?.iter().map(|item| crate::nulls::item_expr(item).map(|e| reader.expr(e, &From::default())));
        return Some((written.collect::<Option<_>>()?, false));
    };
    reader.ctes.extend(q.with.iter().flat_map(|with| &with.cte_tables));
    reader.sees.set(reader.ctes.len());
    Some((reader.query(q)?.into_iter().map(|(_, values)| values).collect(), narrowed))
}

/// Reads the values of one statement's expressions.
struct Reader<'q> {
    /// The statement's WITH queries, each of which sees itself and those before it, and how many the query
    /// being read sees.
    ctes: Vec<&'q Cte>,
    sees: Cell<usize>,
    /// The statement, where it is a SELECT alone, and what the CHECKs list for each column its select list
    /// reads of a table, by how it writes it.
    lone: Option<&'q Select>,
    listed: HashMap<String, Vec<Literal>>,
    /// Each query's columns read so far, by its place in the tree, `None` while they are being read, as a
    /// recursive query's are where it reads itself.
    known: RefCell<HashMap<*const Query, Option<Columns>>>,
}

/// An item of a FROM: the name its columns go by, and the columns, where a query gives them.
type Item<'q> = (&'q str, Option<Columns>);

/// A SELECT's FROM, and whether it is the statement's own ([`Reader::lone`]).
#[derive(Default)]
struct From<'q> {
    items: Vec<Item<'q>>,
    lone: bool,
}

impl<'q> Reader<'q> {
    fn query(&self, q: &'q Query) -> Option<Columns> {
        // A FOR XML and a FOR JSON write the rows as one document.
        if q.for_clause.is_some() {
            return None;
        }
        if let Some(known) = self.known.borrow().get(&std::ptr::from_ref(q)) {
            return known.clone();
        }
        self.known.borrow_mut().insert(q, None);
        let columns = self.body(&q.body);
        self.known.borrow_mut().insert(q, columns.clone());
        columns
    }

    fn body(&self, set: &'q SetExpr) -> Option<Columns> {
        match set {
            SetExpr::Select(s) => self.select(s),
            SetExpr::Query(q) => self.query(q),
            SetExpr::SetOperation { left, op, right, .. } => {
                let (left, right) = (self.body(left)?, self.body(right)?);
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
                let column = |at: usize| any_of(values.rows.iter().map(|row| self.expr(row.content.get(at)?, &From::default())));
                Some((0..width).map(|at| (String::new(), column(at))).collect())
            }
            _ => None,
        }
    }

    fn select(&self, s: &'q Select) -> Option<Columns> {
        let items: Vec<Item> = s.from.iter().flat_map(|from| std::iter::once(&from.relation).chain(from.joins.iter().map(|join| &join.relation))).map(|factor| self.item(factor)).collect();
        let from = From { items, lone: self.lone.is_some_and(|lone| std::ptr::eq(lone, s)) };
        let mut out = Vec::with_capacity(s.projection.len());
        for item in &s.projection {
            match item {
                SelectItem::UnnamedExpr(e) => {
                    let name = match e {
                        Expr::Identifier(name) => name.value.clone(),
                        Expr::CompoundIdentifier(parts) => parts.last()?.value.clone(),
                        _ => String::new(),
                    };
                    out.push((name, self.expr(e, &from)));
                }
                SelectItem::ExprWithAlias { expr, alias } => out.push((alias.value.clone(), self.expr(expr, &from))),
                SelectItem::Wildcard(_) => {
                    for (_, columns) in &from.items {
                        out.extend(columns.clone()?);
                    }
                }
                SelectItem::QualifiedWildcard(SelectItemQualifiedWildcardKind::ObjectName(name), _) => {
                    let [ObjectNamePart::Identifier(name)] = name.0.as_slice() else { return None };
                    out.extend(from.items.iter().find(|(item, _)| *item == name.value)?.1.clone()?);
                }
                _ => return None,
            }
        }
        Some(out)
    }

    /// An item of a FROM. A name a database compares without case is read as written alone, and another
    /// writing of it as a table's.
    fn item(&self, factor: &'q TableFactor) -> Item<'q> {
        let renamed = |columns: Option<Columns>, alias: Option<&TableAlias>| match alias.filter(|alias| !alias.columns.is_empty()) {
            Some(alias) => columns.filter(|columns| columns.len() == alias.columns.len()).map(|columns| columns.into_iter().zip(&alias.columns).map(|((_, values), name)| (name.name.value.clone(), values)).collect()),
            None => columns,
        };
        match factor {
            TableFactor::Table { name, alias, args: None, .. } => {
                let [ObjectNamePart::Identifier(table)] = name.0.as_slice() else { return (alias.as_ref().map_or("", |alias| &alias.name.value), None) };
                let cte = self.ctes[..self.sees.get()].iter().position(|cte| cte.alias.name.value == table.value);
                let columns = cte.and_then(|at| {
                    let around = self.sees.replace(at + 1);
                    let columns = renamed(self.query(&self.ctes[at].query), Some(&self.ctes[at].alias));
                    self.sees.set(around);
                    renamed(columns, alias.as_ref())
                });
                (alias.as_ref().map_or(&table.value, |alias| &alias.name.value), columns)
            }
            TableFactor::Derived { subquery, alias, .. } => (alias.as_ref().map_or("", |alias| &alias.name.value), renamed(self.query(subquery), alias.as_ref())),
            _ => ("", None),
        }
    }

    fn expr(&self, e: &'q Expr, from: &From<'q>) -> Values {
        match e {
            Expr::Nested(inner) | Expr::Collate { expr: inner, .. } => self.expr(inner, from),
            Expr::Value(v) => Some(match &v.value {
                Value::Null => Vec::new(),
                Value::Number(n, _) if n.bytes().all(|b| b.is_ascii_digit()) => vec![Literal::Number(n.clone())],
                // A backslash at the end of a line joins it to the next.
                Value::NationalStringLiteral(s) | Value::SingleQuotedString(s) if s.contains("\\\n") || s.contains("\\\r") => return None,
                Value::NationalStringLiteral(s) => vec![Literal::Text(s.clone())],
                Value::SingleQuotedString(s) if s.is_ascii() => vec![Literal::Text(s.clone())],
                _ => return None,
            }),
            Expr::UnaryOp { op: UnaryOperator::Minus, expr } => match self.expr(expr, &From::default())?.as_slice() {
                [Literal::Number(n)] if !n.starts_with('-') => Some(vec![Literal::Number(format!("-{n}"))]),
                _ => None,
            },
            Expr::Case { conditions, else_result, .. } => any_of(conditions.iter().map(|when| self.expr(&when.result, from)).chain(else_result.as_deref().map(|e| self.expr(e, from)))),
            Expr::Function(f) => {
                let args = arguments(f)?;
                let picked: &[&Expr] = match (f.name.to_string().to_ascii_lowercase().as_str(), args.as_slice()) {
                    ("coalesce" | "greatest" | "least", args) => args,
                    ("nullif", [of, _]) => std::slice::from_ref(of),
                    ("iif", [_, args @ ..]) if args.len() == 2 => args,
                    ("min" | "max", [_]) => &args,
                    _ => return None,
                };
                any_of(picked.iter().map(|e| self.expr(e, from)))
            }
            Expr::Subquery(q) => self.query(q)?.swap_remove(0).1,
            // The server refuses a bare name two items have a column of.
            Expr::Identifier(name) => self.column(e, from, None, &name.value),
            Expr::CompoundIdentifier(parts) => match parts.as_slice() {
                [item, name] => self.column(e, from, Some(&item.value), &name.value),
                _ => None,
            },
            _ => None,
        }
    }

    /// The values of the column `e` names, of the one item that goes by `item`, where it writes one, a query
    /// gives a column of the name to, or else of a table.
    fn column(&self, e: &Expr, from: &From, item: Option<&str>, name: &str) -> Values {
        let mut found = from.items.iter().filter(|(named, _)| item.is_none_or(|item| item == *named)).filter_map(|(_, columns)| columns.as_ref()).flatten().filter(|(column, _)| column == name);
        match (found.next(), found.next()) {
            (Some((_, values)), None) => values.clone(),
            (None, _) if from.lone => self.listed.get(&e.to_string()).cloned(),
            _ => None,
        }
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

    fn held(sql: &str) -> Option<Vec<Option<Vec<String>>>> {
        let statement = crate::batch::parse(sql).unwrap().pop().unwrap();
        let text = |value: Literal| match value {
            Literal::Text(s) => format!("'{s}'"),
            Literal::Number(n) => n,
            Literal::Boolean(b) => b.to_string(),
        };
        Some(columns(&statement, None, true)?.0.into_iter().map(|values| values.map(|values| values.into_iter().map(text).collect())).collect())
    }

    fn v(values: &[&str]) -> Option<Vec<String>> {
        Some(values.iter().map(|s| s.to_string()).collect())
    }

    #[test]
    fn each_constant_a_statement_writes() {
        assert_eq!(held("select 'user' as kind, 1 as n, -2 as m, null as z, k = N'é', 1.5 as d, 'é' as e, id from users"), Some(vec![v(&["'user'"]), v(&["1"]), v(&["-2"]), v(&[]), v(&["'é'"]), None, None, None]));
        assert_eq!(held("select 'user' as kind, id from users union all select 'org', id from orgs"), Some(vec![v(&["'user'", "'org'"]), None]));
        assert_eq!(held("select 'a' as k except select 'b'"), Some(vec![v(&["'a'"])]));
        assert_eq!(held("insert into users (name) output 'made' as did, inserted.id values ('x')"), Some(vec![v(&["'made'"]), None]));
        // The rows of a FOR JSON are one document, and a `*` over a table is columns of its own.
        assert_eq!(held("select 'a' as k for json path"), None);
        assert_eq!(held("select 'a' as k, (select 'b' as v for json path) as j"), Some(vec![v(&["'a'"]), None]));
        assert_eq!(held("select 'a' as k, * from users"), None);
    }

    #[test]
    fn an_expression_holds_what_it_picks_from() {
        assert_eq!(held("select case when id = 1 then 'a' else 'b' end as c, iif(id = 1, 'a', 'c') as i, coalesce(null, 'a') as o, nullif('a', @x) as n, min('a') as m, (select 'q') as q, isnull('a', 'bcd') as s, upper('a') as u from t"), Some(vec![v(&["'a'", "'b'"]), v(&["'a'", "'c'"]), v(&["'a'"]), v(&["'a'"]), v(&["'a'"]), v(&["'q'"]), None, None]));
        assert_eq!(held("with feed as (select 'post' as kind, id from posts union all select 'note', id from notes) select f.kind, id, kind from feed f"), Some(vec![v(&["'post'", "'note'"]), None, v(&["'post'", "'note'"])]));
        assert_eq!(held("with a (k) as (select 'x'), b as (select k from a) select * from b"), Some(vec![v(&["'x'"])]));
        assert_eq!(held("select v.k, d.* from (values ('a', 1), ('b', 2)) v (k, n) join (select 3 as three) d on d.three = v.n"), Some(vec![v(&["'a'", "'b'"]), v(&["3"])]));
        // A WITH query sees none after it, whose name is a table's there.
        assert_eq!(held("with a as (select kind from posts), posts as (select 'x' as kind) select a.kind, p.kind from a cross join posts p"), Some(vec![None, v(&["'x'"])]));
        assert_eq!(held("select 'a\\\nb' as k, N'a\\\r\nb' as n, 'a\\b' as b"), Some(vec![None, None, v(&["'a\\b'"])]));
        // A query that reads itself, and a table's column.
        assert_eq!(held("with r as (select 'a' as k union all select k from r) select k from r"), Some(vec![None]));
        assert_eq!(held("select kind, (select kind from posts) as other from posts cross join (select 'x' as kind) d"), Some(vec![v(&["'x'"]), None]));
    }
}
