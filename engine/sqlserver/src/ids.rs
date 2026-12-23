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
use sqlparser::ast::{BinaryOperator, Expr, FromTable, Ident, JoinConstraint, JoinOperator, ObjectName, SelectItem, SelectItemQualifiedWildcardKind, SetExpr, Statement, TableFactor, TableObject, TableWithJoins, UnaryOperator, UpdateTableFromKind};

/// An ordinary key of one column, or the only foreign key of a column, enforced and trusted and
/// pointing at such a primary key. Count *all* references before filtering: a disabled constraint
/// or an invisible target cannot make another reference unambiguous. A column in both a primary
/// and a foreign key is neither's. Only names in the current database are looked up by object id.
/// `folds` is whether the database reads a name in either case ([`crate::cardinality::IGNORES_CASE`]).
const KEYS: &str = "pk as (
    select i.object_id, i.index_id, k.column_id
    from sys.indexes i join sys.index_columns k on k.object_id = i.object_id and k.index_id = i.index_id
    where i.is_primary_key = 1 and i.is_disabled = 0 and i.is_hypothetical = 0 and i.has_filter = 0 and k.key_ordinal = 1
      and not exists (select 1 from sys.index_columns z where z.object_id = i.object_id and z.index_id = i.index_id and z.key_ordinal > 1)
), ids (slot, db, owner_schema, owner_table, col, ty, key_schema, key_table, key_name, folds) as (
select t.slot, db_name(), object_schema_name(c.object_id), object_name(c.object_id), c.name, type_name(c.system_type_id),
       object_schema_name(p.object_id), object_name(p.object_id), p.name, case when N'id' = N'ID' collate catalog_default then 1 else 0 end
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
        let [database, schema, table, column, ty, owner, parent, key, _] = row else { return None };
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
    /// The qualifier is an alias, not the table's own name.
    aliased: bool,
    relation: String,
    keys: Vec<Key>,
}

pub(crate) struct Keys<'a> {
    statement: &'a Statement,
    tables: Vec<Table<'a>>,
    /// The name a write with a FROM gives the table it sets, bare or bracketed whole.
    written: Option<(Option<&'a str>, String)>,
    /// Each filter, and whether it sees every table: a WHERE, and the ON of a FROM's last join.
    predicates: Vec<(&'a Expr, bool)>,
    /// Whether the database reads a name in either case ([`KEYS`]).
    folds: bool,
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
pub(crate) fn keys<'a>(statements: Option<&'a [Statement]>, binds: bool) -> Option<Keys<'a>> {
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
    // The name a write gives its table, where a FROM of its own lists the tables it reads.
    let mut written = None;
    let mut joined = |list: &'a [TableWithJoins]| {
        for from in list {
            sources.push(table(&from.relation));
            for (at, join) in from.joins.iter().enumerate() {
                sources.push(table(&join.relation));
                use JoinOperator::*;
                if let Join(k) | Inner(k) | Left(k) | LeftOuter(k) | Right(k) | RightOuter(k) | FullOuter(k) = &join.join_operator {
                    if let JoinConstraint::On(condition) = k {
                        predicates.push((condition, list.len() == 1 && at + 1 == from.joins.len()));
                    }
                }
            }
        }
    };
    let selection = match statement {
        Statement::Query(q) if q.with.is_none() => {
            let SetExpr::Select(s) = q.body.as_ref() else { return None };
            joined(&s.from);
            s.selection.as_ref()
        }
        Statement::Insert(i) => {
            let TableObject::TableName(name) = &i.table else { return None };
            sources.push(Some((name, None)));
            None
        }
        Statement::Update(u) if u.table.joins.is_empty() => {
            match &u.from {
                None => sources.push(table(&u.table.relation)),
                Some(UpdateTableFromKind::AfterSet(from)) => {
                    joined(from);
                    written = Some(table(&u.table.relation)?.0);
                }
                Some(UpdateTableFromKind::BeforeSet(_)) => return None,
            }
            u.selection.as_ref()
        }
        Statement::Delete(d) if d.using.is_none() => {
            let (FromTable::WithFromKeyword(from) | FromTable::WithoutKeyword(from)) = &d.from;
            match (d.tables.as_slice(), from.as_slice()) {
                ([], [TableWithJoins { relation, joins }]) if joins.is_empty() => sources.push(table(relation)),
                ([target], from) => {
                    joined(from);
                    written = Some(target);
                }
                _ => return None,
            }
            d.selection.as_ref()
        }
        _ => return None,
    };
    predicates.extend(selection.map(|condition| (condition, true)));
    let named = |name: &'a ObjectName| {
        let parts = name.0.iter().map(|p| p.as_ident().map(|i| i.value.as_str())).collect::<Option<Vec<_>>>()?;
        let &last = parts.last()?;
        let local = parts.len() <= 2 && !last.starts_with(['@', '#']);
        local.then(|| (last, parts.iter().map(|part| bracket(part)).collect::<Vec<_>>().join(".")))
    };
    let mut tables = Vec::new();
    for source in sources {
        let (name, alias) = source?;
        let (last, relation) = named(name)?;
        tables.push(Table { qualifier: alias.unwrap_or(last), aliased: alias.is_some(), relation, keys: Vec::new() });
    }
    let written = match written {
        None => None,
        Some(name) => named(name).map(|(last, relation)| Some(((name.0.len() == 1).then_some(last), relation)))?,
    };
    // sp_executesql takes the SQL and declarations, and the describe itself two parameters.
    if tables.is_empty() || tables.len() + 4 > 2100 {
        return None;
    }
    Some(Keys { statement, tables, written, predicates, folds: false })
}

/// The name of a column. Written without brackets or quotes, a reserved word, a variable or a name
/// that opens with `$` is none: `identitycol` and `$identity` are the table's IDENTITY column,
/// whatever it is called, even beside a column named `[identitycol]`, and `user` is the function.
fn named(ident: &Ident) -> Option<&str> {
    let word = crate::batch::is_reserved(&ident.value, ident.quote_style) || crate::reads::variable(ident) || (ident.quote_style.is_none() && ident.value.starts_with('$'));
    (!word).then_some(ident.value.as_str())
}

fn column(expr: &Expr) -> Option<(Option<&str>, &str)> {
    match expr {
        Expr::Nested(e) => column(e),
        Expr::Identifier(i) => Some((None, named(i)?)),
        Expr::CompoundIdentifier(parts) => {
            let [q, c] = parts.as_slice() else { return None };
            Some((Some(&q.value), named(c)?))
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
        let mut args = vec![json!(sql), declared.clone()];
        args.extend(self.tables.iter().map(|t| json!(t.relation)));
        for table in &mut self.tables {
            table.keys.clear();
        }
        // A catalog view an account is denied fails the whole query: the statement's own describe
        // needs none of them, and gives every type but the keys.
        let Ok(mut rows) = host.query(&query, args, Scope::Statement)? else {
            return host.query(FIRST_RESULT_SET, vec![json!(sql), declared], Scope::Statement);
        };
        // Only the original describe columns take part in comparing wider bindings.
        rows.retain_mut(|row| {
            let Some(slot) = row.get(17).and_then(Value::as_u64) else {
                row.truncate(17);
                return true;
            };
            if let (Some(table), Some(key)) = (self.tables.get_mut(slot as usize), Key::read(&row[18..])) {
                self.folds = row.last().and_then(Value::as_u64) == Some(1);
                table.keys.push(key);
            }
            false
        });
        Some(Ok(rows))
    }

    /// Whether the database reads two names as one: as spelled, or in either case where it says so,
    /// never on the client's idea of its collation.
    fn same(&self, a: &str, b: &str) -> bool {
        a == b || (self.folds && a.eq_ignore_ascii_case(b))
    }

    /// The one table a filter's column is of: the one its qualifier names, or the only one. Where the
    /// filter sees `every` table, a bare name is the one's that has a key of that name: the server
    /// refuses a name two of them have, and it took the statement.
    fn source(&self, qualifier: Option<&str>, name: &str, every: bool) -> Option<&Table<'_>> {
        let bare = qualifier.is_none() && every;
        let mut tables = self.tables.iter().filter(|t| qualifier.is_none_or(|q| self.same(t.qualifier, q)) && (!bare || self.key(Some(*t), name).is_some()));
        tables.next().filter(|_| tables.next().is_none())
    }

    /// The table a write sets the columns of: the one it names, or the one its FROM lists by that
    /// alias or by that whole name. None where the name may be another's too, in any case, as an
    /// alias that is also a listed table's name.
    fn target(&self) -> Option<&Table<'_>> {
        let Some((alias, relation)) = &self.written else { return self.tables.first() };
        let names = |t: &Table, same: &dyn Fn(&str, &str) -> bool| alias.is_some_and(|a| t.aliased && same(t.qualifier, a)) || same(&t.relation, relation);
        let mut listed = self.tables.iter().filter(|t| names(t, &|a, b| a.eq_ignore_ascii_case(b)));
        let table = listed.next().filter(|_| listed.next().is_none())?;
        names(table, &|a, b| self.same(a, b)).then_some(table)
    }

    fn key<'t>(&self, table: Option<&'t Table>, name: &str) -> Option<&'t Key> {
        table?.keys.iter().find(|k| self.same(&k.column, name))
    }

    pub(crate) fn apply(&self, analysis: &mut Analysis, rows: &[Vec<Value>]) {
        let target = self.target();
        // The core compares a repeated parameter use by use, with a separate name for each.
        let once = |name: &str| analysis.rewritten.tokens.iter().filter(|t| t.name == name).count() == 1;
        let mut bind = |table: Option<&Table>, name: &str, expr: &Expr| {
            let Some(key) = self.key(table, name) else { return };
            let Some(name) = param(expr, &analysis.rewritten.order).filter(|name| once(name)) else { return };
            if let Some(p) = analysis.params.iter_mut().find(|p| p.name == *name) {
                p.identity = key.identity(&p.ty);
            }
        };
        writes(self.statement, |column, value| {
            if let Some(name) = column.and_then(|c| c.as_ident()).and_then(named) {
                bind(target, name, value);
            }
        });
        for (condition, every) in &self.predicates {
            comparisons(condition, &mut |qualifier, name, value| bind(self.source(qualifier, name, *every), name, value));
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
            // An OUTPUT's `inserted` and `deleted` are the table the write sets.
            let written = !matches!(self.statement, Statement::Query(_)) && qualifier.is_some_and(|q| q.eq_ignore_ascii_case("inserted") || q.eq_ignore_ascii_case("deleted"));
            for i in place {
                let Some(row) = visible.get(i) else { continue };
                let from = self.tables.iter().filter(|t| if written { target.is_some_and(|w| std::ptr::eq(*t, w)) } else { qualifier.is_none_or(|q| self.same(t.qualifier, q)) });
                // Without a qualifier, a renamed column from a view could have a
                // different name at its point of use than at the reported origin.
                let unqualified_join = qualifier.is_none() && self.tables.len() > 1;
                let field = name.or_else(|| row.get(2)?.as_str());
                let mut key = from.flat_map(|t| &t.keys).find(|k| k.origin(row) && (!unqualified_join || field.is_some_and(|f| self.same(f, &k.column))));
                if written && [9, 10, 11, 15, 16].into_iter().all(|n| row.get(n).is_some_and(Value::is_null)) {
                    key = name.and_then(|name| self.key(target, name));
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_word_without_brackets_that_names_no_column_is_none() {
        for (written, name) in [
            ("t.n", Some("n")), ("[identitycol]", Some("identitycol")), ("t.[identitycol]", Some("identitycol")), ("t.\"rowguidcol\"", Some("rowguidcol")), ("[$identity]", Some("$identity")), ("[user]", Some("user")),
            ("identitycol", None), ("t.IdentityCol", None), ("rowguidcol", None), ("t.rowguidcol", None), ("$identity", None), ("t.$rowguid", None), ("user", None), ("@n", None),
        ] {
            // One the parser reads as no name at all is none either.
            let statements = crate::batch::parse(&format!("select t.n from t where {written} = 1")).unwrap_or_default();
            let read = statements.first().and_then(|statement| {
                let Statement::Query(q) = statement else { return None };
                let SetExpr::Select(s) = q.body.as_ref() else { return None };
                let Some(Expr::BinaryOp { left, .. }) = &s.selection else { return None };
                column(left).map(|(_, name)| name.to_string())
            });
            assert_eq!(read.as_deref(), name, "{written}");
        }
    }

    #[test]
    fn a_write_with_a_from_sets_the_one_table_its_name_can_mean() {
        for (sql, exact, folded) in [
            ("update b set author = @a from posts b join people p on p.id = b.author", Some("[posts]"), Some("[posts]")),
            ("update posts set author = @a from posts join people p on p.id = posts.author", Some("[posts]"), Some("[posts]")),
            ("update posts set author = @a from posts b join people p on p.id = b.author", Some("[posts]"), Some("[posts]")),
            ("update archive.posts set author = @a from archive.posts b join posts p on p.id = b.id", Some("[archive].[posts]"), Some("[archive].[posts]")),
            ("delete b from posts b join people p on p.id = b.author", Some("[posts]"), Some("[posts]")),
            ("update B set author = @a from posts b join people p on p.id = b.author", None, Some("[posts]")),
            // An alias that is another listed table's name, in either case; a table of another
            // schema; one listed twice, or not at all.
            ("update b set author = @a from posts b join b x on x.id = b.id", None, None),
            ("update B set author = @a from posts b join B x on x.id = b.id", None, None),
            ("update posts set author = @a from archive.posts join people p on p.id = archive.posts.author", None, None),
            ("update posts set author = @a from posts x join posts y on y.id = x.id", None, None),
            ("update posts set author = @a from people p", None, None),
        ] {
            let statements = crate::batch::parse(sql).unwrap();
            let mut keys = keys(Some(&statements), true).unwrap_or_else(|| panic!("{sql}"));
            for (folds, relation) in [(false, exact), (true, folded)] {
                keys.folds = folds;
                assert_eq!(keys.target().map(|t| t.relation.as_str()), relation, "{sql}, {folds}");
            }
        }
    }
}
