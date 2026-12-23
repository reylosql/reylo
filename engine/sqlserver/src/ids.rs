//! The ID a column holds, not whether it is unique in a result. Browse mode names a column's
//! origin but says neither whether the key is primary nor which key a foreign key references.
//! Match its origin to the same local table the statement reads. For parameters (and OUTPUT,
//! whose columns can lack an origin) follow only direct uses in a single statement.

use crate::api::{Analysis, DbError, Scope};
use crate::sqlserver::FIRST_RESULT_SET;
use crate::host::{Host, Lazy};
use crate::params::{param, writes};
use reylo_engine_core::host::as_bool;
use reylo_engine_core::types::Type;
use serde_json::{json, Value};
use sqlparser::ast::{BinaryOperator, Expr, FromTable, JoinConstraint, JoinOperator, ObjectName, SelectItem, SelectItemQualifiedWildcardKind, SetExpr, Statement, TableFactor, TableObject, TableWithJoins, UnaryOperator};

/// An ordinary key of one column, or the only foreign key of a column, enforced and trusted and
/// pointing at such a primary key. Count *all* references before filtering: a disabled constraint
/// or an invisible target cannot make another reference unambiguous. A column in both a primary
/// and a foreign key is neither's. Only names in the current database are looked up by object id.
const KEYS: &str = "pk as (
    select i.object_id, i.index_id, k.column_id
    from sys.indexes i join sys.index_columns k on k.object_id = i.object_id and k.index_id = i.index_id
    where i.is_primary_key = 1 and i.is_disabled = 0 and i.is_hypothetical = 0 and i.has_filter = 0 and k.key_ordinal = 1
      and not exists (select 1 from sys.index_columns z where z.object_id = i.object_id and z.index_id = i.index_id and z.key_ordinal > 1)
), ids (slot, db, owner_schema, owner_table, col, ty, key_schema, key_table, key_name) as (
select t.slot, db_name(), object_schema_name(c.object_id), object_name(c.object_id), c.name, type_name(c.system_type_id),
       object_schema_name(p.object_id), object_name(p.object_id), p.name
from requested t join sys.columns c on c.object_id = object_id(t.relation, N'U')
left join sys.foreign_key_columns r on r.parent_object_id = c.object_id and r.parent_column_id = c.column_id
left join sys.foreign_keys f on f.object_id = r.constraint_object_id
join pk on pk.object_id = coalesce(r.referenced_object_id, c.object_id) and pk.column_id = coalesce(r.referenced_column_id, c.column_id)
join sys.columns p on p.object_id = pk.object_id and p.column_id = pk.column_id
where parsename(t.relation, 3) is null and parsename(t.relation, 4) is null
  and c.is_computed = 0 and p.is_computed = 0 and c.is_masked = 0 and p.is_masked = 0
  and not exists (select 1 from sys.foreign_key_columns x where x.parent_object_id = p.object_id and x.parent_column_id = p.column_id)
  and (r.constraint_object_id is null or (
       f.key_index_id = pk.index_id and f.is_disabled = 0 and f.is_not_trusted = 0 and f.is_not_for_replication = 0
       and not exists (select 1 from sys.foreign_key_columns x where x.constraint_object_id = r.constraint_object_id and x.constraint_column_id > 1)
       and not exists (select 1 from sys.foreign_key_columns x where x.parent_object_id = c.object_id and x.parent_column_id = c.column_id and x.constraint_object_id <> r.constraint_object_id)
       and not exists (select 1 from pk child where child.object_id = c.object_id and child.column_id = c.column_id))))";

struct Key {
    database: String,
    schema: String,
    table: String,
    column: String,
    ty: String,
    id: String,
}

fn bracket(name: &str) -> String {
    format!("[{}]", name.replace(']', "]]"))
}

fn quoted(name: &str) -> String {
    if name.bytes().enumerate().all(|(i, c)| c == b'_' || c.is_ascii_alphabetic() || (i > 0 && c.is_ascii_digit())) {
        name.to_string()
    } else {
        bracket(name)
    }
}

impl Key {
    fn read(row: &[Value]) -> Option<Key> {
        let [database, schema, table, column, ty, owner, parent, key] = row else { return None };
        let ty = ty.as_str()?.to_ascii_lowercase();
        if !matches!(ty.as_str(), "tinyint" | "smallint" | "int" | "bigint" | "char" | "varchar" | "nchar" | "nvarchar" | "uniqueidentifier") {
            return None;
        }
        Some(Key {
            database: database.as_str()?.into(),
            schema: schema.as_str()?.into(),
            table: table.as_str()?.into(),
            column: column.as_str()?.into(),
            ty,
            id: format!("{}.{}.{}", quoted(owner.as_str()?), quoted(parent.as_str()?), quoted(key.as_str()?)),
        })
    }

    fn identity(&self, ty: &Type) -> Option<String> {
        (ty.label.as_ref() == Some(&self.ty)).then(|| self.id.clone())
    }

    fn origin(&self, row: &[Value]) -> bool {
        row.get(15).is_some_and(Value::is_null)
            && [16, 9, 10, 11].into_iter().zip([&self.database, &self.schema, &self.table, &self.column]).all(|(i, name)| row.get(i).and_then(Value::as_str) == Some(name.as_str()))
    }
}

struct Table<'a> {
    qualifier: &'a str,
    relation: String,
    keys: Vec<Key>,
}

pub(crate) struct Keys<'a> {
    statement: &'a Statement,
    tables: Vec<Table<'a>>,
    predicates: Vec<&'a Expr>,
}

fn table(factor: &TableFactor) -> Option<(&ObjectName, Option<&str>)> {
    // The table's current constraints say nothing about a historical version.
    let TableFactor::Table { name, alias, args: None, version: None, .. } = factor else { return None };
    if alias.as_ref().is_some_and(|a| !a.columns.is_empty()) {
        return None;
    }
    Some((name, alias.as_ref().map(|a| a.name.value.as_str())))
}

/// No local fallback for a database-qualified name, CTE, variable, or a batch that could change
/// databases. Only a direct column, a star or a parameter can take a key.
pub(crate) fn keys(statements: Option<&[Statement]>, binds: bool) -> Option<Keys<'_>> {
    let [statement] = statements? else { return None };
    if !binds && !crate::sqlserver::result_items(statement).is_some_and(|items| items.iter().any(|item| match item {
        SelectItem::UnnamedExpr(e) | SelectItem::ExprWithAlias { expr: e, .. } => column(e).is_some(),
        SelectItem::Wildcard(_) | SelectItem::QualifiedWildcard(..) => true,
        _ => false,
    })) {
        return None;
    }
    let mut sources = Vec::new();
    let mut predicates = Vec::new();
    let selection = match statement {
        Statement::Query(q) if q.with.is_none() => {
            let SetExpr::Select(s) = q.body.as_ref() else { return None };
            for from in &s.from {
                sources.push(table(&from.relation));
                for join in &from.joins {
                    sources.push(table(&join.relation));
                    use JoinOperator::*;
                    if let Join(k) | Inner(k) | Left(k) | LeftOuter(k) | Right(k) | RightOuter(k) | FullOuter(k) = &join.join_operator {
                        if let JoinConstraint::On(condition) = k {
                            predicates.push(condition);
                        }
                    }
                }
            }
            s.selection.as_ref()
        }
        Statement::Insert(i) => {
            let TableObject::TableName(name) = &i.table else { return None };
            sources.push(Some((name, None)));
            None
        }
        Statement::Update(u) if u.from.is_none() && u.table.joins.is_empty() => {
            sources.push(table(&u.table.relation));
            u.selection.as_ref()
        }
        Statement::Delete(d) if d.tables.is_empty() && d.using.is_none() => {
            let (FromTable::WithFromKeyword(from) | FromTable::WithoutKeyword(from)) = &d.from;
            let [TableWithJoins { relation, joins }] = from.as_slice() else { return None };
            if !joins.is_empty() {
                return None;
            }
            sources.push(table(relation));
            d.selection.as_ref()
        }
        _ => return None,
    };
    predicates.extend(selection);
    let mut tables = Vec::new();
    for source in sources {
        let (name, alias) = source?;
        let parts = name.0.iter().map(|p| p.as_ident().map(|i| i.value.as_str())).collect::<Option<Vec<_>>>()?;
        let &last = parts.last()?;
        if parts.len() > 2 || last.starts_with(['@', '#']) {
            return None;
        }
        let relation = parts.iter().map(|part| bracket(part)).collect::<Vec<_>>().join(".");
        tables.push(Table { qualifier: alias.unwrap_or(last), relation, keys: Vec::new() });
    }
    // sp_executesql takes the SQL and declarations, and the describe itself two parameters.
    if tables.is_empty() || tables.len() + 4 > 2100 {
        return None;
    }
    Some(Keys { statement, tables, predicates })
}

fn column(expr: &Expr) -> Option<(Option<&str>, &str)> {
    match expr {
        Expr::Nested(e) => column(e),
        Expr::Identifier(i) => Some((None, &i.value)),
        Expr::CompoundIdentifier(parts) => {
            let [q, c] = parts.as_slice() else { return None };
            Some((Some(&q.value), &c.value))
        }
        _ => None,
    }
}

impl Keys<'_> {
    /// Ask for the key rows with the main describe, even when it describes a write with no
    /// result columns. The disjoint join preserves both row sets without converting their
    /// types or collations. Only parameter numbers and slot indices enter the query text.
    pub(crate) fn describe(&mut self, host: &Host, sql: &str, declared: Value) -> Lazy<Result<Vec<Vec<Value>>, DbError>> {
        let values = (0..self.tables.len()).map(|n| format!("({n}, @P{})", n + 3)).collect::<Vec<_>>().join(", ");
        let query = format!("with requested as (select * from (values {values}) v(slot, relation)), {KEYS} \
            select d.*, k.* from ({FIRST_RESULT_SET} offset 0 rows) d full join ids k on 1 = 0 order by d.column_ordinal");
        let mut args = vec![json!(sql), declared];
        args.extend(self.tables.iter().map(|t| json!(t.relation)));
        Some(host.query(&query, args, Scope::Statement)?.map(|mut rows| {
            for table in &mut self.tables {
                table.keys.clear();
            }
            // Only the original describe columns take part in comparing wider bindings.
            rows.retain_mut(|row| {
                let Some(slot) = row.get(17).and_then(Value::as_u64) else {
                    row.truncate(17);
                    return true;
                };
                if let (Some(table), Some(key)) = (self.tables.get_mut(slot as usize), Key::read(&row[18..])) {
                    table.keys.push(key);
                }
                false
            });
            rows
        }))
    }

    // Exact spelling is sufficient even on a case-sensitive catalog. Never fold names on the
    // client's idea of the collation, or resolve an unqualified use among several tables.
    fn key(&self, qualifier: Option<&str>, name: &str) -> Option<&Key> {
        let mut tables = self.tables.iter().filter(|t| qualifier.is_none_or(|q| t.qualifier == q));
        let table = tables.next()?;
        if tables.next().is_some() {
            return None;
        }
        table.keys.iter().find(|k| k.column == name)
    }

    pub(crate) fn apply(&self, analysis: &mut Analysis, rows: &[Vec<Value>]) {
        // The core compares repeated parameters use by use, with a separate name for each.
        if analysis.rewritten.order.len() == analysis.rewritten.spans.len() {
            let mut bind = |qualifier: Option<&str>, name: &str, expr: &Expr| {
                let Some(key) = self.key(qualifier, name) else { return };
                let Some(name) = param(expr, &analysis.rewritten.order) else { return };
                if let Some(p) = analysis.params.iter_mut().find(|p| p.name == *name) {
                    p.identity = key.identity(&p.ty);
                }
            };
            writes(self.statement, |column, value| {
                if let Some(name) = column.and_then(|c| c.as_ident()) {
                    bind(None, &name.value, value);
                }
            });
            for condition in &self.predicates {
                comparisons(condition, &mut bind);
            }
        }
        let Some(items) = crate::sqlserver::result_items(self.statement) else { return };
        let widths: Vec<_> = items.iter().map(|item| (!matches!(item, SelectItem::Wildcard(_) | SelectItem::QualifiedWildcard(_, _))).then_some(1)).collect();
        let visible: Vec<_> = rows.iter().filter(|r| !r.first().and_then(as_bool).unwrap_or(false)).collect();
        for (item, place) in items.iter().zip(crate::analysis::places(&widths, analysis.columns.len())) {
            let Some(place) = place else { continue };
            let (qualifier, name) = match item {
                SelectItem::UnnamedExpr(e) | SelectItem::ExprWithAlias { expr: e, .. } => {
                    let Some((q, name)) = column(e) else { continue };
                    (q, Some(name))
                }
                SelectItem::Wildcard(_) => (None, None),
                SelectItem::QualifiedWildcard(SelectItemQualifiedWildcardKind::ObjectName(q), _) => {
                    let Some(alias) = q.0.last().and_then(|p| p.as_ident()) else { continue };
                    (Some(alias.value.as_str()), None)
                }
                _ => continue,
            };
            // Browse mode may look through a view to a base table that also occurs on
            // its own in the join. Such a table cannot vouch for the view's columns.
            let query = matches!(self.statement, Statement::Query(_));
            for i in place {
                let Some(row) = visible.get(i) else { continue };
                let from = self.tables.iter().filter(|t| !query || qualifier.is_none_or(|q| t.qualifier == q));
                // Without a qualifier, a renamed column from a view could have a
                // different name at its point of use than at the reported origin.
                let unqualified_join = query && qualifier.is_none() && self.tables.len() > 1;
                let field = name.or_else(|| row.get(2)?.as_str());
                let mut key = from.flat_map(|t| &t.keys).find(|k| k.origin(row) && (!unqualified_join || field == Some(&k.column)));
                if !query && [9, 10, 11, 15, 16].into_iter().all(|n| row.get(n).is_some_and(Value::is_null)) {
                    if let (Some(q), Some(name)) = (qualifier, name) {
                        if q.eq_ignore_ascii_case("inserted") || q.eq_ignore_ascii_case("deleted") {
                            key = self.key(None, name);
                        }
                    }
                }
                let c = &mut analysis.columns[i];
                c.identity = key.and_then(|k| k.identity(&c.ty));
            }
        }
    }
}

fn comparisons(e: &Expr, bind: &mut impl FnMut(Option<&str>, &str, &Expr)) {
    match e {
        Expr::Nested(e) => comparisons(e, bind),
        Expr::BinaryOp { left, op: BinaryOperator::And | BinaryOperator::Or, right } => {
            comparisons(left, bind);
            comparisons(right, bind);
        }
        Expr::UnaryOp { op: UnaryOperator::Not, expr } => comparisons(expr, bind),
        Expr::BinaryOp { left, op: BinaryOperator::Eq | BinaryOperator::NotEq, right } => {
            for (field, value) in [(left, right), (right, left)] {
                if let Some((q, name)) = column(field) {
                    bind(q, name, value);
                }
            }
        }
        Expr::InList { expr, list, .. } => {
            if let Some((q, name)) = column(expr) {
                for value in list {
                    bind(q, name, value);
                }
            }
        }
        _ => {}
    }
}
