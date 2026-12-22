//! Which parameters may be bound wider than SQL Server deduced, and which the caller may pass
//! null for. As on the other databases, NULL is allowed for one cast to `nullable(…)` and one
//! written whole to a column that takes NULL, in an INSERT's VALUES or an UPDATE's SET. A test for
//! NULL (`:p is null`) or a fallback (`coalesce(:p, …)`) takes none on its own.

use crate::api::Scope;
use crate::host::{as_str, Host, Lazy};
use reylo_engine_core::host::as_bool;
use serde_json::{json, Value};
use sqlparser::ast::{AssignmentTarget, DeclareAssignment, Expr, Select, SelectItem, SetExpr, Statement, TableFactor, TableObject, Visit, Visitor};
use sqlparser::tokenizer::Location;
use std::collections::{HashMap, HashSet};
use std::ops::ControlFlow;

/// Each column of the table `@P1` names, whether it takes NULL, and its system type's name
/// (`varchar`, `int`, which [`crate::nulls::checked`] reads), for a user table of this database alone. A view's columns are left out: whether one takes NULL is the base table's, which
/// a column of an outer join's side reports as nullable all the same. A name with a database part
/// has an object id of that database's.
pub const TABLE_COLUMNS: &str = "select c.name, c.is_nullable, type_name(c.system_type_id) from sys.columns c where c.object_id = object_id(@P1) and parsename(@P1, 3) is null and parsename(@P1, 4) is null and objectproperty(c.object_id, 'IsUserTable') = 1";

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

/// The parameter a rewritten placeholder names (`@p_2` is the second parameter).
pub(crate) fn param<'a>(e: &Expr, order: &'a [String]) -> Option<&'a String> {
    match e {
        Expr::Nested(inner) => param(inner, order),
        Expr::Identifier(i) if i.quote_style.is_none() => {
            let n = i.value.strip_prefix("@p_")?;
            if !matches!(n.as_bytes().first(), Some(b'1'..=b'9')) {
                return None;
            }
            order.get(n.parse::<usize>().ok()?.checked_sub(1)?)
        }
        _ => None,
    }
}

/// Match OPENJSON's direct first argument, not its path, even if the batch does not parse.
pub fn openjson(sql: &str, index: usize) -> bool {
    use sqlparser::dialect::MsSqlDialect;
    use sqlparser::keywords::Keyword;
    use sqlparser::tokenizer::{Token, Tokenizer};

    let Ok(mut tokens) = Tokenizer::new(&MsSqlDialect {}, &crate::batch::text(sql)).tokenize() else { return false };
    tokens.retain(|t| !matches!(t, Token::Whitespace(_)));
    let name = format!("@p_{}", index + 1);
    tokens.iter().enumerate().any(|(i, token)| {
        if !matches!(token, Token::Word(w) if w.keyword == Keyword::OPENJSON) || (i > 0 && tokens[i - 1] == Token::Period) {
            return false;
        }
        let mut rest = tokens[i + 1..].iter().peekable();
        if rest.next() != Some(&Token::LParen) {
            return false;
        }
        let mut depth = 0;
        while rest.next_if(|t| **t == Token::LParen).is_some() {
            depth += 1;
        }
        matches!(rest.next(), Some(Token::Word(w)) if w.quote_style.is_none() && w.value == name)
            && (0..depth).all(|_| rest.next() == Some(&Token::RParen))
            && matches!(rest.next(), Some(Token::Comma | Token::RParen))
    })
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
/// not int. A predicate can change which rows match but never the types of the projected columns.
/// Other uses must go straight into a cast, column, variable or procedure parameter.
pub fn widenable(statements: &[Statement], rewritten: &crate::lex::Rewritten) -> HashSet<String> {
    use sqlparser::ast::BinaryOperator::{Eq, Gt, GtEq, Lt, LtEq, NotEq};

    #[derive(Default)]
    struct Fixed {
        locations: HashSet<Location>,
        aliases: HashSet<Location>,
        predicate_depth: usize,
    }
    impl Fixed {
        fn mark(&mut self, mut e: &Expr) {
            while let Expr::Nested(inner) = e {
                e = inner;
            }
            if let Expr::Identifier(i) = e {
                self.locations.insert(i.span.start);
            }
        }
    }
    impl Visitor for Fixed {
        type Break = ();

        fn pre_visit_statement(&mut self, s: &Statement) -> ControlFlow<()> {
            match s {
                Statement::Declare { stmts } => {
                    for d in stmts {
                        if let Some(DeclareAssignment::MsSqlAssignment(value)) = &d.assignment {
                            self.mark(value);
                        }
                    }
                }
                Statement::Execute { name: Some(_), parameters, .. } => {
                    for value in parameters {
                        self.mark(value);
                    }
                }
                _ => writes(s, |_, value| self.mark(value)),
            }
            ControlFlow::Continue(())
        }

        fn pre_visit_table_factor(&mut self, table: &TableFactor) -> ControlFlow<()> {
            // The path selects rows, not the types of OPENJSON's columns.
            if let TableFactor::OpenJsonTable { json_path: Some(path), .. } = table {
                self.locations.insert(path.span.start);
            }
            ControlFlow::Continue(())
        }

        fn pre_visit_select(&mut self, select: &Select) -> ControlFlow<()> {
            // sqlparser reads SELECT 'name' = expr as equality, not an alias assignment.
            for item in &select.projection {
                if let SelectItem::UnnamedExpr(Expr::BinaryOp { op: Eq, left, .. }) = item {
                    if let Expr::Value(v) = left.as_ref() {
                        self.aliases.insert(v.span.start);
                    }
                }
            }
            ControlFlow::Continue(())
        }

        fn pre_visit_expr(&mut self, e: &Expr) -> ControlFlow<()> {
            if let Expr::BinaryOp { op: Eq, left, .. } = e {
                if matches!(left.as_ref(), Expr::Value(v) if self.aliases.contains(&v.span.start)) && self.predicate_depth == 0 {
                    return ControlFlow::Continue(());
                }
            }
            // Include the whole predicate, for example the concatenation in LIKE '%' + :term + '%'.
            if self.predicate_depth > 0 || matches!(e,
                Expr::BinaryOp { op: Eq | NotEq | Gt | GtEq | Lt | LtEq, .. }
                | Expr::Like { .. } | Expr::InList { .. } | Expr::InSubquery { .. } | Expr::Between { .. }
                | Expr::IsNull(_) | Expr::IsNotNull(_) | Expr::IsDistinctFrom(..) | Expr::IsNotDistinctFrom(..)
                | Expr::Exists { .. } | Expr::AnyOp { .. } | Expr::AllOp { .. }
            ) {
                self.predicate_depth += 1;
                if let Expr::Identifier(i) = e {
                    self.locations.insert(i.span.start);
                }
            } else if let Expr::Cast { expr, .. } | Expr::Convert { expr, data_type: Some(_), .. } = e {
                self.mark(expr);
            }
            ControlFlow::Continue(())
        }

        fn post_visit_expr(&mut self, _: &Expr) -> ControlFlow<()> {
            self.predicate_depth = self.predicate_depth.saturating_sub(1);
            ControlFlow::Continue(())
        }
    }

    // Match each occurrence by position, not by name: a batch can also declare locals like
    // @p_01. The parser counts characters from one; the rewrite records byte offsets.
    let mut fixed = Fixed::default();
    for statement in statements {
        let _ = statement.visit(&mut fixed);
    }
    let mut safe: HashSet<_> = rewritten.order.iter().cloned().collect();
    let mut at = Location::new(1, 1);
    let mut last = 0;
    let text = crate::batch::text(&rewritten.sql);
    for token in &rewritten.tokens {
        for c in text[last..token.start].chars() {
            if c == '\n' {
                at.line += 1;
                at.column = 1;
            } else {
                at.column += 1;
            }
        }
        if !fixed.locations.contains(&at) {
            safe.remove(&token.name);
        }
        last = token.start;
    }
    safe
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
        let sql = "declare @p_02 int = 1;\nif :d = N'é' select datalength(:a + 'x'), cast(:b as varchar(10)) from t where x = :a and y = :b and [@p_1] = :c and @p_02 = 1";
        let lexed = lex(sql, crate::dialect::Dialect::Sqlserver).unwrap();
        let rewritten = rewrite(sql, &lexed, Target::AtNumbered);
        let statements = crate::batch::parse(&rewritten.sql).unwrap();
        assert_eq!(widenable(&statements, &rewritten), ["b".to_string(), "c".to_string(), "d".to_string()].into_iter().collect());
        assert!(widenable(&[], &rewritten).is_empty());
    }

    #[test]
    fn a_predicate_does_not_hide_a_use_in_the_result() {
        use crate::lex::{lex, rewrite, Target};
        let sql = "select bytes = datalength(:x + N'x'), 'other' = datalength(:y + N'y') from t where title like N'%' + :term + N'%' and len(:x) > 1 and lower(:name) = title and N'x' = :r";
        let rewritten = rewrite(sql, &lex(sql, crate::dialect::Dialect::Sqlserver).unwrap(), Target::AtNumbered);
        let statements = crate::batch::parse(&rewritten.sql).unwrap();
        assert_eq!(widenable(&statements, &rewritten), ["term".to_string(), "name".to_string(), "r".to_string()].into_iter().collect());
    }

    #[test]
    fn an_openjson_path_does_not_hide_another_use() {
        use crate::lex::{lex, rewrite, Target};
        let sql = "select datalength(:x + N'x') from openjson(concat(:doc, :part), :path) j cross apply openjson(j.value, :x) k where j.value = :term and k.value = :label";
        let rewritten = rewrite(sql, &lex(sql, crate::dialect::Dialect::Sqlserver).unwrap(), Target::AtNumbered);
        let statements = crate::batch::parse(&rewritten.sql).unwrap();
        assert_eq!(widenable(&statements, &rewritten), ["path".to_string(), "term".to_string(), "label".to_string()].into_iter().collect());
    }

    #[test]
    fn only_the_direct_openjson_document_gets_the_cast_hint() {
        let sql = "select * from OpEnJsOn(/*json*/ ((@p_1)), @p_2)";
        assert!(openjson(sql, 0));
        assert!(!openjson(sql, 1));
        for sql in ["select * from openjson(@p_01)", "select * from openjson([@p_1])", "select * from openjson((@p_1) + '[]')", "select * from dbo.openjson(@p_1)", "select 'openjson(@p_1)'"] {
            assert!(!openjson(sql, 0), "{sql}");
        }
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
