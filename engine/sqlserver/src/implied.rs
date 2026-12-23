//! The columns a table's CHECKs hold to a value in the rows a SELECT keeps, on SQL Server
//! ([`reylo_engine_core::implied`] has the rule every database shares).
//!
//! One reader takes a CHECK, as `sys.check_constraints` prints it (`([kind]<>'service' OR [name] IS
//! NOT NULL)`), and the WHERE to the same [`Condition`]. A literal reads only
//! beside a column whose type compares with it as written: a string with a string, a whole number
//! with an integer or a `bit`. SQL Server reads a date by the session's DATEFORMAT, and converts an
//! integer beside a `real` to one, which holds fewer digits.

use crate::nulls::{filtered, item_expr, lone_select, parse_ref, strip};
use reylo_engine_core::implied::{held, Condition};
use reylo_engine_core::literal::{canonical_number, Literal};
use serde_json::Value as Json;
use sqlparser::ast::{BinaryOperator, Expr, Query, Select, Statement, TableFactor, TableWithJoins, UnaryOperator, Value};
use std::collections::{HashMap, HashSet};

/// What a column's type compares with as written.
#[derive(Clone, Copy, PartialEq)]
enum Compares {
    /// A string, and one with an `N` only where the column is Unicode: beside a `varchar` it turns
    /// the comparison into a Unicode one, whose rules are its own.
    Strings { unicode: bool },
    Integers,
    Neither,
}

/// Whether a collation takes two printable ASCII strings for one only by their case or the spaces
/// they end in, as every one but these does (measured over 26,712 strings and each family's
/// collations on SQL Server 2022): Hungarian takes `ccs` for `cscs`, Welsh `f` for `g`,
/// SQL_Scandinavian `v` for `w`, and Maori and Mohawk drop a `-` or a `:`; and where they ignore
/// accents (`_AI`), Finnish_Swedish and Estonian take `v` for `w` and Frisian `i` for `y`.
fn tells_apart(collation: &str) -> bool {
    let names = |languages: &[&str]| languages.iter().any(|language| collation.contains(language));
    !names(&["Hungarian", "Welsh", "Maori", "Mohawk", "SQL_Scandinavian"]) && !(collation.contains("_AI") && names(&["Swedish", "Estonian", "Frisian"]))
}

/// The one table a lone SELECT reads, joined to none: the name its columns are qualified with, and
/// its own, as written. It is a table of the session's database as it is now, not `FOR SYSTEM_TIME`,
/// whose history no CHECK tested, and not under a hint that reads rows a CHECK is yet to refuse
/// ([`crate::reads::uncommitted`]). Under a WITH query a one-part name may be the query's, whose
/// name a collation compares.
fn item(q: &Query, s: &Select) -> Option<(String, String)> {
    let [TableWithJoins { relation: TableFactor::Table { name, alias, args: None, with_hints, version: None, .. }, joins }] = s.from.as_slice() else { return None };
    let named = alias.as_ref().map(|a| &a.name).or(name.0.last()?.as_ident())?;
    let read = joins.is_empty() && !crate::reads::uncommitted(with_hints) && name.0.len() <= 2 && (name.0.len() == 2 || q.with.is_none()) && alias.as_ref().is_none_or(|a| a.columns.is_empty());
    read.then(|| (named.value.clone(), name.to_string()))
}

/// The table, as written, whose CHECKs [`columns`] reads: the one a lone SELECT reads, where the row
/// count asks for its keys, whose answer carries them ([`crate::cardinality::looked_up`]).
pub(crate) fn table(statement: &Statement) -> Option<String> {
    let (q, s) = lone_select(statement)?;
    let (_, table) = item(q, s)?;
    (crate::cardinality::looked_up(statement).as_ref() == Some(&table)).then_some(table)
}

/// The columns of a lone SELECT's list and those its expressions read (`refs`), each as the
/// statement writes it, that the CHECKs of the table it reads hold to a value in every row its WHERE
/// keeps. `rows` are what [`crate::cardinality::UNIQUE_KEYS`] answered of [`table`].
pub(crate) fn columns(statement: &Statement, refs: &[String], rows: &[Vec<Json>]) -> HashSet<String> {
    let Some((q, s)) = lone_select(statement) else { return HashSet::new() };
    let Some((item, _)) = item(q, s) else { return HashSet::new() };
    let checks: Vec<&Vec<Json>> = rows.iter().filter(|row| row.first().is_some_and(Json::is_null)).collect();
    let columns: Vec<HashMap<String, String>> = checks.first().and_then(|row| serde_json::from_str(row.get(2)?.as_str()?).ok()).unwrap_or_default();
    // A database whose collation tells case apart holds `Name` and `name` apart, so names compare as
    // written.
    let typed = |name: &str| {
        let column = columns.iter().find(|c| c.get("n").is_some_and(|n| n == name))?;
        let compares = match column.get("t")?.to_ascii_lowercase().as_str() {
            "char" | "varchar" | "nchar" | "nvarchar" if !column.get("c").is_some_and(|c| tells_apart(c)) => Compares::Neither,
            "char" | "varchar" => Compares::Strings { unicode: false },
            "nchar" | "nvarchar" => Compares::Strings { unicode: true },
            "bit" | "tinyint" | "smallint" | "int" | "bigint" => Compares::Integers,
            _ => Compares::Neither,
        };
        Some((name.to_string(), compares))
    };
    let own = |e: &Expr| match strip(e) {
        Expr::Identifier(name) => typed(&name.value),
        Expr::CompoundIdentifier(parts) if parts.len() == 2 && parts[0].value == item => typed(&parts[1].value),
        _ => None,
    };
    let mut facts = Vec::new();
    if let Some(filter) = &s.selection {
        facts.push(condition(filter, &own));
        let mut strict = HashSet::new();
        filtered(filter, &mut strict);
        facts.extend(strict.iter().filter_map(|text| own(&parse_ref(text))).map(|(name, _)| Condition::holds(name)));
    }
    let checks: Vec<Condition> = checks.iter().filter_map(|row| Some(condition(&parse_ref(row.get(1)?.as_str()?), &own))).collect();
    let held = held(&checks, &facts, false);
    let read = s.projection.iter().filter_map(item_expr).map(|e| strip(e).clone()).chain(refs.iter().map(|r| parse_ref(r)));
    read.filter(|e| own(e).is_some_and(|(name, _)| held.contains(&name))).map(|e| e.to_string()).collect()
}

/// A CHECK or a WHERE as a condition of the table's row, whose columns `own` names.
fn condition(e: &Expr, own: &dyn Fn(&Expr) -> Option<(String, Compares)>) -> Condition {
    let read = |e: &Expr| condition(e, own);
    let one_of = |of: &Expr, values: &[Expr]| {
        let (name, compares) = own(of)?;
        Some(Condition::one_of(name, values.iter().map(|v| literal(v, compares)).collect::<Option<_>>()?))
    };
    let equal = |l: &Expr, r: &Expr| one_of(l, std::slice::from_ref(r)).or_else(|| one_of(r, std::slice::from_ref(l)));
    let known = match strip(e) {
        Expr::BinaryOp { left, op: BinaryOperator::And, right } => Some(Condition::All(vec![read(left), read(right)])),
        Expr::BinaryOp { left, op: BinaryOperator::Or, right } => Some(Condition::any(vec![read(left), read(right)])),
        Expr::UnaryOp { op: UnaryOperator::Not, expr } => Some(Condition::not(read(expr))),
        Expr::IsNull(of) => own(of).map(|(name, _)| Condition::Null(name)),
        Expr::IsNotNull(of) => own(of).map(|(name, _)| Condition::holds(name)),
        Expr::BinaryOp { left, op: BinaryOperator::Eq, right } => equal(left, right),
        Expr::BinaryOp { left, op: BinaryOperator::NotEq, right } => equal(left, right).map(Condition::not),
        Expr::InList { expr, list, negated } => one_of(expr, list).map(|of| if *negated { Condition::not(of) } else { of }),
        _ => None,
    };
    known.unwrap_or(Condition::Other)
}

/// A literal as a column that `compares` so reads it: a string is ASCII, the same characters in
/// every code page.
fn literal(e: &Expr, compares: Compares) -> Option<Literal> {
    let Expr::Value(v) = strip(e) else { return None };
    match (&v.value, compares) {
        (Value::SingleQuotedString(s), Compares::Strings { .. }) | (Value::NationalStringLiteral(s), Compares::Strings { unicode: true }) if s.is_ascii() => Some(Literal::Text(s.clone())),
        (Value::Number(n, _), Compares::Integers) if n.bytes().all(|b| b.is_ascii_digit()) => canonical_number(n).map(Literal::Number),
        _ => None,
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

    /// The rows [`crate::cardinality::UNIQUE_KEYS`] answers with for a table whose CHECKs SQL
    /// Server 2022 prints as `definitions`: its primary key's, and one for each CHECK.
    fn answered(definitions: &[&str], types: &[(&str, &str)]) -> Vec<Vec<Json>> {
        let types = serde_json::to_string(&types.iter().map(|(n, t)| match t.split_once(' ') {
            Some((t, c)) => serde_json::json!({ "n": n, "t": t, "c": c }),
            None if t.contains("char") => serde_json::json!({ "n": n, "t": t, "c": "SQL_Latin1_General_CP1_CI_AS" }),
            None => serde_json::json!({ "n": n, "t": t }),
        }).collect::<Vec<_>>()).unwrap();
        let key = serde_json::json!([1, "id", "int", null]);
        std::iter::once(key).chain(definitions.iter().map(|d| serde_json::json!([null, d, types, null]))).map(|row| row.as_array().unwrap().clone()).collect()
    }

    fn held(sql: &str, rows: &[Vec<Json>]) -> Vec<String> {
        let mut held: Vec<String> = columns(&parse(sql), &[], rows).into_iter().collect();
        held.sort();
        held
    }

    #[test]
    fn a_check_holds_a_column_the_where_settles_it_for() {
        let tokens = answered(
            &["([kind]<>'service' OR [name] IS NOT NULL)", "(NOT ([kind]='refresh' OR [kind]='user') OR [user_id] IS NOT NULL)", "([kind]='service' AND [secret] IS NOT NULL OR [kind]<>'service' AND [secret] IS NULL)"],
            &[("kind", "varchar"), ("name", "nvarchar"), ("secret", "nvarchar"), ("user_id", "int")],
        );
        let members = answered(
            &["([active]=(0) OR [note] IS NOT NULL)", "([deleted_at] IS NULL OR [deleted_by] IS NOT NULL)", "([nick] IS NOT NULL)", "([plan]=N'free' OR [card] IS NOT NULL)"],
            &[("active", "bit"), ("note", "nvarchar"), ("deleted_at", "datetime2"), ("deleted_by", "nvarchar"), ("nick", "nvarchar"), ("plan", "nvarchar"), ("card", "nvarchar")],
        );
        assert_eq!(held("select name, secret, user_id from tokens where kind = 'service' and user_id > 1", &tokens), ["name", "secret"]);
        assert_eq!(held("select t.user_id, t.name from tokens t where 'refresh' = t.kind", &tokens), ["t.user_id"]);
        assert_eq!(held("select t.user_id from tokens t where t.kind in ('refresh', 'user')", &tokens), ["t.user_id"]);
        assert_eq!(held("select note, deleted_by, nick from members where active = 1 and deleted_at > @p_1", &members), ["deleted_by", "nick", "note"]);
        assert_eq!(held("select card from members where [plan] = 'paid'", &members), ["card"]);
        // A parameter's value is unknown, an OR may not have tested the column, and an `N` beside a
        // `varchar` compares otherwise than the CHECK did.
        for sql in ["select name from tokens where kind = @p_1", "select name from tokens where kind = 'service' or id = 1", "select name from tokens where kind = N'service'", "select Name from tokens where kind = 'service'"] {
            assert!(held(sql, &tokens).is_empty(), "{sql}");
        }
        // An integer beside a `real` is one, and 16777217 is 16777216.
        assert!(held("select x from rl where r = 16777216", &answered(&["([r]=(16777217) OR [x] IS NOT NULL)"], &[("r", "real"), ("x", "nvarchar")])).is_empty());
        // A collation that takes `w` for `v`, and one of a language that takes no letter for another.
        for (collation, held_by) in [("Finnish_Swedish_CI_AI", &[][..]), ("Finnish_Swedish_CI_AS", &["name"][..]), ("Hungarian_CI_AS", &[][..]), ("French_CI_AI", &["name"][..])] {
            let kind = format!("varchar {collation}");
            assert_eq!(held("select name from wines where kind = 'vine'", &answered(&["([kind]='wine' OR [name] IS NOT NULL)"], &[("kind", &kind), ("name", "nvarchar")])), held_by, "{collation}");
        }
        // A column an expression reads, where the rules read it; a table with no CHECK; one with no key.
        assert!(columns(&parse("select upper(name) as shout from tokens where kind = 'service'"), &["name".to_string()], &tokens).contains("name"));
        assert!(held("select name from tokens where kind = 'service'", &answered(&[], &[])).is_empty());
        assert_eq!(held("select nick from members where id = 1", &answered(&["([nick] IS NOT NULL)"], &[("nick", "nvarchar")])[1..]), ["nick"]);
    }

    #[test]
    fn a_table_s_checks_are_read_where_its_keys_are_asked() {
        let table = |sql: &str| super::table(&parse(sql));
        assert_eq!(table("select name from tokens where kind = 'service'").as_deref(), Some("tokens"));
        assert_eq!(table("select t.name from dbo.tokens t where t.kind = 'service'").as_deref(), Some("dbo.tokens"));
        assert_eq!(table("select name from tokens with (updlock, readpast) where kind = 'service'").as_deref(), Some("tokens"));
        for sql in [
            // No row count asks for a key: no WHERE, a join, an aggregate of its own, no table.
            "select name from tokens",
            "select t.name from tokens t join orgs o on o.id = t.org where t.kind = 'service'",
            "select t.name from tokens t, orgs o where t.kind = 'service'",
            "select max(name) as name from tokens where kind = 'service'",
            "select name from openjson('[]') with (name nvarchar(10)) where name = 'a'",
            // What may be a WITH query of the table's name; history rows; columns the statement
            // renames; and another database's table.
            "with Tokens2 as (select 1 as id) select name from tokens where kind = 'service'",
            "select name from tokens for system_time as of '2015-01-01' where kind = 'service'",
            "select t.name from tokens as t (id, name) where t.name = 'service'",
            "select name from other.dbo.tokens where kind = 'service'",
            // Rows no transaction has committed, which a CHECK may be about to refuse.
            "select name from tokens with (nolock) where kind = 'service'",
            "select name from tokens with (index(1), ReadUncommitted) where kind = 'service'",
            "select name from tokens (nolock) where kind = 'service'",
            "select t.name from tokens t (nolock) where t.kind = 'service'",
        ] {
            assert_eq!(table(sql), None, "{sql}");
        }
    }
}
