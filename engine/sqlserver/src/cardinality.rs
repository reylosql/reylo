//! How many rows a SQL Server statement returns, read off its tree, since the server's describe
//! says nothing of it.
//!
//! - A SELECT with no FROM returns one row, and an aggregate with no GROUP BY one, however many rows
//!   it reads; at most one with a WHERE, a HAVING, an OFFSET or FETCH, or a TOP other than a
//!   number of at least 1, any of which can leave none. In a subquery, an aggregate may be a query's
//!   around it ([`crate::levels`]).
//! - `TOP 1` or `FETCH NEXT 1 ROWS ONLY`, without `WITH TIES` or `PERCENT`, returns at most one.
//! - A SELECT whose GROUP BY is a ROLLUP, a CUBE, GROUPING SETS or ALL returns many, whatever its
//!   WHERE: a row it reads counts in its own group and again in each total over it
//!   ([`crate::grouping`]).
//! - A SELECT, UPDATE or DELETE of one table whose WHERE holds a column of each column of one of its
//!   unique keys equal to a value returns at most one row, as does such a SELECT under a plain
//!   GROUP BY, which returns no more rows than it reads: a key of an index that is unique and not
//!   disabled ([`unique_keys`]), and filtered only to rows the statement's own tests keep
//!   ([`crate::implied::filter_met`]), compared with a value SQL Server converts to the
//!   column's type rather than the other way round. A column converted to the value's type
//!   compares as its conversion does, which can make two keys equal: `'01'` and `'1'` both equal
//!   `1`, two `int`s one `real`, two `bigint`s one `float`, and `'ß'` the `N'ss'` a SQL collation
//!   keeps apart.
//!   A variable the batch declared is such a value, of its declared type, where the statement
//!   assigns no variable as it runs (`update … set @n = @n + 1`).
//!   A common table expression named like a table is no table.
//! - A SELECT of tables joined by inner and left joins returns at most one row where each of them is
//!   so held to one row, by a value or by a column of a table already held, of the key column's own
//!   domain ([`same_domain`]). An `=` in the WHERE or in an inner join's ON may hold any table, since
//!   each row returned meets it, and rejects the NULLs of a table a left join found no row of; one in
//!   a left join's ON holds only the table it joins, which it finds a row of or none
//!   ([`held_to_one_row`]).
//! - A key bounds the rows of one consistent read. A scan can read a row twice that a write moves
//!   ahead of it, under `nolock` or `read uncommitted` above all, and, without row versioning, both
//!   a row a transaction takes out of a filtered index and the one it puts in its place: SQL Server
//!   scans a small table for a filtered key, where it seeks an ordinary one. Nothing here rules
//!   either out.
//! - A write returns its `OUTPUT` rows, one per row it writes: an INSERT of one VALUES row or of
//!   DEFAULT VALUES returns one, or at most one where a unique index ignores duplicates. A write
//!   with no `OUTPUT` (or with an `OUTPUT … INTO`) returns none, or the rows its table's triggers
//!   return, as many.
//! - Anything else returns many.

use crate::host::{as_str, Host, Lazy};
use crate::api::Scope;
use crate::grouping::Grouping;
use crate::levels::{Level, Levels};
use reylo_engine_core::types::Cardinality;
use serde_json::{json, Value};
use sqlparser::ast::{BinaryOperator, DataType, ExactNumberInfo, Expr, FromTable, FunctionArg, FunctionArgExpr, FunctionArguments, JoinConstraint, JoinOperator, ObjectName, OutputClause, Query, Select, SetExpr, Statement, TableFactor, TopQuantity};

/// Whether the database takes `ID` for the name `id`: a Turkish collation, whose `i` is no `I`, does
/// not, whatever case it ignores in other letters.
pub(crate) const IGNORES_CASE: &str = "case when N'id' = N'ID' collate catalog_default then 1 else 0 end";

/// What the catalog says of the tables `@P1` to `@Pn` name, by their place (`0` to `n - 1`). Only a
/// user table of this database is one: a view or a synonym has no key or CHECK of its own, and a name
/// with a database part has an object id of that database's. A row is one of two:
///
/// - A column: its name, its system type's name, its collation and whether it is computed, once for
///   each unique index that has it in its key, with the index's id and its filter, and else once with
///   none. An index counts that is not disabled and not hypothetical, and whose filter, if it has
///   one, the login may read, and a column it only includes is not of its key.
/// - The definition of a CHECK that holds of every row the table holds ([`crate::implied`]): enabled,
///   trusted (not added or enabled again `WITH NOCHECK`, which leaves the rows there unchecked) and
///   enforced on a replication agent's writes too.
///
/// A CHECK's definition and an index's filter are one column of the answer, and the last is whether
/// the database ignores a name's case ([`IGNORES_CASE`]). Each view is
/// filtered by the tables' ids as well as joined to them: by the join alone, SQL Server reads every
/// column of a database of a few hundred tables.
pub fn unique_keys(n: usize) -> String {
    let names = (0..n).map(|i| format!("({i}, @P{})", i + 1)).collect::<Vec<_>>().join(", ");
    let ids = (1..=n).map(|i| format!("object_id(@P{i})")).collect::<Vec<_>>().join(", ");
    format!(
        "with t (n, id) as (select n, object_id(name) from (values {names}) v (n, name) \
            where parsename(name, 3) is null and parsename(name, 4) is null and objectproperty(object_id(name), 'IsUserTable') = 1) \
        select t.n, k.index_id, c.name, type_name(c.system_type_id), c.collation_name, cast(c.is_computed as int), k.filter_definition, {IGNORES_CASE} from t join sys.columns c on c.object_id = t.id and c.object_id in ({ids}) \
        left join (select ic.object_id, ic.column_id, ic.index_id, i.filter_definition from sys.indexes i join sys.index_columns ic on ic.object_id = i.object_id and ic.index_id = i.index_id \
            where i.object_id in ({ids}) and i.is_unique = 1 and (i.has_filter = 0 or i.filter_definition is not null) and i.is_disabled = 0 and i.is_hypothetical = 0 and ic.is_included_column = 0) k on k.object_id = c.object_id and k.column_id = c.column_id \
        union all select t.n, null, null, null, null, null, k.definition, {IGNORES_CASE} from t join sys.check_constraints k on k.parent_object_id = t.id and k.parent_object_id in ({ids}) \
            where k.is_disabled = 0 and k.is_not_trusted = 0 and k.is_not_for_replication = 0"
    )
}

/// Whether an INSERT into the table `@P1` names may be left with no row: its table has a unique
/// index that ignores a duplicate rather than refuse it, or the name is no user table of this
/// database (a view, a synonym, a table of another database), whose indexes aren't read.
pub const IGNORES_DUPLICATES: &str = "select case when parsename(@P1, 3) is null and parsename(@P1, 4) is null and objectproperty(object_id(@P1), 'IsUserTable') = 1 \
    then (select count(*) from sys.indexes i where i.object_id = object_id(@P1) and i.ignore_dup_key = 1) else 1 end";

/// A column of a table a lookup reads, by the table's place in it: its name as the catalog writes
/// it, its type's name and its collation, and the unique index whose key it is in, if any. One the
/// table computes is a key as any other, and says nothing of another column: `newid()` gives a row
/// two values, and a session with other `set` options than the one that wrote the row computes it
/// again. Two rows can then share a key too, but only where an app turns off an option that is on by
/// default, such as `concat_null_yields_null`, and SQL Server then refuses each write to the table.
#[derive(Debug, Clone, Default)]
pub struct Column {
    pub table: usize,
    pub index: Option<i64>,
    /// What the index holds only the rows of, where it is filtered: `([deleted_at] IS NULL)`.
    pub filter: Option<String>,
    pub name: String,
    pub ty: String,
    pub collation: Option<String>,
    pub computed: bool,
}

/// What the catalog says of the tables a statement's row count turns on ([`unique_keys`]), and for an
/// INSERT whether its table ignores duplicates.
#[derive(Debug, Clone, Default)]
pub struct Keys {
    pub columns: Vec<Column>,
    /// The definition of each CHECK, with its table's place.
    pub checks: Vec<(usize, String)>,
    /// Whether the database takes two names for one that differ in the case of an ASCII letter.
    pub ignores_case: bool,
    pub ignores_duplicates: bool,
}

impl Keys {
    /// The rows [`unique_keys`] answers with.
    pub(crate) fn read(rows: &[Vec<Value>]) -> Keys {
        let mut keys = Keys::default();
        for row in rows {
            let text = |i: usize| row.get(i).and_then(as_str).map(String::from);
            let Some(table) = row.first().and_then(Value::as_u64).map(|n| n as usize) else { continue };
            if let Some(name) = text(2) {
                keys.columns.push(Column { table, index: row.get(1).and_then(Value::as_i64), filter: text(6), name, ty: text(3).unwrap_or_default().to_ascii_lowercase(), collation: text(4), computed: row.get(5).and_then(Value::as_i64) != Some(0) });
            } else {
                keys.checks.extend(text(6).map(|definition| (table, definition)));
            }
            keys.ignores_case = row.get(7).and_then(Value::as_i64) == Some(1);
        }
        keys
    }
}

/// The names of the statement's common table expressions.
fn ctes(statement: &Statement) -> Vec<String> {
    match statement {
        Statement::Query(q) => q.with.as_ref().map(|w| w.cte_tables.iter().map(|c| c.alias.name.value.clone()).collect()).unwrap_or_default(),
        _ => Vec::new(),
    }
}

/// Whether a table's name is one of the statement's common table expressions, as the statement
/// writes it: bare, in brackets or in double quotes.
fn is_cte(statement: &Statement, name: &sqlparser::ast::ObjectName) -> bool {
    crate::sqlserver::names_cte(&ctes(statement), &name.to_string())
}

/// Whether two names are one to the database, or may be before the catalog says whether it ignores
/// their case.
pub(crate) fn same_name(a: &str, b: &str, keys: Option<&Keys>) -> bool {
    a == b || keys.is_none_or(|k| k.ignores_case) && a.eq_ignore_ascii_case(b)
}

/// The tables whose keys may bound a statement's rows, and the tests those rows meet.
pub(crate) struct Lookup<'a> {
    pub tables: Vec<Table<'a>>,
    pub tests: Vec<Test<'a>>,
    /// A column, by its table's place, and what it equals in every row that has a row of the table.
    pub equal: Vec<(usize, &'a str, Other<'a>)>,
}

/// A WHERE or an ON: the one table a left join's tells of, and how many tables its names may be of.
pub(crate) struct Test<'a> {
    pub only: Option<usize>,
    pub scope: usize,
    pub condition: &'a Expr,
}

/// What a column equals: another column, by its table's place, or an expression that is none.
pub(crate) enum Other<'a> {
    Column(usize, &'a str),
    Value(&'a Expr),
}

/// A table a lookup reads or writes: its name, and the name its columns are qualified by.
pub(crate) struct Table<'a> {
    name: &'a ObjectName,
    qualifier: &'a str,
}

/// The lookup a statement is: a SELECT its form does not bound, an UPDATE or a DELETE, of one table
/// under a WHERE, or a SELECT of tables joined by inner and left joins under some condition. Its
/// names are read by what the catalog says in `keys`, or until it does, as any that could match.
pub(crate) fn lookup_of<'a>(statement: &'a Statement, keys: Option<&Keys>) -> Option<Lookup<'a>> {
    let (from, selection) = match statement {
        Statement::Query(q) => {
            let s = lone_select(q)?;
            let [from] = s.from.as_slice() else { return None };
            // A TOP 1 bounds a join on its own; one table's CHECKs come with its keys.
            if by_form(s, Level::Statement).is_some() || !from.joins.is_empty() && limited(q, s, Cardinality::Many) != Cardinality::Many {
                return None;
            }
            (from, &s.selection)
        }
        Statement::Update(u) if u.table.joins.is_empty() && u.from.is_none() => (&u.table, &u.selection),
        Statement::Delete(d) if d.tables.is_empty() && d.using.is_none() => match &d.from {
            FromTable::WithFromKeyword(from) | FromTable::WithoutKeyword(from) => match from.as_slice() {
                [from] if from.joins.is_empty() => (from, &d.selection),
                _ => return None,
            },
        },
        _ => return None,
    };
    let mut tables = vec![table_of(&from.relation)?];
    let mut tests: Vec<Test> = selection.iter().map(|w| Test { only: None, scope: from.joins.len() + 1, condition: w }).collect();
    for join in &from.joins {
        let (only, condition) = match &join.join_operator {
            JoinOperator::Join(JoinConstraint::On(on)) | JoinOperator::Inner(JoinConstraint::On(on)) => (None, on),
            JoinOperator::Left(JoinConstraint::On(on)) | JoinOperator::LeftOuter(JoinConstraint::On(on)) => (Some(tables.len()), on),
            _ => return None,
        };
        tables.push(table_of(&join.relation)?);
        // An ON names the tables up to its own.
        tests.push(Test { only, scope: tables.len(), condition });
    }
    let unclear = |(i, t): (usize, &Table)| is_cte(statement, t.name) || tables[..i].iter().any(|u| same_name(u.qualifier, t.qualifier, keys));
    if tests.is_empty() || tables.iter().enumerate().any(unclear) {
        return None;
    }
    let mut equal = Vec::new();
    for test in &tests {
        equalities(test.condition, test.only, &|e| column_of(e, &tables[..test.scope], keys), &mut equal);
    }
    Some(Lookup { tables, tests, equal })
}

/// The table a FROM's item is: no function's rows, no derived table, no variable of the batch's
/// (`@t`, where a table may be named `[@t]`), and no table as it stood in the past (`FOR
/// SYSTEM_TIME`). A key holds a table's rows apart as they are now: an index may be newer than the
/// instant read, and two transactions that overlap can leave one primary key two rows of it.
fn table_of(factor: &TableFactor) -> Option<Table<'_>> {
    let TableFactor::Table { name, alias, args: None, version: None, .. } = factor else { return None };
    let table = name.0.last()?.as_ident().filter(|name| !crate::reads::variable(name))?;
    Some(Table { name, qualifier: alias.as_ref().map_or(&table.value, |a| &a.name.value) })
}

fn lone_select(q: &Query) -> Option<&Select> {
    match q.body.as_ref() {
        SetExpr::Select(s) => Some(s),
        _ => None,
    }
}

/// The keys of the tables a lookup reads, with their CHECKs, and whether the table an INSERT writes
/// ignores duplicates, asked where the statement is one. A join asks only where some column of its
/// tables equals a value, without which no key bounds it.
pub fn keys(statement: &Statement, host: &Host) -> Lazy<Keys> {
    if let Statement::Insert(i) = statement {
        let sqlparser::ast::TableObject::TableName(name) = &i.table else { return Some(Keys::default()) };
        let ignores = match host.query(IGNORES_DUPLICATES, vec![json!(name.to_string())], Scope::Statement)? {
            Ok(rows) => rows.first().and_then(|r| r.first()).and_then(Value::as_i64) != Some(0),
            // Not known: as if it did.
            Err(_) => true,
        };
        return Some(Keys { ignores_duplicates: ignores, ..Keys::default() });
    }
    let Some(Lookup { tables, equal, .. }) = lookup_of(statement, None) else { return Some(Keys::default()) };
    if tables.len() > 1 && !equal.iter().any(|(_, _, other)| matches!(other, Other::Value(_))) {
        return Some(Keys::default());
    }
    let names = tables.iter().map(|t| json!(t.name.to_string())).collect();
    let rows = host.query(&unique_keys(tables.len()), names, Scope::Statement)?;
    Some(rows.map_or_else(|_| Keys::default(), |rows| Keys::read(&rows)))
}

/// The statement's cardinality, and why it is no tighter where only the engine's reading bounds it.
/// `columns` is how many columns the server described.
pub fn of(statement: &Statement, keys: Option<&Keys>, columns: usize, names: Names) -> (Cardinality, Option<String>) {
    if columns == 0 {
        return (Cardinality::None, None);
    }
    let returns_output = |o: &Option<OutputClause>| matches!(o, Some(OutputClause::Output { into_table: None, .. }));
    // A unique index that ignores duplicates drops the row, and its OUTPUT with it.
    let one_insert = || if keys.is_some_and(|k| !k.ignores_duplicates) { Cardinality::One } else { Cardinality::AtMostOne };
    match statement {
        Statement::Query(q) => query(q, statement, keys, names),
        Statement::Insert(i) if returns_output(&i.output) => match i.source.as_deref().map(|s| s.body.as_ref()) {
            None => (one_insert(), None),
            Some(SetExpr::Values(v)) if v.rows.len() == 1 => (one_insert(), None),
            _ => (Cardinality::Many, None),
        },
        Statement::Update(u) if returns_output(&u.output) => lookup(statement, keys, names),
        Statement::Delete(d) if returns_output(&d.output) => lookup(statement, keys, names),
        Statement::Merge(m) if returns_output(&m.output) => (Cardinality::Many, None),
        // A write that outputs nothing of its own, yet whose first result set the server described:
        // the rows a trigger on its table returns.
        Statement::Insert(_) | Statement::Update(_) | Statement::Delete(_) | Statement::Merge(_) => (Cardinality::Many, Some("its rows are those a trigger on the table returns".into())),
        _ => (Cardinality::Many, Some("only a SELECT and a write's OUTPUT are bounded".into())),
    }
}

fn query(q: &Query, statement: &Statement, keys: Option<&Keys>, names: Names) -> (Cardinality, Option<String>) {
    let Some(s) = lone_select(q) else { return (Cardinality::Many, None) };
    if s.into.is_some() {
        return (Cardinality::None, None);
    }
    let (c, reason) = match by_form(s, Level::Statement) {
        Some(c) => (c, None),
        None => lookup(statement, keys, names),
    };
    (limited(q, s, c), reason)
}

/// How many rows a SELECT that stands at `level` returns by its form, whatever its keys: one as an
/// aggregate of its own with no GROUP BY, at most one with a HAVING; one with no FROM, at most one
/// where a WHERE or a HAVING can leave none; and many under ROLLUP, CUBE, GROUPING SETS or ALL,
/// where a row it reads counts in its own group and again in each total over it
/// ([`crate::grouping`]). `None` where its keys bound it: a plain GROUP BY returns no more rows than
/// it reads.
fn by_form(s: &Select, level: Level) -> Option<Cardinality> {
    match crate::grouping::of(s, level) {
        Grouping::Sets => Some(Cardinality::Many),
        Grouping::Whole => Some(if s.having.is_some() { Cardinality::AtMostOne } else { Cardinality::One }),
        Grouping::None if s.from.is_empty() => Some(if s.selection.is_some() || s.having.is_some() { Cardinality::AtMostOne } else { Cardinality::One }),
        Grouping::None | Grouping::Plain => None,
    }
}

/// A cardinality under the query's TOP, OFFSET and FETCH: `TOP 1` or `FETCH NEXT 1 ROWS ONLY`
/// bounds whatever the rest returns, and one row is at most one where a TOP, an OFFSET or a FETCH
/// can leave none.
fn limited(q: &Query, s: &Select, c: Cardinality) -> Cardinality {
    match c {
        Cardinality::Many if top_one(s) || fetch_one(q) => Cardinality::AtMostOne,
        Cardinality::One if top_may_leave_none(s) || q.limit_clause.is_some() || q.fetch.is_some() => Cardinality::AtMostOne,
        c => c,
    }
}

/// How many rows a subquery returns on its face, whatever its keys: by its form ([`by_form`]), its
/// aggregates placed by `levels`, and its TOP, OFFSET and FETCH.
pub(crate) fn on_face(q: &Query, s: &Select, levels: &Levels) -> Cardinality {
    limited(q, s, by_form(s, Level::Subquery(levels)).unwrap_or(Cardinality::Many))
}

fn is_one(e: &Expr) -> bool {
    match e {
        Expr::Nested(inner) => is_one(inner),
        Expr::Value(v) => v.value.to_string() == "1",
        _ => false,
    }
}

fn top_one(s: &Select) -> bool {
    s.top.as_ref().is_some_and(|t| {
        !t.with_ties
            && !t.percent
            && match &t.quantity {
                Some(TopQuantity::Constant(1)) => true,
                Some(TopQuantity::Expr(e)) => is_one(e),
                _ => false,
            }
    })
}

/// Whether a TOP may return no row of one: any but a number of at least 1, or a percentage.
fn top_may_leave_none(s: &Select) -> bool {
    s.top.as_ref().is_some_and(|t| {
        t.percent
            || match &t.quantity {
                Some(TopQuantity::Constant(n)) => *n < 1,
                Some(TopQuantity::Expr(e)) => !at_least_one(e),
                None => true,
            }
    })
}

fn at_least_one(e: &Expr) -> bool {
    match e {
        Expr::Nested(inner) => at_least_one(inner),
        Expr::Value(v) => v.value.to_string().parse::<i64>().is_ok_and(|n| n >= 1),
        _ => false,
    }
}

fn fetch_one(q: &Query) -> bool {
    q.fetch.as_ref().is_some_and(|f| !f.with_ties && !f.percent && f.quantity.as_ref().is_some_and(is_one))
}

/// At most one row where a unique key holds each table the statement reads to one.
fn lookup(statement: &Statement, keys: Option<&Keys>, names: Names) -> (Cardinality, Option<String>) {
    // An UPDATE that sets a variable changes it row by row, so the WHERE may read it as another value.
    let assigns = matches!(statement, Statement::Update(u) if u.assignments.iter().any(|a| a.target.to_string().starts_with('@')));
    let names = if assigns { Names { variables: &[], ..names } } else { names };
    let one = keys.is_some_and(|keys| lookup_of(statement, Some(keys)).is_some_and(|l| held_to_one_row(&l, keys, names)));
    (if one { Cardinality::AtMostOne } else { Cardinality::Many }, None)
}

/// Whether every row a lookup returns has the same row of each of its tables, or none of one a left
/// join joins: the tables reached, from none, by holding one with a unique key, whose filter, if it
/// has one, its rows meet, and whose every column equals a value, which keeps the column's type
/// ([`keeps_column`]), or a column of a table already held, of the same domain ([`same_domain`]).
fn held_to_one_row(lookup: &Lookup, keys: &Keys, names: Names) -> bool {
    let mut held = vec![false; lookup.tables.len()];
    let columns = &keys.columns;
    let is = |column: &Column, table: usize, name: &str| column.table == table && same_name(&column.name, name, Some(keys));
    let fixed = |key: &Column, other: &Other, held: &[bool]| match other {
        Other::Column(t, name) => held[*t] && columns.iter().any(|c| is(c, *t, name) && !c.computed && same_domain(key, c)),
        Other::Value(value) => keeps_column(key, value, names),
    };
    let equals = |key: &Column, held: &[bool]| lookup.equal.iter().any(|(t, name, other)| is(key, *t, name) && fixed(key, other, held));
    let whole = |of: &Column, held: &[bool]| columns.iter().filter(|c| (c.table, c.index) == (of.table, of.index)).all(|c| equals(c, held));
    let of_its_rows = |of: &Column| of.filter.as_ref().is_none_or(|filter| crate::implied::filter_met(filter, of.table, lookup, keys));
    while let Some(key) = columns.iter().find(|c| c.index.is_some() && held.get(c.table) == Some(&false) && whole(c, &held) && of_its_rows(c)) {
        held[key.table] = true;
    }
    held.iter().all(|h| *h)
}

/// The equalities a condition's top-level conjuncts are, each of a column `column` places, in the
/// one table `only` names where it names one, with what it equals.
fn equalities<'a>(e: &'a Expr, only: Option<usize>, column: &dyn Fn(&'a Expr) -> Option<(usize, &'a str)>, out: &mut Vec<(usize, &'a str, Other<'a>)>) {
    match e {
        Expr::Nested(inner) => equalities(inner, only, column, out),
        Expr::BinaryOp { left, op: BinaryOperator::And, right } => {
            equalities(left, only, column, out);
            equalities(right, only, column, out);
        }
        Expr::BinaryOp { left, op: BinaryOperator::Eq, right } => {
            for (of, other) in [(left, right), (right, left)] {
                if let Some((table, name)) = column(of).filter(|(t, _)| only.is_none_or(|o| o == *t)) {
                    out.push((table, name, column(other).map_or(Other::Value(other), |(t, name)| Other::Column(t, name))));
                }
            }
        }
        _ => {}
    }
}

/// The column an expression is, by its table's place among those it may name: the table that
/// qualifies it, or else the one the catalog says has it, since the server refuses a name two have.
/// A variable or a word of the server's is none ([`crate::reads::names_column`]).
pub(crate) fn column_of<'e>(e: &'e Expr, tables: &[Table], keys: Option<&Keys>) -> Option<(usize, &'e str)> {
    match e {
        Expr::Nested(inner) => column_of(inner, tables, keys),
        Expr::Identifier(i) if !crate::reads::names_column(i) => None,
        Expr::Identifier(i) => match keys {
            Some(k) if tables.len() > 1 => k.columns.iter().find(|c| c.table < tables.len() && same_name(&c.name, &i.value, keys)).map(|c| (c.table, i.value.as_str())),
            _ => Some((0, &i.value)),
        },
        Expr::CompoundIdentifier(parts) if parts.len() == 2 && crate::reads::names_column(&parts[1]) => Some((tables.iter().position(|t| same_name(t.qualifier, &parts[0].value, keys))?, &parts[1].value)),
        _ => None,
    }
}

/// Whether a key column compared with another table's column keeps two keys apart: two integers,
/// which SQL Server compares as the wider, two strings of one encoding and one collation or two
/// binary strings, whichever is padded to its length, or two columns of one type. A comparison and
/// an index both ignore trailing spaces, and a binary string's trailing zeros. Any other two may
/// meet as one's conversion to the other's type.
fn same_domain(key: &Column, other: &Column) -> bool {
    match (family(&key.ty), family(&other.ty)) {
        ("integer", "integer") => true,
        ("other", _) => false,
        (strings @ ("string" | "unicode" | "binary"), others) => strings == others && key.collation == other.collation,
        _ => key.ty == other.ty,
    }
}

/// The names a statement compares a key column with that hold one value for the whole statement:
/// its parameters, as the rewrite names them (`@p_1` is the first, [`crate::params::param`]), and
/// the batch's variables declared before it, each with its type's name.
#[derive(Clone, Copy)]
pub struct Names<'a> {
    pub params: &'a [String],
    pub variables: &'a [(String, String)],
}

/// The type of a value a key column is compared with, where it is one value for the whole
/// statement: a parameter, which SQL Server types from the comparison itself, so as the column; a
/// variable the batch declared, of its declared type; a literal; a cast or a `CONVERT` of any of
/// them; or a `HASHBYTES` over them, a `varbinary`.
#[derive(Debug, PartialEq)]
enum ValueType {
    /// A parameter standing alone: SQL Server gives it the column's type.
    Column,
    Named(String),
}

fn value_type(e: &Expr, names: Names) -> Option<ValueType> {
    use sqlparser::ast::Value as V;
    match e {
        Expr::Nested(inner) => value_type(inner, names),
        _ if crate::params::param(e, names.params).is_some() => Some(ValueType::Column),
        Expr::Identifier(i) if crate::reads::variable(i) => declared(&i.value, names.variables).map(|ty| ValueType::Named(ty.to_string())),
        Expr::Value(v) => Some(ValueType::Named(
            match &v.value {
                V::SingleQuotedString(_) => "varchar",
                V::NationalStringLiteral(_) => "nvarchar",
                // A hex literal (`crate::batch::parse`).
                V::Number(n, _) if n.starts_with("0x") => "varbinary",
                V::Number(n, _) if n.contains(['e', 'E']) => "float",
                V::Number(n, _) if n.contains('.') => "numeric",
                V::Number(_, _) => "int",
                _ => return None,
            }
            .into(),
        )),
        Expr::UnaryOp { op: sqlparser::ast::UnaryOperator::Minus | sqlparser::ast::UnaryOperator::Plus, expr } => match value_type(expr, names)? {
            ValueType::Named(t) if matches!(t.as_str(), "int" | "numeric" | "float" | "real") => Some(ValueType::Named(t)),
            _ => None,
        },
        Expr::Cast { data_type, expr, .. } if value_type(expr, names).is_some() => Some(ValueType::Named(system_type(data_type))),
        Expr::Convert { data_type: Some(data_type), expr, styles, .. } if std::iter::once(expr.as_ref()).chain(styles).all(|e| value_type(e, names).is_some()) => Some(ValueType::Named(system_type(data_type))),
        Expr::Function(f) if f.name.to_string().eq_ignore_ascii_case("hashbytes") => match &f.args {
            FunctionArguments::List(list) => list.args.iter().all(|a| matches!(a, FunctionArg::Unnamed(FunctionArgExpr::Expr(e)) if value_type(e, names).is_some())).then(|| ValueType::Named("varbinary".into())),
            _ => None,
        },
        _ => None,
    }
}

/// The name SQL Server's catalog gives a type the batch writes, lowercase and without its length,
/// precision or scale, as `type_name()` gives a key column's: the one reading of a CAST's type and a
/// DECLARE's. A `float` of at most 24 bits is a `real`, and `float(25)` to `float(53)` and
/// `double precision` are a `float`; a name in brackets is the type it names (`[real]`). Any other
/// type keeps its name, which a type no rule here knows keeps too.
pub(crate) fn system_type(data_type: &DataType) -> String {
    // `float(n)`: a `real` up to 24 bits, a `float` up to 53, and no type past them.
    let float = |bits: Option<u64>| match bits.map(reylo_engine_core::structured::single_precision) {
        None | Some(Some(false)) => Some("float"),
        Some(Some(true)) => Some("real"),
        Some(None) => None,
    };
    let known = match data_type {
        DataType::Real => Some("real"),
        DataType::DoublePrecision => Some("float"),
        DataType::Float(ExactNumberInfo::None) => float(None),
        DataType::Float(ExactNumberInfo::Precision(bits)) => float(Some(*bits)),
        // `float(p, s)` and `float unsigned`, which SQL Server has no type for.
        DataType::Float(_) | DataType::FloatUnsigned(_) => None,
        // A name in brackets, or one sqlparser has no type for (`datetime2(7)`).
        DataType::Custom(name, modifiers) => match (name.0.as_slice(), name.0.first().and_then(|p| p.as_ident())) {
            ([_], Some(ident)) if ident.value.eq_ignore_ascii_case("float") => match modifiers.as_slice() {
                [] => float(None),
                [bits] => bits.trim().parse().ok().and_then(|bits| float(Some(bits))),
                _ => None,
            },
            ([_], Some(ident)) => return ident.value.to_ascii_lowercase(),
            _ => None,
        },
        _ => return data_type.to_string().split('(').next().unwrap_or_default().trim().to_ascii_lowercase(),
    };
    known.map_or_else(|| data_type.to_string(), String::from)
}

/// A variable's declared type: by its name as written, else by the one name that matches it in any
/// case, as a case-insensitive collation matches it.
fn declared<'a>(name: &str, variables: &'a [(String, String)]) -> Option<&'a str> {
    if let Some((_, ty)) = variables.iter().rev().find(|(n, _)| n == name) {
        return Some(ty);
    }
    let mut matching = variables.iter().filter(|(n, _)| n.eq_ignore_ascii_case(name));
    match (matching.next(), matching.next()) {
        (Some((_, ty)), None) => Some(ty),
        _ => None,
    }
}

/// A type's family, as SQL Server converts between them.
fn family(ty: &str) -> &'static str {
    match ty {
        "char" | "varchar" | "text" => "string",
        "nchar" | "nvarchar" | "ntext" | "sysname" => "unicode",
        "tinyint" | "smallint" | "int" | "integer" | "bigint" => "integer",
        "decimal" | "numeric" | "money" | "smallmoney" => "exact",
        "float" | "real" => "approximate",
        "bit" => "bit",
        "binary" | "varbinary" | "image" => "binary",
        "uniqueidentifier" => "uuid",
        "date" | "time" | "datetime" | "datetime2" | "smalldatetime" | "datetimeoffset" => "temporal",
        _ => "other",
    }
}

/// Whether comparing the key column with the value keeps the column as it is (the value is
/// converted to the column's type, or the column widened without two of its values meeting), so
/// that a unique key still matches one row.
fn keeps_column(column: &Column, value: &Expr, names: Names) -> bool {
    let Some(value) = value_type(value, names) else { return false };
    let ValueType::Named(ty) = value else { return true };
    match (family(&column.ty), family(&ty)) {
        ("string", "string") | ("unicode", "string" | "unicode") => true,
        // A varchar column is compared as Unicode: as its own rules under a Windows collation, but
        // a SQL collation compares Unicode by Windows rules, which equal `'ß'` and `'ss'`.
        ("string", "unicode") => column.collation.as_deref().is_some_and(|c| !c.to_ascii_uppercase().starts_with("SQL_")),
        ("integer", "integer" | "exact") | ("exact", "integer" | "exact") => true,
        // The key is converted to the value's floating-point type, whose 24 bits (`real`) hold
        // every `smallint` but not every `int`, and whose 53 (`float`) every `int` but not every
        // `bigint`: 16777216 and 16777217 are one `real`.
        ("integer", "approximate") => matches!((column.ty.as_str(), ty.as_str()), ("tinyint" | "smallint", _) | ("int", "float")),
        ("approximate", "integer" | "exact" | "approximate") => true,
        ("bit", "bit" | "integer") => true,
        ("uuid", "string" | "unicode" | "uuid") => true,
        ("temporal", "string" | "unicode" | "temporal") => true,
        ("binary", "binary") => true,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlparser::dialect::MsSqlDialect;
    use sqlparser::parser::Parser;

    fn typed(sql: &str, keys: &[&[(&str, &str)]], collation: Option<&str>) -> Cardinality {
        declared_as(sql, keys, collation, &[])
    }

    fn declared_as(sql: &str, keys: &[&[(&str, &str)]], collation: Option<&str>, variables: &[(&str, &str)]) -> Cardinality {
        let s = Parser::parse_sql(&MsSqlDialect {}, sql).unwrap().pop().unwrap();
        let column = |(index, (name, ty)): (usize, &(&str, &str))| Column { table: 0, index: Some(index as i64), filter: None, name: name.to_string(), ty: ty.to_string(), collation: collation.map(String::from), computed: false };
        let keys = Keys { columns: keys.iter().enumerate().flat_map(|(i, key)| key.iter().map(move |c| (i, c))).map(column).collect(), ..Keys::default() };
        let variables: Vec<(String, String)> = variables.iter().map(|(n, t)| (n.to_string(), t.to_string())).collect();
        // Three parameters, `@p_1` to `@p_3`.
        let params = ["a".to_string(), "b".into(), "c".into()];
        of(&s, Some(&keys), 1, Names { params: &params, variables: &variables }).0
    }

    /// Keys of int columns.
    fn card(sql: &str, keys: &[&[&str]]) -> Cardinality {
        let keys: Vec<Vec<(&str, &str)>> = keys.iter().map(|k| k.iter().map(|c| (*c, "int")).collect()).collect();
        let refs: Vec<&[(&str, &str)]> = keys.iter().map(Vec::as_slice).collect();
        typed(sql, &refs, None)
    }

    #[test]
    fn bounds_selects() {
        assert_eq!(card("select 1 as a", &[]), Cardinality::One);
        assert_eq!(card("select 1 as a where @p_1 = 1", &[]), Cardinality::AtMostOne);
        assert_eq!(card("select count(*) as c from t where a = @p_1", &[]), Cardinality::One);
        assert_eq!(card("select count(*) as c from t having count(*) > 1", &[]), Cardinality::AtMostOne);
        assert_eq!(card("select a, count(*) as c from t group by a", &[]), Cardinality::Many);
        assert_eq!(card("select top 1 a from t order by a", &[]), Cardinality::AtMostOne);
        assert_eq!(card("select top (1) with ties a from t order by a", &[]), Cardinality::Many);
        assert_eq!(card("select a from t order by a offset 0 rows fetch next 1 rows only", &[]), Cardinality::AtMostOne);
        assert_eq!(card("select a from t where id = @p_1", &[&["id"]]), Cardinality::AtMostOne);
        assert_eq!(card("select a from dbo.t x where x.id = @p_1 and x.b = 2", &[&["b", "id"]]), Cardinality::AtMostOne);
        assert_eq!(card("select a from t where id = @p_1 or id = 2", &[&["id"]]), Cardinality::Many);
        assert_eq!(card("select a from t join u on u.t_id = t.id where t.id = @p_1", &[&["id"]]), Cardinality::Many);
        assert_eq!(card("select a from t where ID = @p_1", &[&["id"]]), Cardinality::Many);
        // A bare `user` is the function, and `[user]` a column.
        assert_eq!(card("select a from t where user = @p_1", &[&["user"]]), Cardinality::Many);
        assert_eq!(card("select a from t where [user] = @p_1", &[&["user"]]), Cardinality::AtMostOne);
        // `t.identitycol` and `t.$identity` are the identity column, and `@t` a variable of the batch's.
        assert_eq!(card("select a from t where t.identitycol = @p_1", &[&["identitycol"]]), Cardinality::Many);
        assert_eq!(card("select a from t where t.$identity = @p_1", &[&["$identity"]]), Cardinality::Many);
        assert_eq!(card("select a from t where t.[$identity] = @p_1", &[&["$identity"]]), Cardinality::AtMostOne);
        assert_eq!(card("select a from @t where id = @p_1", &[&["id"]]), Cardinality::Many);
        // A common table expression named like the table is not the table, however its name is quoted.
        for name in ["t", "[t]", "\"T\""] {
            let sql = format!("with t as (select id from dbo.t cross join (values (1), (2)) x (n)) select id from {name} where id = @p_1");
            assert_eq!(card(&sql, &[&["id"]]), Cardinality::Many, "{sql}");
        }
    }

    /// The cardinality of a SELECT of these tables: `ord (id int primary key, acct int, wide bigint,
    /// ratio real, tag varchar, ptag char, utag nvarchar)`, `account (id int primary key, parent int, code
    /// varchar unique, twin int computed)`, `items (acct int, sku int, primary key (acct, sku))` and `nodes (h
    /// hierarchyid, n int, primary key (h, n))`, whose first column's type the catalog has no name for.
    fn joined(sql: &str) -> Cardinality {
        joined_where_case(sql, true)
    }

    /// As [`joined`], in a database that ignores a name's case or does not.
    fn joined_where_case(sql: &str, ignores_case: bool) -> Cardinality {
        let s = Parser::parse_sql(&MsSqlDialect {}, sql).unwrap().pop().unwrap();
        let columns = |table: &str| match table {
            "ord" => json!([[1, "id", "int"], [null, "acct", "int"], [null, "wide", "bigint"], [null, "ratio", "real"], [null, "tag", "varchar"], [null, "ptag", "char"], [null, "utag", "nvarchar"]]),
            "account" => json!([[1, "id", "int"], [null, "parent", "int"], [2, "code", "varchar"], [null, "twin", "int", "computed"]]),
            "items" => json!([[1, "acct", "int"], [1, "sku", "int"]]),
            "nodes" => json!([[1, "h", null], [1, "n", "int"]]),
            _ => json!([]),
        };
        let tables = lookup_of(&s, None).map(|l| l.tables.iter().map(|t| t.name.to_string().to_lowercase()).collect::<Vec<_>>()).unwrap_or_default();
        let row = |table: usize, c: &Value| vec![json!(table), c[0].clone(), c[1].clone(), c[2].clone(), if c[2].as_str().is_some_and(|t| t.contains("char")) { json!("Latin1_General_CI_AS") } else { Value::Null }, json!(i64::from(c[3] == json!("computed"))), Value::Null, json!(i64::from(ignores_case))];
        let rows: Vec<Vec<Value>> = tables.iter().enumerate().flat_map(|(i, t)| columns(t).as_array().unwrap().iter().map(|c| row(i, c)).collect::<Vec<_>>()).collect();
        of(&s, Some(&Keys::read(&rows)), 1, Names { params: &["a".to_string()], variables: &[] }).0
    }

    #[test]
    fn a_join_returns_at_most_one_row_where_a_key_holds_each_table() {
        for sql in [
            // From either end, whichever way round, by a WHERE or by an inner join's ON.
            "select o.id from ord o join account a on a.id = o.acct where o.id = @p_1",
            "select o.id from account a inner join ord o on (o.acct) = (a.id) where @p_1 = o.id",
            "select o.id from ord o join account a on a.id = o.acct and o.id = @p_1",
            "select o.id from ord o join account a on a.id = o.id where a.id = @p_1",
            "select ord.id from ord join account on account.id = ord.acct where ord.id = @p_1",
            // Through other tables, a whole key of two columns, and a table joined to itself.
            "select o.id from ord o join account a on a.id = o.acct join account p on p.id = a.parent where o.id = @p_1",
            "select i.sku from account a join items i on i.acct = a.id and i.sku = 7 where a.code = 'x'",
            // A left join, whose own ON holds the table it joins; after it an inner join holds any.
            "select o.id from ord o left join account a on a.id = o.acct where o.id = @p_1",
            "select o.id from ord o left outer join account a on a.id = o.acct left join account p on p.id = a.parent where o.id = @p_1",
            "select o.id from account a join ord o on a.id = o.acct left join account p on p.id = a.parent where o.id = @p_1",
            "select o.id from ord o left join account a on a.id = o.acct join account p on p.id = a.parent where p.id = 1 and a.id = 2 and o.id = 3",
            // Unqualified columns, each of the one table that has it where it is named.
            "select tag from ord join account a on a.id = acct where wide = 1 and ord.id = @p_1",
            "select sku from account join items i on i.acct = id and sku = 7 where code = 'x'",
            // Integers of any width, strings of one encoding, padded or not, and a plain GROUP BY.
            "select a.id from ord o join account a on a.id = o.wide where o.id = @p_1",
            "select a.id from ord o join account a on a.code = o.tag where o.id = @p_1",
            "select a.id from ord o join account a on a.code = o.ptag where o.id = @p_1",
            "select a.id, count(*) as n from ord o join account a on a.id = o.acct where o.id = @p_1 group by a.id",
        ] {
            assert_eq!(joined(sql), Cardinality::AtMostOne, "{sql}");
        }
    }

    #[test]
    fn a_name_matches_in_any_case_where_the_database_ignores_it() {
        for sql in ["select ID from Ord where ID = @p_1", "select O.id from Ord O join Account A on a.Id = o.Acct where o.ID = @p_1", "update ord set acct = 1 output inserted.id where Id = @p_1"] {
            assert_eq!((joined_where_case(sql, true), joined_where_case(sql, false)), (Cardinality::AtMostOne, Cardinality::Many), "{sql}");
        }
        // A letter outside ASCII is compared as written.
        assert_eq!(joined("select id from ord Ö where ö.id = @p_1"), Cardinality::Many);
    }

    #[test]
    fn a_join_returns_many_where_no_key_holds_a_table() {
        for sql in [
            // A table no value holds, one another row shares its column with, half a key, and an OR.
            "select o.id from ord o join account a on a.id = o.acct where a.id = @p_1",
            "select o.id from ord o join account a on a.parent = o.acct where o.id = @p_1",
            "select i.sku from ord o join items i on i.acct = o.acct where o.id = @p_1",
            "select o.id from ord o join account a on a.id = o.acct where o.id = 1 or o.id = 2",
            "select n.n from ord o join nodes n on n.n = o.acct where o.id = @p_1",
            // Two tables each held by the other, and none by a value.
            "select o.id from ord o join account a on a.id = o.id",
            // A left join's ON filters no row of the tables before it.
            "select o.id from ord o left join account a on a.id = o.acct and o.id = @p_1",
            "select o.id from ord o left join account a on a.id = 1 and o.id = a.id",
            // A comparison that converts the key: an int as a real, and a varchar as an nvarchar.
            "select a.id from ord o join account a on a.id = o.ratio where o.id = @p_1",
            "select a.id from ord o join account a on a.code = o.utag where o.id = @p_1",
            "select a.id from ord o join account a on a.code = o.acct where o.id = @p_1",
            "select a.id from ord o join account a on a.id = o.acct + 0 where o.id = @p_1",
            // Another table's computed column, which may give a row two values.
            "select p.id from account a join account p on p.id = a.twin where a.id = @p_1",
            // Joins of other kinds, and tables with no key of their own.
            "select o.id from ord o right join account a on a.id = o.acct where o.id = @p_1",
            "select o.id from ord o full join account a on a.id = o.acct where o.id = @p_1",
            "select o.id from ord o cross join account a where o.id = @p_1 and a.id = 1",
            "select o.id from ord o join (select id from account) a on a.id = o.acct where o.id = @p_1",
            "with account as (select 1 as id union all select 1) select o.id from ord o join account a on a.id = o.acct where o.id = @p_1",
            "select o.id from dbo.ord join sales.ord on ord.id = 1 where ord.id = @p_1",
            // The total a ROLLUP adds.
            "select o.id, count(*) as n from ord o join account a on a.id = o.acct where o.id = @p_1 group by rollup(o.id)",
        ] {
            assert_eq!(joined(sql), Cardinality::Many, "{sql}");
        }
    }

    /// The cardinality of a statement over `members (id int primary key, email nvarchar, code varchar,
    /// status varchar, active bit, deleted_at datetime2)`, whose unique indexes on `email` and `code`
    /// SQL Server prints as filtered by `email` and `code`, and `teams (id int primary key, email
    /// nvarchar, deleted_at datetime2)`.
    fn filtered_by(sql: &str, email: &str, code: &str, collation: &str) -> Cardinality {
        let s = Parser::parse_sql(&MsSqlDialect {}, sql).unwrap().pop().unwrap();
        let columns = |table: &str| match table {
            "members" => vec![(Some(1), "id", "int", None), (Some(2), "email", "nvarchar", Some(email)), (Some(3), "code", "varchar", Some(code)), (None, "status", "varchar", None), (None, "active", "bit", None), (None, "deleted_at", "datetime2", None)],
            _ => vec![(Some(1), "id", "int", None), (None, "email", "nvarchar", None), (None, "deleted_at", "datetime2", None)],
        };
        let tables: Vec<String> = lookup_of(&s, None).map(|l| l.tables.iter().map(|t| t.name.to_string().to_lowercase()).collect()).unwrap_or_default();
        let row = |table: usize, (index, name, ty, filter): (Option<i64>, &str, &str, Option<&str>)| vec![json!(table), json!(index), json!(name), json!(ty), if ty.contains("char") { json!(collation) } else { Value::Null }, json!(0), json!(filter), json!(1)];
        let rows: Vec<Vec<Value>> = tables.iter().enumerate().flat_map(|(i, t)| columns(t).into_iter().map(move |c| row(i, c))).collect();
        of(&s, Some(&Keys::read(&rows)), 1, Names { params: &["a".to_string()], variables: &[] }).0
    }

    #[test]
    fn a_filtered_index_is_a_key_of_the_rows_its_filter_keeps() {
        let live = |sql: &str| filtered_by(sql, "([deleted_at] IS NULL AND [status]='active')", "([code] IS NOT NULL)", "Latin1_General_CI_AS");
        for sql in [
            "select id from members where email = @p_1 and deleted_at is null and status = 'active'",
            "select m.id from members m where (m.Status = 'active' and m.Deleted_At is null) and m.email = N'x'",
            "update members set active = 1 output inserted.id where email = @p_1 and deleted_at is null and status = 'active'",
            "delete from members output deleted.id where email = @p_1 and deleted_at is null and status = 'active'",
            // No NULL equals a value.
            "select id from members where code = @p_1",
            // Joins: a WHERE and an inner join's ON tell of any table, a left join's ON of its own.
            "select m.id from teams t join members m on m.email = t.email and m.deleted_at is null where t.id = @p_1 and m.status = 'active'",
            "select m.id from teams t left join members m on m.email = t.email and m.deleted_at is null and m.status = 'active' where t.id = @p_1",
            "select m.id from teams t left join members m on m.email = t.email and m.status = 'active' where t.id = @p_1 and m.deleted_at is null",
        ] {
            assert_eq!(live(sql), Cardinality::AtMostOne, "{sql}");
        }
        for sql in [
            // Without the filter, with half of it, and with one some other row meets.
            "select id from members where email = @p_1",
            "select id from members where email = @p_1 and deleted_at is null",
            "select id from members where email = @p_1 and deleted_at is null and status in ('active', 'paused')",
            "select id from members where email = @p_1 and (deleted_at is null or active = 1) and status = 'active'",
            "select id from members where email = @p_1 and deleted_at is not null and status = 'active'",
            // A parameter may be any value, and a comparison under another collation or as Unicode
            // keeps other rows.
            "select id from members where email = @p_1 and deleted_at is null and status = @p_1",
            "select id from members where email = @p_1 and deleted_at is null and status = 'active' collate Latin1_General_CI_AI",
            "select id from members where email = @p_1 and deleted_at is null and status = N'active'",
            // Another table's column of the name, and a left join's ON, which keeps the rows before it.
            "select m.id from teams t join members m on m.email = t.email and t.deleted_at is null where t.id = @p_1 and m.status = 'active'",
            "select m.id from members m left join teams t on t.id = m.id and m.deleted_at is null and m.status = 'active' where m.email = @p_1",
        ] {
            assert_eq!(live(sql), Cardinality::Many, "{sql}");
        }
        let by = |filter: &str, test: &str| filtered_by(&format!("select id from members where email = @p_1 and {test}"), filter, "([code] IS NOT NULL)", "Latin1_General_CI_AS");
        for (filter, test) in [("([active]=(1))", "active = 1"), ("([status]<>'gone')", "status = 'active'"), ("([status]<>'gone')", "status <> 'gone'"), ("([status] IN ('active', 'paused'))", "status = 'paused'"), ("([active]=(1) AND [deleted_at] IS NULL)", "deleted_at is null and active = 1")] {
            assert_eq!(by(filter, test), Cardinality::AtMostOne, "{filter} {test}");
        }
        for (filter, test) in [("([active]=(1))", "active = 0"), ("([active]=(1))", "active <> 0"), ("([status]<>'gone')", "status is not null"), ("([status]<>'gone')", "status = 'GONE '"), ("([deleted_at]>'2020-01-01')", "deleted_at > '2020-01-01'"), ("", "deleted_at is null")] {
            assert_eq!(by(filter, test), Cardinality::Many, "{filter} {test}");
        }
        // A collation that takes `w` for `v`.
        let wine = |collation| filtered_by("select id from members where email = @p_1 and status = 'vine'", "([status]<>'wine')", "", collation);
        assert_eq!((wine("Finnish_Swedish_CI_AI"), wine("Finnish_Swedish_CI_AS")), (Cardinality::Many, Cardinality::AtMostOne));
    }

    #[test]
    fn a_grouping_into_sets_counts_a_row_in_each_total_over_it() {
        // A row the key finds is its own group's row and the total's: two rows.
        for sql in ["select id, count(*) as n from t where id = @p_1 group by rollup (id)", "select id, count(*) as n from t where id = @p_1 group by cube(id)", "select id, count(*) as n from t where id = @p_1 group by a, rollup(id)", "select count(*) as n from t group by rollup(a)"] {
            assert_eq!(card(sql, &[&["id"]]), Cardinality::Many, "{sql}");
        }
        // TOP 1 and FETCH NEXT 1 still bound them, and a plain GROUP BY returns no more rows than it reads.
        assert_eq!(card("select top 1 id, count(*) as n from t where id = @p_1 group by rollup(id)", &[&["id"]]), Cardinality::AtMostOne);
        assert_eq!(card("select id, count(*) as n from t group by rollup(id) order by id offset 0 rows fetch next 1 rows only", &[&["id"]]), Cardinality::AtMostOne);
        assert_eq!(card("select id, count(*) as n from t where id = @p_1 group by id", &[&["id"]]), Cardinality::AtMostOne);
        assert_eq!(card("select a, count(*) as n from t where id = @p_1 group by a having count(*) > 1", &[&["id"]]), Cardinality::AtMostOne);
        // The rule a `for json` subquery's `without_array_wrapper` reads.
        let face = |sql: &str| {
            let Statement::Query(q) = Parser::parse_sql(&MsSqlDialect {}, sql).unwrap().pop().unwrap() else { panic!() };
            let SetExpr::Select(s) = q.body.as_ref() else { panic!() };
            on_face(&q, s, &Levels::text()) != Cardinality::Many
        };
        assert!(face("select count(*) as n from t") && face("select 1 as a") && face("select top 1 a, count(*) as n from t group by rollup(a)"));
        assert!(!face("select count(*) as n from t group by rollup(a)") && !face("select count(*) as n from t group by a"));
        // An aggregate of a query around the subquery returns no row of the subquery's own.
        assert!(face("select max(t.n) as m from t") && !face("select max(c.id) as m from t") && face("select max(c.id) as m"));
    }

    #[test]
    fn a_top_an_offset_or_a_having_can_leave_one_row_none() {
        assert_eq!(card("select top 0 count(*) as c from t", &[]), Cardinality::AtMostOne);
        assert_eq!(card("select top (0) percent count(*) as c from t", &[]), Cardinality::AtMostOne);
        assert_eq!(card("select top (@p_1) count(*) as c from t", &[]), Cardinality::AtMostOne);
        assert_eq!(card("select top 3 count(*) as c from t", &[]), Cardinality::One);
        assert_eq!(card("select top 0 1 as a", &[]), Cardinality::AtMostOne);
        assert_eq!(card("select 1 as a having 1 = 0", &[]), Cardinality::AtMostOne);
        assert_eq!(card("select 1 as a order by a offset 1 rows", &[]), Cardinality::AtMostOne);
        assert_eq!(card("select count(*) as c from t order by c offset 0 rows", &[]), Cardinality::AtMostOne);
        // A function with a schema is the user's own, not an aggregate.
        assert_eq!(card("select dbo.max(n) as m from t", &[]), Cardinality::Many);
    }

    #[test]
    fn a_key_counts_where_its_column_is_not_converted() {
        let code = [("code", "varchar")];
        assert_eq!(typed("select id from t where code = @p_1", &[&code], Some("Latin1_General_CI_AS")), Cardinality::AtMostOne);
        assert_eq!(typed("select id from t where code = 'a'", &[&code], Some("Latin1_General_CI_AS")), Cardinality::AtMostOne);
        assert_eq!(typed("select id from t where code = 1", &[&code], Some("Latin1_General_CI_AS")), Cardinality::Many);
        assert_eq!(typed("select id from t where code = cast(@p_1 as int)", &[&code], Some("Latin1_General_CI_AS")), Cardinality::Many);
        assert_eq!(typed("select id from t where code = N'ss'", &[&code], Some("Latin1_General_CI_AS")), Cardinality::AtMostOne);
        assert_eq!(typed("select id from t where code = N'ss'", &[&code], Some("SQL_Latin1_General_CP1_CI_AS")), Cardinality::Many);
        let k = [("k", "bigint")];
        assert_eq!(typed("select id from t where k = 9007199254740992", &[&k], None), Cardinality::AtMostOne);
        assert_eq!(typed("select id from t where k = 9007199254740992e0", &[&k], None), Cardinality::Many);
        assert_eq!(typed("select id from t where k = @p_1 + 1", &[&k], None), Cardinality::Many);
        assert_eq!(typed("select id from t where k = -5", &[&k], None), Cardinality::AtMostOne);
        assert_eq!(typed("select id from t where k = cast(1 as float)", &[&k], None), Cardinality::Many);
        // `CONVERT` is a cast, and `HASHBYTES` a `varbinary`, over values fixed for the statement.
        let hash = [("hash", "binary")];
        for value in ["0x0E", "hashbytes('SHA2_256', @p_1)", "convert(varbinary(32), @p_1, 2)", "try_convert(binary(32), hashbytes('MD5', @p_1))"] {
            assert_eq!(typed(&format!("select id from t where hash = {value}"), &[&hash], None), Cardinality::AtMostOne, "{value}");
        }
        for value in ["convert(int, @p_1)", "hashbytes('SHA2_256', other)", "convert(varbinary(32), other, 2)", "convert(varbinary(16), newid())", "dbo.hashbytes(@p_1)"] {
            assert_eq!(typed(&format!("select id from t where hash = {value}"), &[&hash], None), Cardinality::Many, "{value}");
        }
        assert_eq!(typed("select id from t where k = convert(float, @p_1)", &[&k], None), Cardinality::Many);
    }

    #[test]
    fn a_key_compared_as_a_float_counts_where_the_float_holds_every_key() {
        // A `real` has 24 bits: 16777216 and 16777217 are one `real`, so two `int` keys can match.
        let id = [("id", "int")];
        for value in ["cast(16777216 as real)", "cast(@p_1 as real)", "try_cast(@p_1 as real)", "cast(@p_1 as float(1))", "cast(@p_1 as float(24))", "cast(@p_1 as [real])", "cast(@p_1 as [float](24))", "cast(@p_1 as FLOAT (24))"] {
            for sql in [format!("select a from t where id = {value}"), format!("select a from t where {value} = id"), format!("update t set a = 1 output inserted.id where id = {value}"), format!("delete from t output deleted.id where id = {value}")] {
                assert_eq!(typed(&sql, &[&id], None), Cardinality::Many, "{sql}");
            }
        }
        // A `float` of 25 to 53 bits holds every `int`, and a `real` every `smallint` and `tinyint`.
        for value in ["cast(16777216 as float)", "cast(@p_1 as float(25))", "cast(@p_1 as float(53))", "cast(@p_1 as double precision)", "cast(@p_1 as [float](53))", "16777216e0", "@p_1", "16777216"] {
            for sql in [format!("select a from t where id = {value}"), format!("update t set a = 1 output inserted.id where {value} = id")] {
                assert_eq!(typed(&sql, &[&id], None), Cardinality::AtMostOne, "{sql}");
            }
        }
        for column in ["smallint", "tinyint"] {
            assert_eq!(typed("select a from t where id = cast(@p_1 as real)", &[&[("id", column)]], None), Cardinality::AtMostOne, "{column}");
            assert_eq!(typed("select a from t where id = -cast(@p_1 as float(24))", &[&[("id", column)]], None), Cardinality::AtMostOne, "{column}");
            assert_eq!(declared_as("select a from t where id = +@n", &[&[("id", column)]], None, &[("@n", "real")]), Cardinality::AtMostOne, "{column}");
        }
        // A sign keeps the value's type.
        assert_eq!(typed("select a from t where id = -cast(@p_1 as float(24))", &[&id], None), Cardinality::Many);
        assert_eq!(declared_as("select a from t where id = -@n", &[&id], None, &[("@n", "real")]), Cardinality::Many);
        // A type the engine doesn't know, and a precision SQL Server refuses, bound nothing.
        for ty in ["dbo.real", "float(54)", "[float](x)", "double", "float(10, 2)"] {
            assert_eq!(typed(&format!("select a from t where id = cast(@p_1 as {ty})"), &[&id], None), Cardinality::Many, "{ty}");
        }
    }

    #[test]
    fn a_declared_variable_is_one_value_of_its_type() {
        let id = [("id", "int")];
        assert_eq!(declared_as("select a from t where id = @n", &[&id], None, &[("@n", "bigint")]), Cardinality::AtMostOne);
        assert_eq!(declared_as("select a from t where id = @N", &[&id], None, &[("@n", "int")]), Cardinality::AtMostOne);
        // A variable of a type the column converts to, one the batch never declared, and one an
        // UPDATE sets as it runs.
        assert_eq!(declared_as("select a from t where id = @n", &[&id], None, &[("@n", "float")]), Cardinality::AtMostOne);
        assert_eq!(declared_as("select a from t where id = @n", &[&id], None, &[("@n", "real")]), Cardinality::Many);
        assert_eq!(declared_as("update t set a = 1 output inserted.a where @n = id", &[&id], None, &[("@n", "real")]), Cardinality::Many);
        assert_eq!(declared_as("select a from t where id = @n", &[&id], None, &[("@n", "nvarchar")]), Cardinality::Many);
        assert_eq!(declared_as("select a from t where id = @m", &[&id], None, &[("@n", "int")]), Cardinality::Many);
        assert_eq!(declared_as("update t set @n = a, a = 1 output inserted.a where id = @n", &[&id], None, &[("@n", "int")]), Cardinality::Many);
        assert_eq!(declared_as("update t set a = 1 output inserted.a where id = @n", &[&id], None, &[("@n", "int")]), Cardinality::AtMostOne);
        // A variable the batch names like a parameter keeps its own type, and a bracketed name is a column's.
        assert_eq!(declared_as("select a from t where id = @p_02", &[&id], None, &[("@p_02", "nvarchar")]), Cardinality::Many);
        assert_eq!(declared_as("select a from t where id = [@p_1]", &[&id], None, &[]), Cardinality::Many);
        assert_eq!(declared_as("select a from t where id = [@n]", &[&id], None, &[("@n", "int")]), Cardinality::Many);
        // An UPDATE that sets a variable reads none as one value, one named like a parameter included.
        assert_eq!(declared_as("update t set @n = a, a = 1 output inserted.a where id = @p_02", &[&id], None, &[("@p_02", "int"), ("@n", "int")]), Cardinality::Many);
        assert_eq!(declared_as("update t set @n = a, a = 1 output inserted.a where id = @p_1", &[&id], None, &[("@n", "int")]), Cardinality::AtMostOne);
        // A name past the statement's parameters is no parameter of its.
        assert_eq!(declared_as("select a from t where id = @p_4", &[&id], None, &[]), Cardinality::Many);
    }

    #[test]
    fn bounds_writes_by_their_output() {
        let s = Parser::parse_sql(&MsSqlDialect {}, "insert into t (a) values (@p_1)").unwrap().pop().unwrap();
        assert_eq!(of(&s, None, 0, Names { params: &[], variables: &[] }).0, Cardinality::None);
        assert_eq!(card("insert into t (a) output inserted.id values (@p_1)", &[]), Cardinality::One);
        let s = Parser::parse_sql(&MsSqlDialect {}, "insert into t (a) output inserted.id values (@p_1)").unwrap().pop().unwrap();
        assert_eq!(of(&s, Some(&Keys { ignores_duplicates: true, ..Keys::default() }), 1, Names { params: &[], variables: &[] }).0, Cardinality::AtMostOne);
        assert_eq!(card("insert into t (a) output inserted.id values (1), (2)", &[]), Cardinality::Many);
        assert_eq!(card("update t set a = 1 output inserted.a where id = @p_1", &[&["id"]]), Cardinality::AtMostOne);
        assert_eq!(card("delete from t output deleted.a where a = @p_1", &[&["id"]]), Cardinality::Many);
        // A write that outputs nothing returns what its table's triggers return, where the server
        // described a result.
        assert_eq!(card("delete from t where id = @p_1", &[&["id"]]), Cardinality::Many);
        let s = Parser::parse_sql(&MsSqlDialect {}, "delete from t where id = @p_1").unwrap().pop().unwrap();
        assert_eq!(of(&s, None, 0, Names { params: &[], variables: &[] }).0, Cardinality::None);
    }
}
