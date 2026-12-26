//! Which query an aggregate call in a subquery belongs to.
//!
//! An aggregate belongs to the innermost query one of the columns it reads comes from, in its
//! arguments, its ORDER BY and its FILTER; one that reads no column is the query's it stands in.
//! So `count(u.id)` in a subquery over `posts` is the aggregate of the query around it that reads
//! `users u`: the subquery itself aggregates nothing, returns a row per row of `posts`, and as a
//! scalar subquery is NULL where `posts` holds no row. A rule that takes a subquery for one row
//! because its select list aggregates asks [`Level::owns`] first.
//!
//! A qualified column says where it comes from. A bare one (`count(name)`) comes from the
//! innermost query whose FROM has a column of that name, so the answer needs the columns of the
//! subquery's own FROM items: a table's from the catalog ([`Columns`]), a derived table's, a WITH
//! query's and a join's from the statement. A proof needs the name found there for certain, and
//! everything else is the weaker answer: a FROM item whose columns are not known (a function that
//! returns a row type, a relation the catalog did not report, a column the statement does not
//! name), a system column, a bare name for a FROM item's whole row where the caller does not
//! know every FROM around the subquery, and a call that holds a subquery of its own are all read
//! as possibly the outer query's. A bare name is a column of any FROM in scope before it is an
//! item's whole row, so `jsonb_agg(p)` is the subquery's own only where no FROM, its own or one
//! around it, shows a column `p` ([`Level::within`]).
//!
//! The same columns answer the opposite question for `to_jsonb(u)`: a bare name is a column
//! before it is a FROM item, so `u` is the item's whole row only where no FROM in scope shows a
//! column `u`, for certain ([`Level::lacks`]).

use crate::jsonshape::{as_select, last_string};
use syntax::postgres::protobuf::{self, node::Node as NodeEnum, Node, SelectStmt};
use serde_json::Value;
use reylo_engine_core::kept::kept;
use std::collections::HashMap;

/// The columns of the relations a statement names, in order, by the name the statement writes
/// (`posts`, `app.posts`): the first two columns of [`crate::cardinality::COLUMNS_QUERY`]'s rows,
/// and the third, each column's type (a domain's by its base type), where the host gave it. A
/// relation that is missing is one whose columns are not known. Then the CHECKs of the seventh,
/// which every row a scan of the relation reads passed ([`crate::implied`]): those that test a column
/// for NULL, and those that list a column's values. Last, the labels of each enum a column is of, by its
/// type ([`Columns::with_labels`]).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Columns(HashMap<String, Vec<String>>, HashMap<String, Vec<Option<u32>>>, HashMap<String, Vec<String>>, HashMap<String, Vec<String>>, HashMap<u32, Vec<String>>);

impl Columns {
    pub fn from_rows(rows: &[Vec<Value>]) -> Columns {
        let named = |row: &Vec<Value>| Some((crate::host::as_str(row.first()?)?.to_string(), crate::host::as_strings(row.get(1)?)?));
        let typed = |row: &Vec<Value>| {
            let types: Vec<Option<u32>> = row.get(2)?.as_array()?.iter().map(crate::host::as_u32).collect();
            Some((crate::host::as_str(row.first()?)?.to_string(), types))
        };
        let checked = |row: &Vec<Value>, test: &dyn Fn(&str) -> bool| {
            let checks: Vec<String> = crate::host::as_strings(row.get(6)?)?.into_iter().filter(|check| test(check)).collect();
            (!checks.is_empty()).then_some((crate::host::as_str(row.first()?)?.to_string(), checks))
        };
        Columns(rows.iter().filter_map(named).collect(), rows.iter().filter_map(typed).collect(), rows.iter().filter_map(|row| checked(row, &|check| check.contains(" NULL"))).collect(), rows.iter().filter_map(|row| checked(row, &|check| check.split(" = ").skip(1).any(|value| value.starts_with("ANY (") || value.starts_with(|c: char| c == '\'' || c.is_ascii_digit())))).collect(), HashMap::new())
    }

    /// These, with the labels `labels` gives for each type a column is of that is an enum.
    pub(crate) fn with_labels(mut self, labels: impl Fn(u32) -> Option<Vec<String>>) -> Columns {
        let types: std::collections::HashSet<u32> = self.1.values().flatten().flatten().copied().filter(|ty| *ty >= crate::implied::FIRST_USER_OID).collect();
        self.4 = types.into_iter().filter_map(|ty| Some((ty, labels(ty)?))).collect();
        self
    }

    /// The labels of the enum a column of this type holds one of.
    pub(crate) fn labels(&self, ty: u32) -> Option<&[String]> {
        self.4.get(&ty).map(Vec::as_slice)
    }

    /// Whether a CHECK of a relation may hold a column to a value.
    pub(crate) fn checked(&self) -> bool {
        !self.2.is_empty()
    }

    /// The CHECKs of `relation` that test a column for NULL, which every row a scan of it reads passed,
    /// as the server prints them.
    pub(crate) fn checks(&self, relation: &str) -> &[String] {
        self.2.get(relation).map_or(&[], Vec::as_slice)
    }

    /// Whether a CHECK of a relation, or the enum it is of, may list a column's values.
    pub(crate) fn lists(&self) -> bool {
        !self.3.is_empty() || !self.4.is_empty()
    }

    /// The CHECKs of `relation` that list a column's values.
    pub(crate) fn listing(&self, relation: &str) -> &[String] {
        self.3.get(relation).map_or(&[], Vec::as_slice)
    }

    /// The columns of the relations of `other` this holds none of.
    pub(crate) fn merge(&mut self, other: Columns) {
        for (relation, names) in other.0 {
            if let std::collections::hash_map::Entry::Vacant(entry) = self.0.entry(relation) {
                let relation = entry.key().clone();
                self.1.extend(other.1.get(&relation).map(|types| (relation.clone(), types.clone())));
                self.2.extend(other.2.get(&relation).map(|checks| (relation.clone(), checks.clone())));
                self.3.extend(other.3.get(&relation).map(|checks| (relation.clone(), checks.clone())));
                entry.insert(names);
            }
        }
    }

    pub fn insert(&mut self, relation: impl Into<String>, columns: Vec<String>) {
        self.0.insert(relation.into(), columns);
    }

    pub(crate) fn of(&self, relation: &str) -> Option<&Vec<String>> {
        self.0.get(relation)
    }

    /// The type of a relation's column, where the host gave it.
    pub(crate) fn type_of(&self, relation: &str, column: &str) -> Option<u32> {
        let position = self.0.get(relation)?.iter().position(|c| c == column)?;
        self.type_at(relation, position)
    }

    pub(crate) fn type_at(&self, relation: &str, position: usize) -> Option<u32> {
        self.1.get(relation)?.get(position).copied().flatten()
    }
}

impl<R: Into<String>, C: Into<String>> FromIterator<(R, Vec<C>)> for Columns {
    fn from_iter<I: IntoIterator<Item = (R, Vec<C>)>>(iter: I) -> Self {
        Columns(iter.into_iter().map(|(r, c)| (r.into(), c.into_iter().map(Into::into).collect())).collect(), HashMap::new(), HashMap::new(), HashMap::new(), HashMap::new())
    }
}

/// Whether a statement holds a scalar or array subquery, where the walk asks whose an
/// aggregate is or whether the column it collects is an array.
pub fn needed(sql: &str) -> bool {
    *kept("levels::needed", sql, || crate::stack::run(|| needed_here(sql)))
}

fn needed_here(sql: &str) -> bool {
    fn walk(v: &Value) -> bool {
        match v {
            Value::Object(map) => map.iter().any(|(key, child)| key == "JsonArrayQueryConstructor" || (key == "SubLink" && child.get("sub_link_type").and_then(Value::as_i64).is_some_and(|t| t == protobuf::SubLinkType::ExprSublink as i64 || t == protobuf::SubLinkType::ArraySublink as i64)) || walk(child)),
            Value::Array(items) => items.iter().any(walk),
            _ => false,
        }
    }
    crate::stack::view(sql).is_ok_and(|parsed| parsed.json().is_ok_and(walk))
}

/// The columns a FROM item or a query shows. A name that is `None` is a column whose name is not
/// known, so a list that holds one may have a column of any name; `exact` says the list is the
/// item's columns in their order, which renaming the first of them by an alias's column list
/// needs.
#[derive(Debug, Clone, PartialEq)]
struct Shown {
    names: Vec<Option<String>>,
    exact: bool,
}

impl Shown {
    /// Nothing known: a column of any name.
    fn unknown() -> Shown {
        Shown { names: vec![None], exact: false }
    }

    fn has(&self, column: &str) -> bool {
        self.names.iter().any(|n| n.as_deref() == Some(column))
    }

    /// The columns under an alias's column list (`posts p (a, b)`), which renames the first ones.
    fn renamed(self, alias: Option<&protobuf::Alias>) -> Shown {
        let Some(alias) = alias.filter(|a| !a.colnames.is_empty()) else { return self };
        let given: Vec<Option<String>> = alias.colnames.iter().map(|n| last_string(std::slice::from_ref(n))).collect();
        if self.exact && given.len() <= self.names.len() {
            let rest = self.names[given.len()..].to_vec();
            Shown { names: given.into_iter().chain(rest).collect(), exact: true }
        } else {
            Shown { names: given.into_iter().chain([None]).collect(), exact: false }
        }
    }
}

/// The WITH queries in scope where a query stands, the innermost last, each with what it shows.
#[derive(Debug, Clone, Default)]
pub struct Withs(Vec<(String, Shown)>);

impl Withs {
    /// The scope inside a query that has this WITH clause.
    pub fn with(&self, clause: Option<&protobuf::WithClause>, columns: &Columns) -> Withs {
        let mut out = self.clone();
        let Some(clause) = clause else { return out };
        let ctes: Vec<&protobuf::CommonTableExpr> = clause.ctes.iter().filter_map(|c| match c.node.as_ref() {
            Some(NodeEnum::CommonTableExpr(c)) => Some(c.as_ref()),
            _ => None,
        }).collect();
        // A recursive WITH query may read itself and the ones after it, and none of those names
        // is a table's while its own columns are being read.
        let first = out.0.len();
        if clause.recursive {
            out.0.extend(ctes.iter().map(|c| (c.ctename.clone(), Shown::unknown())));
        }
        for (i, cte) in ctes.iter().enumerate() {
            // A write's RETURNING is not read, and SEARCH and CYCLE add columns of their own.
            let shown = match cte.ctequery.as_deref().and_then(as_select) {
                Some(select) if cte.search_clause.is_none() && cte.cycle_clause.is_none() => shown_by(select, &out, columns),
                _ => Shown::unknown(),
            };
            // `WITH p (a, b) AS (…)` renames the first columns.
            let alias = protobuf::Alias { aliasname: String::new(), colnames: cte.aliascolnames.clone() };
            let shown = shown.renamed(Some(&alias));
            if clause.recursive {
                out.0[first + i].1 = shown;
            } else {
                out.0.push((cte.ctename.clone(), shown));
            }
        }
        out
    }

    /// The first `count` queries of the scope: what the query after them sees.
    pub(crate) fn first(&self, count: usize) -> Withs {
        Withs(self.0[..count.min(self.0.len())].to_vec())
    }

    /// The scope under WITH queries of these names whose columns are not known.
    pub fn unknown(names: impl IntoIterator<Item = String>) -> Withs {
        Withs(names.into_iter().map(|name| (name, Shown::unknown())).collect())
    }

    fn get(&self, name: &str) -> Option<&Shown> {
        self.0.iter().rev().find(|(n, _)| n == name).map(|(_, shown)| shown)
    }
}

/// One FROM item a column reference can reach: the name that qualifies its columns, where it has
/// one, and the columns it shows.
#[derive(Debug, Clone)]
struct Item {
    name: Option<String>,
    shown: Shown,
    /// The catalog relation under its [`Columns`] key. A column alias changes a
    /// name in `shown`, not its position among the relation's live columns.
    relation: Option<String>,
    /// Whether the item's whole row is of no type the catalog has, so it describes as `record`: a
    /// derived table's, a WITH query's, a function's whose columns the statement defines, a
    /// join's under an alias.
    anonymous: bool,
}

/// The FROM of one query.
#[derive(Debug, Clone, Default)]
pub struct Level {
    items: Vec<Item>,
    /// A join with USING or NATURAL, which shows the merged columns first: `*` is then not the
    /// items' columns in their order.
    merged: bool,
    /// The FROMs of every query around this one, where the caller knows them all ([`Level::within`]):
    /// what says a bare name no FROM in scope has a column of is an item's whole row.
    outside: Option<Vec<Level>>,
}

/// The items of a FROM as the statement writes them, in the order [`Level::of`] holds them: a join is
/// its two sides', beside the name its `USING (…) AS` gives, and one under an alias is an item itself.
pub(crate) fn items<'n>(from: &'n [Node], statement: Option<&NodeEnum>) -> Vec<&'n Node> {
    fn each<'n>(item: &'n Node, out: &mut Vec<&'n Node>) {
        match item.node.as_ref() {
            Some(NodeEnum::JoinExpr(j)) if j.alias.is_none() => {
                if j.join_using_alias.is_some() {
                    out.push(item);
                }
                for side in [&j.larg, &j.rarg] {
                    side.as_deref().into_iter().for_each(|side| each(side, out));
                }
            }
            Some(NodeEnum::RangeTableSample(t)) => t.relation.as_deref().into_iter().for_each(|relation| each(relation, out)),
            _ => out.push(item),
        }
    }
    let mut out = Vec::new();
    from.iter().for_each(|item| each(item, &mut out));
    in_order(&mut out, statement);
    out
}

/// Puts the items of a FROM a write's probe reads in the order its `*` shows them: the probe puts the
/// target first for name resolution, but MERGE expands RETURNING * with every source column before the
/// target's.
fn in_order<T>(items: &mut [T], statement: Option<&NodeEnum>) {
    if matches!(statement, Some(NodeEnum::MergeStmt(_))) && items.len() > 1 {
        items.rotate_left(1);
    }
}

impl Level {
    pub fn of(from: &[Node], withs: &Withs, columns: &Columns) -> Level {
        Level::with_joins(from, withs, columns, None, &mut |_, _| {})
    }

    /// Each ON clause sees just its join's two sides, before the join's alias hides them.
    /// A write's leftmost table is its target, never a same-named WITH query.
    /// A MERGE can join it to a source that does read the WITH query.
    pub(crate) fn with_joins(from: &[Node], withs: &Withs, columns: &Columns, statement: Option<&NodeEnum>, on: &mut dyn FnMut(&Level, &Node)) -> Level {
        let mut level = Level::default();
        let writing = !matches!(statement, None | Some(NodeEnum::SelectStmt(_)));
        for (i, item) in from.iter().enumerate() {
            level.read(item, withs, columns, writing && i == 0, on);
        }
        in_order(&mut level.items, statement);
        level
    }

    fn read(&mut self, item: &Node, withs: &Withs, columns: &Columns, target: bool, on: &mut dyn FnMut(&Level, &Node)) {
        match item.node.as_ref() {
            Some(NodeEnum::RangeVar(rv)) => {
                let with = withs.get(&rv.relname).filter(|_| !target && rv.schemaname.is_empty());
                let shown = match with {
                    Some(shown) => shown.clone(),
                    None => {
                        let name = crate::analyze::relation_name(&rv.schemaname, &rv.relname);
                        match columns.of(&name) {
                            Some(names) => Shown { names: names.iter().cloned().map(Some).collect(), exact: true },
                            None => Shown::unknown(),
                        }
                    }
                };
                let relation = with.is_none().then(|| crate::analyze::relation_name(&rv.schemaname, &rv.relname));
                let name = rv.alias.as_ref().map_or_else(|| rv.relname.clone(), |a| a.aliasname.clone());
                self.items.push(Item { name: Some(name), shown: shown.renamed(rv.alias.as_ref()), relation, anonymous: with.is_some() });
            }
            Some(NodeEnum::RangeSubselect(r)) => {
                let shown = match r.subquery.as_deref().and_then(as_select) {
                    Some(select) => shown_by(select, withs, columns),
                    None => Shown::unknown(),
                };
                self.items.push(Item { name: r.alias.as_ref().map(|a| a.aliasname.clone()), shown: shown.renamed(r.alias.as_ref()), relation: None, anonymous: true });
            }
            Some(NodeEnum::RangeFunction(r)) => {
                // `f(…) AS r (k int, v text)` is the columns it defines, and WITH ORDINALITY one
                // more. A column list without types names the first columns of a function that
                // may return more, and with no list the columns are the function's to say.
                let defined: Vec<Option<String>> = r.coldeflist.iter().map(|d| match d.node.as_ref() {
                    Some(NodeEnum::ColumnDef(d)) => Some(d.colname.clone()),
                    _ => None,
                }).collect();
                let shown = if !defined.is_empty() && !r.is_rowsfrom {
                    Shown { names: defined.into_iter().chain(r.ordinality.then(|| Some("ordinality".to_string()))).collect(), exact: true }
                } else {
                    Shown::unknown().renamed(r.alias.as_ref())
                };
                let name = r.alias.as_ref().map(|a| a.aliasname.clone()).or_else(|| crate::infer::function_item_name(r));
                self.items.push(Item { name, shown, relation: None, anonymous: !r.coldeflist.is_empty() });
            }
            Some(NodeEnum::JoinExpr(j)) => {
                let mut inner = Level::default();
                if let Some(left) = j.larg.as_deref() {
                    inner.read(left, withs, columns, target, on);
                }
                if let Some(right) = j.rarg.as_deref() {
                    inner.read(right, withs, columns, false, on);
                }
                if let Some(quals) = j.quals.as_deref() {
                    on(&inner, quals);
                }
                inner.merged |= j.is_natural || !j.using_clause.is_empty();
                match &j.alias {
                    // An alias on the join hides the names of the items under it.
                    Some(alias) => self.items.push(Item { name: Some(alias.aliasname.clone()), shown: inner.all().renamed(Some(alias)), relation: None, anonymous: true }),
                    None => {
                        // `USING (id) AS x` names the merged columns and hides nothing.
                        if let Some(alias) = &j.join_using_alias {
                            let names = j.using_clause.iter().map(|n| last_string(std::slice::from_ref(n))).collect();
                            self.items.push(Item { name: Some(alias.aliasname.clone()), shown: Shown { names, exact: false }, relation: None, anonymous: true });
                        }
                        self.merged |= inner.merged;
                        self.items.extend(inner.items);
                    }
                }
            }
            Some(NodeEnum::RangeTableSample(t)) => {
                if let Some(relation) = t.relation.as_deref() {
                    self.read(relation, withs, columns, target, on);
                }
            }
            // XMLTABLE, JSON_TABLE and whatever else a FROM takes: an item of unknown columns.
            _ => self.items.push(Item { name: None, shown: Shown::unknown(), relation: None, anonymous: false }),
        }
    }

    /// This FROM inside the queries whose FROMs are `outside`, which are all of them.
    pub fn within(mut self, outside: Vec<Level>) -> Level {
        self.outside = Some(outside);
        self
    }

    /// Whether a bare name is the whole row of an item of this FROM, for certain: an item goes by
    /// it, and no FROM in scope, this one or one around it, shows a column of that name, which
    /// Postgres reads a bare name as first.
    fn whole_row(&self, name: &str) -> bool {
        self.items.iter().any(|i| i.name.as_deref() == Some(name)) && self.lacks(name) && self.outside.as_ref().is_some_and(|outside| outside.iter().all(|l| l.lacks(name)))
    }

    /// Whether no item of this FROM shows a column of this name, for certain: every item's
    /// columns are known by name and none is this one. A system column (`ctid`) is one every table
    /// has and no list holds.
    pub fn lacks(&self, column: &str) -> bool {
        const SYSTEM_COLUMNS: &[&str] = &["ctid", "xmin", "xmax", "cmin", "cmax", "tableoid", "oid", "rowid", "_rowid_"];
        !SYSTEM_COLUMNS.contains(&column) && self.items.iter().all(|i| i.shown.names.iter().all(|n| n.as_deref().is_some_and(|n| n != column)))
    }

    /// The type of the column a reference reads in this FROM, from the catalog, where it is a
    /// column of a table here for certain: qualified by the name of one item here, or bare and
    /// shown by one item here and by none of the others, which a bare name reads before any FROM
    /// around this one. `None` for any other expression.
    pub fn column_type(&self, node: &Node, columns: &Columns) -> Option<u32> {
        let Some(NodeEnum::ColumnRef(c)) = node.node.as_ref() else { return None };
        let fields: Vec<&str> = c.fields.iter().map(|f| match f.node.as_ref() {
            Some(NodeEnum::String(s)) => Some(s.sval.as_str()),
            _ => None,
        }).collect::<Option<_>>()?;
        let (column, qualifier) = fields.split_last()?;
        if qualifier.len() > 1 {
            return None;
        }
        let (relation, position) = self.source_of(qualifier, column)?;
        columns.type_at(relation, position)
    }

    /// The base relation and live column position, never a WITH query or derived table.
    pub(crate) fn source_of(&self, qualifier: &[&str], column: &str) -> Option<(&str, usize)> {
        let (item, position) = self.shown_at(qualifier, column)?;
        Some((item.relation.as_deref()?, position))
    }

    /// The item a column reference reads, by its place among [`items`], and which of the columns that
    /// item shows it is.
    pub(crate) fn place_of(&self, qualifier: &[&str], column: &str) -> Option<(usize, usize)> {
        let (item, position) = self.shown_at(qualifier, column)?;
        Some((self.place(item)?, position))
    }

    fn shown_at(&self, qualifier: &[&str], column: &str) -> Option<(&Item, usize)> {
        let item = if qualifier.is_empty() { self.reader(column)? } else { self.qualified(qualifier)? };
        if !item.shown.exact { return None }
        let mut positions = item.shown.names.iter().enumerate().filter(|(_, n)| n.as_deref() == Some(column));
        let (position, _) = positions.next()?;
        positions.next().is_none().then_some((item, position))
    }

    fn place(&self, item: &Item) -> Option<usize> {
        self.items.iter().position(|i| std::ptr::eq(i, item))
    }

    /// The catalog relation the item at `place` among [`items`] is, never a WITH query or derived table.
    pub(crate) fn relation_at(&self, place: usize) -> Option<&str> {
        self.items.get(place)?.relation.as_deref()
    }

    fn qualified(&self, qualifier: &[&str]) -> Option<&Item> {
        let (name, prefix) = qualifier.split_last()?;
        let mut named = self.items.iter().filter(|i| i.name.as_deref() == Some(*name));
        match prefix {
            [] => {
                let item = named.next()?;
                named.next().is_none().then_some(item)
            }
            [schema] | [_, schema] => {
                // After a successful describe an explicit schema.table in FROM
                // wins. Only in its absence can the search-path table be meant.
                let full = crate::analyze::relation_name(schema, name);
                if let Some(item) = named.clone().find(|i| i.relation.as_ref() == Some(&full)) {
                    return Some(item);
                }
                let short = crate::analyze::relation_name("", name);
                named.find(|i| i.relation.as_ref() == Some(&short))
            }
            _ => None,
        }
    }

    /// Each table of this FROM, a view or another relation among them but never a WITH query: the
    /// name no other item goes by, and its [`Columns`] key. None whose columns an alias renames.
    pub(crate) fn tables<'l>(&'l self, columns: &'l Columns) -> impl Iterator<Item = (&'l str, &'l str)> {
        self.items.iter().filter_map(|item| {
            let (name, relation) = (item.name.as_deref()?, item.relation.as_deref()?);
            let own = item.shown.names.iter().map(Option::as_deref).eq(columns.of(relation)?.iter().map(|c| Some(c.as_str())));
            (own && self.qualified(&[name]).is_some()).then_some((name, relation))
        })
    }

    /// Whether `qualifier.column` reads a column of the one item of this FROM that goes by
    /// `qualifier`, for certain. Postgres reads it as the call `column(qualifier)` of a function of
    /// the item's row where the item has no such column, which a function that isn't strict answers
    /// for a NULL row too.
    pub(crate) fn has_column(&self, qualifier: &str, column: &str) -> bool {
        self.qualified(&[qualifier]).is_some_and(|item| item.shown.has(column))
    }

    /// Every column the one item of this FROM that goes by `name` shows, where each is known.
    pub(crate) fn columns_of(&self, name: &str) -> Option<Vec<&str>> {
        self.qualified(&[name])?.shown.names.iter().map(Option::as_deref).collect()
    }

    /// Whether an ON's references still denote the same rows or columns in a larger FROM.
    /// A bare whole-row name, unlike a column, can be shadowed by a sibling's column.
    pub(crate) fn local_reads(&self, expr: &Node) -> bool {
        let Ok(tree) = serde_json::to_value(expr) else { return false };
        let mut reads = Vec::new();
        let mut inner = Vec::new();
        !references(&tree, &mut reads, &mut inner) && inner.is_empty() && reads.iter().all(|fields| match fields.as_slice() {
            [Some(column)] => self.shows(column),
            [Some(item), _] => self.names(item) == Some(true),
            _ => false,
        })
    }

    /// Whether an item of this FROM shows a column of this name, for certain.
    pub fn shows(&self, column: &str) -> bool {
        self.items.iter().any(|i| i.shown.has(column))
    }

    /// Whether an item of this FROM goes by this name and its whole row is of no type the catalog
    /// has ([`Item::anonymous`]).
    pub fn names_anonymous(&self, name: &str) -> bool {
        self.items.iter().any(|i| i.name.as_deref() == Some(name) && i.anonymous)
    }

    /// Whether an item of this FROM goes by this name: `None` where none of the names read is it
    /// and an item's name is not known.
    pub fn names(&self, name: &str) -> Option<bool> {
        if self.items.iter().any(|i| i.name.as_deref() == Some(name)) {
            return Some(true);
        }
        self.items.iter().all(|i| i.name.is_some()).then_some(false)
    }

    /// The columns `*` (no qualifier) or `name.*` shows, in order, each as the name of the item it
    /// is a column of and its own, where every one is known for certain: every item of a `*` goes by
    /// a name and shows its columns' names exactly, and no USING or NATURAL join merges any, which
    /// would put the merged ones first; one item goes by the name of a `name.*`.
    pub fn star(&self, qualifier: Option<&str>) -> Option<Vec<(String, String)>> {
        self.star_fields(qualifier.as_slice())?.into_iter().map(|(item, position)| {
            Some((item.name.clone()?, item.shown.names[position].clone()?))
        }).collect()
    }

    /// The same expansion by base relation, keeping a place for every derived column.
    pub(crate) fn star_sources(&self, qualifier: &[&str]) -> Option<Vec<(Option<&str>, usize)>> {
        Some(self.star_fields(qualifier)?.into_iter().map(|(item, position)| (item.relation.as_deref(), position)).collect())
    }

    /// The same expansion by each column's item, as [`Level::place_of`] gives it.
    pub(crate) fn star_places(&self, qualifier: &[&str]) -> Option<Vec<(usize, usize)>> {
        self.star_fields(qualifier)?.into_iter().map(|(item, position)| Some((self.place(item)?, position))).collect()
    }

    fn star_fields(&self, qualifier: &[&str]) -> Option<Vec<(&Item, usize)>> {
        let items = match qualifier {
            [] if self.merged => return None,
            [] => self.items.as_slice(),
            _ => std::slice::from_ref(self.qualified(qualifier)?),
        };
        let mut out = Vec::new();
        for item in items {
            if !item.shown.exact {
                return None;
            }
            out.extend((0..item.shown.names.len()).map(|position| (item, position)));
        }
        Some(out)
    }

    /// The name of the one item a bare column name reads, for certain: the one that shows a
    /// column of the name where every other one's columns are known and none is it.
    pub fn reader_of(&self, column: &str) -> Option<String> {
        self.reader(column)?.name.clone()
    }

    fn reader(&self, column: &str) -> Option<&Item> {
        let mut showing = self.items.iter().enumerate().filter(|(_, i)| i.shown.has(column));
        let (at, item) = showing.next()?;
        let alone = self.items.iter().enumerate().all(|(i, other)| i == at || other.shown.names.iter().all(|n| n.as_deref().is_some_and(|n| n != column)));
        if showing.next().is_some() || !alone {
            return None;
        }
        Some(item)
    }

    /// Every column of the FROM, as `*` shows them.
    fn all(&self) -> Shown {
        Shown { names: self.items.iter().flat_map(|i| i.shown.names.iter().cloned()).collect(), exact: !self.merged && self.items.iter().all(|i| i.shown.exact) }
    }

    /// Whether the query whose FROM this is, standing inside another, is the one an aggregate
    /// call in its select list belongs to, for certain: the call reads a column of this FROM, a
    /// qualified one by its item's name and a bare one by an item that shows its name, or an
    /// item's whole row by its bare name ([`Level::whole_row`]), or reads no column and holds no
    /// subquery. An aggregate belongs to the innermost query whose column
    /// it reads, so one such read outside a subquery in the call settles it; a subquery's own
    /// reads, which may reach a query around this one, are not read.
    pub fn owns(&self, call: &protobuf::FuncCall) -> bool {
        serde_json::to_value(call).is_ok_and(|call| self.owns_call(&call))
    }

    /// [`Level::owns`] of an aggregate call as its JSON holds it, a function's or SQL/JSON's
    /// ([`aggregate_parts`]).
    pub fn owns_call(&self, call: &Value) -> bool {
        self.owns_reads(&Reads::of(call))
    }

    /// Whether every call in `expr` outside its subqueries is this query's own, as [`Level::owns`]
    /// says of an aggregate: what keeps an aggregate of a query around this one out of a probe
    /// that carries this query's GROUP BY, where it would be read over this query's groups. A
    /// window call is the query's it stands in, and only the calls in it are read.
    pub fn owns_every_call(&self, expr: &Node) -> bool {
        serde_json::to_value(expr).is_ok_and(|tree| self.owns_calls(&tree))
    }

    fn owns_calls(&self, v: &Value) -> bool {
        match v {
            Value::Object(map) => map.iter().all(|(key, child)| {
                if key == "SubLink" {
                    return child.get("testexpr").is_none_or(|test| self.owns_calls(test));
                }
                if key == "JsonArrayQueryConstructor" {
                    return true;
                }
                match windowed(key, child) {
                    Some(window) => (window || self.owns_call(child)) && self.owns_calls(child),
                    None => self.owns_calls(child),
                }
            }),
            Value::Array(items) => items.iter().all(|i| self.owns_calls(i)),
            _ => true,
        }
    }

    /// Whether a call, as its JSON holds it, may read a column of this FROM, which an aggregate
    /// must to be this query's: one qualified by an item's name, a bare one no item lacks for
    /// certain, or an item's whole row, or anything inside a subquery among its arguments, whose
    /// reads the walk does not place. One that reads none of them is a query's inside this one.
    pub fn may_read(&self, call: &Value) -> bool {
        // A field written q.f can only be an aggregate of this query if q can name
        // one of its items. A schema-qualified reference needs more than that test.
        if let Some(fields) = call.get("fields").and_then(Value::as_array) {
            return fields.len() != 2 || fields[0].pointer("/node/String/sval").and_then(Value::as_str).is_none_or(|q| self.names(q) != Some(false));
        }
        let reads = Reads::of(call);
        reads.subquery || reads.direct.iter().chain(&reads.inner).any(|fields| self.may_name(fields))
    }

    /// Whether a column reference, as its fields, may be to this FROM: a bare name no item lacks
    /// for certain or that names an item's whole row, a qualified one whose qualifier an item may
    /// go by, and any longer one.
    pub(crate) fn may_name(&self, fields: &[Option<String>]) -> bool {
        match fields {
            [Some(column)] => !self.lacks(column) || self.items.iter().any(|i| i.name.as_deref() == Some(column.as_str())),
            [Some(item), _] => self.items.iter().any(|i| i.name.as_deref().is_none_or(|n| n == item)),
            _ => true,
        }
    }

    /// Whether a call with these reads is this query's for certain: one it reads directly is, and
    /// with none it is where it holds no subquery and no name inside a `JSON_ARRAY(SELECT …)` may
    /// be to a FROM around this one, which needs those FROMs known ([`Level::within`]).
    fn owns_reads(&self, reads: &Reads) -> bool {
        let read_here = |fields: &Vec<Option<String>>| match fields.as_slice() {
            [Some(column)] => self.items.iter().any(|i| i.shown.has(column)) || self.whole_row(column),
            // `p.title` and `p.*`. A longer form (`app.posts.title`) names a relation by its
            // schema, which an alias here does not answer to.
            [Some(item), _] => self.items.iter().any(|i| i.name.as_deref() == Some(item.as_str())),
            _ => false,
        };
        let inner_stays = || reads.inner.is_empty() || self.outside.as_ref().is_some_and(|around| around.iter().all(|level| reads.inner.iter().all(|fields| !level.may_name(fields))));
        reads.direct.iter().any(read_here) || (reads.direct.is_empty() && !reads.subquery && inner_stays())
    }
}

/// Which of `levels`, outermost first, owns an aggregate call, as its JSON holds it: Postgres gives
/// an aggregate to the innermost query whose columns its arguments read, sublinks included, and
/// to the query it stands in, the innermost here, where it reads none. A bare name is a column of
/// the innermost level that shows one, every level inside it lacking one, and where none has one,
/// the whole row of the innermost item of that name. A qualified name is the
/// innermost level's with an item of that name, or the statement's own where no level has one and
/// every item's name is known (a RETURNING list's `old` and `new`). `None` where a read is placed
/// nowhere for certain, or a subquery among the arguments holds reads the walk does not place and
/// no read makes the call the innermost level's, or a name inside a `JSON_ARRAY(SELECT …)` may be
/// to a level that would own the call instead.
pub fn owner(call: &Value, levels: &[Level]) -> Option<usize> {
    let innermost = levels.len().checked_sub(1)?;
    let Reads { direct: reads, inner, subquery } = Reads::of(call);
    let placed = |fields: &Vec<Option<String>>| -> Option<usize> {
        match fields.as_slice() {
            [Some(item), _] => {
                for (at, level) in levels.iter().enumerate().rev() {
                    if level.items.iter().any(|i| i.name.as_deref() == Some(item.as_str())) {
                        return Some(at);
                    }
                    if level.items.iter().any(|i| i.name.is_none()) {
                        return None;
                    }
                }
                Some(0)
            }
            // A bare name no level has a column of is the whole row of the innermost item of that
            // name.
            [Some(column)] => {
                for (at, level) in levels.iter().enumerate().rev() {
                    if level.shows(column) {
                        return Some(at);
                    }
                    if !level.lacks(column) {
                        return None;
                    }
                }
                levels.iter().rposition(|level| level.names(column) == Some(true))
            }
            _ => None,
        }
    };
    let mut owner = (!subquery && reads.is_empty()).then_some(innermost);
    for fields in &reads {
        let at = placed(fields)?;
        owner = Some(owner.map_or(at, |o| o.max(at)));
    }
    let owner = owner.filter(|&o| !subquery || o == innermost)?;
    // A name inside a `JSON_ARRAY(SELECT …)` is its own query's or one of a query around the call,
    // which reading it would make the owner where it is inside the owner the direct reads found,
    // or where it is the only read.
    let owner_with = |at: usize| if reads.is_empty() { at } else { owner.max(at) };
    inner.iter().all(|fields| levels.iter().enumerate().all(|(at, level)| !level.may_name(fields) || owner_with(at) == owner)).then_some(owner)
}

/// Whether a call, by its key and as its JSON holds it, is a window call (`OVER`), a function's or
/// SQL/JSON's aggregate's: `None` for a node that is no call.
pub(crate) fn windowed(key: &str, call: &Value) -> Option<bool> {
    let over = match key {
        "FuncCall" => call.get("over"),
        "JsonArrayAgg" | "JsonObjectAgg" => call.get("constructor").and_then(|c| c.get("over")),
        _ => return None,
    };
    Some(over.is_some_and(|o| !o.is_null()))
}

/// The parts of an aggregate call, as its JSON holds it, whose columns say which query it belongs
/// to, as Postgres's `check_agg_arguments` reads them: its arguments, ORDER BY and FILTER. A
/// function's call holds them as `args`, `agg_order` and `agg_filter`; SQL/JSON's `JSON_ARRAYAGG`
/// and `JSON_OBJECTAGG` as `arg` and their constructor's `agg_order` and `agg_filter`.
fn aggregate_parts(call: &Value) -> impl Iterator<Item = &Value> {
    let constructor = call.get("constructor");
    // A field aggregate's input includes any subscripts before the field selection.
    ["args", "agg_order", "agg_filter", "arg", "indirection"].into_iter().filter_map(|k| call.get(k)).chain(["agg_order", "agg_filter"].into_iter().filter_map(move |k| constructor?.get(k)))
}

/// The column references in a call's arguments, as their fields with `None` for a `*`: those it
/// makes itself, and those inside a `JSON_ARRAY(SELECT …)`, a query of its own whose names may be
/// its own FROM's or a query's around it; and whether it holds any other subquery, whose
/// references have a scope of their own.
#[derive(Default)]
struct Reads {
    direct: Vec<Vec<Option<String>>>,
    inner: Vec<Vec<Option<String>>>,
    subquery: bool,
}

impl Reads {
    fn of(call: &Value) -> Self {
        let mut reads = Reads::default();
        for part in aggregate_parts(call) {
            reads.subquery |= references(part, &mut reads.direct, &mut reads.inner);
        }
        reads
    }
}

/// The column references in an expression outside any subquery in it, into `out`, each as its
/// fields with `None` for a `*`, and those inside a `JSON_ARRAY(SELECT …)`, into `inner`; and
/// whether it holds any other subquery, whose references have a scope of their own. The
/// expression an `IN` or `ANY` subquery is compared with is outside it.
fn references(v: &Value, out: &mut Vec<Vec<Option<String>>>, inner: &mut Vec<Vec<Option<String>>>) -> bool {
    fn text(v: &Value) -> Option<String> {
        match v {
            Value::Object(map) => map.iter().find_map(|(key, child)| if key == "sval" { child.as_str().map(str::to_string) } else { text(child) }),
            _ => None,
        }
    }
    match v {
        Value::Object(map) => {
            let mut subquery = false;
            for (key, child) in map {
                // A type modifier can look like a column in the raw tree, as "1" in
                // x::"varchar"("1"), but it names a width, never a value from a row.
                if key == "typmods" {
                    continue;
                }
                if key == "SubLink" {
                    if let Some(test) = child.get("testexpr") {
                        references(test, out, inner);
                    }
                    subquery = true;
                    continue;
                }
                if key == "JsonArrayQueryConstructor" {
                    let mut within = Vec::new();
                    subquery |= references(child, &mut within, inner);
                    inner.append(&mut within);
                    continue;
                }
                match child.get("fields").and_then(Value::as_array).filter(|_| key == "ColumnRef") {
                    Some(fields) => out.push(fields.iter().map(text).collect()),
                    None => subquery |= references(child, out, inner),
                }
            }
            subquery
        }
        Value::Array(items) => items.iter().fold(false, |subquery, i| references(i, out, inner) | subquery),
        _ => false,
    }
}

/// The default names of a VALUES row. An expansion can shift any later column.
pub(crate) fn values_names(row: &Node) -> Option<Vec<Option<String>>> {
    let NodeEnum::List(list) = row.node.as_ref()? else { return None };
    if list.items.iter().any(crate::infer::spreads) {
        return None;
    }
    Some((1..=list.items.len()).map(|i| Some(format!("column{i}"))).collect())
}

/// The columns a query shows, by the names the server gives them: a target's alias, a column
/// reference's own name, a function call's function name, and a `*` as the columns of the FROM.
/// Any other target is a column whose name is not read. A set operation shows its leftmost arm's
/// columns, and a VALUES list `column1`, `column2` and so on.
fn shown_by(select: &SelectStmt, withs: &Withs, columns: &Columns) -> Shown {
    // A query with no WITH of its own sees the scope around it, which is not copied.
    let own;
    let withs = match select.with_clause.as_ref() {
        Some(clause) => {
            own = withs.with(Some(clause), columns);
            &own
        }
        None => withs,
    };
    if let Some(left) = select.larg.as_deref() {
        return shown_by(left, withs, columns);
    }
    if let Some(row) = select.values_lists.first() {
        return values_names(row).map_or_else(Shown::unknown, |names| Shown { names, exact: true });
    }
    let level = Level::of(&select.from_clause, withs, columns);
    let mut shown = Shown { names: Vec::new(), exact: true };
    for target in &select.target_list {
        let Some(NodeEnum::ResTarget(rt)) = target.node.as_ref() else { return Shown::unknown() };
        let Some(value) = rt.val.as_deref() else { return Shown::unknown() };
        if !crate::infer::spreads(value) {
            shown.names.push(crate::jsonshape::certain_name(rt));
            continue;
        }
        // An expanding target ignores its alias. A row expression's .* can stand for any
        // number of columns; a qualified star keeps the item's own names.
        let Some(NodeEnum::ColumnRef(c)) = value.node.as_ref() else { return Shown::unknown() };
        let Some((_, before)) = c.fields.split_last() else { return Shown::unknown() };
        let all = match before {
            [] => level.all(),
            [name] => last_string(std::slice::from_ref(name)).and_then(|n| level.qualified(&[&n])).map_or_else(Shown::unknown, |item| item.shown.clone()),
            // A schema-qualified star can refer past an alias here to an outer query.
            _ => Shown::unknown(),
        };
        shown.exact &= all.exact;
        shown.names.extend(all.names);
    }
    shown
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whether the scalar subquery that is the first column of `sql` owns the aggregate call that
    /// is its own first column.
    fn owns(sql: &str, columns: &Columns) -> bool {
        let parsed = crate::stack::parse(sql).unwrap();
        let Some(NodeEnum::SelectStmt(top)) = parsed.protobuf.stmts[0].stmt.as_deref().and_then(|n| n.node.as_ref()) else { panic!("a SELECT") };
        let target = |s: &SelectStmt| match s.target_list[0].node.as_ref() {
            Some(NodeEnum::ResTarget(rt)) => rt.val.as_deref().and_then(|v| v.node.clone()),
            _ => None,
        };
        let Some(NodeEnum::SubLink(link)) = target(top) else { panic!("a subquery") };
        let select = link.subselect.as_deref().and_then(as_select).unwrap();
        let Some(NodeEnum::FuncCall(call)) = target(select) else { panic!("a call") };
        let withs = Withs::default().with(top.with_clause.as_ref(), columns).with(select.with_clause.as_ref(), columns);
        Level::of(&select.from_clause, &withs, columns).owns(&call)
    }

    fn catalog() -> Columns {
        [("users", vec!["id", "name", "title"]), ("posts", vec!["id", "user_id", "title"]), ("comments", vec!["id", "post_id", "body"]), ("app.posts", vec!["id", "body"])].into_iter().collect()
    }

    /// [`owns`] with the subquery inside the top query's FROM, which the caller knows.
    fn owns_within(sql: &str, columns: &Columns) -> bool {
        let parsed = crate::stack::parse(sql).unwrap();
        let Some(NodeEnum::SelectStmt(top)) = parsed.protobuf.stmts[0].stmt.as_deref().and_then(|n| n.node.as_ref()) else { panic!("a SELECT") };
        let Some(NodeEnum::ResTarget(rt)) = top.target_list[0].node.as_ref() else { panic!("a target") };
        let Some(NodeEnum::SubLink(link)) = rt.val.as_deref().and_then(|v| v.node.as_ref()) else { panic!("a subquery") };
        let select = link.subselect.as_deref().and_then(as_select).unwrap();
        let Some(NodeEnum::ResTarget(inner)) = select.target_list[0].node.as_ref() else { panic!("a target") };
        let Some(NodeEnum::FuncCall(call)) = inner.val.as_deref().and_then(|v| v.node.as_ref()) else { panic!("a call") };
        let withs = Withs::default().with(top.with_clause.as_ref(), columns);
        let outside = vec![Level::of(&top.from_clause, &withs, columns)];
        Level::of(&select.from_clause, &withs.with(select.with_clause.as_ref(), columns), columns).within(outside).owns(call)
    }

    #[test]
    fn a_bare_name_for_an_items_whole_row_is_its_own_where_every_from_around_it_is_known() {
        let c = catalog();
        for sql in [
            "select (select jsonb_agg(p) from posts p) from users",
            "select (select jsonb_agg(p) from posts p where p.user_id = u.id) from users u",
            "select (select jsonb_agg(posts) from posts) from users",
            "select (select jsonb_agg(s) from (select id, title from posts) s) from users",
            "select (select jsonb_agg(p) from posts p)",
        ] {
            assert!(owns_within(sql, &c), "{sql}");
            assert!(!owns(sql, &c), "around FROMs not known: {sql}");
        }
        for sql in [
            // A bare name is a column of a FROM around the subquery before it is a row of its own.
            "select (select jsonb_agg(name) from posts name) from users",
            // An item whose columns are not known may have a column of the name, here or around.
            "select (select jsonb_agg(p) from posts p) from users, generate_series(1, 2) g",
            "select (select jsonb_agg(p) from posts p, generate_series(1, 2) g) from users",
            "select (select jsonb_agg(p) from posts p) from unlisted",
            // No item goes by the name.
            "select (select jsonb_agg(q) from posts p) from users q",
        ] {
            assert!(!owns_within(sql, &c), "{sql}");
        }
    }

    #[test]
    fn a_type_modifier_is_not_a_column_read() {
        let c = catalog();
        assert!(!owns_within(r#"select (select count(u.name::"varchar"("1")) from (values (0)) v("1")) from users u"#, &c));
        assert!(owns_within(r#"select (select count("1"::"varchar"("1")) from (values ('x')) v("1")) from users u"#, &c));
    }

    #[test]
    fn a_name_inside_a_json_array_query_is_never_a_read_of_its_own() {
        let c = catalog();
        // Its query's own items, or the query the call stands in: the call is that query's.
        for sql in [
            "select (select count(json_array(select t.id from comments t where t.post_id = p.id)) from posts p) from users",
            "select (select count(json_array(select body from comments)) from posts p) from users",
            "select (select count(json_array(select c.id from comments c)) from posts p) from users",
            "select (select count(json_array(select c.id from comments c)) from posts p) from users, generate_series(1, 2) g",
        ] {
            assert!(owns_within(sql, &c), "{sql}");
        }
        for sql in [
            // A name a FROM around the call may hold: its query may own the call.
            "select (select count(json_array(select u.id from users u)) from posts p) from users u",
            "select (select count(json_array(select x.id from comments x where x.post_id = u.id)) from posts x) from users u",
            "select (select count(json_array(select name from comments)) from posts p) from users",
            "select (select count(json_array(select v from comments)) from posts p) from users, generate_series(1, 2) g",
        ] {
            assert!(!owns_within(sql, &c), "{sql}");
        }
        // Without the FROMs around known, no name inside one says whose the call is.
        assert!(!owns("select (select count(json_array(select t.id from comments t where t.post_id = p.id)) from posts p) from users", &c));
    }

    #[test]
    fn scalar_and_array_subqueries_need_the_columns() {
        assert!(needed("select json_array(select count(name) from posts) from users"));
        assert!(needed("select (select count(name) from posts) from users"));
        assert!(needed("select id from users where 0 < (select count(*) from posts)"));
        assert!(!needed("select id from users where exists (select 1 from posts)"));
        assert!(!needed("select id from users where id in (select user_id from posts)"));
        assert!(!needed("select count(name) from users"));
        assert!(!needed("with p as (select 1) select * from p"));
        // A subquery with no second SELECT written: a RETURNING's, an ARRAY of a TABLE, a VALUES.
        assert!(needed("update posts set title = $1 returning (select count(body) from comments where post_id = posts.id)"));
        assert!(needed("select array(table tags)"));
        assert!(needed("select (values (1))"));
    }
}
