//! Which MySQL parameters the caller may pass null for, by the rule of Postgres and SQLite
//! (`postgres::nullable_params`), read off the statement's syntax tree, since MySQL's prepare says nothing
//! of a parameter's nullability: one cast to `nullable(…)`, and one that is, bare, with no cast,
//! the whole value written to a column that may hold null (a row of an INSERT's or a REPLACE's
//! VALUES, the SELECT that feeds one, its SET list, an UPDATE's SET, ON DUPLICATE KEY UPDATE),
//! unless it also fills a column that refuses null, by its NOT NULL or by an enforced CHECK that
//! tests it IS NOT NULL. Any other cast parameter is its cast's type, which the cast states whole.
//! Every other parameter is a non-null value, one the statement coalesces, tests for null or
//! compares with `<=>` included.

use crate::fresh::Tables;
use crate::host::{Host, Lazy};
use crate::lex;
use crate::mysql_keys::Cte;
use crate::mysql_names::{may_match, same_column, Reads};
use crate::mysql_tables::{self, Column, Table};
use syntax::mysql::ast::{self, Expr, FunctionArg, FunctionArgExpr, Query, Select, SelectItem, SetExpr, Statement, TableFactor, TableWithJoins};
use std::collections::{HashMap, HashSet};

/// The parameter each `?` of the rewritten text is, by where it stands as the parser counts:
/// lines and characters from 1.
pub(crate) type Names = HashMap<(u64, u64), String>;

pub(crate) fn names(rewritten: &lex::Rewritten) -> Names {
    let mut out = Names::new();
    for (i, place) in line_columns(rewritten).into_iter().enumerate() {
        if let Some(name) = rewritten.order.get(i) {
            out.insert(place, name.clone());
        }
    }
    out
}

/// Where each `?` of the rewritten text stands, as the parser counts: lines and characters from 1,
/// one per span, read in one pass over the text.
pub(crate) fn line_columns(rewritten: &lex::Rewritten) -> Vec<(u64, u64)> {
    let sql = &rewritten.sql;
    let (mut line, mut column, mut at) = (1, 1, 0);
    let mut out = Vec::with_capacity(rewritten.spans.len());
    for &(_, _, start, _) in &rewritten.spans {
        let start = start.min(sql.len());
        if start < at {
            (line, column, at) = (1, 1, 0);
        }
        for c in sql[at..start].chars() {
            if c == '\n' {
                (line, column) = (line + 1, 1);
            } else {
                column += 1;
            }
        }
        at = start;
        out.push((line, column));
    }
    out
}

/// Asks for the tables the analysis reads the catalog of ([`crate::mysql_tables`]) beside the
/// statement's own prepare: every one a query reads, and those a write's parameters are written to
/// or compared with.
pub(crate) fn prefetch(statement: &Statement, names: &Names, host: &Host) {
    let read = match crate::mysql::write(statement) {
        None => tables(statement).read,
        Some(_) => [typed_tables(statement, names), written(statement, names)].concat(),
    };
    let _ = mysql_tables::of(host, &read);
}

/// The tables whose columns [`typed`] reads: those a parameter is written to or compared with,
/// and those whose columns the result columns read ([`traced`]).
fn typed_tables(statement: &Statement, names: &Names) -> Vec<String> {
    let mut tables = written_tables(&typed_targets(statement, names));
    tables.extend(written_tables(&filled(statement, names, Fill::Bare)));
    tables.extend(written_tables(&filled(statement, names, Fill::Document)));
    tables.extend(traced_source(statement).into_iter().flat_map(|traced| traced.from).map(|(_, table)| table.to_string()));
    tables.sort();
    tables.dedup();
    tables
}

/// A SELECT whose result columns' origins in the prepare are the columns themselves
/// ([`traced`]).
pub(crate) struct Traced<'s> {
    pub(crate) select: &'s ast::Select,
    /// The tables of its FROM, each with the name its columns are qualified by.
    pub(crate) from: Vec<(&'s str, &'s str)>,
}

impl Traced<'_> {
    /// The column of `tables` a result column reads, with its table, where the prepare's origin of it
    /// is that column. `items` are those of the select list it may be ([`crate::mysql_names::items_at`]).
    /// Not one a wildcard may spread from a view with a column of that name: of a view MySQL
    /// materializes, a wildcard's column names the view's base table with the view's own name for the
    /// column (`v.*` of `select other as doc from t group by …` names `t.doc`), as a derived table's
    /// does. A view's column the select list names has the view for its origin.
    pub(crate) fn origin<'t>(&self, tables: &'t mysql_tables::Tables, items: &[&ast::SelectItem], c: &crate::api::MysqlColumn) -> Option<(&'t Table, &'t Column)> {
        let (origin, name) = (c.org_table.as_deref()?, c.org_name.as_deref()?.to_ascii_lowercase());
        let views = |table: &str| tables.get(table).is_some_and(|table| table.is_view() && table.origin != origin && table.column(&name).is_some());
        if !self.from.iter().any(|(_, table)| table.eq_ignore_ascii_case(origin)) || self.spread(items).into_iter().any(views) {
            return None;
        }
        tables.column(origin, &name)
    }

    /// The tables whose columns a wildcard among `items` may spread: the one it names, or every one.
    fn spread(&self, items: &[&ast::SelectItem]) -> Vec<&str> {
        let mut out = Vec::new();
        for read in items.iter().filter_map(|item| crate::mysql_names::read(item)).filter(|read| read.wildcard) {
            let named = read.of.and_then(|of| crate::mysql_names::item(self.from.iter().map(|(name, _)| *name), of.table));
            out.extend(named.map_or(self.from.as_slice(), |i| &self.from[i..=i]).iter().map(|(_, table)| *table));
        }
        out
    }
}

/// A SELECT whose result columns' origins in the prepare are the columns themselves: one with no
/// WITH and no set operation, over tables (or views) of the current schema alone. Through a derived
/// table or a WITH query MySQL gives the base table and the derived column's own name as a column's
/// origin (`select doc from (select other as doc from o) s` reads `o.doc`), which may be another
/// column of that table, as it does for a view's column under a wildcard ([`Traced::origin`]); an
/// expression has no origin.
pub(crate) fn traced(statement: &Statement) -> Option<Traced<'_>> {
    let Statement::Query(q) = statement else { return None };
    traced_query(q)
}

/// [`traced`], or the same of the query that feeds an INSERT, whose tables are read alike.
fn traced_source(statement: &Statement) -> Option<Traced<'_>> {
    match statement {
        Statement::Insert(insert) => insert.source.as_deref().and_then(traced_query),
        _ => traced(statement),
    }
}

fn traced_query(q: &Query) -> Option<Traced<'_>> {
    fn factors<'s>(factor: &'s TableFactor, out: &mut Vec<(&'s str, &'s str)>) -> Option<()> {
        match factor {
            TableFactor::Table { name, alias, args: None, .. } => {
                let [ast::ObjectNamePart::Identifier(table)] = name.0.as_slice() else { return None };
                out.push((alias.as_ref().map_or(&table.value, |alias| &alias.name.value), &table.value));
            }
            TableFactor::NestedJoin { table_with_joins, .. } => {
                factors(&table_with_joins.relation, out)?;
                for join in &table_with_joins.joins {
                    factors(&join.relation, out)?;
                }
            }
            _ => return None,
        }
        Some(())
    }
    if q.with.is_some() {
        return None;
    }
    let SetExpr::Select(select) = q.body.as_ref() else { return None };
    let mut from = Vec::new();
    for item in &select.from {
        factors(&item.relation, &mut from)?;
        for join in &item.joins {
            factors(&join.relation, &mut from)?;
        }
    }
    Some(Traced { select, from })
}

/// The parameters written whole to a column or compared whole with one, each with that column.
fn typed_targets(statement: &Statement, names: &Names) -> Vec<(String, String, Target)> {
    let mut targets = filled(statement, names, Fill::Typed);
    targets.extend(compared(statement, names, Compare::Typed));
    targets
}

/// What the columns the statement names say of its parameters and its result columns ([`typed`]).
#[derive(Debug, Default)]
pub(crate) struct Typed {
    /// Per parameter, the type its columns give it where it differs from the prepare's.
    pub types: HashMap<String, crate::types::Type>,
    /// Per parameter, the comment of the columns it is written to or compared with, where they
    /// share one.
    pub comments: HashMap<String, String>,
    /// Per parameter written bare and whole to one column, by table as a prepare names it and
    /// column in lower case, that column: the parameter takes its definition.
    pub written: HashMap<String, (String, String)>,
    /// Per parameter written whole to a JSON column, bare or cast to JSON, that column
    /// (`orders.details`) and the canonical schema of the values its CHECKs let in, where they hold it
    /// to one ([`crate::mysql::document`]). Of one written more than once, its last use's: each is
    /// typed as a parameter of its own ([`crate::uses`]).
    pub documents: HashMap<String, (String, Option<serde_json::Value>)>,
    /// Per parameter whose every use is bare, written whole to a column or compared with one for
    /// equality ([`Compare::Equal`]), the one key all those columns hold, with its family.
    pub identities: HashMap<String, (String, crate::mysql_ids::Family)>,
    /// The tables of those columns, and those the result columns read ([`traced`]).
    pub tables: mysql_tables::Tables,
}

/// The type a column's definition gives where a prepare says less of it: an integer's width and
/// whether it is UNSIGNED, a TINYINT(1)'s the integer a client reads as a truth value, a BIT's its width in bits, an ENUM's
/// one of its labels, a SET's its members, each one of its labels, which the prepare types as text,
/// and a spatial column's shape and SRID, which the prepare describes as any geometry. A view's
/// column declares no shape: MySQL lists the one an expression declares (`ST_MakeEnvelope` a
/// polygon), which its values need not have.
pub(crate) fn declared(table: &Table, column: &Column) -> Option<crate::types::Type> {
    let written = column.column_type.to_ascii_lowercase();
    let unsigned = if written.contains("unsigned") { 32 } else { 0 };
    // An ENUM's and a SET's labels keep their case.
    let labels = || crate::mysql_types::labels(&column.column_type);
    match mysql_tables::data_type(&written).as_str() {
        "tinyint" if written.starts_with("tinyint(1)") => Some(crate::mysql_types::of(1, unsigned, 0, Some(1))),
        "tinyint" => Some(crate::mysql_types::of(1, unsigned, 0, None)),
        "smallint" => Some(crate::mysql_types::of(2, unsigned, 0, None)),
        "mediumint" => Some(crate::mysql_types::of(9, unsigned, 0, None)),
        "int" => Some(crate::mysql_types::of(3, unsigned, 0, None)),
        "bigint" => Some(crate::mysql_types::of(8, unsigned, 0, None)),
        "bit" => Some(crate::mysql_types::bits(written.split_once('(').and_then(|(_, rest)| rest.split(')').next()).and_then(|n| n.trim().parse().ok()))),
        "enum" => Some(crate::mysql_types::enumeration(labels())),
        "set" => Some(crate::mysql_types::set_of(labels())),
        other if !table.is_view() => crate::mysql_types::spatial(other, column.srid),
        _ => None,
    }
}

/// A TIMESTAMP column's type for a parameter, the instant a row gives, which the prepare describes as
/// it does a DATETIME: to the microsecond whatever the column keeps, since a comparison rounds neither.
fn instant(column: &Column) -> Option<crate::types::Type> {
    (mysql_tables::data_type(&column.column_type.to_ascii_lowercase()) == "timestamp").then(|| crate::mysql_types::of(7, 0, 0, None))
}

/// The type of each parameter whose column the statement names directly, where it differs from
/// what MySQL's prepare says: the server describes every integer context as a BIGINT and a BIT
/// context as BIT(64), whatever the column, so a parameter written to or compared with an integer
/// column is an integer of its width, one with a TINYINT(1) or BIT(1) column, which a row returns
/// as a truth value, that column's, and one with a wider BIT column its bits ([`declared`]). A row's value then
/// goes back in as a parameter of its type (the round-trip rule). A parameter whose
/// columns disagree keeps the prepare's type. And the comments of those columns, for their doc
/// comments.
pub(crate) fn typed(statement: &Statement, names: &Names, host: &Host) -> Lazy<Typed> {
    let targets = typed_targets(statement, names);
    let tables = mysql_tables::of(host, &typed_tables(statement, names))?;
    // The column a target names, with its table.
    let locate = |table: &str, target: &Target| {
        if let Target::Among(among, column) = target {
            // Every table's columns, since one not known may be the column's.
            let among: Vec<&Table> = among.iter().map(|table| tables.get(table)).collect::<Option<_>>()?;
            let found: Vec<_> = among.into_iter().filter_map(|table| Some((table, table.column(column)?))).collect();
            let [found] = found.as_slice() else { return None };
            return Some(*found);
        }
        let table = tables.get(table)?;
        Some((table, named(table, target)?))
    };
    let mut found: HashMap<String, Option<crate::types::Type>> = HashMap::new();
    let mut noted: HashMap<String, Option<String>> = HashMap::new();
    for (param, table, target) in targets {
        let column = locate(&table, &target);
        // A column nothing narrows, or one the statement names that the table lacks, keeps the prepare's type.
        // So does a SET whose labels aren't known: MySQL compares one with a text's members in the text's order,
        // and only the labels say which is the column's.
        let ty = column.and_then(|(table, column)| declared(table, column).or_else(|| instant(column))).filter(|ty| *ty != crate::mysql_types::set());
        let comment = column.and_then(|(_, column)| column.comment());
        found.entry(param.clone()).and_modify(|seen| if *seen != ty { *seen = None }).or_insert(ty);
        noted.entry(param).and_modify(|seen| if *seen != comment { *seen = None }).or_insert(comment);
    }
    // The one column each bare parameter is written to, the SELECT that feeds an INSERT included.
    let mut written: HashMap<String, Option<(String, String)>> = HashMap::new();
    let bare = filled(statement, names, Fill::Bare);
    for (param, table, target) in &bare {
        let column = locate(table, target).map(|(table, column)| (table, column, declared(table, column).or_else(|| instant(column))));
        // A spatial column's shape and SRID, an integer's width, and a TIMESTAMP reach a bare parameter the SELECT
        // that feeds an INSERT writes to it as well, which MySQL types by its column as it does one in
        // VALUES.
        if let Some((_, _, Some(ty))) = column.as_ref().filter(|(_, _, ty)| ty.as_ref().is_some_and(|ty| matches!(ty.kind, crate::types::Kind::Geometry(_) | crate::types::Kind::Integer(_) | crate::types::Kind::Instant(_)))) {
            let ty = Some(ty.clone());
            found.entry(param.clone()).and_modify(|seen| if *seen != ty { *seen = None }).or_insert(ty);
        } else if column.as_ref().is_some_and(|(_, column, _)| mysql_tables::data_type(&column.column_type.to_ascii_lowercase()) == "datetime") {
            // Written to a DATETIME too, it is no TIMESTAMP's.
            found.entry(param.clone()).and_modify(|seen| *seen = None).or_insert(None);
        }
        // A column the rule above narrows keeps that rule, whatever else the parameter is compared with.
        let place = column.filter(|(_, _, ty)| ty.is_none()).map(|(table, column, _)| (table.origin.clone(), column.name.clone()));
        written.entry(param.clone()).and_modify(|seen| if *seen != place { *seen = None }).or_insert(place);
    }
    let documents = filled(statement, names, Fill::Document).into_iter().filter_map(|(param, table, target)| {
        let (table, column) = locate(&table, &target).filter(|(_, column)| mysql_tables::data_type(&column.column_type) == "json")?;
        Some((param, (format!("{}.{}", table.name, column.name), crate::mysql::document(table, column))))
    });
    let documents = documents.collect();
    // A parameter takes a key where every place it stands is a bare use of a column that holds
    // it: written whole, or compared for equality. Any other use, one of a column of no key, or
    // one of another key's, and it is a plain value.
    let mut uses: HashMap<&str, Vec<Option<(String, crate::mysql_ids::Family)>>> = HashMap::new();
    let compared = compared(statement, names, Compare::Equal);
    let held = |table: &str, target: &Target| locate(table, target).and_then(|(table, column)| crate::mysql_ids::key(table, column));
    for (param, table, target) in bare.iter().chain(&compared) {
        // One entry for each place the parameter stands, whose key is every arm's of a set operation.
        let key = match target {
            Target::Each(arms) => {
                let mut keys = arms.iter().map(|(table, target)| held(table, target));
                keys.next().flatten().filter(|first| keys.all(|key| key.as_ref() == Some(first)))
            }
            _ => held(table, target),
        };
        uses.entry(param).or_default().push(key);
    }
    let mut places: HashMap<&str, usize> = HashMap::new();
    for name in names.values() {
        *places.entry(name).or_default() += 1;
    }
    let identities: HashMap<String, (String, crate::mysql_ids::Family)> = uses
        .into_iter()
        .filter_map(|(param, keys)| {
            let first = keys.first()?.as_ref()?;
            (places.get(param) == Some(&keys.len()) && keys.iter().all(|key| key.as_ref() == Some(first))).then(|| (param.to_string(), first.clone()))
        })
        .collect();
    fn known<T>(of: HashMap<String, Option<T>>) -> HashMap<String, T> {
        of.into_iter().filter_map(|(param, said)| Some((param, said?))).collect()
    }
    Some(Typed { types: known(found), comments: known(noted), written: known(written), documents, identities, tables })
}

/// The column of `table` a target names, by its name or by its place in an INSERT with no column
/// list, which passes over an INVISIBLE column.
fn named<'t>(table: &'t Table, target: &Target) -> Option<&'t Column> {
    match target {
        Target::Name(name) => table.column(name),
        Target::Position(i) => table.columns.iter().filter(|column| !column.invisible()).nth(*i),
        Target::Among(..) | Target::Each(_) => None,
    }
}

/// Which comparisons [`compared`] lists.
#[derive(Clone, Copy, PartialEq)]
enum Compare {
    /// Each one of a parameter, bare or under the casts: those that take the column's type.
    Typed,
    /// Whether a bare parameter alone is equal or not, by `=`, `<=>`, `<>` or an IN list, under
    /// NOT or none: those that take the key the column holds ([`crate::mysql_ids`]).
    Equal,
}

/// Every parameter compared whole with a column of the table the statement reads, in its WHERE
/// or its HAVING (`col = :p`, `<>`, `<`, `<=`, `>`, `>=`, `<=>`, `col in (:a, :b)`, `col between
/// :a and :b`), as `mode` picks them: (parameter, table as the statement names it, column). A bare
/// column is the one table's where the statement reads one; a qualified one is the table its name
/// or alias names.
fn compared(statement: &Statement, names: &Names, mode: Compare) -> Vec<(String, String, Target)> {
    let mut out = Vec::new();
    match statement {
        Statement::Query(q) => compared_query(q, &[], false, names, mode, &mut out),
        _ => compared_write(statement, &[], names, mode, &mut out),
    }
    // A bare name over a join takes the columns of every table in it, which only a SELECT whose
    // columns are traced to its tables reads whatever its parameters ([`typed_tables`]).
    if traced_source(statement).is_none() {
        out.retain(|(_, _, target)| !matches!(target, Target::Among(..)));
    }
    out
}

/// In DELETE FROM aliases USING tables the aliases name the deletion targets, not the sources.
fn delete_sources(delete: &ast::Delete) -> &[TableWithJoins] {
    let (ast::FromTable::WithFromKeyword(from) | ast::FromTable::WithoutKeyword(from)) = &delete.from;
    delete.using.as_deref().unwrap_or(from)
}

/// The comparisons of an UPDATE's or a DELETE's WHERE, or of the query that feeds an INSERT, which sees `ctes`, the WITH queries a WITH
/// clause before it names: those are never tables.
fn compared_write<'a>(statement: &'a Statement, ctes: &[Cte<'a>], names: &Names, mode: Compare, out: &mut Vec<(String, String, Target)>) {
    match statement {
        Statement::Update(update) => compared_select(&[&update.table], update.selection.iter().collect(), None, ctes, false, names, mode, out),
        Statement::Delete(delete) => {
            let from = delete_sources(delete);
            compared_select(&from.iter().collect::<Vec<_>>(), delete.selection.iter().collect(), None, ctes, false, names, mode, out);
        }
        Statement::Insert(insert) => {
            if let Some(source) = &insert.source {
                compared_query(source, ctes, false, names, mode, out);
            }
        }
        _ => {}
    }
}

/// The comparisons of a query: its body's, and those inside each of its WITH queries, each read
/// with the WITH queries it sees ([`crate::mysql_keys::ctes_of`]). `enclosed` where it sees the
/// FROM items of an enclosing query, as a LATERAL derived table does.
fn compared_query<'a>(q: &'a Query, outer: &[Cte<'a>], enclosed: bool, names: &Names, mode: Compare, out: &mut Vec<(String, String, Target)>) {
    let ctes = crate::mysql_keys::ctes_of(q, outer);
    for (_, body, sees, _) in ctes.iter().skip(outer.len()) {
        if let Some(body) = body {
            compared_query(body, &ctes[..*sees], enclosed, names, mode, out);
        }
    }
    compared_body(&q.body, &ctes, enclosed, names, mode, out);
}

fn compared_body<'a>(body: &'a SetExpr, ctes: &[Cte<'a>], enclosed: bool, names: &Names, mode: Compare, out: &mut Vec<(String, String, Target)>) {
    match body {
        SetExpr::Select(s) => {
            // In a HAVING the server reads a bare name as the select list's alias before the FROM's
            // column of that name: an alias of anything but that column itself names no column.
            let aliases: Vec<String> = s
                .projection
                .iter()
                .filter_map(|item| match item {
                    SelectItem::ExprWithAlias { expr, alias } => {
                        let itself = match expr {
                            Expr::Identifier(i) => i.value.eq_ignore_ascii_case(&alias.value),
                            Expr::CompoundIdentifier(parts) => parts.last().is_some_and(|p| p.value.eq_ignore_ascii_case(&alias.value)),
                            _ => false,
                        };
                        (!itself).then(|| alias.value.to_ascii_lowercase())
                    }
                    _ => None,
                })
                .collect();
            let having = s.having.as_ref().map(|having| (having, aliases));
            compared_select(&s.from.iter().collect::<Vec<_>>(), s.selection.iter().collect(), having, ctes, enclosed, names, mode, out)
        }
        SetExpr::SetOperation { left, right, .. } => {
            compared_body(left, ctes, enclosed, names, mode, out);
            compared_body(right, ctes, enclosed, names, mode, out);
        }
        SetExpr::Query(q) => compared_query(q, ctes, enclosed, names, mode, out),
        // The UPDATE or DELETE a WITH clause leads ([`crate::mysql::write`]).
        SetExpr::Update(write) | SetExpr::Delete(write) => compared_write(write, ctes, names, mode, out),
        _ => {}
    }
}

/// The comparisons of one SELECT (or an UPDATE's or a DELETE's WHERE) over its FROM, in its WHERE,
/// its HAVING and its joins' ON clauses, and those inside its derived tables. A column of a
/// derived table or a WITH query is read through to each table column it passes through unchanged
/// ([`crate::mysql_keys::output_origins`]): one, or one per side of a set operation, whose types
/// [`typed`] keeps only where they agree. Beside the HAVING, the select list's aliases, which a
/// bare name there reads first.
#[allow(clippy::too_many_arguments)]
fn compared_select<'a>(from: &[&'a TableWithJoins], filters: Vec<&'a Expr>, having: Option<(&'a Expr, Vec<String>)>, ctes: &[Cte<'a>], enclosed: bool, names: &Names, mode: Compare, out: &mut Vec<(String, String, Target)>) {
    // The tables by the name the statement reads each by; `plain` where every item is a table.
    let mut tables: Vec<(String, String)> = Vec::new();
    let mut derived: Vec<(String, &Query, &[Cte], Vec<String>)> = Vec::new();
    // The names of the items neither list follows, so that a qualifier one of them may take is
    // taken for no other item's ([`crate::mysql_names::item`]).
    let mut others: Vec<String> = Vec::new();
    let mut plain = true;
    let mut items = 0;
    let listed = |alias: &Option<ast::TableAlias>| -> Vec<String> { alias.as_ref().map(|a| a.columns.iter().map(|c| c.name.value.to_ascii_lowercase()).collect()).unwrap_or_default() };
    for twj in from {
        for factor in std::iter::once(&twj.relation).chain(twj.joins.iter().map(|j| &j.relation)) {
            items += 1;
            match factor {
                TableFactor::Table { name, alias, args: None, .. } => {
                    // A name one of the statement's WITH queries has is that query, never a table.
                    let cte = match name.0.as_slice() {
                        [ast::ObjectNamePart::Identifier(n)] => crate::mysql_names::with_query(ctes.iter().map(|(c, _, _, _)| c.as_str()), &n.value),
                        _ => Reads::Table,
                    };
                    match (cte, table_name(name)) {
                        (Reads::Unknown, _) => {
                            plain = false;
                            others.extend(alias.as_ref().map(|a| a.name.value.clone()).or_else(|| name.0.last().and_then(|p| p.as_ident()).map(|i| i.value.clone())));
                        }
                        (Reads::With(at), _) => {
                            plain = false;
                            let (cte_name, body, sees, columns) = &ctes[at];
                            let by = alias.as_ref().map(|a| a.name.value.clone()).unwrap_or_else(|| cte_name.clone());
                            match body {
                                Some(body) => {
                                    let mut renamed = columns.clone();
                                    for (at, name) in listed(alias).into_iter().enumerate() {
                                        match renamed.get_mut(at) {
                                            Some(slot) => *slot = name,
                                            None => renamed.push(name),
                                        }
                                    }
                                    derived.push((by, body, &ctes[..*sees], renamed));
                                }
                                None => others.push(by),
                            }
                        }
                        (Reads::Table, Some(table)) => {
                            let by = alias.as_ref().map(|a| a.name.value.clone()).unwrap_or_else(|| table.clone());
                            tables.push((by, table));
                        }
                        (Reads::Table, None) => {
                            plain = false;
                            others.extend(alias.as_ref().map(|a| a.name.value.clone()).or_else(|| name.0.last().and_then(|p| p.as_ident()).map(|i| i.value.clone())));
                        }
                    }
                }
                TableFactor::Derived { lateral, subquery, alias, .. } => {
                    plain = false;
                    compared_query(subquery, ctes, enclosed || *lateral, names, mode, out);
                    match (lateral, alias) {
                        (false, Some(a)) => derived.push((a.name.value.clone(), subquery.as_ref(), ctes, listed(alias))),
                        (_, a) => others.extend(a.as_ref().map(|a| a.name.value.clone())),
                    }
                }
                TableFactor::JsonTable { alias, .. } | TableFactor::TableFunction { alias, .. } | TableFactor::Function { alias, .. } => {
                    plain = false;
                    others.extend(alias.as_ref().map(|a| a.name.value.clone()));
                }
                _ => plain = false,
            }
        }
    }
    // A bare name over several tables is the column of the one that has it, unless a USING or a
    // NATURAL join merges it, or an ON that sees fewer of them leaves it to an enclosing query.
    let (mut using, mut natural) = (Vec::new(), false);
    from.iter().for_each(|item| crate::mysql_nulls::merged(item, &mut using, &mut natural));
    let among = plain && tables.len() > 1 && !enclosed && !natural;
    let origins = |e: &Expr| -> Vec<(String, String)> {
        match e {
            Expr::Identifier(i) if plain && tables.len() == 1 => vec![(tables[0].1.clone(), i.value.to_ascii_lowercase())],
            Expr::Identifier(i) if items == 1 && derived.len() == 1 => crate::mysql_keys::output_origins(derived[0].1, derived[0].2, enclosed, &derived[0].3, &i.value.to_ascii_lowercase(), mode == Compare::Equal),
            Expr::CompoundIdentifier(parts) if parts.len() == 2 && items == tables.len() + derived.len() + others.len() => {
                let name = parts[1].value.to_ascii_lowercase();
                let items: Vec<&str> = tables.iter().map(|(b, _)| b.as_str()).chain(derived.iter().map(|(b, _, _, _)| b.as_str())).chain(others.iter().map(String::as_str)).collect();
                match crate::mysql_names::item(items.iter().copied(), &parts[0].value) {
                    // Spelled otherwise than the item, it may be an enclosing item spelled so.
                    Some(i) if enclosed && items[i] != parts[0].value => Vec::new(),
                    Some(i) if i < tables.len() => vec![(tables[i].1.clone(), name)],
                    Some(i) => derived.get(i - tables.len()).map(|(_, q, sees, columns)| crate::mysql_keys::output_origins(q, sees, enclosed, columns, &name, mode == Compare::Equal)).unwrap_or_default(),
                    None => Vec::new(),
                }
            }
            _ => Vec::new(),
        }
    };
    let column = |e: &Expr| -> Vec<(String, Target)> {
        match e {
            Expr::Identifier(i) if !crate::mysql::names_column(i) => Vec::new(),
            Expr::Identifier(i) if among && !using.iter().any(|name| name.eq_ignore_ascii_case(&i.value)) => vec![(String::new(), Target::Among(tables.iter().map(|(_, table)| table.clone()).collect(), i.value.to_ascii_lowercase()))],
            _ => origins(e).into_iter().map(|(table, name)| (table, Target::Name(name))).collect(),
        }
    };
    fn walk(e: &Expr, names: &Names, column: &dyn Fn(&Expr) -> Vec<(String, Target)>, mode: Compare, out: &mut Vec<(String, String, Target)>) {
        use ast::BinaryOperator::*;
        let typed = mode == Compare::Typed;
        let pair = |col: &Expr, p: &Expr, out: &mut Vec<(String, String, Target)>| {
            if let Some(param) = if typed { direct(p, names) } else { bare(p, names) } {
                let targets = column(col);
                if !typed && targets.len() > 1 {
                    out.push((param, String::new(), Target::Each(targets)));
                } else {
                    out.extend(targets.into_iter().map(|(table, target)| (param.clone(), table, target)));
                }
            }
        };
        match e {
            Expr::BinaryOp { left, op: Eq | Spaceship | NotEq, right } => {
                pair(left, right, out);
                pair(right, left, out);
            }
            Expr::BinaryOp { left, op: Lt | LtEq | Gt | GtEq, right } if typed => {
                pair(left, right, out);
                pair(right, left, out);
            }
            Expr::BinaryOp { left, op: And | Or | Xor, right } => {
                walk(left, names, column, mode, out);
                walk(right, names, column, mode, out);
            }
            Expr::InList { expr, list, .. } => {
                for item in list {
                    pair(expr, item, out);
                }
            }
            Expr::Between { expr, low, high, .. } if typed => {
                pair(expr, low, out);
                pair(expr, high, out);
            }
            Expr::Nested(inner) => walk(inner, names, column, mode, out),
            Expr::UnaryOp { op, expr: inner } if typed || *op == ast::UnaryOperator::Not => walk(inner, names, column, mode, out),
            _ => {}
        }
    }
    let ons = from.iter().flat_map(|twj| twj.joins.iter()).filter_map(|j| match &j.join_operator {
        ast::JoinOperator::Join(ast::JoinConstraint::On(e))
        | ast::JoinOperator::Inner(ast::JoinConstraint::On(e))
        | ast::JoinOperator::Left(ast::JoinConstraint::On(e))
        | ast::JoinOperator::LeftOuter(ast::JoinConstraint::On(e))
        | ast::JoinOperator::Right(ast::JoinConstraint::On(e))
        | ast::JoinOperator::RightOuter(ast::JoinConstraint::On(e))
        | ast::JoinOperator::CrossJoin(ast::JoinConstraint::On(e))
        | ast::JoinOperator::StraightJoin(ast::JoinConstraint::On(e)) => Some(e),
        _ => None,
    });
    for filter in filters.into_iter().chain(ons) {
        walk(filter, names, &column, mode, out);
    }
    if let Some((having, aliases)) = having {
        let unaliased = |e: &Expr| match e {
            Expr::Identifier(i) if aliases.iter().any(|a| a.eq_ignore_ascii_case(&i.value)) => Vec::new(),
            _ => column(e),
        };
        walk(having, names, &unaliased, mode, out);
    }
}

/// The parameters the caller may pass null for, by name, and each one cast to `nullable(…)` that is
/// written whole to a column refusing null, as `(parameter, table, column)`.
pub(crate) struct Nullable {
    pub params: HashSet<String>,
    pub refused: Vec<(String, String, String)>,
}

/// The parameters of `statement` the caller may pass null for: those `marked` with `nullable(…)`,
/// and the bare ones written whole to a column that may hold null. MySQL writes the columns of one
/// table's row in turn, and a value reads what those before it wrote, so a column a later write is NULL
/// for ([`crate::mysql_nulls::nulls_with`]) refuses null where that write's column does: `a` in
/// `set a = :a, b = a` with a NOT NULL `b`.
pub(crate) fn nullable(statement: &Statement, names: &Names, host: &Host, marked: &[String]) -> Lazy<Nullable> {
    let mut out = Nullable { params: marked.iter().cloned().collect(), refused: Vec::new() };
    let rows = writes(statement, |_| true);
    let marked = |e: &Expr| direct(e, names).filter(|param| marked.contains(param));
    if !rows.iter().flatten().any(|write| bare(write.value, names).is_some() || marked(write.value).is_some()) {
        return Some(out);
    }
    let tables = mysql_tables::of(host, &written(statement, names))?;
    let refused: HashMap<&str, HashSet<String>> = tables.iter().map(|table| (table.name.as_str(), refused_by(table))).collect();
    let mut fills: HashMap<String, bool> = HashMap::new();
    for row in rows.iter().rev() {
        // The columns the writes after this one are NULL for, as they name them, each with the
        // column that refuses the NULL.
        let mut read: Vec<(Vec<String>, &str)> = Vec::new();
        for write in row.iter().rev() {
            let Some((table, column)) = tables.get(&write.table).and_then(|table| Some((table, named(table, &write.target)?))) else { continue };
            let reads = |parts: &[String]| match parts {
                [name] => same_column(name, &column.name),
                [by, name] => write.by.is_some_and(|own| may_match(own, by)) && same_column(name, &column.name),
                _ => false,
            };
            let handed = read.iter().find(|(parts, _)| reads(parts)).map(|(_, refusing)| *refusing);
            read.retain(|(parts, _)| !reads(parts));
            // A view's column is taken to refuse null: what a write through it takes is its table's to say.
            let refuses = table.is_view() || !column.nullable || refused[table.name.as_str()].contains(&column.name);
            let refusing = if refuses { Some(column.name.as_str()) } else { handed };
            if let Some(param) = bare(write.value, names) {
                *fills.entry(param).or_insert(true) &= refusing.is_none();
            }
            let Some(refusing) = refusing else { continue };
            // A view's column may refuse null, by its table or a trigger behind it, but need not: a cast
            // to `nullable(…)` is the caller's word that it may be null there.
            if let Some(param) = marked(write.value).filter(|_| !table.is_view()) {
                out.refused.push((param, write.table.clone(), refusing.to_string()));
            }
            if write.by.is_some() {
                read.extend(crate::mysql_nulls::nulls_with(write.value).into_iter().map(|parts| (parts, refusing)));
            }
        }
    }
    out.refused.reverse();
    out.params.extend(fills.into_iter().filter(|(_, nullable)| *nullable).map(|(param, _)| param));
    Some(out)
}

/// The columns (in lower case) of a table a CHECK of it refuses NULL in ([`refuses_null`]),
/// and those a NULL in which a generated column refuses, by its NOT NULL (error 1048, naming the
/// generated column) or by such a CHECK: those its expression is NULL for wherever they are NULL
/// ([`crate::mysql_nulls::nulls_with`]), through the generated columns it reads in turn. A column an
/// expression reads otherwise, as through `coalesce`, may be NULL, and so may any column of an
/// expression the parser does not read.
fn refused_by(table: &Table) -> HashSet<String> {
    let mut refused: HashSet<String> = table.checks.iter().flat_map(|clause| refuses_null(clause)).collect();
    // Each generated column's strict columns.
    let strict = |column: &Column| -> Vec<String> {
        crate::mysql::catalog_expr(&column.generated).map(|e| crate::mysql_nulls::nulls_with(&e).into_iter().filter_map(|parts| parts.last().cloned()).collect()).unwrap_or_default()
    };
    let generated: HashMap<&str, Vec<String>> = table.columns.iter().filter(|column| column.is_generated()).map(|column| (column.name.as_str(), strict(column))).collect();
    let refusing = table.columns.iter().filter(|column| !column.nullable || refused.contains(&column.name));
    let mut next: Vec<&String> = refusing.filter_map(|column| generated.get(column.name.as_str())).flatten().collect();
    while let Some(column) = next.pop() {
        if refused.insert(column.clone()) {
            next.extend(generated.get(column.as_str()).into_iter().flatten());
        }
    }
    refused
}

/// The columns (in lower case) a CHECK, as the server prints it (`(`email` is not null)`), refuses
/// null in: those one of its conjuncts tests IS NOT NULL, which a null makes false where any other
/// test of it would be unknown, and so pass.
fn refuses_null(clause: &str) -> Vec<String> {
    fn column(e: &Expr) -> Option<String> {
        match e {
            Expr::Identifier(i) => Some(i.value.to_ascii_lowercase()),
            Expr::Nested(inner) => column(inner),
            _ => None,
        }
    }
    fn conjuncts(e: &Expr, out: &mut Vec<String>) {
        match e {
            Expr::Nested(inner) => conjuncts(inner, out),
            Expr::BinaryOp { left, op: ast::BinaryOperator::And, right } => {
                conjuncts(left, out);
                conjuncts(right, out);
            }
            Expr::IsNotNull(inner) => out.extend(column(inner)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    if let Some(e) = crate::mysql::catalog_expr(clause) {
        conjuncts(&e, &mut out);
    }
    out
}

/// The tables of the current schema the statement reads and writes, as it names them, for the
/// errors it may raise ([`crate::errors`]): every table a FROM item reads, in subqueries and WITH
/// queries too, and the tables an INSERT, an UPDATE or a DELETE writes, a WITH-led one too
/// ([`crate::mysql::write`]): a multi-table UPDATE's or DELETE's every table, any of which it may write. A WITH query is no table, and a table of another
/// schema is left out, since the catalog is read from the current one; a write that names one, or
/// that writes through something that is no table, lists nothing it writes.
pub(crate) fn tables(statement: &Statement) -> Tables {
    let mut walk = Walk::default();
    walk.statement(statement, &Env::default());
    let target = |relation: &TableFactor| match relation {
        TableFactor::Table { name, .. } => table_name(name),
        _ => None,
    };
    let mut write = match crate::mysql::write(statement) {
        Some(Statement::Insert(insert)) => match &insert.table {
            ast::TableObject::TableName(name) => table_name(name).into_iter().collect(),
            _ => Vec::new(),
        },
        Some(Statement::Update(update)) if update.table.joins.is_empty() && update.from.is_none() => target(&update.table.relation).into_iter().collect(),
        Some(Statement::Update(update)) => {
            let from = match &update.from {
                Some(ast::UpdateTableFromKind::BeforeSet(from) | ast::UpdateTableFromKind::AfterSet(from)) => from.as_slice(),
                None => &[],
            };
            every_table(std::iter::once(&update.table).chain(from)).unwrap_or_default()
        }
        Some(Statement::Delete(delete)) => {
            let from = delete_sources(delete);
            match from {
                [only] if delete.tables.is_empty() && only.joins.is_empty() && delete.using.is_none() => target(&only.relation).into_iter().collect(),
                _ => every_table(from.iter()).unwrap_or_default(),
            }
        }
        _ => Vec::new(),
    };
    // A WITH query a multi-table write joins is read, never written.
    if let Statement::Query(q) = statement {
        let ctes: Vec<&str> = q.with.iter().flat_map(|w| &w.cte_tables).map(|cte| cte.alias.name.value.as_str()).collect();
        write.retain(|t| !matches!(crate::mysql_names::with_query(ctes.iter().copied(), t), Reads::With(_)));
    }
    Tables { read: walk.tables, write, ..Default::default() }
}

/// Every table of a multi-table UPDATE's or DELETE's tables, or `None` where one is a table of
/// another schema or something that is no table, which the write might reach through.
fn every_table<'a>(from: impl Iterator<Item = &'a ast::TableWithJoins>) -> Option<Vec<String>> {
    fn factor(f: &TableFactor, out: &mut Vec<String>) -> Option<()> {
        match f {
            TableFactor::Table { name, .. } => out.push(table_name(name)?),
            TableFactor::NestedJoin { table_with_joins, .. } => joined(table_with_joins, out)?,
            _ => return None,
        }
        Some(())
    }
    fn joined(t: &ast::TableWithJoins, out: &mut Vec<String>) -> Option<()> {
        factor(&t.relation, out)?;
        t.joins.iter().try_for_each(|j| factor(&j.relation, out))
    }
    let mut out = Vec::new();
    for t in from {
        joined(t, &mut out)?;
    }
    out.sort();
    out.dedup();
    Some(out)
}

/// The column a parameter is written to whole, by name or by its place in the table.
#[derive(Debug, PartialEq)]
enum Target {
    Name(String),
    Position(usize),
    /// A bare name in a filter over several tables: the column of the one of them that has it.
    Among(Vec<String>, String),
    /// A set operation's column, for one comparison: each arm's, by its table.
    Each(Vec<(String, Target)>),
}

/// The parameters `statement` writes whole and bare to a column: a VALUES item, a SET's value, a
/// column of the SELECT that feeds an INSERT. By the tree alone, whatever schema the table is in.
pub(crate) fn written_whole(statement: &Statement, names: &Names) -> HashSet<String> {
    filled(statement, names, Fill::Bare).into_iter().map(|(param, _, _)| param).collect()
}

/// Every table `statement` writes a parameter to whole, bare or cast, the SELECT that feeds an
/// INSERT included: the tables whose columns [`nullable`] reads.
fn written(statement: &Statement, names: &Names) -> Vec<String> {
    let mut tables: Vec<String> = writes(statement, |_| true).into_iter().flatten().filter(|write| direct(write.value, names).is_some()).map(|write| write.table).collect();
    tables.sort();
    tables.dedup();
    tables
}

fn written_tables(filled: &[(String, String, Target)]) -> Vec<String> {
    // A name among several names no one table, and theirs are read already ([`compared`]).
    let mut tables: Vec<String> = filled.iter().filter(|(_, _, target)| !matches!(target, Target::Among(..))).map(|(_, table, _)| table.clone()).collect();
    tables.sort();
    tables.dedup();
    tables
}

/// The table name a statement writes to, when it is one of the current schema.
fn table_name(name: &ast::ObjectName) -> Option<String> {
    match name.0.as_slice() {
        [ast::ObjectNamePart::Identifier(i)] => Some(i.value.clone()),
        _ => None,
    }
}

/// A table named by its schema (`db.t`), as `(schema, table)`.
fn schema_and_table(name: &ast::ObjectName) -> Option<(String, String)> {
    match name.0.as_slice() {
        [ast::ObjectNamePart::Identifier(schema), ast::ObjectNamePart::Identifier(table)] => Some((schema.value.clone(), table.value.clone())),
        _ => None,
    }
}

/// The parameter an expression is, whole: under casts, parentheses and the `JSON_COMPACT()` a
/// `::json` cast compiles to on MariaDB, which leave a NULL as it is.
fn direct(e: &Expr, names: &Names) -> Option<String> {
    match e {
        Expr::Value(v) => match &v.value {
            ast::Value::Placeholder(p) if p == "?" => names.get(&(v.span.start.line, v.span.start.column)).cloned(),
            _ => None,
        },
        Expr::Nested(inner) | Expr::Cast { expr: inner, .. } | Expr::Convert { expr: inner, .. } => direct(inner, names),
        _ => json_compact(e).and_then(|inner| direct(inner, names)),
    }
}

/// The argument of `JSON_COMPACT(x)`, which MariaDB writes for a `::json` cast (it has no
/// `CAST(… AS JSON)`), and which is NULL for NULL.
fn json_compact(e: &Expr) -> Option<&Expr> {
    let Expr::Function(f) = e else { return None };
    let ast::FunctionArguments::List(list) = &f.args else { return None };
    match list.args.as_slice() {
        [only] if crate::mysql::builtin(f) == "json_compact" && list.clauses.is_empty() && f.over.is_none() => arg_expr(only),
        _ => None,
    }
}

/// The parameter an expression is, whole and as it is given: bare, or under a cast to JSON.
fn as_json(e: &Expr, names: &Names) -> Option<String> {
    match e {
        Expr::Nested(inner) | Expr::Cast { expr: inner, data_type: ast::DataType::JSON, .. } | Expr::Convert { expr: inner, data_type: Some(ast::DataType::JSON), .. } => as_json(inner, names),
        _ => bare(e, names),
    }
}

/// The parameter an expression is, bare: under parentheses alone, no cast.
fn bare(e: &Expr, names: &Names) -> Option<String> {
    match e {
        Expr::Value(v) => match &v.value {
            ast::Value::Placeholder(p) if p == "?" => names.get(&(v.span.start.line, v.span.start.column)).cloned(),
            _ => None,
        },
        Expr::Nested(inner) => bare(inner, names),
        _ => None,
    }
}

/// Which parameters written whole to a column [`filled`] lists.
#[derive(Clone, Copy, PartialEq)]
enum Fill {
    /// Bare or under the casts, the SELECT that feeds an INSERT aside: those that take the
    /// column's type.
    Typed,
    /// Only one with no cast, the columns of the one SELECT that feeds an INSERT included: those
    /// that take the column's nullability.
    Bare,
    /// Bare or cast to JSON, the columns of the one SELECT that feeds an INSERT included, unless its
    /// HAVING may test them by their names: those that take the values a JSON column's CHECKs let in.
    Document,
}

/// Every parameter written whole to a column, as `fill` picks them: (parameter, table as the
/// statement names it, column).
fn filled(statement: &Statement, names: &Names, fill: Fill) -> Vec<(String, String, Target)> {
    let param = |e: &Expr| match fill {
        Fill::Bare => bare(e, names),
        Fill::Document => as_json(e, names),
        Fill::Typed => direct(e, names),
    };
    let fed = |select: &Select| match fill {
        Fill::Typed => false,
        Fill::Bare => true,
        Fill::Document => select.having.is_none(),
    };
    writes(statement, fed).into_iter().flatten().filter_map(|write| Some((param(write.value)?, write.table, write.target))).collect()
}

/// A value a statement writes whole to a column.
struct Write<'s> {
    /// The table, as the statement names it.
    table: String,
    target: Target,
    value: &'s Expr,
    /// The name the value reads the table's own columns by, as the row's writes before this one leave
    /// them. None in the SELECT that feeds an INSERT, which reads its own tables, and in an UPDATE of a
    /// join, whose tables MySQL writes in the order its plan reads them, each from the rows before or
    /// after the others' writes.
    by: Option<&'s str>,
}

/// Every value a statement writes whole to a column, by the row it writes, in the order written: each
/// row of a VALUES, a SET list, and ON DUPLICATE KEY UPDATE's; and the columns of the one SELECT that
/// feeds an INSERT, where `fed` takes it.
fn writes<'s>(statement: &'s Statement, fed: impl Fn(&Select) -> bool) -> Vec<Vec<Write<'s>>> {
    // A write a WITH clause leads writes its columns as the write alone would: its target is a
    // table, since a WITH query is never updatable.
    let statement = crate::mysql::write(statement).unwrap_or(statement);
    let mut out = Vec::new();
    let column = |target: &ast::AssignmentTarget| match target {
        ast::AssignmentTarget::ColumnName(name) => name.0.last().and_then(|p| p.as_ident()).map(|i| (name.0.len(), i.value.to_ascii_lowercase())),
        ast::AssignmentTarget::Tuple(_) => None,
    };
    match statement {
        Statement::Insert(insert) => {
            let ast::TableObject::TableName(name) = &insert.table else { return out };
            let (Some(table), Some(by)) = (table_name(name), name.0.last().and_then(|p| p.as_ident())) else { return out };
            let columns: Vec<String> = insert.columns.iter().filter_map(|c| c.0.last().and_then(|p| p.as_ident()).map(|i| i.value.to_ascii_lowercase())).collect();
            if columns.len() != insert.columns.len() {
                return out;
            }
            let at = |i: usize, value: &'s Expr, by: Option<&'s str>| {
                let target = if columns.is_empty() { Target::Position(i) } else { Target::Name(columns.get(i)?.clone()) };
                Some(Write { table: table.clone(), target, value, by })
            };
            match insert.source.as_ref().map(|q| q.body.as_ref()) {
                Some(SetExpr::Values(values)) => {
                    out.extend(values.rows.iter().map(|row| row.content.iter().enumerate().filter_map(|(i, value)| at(i, value, Some(&by.value))).collect()));
                }
                // The SELECT that feeds the INSERT writes its columns whole, as a VALUES row does.
                Some(SetExpr::Select(select)) if fed(select) => {
                    let values = select.projection.iter().map_while(|item| match item {
                        SelectItem::UnnamedExpr(value) | SelectItem::ExprWithAlias { expr: value, .. } => Some(value),
                        _ => None,
                    });
                    out.push(values.enumerate().filter_map(|(i, value)| at(i, value, None)).collect());
                }
                _ => {}
            }
            let update = match &insert.on {
                Some(ast::OnInsert::DuplicateKeyUpdate(set)) => set.as_slice(),
                _ => &[],
            };
            for set in [insert.assignments.as_slice(), update] {
                out.push(set.iter().filter_map(|a| Some(Write { table: table.clone(), target: Target::Name(column(&a.target)?.1), value: &a.value, by: Some(&by.value) })).collect());
            }
        }
        Statement::Update(update) => {
            // Resolve a qualifier against all sources. An alias of a table outside the
            // current database can differ from a local alias in case alone.
            let mut tables: Vec<(&str, Option<String>)> = Vec::new();
            let plain = update.from.is_none() && update.table.joins.is_empty();
            for factor in std::iter::once(&update.table.relation).chain(update.table.joins.iter().map(|j| &j.relation)) {
                let (by, table) = match factor {
                    TableFactor::Table { name, alias, .. } => (alias.as_ref().map(|a| &a.name).or_else(|| name.0.last()?.as_ident()), table_name(name)),
                    TableFactor::Derived { alias, .. } | TableFactor::JsonTable { alias, .. } => (alias.as_ref().map(|a| &a.name), None),
                    _ => return out,
                };
                let Some(by) = by else { return out };
                tables.push((&by.value, table));
            }
            let write = |a: &'s ast::Assignment| {
                let (parts, name) = column(&a.target)?;
                let (by, table) = match (&a.target, parts) {
                    // A bare column is the one table's, where there is one.
                    (_, 1) if plain => tables.first()?,
                    (ast::AssignmentTarget::ColumnName(n), 2) => {
                        let by = n.0.first().and_then(|p| p.as_ident())?;
                        &tables[crate::mysql_names::item(tables.iter().map(|(b, _)| *b), &by.value)?]
                    }
                    _ => return None,
                };
                Some(Write { table: table.clone()?, target: Target::Name(name), value: &a.value, by: plain.then_some(*by) })
            };
            out.push(update.assignments.iter().filter_map(write).collect());
        }
        _ => {}
    }
    out
}

/// What a place in the statement sees: the WITH queries in scope, by name.
#[derive(Clone, Default)]
struct Env {
    ctes: Vec<String>,
}

/// A walk of the statement for the tables of the current schema its FROM items read, and every
/// expression in it.
#[derive(Default)]
struct Walk {
    /// Each table of the current schema a FROM item reads, as the statement names it.
    tables: Vec<String>,
    /// Each table a FROM item names by its schema, as the statement names both.
    qualified: Vec<(String, String)>,
    /// A FROM item names a table by its schema (`db.t`), which `tables` leaves out, or is one the
    /// walk doesn't read.
    by_schema: bool,
    /// A FROM item the walk doesn't read, which may reach tables neither `tables` nor `qualified` name.
    unread: bool,
    /// Where each parameter stands that is all a MIN or a MAX has for its value ([`untyped_extremes`]).
    extremes: Vec<(u64, u64)>,
}

/// The parameters that are all a MIN or a MAX has for its value, by name: each value its argument
/// may hand back ([`handed_back`]) is a parameter or a user variable, as in `max(coalesce(:a, :b))` and
/// `min(if(paid, :yes, :no))`. The server types such a parameter as text and the aggregate as a
/// binary string, and for any text it answers 0: the number where it is grouped or windowed, and the
/// byte `0` elsewhere. A cast to CHAR or a collation on one of them types them all, and so does any
/// other value beside them. A MIN or a MAX of a parameter alone is text. (Measured on 8.0.46, 8.4.11
/// and 9.7.2.)
pub(crate) fn untyped_extremes(statement: &Statement, names: &Names) -> HashSet<String> {
    let mut walk = Walk::default();
    walk.statement(statement, &Env::default());
    walk.extremes.iter().filter_map(|place| names.get(place).cloned()).collect()
}

/// Whether nothing but parameters and user variables gives `e` its value, through the calls that hand
/// one of their arguments back; where each parameter stands goes into `out`.
fn handed_back(e: &Expr, out: &mut Vec<(u64, u64)>) -> bool {
    let mut all = |values: &[&Expr]| !values.is_empty() && values.iter().all(|e| handed_back(e, out));
    match e {
        Expr::Value(v) if matches!(&v.value, ast::Value::Placeholder(p) if p == "?") => {
            out.push((v.span.start.line, v.span.start.column));
            true
        }
        Expr::Nested(inner) => all(&[inner.as_ref()]),
        Expr::Case { conditions, else_result, .. } => all(&conditions.iter().map(|when| &when.result).chain(else_result.as_deref()).collect::<Vec<_>>()),
        Expr::Function(f) => match (crate::mysql::builtin(f).as_str(), crate::mysql::call_args(f)) {
            ("coalesce" | "ifnull" | "nullif" | "greatest" | "least" | "any_value", (args, true)) => all(&args),
            ("if", (args, true)) if args.len() == 3 => all(&args[1..]),
            _ => false,
        },
        _ => crate::mysql::is_variable(e),
    }
}

/// Whether a FROM item of the statement names a table by its schema (`db.t`, its own schema's
/// included), which [`tables`] leaves out, or is one its walk doesn't read.
pub(crate) fn reads_by_schema(statement: &Statement) -> bool {
    let mut walk = Walk::default();
    walk.statement(statement, &Env::default());
    walk.by_schema
}

/// Every table a FROM item of the statement reads, in subqueries and WITH queries too, as it names
/// it: with its schema where it gives one, else `None` for the current schema's. A WITH query is no
/// table.
pub(crate) fn sources(statement: &Statement) -> Vec<(Option<String>, String)> {
    let mut walk = Walk::default();
    walk.statement(statement, &Env::default());
    walk.tables.into_iter().map(|table| (None, table)).chain(walk.qualified.into_iter().map(|(schema, table)| (Some(schema), table))).collect()
}

/// Each table the statement names by its schema (`db.t`), a FROM item's or the one an INSERT
/// writes, as `(schema, table)`, beside the tables of the current schema [`tables`] lists, so that
/// the views a statement reads or writes through are read whatever schema they are of: `None`
/// where a FROM item is one the walk doesn't read.
pub(crate) fn by_their_schema(statement: &Statement) -> Option<Vec<(String, String)>> {
    let mut walk = Walk::default();
    walk.statement(statement, &Env::default());
    let mut others = walk.qualified;
    if let Some(Statement::Insert(insert)) = crate::mysql::write(statement) {
        if let ast::TableObject::TableName(name) = &insert.table {
            others.extend(schema_and_table(name));
        }
    }
    others.sort();
    others.dedup();
    (!walk.unread).then_some(others)
}

impl Walk {
    fn statement(&mut self, statement: &Statement, env: &Env) {
        match statement {
            Statement::Query(q) => self.query(q, env),
            Statement::Insert(insert) => {
                if let Some(source) = &insert.source {
                    self.query(source, env);
                }
                let update = match &insert.on {
                    Some(ast::OnInsert::DuplicateKeyUpdate(set)) => set.as_slice(),
                    _ => &[],
                };
                for a in insert.assignments.iter().chain(update) {
                    self.expr(&a.value, env);
                }
            }
            Statement::Update(update) => {
                let mut from = vec![update.table.clone()];
                if let Some(ast::UpdateTableFromKind::BeforeSet(more) | ast::UpdateTableFromKind::AfterSet(more)) = &update.from {
                    from.extend(more.iter().cloned());
                }
                self.level(&from, env);
                for a in &update.assignments {
                    self.expr(&a.value, env);
                }
                for e in update.selection.iter().chain(update.order_by.iter().map(|o| &o.expr)).chain(update.limit.iter()) {
                    self.expr(e, env);
                }
            }
            Statement::Delete(delete) => {
                self.level(delete_sources(delete), env);
                for e in delete.selection.iter().chain(delete.order_by.iter().map(|o| &o.expr)).chain(delete.limit.iter()) {
                    self.expr(e, env);
                }
            }
            _ => {}
        }
    }

    fn query(&mut self, q: &Query, env: &Env) {
        let mut env = env.clone();
        // A WITH query sees those before it, and under RECURSIVE its own name too.
        let recursive = q.with.as_ref().is_some_and(|w| w.recursive);
        for cte in q.with.iter().flat_map(|w| &w.cte_tables) {
            if recursive {
                env.ctes.push(cte.alias.name.value.clone());
                self.query(&cte.query, &env);
            } else {
                self.query(&cte.query, &env);
                env.ctes.push(cte.alias.name.value.clone());
            }
        }
        self.body(&q.body, &env);
        for o in q.order_by.iter().flat_map(|o| match &o.kind {
            ast::OrderByKind::Expressions(list) => list.as_slice(),
            _ => &[],
        }) {
            self.expr(&o.expr, &env);
        }
    }

    fn body(&mut self, body: &SetExpr, env: &Env) {
        match body {
            SetExpr::Select(s) => self.select(s, env),
            SetExpr::Query(q) => self.query(q, env),
            SetExpr::SetOperation { left, right, .. } => {
                self.body(left, env);
                self.body(right, env);
            }
            SetExpr::Values(values) => {
                for e in values.rows.iter().flat_map(|row| &row.content) {
                    self.expr(e, env);
                }
            }
            SetExpr::Insert(s) | SetExpr::Update(s) | SetExpr::Delete(s) | SetExpr::Merge(s) => self.statement(s, env),
            // `TABLE t` reads what `SELECT * FROM t` does, a WITH query in scope included. Its name
            // is written as the statement quotes it, in backticks or, under ANSI_QUOTES, in double quotes.
            SetExpr::Table(table) => {
                self.by_schema |= table.schema_name.is_some();
                let unquoted = |name: &str| {
                    for quote in ['`', '"'] {
                        if let Some(inner) = name.strip_prefix(quote).and_then(|n| n.strip_suffix(quote)).filter(|_| name.len() > 1) {
                            return inner.replace(&format!("{quote}{quote}"), &quote.to_string());
                        }
                    }
                    name.to_string()
                };
                if let Some(name) = table.table_name.as_deref().filter(|_| table.schema_name.is_none()).map(unquoted) {
                    if !matches!(crate::mysql_names::with_query(env.ctes.iter().map(String::as_str), &name), Reads::With(_)) {
                        self.tables.push(name);
                    }
                }
                if let (Some(schema), Some(name)) = (table.schema_name.as_deref(), table.table_name.as_deref()) {
                    self.qualified.push((unquoted(schema), unquoted(name)));
                }
            }
        }
    }

    fn select(&mut self, s: &Select, env: &Env) {
        self.level(&s.from, env);
        for item in &s.projection {
            if let SelectItem::ExprWithAlias { expr, .. } | SelectItem::UnnamedExpr(expr) = item {
                self.expr(expr, env);
            }
        }
        let group_by = match &s.group_by {
            ast::GroupByExpr::Expressions(list, _) => list.as_slice(),
            _ => &[],
        };
        let mut windows = Vec::new();
        for named in &s.named_window {
            if let ast::NamedWindowExpr::WindowSpec(spec) = &named.1 {
                window(spec, &mut windows);
            }
        }
        for e in s.selection.iter().chain(group_by).chain(s.having.iter()).chain(s.qualify.iter()).chain(windows) {
            self.expr(e, env);
        }
    }

    /// The FROM items of a SELECT: the tables they read, and the subqueries and the ON conditions
    /// in them walked.
    fn level(&mut self, from: &[TableWithJoins], env: &Env) {
        let mut on: Vec<&Expr> = Vec::new();
        for twj in from {
            self.items(twj, env, &mut on);
        }
        for e in on {
            self.expr(e, env);
        }
    }

    fn items<'t>(&mut self, twj: &'t TableWithJoins, env: &Env, on: &mut Vec<&'t Expr>) {
        self.factor(&twj.relation, env, on);
        for join in &twj.joins {
            self.factor(&join.relation, env, on);
            use ast::JoinOperator as J;
            let constraint = match &join.join_operator {
                J::Join(c) | J::Inner(c) | J::Left(c) | J::LeftOuter(c) | J::Right(c) | J::RightOuter(c) | J::FullOuter(c) | J::CrossJoin(c) | J::Semi(c) | J::LeftSemi(c) | J::RightSemi(c) | J::Anti(c) | J::LeftAnti(c) | J::RightAnti(c) | J::StraightJoin(c) => Some(c),
                J::AsOf { constraint, .. } => Some(constraint),
                _ => None,
            };
            if let Some(ast::JoinConstraint::On(e)) = constraint {
                on.push(e);
            }
        }
    }

    fn factor<'t>(&mut self, factor: &'t TableFactor, env: &Env, on: &mut Vec<&'t Expr>) {
        match factor {
            TableFactor::Table { name, .. } => {
                // A WITH query in scope is what a bare name in FROM reads, whatever table shares it;
                // one a server may read as a table counts as one.
                let table = table_name(name);
                self.by_schema |= table.is_none();
                match schema_and_table(name) {
                    Some(qualified) => self.qualified.push(qualified),
                    None => self.unread |= table.is_none(),
                }
                if !table.as_ref().is_some_and(|t| matches!(crate::mysql_names::with_query(env.ctes.iter().map(String::as_str), t), Reads::With(_))) {
                    self.tables.extend(table);
                }
            }
            TableFactor::Derived { subquery, .. } => self.query(subquery, env),
            TableFactor::NestedJoin { table_with_joins, .. } => self.items(table_with_joins, env, on),
            TableFactor::JsonTable { json_expr, .. } => self.expr(json_expr, env),
            TableFactor::TableFunction { expr, .. } => self.expr(expr, env),
            // A FROM item the walk doesn't read may reach tables it can't list, as a table named by
            // its schema does.
            _ => {
                self.by_schema = true;
                self.unread = true;
            }
        }
    }

    /// Walks an expression, for the subqueries in it.
    fn expr(&mut self, e: &Expr, env: &Env) {
        let mut children: Vec<&Expr> = Vec::new();
        let mut queries: Vec<&Query> = Vec::new();
        // Every variant is named, and a struct's fields too, so that one that can hold a subquery
        // is never passed over: a view it reads would escape what `tables` lists.
        match e {
            Expr::Identifier(_) | Expr::CompoundIdentifier(_) | Expr::Value(_) | Expr::TypedString(_) | Expr::Wildcard(_) | Expr::QualifiedWildcard(..) | Expr::MatchAgainst { .. } => {}
            Expr::IsFalse(x) | Expr::IsNotFalse(x) | Expr::IsTrue(x) | Expr::IsNotTrue(x) | Expr::IsNull(x) | Expr::IsNotNull(x) | Expr::IsUnknown(x) | Expr::IsNotUnknown(x) | Expr::Nested(x) | Expr::OuterJoin(x) | Expr::Prior(x) => children.push(x),
            Expr::IsJson { expr, .. } | Expr::IsNormalized { expr, .. } | Expr::Named { expr, .. } => children.push(expr),
            Expr::IsDistinctFrom(a, b) | Expr::IsNotDistinctFrom(a, b) => children.extend([a.as_ref(), b.as_ref()]),
            Expr::BinaryOp { left, right, .. } | Expr::AnyOp { left, right, .. } | Expr::AllOp { left, right, .. } => children.extend([left.as_ref(), right.as_ref()]),
            Expr::UnaryOp { expr, .. } | Expr::Cast { expr, .. } | Expr::Collate { expr, .. } | Expr::Extract { expr, .. } | Expr::Ceil { expr, .. } | Expr::Floor { expr, .. } => children.push(expr),
            Expr::Convert { expr, styles, .. } => {
                children.push(expr);
                children.extend(styles);
            }
            Expr::InList { expr, list, .. } => {
                children.push(expr);
                children.extend(list);
            }
            Expr::InSubquery { expr, subquery, .. } => {
                children.push(expr);
                queries.push(subquery);
            }
            Expr::InUnnest { expr, array_expr, .. } => children.extend([expr.as_ref(), array_expr.as_ref()]),
            Expr::Between { expr, low, high, .. } => children.extend([expr.as_ref(), low.as_ref(), high.as_ref()]),
            Expr::Like { expr, pattern, escape_char, .. } | Expr::ILike { expr, pattern, escape_char, .. } | Expr::SimilarTo { expr, pattern, escape_char, .. } => {
                children.extend([expr.as_ref(), pattern.as_ref()]);
                children.extend(escape_char.as_deref());
            }
            Expr::RLike { expr, pattern, .. } => children.extend([expr.as_ref(), pattern.as_ref()]),
            Expr::AtTimeZone { timestamp, time_zone } => children.extend([timestamp.as_ref(), time_zone.as_ref()]),
            Expr::Position { expr, r#in } => children.extend([expr.as_ref(), r#in.as_ref()]),
            Expr::Substring { expr, substring_from, substring_for, .. } => {
                children.push(expr);
                children.extend(substring_from.as_deref());
                children.extend(substring_for.as_deref());
            }
            Expr::Trim { expr, trim_what, trim_characters, .. } => {
                children.push(expr);
                children.extend(trim_what.as_deref());
                children.extend(trim_characters.iter().flatten());
            }
            Expr::Overlay { expr, overlay_what, overlay_from, overlay_for } => {
                children.extend([expr.as_ref(), overlay_what.as_ref(), overlay_from.as_ref()]);
                children.extend(overlay_for.as_deref());
            }
            Expr::Function(f @ ast::Function { name: _, uses_odbc_syntax: _, parameters, args, within_group, filter, null_treatment: _, over }) => {
                if let ("min" | "max", [value]) = (crate::mysql::builtin(f).as_str(), &crate::mysql::call_args(f).0[..]) {
                    let mut params = Vec::new();
                    if matches!(crate::mysql_nulls::strip(value), Expr::Function(_) | Expr::Case { .. }) && handed_back(value, &mut params) {
                        self.extremes.append(&mut params);
                    }
                }
                for args in [parameters, args] {
                    match args {
                        ast::FunctionArguments::List(ast::FunctionArgumentList { duplicate_treatment: _, args, clauses }) => {
                            children.extend(args.iter().filter_map(arg_expr));
                            for clause in clauses {
                                use ast::FunctionArgumentClause as C;
                                match clause {
                                    C::Where(x) | C::Limit(x) | C::Having(ast::HavingBound(_, x)) => children.push(x),
                                    C::OrderBy(list) => children.extend(list.iter().map(|o| &o.expr)),
                                    C::OnOverflow(ast::ListAggOnOverflow::Truncate { filler, .. }) => children.extend(filler.as_deref()),
                                    C::OnOverflow(ast::ListAggOnOverflow::Error) | C::IgnoreOrRespectNulls(_) | C::Separator(_) | C::Using(_) | C::JsonNullClause(_) | C::JsonReturningClause(_) => {}
                                }
                            }
                        }
                        ast::FunctionArguments::Subquery(q) => queries.push(q),
                        ast::FunctionArguments::None => {}
                    }
                }
                children.extend(filter.as_deref());
                children.extend(within_group.iter().map(|o| &o.expr));
                if let Some(ast::WindowType::WindowSpec(spec)) = over {
                    window(spec, &mut children);
                }
            }
            Expr::Case { operand, conditions, else_result, .. } => {
                children.extend(operand.as_deref());
                for when in conditions {
                    children.extend([&when.condition, &when.result]);
                }
                children.extend(else_result.as_deref());
            }
            Expr::Exists { subquery, .. } => queries.push(subquery),
            Expr::Subquery(q) => queries.push(q),
            Expr::GroupingSets(sets) | Expr::Cube(sets) | Expr::Rollup(sets) => children.extend(sets.iter().flatten()),
            Expr::Tuple(list) | Expr::Struct { values: list, .. } | Expr::Array(ast::Array { elem: list, .. }) => children.extend(list),
            Expr::Dictionary(fields) => children.extend(fields.iter().map(|f| f.value.as_ref())),
            Expr::Map(ast::Map { entries }) => children.extend(entries.iter().flat_map(|e| [e.key.as_ref(), e.value.as_ref()])),
            Expr::Lambda(l) => children.push(&l.body),
            Expr::Interval(i) => children.push(&i.value),
            Expr::JsonAccess { value, .. } => children.push(value),
            Expr::CompoundFieldAccess { root, access_chain } => {
                children.push(root);
                for access in access_chain {
                    match access {
                        ast::AccessExpr::Dot(x) | ast::AccessExpr::Subscript(ast::Subscript::Index { index: x }) => children.push(x),
                        ast::AccessExpr::Subscript(ast::Subscript::Slice { lower_bound, upper_bound, stride }) => children.extend([lower_bound, upper_bound, stride].into_iter().flatten()),
                    }
                }
            }
            Expr::MemberOf(m) => children.extend([m.value.as_ref(), m.array.as_ref()]),
            Expr::Prefixed { value, .. } => children.push(value),
        }
        for child in children {
            self.expr(child, env);
        }
        for q in queries {
            self.query(q, env);
        }
    }
}

/// The expressions of a window's PARTITION BY, ORDER BY and frame bounds, which may hold subqueries.
fn window<'e>(spec: &'e ast::WindowSpec, out: &mut Vec<&'e Expr>) {
    out.extend(spec.partition_by.iter());
    out.extend(spec.order_by.iter().map(|o| &o.expr));
    if let Some(frame) = &spec.window_frame {
        for bound in std::iter::once(&frame.start_bound).chain(frame.end_bound.iter()) {
            if let ast::WindowFrameBound::Preceding(Some(x)) | ast::WindowFrameBound::Following(Some(x)) = bound {
                out.push(x);
            }
        }
    }
}

pub(crate) fn arg_expr(a: &FunctionArg) -> Option<&Expr> {
    match a {
        FunctionArg::Unnamed(FunctionArgExpr::Expr(x)) | FunctionArg::Named { arg: FunctionArgExpr::Expr(x), .. } | FunctionArg::ExprNamed { arg: FunctionArgExpr::Expr(x), .. } => Some(x),
        _ => None,
    }
}

#[cfg(test)]
mod tests {

    use crate::api::{Answer, Need};
    use crate::mysql_tables::fixture::{answer as catalog, table, Document};
    use crate::mysql_tables::TABLE_QUERY;

    #[test]
    fn a_recursive_with_querys_own_name_is_no_table() {
        let read = |sql: &str| super::tables(&crate::mysql::parse_default(sql).unwrap().remove(0)).read;
        assert_eq!(read("with recursive c (n) as (select 1 union all select n + 1 from c where n < 3) select n from c"), Vec::<String>::new());
        // Without RECURSIVE, a WITH query's own body names the table of its name.
        assert_eq!(read("with c as (select id from c) select id from c"), ["c"]);
    }
    use crate::host::Host;
    use serde_json::json;
    use std::collections::HashMap;

    /// The analysis of `sql` over a schema: `users (id NOT NULL, name NOT NULL, secret NOT NULL
    /// INVISIBLE, email, bio)`, `posts (id NOT NULL, user_id NOT NULL, title NOT NULL, tag)` and
    /// `accounts (id NOT NULL, email, nick, note)` with `check (email <> '' and email is not null)`,
    /// `check (nick is not null)` and `check (note <> '')`, and `measures (id NOT NULL, nu, nv, ns,
    /// nw)` with the NOT NULL generated columns `nu + 1`, `coalesce(nv, 0)`, `concat('x', ns)` and
    /// `g2 * 2` over a nullable generated `g2 = nw - 1`; each parameter with whether it may be
    /// null, and whether the columns were asked for.
    fn nullable(sql: &str) -> (Vec<(String, bool)>, bool) {
        let (analysis, asked) = analyzed(sql);
        assert!(analysis.diagnostics.is_empty(), "{sql}: {:?}", analysis.diagnostics);
        (analysis.params.iter().map(|p| (p.name.clone(), p.nullable)).collect(), asked)
    }

    /// The analysis of `sql` over a scripted catalog, and whether it asked for the columns.
    fn analyzed(sql: &str) -> (crate::api::Analysis, bool) {
        let refusing = |table: Document, columns: &[&str]| columns.iter().fold(table, |table, column| table.column(column, json!({ "nullable": false })));
        let text = "varchar(80)";
        // Generated columns as 8.4.11 prints them, a string's quotes behind one more backslash.
        let generated = [("g", "STORED", "(`nu` + 1)"), ("h", "VIRTUAL", "coalesce(`nv`,0)"), ("j", "VIRTUAL", "concat(_utf8mb4\\'x\\',`ns`)"), ("g2", "VIRTUAL", "(`nw` - 1)"), ("k", "STORED", "(`g2` * 2)")];
        let measures = table("measures", &[("id", "int"), ("nu", "int"), ("g", "int"), ("nv", "int"), ("h", "int"), ("ns", text), ("j", text), ("nw", "int"), ("g2", "int"), ("k", "int"), ("at", "datetime")]);
        let measures = generated.iter().fold(measures, |table, (column, how, expression)| table.column(column, json!({ "extra": format!("{how} GENERATED"), "generated": expression })));
        let tables = [
            refusing(table("accounts", &[("id", "int"), ("email", text), ("nick", text), ("note", text)]), &["id"])
                .check(r"((`email` <> _utf8mb4\'\') and (`email` is not null))")
                .check("(`nick` is not null)")
                .check(r"(`note` <> _utf8mb4\'\')"),
            refusing(table("posts", &[("id", "int"), ("user_id", "int"), ("title", text), ("tag", text)]), &["id", "user_id", "title"]),
            refusing(table("users", &[("id", "int"), ("name", text), ("secret", text), ("email", text), ("bio", text)]), &["id", "name", "secret"]).column("secret", json!({ "extra": "INVISIBLE" })),
            refusing(measures, &["id", "g", "h", "j", "k", "at"]).column("at", json!({ "extra": "DEFAULT_GENERATED", "generated": "now()" })),
        ];
        let mut answers: HashMap<String, Answer> = HashMap::new();
        let mut asked = false;
        for _ in 0..8 {
            let host = Host::new(&answers);
            if let Some(analysis) = crate::mysql::analyze_text(sql, &host) {
                return (analysis, asked);
            }
            for need in host.needs() {
                let (id, answer) = match need {
                    Need::Describe { id, sql: text } => {
                        let params: Vec<_> = text.matches('?').map(|_| json!({ "type": 253, "flags": 0, "charset": 255 })).collect();
                        (id, json!({ "mysql": { "columns": [], "params": params } }))
                    }
                    Need::Query { id, sql, params, .. } if sql == TABLE_QUERY => {
                        asked = true;
                        (id, json!({ "rows": catalog(&tables, &params, false) }))
                    }
                    Need::Query { id, .. } => (id, json!({ "rows": [] })),
                };
                answers.insert(id, serde_json::from_value(answer).unwrap());
            }
        }
        panic!("the analysis never settled")
    }

    #[test]
    fn a_table_named_in_two_cases_is_one_table_where_the_server_folds_names() {
        // The server folds names: each case asked answers with the one table `users`.
        let users = table("users", &[("id", "int"), ("name", "varchar(80)"), ("bio", "varchar(80)")]).column("id", json!({ "nullable": false })).column("name", json!({ "nullable": false }));
        let sql = "update Users u join users v on u.id = 1 and v.id = 2 set u.name = :name::nullable(text), v.bio = :bio";
        let mut answers: HashMap<String, Answer> = HashMap::new();
        for _ in 0..8 {
            let host = Host::new(&answers);
            if let Some(analysis) = crate::mysql::analyze_text(sql, &host) {
                assert!(analysis.diagnostics.iter().any(|d| d.message.contains(".name, which refuses null")), "{:?}", analysis.diagnostics);
                return;
            }
            for need in host.needs() {
                let (id, answer) = match need {
                    Need::Describe { id, sql: text } => {
                        let params: Vec<_> = text.matches('?').map(|_| json!({ "type": 253, "flags": 0, "charset": 255 })).collect();
                        (id, json!({ "mysql": { "columns": [], "params": params } }))
                    }
                    Need::Query { id, sql, params, .. } if sql == TABLE_QUERY => (id, json!({ "rows": catalog(&[users.clone()], &params, true) })),
                    Need::Query { id, .. } => (id, json!({ "rows": [] })),
                };
                answers.insert(id, serde_json::from_value(answer).unwrap());
            }
        }
        panic!("the analysis never settled")
    }

    /// Each parameter's type, the prepare describing every `?` with `code` as MySQL 8.4 does for a context (8 an integer one, 16 a BIT one).
    fn param_types(sql: &str, code: u32) -> Vec<(String, String)> {
        let tables = [
            table("t", &[("id", "int"), ("big", "bigint unsigned"), ("flag", "tinyint(1)"), ("small", "tinyint"), ("bit1", "bit(1)"), ("bits", "bit(8)"), ("hidden", "bigint")]).column("hidden", json!({ "extra": "INVISIBLE" })),
            table("u", &[("id", "bigint"), ("big", "int")]),
        ];
        let mut answers: HashMap<String, Answer> = HashMap::new();
        for _ in 0..8 {
            let host = Host::new(&answers);
            if let Some(analysis) = crate::mysql::analyze_text(sql, &host) {
                assert!(analysis.diagnostics.is_empty(), "{sql}: {:?}", analysis.diagnostics);
                return analysis.params.iter().map(|p| (p.name.clone(), p.ty.short())).collect();
            }
            for need in host.needs() {
                let (id, answer) = match need {
                    Need::Describe { id, sql: text } => {
                        let params: Vec<_> = text.matches('?').map(|_| json!({ "type": code, "flags": 0, "charset": 63 })).collect();
                        (id, json!({ "mysql": { "columns": [], "params": params } }))
                    }
                    Need::Query { id, sql, params, .. } if sql == TABLE_QUERY => (id, json!({ "rows": catalog(&tables, &params, false) })),
                    // The server's default mode, under which the engine reads `NOT` as the server does.
                    Need::Query { id, sql, .. } if sql == "select @@session.sql_mode" => (id, json!({ "rows": [["ONLY_FULL_GROUP_BY,STRICT_TRANS_TABLES,NO_ENGINE_SUBSTITUTION"]] })),
                    Need::Query { id, .. } => (id, json!({ "rows": [] })),
                };
                answers.insert(id, serde_json::from_value(answer).unwrap());
            }
        }
        panic!("the analysis never settled")
    }

    /// Each parameter of `sql` with the key it takes, over `authors (id)`, `posts (id, writer →
    /// authors, note)` and `drafts (id, hidden INVISIBLE, writer → authors)`, every column an INT.
    fn param_ids(sql: &str) -> Vec<(String, Option<String>)> {
        keyed(sql, false).into_iter().map(|(name, key, _)| (name, key)).collect()
    }

    /// [`param_ids`] with each parameter's type, the keys absent where `hidden`.
    fn keyed(sql: &str, hidden: bool) -> Vec<(String, Option<String>, String)> {
        let keyed = |name: &str, columns: &[(&str, &str)]| if hidden { table(name, columns) } else { table(name, columns).key("PRIMARY", "id") };
        let written = |table: Document| if hidden { table } else { table.references("writer", ("authors", "id", "int")) };
        let tables = [
            keyed("authors", &[("id", "int")]),
            written(keyed("posts", &[("id", "int"), ("writer", "int"), ("note", "int")])),
            written(keyed("drafts", &[("id", "int"), ("hidden", "int"), ("writer", "int")])).column("hidden", json!({ "extra": "INVISIBLE" })),
        ];
        let mut answers: HashMap<String, Answer> = HashMap::new();
        for _ in 0..8 {
            let host = Host::new(&answers);
            if let Some(analysis) = crate::mysql::analyze_text(sql, &host) {
                assert!(analysis.diagnostics.is_empty(), "{sql}: {:?}", analysis.diagnostics);
                return analysis.params.iter().map(|p| (p.name.clone(), p.identity.clone(), p.ty.short())).collect();
            }
            for need in host.needs() {
                let (id, answer) = match need {
                    Need::Describe { id, sql: text } => {
                        let params: Vec<_> = text.matches('?').map(|_| json!({ "type": 8, "flags": 0, "charset": 63 })).collect();
                        (id, json!({ "mysql": { "columns": [], "params": params } }))
                    }
                    Need::Query { id, sql, params, .. } if sql == TABLE_QUERY => (id, json!({ "rows": catalog(&tables, &params, false) })),
                    Need::Query { id, sql, .. } if sql == "select @@session.sql_mode" => (id, json!({ "rows": [["ONLY_FULL_GROUP_BY,STRICT_TRANS_TABLES,NO_ENGINE_SUBSTITUTION"]] })),
                    Need::Query { id, .. } => (id, json!({ "rows": [] })),
                };
                answers.insert(id, serde_json::from_value(answer).unwrap());
            }
        }
        panic!("the analysis never settled")
    }

    #[test]
    fn a_parameter_takes_a_key_where_its_every_use_is_a_bare_write_or_equality_of_the_keys_column() {
        let author = Some("authors.id".to_string());
        let post = Some("posts.id".to_string());
        let p = |name: &str, key: &Option<String>| (name.to_string(), key.clone());
        // Equality either way round, a null-safe one, an IN list, under parentheses, OR and AND,
        // and each negated.
        assert_eq!(param_ids("select id from posts where :a = writer and (id = ((:p)) or id <=> :q) and id in (:r, :s)"), [p("a", &author), p("p", &post), p("q", &post), p("r", &post), p("s", &post)]);
        assert_eq!(param_ids("select id from posts where writer <> :a and id not in (:p, :q) and not (id = :r)"), [p("a", &author), p("p", &post), p("q", &post), p("r", &post)]);
        // Written whole: VALUES by name and by place, past an INVISIBLE column, SET, and ON DUPLICATE KEY UPDATE.
        assert_eq!(param_ids("insert into posts (writer, id) values (:a, :p)"), [p("a", &author), p("p", &post)]);
        assert_eq!(param_ids("insert into drafts (id, writer) select id, writer from posts where id = :p and writer = :a and note = :x"), [p("p", &post), p("a", &author), p("x", &None)]);
        assert_eq!(param_ids("insert into drafts values (:d, :a)"), [p("d", &Some("drafts.id".into())), p("a", &author)]);
        assert_eq!(param_ids("insert into posts set id = :p on duplicate key update writer = :a"), [p("p", &post), p("a", &author)]);
        assert_eq!(param_ids("update posts set writer = :a where id = :p"), [p("a", &author), p("p", &post)]);
        assert_eq!(param_ids("delete from posts using authors as posts where posts.id = :a"), [p("a", &author)]);
        assert_eq!(param_ids("update posts p join other.authors P on P.id = p.writer set P.id = :a"), [p("a", &None)]);
        assert_eq!(param_ids("select p.id from posts p join (authors P join drafts d on d.writer = P.id) on p.writer = P.id where P.id = :x"), [p("x", &None)]);
        assert_eq!(param_ids("update posts p join other.authors a on a.id = p.writer set p.id = :p"), [p("p", &post)]);
        // A bare name over a join is the one table's that has it, not one a USING merges nor two have.
        assert_eq!(param_ids("select p.id from posts p join authors a on a.id = p.writer where writer = :a"), [p("a", &author)]);
        assert_eq!(param_ids("select p.writer from posts p join authors a using (id) where writer = :a and id = :x"), [p("a", &author), p("x", &None)]);
        assert_eq!(param_ids("select p.writer from posts p natural join authors a where writer = :x"), [p("x", &None)]);
        // In a joined write it stays plain, whatever else the statement compares.
        for rest in ["", " and a.id <> 1"] {
            assert_eq!(param_ids(&format!("update posts p join authors a on a.id = p.writer set p.note = 'x' where writer = :x{rest}")), [p("x", &None)]);
        }
        assert_eq!(param_ids("update posts p join authors a on a.id = p.writer set p.note = 'x' where writer = :x and a.id <> :a"), [p("x", &None), p("a", &author)]);
        // A derived table's name is the item's that is written with it, else its one star's.
        assert_eq!(param_ids("select d.id from (select p.*, row_number() over (order by p.id) as rn from posts p) d where d.id = :p"), [p("p", &post)]);
        assert_eq!(param_ids("select d.id from (select p.*, p.writer as id from posts p) d where d.id = :a"), [p("a", &author)]);
        assert_eq!(param_ids("select d.id from (select p.*, a.* from posts p join authors a on a.id = p.writer) d where d.id = :x"), [p("x", &None)]);
        // A set operation's column is a key where every arm's is that key, and each place counts once.
        assert_eq!(param_ids("select d.writer from (select writer from posts union all select writer from drafts) d where d.writer = :a"), [p("a", &author)]);
        assert_eq!(param_ids("select d.writer from (select writer from posts union all select id from posts) d where d.writer = :x"), [p("x", &None)]);
        assert_eq!(param_ids("select d.writer from (select writer from posts union all select writer from drafts) d where d.writer = :x or d.writer + 1 = :x"), [p("x", &None)]);
        // A set operation's sides and a column list pair columns by their place, whatever their
        // names: a later side, and a query under a column list, may name two alike.
        let both = "from posts p join authors a on a.id = p.writer";
        let two = [p("x", &post), p("y", &author)];
        for arm in ["p.id, a.id", "p.id, a.id as writer", "p.*, a.id from (select id from posts) p join authors a on true union all select p.id, a.id"] {
            assert_eq!(param_ids(&format!("select d.y from (select {arm} {both}) as d(x, y) where d.x = :x and d.y = :y")), two, "{arm}");
            assert_eq!(param_ids(&format!("with d(x, y) as (select {arm} {both}) select d.y from d where d.x = :x and d.y = :y")), two, "{arm}");
            assert_eq!(param_ids(&format!("select d.y from (select id as x, writer as y from posts union all select {arm} {both}) d where d.x = :x and d.y = :y")), two, "{arm}");
            assert_eq!(param_ids(&format!("select d.y from (select writer as x, id as y from posts union all select {arm} {both}) d where d.x = :x and d.y = :y")), [p("x", &None), p("y", &None)], "{arm}");
        }
        // A table's star is not counted here, so no place beside it is told, and a recursive query's own is unread.
        assert_eq!(param_ids(&format!("select d.y from (select p.*, a.id {both}) as d(i, w, n, y) where d.y = :y and d.w = :w")), [p("y", &None), p("w", &None)]);
        assert_eq!(param_ids("with recursive d(x) as (select id from posts union all select d.x from d) select x from d where d.x = :x"), [p("x", &None)]);
        // One name used twice for one key takes it; for two keys, or once elsewhere, it is plain.
        assert_eq!(param_ids("select id from posts where id = :p or id = :p"), [p("p", &post)]);
        assert_eq!(param_ids("select id from posts where id = :x or writer = :x"), [p("x", &None)]);
        assert_eq!(param_ids("select id from posts where id = :x and note = :x"), [p("x", &None)]);
        assert_eq!(param_ids("select id from posts where id = :x limit :x"), [p("x", &None)]);
        // No other comparison, and no cast or expression of the parameter or the column.
        for sql in [
            "select id from posts where id < :x", "select id from posts where not (id > :x)", "select id from posts where id between :x and 1",
            "select id from posts where id = cast(:x as signed)",
            "select id from posts where id = :x + 0", "select id from posts where id + 0 = :x", "select id from posts where :x in (id, writer)",
            "insert into posts (id) values (coalesce(:x, 1))", "select id from posts where note = :x",
        ] {
            assert_eq!(param_ids(sql), [p("x", &None)], "{sql}");
        }
    }

    #[test]
    fn without_its_keys_a_parameter_keeps_its_type_but_takes_no_key() {
        for sql in ["select id from posts where :a = writer and id in (:p, :q)", "insert into drafts values (:d, :a)", "update posts set writer = :a where id = :p"] {
            let (answered, hidden) = (keyed(sql, false), keyed(sql, true));
            assert!(answered.iter().all(|(_, key, _)| key.is_some()), "{sql}: {answered:?}");
            let plain: Vec<_> = answered.into_iter().map(|(name, _, ty)| (name, None, ty)).collect();
            assert_eq!(hidden, plain, "{sql}");
        }
    }

    #[test]
    fn a_parameter_written_to_or_compared_with_a_column_takes_the_values_its_rows_return() {
        let p = |name: &str, ty: &str| (name.to_string(), ty.to_string());
        // A BIGINT column's rows are BigInts, a TINYINT(1)'s and a BIT(1)'s truth values, a wider BIT's bytes.
        assert_eq!(param_types("select id from t where big = :b and flag = :f and id = :i and small = :s", 8), [p("b", "bigint"), p("f", "tinyint(1)"), p("i", "int"), p("s", "tinyint")]);
        assert_eq!(param_types("select id from t where bit1 = :one and bits = :eight", 16), [p("one", "bit(boolean[1])"), p("eight", "bit(boolean[8])")]);
        // Either side of a comparison, IN, BETWEEN, under NOT and OR, and a qualified column of a join.
        assert_eq!(param_types("select t.id from t join u on u.id = t.id where :b < t.big or not (u.id in (:x, :y)) and t.big between :lo and :hi", 8), [p("b", "bigint"), p("x", "bigint"), p("y", "bigint"), p("lo", "bigint"), p("hi", "bigint")]);
        // A bare column of a join is ambiguous, and a column whose two uses disagree keeps the prepare's type.
        assert_eq!(param_types("select t.id from t join u on u.id = t.id where big = :b", 8), [p("b", "bigint")]);
        assert_eq!(param_types("select t.id from t, u where t.big = :b and u.big = :b2 and t.id = :c and u.id = :c2", 8), [p("b", "bigint"), p("b2", "int"), p("c", "int"), p("c2", "bigint")]);
        // Written whole: VALUES by name and by place (the INVISIBLE column is no place), and an UPDATE's SET and WHERE.
        assert_eq!(param_types("insert into t (big, flag) values (:b, :f)", 8), [p("b", "bigint"), p("f", "tinyint(1)")]);
        assert_eq!(param_types("insert into t values (:i, :b, :f, :s, :one, :eight)", 8), [p("i", "int"), p("b", "bigint"), p("f", "tinyint(1)"), p("s", "tinyint"), p("one", "bit(boolean[1])"), p("eight", "bit(boolean[8])")]);
        assert_eq!(param_types("update t set flag = :f where big = :b", 8), [p("f", "tinyint(1)"), p("b", "bigint")]);
        assert_eq!(param_types("delete from t where big = :b", 8), [p("b", "bigint")]);
        // The query that feeds an INSERT is read as any other: its WHERE, its joins' ON clauses and its WITH queries.
        assert_eq!(param_types("insert into u (id, big) select id, big from t where big = :b and small in (:x, :y)", 8), [p("b", "bigint"), p("x", "tinyint"), p("y", "tinyint")]);
        assert_eq!(param_types("replace into u (id) with s as (select id from t where flag = :f) select t.id from t join s on s.id = t.id and t.id > :i", 8), [p("f", "tinyint(1)"), p("i", "int")]);
        // A bare name over a join is the one table's that has it, and a parameter the SELECT writes is its column's, WITH or none.
        assert_eq!(param_types("insert into u (id, big) select t.id, :w from t join u on u.id = t.id where flag = :f", 8), [p("w", "int"), p("f", "tinyint(1)")]);
        assert_eq!(param_types("insert into t (id, small) with s as (select id from u) select id, :s from s", 8), [p("s", "tinyint")]);
        // An expression of the column is not the column: `big + 1` is the prepare's, a BIGINT.
        assert_eq!(param_types("select id from t where big + 1 = :b limit :n", 8), [p("b", "bigint"), p("n", "bigint")]);
        // A HAVING reads a bare name as the select list's alias first, and an alias of anything but
        // the column itself is no column.
        assert_eq!(param_types("select count(*) as big from t having big = :b", 8), [p("b", "bigint")]);
        assert_eq!(param_types("select id as Flag from t having flag = :f", 8), [p("f", "bigint")]);
        assert_eq!(param_types("select big from t having big = :b", 8), [p("b", "bigint")]);
        assert_eq!(param_types("select t.big as big from t having big = :b", 8), [p("b", "bigint")]);
        assert_eq!(param_types("select count(*) as big from t where big = :w having big > :h", 8), [p("w", "bigint"), p("h", "bigint")]);
    }

    /// The tables `sql` reads and writes, as [`super::tables`] names them.
    fn tables(sql: &str) -> (Vec<String>, Vec<String>) {
        let statement = crate::mysql::parse_default(sql).unwrap().pop().unwrap();
        let mut t = super::tables(&statement);
        t.read.sort();
        t.read.dedup();
        (t.read, t.write)
    }

    #[test]
    fn the_facts_are_read_for_every_table_the_statement_names_and_no_with_query() {
        let names = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(tables("select u.id, (select count(*) from posts p where p.user_id = u.id) from `users` u where exists (select 1 from tags t where t.id = u.id)"), (names(&["posts", "tags", "users"]), vec![]));
        // A WITH query is no table, even one named like a table; a derived table's are read.
        assert_eq!(tables("with users as (select id from accounts) select id from users join (select user_id from posts) p on p.user_id = users.id"), (names(&["accounts", "posts"]), vec![]));
        // A WITH query named in another case is the table of that name where the server keeps case,
        // and counts as read.
        assert_eq!(tables("with users as (select id from accounts) select id from Users"), (names(&["Users", "accounts"]), vec![]));
        // What an INSERT, an UPDATE and a DELETE write, and the tables they read.
        assert_eq!(tables("insert into audit (user_id) select id from users"), (names(&["users"]), names(&["audit"])));
        assert_eq!(tables("update users set name = (select max(title) from posts) where id = 1"), (names(&["posts", "users"]), names(&["users"])));
        assert_eq!(tables("delete from users where id in (select user_id from bans)"), (names(&["bans", "users"]), names(&["users"])));
        // A table of another schema is left out: the facts are read from the current one.
        assert_eq!(tables("select id from other.users"), (vec![], vec![]));
        // `TABLE t` reads its table, or the WITH query of its name, wherever it stands.
        assert_eq!(tables("select d.id from (table `users`) d union table posts"), (names(&["posts", "users"]), vec![]));
        assert_eq!(tables("with users as (select id from accounts) table users"), (names(&["accounts"]), vec![]));
        assert_eq!(tables("select d.id from (table `a``b`) d"), (names(&["a`b"]), vec![]));
        let statement = crate::mysql::parse_default("select d.id from (table other.users) d").unwrap().pop().unwrap();
        assert_eq!((super::tables(&statement).read, super::reads_by_schema(&statement)), (vec![], true));
        // A multi-table UPDATE or DELETE may write any of its tables; one that names a table of
        // another schema, or joins a derived table, lists nothing it writes.
        assert_eq!(tables("delete u from users u join bans b on b.user_id = u.id").1, names(&["bans", "users"]));
        assert_eq!(tables("delete from users using users join bans on bans.user_id = users.id").1, names(&["bans", "users"]));
        assert_eq!(tables("update users u join posts p on p.user_id = u.id set p.title = u.name").1, names(&["posts", "users"]));
        assert_eq!(tables("update users u join (select 1 as id) d on d.id = u.id set u.name = 'x'").1, Vec::<String>::new());
        assert_eq!(tables("delete u from users u join other.bans b on b.user_id = u.id").1, Vec::<String>::new());
        assert_eq!(tables("delete from users using posts as users where users.id = :p"), (names(&["posts"]), names(&["posts"])));
        assert_eq!(tables("insert into other.audit (user_id) values (1)").1, Vec::<String>::new());
    }

    fn may_be_null(sql: &str) -> Vec<String> {
        nullable(sql).0.into_iter().filter(|(_, n)| *n).map(|(name, _)| name).collect()
    }

    #[test]
    fn a_cast_parameter_is_its_casts_type_and_takes_no_null() {
        // What a `:name::type` cast compiles to: `CAST(? AS SIGNED)`, `CAST(? AS DECIMAL(…))`,
        // `CAST(? AS JSON)`, and on MariaDB `JSON_COMPACT(?)` for `::json`: written whole to a
        // nullable column, the parameter is a value: a cast parameter is its cast's type.
        for sql in [
            "insert into users (name, email, bio) values (:name, CAST(:email AS JSON), JSON_COMPACT(:bio))",
            "insert into users (name, email, bio) values (CAST(:name AS SIGNED), CAST(:email AS DECIMAL(10,2)), CAST(:bio AS UNSIGNED)), (JSON_COMPACT(:n2), cast(:e2 as char), CAST(:b2 AS DATETIME(6)))",
            "update users set email = CAST(:email AS SIGNED), name = JSON_COMPACT(:name), bio = JSON_COMPACT(:bio) where id = CAST(:id AS SIGNED)",
            "insert into users (name, email) values (:name, cast(:email as char)) on duplicate key update bio = CAST(:bio AS JSON), name = CAST(:again AS SIGNED)",
            "insert into users (name, email) select :name, cast(:email as char)",
            "update users set email = json_quote(:e), bio = concat(:b, '') where id = :id",
        ] {
            assert!(may_be_null(sql).is_empty(), "{sql}: {:?}", may_be_null(sql));
        }
    }

    #[test]
    fn a_column_a_not_null_generated_column_is_null_for_takes_no_null() {
        // `g`, `j` and `k` (through `g2`) are NULL wherever `nu`, `ns` and `nw` are; `h` never is.
        assert_eq!(may_be_null("insert into measures (id, nu, nv, ns, nw) values (:id, :u, :v, :s, :w)"), ["v"]);
        assert_eq!(may_be_null("update measures set nu = :u, nv = :v, nw = :w where id = :id"), ["v"]);
    }

    #[test]
    fn a_column_a_later_write_is_null_for_takes_no_null_where_that_writes_column_does() {
        for (sql, nullable) in [
            ("update users set email = :e, name = users.email, bio = :b where id = 1", &["b"][..]),
            ("update users u set u.email = :e, bio = upper(u.email), u.name = bio where id = 1", &[]),
            ("insert into users (id, email, name) values (1, :e, email), (2, :f, 'x')", &["f"]),
            ("insert into users set email = :e, name = concat(email, 'x')", &[]),
            ("insert into users (name, email) values ('x', :e) on duplicate key update bio = :b, name = bio", &["e"]),
            // Written before, written again in between, read through what may be no NULL, or a row
            // of another query's.
            ("update users set name = email, email = :e where id = 1", &["e"]),
            ("update users set email = :e, email = 'x', name = email where id = 1", &["e"]),
            ("update users set email = :e, name = coalesce(email, 'x') where id = 1", &["e"]),
            ("insert into users (email, name) select :e, email from users", &["e"]),
            // Over a join MySQL promises no order, so each parameter is its own column's.
            ("update users u join posts p on p.user_id = u.id set u.email = :e, p.title = u.email", &["e"]),
        ] {
            assert_eq!(may_be_null(sql), nullable, "{sql}");
        }
        let (analysis, _) = analyzed("update users set email = :e::nullable(text), name = email where id = 1");
        assert!(analysis.diagnostics[0].message.contains("written to users.name, which refuses null"), "{:?}", analysis.diagnostics);
    }

    #[test]
    fn a_parameter_is_untyped_where_parameters_are_all_a_min_or_a_max_has() {
        let untyped = |sql: &str| {
            let (analysis, _) = analyzed(sql);
            analysis.diagnostics.iter().map(|d| sql[d.start..d.start + d.length].to_string()).collect::<Vec<_>>()
        };
        for (sql, params) in [
            ("select max(coalesce(:a, :b)) as c from users group by bio", &[":a", ":b"][..]),
            ("select id from users group by id having min(if(bio = :x, (:a), ifnull(@v, :b))) > ''", &[":a", ":b"]),
            ("select (select json_object('m', max(case when id > 1 then :a else greatest(:b, :c) end)) from posts) as c", &[":a", ":b", ":c"]),
            ("select max(nullif(:a, any_value(:b))) over () as c from users", &[":a", ":b"]),
            // A parameter alone, one cast or beside any other value, and one no MIN or MAX reads.
            ("select max(:a) as c, min((:b)) as d from users", &[]),
            ("select max(coalesce(cast(:a as char), :b)) as c from users", &[]),
            ("select max(coalesce(:a, :b, bio)) as c, min(if(bio = :x, :y, 'n')) as d from users", &[]),
            ("select coalesce(:a, :b) as c, max(concat(:d, :e)) as f, group_concat(ifnull(:g, :h)) as i from users", &[]),
        ] {
            assert_eq!(untyped(sql), params, "{sql}");
        }
    }

    /// Each CHECK as MySQL 8.0.46, 8.4.11 and 9.7.2 print it alike in `information_schema`: a string's
    /// quotes behind a backslash, one it holds behind two more, and the UTF-8 of any text as characters.
    #[test]
    fn a_check_refuses_null_whatever_text_it_reads_beside_the_column() {
        for clause in [
            r"(`v` is not null)",
            r"((`v` <> _utf8mb4\'\') and (`v` is not null))",
            r"((`v` <> _latin1\'x\') and (`v` is not null))",
            r"((`v` <> _utf8mb4\'it\\\'s\') and (`v` is not null))",
            r#"((`v` <> _utf8mb4\'say "hi"\') and (`v` is not null))"#,
            r"((`v` <> _utf8mb4\'a\\\\b\') and (`v` is not null))",
            r"((`v` <> _utf8mb4\'end\\\\\') and (`v` is not null))",
            r"((`v` in (_utf8mb4\'a\',_utf8mb4\'it\\\'s\')) and (`v` is not null))",
            r"((not((`v` like _utf8mb4\'%\\\\_%\'))) and (`v` is not null))",
            "((`v` <> _utf8mb4\\'caf\u{c3}\u{a9}\\') and (`v` is not null))",
            "((`v` <> _utf8mb4\\'\u{f0}\u{9f}\u{98}\u{80}\\') and (`v` is not null))",
        ] {
            assert_eq!(super::refuses_null(clause), ["v"], "{clause}");
        }
        // One that passes for a null, by its OR or with no test of it, refuses none.
        for clause in [r"((`v` <> _utf8mb4\'\') or (`v` is not null))", r"(`v` <> _utf8mb4\'is not null\')"] {
            assert!(super::refuses_null(clause).is_empty(), "{clause}");
        }
        assert_eq!(super::refuses_null("(`pr\u{c3}\u{a9}nom` is not null)"), ["prénom"]);
        assert_eq!(may_be_null("insert into accounts (id, email, nick, note) values (:id, :email, :nick, :note)"), ["note"]);
    }

    #[test]
    fn a_null_test_or_a_null_safe_comparison_lets_no_null_through() {
        for sql in [
            "select id from users where isnull(:k) and :a <=> email and :b is not null and :c is null",
            "select id from users where cast(:p as char) is null",
            "delete from users where :email is null",
            "with input as (select :q as q) select id from users, input where input.q is null or users.name = input.q",
            "update users set email = coalesce(JSON_COMPACT(:e), email) where JSON_COMPACT(:j) is null",
        ] {
            assert!(may_be_null(sql).iter().all(|p| p == "e"), "{sql}: {:?}", may_be_null(sql));
        }
    }

    #[test]
    fn a_parameter_cast_to_nullable_may_be_null_and_a_coalesced_one_may_not() {
        assert_eq!(may_be_null("select id from users where id = coalesce(:id::nullable(int), id) and name = coalesce(:n, name) and ifnull(:m, 1) = 1"), ["id"]);
        // Through a WITH query, which selects the parameter once and tests it for null.
        assert_eq!(may_be_null("with input as (select :q::nullable(text) as q) select id from users, input where input.q is null or users.name = input.q"), ["q"]);
        assert!(may_be_null("with input as (select :q::text as q) select id from users, input where input.q is null or users.name = input.q").is_empty());
        // Written whole to a column that holds NULL, and as typed JSON.
        assert_eq!(may_be_null("update users set email = :e::nullable(text), bio = :b::nullable(json('{\"type\": \"object\"}')) where id = :id"), ["e", "b"]);
    }

    #[test]
    fn each_placeholder_stands_where_the_parser_counts_it() {
        use crate::dialect::Dialect;
        use crate::lex::{self, Target};
        // Lines and characters from 1, a character past ASCII one, as counted from the text's start.
        let counted = |sql: &str, at: usize| {
            let before = &sql[..at];
            (before.matches('\n').count() as u64 + 1, before.rsplit('\n').next().map_or(0, |l| l.chars().count()) as u64 + 1)
        };
        for sql in ["select :a, :b", "select :a,\n  :b, 'é\n:x' as \"ü\"\r\n, :a\n\n:c", "select 'αβγ', :a -- :z\n, :b /* \n */ :c", "\n\n:a"] {
            let rewritten = lex::rewrite(sql, &lex::lex(sql, Dialect::Mysql).unwrap(), Target::Question);
            let expected: Vec<(u64, u64)> = rewritten.spans.iter().map(|&(_, _, start, _)| counted(&rewritten.sql, start)).collect();
            assert_eq!(super::line_columns(&rewritten), expected, "{sql}");
        }
    }
}
