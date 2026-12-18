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
use std::collections::HashMap;

/// The columns of the relations a statement names, in order, by the name the statement writes
/// (`posts`, `app.posts`): the first two columns of [`crate::cardinality::COLUMNS_QUERY`]'s rows,
/// and the third, each column's type (a domain's by its base type), where the host gave it. A
/// relation that is missing is one whose columns are not known.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Columns(HashMap<String, Vec<String>>, HashMap<String, Vec<Option<u32>>>);

impl Columns {
    pub fn from_rows(rows: &[Vec<Value>]) -> Columns {
        let named = |row: &Vec<Value>| Some((crate::host::as_str(row.first()?)?.to_string(), crate::host::as_strings(row.get(1)?)?));
        let typed = |row: &Vec<Value>| {
            let types: Vec<Option<u32>> = row.get(2)?.as_array()?.iter().map(crate::host::as_u32).collect();
            Some((crate::host::as_str(row.first()?)?.to_string(), types))
        };
        Columns(rows.iter().filter_map(named).collect(), rows.iter().filter_map(typed).collect())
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

    fn type_at(&self, relation: &str, position: usize) -> Option<u32> {
        self.1.get(relation)?.get(position).copied().flatten()
    }
}

impl<R: Into<String>, C: Into<String>> FromIterator<(R, Vec<C>)> for Columns {
    fn from_iter<I: IntoIterator<Item = (R, Vec<C>)>>(iter: I) -> Self {
        Columns(iter.into_iter().map(|(r, c)| (r.into(), c.into_iter().map(Into::into).collect())).collect(), HashMap::new())
    }
}

/// Whether a statement holds a scalar subquery, where a rule asks whose an aggregate is, or an
/// `ARRAY(SELECT …)`, where one asks whether the column it collects is an array: a statement with
/// neither needs no [`Columns`] for that.
pub fn needed(sql: &str) -> bool {
    crate::stack::kept(&NEEDED, sql, || crate::stack::run(|| needed_here(sql)))
}

thread_local! {
    static NEEDED: std::cell::RefCell<Vec<(String, bool)>> = const { std::cell::RefCell::new(Vec::new()) };
}

fn needed_here(sql: &str) -> bool {
    fn walk(v: &Value) -> bool {
        match v {
            Value::Object(map) => map.iter().any(|(key, child)| (key == "SubLink" && child.get("sub_link_type").and_then(Value::as_i64).is_some_and(|t| t == protobuf::SubLinkType::ExprSublink as i64 || t == protobuf::SubLinkType::ArraySublink as i64)) || walk(child)),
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
        // The probe puts the target first for name resolution, but MERGE
        // expands RETURNING * with every source column before the target's.
        if matches!(statement, Some(NodeEnum::MergeStmt(_))) && level.items.len() > 1 {
            level.items.rotate_left(1);
        }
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
        let item = if qualifier.is_empty() { self.reader(column)? } else { self.qualified(qualifier)? };
        let relation = item.relation.as_deref()?;
        if !item.shown.exact { return None }
        let mut positions = item.shown.names.iter().enumerate().filter(|(_, n)| n.as_deref() == Some(column));
        let (position, _) = positions.next()?;
        positions.next().is_none().then_some((relation, position))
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

    /// Whether `qualifier.column` reads a column of the one item of this FROM that goes by
    /// `qualifier`, for certain. Postgres reads it as the call `column(qualifier)` of a function of
    /// the item's row where the item has no such column, which a function that isn't strict answers
    /// for a NULL row too.
    pub(crate) fn has_column(&self, qualifier: &str, column: &str) -> bool {
        self.qualified(&[qualifier]).is_some_and(|item| item.shown.has(column))
    }

    /// Whether an ON's references still denote the same rows or columns in a larger FROM.
    /// A bare whole-row name, unlike a column, can be shadowed by a sibling's column.
    pub(crate) fn local_reads(&self, expr: &Node) -> bool {
        let Ok(tree) = serde_json::to_value(expr) else { return false };
        let mut reads = Vec::new();
        !references(&tree, &mut reads) && reads.iter().all(|fields| match fields.as_slice() {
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
        let mut reads = Vec::new();
        let mut subquery = false;
        for node in call.args.iter().chain(&call.agg_order).chain(call.agg_filter.as_deref()) {
            match serde_json::to_value(node) {
                Ok(tree) => subquery |= references(&tree, &mut reads),
                Err(_) => return false,
            }
        }
        self.owns_reads(&reads, subquery)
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
            Value::Object(map) => map.iter().all(|(key, child)| match key.as_str() {
                "SubLink" => child.get("testexpr").is_none_or(|test| self.owns_calls(test)),
                "FuncCall" => {
                    let window = child.get("over").is_some_and(|over| !over.is_null());
                    let mut reads = Vec::new();
                    let mut subquery = false;
                    for part in ["args", "agg_order", "agg_filter"].iter().filter_map(|k| child.get(*k)) {
                        subquery |= references(part, &mut reads);
                    }
                    (window || self.owns_reads(&reads, subquery)) && self.owns_calls(child)
                }
                _ => self.owns_calls(child),
            }),
            Value::Array(items) => items.iter().all(|i| self.owns_calls(i)),
            _ => true,
        }
    }

    /// Whether a call that reads these columns outside its subqueries, and holds a subquery or
    /// not, is this query's ([`Level::owns`]).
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
        let mut reads = Vec::new();
        let mut subquery = false;
        // A field aggregate's input includes any subscripts before the field selection.
        for part in ["args", "agg_order", "agg_filter", "arg", "indirection", "constructor"].iter().filter_map(|k| call.get(*k)) {
            subquery |= references(part, &mut reads);
        }
        subquery || reads.iter().any(|fields| match fields.as_slice() {
            [Some(column)] => !self.lacks(column) || self.items.iter().any(|i| i.name.as_deref() == Some(column.as_str())),
            [Some(item), _] => self.items.iter().any(|i| i.name.as_deref().is_none_or(|n| n == item)),
            _ => true,
        })
    }

    fn owns_reads(&self, reads: &[Vec<Option<String>>], subquery: bool) -> bool {
        (reads.is_empty() && !subquery) || reads.iter().any(|fields| match fields.as_slice() {
            [Some(column)] => self.items.iter().any(|i| i.shown.has(column)) || self.whole_row(column),
            // `p.title` and `p.*`. A longer form (`app.posts.title`) names a relation by its
            // schema, which an alias here does not answer to.
            [Some(item), _] => self.items.iter().any(|i| i.name.as_deref() == Some(item.as_str())),
            _ => false,
        })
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
/// no read makes the call the innermost level's.
pub fn owner(call: &Value, levels: &[Level]) -> Option<usize> {
    let innermost = levels.len().checked_sub(1)?;
    let mut reads = Vec::new();
    let mut subquery = false;
    for part in ["args", "agg_order", "agg_filter"].iter().filter_map(|k| call.get(*k)) {
        subquery |= references(part, &mut reads);
    }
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
    owner.filter(|&o| !subquery || o == innermost)
}

/// The column references in an expression outside any subquery in it, each as its fields with
/// `None` for a `*`, and whether it holds a subquery, whose references have a scope of their own.
/// The expression an `IN` or `ANY` subquery is compared with is outside it.
fn references(v: &Value, out: &mut Vec<Vec<Option<String>>>) -> bool {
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
                if key == "SubLink" {
                    if let Some(test) = child.get("testexpr") {
                        references(test, out);
                    }
                    subquery = true;
                    continue;
                }
                match child.get("fields").and_then(Value::as_array).filter(|_| key == "ColumnRef") {
                    Some(fields) => out.push(fields.iter().map(text).collect()),
                    None => subquery |= references(child, out),
                }
            }
            subquery
        }
        Value::Array(items) => items.iter().fold(false, |subquery, i| references(i, out) | subquery),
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
    fn only_a_scalar_subquery_needs_the_columns() {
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
