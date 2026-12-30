//! The labels of an ENUM or a SET column, the shape and the SRID of a spatial one, and what a JSON one was
//! written from, that a result column or a value inside a document reads through derived tables, WITH
//! queries and UNIONs, which the server's prepare does not give (measured on 8.4):
//!
//! - Through a derived table or a WITH query the column keeps the ENUM or SET flag, and its origin
//!   is the base table with the derived column's own name (`select x.r from (select role as r from
//!   users) x` reads `users.r`), which may be another column of that table or none. So does a
//!   wildcard's column of a view the server materializes.
//! - A UNION is a VARCHAR with no flag, though each of its rows is a row of one of its sides.
//!
//! So the engine follows the column down the tree itself: in a query block, the item at its
//! position is a column reference, and the FROM item it names is a base table, whose column's
//! labels the catalog gives, or a derived table or a WITH query, whose column of that name is
//! followed the same way; in a UNION, every side's column at its position is. A column of a
//! UNION of ENUM columns holds the labels of every side's. A UNION of SET columns stays a string,
//! since typing it as a SET would change the value `.run()` returns, and one of spatial columns is
//! any geometry where they differ. A view's ENUM column lists its labels, and its spatial one the shape
//! an expression declares, which its values need not have, so that one is followed through the view's
//! definition. A JSON column is followed to the item that writes its document, which is typed as it is
//! in a statement of its own ([`crate::mysql::written`]); one of a LATERAL table, which reads the tables
//! left of it, as a scalar subquery over those tables. A reference whose FROM item is not certain (an
//! unqualified name where some FROM item's columns are unknown) and anything else (an
//! expression, a literal, a recursive WITH query, a LATERAL table's label, a table function) reads no
//! labels, and the column keeps the server's type. So does a statement with a WITH in a set operation's
//! operand before the last, whose scope reaches the operands after it
//! ([`crate::mysql_derived::with_outlives_operand`]).

use crate::api::{MysqlColumn, MysqlDescribe, Scope};
use crate::host::{as_str, Host, Lazy};
use crate::mysql::{SessionDialect, Views};
use crate::mysql_names::{column_reference, same_column, Read, Reads, TableName};
use crate::types::{Kind, Type};
use syntax::mysql::ast::{Cte, Expr, GroupByExpr, ObjectNamePart, Query, Select, SelectItem, SetExpr, SetOperator, Statement, TableFactor, TableWithJoins, With};

/// How many derived tables, WITH queries and UNION sides deep a column is followed.
const MAX_DEPTH: usize = 8;

/// The protocol's flags for an ENUM and a SET column.
const ENUM: u32 = 256;
const SET: u32 = 2048;

/// The protocol's type for a spatial column.
const GEOMETRY: u32 = 255;

/// The protocol's type for a JSON column.
const JSON: u32 = 245;

/// The labels a column holds, an ENUM's or a SET's members', what a spatial column's definition holds
/// its values to ([`crate::mysql_types::spatial`]), or what a JSON column's document was written from.
#[derive(Debug, Clone, PartialEq)]
enum Labels {
    Enum(Vec<String>),
    Set(Vec<String>),
    Spatial(Type),
    Document(Type),
}

/// What following a column asks: the views it may read, `None` where the server refused to list them, and the
/// host and the session's dialect.
#[derive(Clone, Copy)]
struct Asked<'a, 'h> {
    views: Option<&'a Views>,
    host: &'a Host<'h>,
    dialect: &'a SessionDialect,
}

impl Labels {
    /// Both columns' labels, where they are of one kind: the first's, then the second's it lacks. Two spatial
    /// columns' definitions are one where they are alike.
    fn merge(self, other: Labels) -> Option<Labels> {
        let join = |mut a: Vec<String>, b: Vec<String>| {
            for label in b {
                if !a.contains(&label) {
                    a.push(label);
                }
            }
            a
        };
        match (self, other) {
            (Labels::Enum(a), Labels::Enum(b)) => Some(Labels::Enum(join(a, b))),
            (Labels::Set(a), Labels::Set(b)) => Some(Labels::Set(join(a, b))),
            (Labels::Spatial(a), Labels::Spatial(b)) if a == b => Some(Labels::Spatial(a)),
            (Labels::Document(a), Labels::Document(b)) => Some(Labels::Document(crate::shape::one_of(vec![a, b]))),
            _ => None,
        }
    }

    /// Whether the server says a column is of this kind.
    fn fits(&self, column: &MysqlColumn) -> bool {
        match self {
            Labels::Enum(_) => column.flags & ENUM != 0,
            Labels::Set(_) => column.flags & SET != 0,
            Labels::Spatial(_) => column.r#type == GEOMETRY,
            Labels::Document(_) => column.r#type == JSON,
        }
    }

    fn of_all(all: Vec<Labels>) -> Option<Labels> {
        let mut all = all.into_iter();
        let first = all.next()?;
        all.try_fold(first, Labels::merge)
    }
}

/// Per result column of `q`, as the server describes it (`raw`), the type with the labels of the
/// ENUM or SET columns it reads itself, the shape and the SRID of the spatial ones, or what the documents
/// of the JSON ones were written from, where the server's own type lacks them; `None` for every other column.
/// `views`: the views it may read, `None` where the server refused to list them. `depth`: how many derived
/// tables the query is inside.
pub(crate) fn columns(q: &Query, raw: &MysqlDescribe, views: Option<&Views>, host: &Host, dialect: &SessionDialect, depth: usize) -> Lazy<Vec<Option<Type>>> {
    let asked = Asked { views, host, dialect };
    if crate::mysql_derived::with_outlives_operand(q) || crate::mysql_derived::with_rebound(q) {
        return Some(vec![None; raw.columns.len()]);
    }
    let set_operation = holds_set_operation(q);
    let mut pending = false;
    let mut out = Vec::with_capacity(raw.columns.len());
    for (position, c) in raw.columns.iter().enumerate() {
        // A string column: one the server flags ENUM or SET, or any where a UNION may have lost the flag.
        let string = matches!(c.r#type, 15 | 253 | 254) && c.charset != crate::mysql_types::BINARY;
        if !matches!(c.r#type, GEOMETRY | JSON) && (!string || (c.flags & (ENUM | SET) == 0 && !set_operation)) {
            out.push(None);
            continue;
        }
        let traced = match trace(q, position, Some(raw), asked, depth, depth) {
            Some(traced) => traced,
            None => {
                pending = true;
                None
            }
        };
        // A column the server flags ENUM, or a UNION's VARCHAR of ENUM columns, is one label. Only
        // a column it flags SET is a SET: a UNION of SET columns stays the string the driver has
        // always returned for it, where the type would make it a `Set`.
        let ty = match traced {
            Some(Labels::Enum(labels)) if c.flags & SET == 0 => Some(crate::mysql_types::enumeration(Some(labels))),
            Some(Labels::Set(labels)) if c.flags & SET != 0 => Some(crate::mysql_types::set_of(Some(labels))),
            Some(Labels::Spatial(ty)) if c.r#type == GEOMETRY => Some(ty),
            // One that would be refused where the statement writes it, whose query may be a view's, is any JSON.
            Some(Labels::Document(ty)) if c.r#type == JSON => {
                let ty = Type { label: Some("json".into()), ..crate::mysql_types::document(ty) };
                let refused = crate::analysis::repeated_field(&ty).is_some() || reylo_engine_core::schema::refused(&ty, crate::dialect::Dialect::Mysql, &|_| None).is_some();
                (!refused).then_some(ty)
            }
            _ => None,
        };
        out.push(ty);
    }
    if pending {
        None
    } else {
        Some(out)
    }
}

/// Whether a query has a set operation anywhere a column is followed: its body, its WITH
/// queries, its derived tables.
fn holds_set_operation(q: &Query) -> bool {
    fn body(b: &SetExpr) -> bool {
        match b {
            SetExpr::SetOperation { .. } => true,
            SetExpr::Query(q) => holds_set_operation(q),
            SetExpr::Select(s) => s.from.iter().any(from),
            _ => false,
        }
    }
    fn from(item: &TableWithJoins) -> bool {
        std::iter::once(&item.relation).chain(item.joins.iter().map(|j| &j.relation)).any(|f| match f {
            TableFactor::Derived { subquery, .. } => holds_set_operation(subquery),
            TableFactor::NestedJoin { table_with_joins, .. } => from(table_with_joins),
            _ => false,
        })
    }
    q.with.as_ref().is_some_and(|w| w.cte_tables.iter().any(|c| holds_set_operation(&c.query))) || body(&q.body)
}

/// The labels the column at `position` of `q` holds, a query whose WITH holds every WITH query in
/// scope. `described` is the server's description of `q` where the caller has it. `from`: how deep the query
/// the column is followed from is, whose own documents its analysis types. The
/// outer `None` is a describe or a catalog query still to be answered.
fn trace(q: &Query, position: usize, described: Option<&MysqlDescribe>, asked: Asked, from: usize, depth: usize) -> Lazy<Option<Labels>> {
    if depth > from + MAX_DEPTH {
        return Some(None);
    }
    // A query several columns or sides of a UNION read is followed once for each of its columns.
    let traced = asked.host.settled("mysql_labels::trace", &q.to_string(), &(q.clone(), position, from, depth, asked.views.is_some()), || follow(q, position, described, asked, from, depth))?;
    Some(traced.as_ref().clone())
}

/// [`trace`], where nothing has followed the column yet.
fn follow(q: &Query, position: usize, described: Option<&MysqlDescribe>, asked: Asked, from: usize, depth: usize) -> Lazy<Option<Labels>> {
    match q.body.as_ref() {
        SetExpr::Select(select) => select_column(q, select, position, described, asked, from, depth),
        SetExpr::Query(inner) => match crate::mysql_derived::standalone(inner, q.with.as_ref()) {
            Some(inner) => trace(&inner, position, None, asked, from, depth + 1),
            None => Some(None),
        },
        SetExpr::SetOperation { op: SetOperator::Union, .. } => {
            let mut sides = Vec::new();
            union_sides(&q.body, &mut sides);
            let mut found = Vec::new();
            let mut pending = false;
            for side in sides {
                let side = Query { body: Box::new(side.clone()), order_by: None, limit_clause: None, fetch: None, locks: Vec::new(), for_clause: None, ..q.clone() };
                match trace(&side, position, None, asked, from, depth + 1) {
                    Some(Some(labels)) => found.push(labels),
                    Some(None) => return Some(None),
                    None => pending = true,
                }
            }
            if pending {
                None
            } else {
                Some(Labels::of_all(found))
            }
        }
        _ => Some(None),
    }
}

/// The sides of a UNION, through the UNIONs nested in it.
fn union_sides<'a>(b: &'a SetExpr, out: &mut Vec<&'a SetExpr>) {
    match b {
        SetExpr::SetOperation { op: SetOperator::Union, left, right, .. } => {
            union_sides(left, out);
            union_sides(right, out);
        }
        other => out.push(other),
    }
}

/// A FROM item of a query block, as the column references name it.
enum Item {
    /// A base table or a view: its schema where the FROM names one, its name, and whether an alias names it, which a reference that names the schema can't.
    Table { schema: Option<String>, table: String, aliased: bool },
    /// A derived table's or a WITH query's query, standing alone with the WITH queries in its
    /// scope, and its column list where it has one.
    Query(Query, Vec<String>),
    /// A LATERAL table's query, its column list, and a query over the tables left of it, whose one item is
    /// to be a scalar subquery of it.
    Lateral(Query, Vec<String>, Query),
    /// Anything whose columns are not followed.
    Unknown,
}

/// The FROM items of a query block, each with the name its columns are qualified by.
fn items(q: &Query, select: &Select) -> Vec<(String, Item)> {
    fn factor(q: &Query, t: &TableFactor, left: &[TableWithJoins], out: &mut Vec<(String, Item)>) {
        match t {
            TableFactor::Table { name, alias, args: None, .. } => {
                let aliased = alias.is_some();
                let Some(named) = TableName::of(name) else {
                    let last = name.0.last().and_then(|p| if let ObjectNamePart::Identifier(i) = p { Some(i.value.clone()) } else { None });
                    out.push((alias.as_ref().map(|a| a.name.value.clone()).or(last).unwrap_or_default(), Item::Unknown));
                    return;
                };
                let table = named.table;
                let qualifier = alias.as_ref().map_or_else(|| table.to_string(), |a| a.name.value.clone());
                // A name with its schema is that schema's table, never a WITH query.
                if let Some(schema) = named.schema {
                    out.push((qualifier, Item::Table { schema: Some(schema.to_string()), table: table.to_string(), aliased }));
                    return;
                }
                // A WITH query of that name in scope, the innermost first, is what the name reads.
                let ctes: &[Cte] = q.with.as_ref().map_or(&[], |w| &w.cte_tables);
                // The server may fold a letter outside ASCII to another name's.
                if !ctes.is_empty() && (!table.is_ascii() || ctes.iter().any(|c| !c.alias.name.value.is_ascii())) {
                    out.push((qualifier, Item::Unknown));
                    return;
                }
                match crate::mysql_names::with_query(ctes.iter().map(|c| c.alias.name.value.as_str()), table) {
                    // A recursive WITH query is not followed, nor a name the server may read otherwise.
                    Reads::With(_) if q.with.as_ref().is_some_and(|w| w.recursive) => out.push((qualifier, Item::Unknown)),
                    Reads::Unknown => out.push((qualifier, Item::Unknown)),
                    Reads::With(i) => {
                        let earlier = q.with.as_ref().map(|w| With { cte_tables: ctes[..i].to_vec(), ..w.clone() }).filter(|w| !w.cte_tables.is_empty());
                        match crate::mysql_derived::standalone(&ctes[i].query, earlier.as_ref()) {
                            Some(alone) => out.push((qualifier, Item::Query(alone, ctes[i].alias.columns.iter().map(|c| c.name.value.clone()).collect()))),
                            None => out.push((qualifier, Item::Unknown)),
                        }
                    }
                    Reads::Table => out.push((qualifier, Item::Table { schema: None, table: table.to_string(), aliased })),
                }
            }
            TableFactor::Derived { lateral: false, subquery, alias: Some(alias), .. } => match crate::mysql_derived::standalone(subquery, q.with.as_ref()) {
                Some(alone) => out.push((alias.name.value.clone(), Item::Query(alone, alias.columns.iter().map(|c| c.name.value.clone()).collect()))),
                None => out.push((alias.name.value.clone(), Item::Unknown)),
            },
            TableFactor::Derived { lateral: true, subquery, alias: Some(alias), .. } if !left.is_empty() => {
                let over = match q.body.as_ref() {
                    SetExpr::Select(select) => Select { projection: Vec::new(), from: left.to_vec(), selection: None, group_by: GroupByExpr::Expressions(Vec::new(), Vec::new()), having: None, distinct: None, named_window: Vec::new(), ..select.as_ref().clone() },
                    _ => return out.push((alias.name.value.clone(), Item::Unknown)),
                };
                let over = Query { body: Box::new(SetExpr::Select(Box::new(over))), order_by: None, limit_clause: None, fetch: None, locks: Vec::new(), for_clause: None, ..q.clone() };
                out.push((alias.name.value.clone(), Item::Lateral(subquery.as_ref().clone(), alias.columns.iter().map(|c| c.name.value.clone()).collect(), over)));
            }
            // The tables left of the parentheses are none it holds a LATERAL one's beside.
            TableFactor::NestedJoin { table_with_joins, .. } => from(q, table_with_joins, &[], out),
            // Not followed, but named: a qualifier this one may take is no other item's.
            TableFactor::Derived { alias, .. } | TableFactor::JsonTable { alias, .. } | TableFactor::TableFunction { alias, .. } | TableFactor::Function { alias, .. } => out.push((alias.as_ref().map(|a| a.name.value.clone()).unwrap_or_default(), Item::Unknown)),
            _ => out.push((String::new(), Item::Unknown)),
        }
    }
    fn from(q: &Query, item: &TableWithJoins, left: &[TableWithJoins], out: &mut Vec<(String, Item)>) {
        factor(q, &item.relation, left, out);
        for (i, join) in item.joins.iter().enumerate() {
            let beside = TableWithJoins { joins: item.joins[..i].to_vec(), ..item.clone() };
            factor(q, &join.relation, &[left, &[beside]].concat(), out);
        }
    }
    let mut out = Vec::new();
    for (i, item) in select.from.iter().enumerate() {
        from(q, item, &select.from[..i], &mut out);
    }
    out
}

/// The labels of the column at `position` of a query block: the column it references, in each
/// FROM item that may hold it.
fn select_column(q: &Query, select: &Select, position: usize, described: Option<&MysqlDescribe>, asked: Asked, from: usize, depth: usize) -> Lazy<Option<Labels>> {
    let Asked { views, host, dialect } = asked;
    // The server's own description of the column, which says what the name resolved to: the
    // catalog lists a table a TEMPORARY table of the same name hides from this session.
    let answered;
    let described = match described {
        Some(described) => described,
        None => match host.describe(&q.to_string())? {
            Ok(described) => {
                answered = described;
                &answered
            }
            Err(_) => return Some(None),
        },
    };
    let Some(column) = described.columns.get(position) else { return Some(None) };
    let listed = crate::mysql_names::items_at(select, described.columns.len());
    let listed = listed.at(position);
    let json = column.r#type == JSON;
    // The item that writes a document: in the query the column is followed from, its own analysis types it.
    if let [SelectItem::UnnamedExpr(e) | SelectItem::ExprWithAlias { expr: e, .. }] = listed {
        if json && column_reference(e).is_none() {
            return match views {
                Some(views) if depth > from => Some(crate::mysql::written(q, position, views, host, dialect, from + 1)?.map(Labels::Document)),
                _ => Some(None),
            };
        }
    }
    let Some(reads) = listed.iter().map(|item| crate::mysql_names::read(item)).collect::<Option<Vec<Read>>>() else { return Some(None) };
    // The column's name: the reference's own, or behind a wildcard the name the server gives as its
    // origin.
    let name = match listed {
        [SelectItem::UnnamedExpr(e) | SelectItem::ExprWithAlias { expr: e, .. }] => column_reference(e).map(|(_, name)| name),
        _ => column.org_name.as_deref().filter(|name| !name.is_empty()),
    };
    let Some(name) = name else { return Some(None) };
    // The FROM items the column may be of: the one its item names, or each where it names none.
    let items = items(q, select);
    let mut of = vec![false; items.len()];
    for read in &reads {
        match read.of.map(|qualifier| named(&items, &qualifier)) {
            Some(Some(i)) => of[i] = true,
            Some(None) => return Some(None),
            None => of.fill(true),
        }
    }
    let items: Vec<(String, Item)> = items.into_iter().zip(of).filter(|(_, of)| *of).map(|(item, _)| item).collect();
    let mut candidates = from_origin(&items, column);
    // A wildcard's column of a view MySQL materializes names the view's base table as its origin, as
    // a derived table's does, so beside a view it may be any of theirs.
    if reads.iter().any(|read| read.wildcard) && may_hold_a_view(&items, &candidates, views) {
        candidates = items.iter().collect();
    }
    // A JSON column of a table is what was stored there, which no query is asked for.
    let holds_documents = |item: &Item| match item {
        Item::Query(..) | Item::Lateral(..) => true,
        Item::Table { schema, table, .. } => views.is_some_and(|views| views.table(schema.as_deref(), table)),
        Item::Unknown => false,
    };
    if json && !candidates.iter().any(|(_, item)| holds_documents(item)) {
        return Some(None);
    }
    let mut found = Vec::new();
    let mut pending = false;
    for (_, item) in candidates {
        let labels = match item {
            Item::Unknown => return Some(None),
            Item::Lateral(inner, listed, over) => match if json { lateral_item(inner, listed, name, host)? } else { None } {
                Some(item) => trace(&scalar(over, item), 0, None, asked, from, depth + 1),
                None => return Some(None),
            },
            Item::Table { schema, table, .. } => match if json || column.r#type == GEOMETRY { defined(schema.as_deref(), table, name, asked, from, depth) } else { table_column(schema.as_deref(), table, name, host) } {
                Some(Column::Labelled(labels)) if labels.fits(column) => Some(Some(labels)),
                Some(Column::Absent) => continue,
                Some(_) => Some(None),
                None => None,
            },
            Item::Query(inner, listed) => match inner_position(inner, listed, name, host) {
                Some(Found::At(i)) => trace(inner, i, None, asked, from, depth + 1),
                Some(Found::Absent) => continue,
                Some(_) => Some(None),
                None => None,
            },
        };
        match labels {
            Some(Some(labels)) => found.push(labels),
            Some(None) => return Some(None),
            None => pending = true,
        }
    }
    if pending {
        None
    } else {
        Some(Labels::of_all(found))
    }
}

/// The table a FROM item named `name` reads under its own name, which a reference that names its schema reaches: one
/// with no alias, or a view as the copy that materializes the statement reads it, `(SELECT * FROM a.items) AS items`
/// ([`crate::mysql_derived::materialized`]).
fn whole<'i>(name: &str, item: &'i Item) -> Option<TableName<'i>> {
    match item {
        Item::Table { schema, table, aliased: false } => Some(TableName { schema: schema.as_deref(), table }),
        Item::Query(q, listed) if listed.is_empty() && crate::mysql_derived::reads_one_table(q) => {
            let SetExpr::Select(select) = q.body.as_ref() else { return None };
            match &select.from.first()?.relation {
                TableFactor::Table { name: read, .. } => TableName::of(read).filter(|read| read.table == name),
                _ => None,
            }
        }
        _ => None,
    }
}

/// The one FROM item a qualifier names, under the server's case rules, or `None` where it may name none or several. One that names the schema (`a.items`, `a.items.kind`) reaches only a table named so, or one named alone, which a server that took the reference reads as the current schema's, and never an alias: `a.items` beside `b.items` is the first.
fn named(items: &[(String, Item)], qualifier: &TableName<'_>) -> Option<usize> {
    let Some(schema) = qualifier.schema else { return crate::mysql_names::item(items.iter().map(|(n, _)| n.as_str()), qualifier.table) };
    let tables: Vec<usize> = items.iter().enumerate().filter(|(_, (n, item))| whole(n, item).is_some_and(|named| crate::mysql_names::may_match(named.table, qualifier.table))).map(|(i, _)| i).collect();
    match of_schema(items, &tables, schema).as_slice() {
        [one] => Some(*one),
        _ => None,
    }
}

/// Of `tables`, the FROM items of one table's name, those of `schema`: the ones that name it, where any does, else the ones named alone. A table named alone is the current schema's, and where that is `schema` too, it is the same table as one that names it, so a table that names the schema is always the one meant: `items` beside `b.items` is never `b`'s table but where it is the same one.
fn of_schema(items: &[(String, Item)], tables: &[usize], schema: &str) -> Vec<usize> {
    let written = |i: &usize| match &items[*i] {
        (_, Item::Table { schema, .. }) => schema.as_deref(),
        (n, item) => whole(n, item).and_then(|named| named.schema),
    };
    let written = |i: &usize| written(i).map(|written| crate::mysql_names::may_match(written, schema));
    let named: Vec<usize> = tables.iter().copied().filter(|i| written(i) == Some(true)).collect();
    if !named.is_empty() {
        return named;
    }
    tables.iter().copied().filter(|i| written(i).is_none()).collect()
}

/// The FROM items an unqualified column may come from. Where the server names the table and schema a result column is read from, and a base table of the FROM is that one, the column is that table's and no other's, as behind `a.items.*, b.items.kind AS b_kind`: the tables the origin names, beside the derived tables and WITH queries, whose origin names the table beneath them. Else every item.
fn from_origin<'i>(items: &'i [(String, Item)], column: &MysqlColumn) -> Vec<&'i (String, Item)> {
    let Some(origin) = column.org_table.as_deref().filter(|t| !t.is_empty()) else { return items.iter().collect() };
    let tables: Vec<usize> = items.iter().enumerate().filter(|(_, (_, item))| matches!(item, Item::Table { table, .. } if crate::mysql_names::may_match(table, origin))).map(|(i, _)| i).collect();
    let tables = match column.schema.as_deref().filter(|s| !s.is_empty()) {
        Some(schema) => of_schema(items, &tables, schema),
        None => tables,
    };
    if tables.is_empty() {
        return items.iter().collect();
    }
    items.iter().enumerate().filter(|(i, (_, item))| tables.contains(i) || !matches!(item, Item::Table { .. })).map(|(_, item)| item).collect()
}

/// Whether a table of the FROM that is none of `of` is a view, or may be where the server would not
/// list them.
fn may_hold_a_view(items: &[(String, Item)], of: &[&(String, Item)], views: Option<&Views>) -> bool {
    items.iter().filter(|item| !of.iter().any(|kept| std::ptr::eq(*kept, *item))).any(|(_, item)| match item {
        Item::Table { schema, table, .. } => views.is_none_or(|views| views.table(schema.as_deref(), table)),
        _ => false,
    })
}

/// Where a derived table's or a WITH query's query has the column `name`: by its column list, or
/// by the names the server gives its columns.
enum Found {
    At(usize),
    /// No column of that name.
    Absent,
    /// A query the server does not describe.
    Unknown,
}

fn inner_position(inner: &Query, listed: &[String], name: &str, host: &Host) -> Lazy<Found> {
    let at = |position: Option<usize>| position.map_or(Found::Absent, Found::At);
    if !listed.is_empty() {
        return Some(at(listed.iter().position(|c| same_column(c, name))));
    }
    Some(match host.describe(&inner.to_string())? {
        Ok(d) => at(d.columns.iter().position(|c| same_column(&c.name, name))),
        Err(_) => Found::Unknown,
    })
}

/// A LATERAL table's query with its column `name` alone, as a scalar subquery selects it, where its select
/// list or its column list names it.
fn lateral_item(inner: &Query, listed: &[String], name: &str, host: &Host) -> Lazy<Option<Query>> {
    let SetExpr::Select(select) = inner.body.as_ref() else { return Some(None) };
    let at = match listed {
        [] => select.projection.iter().position(|item| matches!(item, SelectItem::ExprWithAlias { alias, .. } if same_column(&alias.value, name))),
        listed => listed.iter().position(|c| same_column(c, name)),
    };
    // A wildcard before it moves it.
    if select.projection.iter().any(|item| !matches!(item, SelectItem::ExprWithAlias { .. } | SelectItem::UnnamedExpr(_))) {
        return Some(None);
    }
    let Some(item) = at.and_then(|at| select.projection.get(at)) else { return Some(None) };
    let mut alone = Select { projection: vec![item.clone()], ..select.as_ref().clone() };
    let ask = |tables: &[String]| crate::mysql::table_columns(host, tables);
    // What a query groups by says nothing of its types but the keys a ROLLUP nulls. One that names an item, by its
    // position, or by its alias where no table it reads has such a column, is that item.
    let GroupByExpr::Expressions(keys, modifiers) = &mut alone.group_by else { return Some(None) };
    if !modifiers.is_empty() {
        return Some(None);
    }
    for key in keys {
        let at = match key {
            Expr::Identifier(named) if crate::mysql_shape::reads_column(inner, &named.value, ask)? => None,
            Expr::Identifier(named) => select.projection.iter().position(|item| matches!(item, SelectItem::ExprWithAlias { alias, .. } if same_column(&alias.value, &named.value))),
            _ => crate::mysql::output_position(key).and_then(|place| place.checked_sub(1)),
        };
        if let Some(named) = at.and_then(|at| crate::mysql::item_expr(select.projection.get(at)?)) {
            *key = named.clone();
        }
    }
    // Nor do the groups its HAVING keeps, or the order of its rows, either of which may name an item left out. But a
    // query that aggregates with no GROUP BY returns its one row over no rows too, which the item left alone may no
    // longer show.
    let surely = crate::mysql::lone_aggregate(select);
    alone.having = counted().filter(|_| surely);
    let alone = Query { body: Box::new(SetExpr::Select(Box::new(alone))), order_by: None, ..inner.clone() };
    let may = |q: &Query| crate::mysql_shape::may_total(q, ask);
    Some((surely || !may(inner)? || may(&alone)?).then_some(alone))
}

/// A test every group passes, `count(*) >= 0`.
fn counted() -> Option<Expr> {
    let Some(Statement::Query(q)) = crate::mysql::parse_default("select 1 having count(*) >= 0").ok()?.pop() else { return None };
    match *q.body {
        SetExpr::Select(select) => select.having,
        _ => None,
    }
}

/// The query `over` the tables left of a LATERAL one with its `item` as the one it selects.
fn scalar(over: &Query, item: Query) -> Query {
    let mut over = over.clone();
    if let SetExpr::Select(select) = over.body.as_mut() {
        select.projection = vec![SelectItem::ExprWithAlias { expr: Expr::Subquery(Box::new(item)), alias: syntax::mysql::ast::Ident::new("item") }];
    }
    over
}

/// What the catalog says of a base table's column.
enum Column {
    /// An ENUM or a SET column, with its labels, or a spatial one, with what it declares.
    Labelled(Labels),
    /// A column of another type, or one whose labels are not read.
    Other,
    /// No column of that name in a table the catalog knows.
    Absent,
    /// A table the catalog does not know (a TEMPORARY table, one of another case).
    Unknown,
}

/// A column as the session's own `SHOW COLUMNS` has it, which reads the table the name resolves to:
/// `information_schema` lists a table a TEMPORARY table of the same name hides.
fn table_column(schema: Option<&str>, table: &str, column: &str, host: &Host) -> Lazy<Column> {
    // A host writes a value at each `?` of a catalog query, so a name holding one cannot be asked about.
    if table.contains('?') || schema.is_some_and(|s| s.contains('?')) {
        return Some(Column::Unknown);
    }
    let quoted = |name: &str| format!("`{}`", name.replace('`', "``"));
    // A table named with its schema is that schema's, whichever schema the session is in.
    let sql = match schema {
        Some(schema) => format!("SHOW COLUMNS FROM {} FROM {}", quoted(table), quoted(schema)),
        None => format!("SHOW COLUMNS FROM {}", quoted(table)),
    };
    // A host stops the analysis on a catalog query the server refuses, and answers a prepare with
    // the error: what the server will not show leaves the column's labels unread.
    if host.describe(&sql)?.is_err() {
        return Some(Column::Unknown);
    }
    let Ok(rows) = host.query(&sql, Vec::new(), Scope::Statement)? else { return Some(Column::Unknown) };
    if rows.is_empty() {
        return Some(Column::Unknown);
    }
    let Some(row) = rows.iter().find(|row| row.first().and_then(as_str).is_some_and(|c| same_column(c, column))) else { return Some(Column::Absent) };
    let Some(column_type) = row.get(1).and_then(as_str) else { return Some(Column::Other) };
    let lower = column_type.to_ascii_lowercase();
    let labels = crate::mysql_types::labels(column_type);
    Some(match labels {
        Some(labels) if lower.starts_with("enum(") => Column::Labelled(Labels::Enum(labels)),
        Some(labels) if lower.starts_with("set(") => Column::Labelled(Labels::Set(labels)),
        _ => Column::Other,
    })
}

/// A spatial column of a table of the session's database, with what its definition holds its values to, or that
/// of the column a view reads there; or a JSON one a view's query writes.
fn defined(schema: Option<&str>, table: &str, column: &str, asked: Asked, from: usize, depth: usize) -> Lazy<Column> {
    let table = table.to_string();
    let tables = crate::mysql_tables::of(asked.host, [&table])?;
    let Some(found) = tables.get(&table).filter(|found| schema.is_none_or(|schema| schema == found.schema)) else { return Some(Column::Unknown) };
    let Some(position) = found.columns.iter().position(|c| same_column(&c.name, column)) else { return Some(Column::Absent) };
    let labels = if !found.is_view() {
        crate::mysql_params::declared(found, &found.columns[position]).filter(|ty| matches!(ty.kind, Kind::Geometry(_))).map(Labels::Spatial)
    } else {
        match found.definition.as_deref().and_then(|definition| crate::mysql::parse_default(definition).ok()?.pop()) {
            Some(Statement::Query(definition)) => trace(&definition, position, None, asked, from, depth + 1)?,
            _ => None,
        }
    };
    Some(labels.map_or(Column::Other, Column::Labelled))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn a_union_holds_every_sides_labels_of_one_kind() {
        assert_eq!(Labels::of_all(vec![Labels::Enum(s(&["a", "b"])), Labels::Enum(s(&["b", "c"]))]), Some(Labels::Enum(s(&["a", "b", "c"]))));
        assert_eq!(Labels::of_all(vec![Labels::Set(s(&["x"])), Labels::Set(s(&["y"]))]), Some(Labels::Set(s(&["x", "y"]))));
        assert_eq!(Labels::of_all(vec![Labels::Enum(s(&["a"])), Labels::Set(s(&["a"]))]), None);
        assert_eq!(Labels::of_all(Vec::new()), None);
        // Two spatial columns' shapes are one where each is the other's, SRID and all, and else any geometry.
        let spatial = |shape: &str, srid: Option<i64>| Labels::Spatial(crate::mysql_types::spatial(shape, srid).unwrap());
        assert_eq!(Labels::of_all(vec![spatial("point", Some(4326)), spatial("point", Some(4326))]), Some(spatial("point", Some(4326))));
        for other in [spatial("point", None), spatial("polygon", Some(4326)), Labels::Enum(s(&["a"]))] {
            assert_eq!(Labels::of_all(vec![spatial("point", Some(4326)), other]), None);
        }
    }

    #[test]
    fn a_table_lends_the_labels_of_what_the_session_resolves() {
        // A session with a TEMPORARY `statuses` over a table of that name: the prepare and `SHOW COLUMNS` read the temporary table.
        let labelled = |flags: u32, shown: &str| {
            let sql = "select val from statuses union all select val from statuses2";
            let Some(syntax::mysql::ast::Statement::Query(q)) = crate::mysql::parse_default(sql).unwrap().pop() else { panic!() };
            let column = |ty: u32, flags: u32| serde_json::json!({ "name": "val", "type": ty, "flags": flags, "charset": 255 });
            let raw: MysqlDescribe = serde_json::from_value(serde_json::json!({ "columns": [column(253, 1)], "params": [] })).unwrap();
            let mut answers: std::collections::HashMap<String, crate::api::Answer> = Default::default();
            for _ in 0..8 {
                let host = Host::new(&answers);
                if let Some(found) = columns(&q, &raw, Some(&Views::default()), &host, &SessionDialect::default(), 0) {
                    return found[0].as_ref().map(Type::short);
                }
                for need in host.needs() {
                    let (id, answer) = match need {
                        crate::api::Need::Describe { id, sql } => {
                            let described = if sql == "SELECT val FROM statuses" { column(if flags & ENUM != 0 { 254 } else { 253 }, flags) } else { column(254, 257) };
                            (id, serde_json::json!({ "mysql": { "columns": [described], "params": [] } }))
                        }
                        crate::api::Need::Query { id, sql, .. } => {
                            let ty = if sql.ends_with("`statuses`") { shown } else { "enum('ready','done')" };
                            (id, serde_json::json!({ "rows": [["val", ty, "NO", "", null, ""]] }))
                        }
                    };
                    answers.insert(id, serde_json::from_value(answer).unwrap());
                }
            }
            panic!("the analysis never settled")
        };
        assert_eq!(labelled(257, "enum('ready','done')").as_deref(), Some("enum('ready' | 'done')"));
        assert_eq!(labelled(1, "varchar(25)"), None);
        assert_eq!(labelled(257, "enum('other','idle')").as_deref(), Some("enum('other' | 'idle' | 'ready' | 'done')"));
    }

    #[test]
    fn a_qualifier_names_one_from_item_under_either_case_rule() {
        let named_in = |sql: &str| {
            let Some(syntax::mysql::ast::Statement::Query(q)) = crate::mysql::parse_default(sql).unwrap().pop() else { panic!("{sql}") };
            let SetExpr::Select(select) = q.body.as_ref() else { panic!("{sql}") };
            let Some(SelectItem::UnnamedExpr(e)) = select.projection.first() else { panic!("{sql}") };
            let (Some(qualifier), _) = column_reference(e).unwrap() else { panic!("{sql}") };
            named(&items(&q, select), &qualifier)
        };
        // The schema picks one of two tables of one name.
        assert_eq!(named_in("select b.items.kind from a.items join b.items on true"), Some(1));
        assert_eq!(named_in("select items.kind from a.items join b.items on true"), None);
        // A schema in another case is the same schema where the server folds names; two that differ in case alone may be one schema, so neither is taken.
        assert_eq!(named_in("select A.items.kind from a.items"), Some(0));
        assert_eq!(named_in("select a.items.kind from a.items join A.items on true"), None);
        // A table named alone is the current schema's, which a reference that names a schema may mean, but where a table names that schema; an alias never is.
        assert_eq!(named_in("select app.items.kind from items"), Some(0));
        assert_eq!(named_in("select b.items.kind from items cross join b.items"), Some(1));
        assert_eq!(named_in("select a.items.kind from items cross join b.items"), Some(0));
        assert_eq!(named_in("select app.items.kind from app.items i"), None);
    }

    #[test]
    fn a_reference_is_a_bare_or_qualified_column() {
        let expr = |sql: &str| match crate::mysql::parse_default(&format!("select {sql}")).unwrap().pop() {
            Some(syntax::mysql::ast::Statement::Query(q)) => match *q.body {
                SetExpr::Select(s) => match s.projection.into_iter().next() {
                    Some(SelectItem::UnnamedExpr(e)) => e,
                    other => panic!("{other:?}"),
                },
                other => panic!("{other:?}"),
            },
            other => panic!("{other:?}"),
        };
        let named = |schema, table| Some(TableName { schema, table });
        assert_eq!(column_reference(&expr("role")), Some((None, "role")));
        assert_eq!(column_reference(&expr("x.role")), Some((named(None, "x"), "role")));
        assert_eq!(column_reference(&expr("(x.role)")), Some((named(None, "x"), "role")));
        assert_eq!(column_reference(&expr("app.x.role")), Some((named(Some("app"), "x"), "role")));
        assert_eq!(column_reference(&expr("`app`.`x`.`role`")), Some((named(Some("app"), "x"), "role")));
        assert_eq!(column_reference(&expr("concat(role)")), None);
    }
}
