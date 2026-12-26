//! The columns a table's CHECKs hold to a value in the rows a SELECT keeps, on MySQL
//! ([`reylo_engine_core::implied`] has the rule every database shares).
//!
//! One reader takes a CHECK, as `information_schema` prints it, and the WHERE to the same
//! [`Condition`]. A literal reads only beside a column whose type compares with it
//! as written: a string with a VARCHAR, a TEXT or an ENUM, a whole number with an integer. Beside a
//! DOUBLE or a date, MySQL converts it (`24` and `2024` are one YEAR), and a CHAR's value is padded
//! or not by the session's SQL mode.

use crate::host::{Host, Lazy};
use crate::mysql::catalog_expr;
use crate::mysql_names::Reads;
use crate::mysql_nulls::{column, declared, flatten, from_names, merged, names_one, nulled, strict_in, strip};
use reylo_engine_core::implied::{self as rules, held, Condition};
use reylo_engine_core::literal::{canonical_number, negative, Literal};
use std::collections::HashMap;
use syntax::mysql::ast::{self, BinaryOperator, Expr, Query, SetExpr, TableFactor, UnaryOperator, Value};

/// What a column's type compares with as written.
#[derive(Clone, Copy, PartialEq)]
enum Compares {
    Strings,
    Integers,
    Neither,
}

/// Each table a SELECT's FROM names in the session's schema, by the name its columns are qualified
/// with, in lower case, and its own as written; never a WITH query.
fn items(q: &Query) -> Vec<(String, String)> {
    let SetExpr::Select(select) = q.body.as_ref() else { return Vec::new() };
    let ctes: Vec<&str> = declared(q).map(|(cte, _)| cte.alias.name.value.as_str()).collect();
    let mut factors = Vec::new();
    for item in &select.from {
        flatten(&item.relation, &mut factors);
        item.joins.iter().for_each(|join| flatten(&join.relation, &mut factors));
    }
    let table = |factor: &TableFactor| {
        let TableFactor::Table { name, alias, args: None, .. } = factor else { return None };
        let [ast::ObjectNamePart::Identifier(table)] = name.0.as_slice() else { return None };
        let read = crate::mysql_names::with_query(ctes.iter().copied(), &table.value) == Reads::Table;
        read.then(|| (alias.as_ref().map_or(&table.value, |a| &a.name.value).to_ascii_lowercase(), table.value.clone()))
    };
    factors.into_iter().filter_map(table).collect()
}

/// A table's enforced CHECKs, and what each of its columns compares with, by name in lower case.
struct Checked {
    checks: Vec<Expr>,
    columns: HashMap<String, Compares>,
}

impl Checked {
    fn of(table: &crate::mysql_tables::Table) -> Checked {
        let checks = table.checks.iter().filter_map(|text| catalog_expr(text)).collect();
        Checked { checks, columns: table.columns.iter().filter_map(|column| Some((column.name.clone(), compares(column)?))).collect() }
    }
}

/// The columns, each by its table's name in the FROM and its own, that the CHECKs of the tables `q`
/// reads hold to a value in every row its WHERE keeps. `q` declares every WITH query it may read, as
/// a derived table's own query does too ([`crate::mysql_derived::standalone`]).
pub(crate) fn columns(q: &Query, host: &Host) -> Lazy<Vec<Vec<String>>> {
    let named: Vec<String> = items(q).into_iter().map(|(_, table)| table).collect();
    let tables = crate::mysql_tables::of(host, &named)?;
    let read = named.into_iter().filter_map(|name| tables.get(&name).filter(|table| !table.checks.is_empty()).map(|table| (name, Checked::of(table)))).collect();
    Some(narrowed(q, &read))
}

/// What a column compares with: none for a virtual generated one, which each read computes again in
/// its own session, nor for a NOT NULL date, whose `is null` in a WHERE is a test for the zero date.
/// A string compares as written under a collation of no one language ([`common`]).
fn compares(column: &crate::mysql_tables::Column) -> Option<Compares> {
    let data_type = crate::mysql_tables::data_type(&column.column_type);
    let compares = match data_type.as_str() {
        "varchar" | "tinytext" | "text" | "mediumtext" | "longtext" | "enum" if column.collation.as_deref().is_some_and(common) => Compares::Strings,
        "tinyint" | "smallint" | "mediumint" | "int" | "bigint" => Compares::Integers,
        _ => Compares::Neither,
    };
    let zero_date = matches!(data_type.as_str(), "date" | "datetime") && !column.nullable;
    (!zero_date && !column.is_virtual()).then_some(compares)
}

/// What an ENUM column holds beside its labels: MySQL stores it for a value the column does not list, outside
/// strict mode. No label a test names equals it, so the labels an `=` or an IN leaves are all a row holds,
/// where a `<>` leaves it too.
pub(crate) const UNLISTED: &str = "";

/// The values each column of `table` keeps to, by its name in lower case: the whole numbers its CHECKs list,
/// and an ENUM's labels with [`UNLISTED`]. A client reads a TINYINT(1) as a truth value, whatever numbers it
/// holds.
pub(crate) fn listed(table: &crate::mysql_tables::Table) -> Option<Vec<(String, Vec<Literal>)>> {
    let columns: Vec<&str> = table.columns.iter().filter(|column| column.column_type != "tinyint(1)" && compares(column) == Some(Compares::Integers)).map(|column| column.name.as_str()).collect();
    let own = |e: &Expr| column(e)?.pop().filter(|name| columns.contains(&name.as_str())).map(|name| (name, Compares::Integers));
    let checks: Vec<Condition> = table.checks.iter().filter(|_| !columns.is_empty()).filter_map(|text| catalog_expr(text)).map(|check| condition(&check, &own)).collect();
    let labels = table.columns.iter().filter(|column| crate::mysql_tables::data_type(&column.column_type) == "enum" && compares(column) == Some(Compares::Strings)).filter_map(|column| {
        let labels = crate::mysql_types::labels(&column.column_type)?;
        Some((column.name.clone(), labels.into_iter().chain([UNLISTED.to_string()]).map(Literal::Text).collect()))
    });
    let listed: Vec<_> = rules::listed(&checks, |_, _| true).into_iter().map(|(column, values)| (column.to_string(), values)).chain(labels).collect();
    (!listed.is_empty()).then_some(listed)
}

/// Which of `values`, a column's ([`listed`]), a row that passed each of `filters` may hold in it, where
/// `reads` tells the column from another ([`rules::passing`]).
pub(crate) fn passing<'e>(values: Vec<Literal>, filters: impl IntoIterator<Item = &'e Expr>, reads: &dyn Fn(&Expr) -> bool) -> Vec<Literal> {
    let compares = if matches!(values.first(), Some(Literal::Text(_))) { Compares::Strings } else { Compares::Integers };
    let own = |e: &Expr| reads(e).then(|| (String::new(), compares));
    let facts: Vec<Condition> = filters.into_iter().map(|filter| condition(filter, &own)).collect();
    rules::passing("", values, &facts)
}

/// Whether a collation takes two printable ASCII strings for one only by their case or the spaces
/// they end in, as each of a common character set's that is of no one language does (measured over
/// 26,715 strings on MySQL 8.4): `utf8mb4_lithuanian_ci` takes `ch` for `c`, and `utf8mb4_la_0900_ai_ci`
/// `i` for `j`.
fn common(collation: &str) -> bool {
    collation == "latin1_swedish_ci" || collation.split_once('_').is_some_and(|(set, rest)| ["utf8mb4", "utf8mb3", "utf8", "latin1", "ascii"].contains(&set) && ["0900", "general", "unicode", "bin"].contains(&rest.split('_').next().unwrap_or(rest)))
}

/// [`columns`], of the tables `read`, by name as written.
fn narrowed(q: &Query, read: &HashMap<String, Checked>) -> Vec<Vec<String>> {
    let SetExpr::Select(select) = q.body.as_ref() else { return Vec::new() };
    let (every, nulled) = (from_names(&select.from), nulled(&select.from));
    let (mut using, mut natural) = (Vec::new(), false);
    select.from.iter().for_each(|item| merged(item, &mut using, &mut natural));
    let mut out = Vec::new();
    for (item, table) in items(q) {
        let Some(Checked { checks, columns }) = read.get(&table) else { continue };
        let typed = |name: &String| Some((name.clone(), *columns.get(name)?));
        // A bare name is the one item's that has a column of it, but where a join merges two.
        let own = |parts: &[String]| match parts {
            [name] if !natural && !using.contains(name) => typed(name),
            [of, name] if *of == item && names_one(&every, of) => typed(name),
            _ => None,
        };
        let mut facts = Vec::new();
        if let Some(filter) = &select.selection {
            facts.push(condition(filter, &|e| own(&column(e)?)));
            facts.extend(strict_in(filter).iter().filter_map(|parts| own(parts)).map(|(name, _)| Condition::holds(name)));
        }
        let checks: Vec<Condition> = checks.iter().map(|check| condition(check, &|e| typed(column(e)?.last()?))).collect();
        out.extend(held(&checks, &facts, nulled.contains(&item)).into_iter().map(|name| vec![item.clone(), name]));
    }
    out
}

/// A CHECK or a WHERE as a condition of one table's row, whose columns `own` names.
fn condition(e: &Expr, own: &dyn Fn(&Expr) -> Option<(String, Compares)>) -> Condition {
    let read = |e: &Expr| condition(e, own);
    let one_of = |of: &Expr, values: &[Expr]| {
        let (name, compares) = own(of)?;
        Some(Condition::one_of(name, values.iter().map(|v| literal(v, compares)).collect::<Option<_>>()?))
    };
    let side = |e: &Expr| (read(e), own(e).map(|(name, _)| name));
    let equal = |l: &Expr, r: &Expr| one_of(l, std::slice::from_ref(r)).or_else(|| one_of(r, std::slice::from_ref(l))).unwrap_or_else(|| Condition::same(side(l), side(r)));
    let known = match strip(e) {
        Expr::BinaryOp { left, op: BinaryOperator::And, right } => Some(Condition::All(vec![read(left), read(right)])),
        Expr::BinaryOp { left, op: BinaryOperator::Or, right } => Some(Condition::any(vec![read(left), read(right)])),
        Expr::UnaryOp { op: UnaryOperator::Not, expr } => Some(Condition::not(read(expr))),
        Expr::IsNull(of) => own(of).map(|(name, _)| Condition::Null(name)),
        Expr::IsNotNull(of) => own(of).map(|(name, _)| Condition::holds(name)),
        Expr::BinaryOp { left, op: BinaryOperator::Eq, right } => Some(equal(left, right)),
        Expr::BinaryOp { left, op: BinaryOperator::NotEq, right } => Some(Condition::not(equal(left, right))),
        Expr::InList { expr, list, negated } => one_of(expr, list).map(|of| if *negated { Condition::not(of) } else { of }),
        // A test that is FALSE of NULL is an AND of one, whose NOT, true of NULL, is no test of the
        // column.
        Expr::IsTrue(of) => Some(Condition::All(vec![read(of)])),
        Expr::IsFalse(of) => Some(Condition::All(vec![Condition::not(read(of))])),
        Expr::IsNotTrue(of) => Some(Condition::untrue(read(of))),
        // An integer is true where it is not 0, and MySQL prints one so: `0 <> active`.
        of => own(of).filter(|(_, compares)| *compares == Compares::Integers).map(|(name, _)| Condition::not(Condition::OneOf(name, vec![Literal::Number("0".into())]))),
    };
    known.unwrap_or(Condition::Other)
}

/// A literal as a column that `compares` so reads it. A string is ASCII with no backslash, one
/// value in every session's SQL mode and character set but `swe7`, and MySQL prints a CHECK's with the
/// character set of the session that made it; a binary one compares its bytes.
fn literal(e: &Expr, compares: Compares) -> Option<Literal> {
    match (strip(e), compares) {
        (Expr::Prefixed { prefix, value }, Compares::Strings) if ["_utf8mb4", "_utf8mb3", "_utf8", "_latin1", "_ascii"].iter().any(|set| prefix.value.eq_ignore_ascii_case(set)) => literal(value, compares),
        (Expr::UnaryOp { op: UnaryOperator::Minus, expr }, Compares::Integers) => negative(literal(expr, compares)?),
        (Expr::Value(v), _) => match (&v.value, compares) {
            (Value::SingleQuotedString(s), Compares::Strings) if s.is_ascii() && !s.contains('\\') => Some(Literal::Text(s.clone())),
            (Value::Number(n, _), Compares::Integers) if n.bytes().all(|b| b.is_ascii_digit()) => canonical_number(n).map(Literal::Number),
            (Value::Boolean(b), Compares::Integers) => Some(Literal::Number(if *b { "1" } else { "0" }.into())),
            _ => None,
        },
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mysql_tables::fixture::table;
    use serde_json::json;

    fn query(sql: &str) -> Query {
        match crate::mysql::parse_default(sql).unwrap().pop() {
            Some(ast::Statement::Query(q)) => *q,
            other => panic!("{other:?}"),
        }
    }

    /// The columns `sql` reads that tables of these CHECKs and columns hold to a value.
    fn held(sql: &str) -> Vec<String> {
        // As MySQL 8.4 prints them in `information_schema.check_constraints`, each quote escaped once
        // more, under a session whose character set was latin1.
        let checked = |name: &str, checks: &[&str], columns: &[(&str, &str)]| {
            let table = checks.iter().fold(table(name, columns), |table, check| table.check(check));
            columns.iter().fold(table, |table, (name, _)| table.column(name, json!({ "collation": "utf8mb4_0900_ai_ci" })))
        };
        let tables = [
            checked(
                "tokens",
                &[r"((`kind` <> _latin1\'service\') or (`name` is not null))", r"((`kind` not in (_latin1\'user\',_latin1\'refresh\')) or (`user_id` is not null))", r"((`kind` = _latin1\'service\') = (`secret` is not null))"],
                &[("id", "int"), ("kind", "varchar(9)"), ("name", "varchar(9)"), ("secret", "varchar(9)"), ("user_id", "int")],
            ),
            checked(
                "members",
                &["((0 = `active`) or (`note` is not null))", "((0 <> `active`) or (`reason` is not null))", "((`deleted_at` is null) or (`deleted_by` is not null))", "(`nick` is not null)"],
                &[("id", "int"), ("active", "tinyint"), ("note", "varchar(9)"), ("reason", "varchar(9)"), ("deleted_at", "datetime"), ("deleted_by", "varchar(9)"), ("nick", "varchar(9)")],
            ),
            checked(
                "perks",
                &["((`tier` = 0) or (`perk` is not null))", r"((`label` <> _utf8mb4\'x\') or (`extra` is not null))", "((`year` <> 2024) or (`extra` is not null))", r"((`kind` not in (_utf8mb4\'user\',(_utf8mb4\'x\' collate utf8mb4_bin))) or (`extra` is not null))", "((`closed_at` is not null) or (`extra` is not null))"],
                &[("id", "int"), ("tier", "int"), ("perk", "varchar(9)"), ("extra", "varchar(9)"), ("year", "year"), ("kind", "varchar(9)"), ("label", "varchar(9)"), ("closed_at", "datetime")],
            )
            .column("label", json!({ "extra": "VIRTUAL GENERATED" }))
            .column("closed_at", json!({ "nullable": false })),
        ];
        let read = tables.into_iter().map(|table| table.read()).map(|table| (table.name.clone(), Checked::of(&table))).collect();
        let q = query(sql);
        narrowed(&q, &read).into_iter().map(|column| column.join(".")).collect()
    }

    #[test]
    fn a_check_holds_a_column_the_where_settles_it_for() {
        assert_eq!(held("select id, name, user_id from tokens where kind = 'service'"), ["tokens.name", "tokens.secret"]);
        assert_eq!(held("select t.user_id, t.name from tokens t where 'refresh' = t.kind"), ["t.user_id"]);
        assert_eq!(held("select note from members where active and deleted_at > ?"), ["members.deleted_by", "members.nick", "members.note"]);
        assert_eq!(held("select note from members where not active"), ["members.nick", "members.reason"]);
        assert_eq!(held("select note from members where active is true"), ["members.nick", "members.note"]);
        assert_eq!(held("select note from members where not (active is true)"), ["members.nick"]);
        assert_eq!(held("select perk from perks where tier = 2"), ["perks.perk"]);
        // A parameter's value, a year MySQL reads two ways, a column each read computes again, a list
        // one element's COLLATE compares, a binary string, and the zero date's test say nothing.
        for sql in ["select name from tokens where kind = ?", "select extra from perks where year = 2024", "select extra from perks where label = 'x'", "select extra from perks where kind = 'user'", "select name from tokens where kind = _binary'service'", "select extra from perks where closed_at is null"] {
            assert!(held(sql).is_empty(), "{sql}");
        }
    }

    #[test]
    fn a_collation_of_one_language_compares_no_string_as_written() {
        for collation in ["utf8mb4_0900_ai_ci", "utf8mb4_0900_as_cs", "utf8mb4_0900_bin", "utf8mb4_bin", "utf8mb4_general_ci", "utf8mb4_unicode_ci", "utf8mb4_unicode_520_ci", "utf8mb3_general_ci", "latin1_swedish_ci", "latin1_bin", "ascii_general_ci"] {
            assert!(common(collation), "{collation}");
        }
        for collation in ["utf8mb4_lithuanian_ci", "utf8mb4_hu_0900_ai_ci", "utf8mb4_la_0900_ai_ci", "utf8mb4_roman_ci", "utf8mb3_lithuanian_ci", "macce_general_ci", "swe7_bin", "binary", "gbk_chinese_ci"] {
            assert!(!common(collation), "{collation}");
        }
    }

    #[test]
    fn a_table_is_the_one_the_from_names() {
        // An outer join's row of NULLs passed no CHECK, unless the WHERE tests the row.
        assert!(held("select m.nick from tokens t left join members m on m.id = t.id").is_empty());
        assert_eq!(held("select m.nick from tokens t left join members m on m.id = t.id where m.active = 1"), ["m.nick", "m.note"]);
        // A bare name is the one table's that has the column, but where a join merges two of it.
        assert_eq!(held("select nick from tokens t join members m on m.id = t.id where kind = 'service'"), ["t.name", "t.secret", "m.nick"]);
        // A WITH query, a table of another case, and a derived table beside one of its name.
        for sql in [
            "with tokens as (select 'service' as kind, null as name) select name from tokens where kind = 'service'",
            "with \u{c4}pfel as (select 'service' as kind, null as name) select name from \u{e4}pfel where kind = 'service'",
            "select name from Tokens where kind = 'service'",
            "select T.name from tokens t join (select id, kind, name from perks) T on T.id = t.id where T.kind = 'service'",
        ] {
            assert!(held(sql).is_empty(), "{sql}");
        }
    }
}
