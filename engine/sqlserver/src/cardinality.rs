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
//!   GROUP BY, which returns no more rows than it reads: a key of an index that is unique, not
//!   filtered and not disabled ([`UNIQUE_KEYS`]), compared with a value SQL Server converts to the
//!   column's type rather than the other way round. A column converted to the value's type
//!   compares as its conversion does, which can make two keys equal: `'01'` and `'1'` both equal
//!   `1`, two `int`s one `real`, two `bigint`s one `float`, and `'ß'` the `N'ss'` a SQL collation
//!   keeps apart.
//!   A variable the batch declared is such a value, of its declared type, where the statement
//!   assigns no variable as it runs (`update … set @n = @n + 1`).
//!   A common table expression named like a table is no table.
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
use sqlparser::ast::{BinaryOperator, DataType, ExactNumberInfo, Expr, FromTable, OutputClause, Query, Select, SetExpr, Statement, TableFactor, TableWithJoins, TopQuantity};

/// The columns of each unique index of the table `@P1` names, in key order: an index that is
/// unique, not filtered (a filtered one holds only its filter's rows to it), not disabled and not
/// hypothetical, its included columns left out. Only a user table of this database has keys here:
/// a view or a synonym has none of its own, and a name with a database part has an object id of
/// that database's.
///
/// Then, with no index's id, each CHECK of the table that holds of every row it holds
/// ([`crate::implied`]): enabled, trusted (not added or enabled again `WITH NOCHECK`, which
/// leaves the rows there unchecked) and enforced on a replication agent's writes too. Its row is
/// NULL, its definition, and the table's columns with their system types' names and collations as
/// JSON, which say what its comparisons mean; none that is computed, which a session with other
/// `set` options than the one that wrote the row computes again.
pub const UNIQUE_KEYS: &str = "select x.index_id, x.name, x.type, x.collation from ( \
    select i.index_id, ic.key_ordinal, convert(nvarchar(max), c.name) collate database_default as name, convert(nvarchar(max), type_name(c.system_type_id)) collate database_default as type, c.collation_name as collation from sys.indexes i \
    join sys.index_columns ic on ic.object_id = i.object_id and ic.index_id = i.index_id \
    join sys.columns c on c.object_id = ic.object_id and c.column_id = ic.column_id \
    where i.object_id = object_id(@P1) and parsename(@P1, 3) is null and parsename(@P1, 4) is null and objectproperty(i.object_id, 'IsUserTable') = 1 \
    and i.is_unique = 1 and i.has_filter = 0 and i.is_disabled = 0 and i.is_hypothetical = 0 and ic.is_included_column = 0 \
    union all select null, null, k.definition collate database_default, \
      (select c.name as n, type_name(c.system_type_id) as t, c.collation_name as c from sys.columns c where c.object_id = k.parent_object_id and c.is_computed = 0 for json path) collate database_default, null from sys.check_constraints k \
    where k.parent_object_id = object_id(@P1) and parsename(@P1, 3) is null and parsename(@P1, 4) is null and objectproperty(k.parent_object_id, 'IsUserTable') = 1 \
    and k.is_disabled = 0 and k.is_not_trusted = 0 and k.is_not_for_replication = 0 \
    ) x order by x.index_id, x.key_ordinal";

/// Whether an INSERT into the table `@P1` names may be left with no row: its table has a unique
/// index that ignores a duplicate rather than refuse it, or the name is no user table of this
/// database (a view, a synonym, a table of another database), whose indexes aren't read.
pub const IGNORES_DUPLICATES: &str = "select case when parsename(@P1, 3) is null and parsename(@P1, 4) is null and objectproperty(object_id(@P1), 'IsUserTable') = 1 \
    then (select count(*) from sys.indexes where object_id = object_id(@P1) and ignore_dup_key = 1) else 1 end";

/// One column of a unique key: its name as the catalog writes it, its type's name and its collation.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct KeyColumn {
    pub name: String,
    pub ty: String,
    pub collation: Option<String>,
}

/// The unique keys of the one table a statement's row count turns on, and for an INSERT whether
/// its table ignores duplicates.
#[derive(Debug, Clone, Default)]
pub struct Keys {
    pub keys: Vec<Vec<KeyColumn>>,
    pub ignores_duplicates: bool,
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

/// The one table a lookup reads or writes, with the name its columns are qualified by.
fn lookup_table(statement: &Statement) -> Option<(&TableFactor, Option<&Expr>)> {
    match statement {
        Statement::Query(q) => {
            let s = lone_select(q)?;
            // A SELECT its form bounds reads no key.
            if by_form(s, Level::Statement).is_some() {
                return None;
            }
            let [TableWithJoins { relation, joins }] = s.from.as_slice() else { return None };
            joins.is_empty().then_some((relation, s.selection.as_ref()))
        }
        Statement::Update(u) if u.table.joins.is_empty() && u.from.is_none() => Some((&u.table.relation, u.selection.as_ref())),
        Statement::Delete(d) if d.tables.is_empty() && d.using.is_none() => {
            let (FromTable::WithFromKeyword(from) | FromTable::WithoutKeyword(from)) = &d.from;
            let [TableWithJoins { relation, joins }] = from.as_slice() else { return None };
            joins.is_empty().then_some((relation, d.selection.as_ref()))
        }
        _ => None,
    }
}

fn lone_select(q: &Query) -> Option<&Select> {
    match q.body.as_ref() {
        SetExpr::Select(s) => Some(s),
        _ => None,
    }
}

/// The table a lookup reads or writes, as the statement names it, which [`UNIQUE_KEYS`] is
/// asked of: one its WHERE may bound by a key.
pub(crate) fn looked_up(statement: &Statement) -> Option<String> {
    let (TableFactor::Table { name, args: None, .. }, Some(_)) = lookup_table(statement)? else { return None };
    (!is_cte(statement, name)).then(|| name.to_string())
}

/// The unique keys of the table a lookup reads, and whether the table an INSERT writes ignores
/// duplicates, asked where the statement is one.
pub fn keys(statement: &Statement, host: &Host) -> Lazy<Keys> {
    if let Statement::Insert(i) = statement {
        let sqlparser::ast::TableObject::TableName(name) = &i.table else { return Some(Keys::default()) };
        let ignores = match host.query(IGNORES_DUPLICATES, vec![json!(name.to_string())], Scope::Statement)? {
            Ok(rows) => rows.first().and_then(|r| r.first()).and_then(Value::as_i64) != Some(0),
            // Not known: as if it did.
            Err(_) => true,
        };
        return Some(Keys { keys: Vec::new(), ignores_duplicates: ignores });
    }
    let Some(table) = looked_up(statement) else { return Some(Keys::default()) };
    let rows = match host.query(UNIQUE_KEYS, vec![json!(table)], Scope::Statement)? {
        Ok(rows) => rows,
        Err(_) => return Some(Keys::default()),
    };
    let mut by_index: Vec<(i64, Vec<KeyColumn>)> = Vec::new();
    for row in &rows {
        let (Some(index), Some(column)) = (row.first().and_then(Value::as_i64), row.get(1).and_then(as_str)) else { continue };
        let column = KeyColumn { name: column.to_string(), ty: row.get(2).and_then(as_str).unwrap_or_default().to_ascii_lowercase(), collation: row.get(3).and_then(as_str).map(String::from) };
        match by_index.last_mut() {
            Some((i, cols)) if *i == index => cols.push(column),
            _ => by_index.push((index, vec![column])),
        }
    }
    Some(Keys { keys: by_index.into_iter().map(|(_, cols)| cols).collect(), ignores_duplicates: false })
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

/// At most one row where the statement's one table is looked up by a whole unique key.
fn lookup(statement: &Statement, keys: Option<&Keys>, names: Names) -> (Cardinality, Option<String>) {
    let Some((TableFactor::Table { name, alias, args: None, .. }, Some(selection))) = lookup_table(statement) else { return (Cardinality::Many, None) };
    let Some(keys) = keys else { return (Cardinality::Many, None) };
    if is_cte(statement, name) {
        return (Cardinality::Many, None);
    }
    let qualifier = alias.as_ref().map(|a| a.name.value.clone()).or_else(|| name.0.last().map(|p| p.to_string().trim_matches(|c| c == '[' || c == ']').to_string()));
    let mut equal: Vec<(String, &Expr)> = Vec::new();
    pinned(selection, qualifier.as_deref(), &mut equal);
    // An UPDATE that sets a variable changes it row by row, so the WHERE may read it as another value.
    let assigns = matches!(statement, Statement::Update(u) if u.assignments.iter().any(|a| a.target.to_string().starts_with('@')));
    let names = if assigns { Names { variables: &[], ..names } } else { names };
    let found = keys.keys.iter().any(|key| !key.is_empty() && key.iter().all(|c| equal.iter().any(|(name, value)| *name == c.name && keeps_column(c, value, names))));
    if found {
        (Cardinality::AtMostOne, None)
    } else {
        (Cardinality::Many, None)
    }
}

/// The columns the WHERE's top-level conjuncts hold equal to an expression, with the expression.
fn pinned<'a>(e: &'a Expr, qualifier: Option<&str>, out: &mut Vec<(String, &'a Expr)>) {
    match e {
        Expr::Nested(inner) => pinned(inner, qualifier, out),
        Expr::BinaryOp { left, op: BinaryOperator::And, right } => {
            pinned(left, qualifier, out);
            pinned(right, qualifier, out);
        }
        Expr::BinaryOp { left, op: BinaryOperator::Eq, right } => {
            for (column, value) in [(left, right), (right, left)] {
                if let Some(name) = column_of(column, qualifier) {
                    out.push((name, value.as_ref()));
                }
            }
        }
        _ => {}
    }
}

/// The column of the table an expression is, unqualified or qualified by the table's name or alias.
fn column_of(e: &Expr, qualifier: Option<&str>) -> Option<String> {
    let bare = |i: &sqlparser::ast::Ident| i.value.clone();
    match e {
        Expr::Nested(inner) => column_of(inner, qualifier),
        Expr::Identifier(i) => Some(bare(i)),
        Expr::CompoundIdentifier(parts) if parts.len() == 2 && qualifier.is_some_and(|q| q == parts[0].value) => Some(bare(&parts[1])),
        _ => None,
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
/// variable the batch declared, of its declared type; a literal; or a cast of any of them.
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
                V::Number(n, _) if n.contains(['e', 'E']) => "float",
                V::Number(n, _) if n.contains('.') => "numeric",
                V::Number(_, _) => "int",
                V::HexStringLiteral(_) => "varbinary",
                _ => return None,
            }
            .into(),
        )),
        Expr::UnaryOp { op: sqlparser::ast::UnaryOperator::Minus | sqlparser::ast::UnaryOperator::Plus, expr } => match value_type(expr, names)? {
            ValueType::Named(t) if matches!(t.as_str(), "int" | "numeric" | "float" | "real") => Some(ValueType::Named(t)),
            _ => None,
        },
        Expr::Cast { data_type, expr, .. } if value_type(expr, names).is_some() => Some(ValueType::Named(system_type(data_type))),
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
fn keeps_column(column: &KeyColumn, value: &Expr, names: Names) -> bool {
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
        let keys = Keys { keys: keys.iter().map(|k| k.iter().map(|(c, t)| KeyColumn { name: c.to_string(), ty: t.to_string(), collation: collation.map(String::from) }).collect()).collect(), ignores_duplicates: false };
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
        // A common table expression named like the table is not the table, however its name is quoted.
        for name in ["t", "[t]", "\"T\""] {
            let sql = format!("with t as (select id from dbo.t cross join (values (1), (2)) x (n)) select id from {name} where id = @p_1");
            assert_eq!(card(&sql, &[&["id"]]), Cardinality::Many, "{sql}");
        }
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
        assert_eq!(of(&s, Some(&Keys { keys: Vec::new(), ignores_duplicates: true }), 1, Names { params: &[], variables: &[] }).0, Cardinality::AtMostOne);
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
