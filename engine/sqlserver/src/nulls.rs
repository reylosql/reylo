//! Result columns SQL Server calls nullable and that are never NULL. The server's describe keeps a
//! column's own NOT NULL through joins and nulls what an outer join null-extends, and the engine
//! takes every column it calls NOT NULL as it is; but it calls most computed columns nullable,
//! `count(*)`, `n + 1` and `upper(name)` among them. The engine narrows those by rules over a
//! `sqlparser` tree of a lone SELECT's list:
//!
//! - a column the statement reads is never NULL where the server says so of it read alone, in the
//!   statement's own FROM and WHERE: the engine describes that probe ([`Plan::probe`]) where its
//!   answer can narrow a column, so an outer join's null-extended columns stay nullable;
//! - and where the WHERE's top-level conjuncts filter out its NULLs (`x = …`, `x is not null`,
//!   `x like …`, `x in (…)`, `x between …`);
//! - `count` and `count_big`, the ranking functions, `concat`, `isnumeric`, the clock and `newid`
//!   are never NULL, and so is a scalar subquery of one count that returns one row, which one whose
//!   count is a query's around it does not ([`crate::levels`]); `isnull(a, b)` is not where either is not, `coalesce(…)` where one argument is
//!   not, `iif(c, a, b)` and a `case` with an `else` where every result is not;
//! - a cast, arithmetic and a string function that is NULL only on a NULL argument (`upper`,
//!   `substring`, `dateadd`, …) are not where their arguments are not. SQL Server raises an error,
//!   not a NULL, on a division by zero or an overflow under `ANSI_WARNINGS` and `ARITHABORT`, which
//!   are on in every session SQL Server's drivers open, tedious's included;
//! - `sum`, `avg`, `min`, `max`, `checksum_agg` and `string_agg`, ordered or not, of values that are
//!   never NULL are not NULL where the group they read holds a row ([`groups`]), and windowed, as
//!   `first_value` and `last_value` are, where the window's frame holds the current row
//!   ([`holds_current_row`]).
//!
//! Under `GROUP BY ROLLUP`, `CUBE`, `GROUPING SETS` or `ALL` a grouped column is NULL in the rows
//! that sum others up, and `ALL` brings back groups no row of the WHERE reached
//! ([`crate::grouping`]): there the engine narrows nothing a column or an aggregate reads.
//!
//! A HAVING's count of `x` above zero is not taken to make `x` non-null in another aggregate:
//! SQL Server may evaluate an expression of a derived table again for each place that reads it.

use crate::grouping::Grouping;
use crate::levels::{Level, Levels};
use reylo_engine_core::types::Cardinality;
use sqlparser::ast::{BinaryOperator, CastKind, Expr, Function, FunctionArg, FunctionArgExpr, FunctionArguments, GroupByExpr, Query, Select, SelectItem, SetExpr, Statement, UnaryOperator, Value, WindowFrame, WindowFrameBound, WindowType};
use std::collections::HashSet;

/// What narrowing a statement needs from the server: the probe, and the columns it selects.
#[derive(Debug, Clone, Default)]
pub struct Plan {
    /// The statement's FROM and WHERE selecting each column its result's expressions read, which
    /// the engine describes as it describes the statement.
    pub probe: Option<String>,
    /// The columns the probe selects, each as the statement writes it.
    pub refs: Vec<String>,
    /// Whether the probe's answer can change a column's nullability, so that it is worth asking.
    pub decides: bool,
}

/// The lone SELECT the rules read: a query that is one SELECT with no wildcard, no `INTO` and no
/// `FOR JSON` or `FOR XML`, which make one column of every other.
fn lone_select(statement: &Statement) -> Option<(&Query, &Select)> {
    let Statement::Query(q) = statement else { return None };
    if q.for_clause.is_some() {
        return None;
    }
    let SetExpr::Select(s) = q.body.as_ref() else { return None };
    if s.into.is_some() || s.projection.iter().any(|i| matches!(i, SelectItem::Wildcard(_) | SelectItem::QualifiedWildcard(..))) {
        return None;
    }
    Some((q, s))
}

fn item_expr(item: &SelectItem) -> Option<&Expr> {
    match item {
        SelectItem::UnnamedExpr(e) | SelectItem::ExprWithAlias { expr: e, .. } => Some(e),
        _ => None,
    }
}

/// The probe of a statement whose list the rules read: its FROM and WHERE selecting each column
/// the list's expressions read where a rule looks at it. Reading the list asks `levels` where its
/// subqueries' aggregates belong, beside the probe, which is why it reads the list even where no
/// probe comes of it: [`never_null`] reads the same subqueries once every answer is in.
///
/// The probe only adds columns to those the WHERE already keeps no NULL of, and every rule is
/// never NULL of more columns where more are, so it decides an expression only where the rules
/// call it never NULL with every column it reads not NULL and not with the WHERE's alone. A column
/// the list names bare is decided by the statement's own describe, which reads it through the same
/// FROM. Until `levels` has every answer, a subquery's count may yet be one row's, and the probe is
/// asked as if it decides.
pub fn plan(statement: &Statement, levels: &Levels) -> Plan {
    let Some((q, s)) = lone_select(statement) else { return Plan::default() };
    let (g, nonempty) = groups(s);
    let filtered = filtered_by(s, g);
    let mut refs: Vec<String> = Vec::new();
    let mut decides = false;
    for item in &s.projection {
        if let Some(e) = item_expr(item) {
            let with_every = never_null_by(e, nonempty, levels, &mut |r| {
                let key = r.to_string();
                if !refs.contains(&key) {
                    refs.push(key);
                }
                true
            });
            let bare = matches!(e, Expr::Identifier(_) | Expr::CompoundIdentifier(_));
            decides |= with_every && !bare && !never_null_by(e, nonempty, levels, &mut |r| filtered.contains(&r.to_string()));
        }
    }
    if s.from.is_empty() || refs.is_empty() || g == Grouping::Sets {
        return Plan::default();
    }
    let decides = decides || levels.settled().is_none();
    let mut probe_select = s.clone();
    probe_select.projection = refs.iter().map(|r| SelectItem::UnnamedExpr(parse_ref(r))).collect();
    probe_select.distinct = None;
    probe_select.top = None;
    probe_select.group_by = GroupByExpr::Expressions(Vec::new(), Vec::new());
    probe_select.having = None;
    probe_select.qualify = None;
    let mut probe = q.clone();
    probe.body = Box::new(SetExpr::Select(Box::new(probe_select)));
    probe.order_by = None;
    probe.limit_clause = None;
    probe.fetch = None;
    Plan { probe: Some(probe.to_string()), refs, decides }
}

/// A column reference as the statement wrote it, back from its text.
fn parse_ref(text: &str) -> Expr {
    sqlparser::parser::Parser::new(&sqlparser::dialect::MsSqlDialect {})
        .try_with_sql(text)
        .and_then(|mut p| p.parse_expr())
        .unwrap_or_else(|_| Expr::Identifier(sqlparser::ast::Ident::new(text)))
}

/// Which result columns are never NULL by the rules, by position among `count` columns; none where
/// the statement is not one the rules read, or its list is not the result's.
pub fn never_null(statement: Option<&Statement>, plan: &Plan, probed: Option<&[bool]>, count: usize, levels: &Levels) -> Vec<bool> {
    never_null_checked(statement, plan, probed, count, levels, &HashSet::new())
}

/// [`never_null`], with what a table's CHECKs hold to a value besides (`checked`, what
/// [`checked`] found), which the analysis reads where it asked the catalog for the CHECKs.
pub(crate) fn never_null_checked(statement: Option<&Statement>, plan: &Plan, probed: Option<&[bool]>, count: usize, levels: &Levels, checked: &HashSet<String>) -> Vec<bool> {
    let none = vec![false; count];
    let Some((_, s)) = statement.and_then(lone_select) else { return none };
    if s.projection.len() != count {
        return none;
    }
    let (g, nonempty) = groups(s);
    // Each column the WHERE keeps no NULL of, each a table's CHECKs hold to a value in the rows
    // the WHERE keeps ([`checked`]), and each the probe described as not NULL.
    let mut known = filtered_by(s, g);
    known.extend(checked.iter().cloned());
    if let Some(probed) = probed.filter(|p| p.len() == plan.refs.len()) {
        known.extend(plan.refs.iter().zip(probed).filter(|(_, nullable)| !**nullable).map(|(r, _)| r.clone()));
    }
    s.projection
        .iter()
        .map(|item| match item_expr(item) {
            Some(e) if g != Grouping::Sets => never_null_by(e, nonempty, levels, &mut |r| known.contains(&r.to_string())),
            Some(e) => never_null_by(e, nonempty, levels, &mut |_| false),
            None => false,
        })
        .collect()
}

/// The columns a lone SELECT's WHERE keeps no NULL of in every row it returns: none where grouping
/// sets null a grouped column in the rows that sum others up.
fn filtered_by(s: &Select, g: Grouping) -> HashSet<String> {
    let mut out = HashSet::new();
    if let Some(w) = s.selection.as_ref().filter(|_| g != Grouping::Sets) {
        filtered(w, &mut out);
    }
    out
}

/// The columns the WHERE's top-level conjuncts keep no NULL of: a row where one is NULL makes the
/// conjunct unknown, and the WHERE drops it.
fn filtered(e: &Expr, out: &mut HashSet<String>) {
    let column = |e: &Expr, out: &mut HashSet<String>| {
        if let Expr::Identifier(_) | Expr::CompoundIdentifier(_) = strip(e) {
            out.insert(strip(e).to_string());
        }
    };
    match e {
        Expr::Nested(inner) => filtered(inner, out),
        Expr::BinaryOp { left, op: BinaryOperator::And, right } => {
            filtered(left, out);
            filtered(right, out);
        }
        Expr::BinaryOp { left, op: BinaryOperator::Eq | BinaryOperator::NotEq | BinaryOperator::Lt | BinaryOperator::LtEq | BinaryOperator::Gt | BinaryOperator::GtEq, right } => {
            column(left, out);
            column(right, out);
        }
        Expr::IsNotNull(x) => column(x, out),
        Expr::Like { expr, pattern, .. } => {
            column(expr, out);
            column(pattern, out);
        }
        Expr::InList { expr, .. } | Expr::Between { expr, .. } => column(expr, out),
        Expr::InSubquery { expr, negated: false, .. } => column(expr, out),
        _ => {}
    }
}

fn strip(e: &Expr) -> &Expr {
    match e {
        Expr::Nested(inner) => strip(inner),
        _ => e,
    }
}

/// How the lone SELECT groups its rows ([`crate::grouping`]), and whether each group it returns a
/// row of holds a row it read: the one reading the probe's plan and the rules that read its answer
/// both take. A plain `GROUP BY` makes a group only of rows. With none, the one group of all its
/// rows holds one where it reads no table and has no WHERE, so reads the one row a SELECT with no
/// FROM makes, or where its HAVING, which every row it returns passes, keeps only a group whose count
/// is above zero ([`least_count`]). No rule says it of a SELECT that groups by `ROLLUP`, `CUBE`,
/// `GROUPING SETS` or `ALL`, nor of one whose aggregates the engine does not see as its own.
pub(crate) fn groups(s: &Select) -> (Grouping, bool) {
    let g = crate::grouping::of(s, Level::Statement);
    let holds_a_row = match g {
        Grouping::Plain => true,
        Grouping::Whole => (s.from.is_empty() && s.selection.is_none()) || s.having.as_ref().is_some_and(|h| least_count(h) >= 1),
        Grouping::None | Grouping::Sets => false,
    };
    (g, holds_a_row)
}

/// The least number of rows a count of the group's rows ([`counts`]) finds in a group a HAVING
/// keeps: what a comparison of one with an integer lets through (`count(*) > 0`,
/// `1 <= count_big(id)`, `count(*) <> 0`, `count(*) between 1 and 9`), the most either side of an
/// AND asks for, the least either side of an OR does, and 0 for anything else.
fn least_count(e: &Expr) -> i64 {
    match strip(e) {
        Expr::BinaryOp { left, op: BinaryOperator::And, right } => least_count(left).max(least_count(right)),
        Expr::BinaryOp { left, op: BinaryOperator::Or, right } => least_count(left).min(least_count(right)),
        Expr::Between { expr, negated: false, low, .. } if counts(expr) => integer(low).unwrap_or(0),
        Expr::BinaryOp { left, op, right } => {
            // A literal on the left mirrors the comparison.
            let (mirrored, n) = match (counts(left), counts(right)) {
                (true, _) => (false, integer(right)),
                (_, true) => (true, integer(left)),
                _ => return 0,
            };
            match (op, mirrored, n) {
                (BinaryOperator::Gt, false, Some(n)) | (BinaryOperator::Lt, true, Some(n)) => n.saturating_add(1),
                (BinaryOperator::GtEq, false, Some(n)) | (BinaryOperator::LtEq, true, Some(n)) | (BinaryOperator::Eq, _, Some(n)) => n,
                (BinaryOperator::NotEq, _, Some(0)) => 1,
                _ => 0,
            }
        }
        _ => 0,
    }
}

/// Whether `e` is a count of its group's rows, of `*` or of anything: the built-in `count` or
/// `count_big`, with no window.
fn counts(e: &Expr) -> bool {
    matches!(strip(e), Expr::Function(f) if matches!(name_of(f).as_str(), "count" | "count_big") && f.over.is_none() && f.filter.is_none())
}

/// The value of an integer literal.
fn integer(e: &Expr) -> Option<i64> {
    match strip(e) {
        Expr::Value(v) => match &v.value {
            Value::Number(n, _) => n.parse().ok(),
            _ => None,
        },
        _ => None,
    }
}

/// Whether a window's frame clause makes a frame that holds the current row: one that starts at
/// or before it and ends at or after it, `0 preceding` and `0 following` being the current row.
/// With no clause the frame is the partition, or with an ORDER BY its rows up to the current row's
/// last peer, and holds it too.
fn holds_current_row(frame: &WindowFrame) -> bool {
    use WindowFrameBound::{CurrentRow, Following, Preceding};
    let current = |b: &WindowFrameBound| matches!(b, CurrentRow) || matches!(b, Preceding(Some(n)) | Following(Some(n)) if integer(n) == Some(0));
    (matches!(frame.start_bound, Preceding(_)) || current(&frame.start_bound)) && frame.end_bound.as_ref().is_none_or(|end| matches!(end, Following(_)) || current(end))
}

/// The functions that are never NULL.
const NEVER_NULL: &[&str] = &["count", "count_big", "concat", "isnumeric", "getdate", "getutcdate", "sysdatetime", "sysutcdatetime", "sysdatetimeoffset", "current_timestamp", "newid", "newsequentialid"];

/// The window functions that are never NULL: a row's rank or position in its partition.
const RANKING: &[&str] = &["row_number", "rank", "dense_rank", "ntile", "percent_rank", "cume_dist"];

/// The functions NULL only on a NULL argument: on any other they return a value or raise an error.
const STRICT: &[&str] = &[
    "upper", "lower", "ltrim", "rtrim", "trim", "reverse", "len", "datalength", "abs", "sign", "ceiling", "floor", "round", "replace", "substring", "left", "right", "charindex", "patindex", "year", "month", "day", "eomonth", "power", "square",
    "exp", "sqrt", "log", "log10", "datefromparts", "lower", "translate",
];

/// The functions whose first argument is a date part's keyword (`dateadd(day, …)`), which reads as
/// a column and is none.
const DATE_PART_FIRST: &[&str] = &["datepart", "datename", "dateadd", "datediff", "datediff_big", "datetrunc"];

/// The aggregates that are not NULL over a group of rows whose argument is never NULL.
const AGGREGATES: &[&str] = &["sum", "avg", "min", "max", "checksum_agg", "string_agg"];

/// The window functions that return a value of a row of their frame.
const FRAME_VALUES: &[&str] = &["first_value", "last_value"];

/// A built-in function's name, lowercased. T-SQL calls a user's scalar function by its schema too
/// (`dbo.upper(…)`), so a name with a schema is none of the built-ins these rules know.
pub(crate) fn name_of(f: &Function) -> String {
    match f.name.0.as_slice() {
        [only] => only.to_string().trim_matches(|c| c == '[' || c == ']').to_ascii_lowercase(),
        _ => String::new(),
    }
}

fn args(f: &Function) -> Vec<&Expr> {
    match &f.args {
        FunctionArguments::List(list) => list
            .args
            .iter()
            .filter_map(|a| match a {
                FunctionArg::Unnamed(FunctionArgExpr::Expr(e)) => Some(e),
                FunctionArg::Named { arg: FunctionArgExpr::Expr(e), .. } | FunctionArg::ExprNamed { arg: FunctionArgExpr::Expr(e), .. } => Some(e),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// Whether `e` is never NULL, `column` saying it of each column it reads where a rule looks at
/// one, and `levels` whose each subquery's aggregates are. Every argument a rule reads is asked,
/// even past one that decides it, so that a probe's plan sees every column.
fn never_null_by(e: &Expr, nonempty: bool, levels: &Levels, column: &mut dyn FnMut(&Expr) -> bool) -> bool {
    match e {
        Expr::Identifier(_) | Expr::CompoundIdentifier(_) => column(e),
        Expr::Value(v) => !matches!(v.value, Value::Null),
        Expr::Nested(inner) => never_null_by(inner, nonempty, levels, column),
        Expr::UnaryOp { op: UnaryOperator::Minus | UnaryOperator::Plus | UnaryOperator::BitwiseNot, expr } => never_null_by(expr, nonempty, levels, column),
        Expr::BinaryOp { left, op, right } if matches!(op, BinaryOperator::Plus | BinaryOperator::Minus | BinaryOperator::Multiply | BinaryOperator::Divide | BinaryOperator::Modulo | BinaryOperator::StringConcat | BinaryOperator::BitwiseAnd | BinaryOperator::BitwiseOr | BinaryOperator::BitwiseXor) => {
            let (l, r) = (never_null_by(left, nonempty, levels, column), never_null_by(right, nonempty, levels, column));
            l && r
        }
        Expr::Cast { kind: CastKind::Cast, expr, .. } => never_null_by(expr, nonempty, levels, column),
        Expr::Convert { is_try: false, expr, styles, .. } => {
            let operand = never_null_by(expr, nonempty, levels, column);
            let styles: Vec<bool> = styles.iter().map(|s| never_null_by(s, nonempty, levels, column)).collect();
            operand && styles.iter().all(|s| *s)
        }
        Expr::Case { conditions, else_result: Some(otherwise), .. } => {
            let results: Vec<bool> = conditions.iter().map(|c| never_null_by(&c.result, nonempty, levels, column)).collect();
            let otherwise = never_null_by(otherwise, nonempty, levels, column);
            otherwise && results.iter().all(|r| *r)
        }
        Expr::Function(f) => function(f, nonempty, levels, column),
        Expr::Subquery(q) => one_count(q, levels),
        _ => false,
    }
}

/// Whether a scalar subquery is one count that returns exactly one row on its face
/// ([`crate::cardinality::on_face`]): a count is never NULL.
fn one_count(q: &Query, levels: &Levels) -> bool {
    let SetExpr::Select(s) = q.body.as_ref() else { return false };
    let count = match s.projection.as_slice() {
        [SelectItem::UnnamedExpr(e) | SelectItem::ExprWithAlias { expr: e, .. }] => counts(e),
        _ => false,
    };
    count && q.for_clause.is_none() && crate::cardinality::on_face(q, s, levels) == Cardinality::One
}

fn function(f: &Function, nonempty: bool, levels: &Levels, column: &mut dyn FnMut(&Expr) -> bool) -> bool {
    let name = name_of(f);
    let name = name.as_str();
    if f.filter.is_some() {
        return false;
    }
    if NEVER_NULL.contains(&name) {
        return true;
    }
    if RANKING.contains(&name) {
        return f.over.is_some();
    }
    let args = args(f);
    let mut each = |from: usize| -> Vec<bool> { args.iter().skip(from).map(|a| never_null_by(a, nonempty, levels, column)).collect() };
    match name {
        "isnull" | "coalesce" => {
            let each = each(0);
            each.iter().any(|a| *a)
        }
        "iif" if args.len() == 3 => {
            let each = each(1);
            each.iter().all(|a| *a)
        }
        _ if STRICT.contains(&name) && f.over.is_none() => {
            let each = each(0);
            !each.is_empty() && each.iter().all(|a| *a)
        }
        _ if DATE_PART_FIRST.contains(&name) && f.over.is_none() => {
            let each = each(1);
            !each.is_empty() && each.iter().all(|a| *a)
        }
        _ if AGGREGATES.contains(&name) || (FRAME_VALUES.contains(&name) && f.over.is_some()) => {
            // Over a frame that holds the current row, or a group that holds a row, it reads at
            // least one value. A window that names another takes its partition, order and frame
            // from that one's definition, which is not looked up here.
            let reads_a_row = match &f.over {
                Some(WindowType::WindowSpec(spec)) => spec.window_name.is_none() && spec.window_frame.as_ref().is_none_or(holds_current_row),
                Some(WindowType::NamedWindow(_)) => false,
                None => nonempty,
            };
            let each = each(0);
            reads_a_row && !each.is_empty() && each.iter().all(|a| *a)
        }
        _ => false,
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

    /// The CHECK texts SQL Server 2022 prints for `tokens` and `members`, as `sys.check_constraints` holds them.
    fn printed() -> Vec<Checked> {
        let tokens = ["([kind]<>'service' OR [name] IS NOT NULL)", "(NOT ([kind]='refresh' OR [kind]='user') OR [user_id] IS NOT NULL)", "([secret] IS NOT NULL OR NOT [kind]='service')"];
        let members = ["([active]=(0) OR [note] IS NOT NULL)", "([deleted_at] IS NULL OR [deleted_by] IS NOT NULL)", "([nick] IS NOT NULL)"];
        let rl = ["([r]=(16777217) OR [x] IS NOT NULL)"];
        let types = |pairs: &[(&str, &str)]| pairs.iter().map(|(c, t)| (c.to_string(), t.to_string())).collect();
        vec![
            Checked { table: "tokens".into(), definitions: tokens.map(String::from).to_vec(), types: types(&[("kind", "varchar"), ("name", "nvarchar"), ("secret", "nvarchar"), ("user_id", "int")]) },
            Checked { table: "members".into(), definitions: members.map(String::from).to_vec(), types: types(&[("active", "bit"), ("note", "nvarchar"), ("deleted_at", "datetime2"), ("deleted_by", "nvarchar"), ("nick", "nvarchar")]) },
            // In a database whose collation keeps case, `Tokens` is another table, with no CHECK.
            Checked { table: "Tokens".into(), definitions: Vec::new(), types: types(&[("kind", "varchar"), ("name", "nvarchar")]) },
            // An integer compared with a `real` is converted to one, and 16777217 to 16777216.
            Checked { table: "rl".into(), definitions: rl.map(String::from).to_vec(), types: types(&[("r", "real"), ("x", "nvarchar")]) },
        ]
    }

    #[test]
    fn a_check_holds_a_column_the_where_settles_its_other_branches_for() {
        let held = |sql: &str| {
            let s = parse(sql);
            let mut found: Vec<String> = checked(Some(&s), &[], &printed()).into_iter().collect();
            found.sort();
            found
        };
        assert_eq!(held("select name, secret, user_id from tokens where kind = 'service'"), ["name", "secret"]);
        assert_eq!(held("select t.user_id, t.name from tokens t where 'refresh' = t.kind"), ["t.user_id"]);
        assert_eq!(held("select note, deleted_by, nick from members where active = 1 and deleted_at > @p_1"), ["deleted_by", "nick", "note"]);
        // A parameter's value is unknown, an OR may not have tested the column, and another table's test says nothing.
        assert!(held("select name from tokens where kind = @p_1").is_empty());
        assert!(held("select name from tokens where kind = 'service' or id = 1").is_empty());
        assert!(held("select b.name from tokens a join tokens b on b.id = a.id where a.kind = 'service'").is_empty());
        // A row of NULLs fails no test it was not put to.
        assert!(held("select m.nick from orgs o left join members m on m.id = o.id").is_empty());
        assert_eq!(held("select t.name from orgs o left join tokens t on t.org_id = o.id where t.kind = 'service'"), ["t.name"]);
        assert!(held("select name from Tokens where kind = 'service'").is_empty());
        // A WITH query may go by a table's name under a collation that folds case or accents past ASCII.
        assert!(held("with Tokens2 as (select 1 as id) select name from tokens where kind = 'service'").is_empty());
        // History rows, which no CHECK checked, and a derived table whose name differs in case alone.
        assert!(held("select name from tokens for system_time as of '2015-01-01' where kind = 'service'").is_empty());
        assert!(held("select T.name from tokens t join (select id, kind, name from orgs) T on T.id = t.id where T.kind = 'service'").is_empty());
        assert!(held("select x from rl where r = 16777216").is_empty());
        // A column an expression reads, where the rules read it.
        let s = parse("select upper(name) as shout from tokens where kind = 'service'");
        assert!(checked(Some(&s), &["name".to_string()], &printed()).contains("name"));
    }

    #[test]
    fn plans_a_probe_of_the_columns_the_rules_read() {
        let s = parse("select top 5 upper(p.name) as n, count(*) as c, dateadd(day, 1, c.at) as d, coalesce(c.title, p.name) as t from parent p left join child c on c.parent_id = p.id where p.id > @p_1 group by p.name, c.at, c.title order by n");
        let plan = plan(&s, &Levels::text());
        assert_eq!(plan.refs, ["p.name", "c.at", "c.title"]);
        assert!(plan.decides);
        let probe = plan.probe.as_deref().unwrap();
        assert!(probe.starts_with("SELECT p.name, c.at, c.title FROM parent"), "{probe}");
        assert!(probe.ends_with("WHERE p.id > @p_1") && !probe.contains("GROUP") && !probe.contains("TOP") && !probe.contains("ORDER"), "{probe}");
        // p.name is not NULL, c.at and c.title are; count(*) never is.
        assert_eq!(never_null(Some(&s), &plan, Some(&[false, true, true]), 4, &Levels::text()), [true, true, false, true]);
        // With no probe answered, only what needs no column holds.
        assert_eq!(never_null(Some(&s), &plan, None, 4, &Levels::text()), [false, true, false, false]);
    }

    #[test]
    fn the_probe_decides_only_what_the_where_leaves_open() {
        let text = Levels::text();
        for (sql, decides) in [
            // Columns the list names bare, which the statement's describe says of.
            ("select id, a.name, b.title as t from parent a left join child b on b.pid = a.id order by a.name", false),
            ("select top 3 g, n from t group by g, n", false),
            ("select @p_1 as p, t.n from t", false),
            // Never NULL, or nullable, whatever the probe says.
            ("select count(*) as n, count_big(x) as m, row_number() over (order by id) as r, newid() as g, 1 + 2 as c, null as d from t", false),
            ("select coalesce(alt, N'_') as y, isnull(n, 2) as z, iif(n > 1, 'a', 'b') as i from t", false),
            ("select try_cast(name as int) as x, nullif(name, 'a') as y, dbo.f(n) as z from t", false),
            ("select max(qty) as m from t", false),
            ("select g, sum(n) over (order by g rows between 1 following and 2 following) as f from t", false),
            ("select id, (select b.title from b where b.pid = t.id for json path) as j, (select count(*) from o where o.t = t.id) as c from t", false),
            // Never NULL by the WHERE alone.
            ("select upper(name) as x, n + 1 as y, coalesce(alt, name) as z from t where name is not null and n > @p_1", false),
            ("select g, max(qty) as m from t where qty in (1, 2) group by g", false),
            // Never NULL only where the probe says so of a column the WHERE leaves open.
            ("select upper(name) as x from t", true),
            ("select id, coalesce(alt, name) as y from t", true),
            ("select g, max(qty) as m from t group by g", true),
            ("select alt + name as x from t where name like @p_1", true),
            ("select n + 1 as y from t where name is not null", true),
            ("select (name) as y from t", true),
        ] {
            let s = parse(sql);
            let plan = plan(&s, &text);
            assert_eq!(plan.decides, decides, "{sql}");
            if decides {
                continue;
            }
            // Whatever the probe answers, every computed column is never NULL where it is with no
            // answer; a bare one is, by the statement's own describe, which reads it through the
            // same FROM.
            let Some((_, select)) = lone_select(&s) else { panic!("{sql}") };
            let count = select.projection.len();
            let without = never_null(Some(&s), &plan, None, count, &text);
            for mask in 0..1u32 << plan.refs.len() {
                let probed: Vec<bool> = (0..plan.refs.len()).map(|i| mask & 1 << i != 0).collect();
                let with = never_null(Some(&s), &plan, Some(&probed), count, &text);
                for (i, item) in select.projection.iter().enumerate() {
                    if !matches!(item_expr(item), Some(Expr::Identifier(_) | Expr::CompoundIdentifier(_))) {
                        assert_eq!(with[i], without[i], "{sql}: column {i}, the probe answering {probed:?}");
                    }
                }
            }
        }
        // Until the server says whose a subquery's count is, it may be one row's.
        let s = parse("select c.id, (select count(c.code) from orders o where o.cid = c.id) as k from customers c");
        assert!(plan(&s, &Levels::new(Some(&s), |_| None)).decides);
        assert!(!plan(&s, &Levels::new(Some(&s), |_| Some(true))).decides);
    }

    #[test]
    fn a_where_conjunct_keeps_no_null_of_its_column() {
        let s = parse("select c.title + N'!' as t, c.at as a from parent p left join child c on c.parent_id = p.id where c.title like @p_1 and (c.at is not null or p.id = 1)");
        let plan = plan(&s, &Levels::text());
        assert_eq!(never_null(Some(&s), &plan, Some(&[true, true]), 2, &Levels::text()), [true, false]);
    }

    #[test]
    fn an_aggregate_reads_a_row_of_a_plain_group_and_of_a_frame_with_the_current_row() {
        let plain = parse("select max(n) as m, sum(n) over (partition by g) as w, sum(n) over (order by g rows between 1 following and 2 following) as f from t group by g, n");
        let plan_plain = plan(&plain, &Levels::text());
        assert_eq!(never_null(Some(&plain), &plan_plain, Some(&[false]), 3, &Levels::text()), [true, true, false]);
        let total = parse("select max(n) as m from t");
        assert_eq!(never_null(Some(&total), &plan(&total, &Levels::text()), Some(&[false]), 1, &Levels::text()), [false]);
        let rollup = parse("select g, count(*) as c, max(n) as m from t where g = 1 group by rollup(g)");
        assert!(plan(&rollup, &Levels::text()).probe.is_none());
        assert_eq!(never_null(Some(&rollup), &plan(&rollup, &Levels::text()), None, 3, &Levels::text()), [false, true, false]);
    }

    /// Which columns of `sql` the rules call never NULL, its probe describing the columns `nullable`
    /// names as nullable and every other as not.
    fn narrowed(sql: &str, nullable: &[&str]) -> Vec<bool> {
        let s = parse(sql);
        let text = Levels::text();
        let plan = plan(&s, &text);
        let probed: Vec<bool> = plan.refs.iter().map(|r| nullable.contains(&r.as_str())).collect();
        let Some((_, select)) = lone_select(&s) else { panic!("{sql}") };
        never_null(Some(&s), &plan, Some(&probed), select.projection.len(), &text)
    }

    #[test]
    fn a_group_holds_a_row_by_its_grouping_its_having_or_no_from() {
        for having in [
            "count(*) > 0",
            "0 < count(*)",
            "COUNT_BIG(*) >= 1",
            "1 <= count_big(n)",
            "count(n) = 2",
            "2 = count(distinct n)",
            "count(*) <> 0",
            "0 != count(*)",
            "(count(*)) > 0 and sum(qty) > 3",
            "sum(qty) > 3 and count(*) > 0",
            "count(*) > 0 or count_big(n) >= 1",
            "(count(*) > 1 or count(n) = 1) and 1 = 0",
            "count(*) between 1 and 2",
            "count(n) > 1 or count(*) between 2 and 3",
        ] {
            let sql = format!("select sum(qty) as s, avg(qty) as a, min(title) as l, max(qty) as m, string_agg(title, ',') as t, sum(n) as nullable, count(n) as c from sales having {having}");
            assert_eq!(narrowed(&sql, &["n"]), [true, true, true, true, true, false, true], "{sql}");
        }
        // A HAVING that holds for an empty group too, or that the rules do not read.
        for having in [
            "count(*) >= 0",
            "count(*) > -1",
            "count(*) <> 1",
            "count(*) < 5",
            "5 > count(*)",
            "count(*) > 0 or 1 = 1",
            "count(*) > 0.5",
            "count(*) > '0'",
            "count(*) > @p_1",
            "dbo.count(qty) > 0",
            "sum(qty) > 0",
            "not count(*) = 0",
            "count(*) between 0 and 2",
            "count(*) not between 0 and 0",
            "count(*) between @p_1 and 2",
            "1 between 0 and count(*)",
            "max(n) > 0",
        ] {
            let sql = format!("select sum(qty) as s, max(title) as m from sales having {having}");
            assert_eq!(narrowed(&sql, &["n"]), [false, false], "{sql}");
        }
        // Nor does a count of the group's rows say anything of a value: a derived table's `n` may
        // be evaluated again for each aggregate that reads it.
        assert_eq!(narrowed("select sum(n) as s, max(n) as m from (select case when checksum(newid()) % 2 = 0 then 1 end as n from sales) x having count(n) > 0", &["n"]), [false, false]);
        assert_eq!(narrowed("select checksum_agg(qty) as c, checksum_agg(n) as d from sales having count(*) > 0", &["n"]), [true, false]);
        // With no FROM, the one row the SELECT makes, unless a WHERE may drop it.
        assert_eq!(narrowed("select max(1) as a, sum(2) as b, string_agg('x', ',') as c, max(null) as d", &[]), [true, true, true, false]);
        assert_eq!(narrowed("select max(1) as a having count(*) = 0", &[]), [true]);
        assert_eq!(narrowed("select max(1) as a where 1 = 0", &[]), [false]);
        assert_eq!(narrowed("select max(1) as a where 1 = 1 having count(*) > 0", &[]), [true]);
        // Grouping sets make groups of no row, whatever the HAVING.
        for sql in ["select max(qty) as m from sales group by rollup(item) having count(*) > 0", "select max(qty) as m from sales group by cube(item) having count(*) > 0"] {
            assert_eq!(narrowed(sql, &[]), [false], "{sql}");
        }
        // Ordered or not, a string_agg reads a row of each plain group.
        assert_eq!(narrowed("select item, string_agg(title, ',') within group (order by id) as t, string_agg(note, ',') as u from sales group by item", &["note"]), [true, true, false]);
        assert_eq!(narrowed("select string_agg(title, ',') within group (order by id) as t from sales", &[]), [false]);
        assert_eq!(narrowed("select string_agg(title, ',') within group (order by id) as t from sales having count(*) > 0", &[]), [true]);
    }

    #[test]
    fn a_window_reads_a_row_where_its_frame_holds_the_current_one() {
        let holding = ["", "rows unbounded preceding", "rows 3 preceding", "rows current row", "range unbounded preceding", "range current row", "rows between unbounded preceding and current row", "rows between 2 preceding and 1 following", "rows between current row and unbounded following", "range between current row and current row", "rows between 0 preceding and 0 following", "rows between unbounded preceding and 0 preceding", "rows between 0 following and 2 following", "rows between 0 following and 0 preceding"];
        let missing = ["rows between unbounded preceding and 1 preceding", "rows between 2 preceding and 1 preceding", "rows between 1 following and 2 following", "rows between 1 following and unbounded following", "rows between 1 following and 0 following"];
        for (frame, holds) in holding.iter().map(|f| (f, true)).chain(missing.iter().map(|f| (f, false))) {
            let over = format!("over (partition by item order by id {frame})");
            let sql = format!("select sum(qty) {over} as s, avg(qty) {over} as a, max(title) {over} as m, first_value(qty) {over} as f, last_value(title) {over} as l, sum(n) {over} as nullable, last_value(n) {over} as last_n, count(*) {over} as c from sales");
            assert_eq!(narrowed(&sql, &["n"]), [holds, holds, holds, holds, holds, false, false, true], "{sql}");
        }
        // With no ORDER BY, the frame is the partition.
        assert_eq!(narrowed("select sum(qty) over () as s, min(qty) over (partition by item) as m from sales", &[]), [true, true]);
        // A named window's frame is not read.
        for sql in ["select sum(qty) over w as s from sales window w as (order by id)", "select first_value(qty) over (w) as s from sales window w as (order by id)", "select first_value(qty) over (w rows current row) as s from sales window w as (partition by item order by id)"] {
            assert_eq!(narrowed(sql, &[]), [false], "{sql}");
        }
        // first_value and last_value read the column's nullability, as an aggregate does, through
        // the probe and the WHERE.
        let s = parse("select first_value(qty) over (order by id) as f, last_value(n) over (order by id) as l from sales where n is not null");
        assert_eq!(plan(&s, &Levels::text()).refs, ["qty", "n"]);
        assert_eq!(narrowed("select first_value(qty) over (order by id) as f, last_value(n) over (order by id) as l from sales where n is not null", &["n"]), [true, true]);
        // null treatment changes nothing when no value is NULL, and nothing makes a NULL one not.
        assert_eq!(narrowed("select first_value(qty) ignore nulls over (order by id) as f, last_value(n) ignore nulls over (order by id) as l from sales", &["n"]), [true, false]);
        // A windowed aggregate of aggregates reads what the group does.
        assert_eq!(narrowed("select sum(max(qty)) over (order by item) as s, first_value(min(qty)) over (order by item rows current row) as f, sum(max(qty)) over (order by item rows between 1 following and 1 following) as e from sales group by item", &[]), [true, true, false]);
        assert_eq!(narrowed("select sum(max(qty)) over () as s, sum(count(*)) over () as c from sales", &[]), [false, true]);
        assert_eq!(narrowed("select sum(max(qty)) over () as s from sales having count(*) > 0", &[]), [true]);
        assert_eq!(narrowed("select sum(max(qty)) over (order by item) as s from sales group by rollup(item)", &[]), [false]);
    }

    #[test]
    fn a_count_subquery_is_one_row_where_the_count_is_its_own() {
        let s = parse("select c.id, (select count(*) from orders o where o.customer_id = c.id) as a, (select count(c.id) from orders o where o.customer_id = c.id) as b, (select count(o.id) from orders o where o.customer_id = c.id) as d, (select count(amount) from orders where customer_id = c.id) as e from customers c group by c.id");
        let text = Levels::text();
        assert_eq!(never_null(Some(&s), &plan(&s, &text), Some(&[false]), 5, &text)[1..], [true, false, true, false]);
        // The server refuses `count(amount)` in its subquery's WHERE: it counts the subquery's rows.
        let server = Levels::new(Some(&s), |asked| Some(asked.contains("WHERE count(amount) IS NULL")));
        assert_eq!(never_null(Some(&s), &plan(&s, &server), Some(&[false]), 5, &server)[1..], [true, false, true, true]);
    }

    #[test]
    fn a_literal_and_the_functions_that_need_no_column() {
        let s = parse("select 1 + 2 as a, null as b, newid() as c, concat(null, null) as d, row_number() over (order by (select 1)) as e, iif(1 = 1, 'a', null) as f, try_cast('x' as int) as g");
        assert!(plan(&s, &Levels::text()).probe.is_none());
        assert_eq!(never_null(Some(&s), &plan(&s, &Levels::text()), None, 7, &Levels::text()), [true, false, true, true, true, false, false]);
    }
}

/// What [`checked`] reads of a table, asked by its name as a statement writes it: the definitions
/// of its enabled, trusted CHECKs, and each column's system type by its name.
#[derive(Debug, Clone, Default)]
pub(crate) struct Checked {
    pub(crate) table: String,
    pub(crate) definitions: Vec<String>,
    pub(crate) types: Vec<(String, String)>,
}

/// What a column's type makes a CHECK's comparison of it mean: a string compares by its collation,
/// an integer or a `bit` exactly; anything else (a float or a decimal an integer converts to, a date
/// read in the session's DATEFORMAT) reads no literal for certain.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    String,
    Integer,
    Other,
}

impl Kind {
    fn of(type_name: &str) -> Kind {
        match type_name.to_ascii_lowercase().as_str() {
            "char" | "varchar" | "nchar" | "nvarchar" => Kind::String,
            "bit" | "tinyint" | "smallint" | "int" | "bigint" => Kind::Integer,
            _ => Kind::Other,
        }
    }
}

/// Each item of a lone SELECT's FROM, through its joins: the name its columns are qualified with
/// (empty for none), as written, and the table it reads where [`checked`] reads that table's CHECKs,
/// as written: a table of the session's database read as it is now, never a WITH query of its name
/// nor one read `FOR SYSTEM_TIME`, whose history rows no CHECK checked. Whether an outer join may
/// null it rides beside.
fn checked_items(q: &Query, s: &Select) -> Vec<(String, Option<String>, bool)> {
    use sqlparser::ast::{JoinOperator, TableFactor, TableWithJoins};
    fn walk(item: &TableWithJoins, nullable: bool, out: &mut Vec<(String, Option<String>, bool)>, ctes: &[String]) {
        // Which factors of the chain an outer join may null: a LEFT or OUTER APPLY's right side, a
        // RIGHT's left sides, a FULL's both.
        let mut nulled = vec![nullable; item.joins.len() + 1];
        for (i, join) in item.joins.iter().enumerate() {
            match &join.join_operator {
                JoinOperator::Left(_) | JoinOperator::LeftOuter(_) | JoinOperator::OuterApply => nulled[i + 1] = true,
                JoinOperator::Right(_) | JoinOperator::RightOuter(_) => nulled[..=i].iter_mut().for_each(|n| *n = true),
                JoinOperator::FullOuter(_) => nulled[..=i + 1].iter_mut().for_each(|n| *n = true),
                JoinOperator::Join(_) | JoinOperator::Inner(_) | JoinOperator::CrossJoin(_) | JoinOperator::CrossApply => {}
                _ => nulled.iter_mut().for_each(|n| *n = true),
            }
        }
        for (factor, nullable) in std::iter::once(&item.relation).chain(item.joins.iter().map(|j| &j.relation)).zip(nulled) {
            match factor {
                TableFactor::NestedJoin { table_with_joins, alias: None } => walk(table_with_joins, nullable, out, ctes),
                TableFactor::Table { name, alias, args, version, .. } => {
                    let last = name.0.last().and_then(|p| p.as_ident()).map(|i| i.value.clone()).unwrap_or_default();
                    let named = alias.as_ref().map_or(last.clone(), |a| a.name.value.clone());
                    // A database's collation may fold case and accents in names past ASCII (`Äpfel`
                    // and `apfel`), so under any WITH query a one-part name may be one.
                    let with = name.0.len() == 1 && !ctes.is_empty();
                    let read = args.is_none() && version.is_none() && name.0.len() <= 2 && !with && alias.as_ref().is_none_or(|a| a.columns.is_empty());
                    out.push((named, read.then(|| name.to_string()), nullable));
                }
                // Anything else is an item whose columns a bare name may read.
                other => out.push((crate::reads::alias_of(other).map(|a| a.value.clone()).unwrap_or_default(), None, nullable)),
            }
        }
    }
    let ctes: Vec<String> = q.with.iter().flat_map(|w| w.cte_tables.iter().map(|c| c.alias.name.value.clone())).collect();
    let mut out = Vec::new();
    for item in &s.from {
        walk(item, false, &mut out, &ctes);
    }
    out
}

/// The tables of the session's database a lone SELECT names, as written, whose enforced CHECKs
/// [`checked`] reads, where it reads a column it may narrow (`refs` are [`Plan::refs`]).
pub(crate) fn checked_tables(statement: Option<&Statement>, refs: &[String]) -> Vec<String> {
    let Some((q, s)) = statement.and_then(lone_select) else { return Vec::new() };
    // Only a column the list reads, as an item or where the rules read it, is narrowed: a list that
    // reads none asks nothing.
    if refs.is_empty() && !s.projection.iter().filter_map(item_expr).any(|e| matches!(strip(e), Expr::Identifier(_) | Expr::CompoundIdentifier(_))) {
        return Vec::new();
    }
    let mut out: Vec<String> = checked_items(q, s).into_iter().filter_map(|(_, table, _)| table).collect();
    out.sort();
    out.dedup();
    out
}

/// One conjunct of a branch of a CHECK ([`reylo_engine_core::implied`]), in the shapes
/// `engine/postgres/src/infer/implied.rs` reads on Postgres, as SQL Server prints them (`[kind]<>'service'`, `[active]=(0)`): `col IS NOT NULL`;
/// `col <> v`, `NOT col = v` and `col NOT IN (v, …)` (printed `NOT (col = v OR …)`), FALSE where the
/// column equals a value; `col =
/// n` of an integer, FALSE where the column equals another integer; `col IS NULL`; anything else,
/// never FALSE for certain. SQL Server has no truth-valued column: a `bit` is compared with 0 or 1.
#[derive(Debug, Clone, PartialEq)]
enum Atom {
    Holds(String),
    Differs(String, Vec<Expr>),
    Is(String, i64),
    Missing(String),
    Other,
}

/// A bare column of a CHECK, as the server prints it: a database whose collation tells case apart
/// holds `Name` and `name` apart, so names compare as written.
fn checked_column(e: &Expr) -> Option<String> {
    match strip(e) {
        Expr::Identifier(i) => Some(i.value.clone()),
        _ => None,
    }
}

impl reylo_engine_core::implied::Conjunct for Atom {
    fn holds(&self) -> Option<&str> {
        match self {
            Atom::Holds(column) => Some(column),
            _ => None,
        }
    }
}

impl Atom {
    fn read(e: &Expr) -> Atom {
        let read = || -> Option<Atom> {
            Some(match strip(e) {
                Expr::IsNotNull(inner) => Atom::Holds(checked_column(inner)?),
                Expr::IsNull(inner) => Atom::Missing(checked_column(inner)?),
                Expr::BinaryOp { left, op: BinaryOperator::NotEq, right } => Atom::Differs(checked_column(left)?, vec![strip(right).clone()]),
                Expr::BinaryOp { left, op: BinaryOperator::Eq, right } => Atom::Is(checked_column(left)?, integer(right)?),
                Expr::InList { expr, list, negated: true } => Atom::Differs(checked_column(expr)?, list.iter().map(|v| strip(v).clone()).collect()),
                // SQL Server prints `col NOT IN (a, b)` as `NOT (col = a OR col = b)`.
                Expr::UnaryOp { op: UnaryOperator::Not, expr } => {
                    let mut column = None;
                    let mut values = Vec::new();
                    for arm in terms(expr, &BinaryOperator::Or) {
                        let Expr::BinaryOp { left, op: BinaryOperator::Eq, right } = strip(&arm) else { return None };
                        let c = checked_column(left)?;
                        if column.get_or_insert_with(|| c.clone()) != &c {
                            return None;
                        }
                        values.push(strip(right).clone());
                    }
                    Atom::Differs(column?, values)
                }
                _ => return None,
            })
        };
        read().unwrap_or(Atom::Other)
    }
}

/// The operands of an AND or an OR, through nested ones of the same and parentheses.
fn terms(e: &Expr, of: &BinaryOperator) -> Vec<Expr> {
    match strip(e) {
        Expr::BinaryOp { left, op, right } if op == of => terms(left, of).into_iter().chain(terms(right, of)).collect(),
        other => vec![other.clone()],
    }
}

/// Whether a test's literal and a CHECK's are one value: the same number, or the same string of
/// the same kind (`'…'` or `N'…'`), ASCII, so that it is the same characters in every code page.
fn same_checked_literal(test: &Expr, check: &Expr) -> bool {
    match (strip(test), strip(check)) {
        (Expr::Value(a), Expr::Value(b)) => {
            a.value == b.value
                && match &a.value {
                    Value::Number(..) => true,
                    Value::SingleQuotedString(s) | Value::NationalStringLiteral(s) => s.is_ascii(),
                    _ => false,
                }
        }
        _ => false,
    }
}

/// The columns of a lone SELECT's list, and those its expressions read that the rules read (`refs`,
/// [`Plan::refs`]), each as the statement writes it, that a table's enforced and
/// trusted CHECKs (`checks`, by table as [`checked_tables`] names it) hold to a value in every row
/// the WHERE keeps. A row of a table passes each of its CHECKs, TRUE or NULL, so one shaped `B1 OR
/// … OR col IS NOT NULL` holds `col` to a value wherever each other branch is FALSE, which a branch
/// is where a conjunct of it is ([`Atom`]), and a conjunct is where a top-level test of the WHERE
/// about the same table's row says so: an equality with a literal, or a test that keeps no NULL of
/// the column ([`filtered`]). A bare column is read as the table's only where the FROM is that
/// table alone, and a table an outer join may null takes only a claim a test of its own row proves,
/// which a row of NULLs fails. A CHECK of the column alone needs no test.
pub(crate) fn checked(statement: Option<&Statement>, refs: &[String], checks: &[Checked]) -> HashSet<String> {
    let mut out = HashSet::new();
    let Some((q, s)) = statement.and_then(lone_select) else { return out };
    let items = checked_items(q, s);
    // A column by the one item it is of: a bare name where the FROM is one table, and a qualified
    // one by the one item of that name, every item of the FROM counted.
    let alone = items.len() == 1 && items[0].1.is_some();
    let owner = |e: &Expr| -> Option<(String, String)> {
        match strip(e) {
            Expr::Identifier(c) if alone => Some((items[0].0.clone(), c.value.clone())),
            Expr::CompoundIdentifier(parts) if parts.len() == 2 => {
                let item = &parts[0].value;
                (items.iter().filter(|(name, _, _)| name == item).count() == 1).then(|| (item.clone(), parts[1].value.clone()))
            }
            _ => None,
        }
    };
    let tests: Vec<Expr> = s.selection.as_ref().map(|w| terms(w, &BinaryOperator::And)).unwrap_or_default();
    let mut kept = HashSet::new();
    if let Some(w) = s.selection.as_ref() {
        filtered(w, &mut kept);
    }
    let kept: Vec<(String, String)> = kept.iter().filter_map(|text| owner(&parse_ref(text))).collect();
    let mut held: Vec<(String, String)> = Vec::new();
    for (item, table, nullable) in &items {
        // The table as the statement names it, which the catalog was asked of as it is.
        let Some(found) = table.as_ref().and_then(|table| checks.iter().find(|c| c.table == *table)) else { continue };
        let kind = |c: &str| found.types.iter().find(|(name, _)| name == c).map_or(Kind::Other, |(_, t)| Kind::of(t));
        let mine = |e: &Expr| owner(e).filter(|(of, _)| of == item).map(|(_, c)| c);
        let equals: Vec<(String, &Expr)> = tests.iter().filter_map(|t| match t {
            Expr::BinaryOp { left, op: BinaryOperator::Eq, right } => match (mine(left), mine(right)) {
                (Some(c), None) => Some((c, strip(right))),
                (None, Some(c)) => Some((c, strip(left))),
                _ => None,
            },
            _ => None,
        }).collect();
        // A string compares as one with a string column, a number as one with an integer column.
        let falsified = |atom: &Atom| match atom {
            Atom::Differs(c, values) => {
                let read = |w: &Expr| match strip(w) {
                    Expr::Value(v) if matches!(v.value, Value::Number(..)) => kind(c) == Kind::Integer,
                    _ => kind(c) == Kind::String,
                };
                equals.iter().any(|(f, v)| f == c && values.iter().any(|w| read(w) && same_checked_literal(v, w)))
            }
            Atom::Is(c, n) => kind(c) == Kind::Integer && equals.iter().any(|(f, v)| f == c && integer(v).is_some_and(|m| m != *n)),
            Atom::Missing(c) => kept.iter().any(|(of, k)| of == item && k == c),
            Atom::Holds(_) | Atom::Other => false,
        };
        let definitions = &found.definitions;
        for definition in definitions {
            let check = parse_ref(definition);
            for clause in terms(&check, &BinaryOperator::And) {
                let branches: Vec<Vec<Atom>> = terms(&clause, &BinaryOperator::Or).iter().map(|b| terms(b, &BinaryOperator::And).iter().map(Atom::read).collect()).collect();
                let found = reylo_engine_core::implied::held(&branches, |atom| falsified(atom).then_some(()));
                held.extend(found.into_iter().filter(|h| h.factual || !*nullable).map(|h| (item.clone(), h.column)));
            }
        }
    }
    // Each column the list reads as an item of its own, and each the rules read in an expression.
    let read = s.projection.iter().filter_map(item_expr).map(|e| strip(e).clone()).chain(refs.iter().map(|r| parse_ref(r)));
    for e in read {
        if owner(&e).is_some_and(|read| held.contains(&read)) {
            out.insert(e.to_string());
        }
    }
    out
}
