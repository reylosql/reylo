//! The columns a table's CHECKs hold to a value in the rows a SELECT keeps, on SQL Server, and the
//! filtered indexes that hold every row a statement keeps ([`reylo_engine_core::implied`] has the
//! rules every database shares).
//!
//! One reader takes a CHECK or an index's filter, as the catalog prints it (`([kind]<>'service' OR
//! [name] IS NOT NULL)`), the WHERE and a join's ON to the same [`Condition`]. A literal reads only
//! beside a column whose type compares with it as written: a string with a string, a whole number
//! with an integer or a `bit`. SQL Server reads a date by the session's DATEFORMAT, and converts an
//! integer beside a `real` to one, which holds fewer digits.

use crate::branches::When;
use crate::cardinality::{column_of, same_name, Column, Keys, Lookup};
use crate::nulls::{filtered, item_expr, lone_select, parse_ref, strip};
use reylo_engine_core::implied::{self as rules, held, implied, Condition};
use reylo_engine_core::literal::{canonical_number, negative, Literal};
use sqlparser::ast::{BinaryOperator, Expr, Ident, JoinConstraint, JoinOperator, Query, Select, Statement, TableFactor, UnaryOperator, Value};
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

/// A column by its name in the catalog, with what its type compares with. None for a computed one,
/// which a row may give two values.
fn typed(column: &Column) -> Option<(String, Compares)> {
    let compares = match column.ty.as_str() {
        "char" | "varchar" | "nchar" | "nvarchar" if !column.collation.as_deref().is_some_and(tells_apart) => Compares::Neither,
        "char" | "varchar" => Compares::Strings { unicode: false },
        "nchar" | "nvarchar" => Compares::Strings { unicode: true },
        "bit" | "tinyint" | "smallint" | "int" | "bigint" => Compares::Integers,
        _ => Compares::Neither,
    };
    (!column.computed).then(|| (column.name.clone(), compares))
}

/// Whether each row of `table` that a lookup returns meets a unique index's `filter`, by its WHERE,
/// its inner joins' ONs and, for the table a left join joins, that join's: a row it made one of NULLs
/// is none of the table's. A column that equals anything holds a value, which is all
/// `([code] IS NOT NULL)` asks.
pub(crate) fn filter_met(filter: &str, table: usize, lookup: &Lookup, keys: &Keys) -> bool {
    let named = |name: &str| typed(keys.columns.iter().find(|c| c.table == table && same_name(&c.name, name, Some(keys)))?);
    let own = |e: &Expr, scope: usize| column_of(e, &lookup.tables[..scope], Some(keys)).filter(|(t, _)| *t == table).and_then(|(_, name)| named(name));
    let tests = lookup.tests.iter().filter(|test| test.only.is_none_or(|only| only == table));
    let equal = lookup.equal.iter().filter(|(t, _, _)| *t == table).filter_map(|(_, name, _)| named(name));
    let facts: Vec<Condition> = tests.map(|test| condition(test.condition, &|e| own(e, test.scope))).chain(equal.map(|(name, _)| Condition::holds(name))).collect();
    let of_index = |e: &Expr| match strip(e) {
        Expr::Identifier(name) => named(&name.value),
        _ => None,
    };
    implied(&condition(&parse_ref(filter), &of_index), &facts)
}

/// The name that qualifies the columns of a table a lone SELECT reads. It is a table of the session's
/// database as it is now, not a variable of the batch's (`@t`, where a table may be named `[@t]`), not `FOR SYSTEM_TIME`, whose history no CHECK tested, and not under a hint
/// that reads rows a CHECK is yet to refuse ([`crate::reads::uncommitted`]). Under a WITH query a
/// one-part name may be the query's, whose name a collation compares.
fn item<'a>(q: &Query, table: &'a TableFactor) -> Option<&'a str> {
    let TableFactor::Table { name, alias, args: None, with_hints, version: None, .. } = table else { return None };
    let table = name.0.last()?.as_ident().filter(|name| !crate::reads::variable(name))?;
    let named = alias.as_ref().map_or(table, |a| &a.name);
    let read = !crate::reads::uncommitted(with_hints) && name.0.len() <= 2 && (name.0.len() == 2 || q.with.is_none()) && alias.as_ref().is_none_or(|a| a.columns.is_empty());
    read.then_some(&named.value)
}

/// The tables a SELECT joins, in order, each with whether a left join may make its row one of NULLs,
/// and the tests every row the SELECT returns passed, each with how many of the tables it may name:
/// its WHERE, and each inner join's ON, since no left join after it nulls a table it joined. A left
/// join's ON holds only of the rows it matched, so it is no test. Any other join has no [`Keys`].
fn joined(s: &Select) -> Option<(Vec<(&TableFactor, bool)>, Vec<(usize, &Expr)>)> {
    let [from] = s.from.as_slice() else { return None };
    let (mut tables, mut tests) = (vec![(&from.relation, false)], s.selection.iter().map(|filter| (from.joins.len() + 1, filter)).collect::<Vec<_>>());
    for join in &from.joins {
        let outer = match &join.join_operator {
            JoinOperator::Join(JoinConstraint::On(on)) | JoinOperator::Inner(JoinConstraint::On(on)) => {
                tests.push((tables.len() + 1, on));
                false
            }
            JoinOperator::Left(JoinConstraint::On(_)) | JoinOperator::LeftOuter(JoinConstraint::On(_)) => true,
            _ => return None,
        };
        tables.push((&join.relation, outer));
    }
    Some((tables, tests))
}

/// A table a lone SELECT reads, by its place in the FROM, which is its place in `keys`, and the name its
/// columns go by.
struct Read<'r> {
    keys: &'r Keys,
    place: usize,
    item: &'r str,
    /// Whether a left join may make its row one of NULLs.
    outer: bool,
    checks: Vec<Condition>,
    /// What the SELECT's tests say of its row.
    facts: Vec<Condition>,
}

impl Read<'_> {
    /// A column of the table, as an expression names it. A database whose collation tells case apart holds
    /// `Name` and `name` apart, so names compare as written. A name with no table is of the one that has a
    /// column of it: the server refuses it of two.
    fn own(&self, e: &Expr) -> Option<(String, Compares)> {
        let named = |name: &str| typed(self.keys.columns.iter().find(|c| c.table == self.place && c.name == name)?);
        let column = |name: &Ident| named(&name.value).filter(|_| crate::reads::names_column(name));
        match strip(e) {
            Expr::Identifier(name) => column(name),
            Expr::CompoundIdentifier(parts) if parts.len() == 2 && parts[0].value == self.item => column(&parts[1]),
            _ => None,
        }
    }
}

/// The tables with a CHECK that a lone SELECT reads. The CHECKs come with the `keys` its row count asks
/// for: none where it asks for none.
fn read<'r>(statement: &'r Statement, keys: &'r Keys) -> Vec<Read<'r>> {
    let mut out = Vec::new();
    let Some((q, s)) = lone_select(statement) else { return out };
    let Some((tables, tests)) = joined(s) else { return out };
    for (place, (table, outer)) in tables.into_iter().enumerate() {
        let definitions: Vec<&String> = keys.checks.iter().filter(|(table, _)| *table == place).map(|(_, definition)| definition).collect();
        let Some(item) = item(q, table).filter(|_| !definitions.is_empty()) else { continue };
        let mut table = Read { keys, place, item, outer, checks: Vec::new(), facts: Vec::new() };
        for (_, test) in tests.iter().filter(|(named, _)| place < *named) {
            let mut strict = Vec::new();
            filtered(test, &mut strict);
            let holds = strict.into_iter().filter_map(|e| table.own(e)).map(|(name, _)| Condition::holds(name)).collect::<Vec<_>>();
            table.facts.push(condition(test, &|e| table.own(e)));
            table.facts.extend(holds);
        }
        table.checks = definitions.into_iter().map(|definition| condition(&parse_ref(definition), &|e| table.own(e))).collect();
        out.push(table);
    }
    out
}

/// The columns of a lone SELECT's list and those its expressions read, each as the statement writes it, and
/// the tables with a CHECK they are of.
pub(crate) struct Checked<'r> {
    tables: Vec<Read<'r>>,
    named: Vec<Expr>,
}

impl<'r> Checked<'r> {
    pub(crate) fn of(statement: &'r Statement, refs: &[String], keys: &'r Keys) -> Checked<'r> {
        let listed = lone_select(statement).into_iter().flat_map(|(_, s)| s.projection.iter().filter_map(item_expr)).map(|e| strip(e).clone());
        Checked { tables: read(statement, keys), named: listed.chain(refs.iter().map(|r| parse_ref(r))).collect() }
    }

    /// The ones a CHECK holds to a value in every row the SELECT returns, of those that take a branch of a
    /// `case` or an `iif` by `whens`.
    pub(crate) fn held(&self, whens: &[When]) -> HashSet<String> {
        self.tables.iter().flat_map(|table| {
            let own = |e: &Expr| table.own(e);
            let taken = whens.iter().flat_map(|when| {
                let condition = match when.base {
                    Some(base) => equal(base, when.test, &own).unwrap_or(Condition::Other),
                    None => condition(when.test, &own),
                };
                let mut strict = Vec::new();
                when.filtered(&mut strict);
                let holds: Vec<Condition> = strict.into_iter().filter_map(own).map(|(name, _)| Condition::holds(name)).collect();
                std::iter::once(if when.holds { condition } else { Condition::untrue(condition) }).chain(holds)
            });
            let facts: Vec<Condition> = table.facts.iter().cloned().chain(taken).collect();
            let held = held(&table.checks, &facts, table.outer);
            self.named.iter().filter(|e| table.own(e).is_some_and(|(name, _)| held.contains(&name))).map(|e| e.to_string()).collect::<Vec<_>>()
        }).collect()
    }
}

/// The whole numbers the CHECKs of the tables a lone SELECT reads list for each of their columns its
/// select list reads, as the statement writes it; where they are `tested`, but those its tests are FALSE of
/// ([`rules::passing`]), with whether one was.
pub(crate) fn listed(statement: &Statement, keys: &Keys, tested: bool) -> (HashMap<String, Vec<Literal>>, bool) {
    let (mut out, mut narrowed) = (HashMap::new(), false);
    let Some((_, s)) = lone_select(statement) else { return (out, narrowed) };
    for table in read(statement, keys) {
        let numbers = |values: &[Literal]| values.iter().all(|value| matches!(value, Literal::Number(_)));
        let lists = rules::listed(&table.checks, |_, values| numbers(values));
        let _ = sqlparser::ast::visit_expressions(&s.projection, |e| {
            if let Some((name, _)) = table.own(e).filter(|_| !lists.is_empty()) {
                if let Some((_, values)) = lists.iter().find(|(column, _)| *column == name) {
                    let passing = rules::passing(&name, values.clone(), if tested { &table.facts } else { &[] });
                    narrowed |= passing.len() < values.len();
                    out.insert(e.to_string(), passing);
                }
            }
            std::ops::ControlFlow::<()>::Continue(())
        });
    }
    (out, narrowed)
}

/// A CHECK or a WHERE as a condition of the table's row, whose columns `own` names.
fn condition(e: &Expr, own: &dyn Fn(&Expr) -> Option<(String, Compares)>) -> Condition {
    let read = |e: &Expr| condition(e, own);
    let known = match strip(e) {
        Expr::BinaryOp { left, op: BinaryOperator::And, right } => Some(Condition::All(vec![read(left), read(right)])),
        Expr::BinaryOp { left, op: BinaryOperator::Or, right } => Some(Condition::any(vec![read(left), read(right)])),
        Expr::UnaryOp { op: UnaryOperator::Not, expr } => Some(Condition::not(read(expr))),
        Expr::IsNull(of) => own(of).map(|(name, _)| Condition::Null(name)),
        Expr::IsNotNull(of) => own(of).map(|(name, _)| Condition::holds(name)),
        Expr::BinaryOp { left, op: BinaryOperator::Eq, right } => equal(left, right, own),
        Expr::BinaryOp { left, op: BinaryOperator::NotEq, right } => equal(left, right, own).map(Condition::not),
        Expr::InList { expr, list, negated } => one_of(expr, list, own).map(|of| if *negated { Condition::not(of) } else { of }),
        _ => None,
    };
    known.unwrap_or(Condition::Other)
}

/// `l = r` as [`condition`] reads it, which a simple `case` compares its operand with a value as too.
fn equal(l: &Expr, r: &Expr, own: &dyn Fn(&Expr) -> Option<(String, Compares)>) -> Option<Condition> {
    one_of(l, std::slice::from_ref(r), own).or_else(|| one_of(r, std::slice::from_ref(l), own))
}

fn one_of(of: &Expr, values: &[Expr], own: &dyn Fn(&Expr) -> Option<(String, Compares)>) -> Option<Condition> {
    let (name, compares) = own(of)?;
    Some(Condition::one_of(name, values.iter().map(|v| literal(v, compares)).collect::<Option<_>>()?))
}

/// A literal as a column that `compares` so reads it: a string is ASCII, the same characters in
/// every code page.
fn literal(e: &Expr, compares: Compares) -> Option<Literal> {
    let v = match strip(e) {
        Expr::Value(v) => v,
        Expr::UnaryOp { op: UnaryOperator::Minus, expr } if compares == Compares::Integers => return negative(literal(expr, compares)?),
        _ => return None,
    };
    match (&v.value, compares) {
        (Value::SingleQuotedString(s), Compares::Strings { .. }) | (Value::NationalStringLiteral(s), Compares::Strings { unicode: true }) if s.is_ascii() => Some(Literal::Text(s.clone())),
        (Value::Number(n, _), Compares::Integers) if n.bytes().all(|b| b.is_ascii_digit()) => canonical_number(n).map(Literal::Number),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use sqlparser::dialect::MsSqlDialect;
    use sqlparser::parser::Parser;

    fn parse(sql: &str) -> Statement {
        Parser::parse_sql(&MsSqlDialect {}, sql).unwrap().pop().unwrap()
    }

    /// What the catalog says of a table whose columns are `types`, each with its collation where it
    /// is not the default one, and whose CHECKs SQL Server 2022 prints as `definitions`.
    fn answered(definitions: &[&str], types: &[(&str, &str)]) -> Keys {
        joining(&[(definitions, types)])
    }

    /// The same of each table a SELECT joins.
    fn joining(tables: &[(&[&str], &[(&str, &str)])]) -> Keys {
        let rows = tables.iter().enumerate().flat_map(|(place, (definitions, types))| {
            let columns = types.iter().map(move |(name, ty)| {
                let (ty, collation) = ty.split_once(' ').unwrap_or((ty, "SQL_Latin1_General_CP1_CI_AS"));
                json!([place, null, name, ty, if ty.contains("char") { json!(collation) } else { json!(null) }, 0, null])
            });
            columns.chain(definitions.iter().map(move |d| json!([place, null, null, null, null, null, d])))
        });
        Keys::read(&rows.map(|row| row.as_array().unwrap().clone()).collect::<Vec<_>>())
    }

    fn held(sql: &str, keys: &Keys) -> Vec<String> {
        let mut held: Vec<String> = Checked::of(&parse(sql), &[], keys).held(&[]).into_iter().collect();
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
        // A word of the server's, a variable and a column of the same name.
        for (word, column) in [("user", "[user]"), ("t.identitycol", "t.[identitycol]"), ("t.$identity", "t.[$identity]"), ("@n", "[@n]")] {
            let name = column.trim_start_matches("t.").trim_matches(['[', ']']);
            let audits = answered(&[&format!("([{name}]<>'x' OR [note] IS NOT NULL)")], &[(name, "varchar"), ("note", "nvarchar")]);
            assert!(held(&format!("select note from audits t where {word} = 'x'"), &audits).is_empty(), "{word}");
            assert_eq!(held(&format!("select note from audits t where {column} = 'x'"), &audits), ["note"], "{column}");
        }
        // `[a]]b]` and `[a]]--b]` are columns of their own, and no test of `a`.
        let bracketed = answered(&["([a] IS NULL OR [note] IS NOT NULL)"], &[("a", "int"), ("a]b", "int"), ("a]--b", "int"), ("note", "nvarchar")]);
        assert!(held("select note from brk where [a]]b] = 1 and [a]]--b] = 1", &bracketed).is_empty());
        assert_eq!(held("select note from brk where [a] = 1", &bracketed), ["note"]);
        // An integer beside a `real` is one, and 16777217 is 16777216.
        assert!(held("select x from rl where r = 16777216", &answered(&["([r]=(16777217) OR [x] IS NOT NULL)"], &[("r", "real"), ("x", "nvarchar")])).is_empty());
        // A collation that takes `w` for `v`, and one of a language that takes no letter for another.
        for (collation, held_by) in [("Finnish_Swedish_CI_AI", &[][..]), ("Finnish_Swedish_CI_AS", &["name"][..]), ("Hungarian_CI_AS", &[][..]), ("French_CI_AI", &["name"][..])] {
            let kind = format!("varchar {collation}");
            assert_eq!(held("select name from wines where kind = 'vine'", &answered(&["([kind]='wine' OR [name] IS NOT NULL)"], &[("kind", &kind), ("name", "nvarchar")])), held_by, "{collation}");
        }
        // A column an expression reads, where the rules read it; a table with no CHECK.
        assert!(Checked::of(&parse("select upper(name) as shout from tokens where kind = 'service'"), &["name".to_string()], &tokens).held(&[]).contains("name"));
        assert!(held("select name from tokens where kind = 'service'", &answered(&[], &[])).is_empty());
    }

    #[test]
    fn a_check_holds_a_joined_tables_column_where_its_row_is_there() {
        let orgs: (&[&str], &[(&str, &str)]) = (&[], &[("id", "int"), ("name", "nvarchar")]);
        let members: (&[&str], &[(&str, &str)]) = (&["([nick] IS NOT NULL)", "([kind]<>'x' OR [note] IS NOT NULL)"], &[("org", "int"), ("kind", "varchar"), ("nick", "nvarchar"), ("note", "nvarchar")]);
        let second = joining(&[orgs, members, members]);
        for (from, held_by) in [
            ("join members m on m.org = o.id where m.kind = 'x'", &["m.nick", "m.note"][..]),
            ("join members m on m.org = o.id and m.kind = 'x'", &["m.nick", "m.note"]),
            ("left join members m on m.org = o.id where m.kind = 'x'", &["m.nick", "m.note"]),
            // A left join's own ON tests only the rows it matched.
            ("left join members m on m.org = o.id and m.kind = 'x' where o.id = 1", &[]),
            ("left join members m on m.org = o.id and m.kind = 'x' where m.org is not null", &["m.nick"]),
            // The WHERE may keep a row the left join made one of NULLs.
            ("left join members m on m.org = o.id where m.org is null", &[]),
            ("left join members m on m.org = o.id where m.kind = 'x' or o.id = 1", &[]),
            // An inner join after it keeps none where its ON needs a value of the row.
            ("left join members m on m.org = o.id join members n on n.org = m.org where o.id = 1", &["m.nick"]),
            ("left join members m on m.org = o.id join members n on n.org = o.id where o.id = 1", &[]),
            ("left join members m on m.org = o.id join members n on n.org = m.org or n.org = o.id", &[]),
            // A bare name in an ON is of a table joined by then, though a later one has it too.
            ("join members m on m.org = o.id and kind = 'x' join members n on n.org = m.org", &["m.nick", "m.note"]),
            ("join members n on n.org = o.id and kind = 'x' join members m on m.org = n.org", &["m.nick"]),
            // Rows of the table itself that a CHECK may be about to refuse, or of another it joins.
            ("join members m with (nolock) on m.org = o.id where m.kind = 'x'", &[]),
            ("with (nolock) join members m on m.org = o.id where m.kind = 'x'", &["m.nick", "m.note"]),
            ("right join members m on m.org = o.id where m.kind = 'x'", &[]),
        ] {
            assert_eq!(held(&format!("select m.nick, m.note from orgs o {from}"), &second), held_by, "{from}");
        }
        let first = joining(&[members, orgs]);
        assert_eq!(held("select m.nick, note from members m left join orgs o on o.id = m.org where kind = 'x'", &first), ["m.nick", "note"]);
        assert_eq!(held("select m.nick, note from members m left join orgs o on o.id = m.org and m.kind = 'x' where m.org = 1", &first), ["m.nick"]);
    }

    #[test]
    fn a_check_holds_a_column_of_a_table_as_it_is_now() {
        let tokens = answered(&["([kind]<>'service' OR [name] IS NOT NULL)"], &[("id", "int"), ("kind", "varchar"), ("name", "nvarchar")]);
        assert_eq!(held("select t.name from dbo.tokens t where t.kind = 'service'", &tokens), ["t.name"]);
        assert_eq!(held("select name from tokens with (updlock, readpast) where kind = 'service'", &tokens), ["name"]);
        for sql in [
            // A join with no ON, an aggregate of its own, and no table.
            "select t.name from tokens t, orgs o where t.kind = 'service'",
            "select max(name) as name from tokens where kind = 'service'",
            "select name from openjson('[]') with (kind varchar(10), name nvarchar(10)) where kind = 'service'",
            // What may be a WITH query of the table's name; history rows; columns the statement
            // renames; and another database's table.
            "with Tokens2 as (select 1 as id) select name from tokens where kind = 'service'",
            "select name from tokens for system_time as of '2015-01-01' where kind = 'service'",
            "select t.name from tokens as t (id, kind, name) where t.kind = 'service'",
            "select name from other.dbo.tokens where kind = 'service'",
            "select name from @tokens where kind = 'service'",
            // Rows no transaction has committed, which a CHECK may be about to refuse.
            "select name from tokens with (nolock) where kind = 'service'",
            "select name from tokens with (index(1), ReadUncommitted) where kind = 'service'",
            "select name from tokens (nolock) where kind = 'service'",
            "select t.name from tokens t (nolock) where t.kind = 'service'",
        ] {
            assert!(held(sql, &tokens).is_empty(), "{sql}");
        }
    }
}
