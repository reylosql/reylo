//! What a SELECT's WHERE proves of its result columns, which the server's NOT NULL flag does not
//! say: measured on 8.4, `select p.title from users u left join posts p on p.user_id = u.id where
//! p.published_at is not null` reports `title` nullable, though no row with `p` null-extended
//! passes the test. Postgres and SQLite read the same rule off the statement
//! (`engine/postgres/src/infer.rs`, `strict_in`).
//!
//! A test at the top of the WHERE that is never true where a column is NULL is strict in it
//! ([`strict_in`]). Two things follow, and the engine reads both:
//!
//! - A row the SELECT returns passed the test, so a result column that is that column, as written,
//!   is not NULL ([`tested`]).
//! - A row an outer join null-extends holds NULL in every column of the side it nulls, so a test
//!   strict in a column of that side rejects every such row: the join returns what an inner join
//!   returns, which is the outer-join simplification the server's own optimizer does. The engine
//!   writes the statement with that join inner ([`reduce`]) and prepares it, and the server's flags
//!   for it hold for the statement as written.
//!
//! Neither holds as written for a column of a derived table, a WITH query or a view that MySQL
//! merges into the query that reads it. A column it computes may be a constant to MySQL (a
//! literal, a parameter, a subquery, `1 + 1`, `id IS NULL` over a NOT NULL `id`), which it then
//! reads as that value on a row an outer join null-extends, in a test too, though the row shows
//! NULL. Measured on 8.0.46, 8.4.11, 9.7.2 and 26.7.0: `select u.id, p.m from users u left join
//! (select user_id, 1 + 1 as m from posts) p on p.user_id = u.id where p.m is not null` returns
//! every user, with NULL in `m` for those with no post, and so does `where u.id = p.m` with `2 as
//! m`. Read as a date or a time it is its expression's value on such a row too, whatever it reads:
//! `where year(p.day) = 2020` returns them with `coalesce(at, '2020-01-01') as day`. So a test
//! proves the row of the column it tests only where that column [`tracks`] it.

use std::collections::HashMap;
use syntax::mysql::ast::{self, BinaryOperator, Cte, Expr, GroupByExpr, GroupByWithModifier, JoinConstraint, JoinOperator, Query, SelectItem, SelectItemQualifiedWildcardKind, SetExpr, TableFactor, TableWithJoins, UnaryOperator};

/// Which names are views' ([`crate::mysql::Views`]), and the queries the engine holds of those of
/// one schema, the session's, each by its name as the catalog writes it: what a column read
/// through a view is.
pub(crate) struct Views<'a> {
    pub(crate) viewed: &'a crate::mysql::Views,
    pub(crate) schema: Option<String>,
    pub(crate) definitions: HashMap<String, Query>,
    /// Each view's columns in order, in lower case, which name its query's select list by place:
    /// the server stores a view's column list apart from its query.
    pub(crate) columns: HashMap<String, Vec<String>>,
}

impl<'a> Views<'a> {
    /// The views `viewed` names, with no query of any held.
    pub(crate) fn over(viewed: &'a crate::mysql::Views) -> Views<'a> {
        Views { viewed, schema: None, definitions: HashMap::new(), columns: HashMap::new() }
    }

    /// The query and columns held of the view a name reads: the one view of [`Views::schema`] the
    /// name is, as the server compares names ([`crate::mysql::Views::same`]). A name of another
    /// schema, and one two views' names may be, have none.
    fn held(&self, name: &ast::ObjectName) -> Option<(&Query, &Vec<String>)> {
        let parts: Option<Vec<&str>> = name.0.iter().map(|part| part.as_ident().map(|ident| ident.value.as_str())).collect();
        let view = match parts.as_deref()? {
            [view] => *view,
            [.., schema, view] if self.schema.as_deref().is_some_and(|own| self.viewed.same(own, schema)) => *view,
            _ => return None,
        };
        let mut alike = self.definitions.keys().filter(|key| self.viewed.same(key, view));
        let key = match (alike.next(), alike.next()) {
            (Some(key), None) => key,
            _ => return None,
        };
        Some((self.definitions.get(key)?, self.columns.get(key)?))
    }
}

/// A WITH query, and whether the WITH that declares it says RECURSIVE.
type With<'a> = (&'a Cte, bool);

/// The WITH queries a query declares.
fn declared(q: &Query) -> impl Iterator<Item = With<'_>> {
    q.with.iter().flat_map(|w| w.cte_tables.iter().map(move |c| (c, w.recursive)))
}

/// Which arguments of a call to a built-in function make it NULL where they are NULL.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Strict {
    /// Every argument.
    Every,
    /// These positions, from 0; NULL elsewhere may give a value.
    At(&'static [usize]),
    /// The last argument alone, wherever the call ends.
    Last,
}

use Strict::{At, Every, Last};

/// MySQL's built-in functions that are NULL wherever one of the arguments named is NULL, a row for
/// calls of from its first number of arguments to its second, both included. Each was measured on
/// 8.4.11 at every number of arguments a row covers: the call with that argument NULL and the
/// others drawn from values of their kind chosen to give a value in its place (scalars, objects,
/// arrays, empty strings, zero, NULL), which it never did. A call of another number of arguments,
/// and a function not here, claims nothing.
///
/// `concat` is NULL for a NULL anywhere, while `concat_ws` skips one after its separator,
/// `nullif(a, NULL)` is `a`, `json_set` takes a NULL value as JSON's null and `week` a NULL mode
/// as the default one. A later patch of `json_merge_patch` replaces what a NULL made of the ones
/// before it (`json_merge_patch('{}', NULL, '1')` is 1), and `json_contains_path` stops at the
/// first path that settles it, with `'one'` one it finds and with `'all'` one it does not, before
/// it reads a NULL after it. A position not named may give a value for NULL, as every argument of
/// `coalesce`, `ifnull`, `if`, `char`, `field`, `interval`, `json_array`, `json_object`, `quote`
/// and `isnull` does. That a function is NULL for more than its NULL arguments (`str_to_date` for
/// text that is no date) changes nothing here. A NULL of each type an argument may take counts:
/// `is_ipv4`, `is_ipv6` and `json_valid` are 0 for one that is no string, a number, a date or a
/// BIT, so none of them is here, and a time read from a NULL [`floating_cast`] is a zero time.
pub const STRICT_FUNCTIONS: &[(&str, usize, usize, Strict)] = &[
    // Strings.
    ("ascii", 1, 1, Every), ("bin", 1, 1, Every), ("bit_length", 1, 1, Every), ("char_length", 1, 1, Every), ("character_length", 1, 1, Every), ("compress", 1, 1, Every), ("concat", 1, 12, Every), ("concat_ws", 2, 12, At(&[0])), ("conv", 3, 3, Every), ("crc32", 1, 1, Every), ("elt", 2, 2, Every), ("elt", 3, 12, At(&[0])), ("export_set", 3, 5, Every), ("find_in_set", 2, 2, Every), ("format", 2, 3, At(&[0, 1])), ("from_base64", 1, 1, Every), ("greatest", 2, 12, Every), ("hex", 1, 1, Every), ("insert", 4, 4, Every), ("instr", 2, 2, Every), ("lcase", 1, 1, Every), ("least", 2, 12, Every), ("left", 2, 2, Every), ("length", 1, 1, Every), ("locate", 2, 3, Every), ("lower", 1, 1, Every), ("lpad", 3, 3, Every), ("ltrim", 1, 1, Every), ("make_set", 2, 12, At(&[0])), ("md5", 1, 1, Every), ("mid", 2, 3, Every), ("nullif", 2, 2, At(&[0])), ("oct", 1, 1, Every), ("octet_length", 1, 1, Every), ("ord", 1, 1, Every), ("regexp_instr", 2, 6, Every), ("regexp_like", 2, 3, Every), ("regexp_replace", 3, 6, Every), ("regexp_substr", 2, 5, Every), ("repeat", 2, 2, Every), ("replace", 3, 3, Every), ("reverse", 1, 1, Every), ("right", 2, 2, Every), ("rpad", 3, 3, Every), ("rtrim", 1, 1, Every), ("sha", 1, 1, Every), ("sha1", 1, 1, Every), ("sha2", 2, 2, Every), ("soundex", 1, 1, Every), ("space", 1, 1, Every), ("strcmp", 2, 2, Every), ("substr", 2, 3, Every), ("substring", 2, 3, Every), ("substring_index", 3, 3, Every), ("to_base64", 1, 1, Every), ("ucase", 1, 1, Every), ("uncompress", 1, 1, Every), ("uncompressed_length", 1, 1, Every), ("unhex", 1, 1, Every), ("upper", 1, 1, Every), ("weight_string", 1, 1, Every),
    // Numbers.
    ("abs", 1, 1, Every), ("acos", 1, 1, Every), ("asin", 1, 1, Every), ("atan", 1, 2, Every), ("atan2", 2, 2, Every), ("bit_count", 1, 1, Every), ("ceil", 1, 1, Every), ("ceiling", 1, 1, Every), ("cos", 1, 1, Every), ("cot", 1, 1, Every), ("degrees", 1, 1, Every), ("exp", 1, 1, Every), ("floor", 1, 1, Every), ("ln", 1, 1, Every), ("log", 1, 2, Every), ("log10", 1, 1, Every), ("log2", 1, 1, Every), ("mod", 2, 2, Every), ("pow", 2, 2, Every), ("power", 2, 2, Every), ("radians", 1, 1, Every), ("round", 1, 2, Every), ("sign", 1, 1, Every), ("sin", 1, 1, Every), ("sqrt", 1, 1, Every), ("tan", 1, 1, Every), ("truncate", 2, 2, Every),
    // Dates and times; `timestampadd` and `timestampdiff` take a unit first, which is no value.
    ("adddate", 2, 2, Every), ("addtime", 2, 2, Every), ("convert_tz", 3, 3, Every), ("date", 1, 1, Every), ("date_add", 2, 2, Every), ("date_format", 2, 2, Every), ("date_sub", 2, 2, Every), ("datediff", 2, 2, Every), ("day", 1, 1, Every), ("dayname", 1, 1, Every), ("dayofmonth", 1, 1, Every), ("dayofweek", 1, 1, Every), ("dayofyear", 1, 1, Every), ("from_days", 1, 1, Every), ("from_unixtime", 1, 2, Every), ("hour", 1, 1, Every), ("last_day", 1, 1, Every), ("makedate", 2, 2, Every), ("maketime", 3, 3, Every), ("microsecond", 1, 1, Every), ("minute", 1, 1, Every), ("month", 1, 1, Every), ("monthname", 1, 1, Every), ("period_add", 2, 2, Every), ("period_diff", 2, 2, Every), ("quarter", 1, 1, Every), ("sec_to_time", 1, 1, Every), ("second", 1, 1, Every), ("str_to_date", 2, 2, Every), ("subdate", 2, 2, Every), ("subtime", 2, 2, Every), ("time", 1, 1, Every), ("time_format", 2, 2, Every), ("time_to_sec", 1, 1, Every), ("timediff", 2, 2, Every), ("timestamp", 1, 2, Every), ("timestampadd", 3, 3, At(&[1, 2])), ("timestampdiff", 3, 3, At(&[1, 2])), ("to_days", 1, 1, Every), ("to_seconds", 1, 1, Every), ("unix_timestamp", 1, 1, Every), ("week", 1, 2, At(&[0])), ("weekday", 1, 1, Every), ("weekofyear", 1, 1, Every), ("year", 1, 1, Every), ("yearweek", 1, 2, At(&[0])),
    // JSON: a document's editors are NULL for a NULL document or path, and not for a NULL value,
    // which they write as JSON's null.
    ("json_array_append", 3, 13, At(&[0, 1, 3, 5, 7, 9, 11])), ("json_array_insert", 3, 13, At(&[0, 1, 3, 5, 7, 9, 11])), ("json_contains", 2, 3, Every), ("json_contains_path", 3, 10, At(&[0, 1, 2])), ("json_depth", 1, 1, Every), ("json_extract", 2, 10, Every), ("json_insert", 3, 13, At(&[0, 1, 3, 5, 7, 9, 11])), ("json_keys", 1, 2, Every), ("json_length", 1, 2, Every), ("json_merge_patch", 2, 10, Last), ("json_merge_preserve", 2, 10, Every), ("json_overlaps", 2, 2, Every), ("json_pretty", 1, 1, Every), ("json_quote", 1, 1, Every), ("json_remove", 2, 10, Every), ("json_replace", 3, 13, At(&[0, 1, 3, 5, 7, 9, 11])), ("json_search", 3, 10, At(&[0, 1, 2, 4, 5, 6, 7, 8, 9])), ("json_set", 3, 13, At(&[0, 1, 3, 5, 7, 9, 11])), ("json_storage_size", 1, 1, Every), ("json_type", 1, 1, Every), ("json_unquote", 1, 1, Every), ("json_value", 2, 2, At(&[0])),
    // The rest.
    ("any_value", 1, 1, Every), ("bin_to_uuid", 1, 2, At(&[0])), ("format_bytes", 1, 1, Every), ("inet6_aton", 1, 1, Every), ("inet6_ntoa", 1, 1, Every), ("inet_aton", 1, 1, Every), ("inet_ntoa", 1, 1, Every), ("st_astext", 1, 2, Every), ("st_geomfromtext", 1, 3, Every), ("st_x", 1, 2, Every), ("st_y", 1, 2, Every), ("statement_digest_text", 1, 1, Every), ("uuid_to_bin", 1, 2, At(&[0])),
];

/// Which arguments of a call of `count` arguments make it NULL where they are NULL, by
/// [`STRICT_FUNCTIONS`].
fn strict_args(name: &str, count: usize) -> Option<Strict> {
    STRICT_FUNCTIONS.iter().find(|(n, fewest, most, _)| *n == name && (*fewest..=*most).contains(&count)).map(|(.., s)| *s)
}

/// The statement with every outer join inner whose null-extended rows a strict test rejects: a
/// LEFT JOIN whose right side holds a column the test is strict in, and a RIGHT JOIN whose left
/// side does; and every LEFT JOIN that never null-extends ([`paired`]). The tests are the WHERE's,
/// and the ON clause of each inner join, which rejects such rows of the joins before it (`posts p left join users u on … join teams t on t.id = u.team_id`).
/// Only a column qualified with the name of a FROM item counts, and only in a plain SELECT; and
/// only one that [`tracks`] its row, as `views` says of a view's. `None` when no join changes.
pub(crate) fn reduce(q: &Query, views: &Views) -> Option<Query> {
    let SetExpr::Select(select) = q.body.as_ref() else { return None };
    let scope = Scope::of(q, &select.from, views);
    let quals = select.selection.as_ref().map(|e| qualifiers(e, &scope)).unwrap_or_default();
    let mut from = select.from.clone();
    let mut changed = false;
    for item in &mut from {
        changed |= reduce_joins(item, &quals, &scope);
    }
    if !changed {
        return None;
    }
    let mut reduced = q.clone();
    if let SetExpr::Select(select) = reduced.body.as_mut() {
        select.from = from;
    }
    Some(reduced)
}

/// The FROM items a test is strict in a column of, by the name that qualifies it, where that name
/// is one item's alone in `scope` ([`names_one`]) and the column [`tracks`] its row.
fn qualifiers(e: &Expr, scope: &Scope) -> Vec<String> {
    strict_in(e)
        .into_iter()
        .filter_map(|c| match c.as_slice() {
            [q, _] if names_one(&scope.names, q) && scope.tracks(&c) => Some(q.clone()),
            _ => None,
        })
        .collect()
}

/// The FROM items of a SELECT, their names, and what the engine reads a column of one through:
/// the WITH queries in scope and the views.
struct Scope<'a> {
    from: &'a [TableWithJoins],
    names: Vec<String>,
    ctes: Vec<With<'a>>,
    cx: Cx<'a>,
}

impl<'a> Scope<'a> {
    fn of(q: &'a Query, from: &'a [TableWithJoins], views: &'a Views<'a>) -> Scope<'a> {
        Scope { from, names: from_names(from), ctes: declared(q).collect(), cx: Cx::of(q, views, WORK) }
    }

    /// Whether a test of `column`, as this SELECT reads it, proves its row ([`tracks`]).
    fn tracks(&self, column: &[String]) -> bool {
        tracks(column, self.from, &self.ctes, &self.cx, false, false, 0)
    }

    /// Whether an expression reads only columns that [`Scope::tracks`] says prove their row.
    fn reads_tracked(&self, e: &Expr) -> bool {
        read(e).is_some_and(|names| names.nested.is_empty() && names.tables.is_empty() && names.own.iter().all(|c| self.tracks(c)))
    }
}

/// What [`tracks`] reads columns through: the views, the statement or view whose text holds the
/// names, whose WITH queries MySQL may read otherwise where they are read prove nothing
/// ([`crate::mysql_derived::rebound`], asked only where one is read), and how many more columns it
/// may follow for the SELECT, past which a column proves nothing. A statement whose columns each read several
/// of a table that reads several in turn would otherwise take a time that grows as their count
/// raised to the depth.
struct Cx<'a> {
    views: &'a Views<'a>,
    text: &'a Query,
    rebound: std::cell::OnceCell<crate::mysql_derived::Rebound>,
    left: std::cell::Cell<usize>,
}

impl<'a> Cx<'a> {
    fn of(text: &'a Query, views: &'a Views<'a>, left: usize) -> Cx<'a> {
        Cx { views, text, rebound: std::cell::OnceCell::new(), left: std::cell::Cell::new(left) }
    }
}

/// How many columns [`tracks`] follows for one SELECT.
const WORK: usize = 4096;

/// How many derived tables, WITH queries and views deep [`tracks`] follows a column, past which
/// it proves nothing.
const DEEPEST: usize = 16;

/// Whether a test of `column`, as a SELECT over `from` reads it, is NULL wherever the column is:
/// the column of a table, of a table function, or of a derived table, a WITH query or a view
/// that MySQL materializes ([`crate::mysql_keys::materialized`]); or one that such a table MySQL
/// merges passes on ([`passed_on`]). `extended` says whether an outer join around may null-extend
/// the row the column is read from, as one here does each item on the side it nulls, and `outer`
/// whether a bare name may be a column of an enclosing query, as it may anywhere inside a LATERAL
/// table. A bare name is tested as each FROM item that may hold it; a name of a WITH query that the
/// server's case rules leave open ([`crate::mysql_names::with_query`]), and a view whose query
/// the engine does not hold, prove nothing.
fn tracks(column: &[String], from: &[TableWithJoins], ctes: &[With], cx: &Cx, extended: bool, outer: bool, depth: usize) -> bool {
    let (qualifier, name) = match column {
        [] => return true,
        [name] => (None, name),
        [.., qualifier, name] => (Some(qualifier), name),
    };
    if depth > DEEPEST || cx.left.get() == 0 {
        return false;
    }
    cx.left.set(cx.left.get() - 1);
    let nulled = nulled(from);
    let mut factors = Vec::new();
    for item in from {
        flatten(&item.relation, &mut factors);
        for join in &item.joins {
            flatten(&join.relation, &mut factors);
        }
    }
    // A qualifier that is no item's but may be one's, as a server's folding of case past ASCII may
    // make it ([`crate::mysql_names::may_match`]), proves nothing.
    if let Some(q) = qualifier {
        if !factors.iter().any(|f| names(f).contains(q)) && factors.iter().any(|f| names(f).iter().any(|n| crate::mysql_names::may_match(n, q))) {
            return false;
        }
    }
    factors.into_iter().filter(|f| qualifier.is_none_or(|q| names(f).contains(q))).all(|f| {
        let extended = extended || names(f).iter().any(|n| nulled.contains(n));
        let bare = qualifier.is_none();
        match f {
            TableFactor::Derived { subquery, alias, lateral, .. } => passed_on(subquery, &renamed(alias.as_ref()), name, ctes, cx, Reading { extended, outer: outer || *lateral, bare }, depth + 1),
            TableFactor::Table { name: table, args: None, .. } => {
                let Some(ast::ObjectNamePart::Identifier(last)) = table.0.last() else { return false };
                let reading = Reading { extended, outer, bare };
                let read = match table.0.len() {
                    1 => crate::mysql_names::with_query(ctes.iter().map(|(c, _)| c.alias.name.value.as_str()), &last.value),
                    _ => crate::mysql_names::Reads::Table,
                };
                match read {
                    // One that reads itself is materialized.
                    crate::mysql_names::Reads::With(i) => {
                        let ((cte, recursive), before) = (ctes[i], &ctes[..i]);
                        !cx.rebound.get_or_init(|| crate::mysql_derived::rebound(cx.text)).has(&cte.alias.name.value) && ((recursive && reads_itself(cte)) || passed_on(&cte.query, &renamed(Some(&cte.alias)), name, before, cx, reading, depth + 1))
                    }
                    crate::mysql_names::Reads::Unknown => false,
                    crate::mysql_names::Reads::Table if !cx.views.viewed.names(table) => true,
                    crate::mysql_names::Reads::Table => match cx.views.held(table) {
                        Some((view, columns)) => {
                            let within = Cx::of(view, cx.views, cx.left.get());
                            let passed = passed_on(view, columns, name, &[], &within, Reading { outer: false, ..reading }, depth + 1);
                            cx.left.set(within.left.get());
                            passed
                        }
                        None => false,
                    },
                }
            }
            _ => true,
        }
    })
}

/// How [`passed_on`] reads a column: whether an outer join around may null-extend its row, whether
/// a bare name may be a column of an enclosing query ([`tracks`]'s `outer`), and whether the column
/// was named bare, which a table that has no column of the name does not hold.
#[derive(Clone, Copy)]
struct Reading {
    extended: bool,
    outer: bool,
    bare: bool,
}

/// Whether the query `q` of a FROM item gives its column `name` as a test of it reads it
/// ([`tracks`]), the column at `name`'s place among `renames` (in lower case) where the item
/// renames its columns. MySQL materializes the queries [`crate::mysql_keys::materialized`] names,
/// and their columns are as they are stored. Merged, a column is its expression, computed where it
/// is read. One of the item's own FROM read as it is passes on whether it is NULL. Any other holds
/// where each column it reads does and is for certain the item's own, as a bare name inside a
/// LATERAL table is not, those its subqueries read of the item included, and where an outer join around may null-extend its row, only if the
/// expression is itself NULL there, for one of those columns ([`answering`]): what reads the column
/// may not ask whether the row is there. `1 + 1`, a parameter, a subquery, `id is null` and
/// `coalesce(at, now())` are not. None holds that calls what may give another value each time, or that is a
/// [`floating_cast`]. A column the query may hold under a name no item writes (`1 + 1`, named by
/// its text) is not known to be another item's, a wildcard's included.
fn passed_on(q: &Query, renames: &[String], name: &str, ctes: &[With], cx: &Cx, reading: Reading, depth: usize) -> bool {
    let mut scope = ctes.to_vec();
    scope.extend(declared(q));
    if crate::mysql_keys::materialized(q) {
        return true;
    }
    let s = match q.body.as_ref() {
        SetExpr::Select(s) => s,
        SetExpr::Query(inner) => return passed_on(inner, renames, name, &scope, cx, reading, depth),
        _ => return true,
    };
    // How a name the query writes for a column reads as `name`: certainly, not at all, or as a
    // server's folding of case past ASCII may make it ([`crate::mysql_names::may_match`]), which
    // proves nothing. MySQL drops the characters past print an alias (`AS`) begins with, as a
    // space, and keeps those of a name a column or a column list gives; whitespace past ASCII it
    // may keep or drop, so a name that begins with it after those is uncertain.
    let reads = |written: &str, alias: bool, name: &str| {
        let written = if alias { written.trim_start_matches(|c: char| c.is_ascii() && !c.is_ascii_graphic()) } else { written };
        if alias && written.starts_with(char::is_whitespace) {
            return if crate::mysql_names::may_match(written.trim_start(), name) || crate::mysql_names::may_match(written, name) { None } else { Some(false) };
        }
        if written.eq_ignore_ascii_case(name) {
            Some(true)
        } else if crate::mysql_names::may_match(written, name) {
            None
        } else {
            Some(false)
        }
    };
    let place = if renames.is_empty() {
        None
    } else {
        let mut read = renames.iter().enumerate().filter(|(_, r)| reads(r, false, name) != Some(false));
        match (read.next(), read.next()) {
            (None, _) => return reading.bare,
            (Some((i, r)), None) if reads(r, false, name) == Some(true) => Some(i),
            _ => return false,
        }
    };
    // A wildcard holds the column where a FROM item of the query has it.
    let (mut held, mut unnamed, mut unsure) = (false, false, false);
    for (i, item) in s.projection.iter().enumerate() {
        let written = match item {
            SelectItem::ExprWithAlias { alias, .. } => Some((alias.value.clone(), true)),
            SelectItem::UnnamedExpr(expr) => parts(expr).and_then(|c| c.last().cloned()).map(|column| (column, false)),
            _ => None,
        };
        let e = match item {
            SelectItem::ExprWithAlias { expr, .. } | SelectItem::UnnamedExpr(expr) if place == Some(i) => expr,
            SelectItem::ExprWithAlias { expr, .. } | SelectItem::UnnamedExpr(expr) if place.is_none() => match written.as_ref().map(|(written, alias)| reads(written, *alias, name)) {
                Some(Some(true)) => expr,
                Some(Some(false)) => continue,
                Some(None) => {
                    unsure = true;
                    continue;
                }
                // An expression the query names by its text.
                None => {
                    unnamed = true;
                    continue;
                }
            },
            SelectItem::ExprWithAlias { .. } | SelectItem::UnnamedExpr(_) => continue,
            SelectItem::Wildcard(_) | SelectItem::QualifiedWildcard(..) if place.is_some() => return false,
            SelectItem::Wildcard(_) => {
                if !tracks(&[name.to_string()], &s.from, &scope, cx, reading.extended, reading.outer, depth) {
                    return false;
                }
                held = true;
                continue;
            }
            SelectItem::QualifiedWildcard(SelectItemQualifiedWildcardKind::ObjectName(item), _) => {
                let Some(ast::ObjectNamePart::Identifier(q)) = item.0.last() else { return false };
                if !tracks(&[q.value.to_ascii_lowercase(), name.to_string()], &s.from, &scope, cx, reading.extended, reading.outer, depth) {
                    return false;
                }
                held = true;
                continue;
            }
            _ => continue,
        };
        // A column of the query's own rows for certain: one qualified with an item of its FROM, or a
        // bare one outside every LATERAL table, where it may be a column of the query around.
        let mine = |c: &[String]| match c {
            [_] => !reading.outer,
            [.., q, _] => from_names(&s.from).contains(q),
            [] => false,
        };
        if let Some(c) = parts(e).filter(|c| mine(c)) {
            return tracks(&c, &s.from, &scope, cx, reading.extended, reading.outer, depth);
        }
        // What it reads, where the walk reads all of it and it calls nothing that may give another
        // value at the read after the test ([`walk`]).
        let Some(mut names) = read(e).filter(|_| !floating_cast(e)) else { return false };
        for columns in [&mut names.own, &mut names.nested] {
            columns.sort_unstable();
            columns.dedup();
        }
        let holds = |c: &Vec<String>| tracks(c, &s.from, &scope, cx, false, reading.outer, depth);
        // A name in a subquery that no item here has is the subquery's own, or, inside a LATERAL
        // table, one of the query around it; a bare one may be the alias of an item before this
        // one, whose expression the subquery then computes, read as `reads` reads a name, and with
        // the characters past print it begins with dropped, as MySQL may look it up. A WITH query or
        // a view the subquery reads may give another value each time it is read ([`steady`]).
        let aliased = |c: &[String]| match c {
            [name] => s.projection[..i].iter().all(|item| match item {
                SelectItem::ExprWithAlias { expr, alias } if [name.as_str(), name.trim_start_matches(|c: char| c.is_ascii() && !c.is_ascii_graphic())].into_iter().any(|name| reads(&alias.value, true, name) != Some(false)) => {
                    read(expr).is_some_and(|names| names.tables.is_empty() && names.nested.is_empty() && names.own.iter().all(|c| mine(c) && holds(c)))
                }
                // An expression the query names by its text may be of any name.
                SelectItem::UnnamedExpr(expr) => parts(expr).is_some(),
                _ => true,
            }),
            _ => true,
        };
        let nested = steady(names.tables, &scope, cx) && names.nested.iter().all(|c| !reading.outer && holds(c) && aliased(c));
        let holds = nested && names.own.iter().all(|c| mine(c) && holds(c));
        return holds && (!reading.extended || answering(e).into_iter().filter_map(parts).any(|c| mine(&c) && tracks(&c, &s.from, &scope, cx, true, reading.outer, depth)));
    }
    // A name an item writes by its text, or one it may be, may be the one a wildcard seemed to
    // hold, or a bare name's.
    !unnamed && !unsure && (held || reading.bare)
}

/// Whether the tables a subquery reads give each read the same rows: a table's are stored, and a WITH
/// query's or a view's are its query's, which hold where that query reads all it names and calls
/// nothing that may give another value ([`read_query`]), and so do the tables it reads in turn,
/// each name read in the scope MySQL reads it in: inside a WITH query, the ones before it (and
/// itself in a WITH RECURSIVE); inside a view, none. A view whose query the engine does not hold, a
/// name of a WITH query the server's case rules leave open, and one MySQL may read otherwise where
/// it is read ([`crate::mysql_derived::rebound`]) hold nothing.
fn steady(tables: Vec<ast::ObjectName>, ctes: &[With], cx: &Cx) -> bool {
    let mut tables: Vec<(ast::ObjectName, usize)> = tables.into_iter().map(|t| (t, ctes.len())).collect();
    let mut seen = Vec::new();
    while let Some((table, sees)) = tables.pop() {
        if seen.contains(&(table.clone(), sees)) {
            continue;
        }
        seen.push((table.clone(), sees));
        let scope = &ctes[..sees];
        let (query, inner) = match table.0.as_slice() {
            [ast::ObjectNamePart::Identifier(one)] => match crate::mysql_names::with_query(scope.iter().map(|(c, _)| c.alias.name.value.as_str()), &one.value) {
                // A WITH query MySQL may read otherwise where it is read holds nothing.
                crate::mysql_names::Reads::With(i) if cx.rebound.get_or_init(|| crate::mysql_derived::rebound(cx.text)).has(&scope[i].0.alias.name.value) => return false,
                crate::mysql_names::Reads::With(i) => (Some(scope[i].0.query.as_ref()), if scope[i].1 { i + 1 } else { i }),
                crate::mysql_names::Reads::Unknown => return false,
                crate::mysql_names::Reads::Table => (None, 0),
            },
            _ => (None, 0),
        };
        let query = match query {
            Some(query) => query,
            None if !cx.views.viewed.names(&table) => continue,
            None => match cx.views.held(&table) {
                Some((view, _)) => view,
                None => return false,
            },
        };
        let mut read = Names::default();
        if !read_query(query, &mut read) {
            return false;
        }
        tables.extend(read.tables.into_iter().map(|t| (t, inner)));
    }
    true
}

/// Whether a WITH query of a WITH RECURSIVE reads itself, which MySQL materializes.
fn reads_itself(cte: &Cte) -> bool {
    crate::mysql_keys::tables_anywhere(&cte.query, None).iter().any(|t| t.eq_ignore_ascii_case(&cte.alias.name.value))
}

/// The names of the FROM items an outer join of `from` may null-extend: a LEFT JOIN's right side
/// and a RIGHT JOIN's left side, through nested joins.
fn nulled(from: &[TableWithJoins]) -> Vec<String> {
    fn of(item: &TableWithJoins, out: &mut Vec<String>) {
        for (i, join) in item.joins.iter().enumerate() {
            match &join.join_operator {
                JoinOperator::Left(_) | JoinOperator::LeftOuter(_) => out.extend(names(&join.relation)),
                JoinOperator::Right(_) | JoinOperator::RightOuter(_) => {
                    out.extend(names(&item.relation));
                    for before in &item.joins[..i] {
                        out.extend(names(&before.relation));
                    }
                }
                _ => {}
            }
        }
        let inner = |f: &TableFactor, out: &mut Vec<String>| {
            if let TableFactor::NestedJoin { table_with_joins, .. } = f {
                of(table_with_joins, out);
            }
        };
        inner(&item.relation, out);
        for join in &item.joins {
            inner(&join.relation, out);
        }
    }
    let mut out = Vec::new();
    for item in from {
        of(item, &mut out);
    }
    out
}

/// The names a FROM item's alias gives its columns, in lower case.
fn renamed(alias: Option<&ast::TableAlias>) -> Vec<String> {
    alias.map(|a| a.columns.iter().map(|c| c.name.value.to_ascii_lowercase()).collect()).unwrap_or_default()
}

/// The FROM items of a factor, through its nested joins.
fn flatten<'a>(factor: &'a TableFactor, out: &mut Vec<&'a TableFactor>) {
    match factor {
        TableFactor::NestedJoin { table_with_joins, .. } => {
            flatten(&table_with_joins.relation, out);
            for join in &table_with_joins.joins {
                flatten(&join.relation, out);
            }
        }
        other => out.push(other),
    }
}

/// A column an expression is as it is, in parentheses too: its parts in lower case, as many as it
/// is written with (a view's stored query qualifies each with its schema).
fn parts(e: &Expr) -> Option<Vec<String>> {
    match e {
        Expr::Nested(inner) => parts(inner),
        _ if crate::mysql::is_variable(e) => None,
        Expr::Identifier(i) => Some(vec![i.value.to_ascii_lowercase()]),
        Expr::CompoundIdentifier(names) => Some(names.iter().map(|p| p.value.to_ascii_lowercase()).collect()),
        _ => None,
    }
}

/// What an expression names, each column as its parts in lower case.
#[derive(Default)]
struct Names {
    /// The columns it names outside its subqueries.
    own: Vec<Vec<String>>,
    /// Those its subqueries name, at any depth: their own, and those of the queries around them.
    nested: Vec<Vec<String>>,
    /// The tables its subqueries read.
    tables: Vec<ast::ObjectName>,
}

/// What an expression names; `None` where it has a part this does not read.
fn read(e: &Expr) -> Option<Names> {
    let mut names = Names::default();
    walk(e, &mut names).then_some(names)
}

/// Add what a subquery names, at any depth, to `out`; false where it has a part this does not read,
/// or one that may give another value each time MySQL runs it.
fn read_query(q: &Query, out: &mut Names) -> bool {
    fn expr(e: &Expr, out: &mut Names) -> bool {
        let Some(names) = read(e) else { return false };
        out.nested.extend(names.own.into_iter().chain(names.nested));
        out.tables.extend(names.tables);
        true
    }
    fn factor(f: &TableFactor, out: &mut Names) -> bool {
        match f {
            TableFactor::Table { name, args: None, .. } => {
                out.tables.push(name.clone());
                true
            }
            TableFactor::Derived { subquery, .. } => read_query(subquery, out),
            TableFactor::JsonTable { json_expr, .. } => expr(json_expr, out),
            TableFactor::NestedJoin { table_with_joins, .. } => joined(table_with_joins, out),
            _ => false,
        }
    }
    fn joined(item: &TableWithJoins, out: &mut Names) -> bool {
        factor(&item.relation, out) && item.joins.iter().all(|j| factor(&j.relation, out) && crate::mysql::join_on(&j.join_operator).is_none_or(|on| expr(on, out)))
    }
    fn body(b: &SetExpr, out: &mut Names) -> bool {
        match b {
            SetExpr::Select(s) => {
                let GroupByExpr::Expressions(keys, _) = &s.group_by else { return false };
                s.named_window.is_empty()
                    && s.qualify.is_none()
                    && s.from.iter().all(|item| joined(item, out))
                    && s.projection.iter().filter_map(crate::mysql::item_expr).chain(&s.selection).chain(keys).chain(&s.having).all(|e| expr(e, out))
            }
            SetExpr::Query(q) => read_query(q, out),
            SetExpr::SetOperation { left, right, .. } => body(left, out) && body(right, out),
            _ => false,
        }
    }
    let ordered = match q.order_by.as_ref().map(|o| &o.kind) {
        None => true,
        Some(ast::OrderByKind::Expressions(keys)) => keys.iter().all(|key| expr(&key.expr, out)),
        Some(_) => false,
    };
    ordered && declared(q).all(|(cte, _)| read_query(&cte.query, out)) && body(&q.body, out)
}

/// Read an expression's columns into `out` ([`read`]); false where it has a part this does not read.
fn walk(e: &Expr, out: &mut Names) -> bool {
    fn all(exprs: &[&Expr], out: &mut Names) -> bool {
        exprs.iter().fold(true, |whole, e| walk(e, out) && whole)
    }
    match e {
        // A variable may be assigned between two reads of it.
        _ if crate::mysql::is_variable(e) => false,
        Expr::Identifier(_) | Expr::CompoundIdentifier(_) => {
            out.own.extend(parts(e));
            true
        }
        Expr::MatchAgainst { columns, .. } => {
            out.own.extend(columns.iter().map(|name| {
                name.0.iter().filter_map(|p| match p {
                    ast::ObjectNamePart::Identifier(i) => Some(i.value.to_ascii_lowercase()),
                    _ => None,
                }).collect()
            }));
            true
        }
        Expr::Value(_) | Expr::TypedString { .. } => true,
        // MySQL folds a subquery of no table into the expression (`(select x.v)` is `x.v`, `1 in
        // (select x.v)` is `1 = x.v`), whose columns are then its own. One of a table it reads
        // apart, at each read of the expression where a MERGE hint or a view's ALGORITHM = MERGE has
        // it merge the table whose select list holds one that reads its rows.
        Expr::Subquery(q) => !folded(q) && read_query(q, out),
        Expr::Exists { subquery, .. } => read_query(subquery, out),
        Expr::InSubquery { expr, subquery, .. } => !folded(subquery) && read_query(subquery, out) && walk(expr, out),
        Expr::Prefixed { value, .. } => walk(value, out),
        Expr::Nested(x)
        | Expr::UnaryOp { expr: x, .. }
        | Expr::Cast { expr: x, .. }
        | Expr::Collate { expr: x, .. }
        | Expr::Convert { expr: x, .. }
        | Expr::Extract { expr: x, .. }
        | Expr::Ceil { expr: x, .. }
        | Expr::Floor { expr: x, .. }
        | Expr::IsNull(x)
        | Expr::IsUnknown(x)
        | Expr::IsNotNull(x)
        | Expr::IsNotUnknown(x)
        | Expr::IsTrue(x)
        | Expr::IsFalse(x)
        | Expr::IsNotTrue(x)
        | Expr::IsNotFalse(x) => walk(x, out),
        Expr::Interval(i) => walk(&i.value, out),
        Expr::BinaryOp { left, right, .. } => all(&[left, right], out),
        Expr::Like { expr, pattern, escape_char, .. } => all(&[&**expr, &**pattern].into_iter().chain(escape_char.as_deref()).collect::<Vec<_>>(), out),
        Expr::RLike { expr, pattern, .. } => all(&[expr, pattern], out),
        Expr::InList { expr, list, .. } => all(&std::iter::once(&**expr).chain(list).collect::<Vec<_>>(), out),
        Expr::Between { expr, low, high, .. } => all(&[expr, low, high], out),
        Expr::MemberOf(m) => all(&[&m.value, &m.array], out),
        Expr::Position { expr, r#in } => all(&[expr, r#in], out),
        Expr::Substring { expr, substring_from, substring_for, .. } => all(&std::iter::once(&**expr).chain(substring_from.as_deref()).chain(substring_for.as_deref()).collect::<Vec<_>>(), out),
        Expr::Trim { expr, trim_what, trim_characters, .. } => all(&std::iter::once(&**expr).chain(trim_what.as_deref()).chain(trim_characters.iter().flatten()).collect::<Vec<_>>(), out),
        Expr::Case { operand, conditions, else_result, .. } => {
            let parts: Vec<&Expr> = operand.as_deref().into_iter().chain(conditions.iter().flat_map(|c| [&c.condition, &c.result])).chain(else_result.as_deref()).collect();
            all(&parts, out)
        }
        Expr::Tuple(items) => all(&items.iter().collect::<Vec<_>>(), out),
        // A call the engine cannot vouch gives one value ([`crate::mysql_keys::vouched`]) is called
        // again where its column is read, after the test, and may give NULL there.
        Expr::Function(f) if !crate::mysql_keys::vouched(f) || matches!(f.args, ast::FunctionArguments::Subquery(_)) => false,
        // A window's call reads its partition's rows, a subquery's own, in the order it gives them.
        Expr::Function(f) if f.over.is_some() => match &f.over {
            Some(ast::WindowType::WindowSpec(spec)) => {
                let (mut read, whole) = crate::mysql::call_args(f);
                read.extend(spec.partition_by.iter().chain(spec.order_by.iter().map(|key| &key.expr)));
                all(&read, out) && (whole || crate::mysql::builtin(f) == "count")
            }
            _ => false,
        },
        Expr::Function(f) => {
            let (mut read, whole) = crate::mysql::call_args(f);
            let Some(clauses) = crate::mysql::clause_exprs(f) else { return false };
            read.extend(clauses);
            // `count(*)` names no column.
            all(&read, out) && (whole || crate::mysql::AGGREGATES.contains(&crate::mysql::builtin(f).as_str()))
        }
        _ => false,
    }
}

/// Whether a subquery reads no table, so that MySQL folds it into the expression around it, as it
/// does a VALUES of one row.
fn folded(q: &Query) -> bool {
    match q.body.as_ref() {
        SetExpr::Select(s) => s.from.is_empty() || crate::mysql::is_dual(s),
        SetExpr::Query(inner) => folded(inner),
        SetExpr::Values(_) => true,
        _ => false,
    }
}

/// Make inner each outer join of `item` whose null-extended side holds a FROM item named in
/// `quals` or in the ON clause of an inner join after it, inside a nested join too; whether any
/// changed. The joins are read from the last, so a join made inner lends its ON clause to the
/// ones before it.
fn reduce_joins(item: &mut TableWithJoins, quals: &[String], scope: &Scope) -> bool {
    let mut quals = quals.to_vec();
    let mut changed = false;
    for i in (0..item.joins.len()).rev() {
        let nulled = match &item.joins[i].join_operator {
            JoinOperator::Left(_) | JoinOperator::LeftOuter(_) => names(&item.joins[i].relation),
            JoinOperator::Right(_) | JoinOperator::RightOuter(_) => {
                let mut left = names(&item.relation);
                for join in &item.joins[..i] {
                    left.extend(names(&join.relation));
                }
                left
            }
            _ => Vec::new(),
        };
        if nulled.iter().any(|n| quals.contains(n)) || paired(&item.joins[i]) {
            if let JoinOperator::Left(c) | JoinOperator::LeftOuter(c) | JoinOperator::Right(c) | JoinOperator::RightOuter(c) = &item.joins[i].join_operator {
                item.joins[i].join_operator = JoinOperator::Inner(c.clone());
                changed = true;
            }
        }
        if let JoinOperator::Join(JoinConstraint::On(on)) | JoinOperator::Inner(JoinConstraint::On(on)) | JoinOperator::StraightJoin(JoinConstraint::On(on)) = &item.joins[i].join_operator {
            quals.extend(qualifiers(on, scope));
        }
        changed |= nested(&mut item.joins[i].relation, &quals, scope);
    }
    changed | nested(&mut item.relation, &quals, scope)
}

/// Whether a LEFT JOIN never null-extends its right side: its ON holds whatever the rows, and the
/// right side is a derived table of exactly one row, which every row of the left side pairs with
/// (`left join (select count(*) as n from posts) c on true`, LATERAL too). It returns what an
/// inner join returns.
fn paired(join: &ast::Join) -> bool {
    match (&join.join_operator, &join.relation) {
        (JoinOperator::Left(JoinConstraint::On(on)) | JoinOperator::LeftOuter(JoinConstraint::On(on)), TableFactor::Derived { subquery, .. }) => always_holds(on) && crate::mysql::exactly_one(subquery).is_ok(),
        _ => false,
    }
}

/// Whether a condition holds whatever the rows: TRUE, or a number other than 0.
fn always_holds(e: &Expr) -> bool {
    match e {
        Expr::Nested(inner) => always_holds(inner),
        Expr::Value(v) => match &v.value {
            ast::Value::Boolean(b) => *b,
            ast::Value::Number(n, _) => n.parse::<f64>().is_ok_and(|n| n != 0.0),
            _ => false,
        },
        _ => false,
    }
}

fn nested(factor: &mut TableFactor, qualifiers: &[String], scope: &Scope) -> bool {
    match factor {
        TableFactor::NestedJoin { table_with_joins, .. } => reduce_joins(table_with_joins, qualifiers, scope),
        _ => false,
    }
}

/// The names a SELECT's FROM items' columns are qualified with, in lower case.
fn from_names(from: &[TableWithJoins]) -> Vec<String> {
    let mut out = Vec::new();
    for item in from {
        out.extend(names(&item.relation));
        for join in &item.joins {
            out.extend(names(&join.relation));
        }
    }
    out
}

/// Whether `name`, in lower case, reaches one of the FROM items `scope` names ([`crate::mysql_names::item`]).
fn names_one(scope: &[String], name: &str) -> bool {
    crate::mysql_names::item(scope.iter().map(String::as_str), name).is_some()
}

/// The names a FROM item's columns are qualified with, in lower case, through its nested joins.
fn names(factor: &TableFactor) -> Vec<String> {
    match factor {
        TableFactor::NestedJoin { table_with_joins, .. } => {
            let mut out = names(&table_with_joins.relation);
            for join in &table_with_joins.joins {
                out.extend(names(&join.relation));
            }
            out
        }
        TableFactor::Table { name, alias, .. } => match alias {
            Some(a) => vec![a.name.value.to_ascii_lowercase()],
            None => match name.0.last() {
                Some(ast::ObjectNamePart::Identifier(i)) => vec![i.value.to_ascii_lowercase()],
                _ => Vec::new(),
            },
        },
        TableFactor::Derived { alias, .. } | TableFactor::TableFunction { alias, .. } | TableFactor::Function { alias, .. } | TableFactor::JsonTable { alias, .. } => alias.iter().map(|a| a.name.value.to_ascii_lowercase()).collect(),
        _ => Vec::new(),
    }
}

/// The projection positions of a plain SELECT whose item is a bare column the WHERE is strict in:
/// such a column is not NULL in a row that passed. So is an item the WHERE is strict in as written
/// that is one value wherever the row computes it ([`one_value`]): `doc->>'$.name'` after `WHERE
/// doc->>'$.name' IS NOT NULL`. Nothing where a wildcard makes the positions
/// unreadable, or where a ROLLUP adds rows with NULL in the grouped columns. A test proves only
/// what reads columns that [`tracks`] their rows, as `views` says of a view's.
pub(crate) fn tested(q: &Query, views: &Views) -> Vec<usize> {
    let SetExpr::Select(select) = q.body.as_ref() else { return Vec::new() };
    let Some(selection) = select.selection.as_ref() else { return Vec::new() };
    if select.projection.iter().any(|i| matches!(i, SelectItem::Wildcard(_) | SelectItem::QualifiedWildcard(..))) || rolls_up(&select.group_by) {
        return Vec::new();
    }
    let scope = Scope::of(q, &select.from, views);
    let tested_exprs: Vec<&Expr> = strict_all(selection).into_iter().filter(|t| column(t).is_none() && scope.reads_tracked(t)).collect();
    let strict: Vec<Vec<String>> = strict_in(selection).into_iter().filter(|c| scope.tracks(c)).collect();
    if strict.is_empty() && tested_exprs.is_empty() {
        return Vec::new();
    }
    let from_names = from_names(&select.from);
    let (mut using, mut natural) = (Vec::new(), false);
    for item in &select.from {
        merged(item, &mut using, &mut natural);
    }
    let same_column = |tested: &[String], read: &[String]| -> bool {
        if tested == read {
            return tested.len() == 1 || names_one(&from_names, &tested[0]);
        }
        // A bare name resolves to exactly one FROM item's column, so that is the one, except a
        // name a USING or NATURAL join merges: the merged column is one side's under a LEFT or
        // RIGHT join, so a test of it proves nothing of the other's own. A test of a side's
        // column proves the merged one, which is NULL only where both sides are.
        let (bare, qualified) = match (tested.len(), read.len()) {
            (1, 2) if natural || using.contains(&tested[0]) => return false,
            (1, 2) => (tested, read),
            (2, 1) => (read, tested),
            _ => return false,
        };
        bare[0] == qualified[1] && names_one(&from_names, &qualified[0])
    };
    select
        .projection
        .iter()
        .enumerate()
        .filter(|(_, item)| match item {
            SelectItem::UnnamedExpr(e) | SelectItem::ExprWithAlias { expr: e, .. } => match column(e) {
                Some(read) => strict.iter().any(|t| same_column(t, &read)),
                None => one_value(e) && reads_column(e) && tested_exprs.iter().any(|t| strip(t) == strip(e)),
            },
            _ => false,
        })
        .map(|(i, _)| i)
        .collect()
}

/// Whether an expression is one value wherever a row computes it: it reads columns and constants
/// through operators, CASE, a cast or a COLLATE alone. A function call claims nothing,
/// since MySQL's catalog says of no built-in whether it is deterministic, and a user variable may
/// be assigned between the WHERE and the select list.
fn one_value(e: &Expr) -> bool {
    match e {
        Expr::Identifier(i) => !i.value.starts_with('@'),
        Expr::CompoundIdentifier(parts) => parts.iter().all(|p| !p.value.starts_with('@')),
        // Every placeholder reads `?` here, so two parameters would look alike.
        Expr::Value(v) => !matches!(v.value, ast::Value::Placeholder(_)),
        Expr::Nested(inner) | Expr::UnaryOp { expr: inner, .. } | Expr::IsNull(inner) | Expr::IsNotNull(inner) | Expr::IsTrue(inner) | Expr::IsFalse(inner) | Expr::Cast { expr: inner, .. } | Expr::Collate { expr: inner, .. } => one_value(inner),
        Expr::BinaryOp { left, right, .. } => one_value(left) && one_value(right),
        Expr::Like { expr, pattern, escape_char, .. } => one_value(expr) && one_value(pattern) && escape_char.as_deref().is_none_or(one_value),
        Expr::RLike { expr, pattern, .. } => one_value(expr) && one_value(pattern),
        Expr::InList { expr, list, .. } => one_value(expr) && list.iter().all(one_value),
        Expr::Between { expr, low, high, .. } => one_value(expr) && one_value(low) && one_value(high),
        Expr::Case { operand, conditions, else_result, .. } => {
            operand.as_deref().is_none_or(one_value) && conditions.iter().all(|c| one_value(&c.condition) && one_value(&c.result)) && else_result.as_deref().is_none_or(one_value)
        }
        _ => false,
    }
}

/// Whether an expression [`one_value`] reads reads a column. A query that aggregates with no GROUP
/// BY returns its one row over no rows, which the WHERE never tested, and only its aggregates may
/// read its FROM: an expression of constants alone is no value of a row the WHERE passed.
fn reads_column(e: &Expr) -> bool {
    match e {
        Expr::Identifier(_) | Expr::CompoundIdentifier(_) => true,
        Expr::Nested(inner) | Expr::UnaryOp { expr: inner, .. } | Expr::IsNull(inner) | Expr::IsNotNull(inner) | Expr::IsTrue(inner) | Expr::IsFalse(inner) | Expr::Cast { expr: inner, .. } | Expr::Collate { expr: inner, .. } => reads_column(inner),
        Expr::BinaryOp { left, right, .. } => reads_column(left) || reads_column(right),
        Expr::Like { expr, pattern, .. } | Expr::RLike { expr, pattern, .. } => reads_column(expr) || reads_column(pattern),
        Expr::InList { expr, list, .. } => reads_column(expr) || list.iter().any(reads_column),
        Expr::Between { expr, low, high, .. } => reads_column(expr) || reads_column(low) || reads_column(high),
        Expr::Case { operand, conditions, else_result, .. } => {
            operand.as_deref().is_some_and(reads_column) || conditions.iter().any(|c| reads_column(&c.condition) || reads_column(&c.result)) || else_result.as_deref().is_some_and(reads_column)
        }
        _ => false,
    }
}

/// The column names USING joins merge, in lower case, and whether a NATURAL join merges any.
fn merged(item: &TableWithJoins, using: &mut Vec<String>, natural: &mut bool) {
    let factor = |f: &TableFactor, using: &mut Vec<String>, natural: &mut bool| {
        if let TableFactor::NestedJoin { table_with_joins, .. } = f {
            merged(table_with_joins, using, natural);
        }
    };
    factor(&item.relation, using, natural);
    for join in &item.joins {
        factor(&join.relation, using, natural);
        let constraint = match &join.join_operator {
            JoinOperator::Join(c) | JoinOperator::Inner(c) | JoinOperator::Left(c) | JoinOperator::LeftOuter(c) | JoinOperator::Right(c) | JoinOperator::RightOuter(c) | JoinOperator::FullOuter(c) | JoinOperator::CrossJoin(c) | JoinOperator::StraightJoin(c) => Some(c),
            _ => None,
        };
        match constraint {
            Some(JoinConstraint::Natural) => *natural = true,
            Some(JoinConstraint::Using(names)) => using.extend(names.iter().filter_map(|n| match n.0.last() {
                Some(ast::ObjectNamePart::Identifier(i)) => Some(i.value.to_ascii_lowercase()),
                _ => None,
            })),
            _ => {}
        }
    }
}

/// Whether a GROUP BY adds super-aggregate rows: WITH ROLLUP, or ROLLUP, CUBE or GROUPING SETS.
/// Such a row aggregates every row, and is there over none.
pub(crate) fn rolls_up(group_by: &GroupByExpr) -> bool {
    let (exprs, modifiers): (&[Expr], &[GroupByWithModifier]) = match group_by {
        GroupByExpr::All(modifiers) => (&[], modifiers),
        GroupByExpr::Expressions(exprs, modifiers) => (exprs, modifiers),
    };
    !modifiers.is_empty() || exprs.iter().any(|e| matches!(e, Expr::Rollup(_) | Expr::Cube(_) | Expr::GroupingSets(_)))
}

/// A bare column reference, as its parts in lower case; not a variable, which the statement may
/// assign between a test and the read.
fn column(e: &Expr) -> Option<Vec<String>> {
    match e {
        _ if crate::mysql::is_variable(e) => None,
        Expr::Nested(inner) => column(inner),
        Expr::Identifier(i) => Some(vec![i.value.to_ascii_lowercase()]),
        Expr::CompoundIdentifier(parts) if parts.len() == 2 => Some(parts.iter().map(|p| p.value.to_ascii_lowercase()).collect()),
        _ => None,
    }
}

/// The columns a predicate at the top of a WHERE is strict in: a row with NULL in one of them does
/// not pass. Under AND, either side's; under OR, the ones every arm is strict in; `IS NOT NULL`,
/// `IS TRUE` and `IS FALSE`; NOT over `IS NULL`; `IN` over a subquery (not `NOT IN`, which an empty
/// subquery makes true for NULL); and every column the test is NULL for ([`nulls_with`]), a bare
/// value taken as a boolean among them.
pub fn strict_in(e: &Expr) -> Vec<Vec<String>> {
    columns(strict_all(e))
}

/// What a predicate is strict in, as [`strict_in`] reads it: its columns, and the expressions on
/// the way to them ([`answering`]), each of which is NULL where the predicate rejects the row.
fn strict_all(e: &Expr) -> Vec<&Expr> {
    match e {
        Expr::Nested(inner) => strict_all(inner),
        Expr::BinaryOp { left, op: BinaryOperator::And, right } => {
            let mut out = strict_all(left);
            for c in strict_all(right) {
                if !out.iter().any(|o| same(o, c)) {
                    out.push(c);
                }
            }
            out
        }
        Expr::BinaryOp { left, op: BinaryOperator::Or, right } => {
            let right = strict_all(right);
            strict_all(left).into_iter().filter(|c| right.iter().any(|r| same(r, c))).collect()
        }
        Expr::UnaryOp { op: UnaryOperator::Not, expr } => match strip(expr) {
            Expr::IsNull(inner) => answering(inner),
            other => answering(other),
        },
        Expr::IsNotNull(inner) | Expr::IsTrue(inner) | Expr::IsFalse(inner) => answering(inner),
        Expr::InSubquery { expr, negated: false, .. } => answering(expr),
        other => answering(other),
    }
}

/// The columns among expressions, each once.
fn columns(exprs: Vec<&Expr>) -> Vec<Vec<String>> {
    let mut out: Vec<Vec<String>> = Vec::new();
    for c in exprs.into_iter().filter_map(column) {
        if !out.contains(&c) {
            out.push(c);
        }
    }
    out
}

/// Whether two expressions are one column, or one expression as written.
fn same(a: &Expr, b: &Expr) -> bool {
    match (column(a), column(b)) {
        (Some(a), Some(b)) => a == b,
        (None, None) => strip(a) == strip(b),
        _ => false,
    }
}

fn strip(e: &Expr) -> &Expr {
    match e {
        Expr::Nested(inner) => strip(inner),
        other => other,
    }
}

/// The columns an expression is NULL for, wherever they are NULL: the column itself, and through
/// an operator or a function, every column an operand that makes it NULL is NULL for. Each was
/// measured on 8.4.11 as the functions of [`STRICT_FUNCTIONS`] were: a comparison but `<=>`,
/// arithmetic, a bitwise operator, XOR, NOT, a sign, `->` and `->>` in their document,
/// `[NOT] LIKE`, `[NOT] REGEXP`, `MEMBER OF`, a cast, CONVERT, COLLATE, an INTERVAL's value, and
/// the forms the parser reads apart: `SUBSTRING`, `TRIM`, `POSITION`, `EXTRACT`, `CEIL` and
/// `FLOOR`. `[NOT] IN` over a list and `[NOT] BETWEEN` are NULL for a NULL value tested, and not
/// for a NULL in the list or a bound: `1 in (1, NULL)` is 1, and `5 between NULL and 1` is 0. AND
/// and OR give a value for NULL (`NULL and 0` is 0), and so do `IS`, `<=>` and a subquery. A CASE
/// is NULL for a column only where each result it can give is, a NULL or NULL for that column, a
/// CASE with no ELSE giving NULL where no WHEN holds: `case when c is null then null else c end`
/// is NULL for `c`, whichever WHEN holds.
pub(crate) fn nulls_with(e: &Expr) -> Vec<Vec<String>> {
    columns(answering(e))
}

/// The columns an expression is NULL for, as [`nulls_with`] reads them, and the expressions on the
/// way to them, itself among them: each is NULL wherever the expression is not.
fn answering(e: &Expr) -> Vec<&Expr> {
    let mut out = vec![e];
    out.extend(reaching(e));
    out
}

/// What [`answering`] reads beneath an expression.
fn reaching(e: &Expr) -> Vec<&Expr> {
    fn all<'e>(exprs: &[&'e Expr]) -> Vec<&'e Expr> {
        exprs.iter().flat_map(|e| answering(e)).collect()
    }
    match e {
        Expr::Nested(inner) => answering(inner),
        Expr::Identifier(_) | Expr::CompoundIdentifier(_) => Vec::new(),
        Expr::BinaryOp {
            left,
            op:
                BinaryOperator::Eq
                | BinaryOperator::NotEq
                | BinaryOperator::Lt
                | BinaryOperator::Gt
                | BinaryOperator::LtEq
                | BinaryOperator::GtEq
                | BinaryOperator::Plus
                | BinaryOperator::Minus
                | BinaryOperator::Multiply
                | BinaryOperator::Divide
                | BinaryOperator::Modulo
                | BinaryOperator::MyIntegerDivide
                | BinaryOperator::BitwiseAnd
                | BinaryOperator::BitwiseOr
                | BinaryOperator::BitwiseXor
                | BinaryOperator::PGBitwiseShiftLeft
                | BinaryOperator::PGBitwiseShiftRight
                | BinaryOperator::Xor
                | BinaryOperator::Regexp,
            right,
        } => all(&[&**left, &**right]),
        Expr::BinaryOp { left, op: BinaryOperator::Arrow | BinaryOperator::LongArrow, .. } => answering(left),
        Expr::UnaryOp { op: UnaryOperator::Not | UnaryOperator::Minus | UnaryOperator::BitwiseNot, expr } => answering(expr),
        Expr::Like { expr, pattern, any: false, .. } | Expr::RLike { expr, pattern, .. } => all(&[&**expr, &**pattern]),
        Expr::InList { expr, .. } | Expr::Between { expr, .. } => answering(expr),
        Expr::MemberOf(m) => all(&[&*m.value, &*m.array]),
        Expr::Cast { expr, .. } | Expr::Collate { expr, .. } | Expr::Convert { expr, .. } | Expr::Extract { expr, .. } | Expr::Ceil { expr, .. } | Expr::Floor { expr, .. } if !floating_cast(expr) => answering(expr),
        Expr::Interval(i) => answering(&i.value),
        Expr::Substring { expr, substring_from, substring_for, .. } => {
            let mut out = answering(expr);
            out.extend(substring_from.iter().chain(substring_for).flat_map(|x| answering(x)));
            out
        }
        Expr::Trim { expr, trim_what, trim_characters: None, .. } => {
            let mut out = answering(expr);
            out.extend(trim_what.iter().flat_map(|x| answering(x)));
            out
        }
        Expr::Position { expr, r#in } => all(&[&**expr, &**r#in]),
        Expr::Case { conditions, else_result, .. } => {
            fn null(e: &Expr) -> bool {
                match strip(e) {
                    Expr::Value(v) => v.value == ast::Value::Null,
                    Expr::Cast { expr, .. } => null(expr),
                    _ => false,
                }
            }
            // Each result's, but a NULL's, which is NULL for every one.
            let results: Vec<Vec<&Expr>> = conditions.iter().map(|c| &c.result).chain(else_result.as_deref()).filter(|r| !null(r)).map(|r| answering(r)).collect();
            match results.split_first() {
                Some((first, rest)) => first.iter().copied().filter(|c| rest.iter().all(|r| r.iter().any(|x| same(x, c)))).collect(),
                None => Vec::new(),
            }
        }
        Expr::Function(f) if f.over.is_none() && f.filter.is_none() && f.within_group.is_empty() => match &f.args {
            ast::FunctionArguments::List(list) if list.duplicate_treatment.is_none() && list.clauses.is_empty() => {
                let count = list.args.len();
                let Some(strict) = strict_args(&crate::mysql::builtin(f), count) else { return Vec::new() };
                list.args
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| match strict {
                        Every => true,
                        At(positions) => positions.contains(i),
                        Last => i + 1 == count,
                    })
                    .flat_map(|(_, a)| match a {
                        ast::FunctionArg::Unnamed(ast::FunctionArgExpr::Expr(x)) if !floating_cast(x) => answering(x),
                        _ => Vec::new(),
                    })
                    .collect()
            }
            _ => Vec::new(),
        },
        _ => Vec::new(),
    }
}

/// Whether an expression is a CAST or CONVERT to DOUBLE, FLOAT or REAL, which MySQL reads as a zero
/// time where it reads a time from one that is NULL: measured on 8.4.11, `second(cast(NULL as
/// double))` is 0, `extract(second from …)` too, and `cast(… as time)` of one is `00:00:00`, in 18
/// of the date and time functions of [`STRICT_FUNCTIONS`] (and with no NO_ZERO_DATE in the mode,
/// those that give a date). So does what may give one back as it is: a CASE, an IF or a unary
/// plus. Read through any other operator it is NULL (`second(-cast(NULL as double))`). Rather than
/// keep a list of the functions that read a time, which a release may lengthen, [`answering`]
/// follows no call or cast into one, an operator's operand still.
fn floating_cast(e: &Expr) -> bool {
    use ast::DataType as T;
    let floating = |t: &T| matches!(t, T::Float(_) | T::FloatUnsigned(_) | T::Float4 | T::Float8 | T::Float32 | T::Float64 | T::Real | T::RealUnsigned | T::Double(_) | T::DoubleUnsigned(_) | T::DoublePrecision | T::DoublePrecisionUnsigned);
    match strip(e) {
        Expr::Cast { data_type, .. } | Expr::Convert { data_type: Some(data_type), .. } => floating(data_type),
        Expr::Case { conditions, else_result, .. } => conditions.iter().map(|c| &c.result).chain(else_result.as_deref()).any(floating_cast),
        Expr::UnaryOp { op: UnaryOperator::Plus, expr } => floating_cast(expr),
        Expr::Function(f) if crate::mysql::builtin(f) == "if" => crate::mysql::call_args(f).0.into_iter().skip(1).any(floating_cast),
        _ => false,
    }
}

/// The aggregates that, as window functions, are NULL only where no non-null value reaches the
/// frame: over a frame that holds the current row they are as NULL as their argument there.
const WINDOW_FOLLOWING: &[&str] = &["sum", "avg", "min", "max"];
/// The aggregates that are NULL only over no rows: over a frame that holds the current row they
/// are an array or an object, NULL inputs and all (a NULL key is an error).
const WINDOW_NEVER_NULL: &[&str] = &["json_arrayagg", "json_objectagg"];

/// What a window call says of its result column, where its frame always holds the current row.
#[derive(Debug, PartialEq)]
pub(crate) enum Windowed<'a> {
    /// As NULL as this argument on the current row.
    Follows(&'a Expr),
    /// Never NULL.
    Always,
}

/// What a select-list item of a plain SELECT says of its column when it is an aggregate called as
/// a window function whose frame always holds the current row ([`frame_holds_current_row`]):
/// `sum`, `avg`, `min` and `max` follow their argument, and `json_arrayagg` and `json_objectagg`
/// are never NULL. `None` for anything else, a call with DISTINCT or a FILTER among them.
pub(crate) fn windowed<'a>(e: &'a Expr, named: &[ast::NamedWindowDefinition]) -> Option<Windowed<'a>> {
    let e = strip(e);
    let Expr::Function(f) = e else { return None };
    let over = f.over.as_ref()?;
    if f.filter.is_some() || !f.within_group.is_empty() || f.null_treatment.is_some() {
        return None;
    }
    let ast::FunctionArguments::List(list) = &f.args else { return None };
    if list.duplicate_treatment.is_some() || !list.clauses.is_empty() {
        return None;
    }
    let args: Vec<&Expr> = list
        .args
        .iter()
        .map(|a| match a {
            ast::FunctionArg::Unnamed(ast::FunctionArgExpr::Expr(x)) => Some(x),
            _ => None,
        })
        .collect::<Option<_>>()?;
    let name = crate::mysql::builtin(f);
    if !frame_holds_current_row(over, named) {
        return None;
    }
    match (name.as_str(), args.as_slice()) {
        (n, [arg]) if WINDOW_FOLLOWING.contains(&n) => Some(Windowed::Follows(arg)),
        ("json_arrayagg", [_]) | ("json_objectagg", [_, _]) if WINDOW_NEVER_NULL.contains(&name.as_str()) => Some(Windowed::Always),
        _ => None,
    }
}

/// Whether the frame of an OVER clause always holds the current row, given the SELECT's WINDOW
/// clause. No frame clause is the whole partition, or with ORDER BY every row up to the current
/// row's last peer. A ROWS frame that starts UNBOUNDED PRECEDING, `n PRECEDING` or at CURRENT ROW
/// and ends at CURRENT ROW, `n FOLLOWING` or UNBOUNDED FOLLOWING holds it, and so does a RANGE
/// frame whose bounds are unbounded or CURRENT ROW. A start `n FOLLOWING` or an end `n PRECEDING`
/// can leave the row out, and so can a RANGE frame with an offset: measured on 8.4, over a
/// DATETIME that holds a zero date, `range between interval 1 day preceding and interval 1 day
/// following` finds no row for any row whose date is not NULL. A window named in the OVER clause,
/// alone or as the base of a definition, lends its frame where the definition has none of its own.
pub(crate) fn frame_holds_current_row(over: &ast::WindowType, named: &[ast::NamedWindowDefinition]) -> bool {
    let mut spec = match over {
        ast::WindowType::WindowSpec(spec) => spec,
        ast::WindowType::NamedWindow(name) => match lookup(name, named) {
            Some(spec) => spec,
            None => return false,
        },
    };
    // Every step names a window defined before it, so the walk ends; the bound guards a WINDOW
    // clause the server would refuse.
    for _ in 0..=named.len() {
        if let Some(frame) = &spec.window_frame {
            return holds_current_row(frame);
        }
        match &spec.window_name {
            None => return true,
            Some(name) => match lookup(name, named) {
                Some(base) => spec = base,
                None => return false,
            },
        }
    }
    false
}

/// The definition of the window of this name in a WINDOW clause, following a definition that is
/// another window's name alone (`w2 AS w1`).
fn lookup<'a>(name: &ast::Ident, named: &'a [ast::NamedWindowDefinition]) -> Option<&'a ast::WindowSpec> {
    let mut name = name;
    for _ in 0..=named.len() {
        let ast::NamedWindowDefinition(_, expr) = named.iter().find(|ast::NamedWindowDefinition(n, _)| n.value.eq_ignore_ascii_case(&name.value))?;
        match expr {
            ast::NamedWindowExpr::WindowSpec(spec) => return Some(spec),
            ast::NamedWindowExpr::NamedWindow(other) => name = other,
        }
    }
    None
}

fn holds_current_row(frame: &ast::WindowFrame) -> bool {
    use ast::{WindowFrameBound as B, WindowFrameUnits as U};
    let offset = |b: &B| matches!(b, B::Preceding(Some(_)) | B::Following(Some(_)));
    let start = matches!(frame.start_bound, B::Preceding(_) | B::CurrentRow);
    let end = matches!(frame.end_bound, None | Some(B::CurrentRow | B::Following(_)));
    let ranged = match frame.units {
        U::Rows => true,
        U::Range => !offset(&frame.start_bound) && !frame.end_bound.as_ref().is_some_and(offset),
        U::Groups => false,
    };
    start && end && ranged
}

/// The statement with each select-list item that is a window call [`windowed`] finds following
/// its argument written as that argument, and the positions of those items and of the ones never
/// NULL: prepared, the copy's flag for such an item is the argument's on the current row, under
/// the same FROM, WHERE and GROUP BY. `None` for anything but a plain SELECT with such an item,
/// where a wildcard makes the positions unreadable, and under a ROLLUP, whose summary rows the
/// window reads too: the server's flags there are left as they are.
pub(crate) fn window_probe(q: &Query) -> Option<(Query, Vec<usize>, Vec<usize>)> {
    let SetExpr::Select(select) = q.body.as_ref() else { return None };
    if select.projection.iter().any(|i| matches!(i, SelectItem::Wildcard(_) | SelectItem::QualifiedWildcard(..))) || rolls_up(&select.group_by) {
        return None;
    }
    let (mut follows, mut always) = (Vec::new(), Vec::new());
    let mut projection = select.projection.clone();
    for (i, item) in select.projection.iter().enumerate() {
        let (SelectItem::UnnamedExpr(e) | SelectItem::ExprWithAlias { expr: e, .. }) = item else { continue };
        match windowed(e, &select.named_window) {
            Some(Windowed::Follows(arg)) => {
                follows.push(i);
                match &mut projection[i] {
                    SelectItem::UnnamedExpr(e) | SelectItem::ExprWithAlias { expr: e, .. } => *e = arg.clone(),
                    _ => {}
                }
            }
            Some(Windowed::Always) => always.push(i),
            None => {}
        }
    }
    if follows.is_empty() && always.is_empty() {
        return None;
    }
    let mut probe = q.clone();
    if let SetExpr::Select(select) = probe.body.as_mut() {
        select.projection = projection;
    }
    Some((probe, follows, always))
}

/// What an aggregate call, not a window call, says of its value over a group that holds a row
/// ([`input`]): `sum`, `avg`, `min` and `max` (DISTINCT or not) follow their argument over the
/// group's rows, and `json_arrayagg` and `json_objectagg` are never NULL. Over no rows each is
/// NULL. `None` for anything else.
pub(crate) fn grouped_aggregate(e: &Expr) -> Option<Windowed<'_>> {
    let Expr::Function(f) = strip(e) else { return None };
    if f.over.is_some() || f.filter.is_some() || !f.within_group.is_empty() || f.null_treatment.is_some() {
        return None;
    }
    let ast::FunctionArguments::List(list) = &f.args else { return None };
    if !list.clauses.is_empty() {
        return None;
    }
    let args: Vec<&Expr> = list
        .args
        .iter()
        .map(|a| match a {
            ast::FunctionArg::Unnamed(ast::FunctionArgExpr::Expr(x)) => Some(x),
            _ => None,
        })
        .collect::<Option<_>>()?;
    let name = crate::mysql::builtin(f);
    match (name.as_str(), args.as_slice()) {
        (n, [arg]) if WINDOW_FOLLOWING.contains(&n) => Some(Windowed::Follows(arg)),
        ("json_arrayagg", [_]) | ("json_objectagg", [_, _]) if list.duplicate_treatment.is_none() => Some(Windowed::Always),
        _ => None,
    }
}

/// What every group a SELECT's aggregates read holds, in each row the SELECT returns ([`input`]).
#[derive(Default)]
pub(crate) struct Input<'a> {
    /// Whether the group holds a row: over none, `sum`, `avg`, `min`, `max`, `json_arrayagg` and
    /// `json_objectagg` are NULL and `count` is 0.
    pub(crate) rows: bool,
    /// Arguments the HAVING's aggregates read, as it writes them, that the group holds a row where
    /// they are not NULL: a `sum`, `avg`, `min` or `max` of one is not NULL. Each is matched as
    /// written: on a server that keeps the case of names, `t.x` and `T.x` are two tables' columns.
    values: Vec<&'a Expr>,
}

/// What every group a SELECT's own aggregates read holds ([`Input`]). Each group of a plain GROUP
/// BY is formed from rows, and so is the one group of an aggregate with no FROM and no WHERE, over
/// its one row. A HAVING lets through only the groups its test is true of: one strict in an
/// aggregate NULL over no rows ([`strict_all`], [`grouped_aggregate`]) keeps only groups with a row
/// where that aggregate's argument is not NULL, and a comparison of `count` with a number that
/// leaves out 0 keeps only groups with a row where its arguments are not NULL; either term of an
/// AND keeps what it keeps, and an OR what both its terms keep. A ROLLUP's summary rows are left
/// to the server's flags, as [`grouped_probe`] leaves them. It says nothing of the rows the SELECT
/// returns, which a HAVING may leave none of. The aggregates the HAVING calls are taken for the
/// SELECT's own, as they are in a statement's SELECT and in the query of a derived table analyzed
/// alone, where a column of a query around it does not prepare; in a scalar subquery one that
/// reads only the outer query's columns is the outer query's.
pub(crate) fn input(s: &ast::Select) -> Input<'_> {
    if !matches!(s.group_by, GroupByExpr::Expressions(..)) || rolls_up(&s.group_by) {
        return Input::default();
    }
    let kept = s.having.as_ref().map(kept).unwrap_or_default();
    let alone = (s.from.is_empty() || crate::mysql::is_dual(s)) && s.selection.is_none();
    Input { rows: kept.rows || grouped(&s.group_by) || alone, values: kept.values }
}

/// What a HAVING keeps of the groups ([`input`]).
fn kept(having: &Expr) -> Input<'_> {
    match strip(having) {
        Expr::BinaryOp { left, op: BinaryOperator::And, right } => {
            let (mut left, right) = (kept(left), kept(right));
            left.values.extend(right.values);
            Input { rows: left.rows || right.rows, values: left.values }
        }
        Expr::BinaryOp { left, op: BinaryOperator::Or, right } => {
            let (left, right) = (kept(left), kept(right));
            Input { rows: left.rows && right.rows, values: left.values.into_iter().filter(|v| right.values.iter().any(|r| strip(r) == strip(v))).collect() }
        }
        test => {
            let mut out = Input::default();
            if let Some(args) = counted(test) {
                out.rows = true;
                out.values = args;
            }
            for e in strict_all(test) {
                match grouped_aggregate(e) {
                    Some(Windowed::Follows(arg)) => {
                        out.rows = true;
                        out.values.push(arg);
                    }
                    Some(Windowed::Always) => out.rows = true,
                    None => {}
                }
            }
            out
        }
    }
}

/// The arguments of a built-in `count` a test compares with a number, where the test is false of
/// the 0 it counts over no rows (`count(*) > 0`, `1 <= count(x)`, `count(x) <> 0`, `count(x)
/// between 1 and 5`): none for `count(*)`, whose rows are any. `None` for any other test.
fn counted(test: &Expr) -> Option<Vec<&Expr>> {
    let number = |e: &Expr| match strip(e) {
        Expr::Value(v) => match &v.value {
            ast::Value::Number(n, _) => n.parse::<u64>().ok(),
            _ => None,
        },
        _ => None,
    };
    let (args, true_of_none) = match test {
        Expr::BinaryOp { left, op, right } => {
            let (args, left, right) = match (count_args(left), count_args(right)) {
                (Some(args), None) => (args, 0, number(right)?),
                (None, Some(args)) => (args, number(left)?, 0),
                _ => return None,
            };
            let holds = match op {
                BinaryOperator::Gt => left > right,
                BinaryOperator::GtEq => left >= right,
                BinaryOperator::Lt => left < right,
                BinaryOperator::LtEq => left <= right,
                BinaryOperator::Eq | BinaryOperator::Spaceship => left == right,
                BinaryOperator::NotEq => left != right,
                _ => return None,
            };
            (args, holds)
        }
        Expr::Between { expr, negated, low, high } => {
            let (args, low, _) = (count_args(expr)?, number(low)?, number(high)?);
            (args, (low == 0) != *negated)
        }
        _ => return None,
    };
    (!true_of_none).then_some(args)
}

/// The arguments of a call of the built-in aggregate `count`, none for `count(*)`; `None` for
/// anything else, a window call among them.
fn count_args(e: &Expr) -> Option<Vec<&Expr>> {
    let Expr::Function(f) = strip(e) else { return None };
    if crate::mysql::builtin(f) != "count" || f.over.is_some() || f.filter.is_some() || !f.within_group.is_empty() || f.null_treatment.is_some() {
        return None;
    }
    let ast::FunctionArguments::List(list) = &f.args else { return None };
    if !list.clauses.is_empty() {
        return None;
    }
    list.args
        .iter()
        .filter_map(|a| match a {
            ast::FunctionArg::Unnamed(ast::FunctionArgExpr::Wildcard) => None,
            ast::FunctionArg::Unnamed(ast::FunctionArgExpr::Expr(x)) => Some(Some(x)),
            _ => Some(None),
        })
        .collect()
}

impl Input<'_> {
    /// Whether the group holds a row where `arg`, an argument of an aggregate of the select list,
    /// is not NULL: the HAVING's argument is the same, and reads the same value in both places. So
    /// it must be [`one_value`], and read only columns that [`tracks`] their rows, as `scope` says:
    /// never one a merged table recomputes at each read, nor a constant MySQL folds on a row an
    /// outer join null-extends, where measured on 8.4 `count(p.m) > 0` passes with `count(p.m)`
    /// 0 beside it. A name inside an aggregate of the HAVING reads a column of the FROM wherever
    /// one has it, as one of the select list does, and a column of the select list only where
    /// none has (measured on 8.0.46, 8.4.11 and 26.7.0), so an alias of the name hides nothing.
    fn holds(&self, arg: &Expr, scope: &Scope) -> bool {
        self.values.iter().any(|v| strip(v) == strip(arg)) && one_value(arg) && scope.reads_tracked(arg)
    }
}

/// For a SELECT whose every group holds a row ([`input`]): the statement that selects, from the
/// same FROM and WHERE with no GROUP BY, the argument of each select-list item
/// [`grouped_aggregate`] finds following its argument, one column each, beside the positions of
/// those items and of the ones never NULL. Prepared, the copy's flag for a column is the
/// argument's on every row a group aggregates, read from the rows before they are grouped as the
/// aggregate reads them. An item whose argument the HAVING holds a value of ([`Input::holds`])
/// is never NULL, and needs no column. `None` for anything but a plain SELECT whose groups hold a
/// row and that has such an item, and where a wildcard makes the positions unreadable. `views`
/// says what a column read through a view is.
pub(crate) fn grouped_probe(q: &Query, views: &Views) -> Option<(Query, Vec<usize>, Vec<usize>)> {
    let SetExpr::Select(select) = q.body.as_ref() else { return None };
    let input = input(select);
    if !input.rows || select.projection.iter().any(|i| matches!(i, SelectItem::Wildcard(_) | SelectItem::QualifiedWildcard(..))) {
        return None;
    }
    let scope = Scope::of(q, &select.from, views);
    let (mut follows, mut always, mut args) = (Vec::new(), Vec::new(), Vec::new());
    for (i, item) in select.projection.iter().enumerate() {
        let (SelectItem::UnnamedExpr(e) | SelectItem::ExprWithAlias { expr: e, .. }) = item else { continue };
        match grouped_aggregate(e) {
            Some(Windowed::Follows(arg)) if input.holds(arg, &scope) => always.push(i),
            Some(Windowed::Follows(arg)) => {
                follows.push(i);
                args.push(SelectItem::UnnamedExpr(arg.clone()));
            }
            Some(Windowed::Always) => always.push(i),
            None => {}
        }
    }
    if follows.is_empty() && always.is_empty() {
        return None;
    }
    let mut probe = q.clone();
    probe.order_by = None;
    probe.limit_clause = None;
    probe.locks.clear();
    if let SetExpr::Select(select) = probe.body.as_mut() {
        select.projection = args;
        select.distinct = None;
        select.group_by = GroupByExpr::Expressions(Vec::new(), Vec::new());
        select.having = None;
        select.named_window.clear();
        select.qualify = None;
    }
    Some((probe, follows, always))
}

/// Whether a SELECT has a plain GROUP BY, where every group is formed from rows.
pub(crate) fn grouped(group_by: &GroupByExpr) -> bool {
    matches!(group_by, GroupByExpr::Expressions(exprs, _) if !exprs.is_empty()) && !rolls_up(group_by)
}

#[cfg(test)]
mod tests {
    use super::*;
    use syntax::mysql::ast::Statement;

    fn query(sql: &str) -> Query {
        match crate::mysql::parse_default(sql).unwrap().pop() {
            Some(Statement::Query(q)) => *q,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_check_holds_a_column_the_where_settles_its_other_branches_for() {
        // As MySQL 8.4 prints them in `information_schema.check_constraints`, each quote escaped once
        // more, under a session whose character set was latin1.
        let checks = [
            ("tokens", r"((`kind` <> _latin1\'service\') or (`name` is not null))"),
            ("tokens", r"((`kind` not in (_latin1\'user\',_latin1\'refresh\')) or (`user_id` is not null))"),
            ("members", "((0 = `active`) or (`note` is not null))"),
            ("members", "((0 <> `active`) or (`reason` is not null))"),
            ("members", "((`deleted_at` is null) or (`deleted_by` is not null))"),
            ("members", "(`nick` is not null)"),
            ("perks", "((`tier` = 0) or (`perk` is not null))"),
            ("perks", r"((`label` <> _utf8mb4\'x\') or (`perk` is not null))"),
        ];
        // Each table's columns as the definition lists them beside its CHECKs: a data type, and
        // `extra`, which marks a virtual generated column.
        let columns = [
            ("tokens", "kind", "varchar", ""), ("tokens", "name", "varchar", ""), ("tokens", "user_id", "int", ""),
            ("members", "active", "tinyint", ""), ("members", "note", "varchar", ""), ("members", "reason", "varchar", ""), ("members", "deleted_at", "datetime", ""), ("members", "deleted_by", "varchar", ""), ("members", "nick", "varchar", ""),
            ("perks", "tier", "int", ""), ("perks", "perk", "varchar", ""), ("perks", "label", "varchar", "VIRTUAL GENERATED"),
        ];
        // One row per table, its definition as the text of a JSON object, as the server sends it.
        let rows: Vec<Vec<serde_json::Value>> = ["tokens", "members", "perks"]
            .into_iter()
            .map(|table| {
                let checks: Vec<&str> = checks.iter().filter(|(t, _)| *t == table).map(|(_, c)| *c).collect();
                let columns: Vec<serde_json::Value> = columns.iter().filter(|(t, ..)| *t == table).map(|(_, n, d, x)| serde_json::json!({ "n": n, "t": d, "x": x })).collect();
                vec![serde_json::json!(table), serde_json::Value::Null, serde_json::json!("app"), serde_json::json!(serde_json::json!({ "checks": checks, "columns": columns }).to_string())]
            })
            .collect();
        // A server that keeps names' case: `Tokens` is another table than `tokens`, with no CHECK.
        let named = crate::mysql_names::Answers(["tokens", "members", "perks"].into_iter().map(|t| (t.to_string(), vec![t.to_string()])).chain([("Tokens".to_string(), Vec::new())]).collect());
        let held = |sql: &str| checked(&query(sql), &rows, &named);
        assert_eq!(held("select id, name, user_id from tokens where kind = 'service'"), [1]);
        assert_eq!(held("select t.user_id, t.name from tokens t where 'refresh' = t.kind"), [0]);
        assert_eq!(held("select note, reason, deleted_by, nick from members where active and deleted_at > ?"), [0, 2, 3]);
        assert_eq!(held("select note, reason from members where not active"), [1]);
        assert_eq!(held("select perk from perks where tier = 2"), [0]);
        assert!(held("select perk from perks where tier = 0").is_empty());
        assert!(held("select perk from perks where label = 'x'").is_empty());
        assert!(held("select name from tokens where kind = ?").is_empty());
        // A binary string compares bytes where the CHECK compares by the column's collation.
        assert!(held("select name from tokens where kind = _binary'service'").is_empty());
        assert!(held("select m.nick from tokens t left join members m on m.id = t.id").is_empty());
        assert!(held("with tokens as (select 'service' as kind, null as name) select name from tokens where kind = 'service'").is_empty());
        assert!(held("select name from Tokens where kind = 'service'").is_empty());
        // A list's one collation is any element's COLLATE, and a WITH query may go by a table's name
        // in another case past ASCII.
        let collated = crate::mysql::parse_expr("(`kind` not in (_utf8mb4'user',(_utf8mb4'x' collate utf8mb4_bin)))").unwrap();
        assert_eq!(Atom::read(&collated), Atom::Other);
        assert!(checked_tables(&query("with Äpfel as (select 'service' as kind, null as name) select name from äpfel where kind = 'service'")).is_empty());
        // A list that reads no column asks for no CHECK.
        assert!(checked_tables(&query("select count(*) from tokens where kind = 'service'")).is_empty());
        assert_eq!(checked_tables(&query("select name from tokens t join perks p on p.id = t.id")), ["perks", "tokens"]);
        // With `lower_case_table_names` 0, `T` is the derived table, not `t`.
        assert!(held("select T.name from tokens t join (select id, kind, name from perks) T on T.id = t.id where T.kind = 'service'").is_empty());
    }

    /// No name a view's.
    fn none() -> Views<'static> {
        Views::over(Box::leak(Box::new(crate::mysql::Views::default())))
    }

    fn reduced(sql: &str) -> Option<String> {
        reduce(&query(sql), &none()).map(|q| q.to_string())
    }

    fn strict(test: &str) -> Vec<String> {
        let q = query(&format!("select 1 from t where {test}"));
        let SetExpr::Select(s) = q.body.as_ref() else { unreachable!() };
        strict_in(s.selection.as_ref().unwrap()).into_iter().map(|c| c.join(".")).collect()
    }

    #[test]
    fn a_call_the_session_answers_with_a_function_of_its_own_is_strict_in_nothing() {
        // MySQL 9.6 moved md5 out of the server, where a stored function of the name may answer.
        let sql = "select u.name from posts p left join users u on u.id = p.user_id where md5(u.email) is not null";
        assert!(reduced(sql).is_some());
        assert_eq!(crate::mysql::with_not_builtin(&["md5"], || reduced(sql)), None);
        assert_eq!(crate::mysql::with_not_builtin(&["md5"], || strict("md5(p.a) = 'x' and lower(p.b) = 'y'")), ["p.b"]);
    }

    #[test]
    fn a_test_proves_a_merged_table_s_row_only_through_a_column_that_tracks_it() {
        // MySQL merges the derived table, and a column it computes may be a constant to MySQL,
        // which it reads on a null-extended row too: every one of these returns the users with
        // no post, with NULL in `p.m`.
        let join = "from users u left join";
        for sql in [
            format!("select p.m {join} (select user_id, 1 + 1 as m from posts) p on p.user_id = u.id where p.m is not null"),
            format!("select p.m {join} (select user_id, 2 as m from posts) p on p.user_id = u.id where u.id = p.m"),
            format!("select p.m {join} (select user_id, cast(? as signed) as m from posts) p on p.user_id = u.id where p.m > 0"),
            format!("select p.m {join} (select user_id, (select max(id) from posts) as m from posts) p on p.user_id = u.id where u.id = p.m"),
            format!("select p.m {join} (select user_id, (id is null) as m from posts) p on p.user_id = u.id where p.m is not null"),
            format!("select p.m {join} (select user_id, isnull(title) as m from posts) p on p.user_id = u.id where p.m is not null"),
            format!("select p.m {join} lateral (select user_id, u.id as m from posts) p on p.user_id = u.id where p.m is not null"),
            format!("select p.m {join} lateral (select user_id, email as m from posts) p on p.user_id = u.id where p.m is not null"),
            // Through a WITH query, a derived table inside one, a wildcard, renamed columns and
            // parentheses.
            format!("with c as (select user_id, 1 + 1 as m from posts) select c.m {join} c on c.user_id = u.id where c.m is not null"),
            format!("select p.m {join} (select user_id, m from (select user_id, 1 + 1 as m from posts) x) p on p.user_id = u.id where p.m is not null"),
            format!("select p.m {join} (select * from (select user_id, 1 + 1 as m from posts) x) p on p.user_id = u.id where p.m is not null"),
            format!("select p.m {join} (select user_id, 1 + 1 from posts) p (user_id, m) on p.user_id = u.id where p.m is not null"),
            format!("select p.m {join} ((select user_id, 1 + 1 as m from posts)) p on p.user_id = u.id where p.m is not null"),
            // A join inside the merged table null-extends the row the column is read from.
            format!("select p.m from (select u.id, x.m from users u left join (select user_id, 1 + 1 as m from posts) x on x.user_id = u.id) p where p.m is not null"),
            // An inner join's ON is a test too.
            format!("select p.m, w.id {join} (select user_id, 1 + 1 as m from posts) p on p.user_id = u.id join users w on w.id = p.m"),
            // MySQL merges a table whose select list holds a subquery, and one a WITH of the
            // name of the table it reads, which no RECURSIVE makes read itself.
            format!("select p.m {join} (select user_id, (select count(*) from posts) as m from posts) p on p.user_id = u.id where p.m is not null"),
            format!("with posts as (select user_id, 2 as m from posts) select p.m {join} posts p on p.user_id = u.id where u.id = p.m"),
            // One that gives a value for a NULL row, which a date or time is read from all the same.
            format!("select p.m {join} (select user_id, coalesce(at, '2020-01-01') as m from posts) p on p.user_id = u.id where year(p.m) = 2020"),
            format!("select p.m {join} (select user_id, case when at is null then now() else at end as m from posts) p on p.user_id = u.id where p.m is not null"),
            format!("select p.m {join} (select id, match (title) against ('a') as m from posts) p on p.id = u.id where p.m > 0"),
            // SELECT ALL is merged, as a SELECT that says nothing is.
            format!("select p.m {join} (select all user_id, 1 + 1 as m from posts) p on p.user_id = u.id where p.m is not null"),
        ] {
            assert_eq!(reduced(&sql), None, "{sql}");
            assert_eq!(tested(&query(&sql), &none()), Vec::<usize>::new(), "{sql}");
        }
        // A column read as it is tracks its row, and so does one computed from a column of the row
        // outside an IS NULL, and every column of a table MySQL materializes, which DISTINCT, GROUP
        // BY, an aggregate or LIMIT makes it.
        for sql in [
            format!("select p.m {join} (select user_id, user_id + 1 as m from posts) p on p.user_id = u.id where p.m is not null"),
            format!("select p.m {join} (select user_id, (id is null) + id as m from posts) p on p.user_id = u.id where p.m is not null"),
            format!("select p.m {join} (select user_id, 1 + 1 as m from posts) p on p.user_id = u.id where p.user_id is not null"),
            format!("select p.m {join} (select user_id, user_id as m from posts) p on p.user_id = u.id where p.m is not null"),
            format!("select p.m {join} (select user_id, count(*) as m from posts group by user_id) p on p.user_id = u.id where p.m > 0"),
            format!("select p.m {join} (select distinct user_id, 1 as m from posts) p on p.user_id = u.id where p.m is not null"),
            format!("select p.m {join} (select user_id, 1 + 1 as m from posts limit 10) p on p.user_id = u.id where p.m is not null"),
            format!("select p.m {join} (select user_id, case when row_number() over (partition by user_id order by id) = 1 then 1 else 0 end as m from posts) p on p.user_id = u.id where p.m = 1"),
            format!("select p.m {join} (select user_id, row_number() over (partition by user_id order by id) in (select id from users) as m from posts) p on p.user_id = u.id where p.m is not null"),
            format!("with c as (select user_id, title as m from posts) select c.m {join} c on c.user_id = u.id where c.m is not null"),
            format!("with recursive c (user_id, m) as (select 1, 1 union all select user_id + 1, 1 from c where user_id < 3) select c.m {join} c on c.user_id = u.id where c.m is not null"),
            format!("with recursive c as (select user_id, 1 + 1 as m from posts) select c.m {join} c on c.user_id = u.id where c.user_id is not null"),
        ] {
            assert!(reduced(&sql).is_some(), "{sql}");
        }
        // Inside a LATERAL table a bare name may be the enclosing query's, through the queries
        // nested in it too; a WITH query's name a server that keeps case may read as another's,
        // and a bare name of a column the table names by its text, prove nothing.
        for sql in [
            format!("select p.m {join} lateral (select user_id, x.m from (select user_id, name as m from posts) x) p on p.user_id = u.id where p.m is not null"),
            format!("select p.m {join} lateral (with x as (select user_id, name as m from posts) select user_id, x.m from x) p on p.user_id = u.id where p.m is not null"),
            format!("with P as (select user_id, 1 + 1 as m from posts), p as (select user_id, id as m from posts) select x.m {join} P x on x.user_id = u.id where x.m is not null"),
        ] {
            assert_eq!(reduced(&sql), None, "{sql}");
        }
        assert_eq!(tested(&query(&format!("select u.id, `1 + 1` as m {join} (select user_id, 1 + 1 from posts) p on p.user_id = u.id where `1 + 1` is not null")), &none()), Vec::<usize>::new());
        // A name MySQL's folding of case past ASCII may make another's, as `É` the alias `é` reads,
        // proves nothing, and the spaces a column's alias begins with are no part of its name.
        for sql in [
            "select u.id, é from users u left join (select id as i, 1 + 1 as É from users) p on p.i = u.id + 100 where é is not null",
            "select u.id, é.m from users u left join (select id as i, 1 + 1 as m from users) É on É.i = u.id + 100 where é.m is not null",
            "select u.id, p.v from users u left join (select id as i, 1 + 1 as ` v` from users) p on p.i = u.id + 100 where p.v is not null",
            "select u.id, `\u{a0}v` from users u left join (select id as i, 1 + 1 as `\u{a0}v` from users) p on p.i = u.id + 100 where `\u{a0}v` is not null",
            "select u.id, v from users u left join (select id as i, 1 + 1 as `\u{a0}v` from users) p on p.i = u.id + 100 where v is not null",
            "select u.id, p.é from users u left join (select id, 1 + 1 from users) p (i, É) on p.i = u.id + 100 where p.é is not null",
            // A column list keeps the spaces a name begins with, so ` v` is not `v`.
            "select u.id, p.` v`, p.v from users u left join (select d.` v`, 1 + 1 as v from (select id from users) d (` v`)) p on p.` v` = u.id + 100 where p.v is not null",
            // An aggregate of a subquery's own is no aggregate of the table's.
            "select u.id, p.m from users u left join (select id, 1 < all (select count(*) from posts group by user_id) as m from users) p on p.id = u.id + 100 where p.m is not null",
            "select u.id, p.m from users u left join (select id, 1 < any (select count(*) from posts group by user_id) as m from users) p on p.id = u.id + 100 where p.m is not null",
            "select u.id, p.m from users u left join (select id, cast((select max(id) from posts) at time zone '+00:00' as datetime) as m from users) p on p.id = u.id + 100 where p.m is not null",
        ] {
            assert_eq!(reduced(sql), None, "{sql}");
            assert_eq!(tested(&query(sql), &none()), Vec::<usize>::new(), "{sql}");
        }
        let starred = format!("select u.id, p.`1 + 1` as m {join} (select posts.*, 1 + 1 from posts) p on p.user_id = u.id where p.`1 + 1` is not null");
        assert_eq!(reduced(&starred), None);
        assert_eq!(tested(&query(&starred), &none()), Vec::<usize>::new());
        // A bare name inside a LATERAL table that may be its own column holds as that column would:
        // here `d`'s, which a LEFT JOIN null-extends.
        let maybe_own = "select u.id, p.m from users u join lateral (select x.m from (select m from users v left join (select user_id, 1 + 1 as m from posts) d on d.user_id = v.id where v.id = u.id) x) p on true where p.m is not null";
        assert_eq!(tested(&query(maybe_own), &none()), Vec::<usize>::new());
        // Columns that each read two of the table below, at every level, take bounded work: past
        // it they prove nothing.
        let nested = (0..20).fold("select user_id as a, user_id as b from posts".to_string(), |inner, _| format!("select a + b as a, a - b as b from ({inner}) x"));
        assert_eq!(reduced(&format!("select p.a {join} ({nested}) p on p.a = u.id where p.b is not null")), None);
        // A merged column that calls what may give another value each time is called again where
        // it is read, join or none.
        for sql in [
            "select x.v from (select id, if(rand() < 0.5, id, null) as v from users) x where x.v is not null",
            "select x.v from (select id, next_sample(id) as v from users) x where x.v is not null",
        ] {
            assert_eq!(tested(&query(sql), &none()), Vec::<usize>::new(), "{sql}");
        }
        // A floating cast, which a time is read from where it is NULL.
        for cast in ["cast(n as double)", "+convert(n, float)", "case when id > 0 then cast(n as real) end", "if(id > 0, cast(n as double), 0)"] {
            assert_eq!(tested(&query(&format!("select s.v from (select id, {cast} as v from posts) s where second(s.v) is not null")), &none()), Vec::<usize>::new(), "{cast}");
        }
        assert_eq!(tested(&query("select s.v from (select id, n * 1.5 as v from posts) s where second(s.v) is not null"), &none()), vec![0]);
        // A subquery of no table is its expression, and a LATERAL table's column may be one of the
        // query around, computed there: each is a value for a row that is not there, a floating
        // cast, or another value at each read.
        let lateral = "from users u left join (select user_id, coalesce(at, '2020-01-01') as day, 1 + 1 as k, cast(n as double) as d from posts) s on s.user_id = u.id join lateral";
        for sql in [
            "select s.v from (select id, (select cast(n as double)) as v from posts) s where second(s.v) is not null".to_string(),
            "select s.v from (select id, (values row(cast(n as double))) as v from posts) s where second(s.v) is not null".to_string(),
            "select d.m from (select (select x.v) as m from (select if(rand() < 0.5, id, null) as v from users) x) d where d.m is not null".to_string(),
            "select d.m from (select 1 in (select x.v) as m from (select if(rand() < 0.5, id, null) as v from users) x) d where d.m is not null".to_string(),
            format!("select x.m {lateral} (select s.day as m from users where id = 1) x on true where year(x.m) = 2020"),
            format!("select x.m {lateral} (select day as m from users where id = 1) x on true where year(x.m) = 2020"),
            format!("select x.m {lateral} (select s.k as m from users where id = 1) x on true where x.m is not null"),
            format!("select x.m {lateral} (select s.d as m from users where id = 1) x on true where second(x.m) is not null"),
            format!("select x.m {lateral} (select y.m from (select s.k as m from users) y) x on true where x.m is not null"),
        ] {
            assert_eq!(tested(&query(&sql), &none()), Vec::<usize>::new(), "{sql}");
        }
        // A WITH query whose names MySQL reads again inside another WITH, as that one's.
        let rebound = "with z as (select user_id, id as x from posts) select p.x from users u left join (with posts as (select id as user_id, 1 + 1 as id from users) select z.user_id, z.x from z) p on p.user_id = u.id + 100 where p.x is not null";
        assert_eq!(tested(&query(rebound), &none()), Vec::<usize>::new());
        // A subquery that reads a column of the table's FROM is computed again at each read of the
        // column where MySQL merges the table, so it holds only where that column does: not a
        // constant of a table an outer join null-extends, nor what may be another value each time.
        let constant = "users u left join (select user_id, 1 + 1 as v from posts) z on z.user_id = u.id + 100";
        let volatile = "(select id, if(rand() < 0.5, id, null) as v from users) z";
        for subquery in [
            "(select z.v from posts where id = 1)",
            "(select v from posts where id = 1)",
            "(select max(p.id + z.v) from posts p)",
            "(select p.id from posts p where p.id = z.v)",
            "(select p.id from posts p join posts q on q.id = z.v limit 1)",
            "(select max(p.id) from posts p group by z.v)",
            "(select max(p.id) from posts p having max(p.id) > z.v)",
            "(select p.id from posts p order by p.id = z.v limit 1)",
            "(select max(p.id) from posts p where p.id in (select q.id from posts q where q.id = z.v))",
            "(select max(d.id) from (select id from posts) d where d.id = z.v)",
            "(select id from posts where id = z.v union select id from posts where id = 1)",
            "(select nullif(group_concat(p.id order by p.id * z.v), '1,2') from posts p)",
            "case when exists (select 1 from posts p where p.id = z.v) then 1 end",
            "case when 1 in (select p.id from posts p where p.id = z.v) then 1 end",
        ] {
            for from in [constant, volatile] {
                let sql = format!("select d.m from (select {subquery} as m from {from}) d where d.m is not null");
                assert_eq!(tested(&query(&sql), &none()), Vec::<usize>::new(), "{sql}");
            }
        }
        // Nor does one that may give another value each time it runs, in any part of it, or that reads
        // an alias of the select list, a WITH query or a variable that may.
        for subquery in [
            "(select p.v from posts p order by rand() limit 1)",
            "(select count(*) from posts p group by p.id * rand() limit 1)",
            "(select 1 from posts where rand() < 0.5 union select 1 from posts where rand() < 0.5)",
            "(select j.v from json_table(if(rand() < 0.5, '[1]', '[]'), '$[*]' columns (v int path '$')) j)",
            "(select nullif(group_concat(id order by rand()), '1,2') from posts)",
            "(select nullif(p.id, 1) from posts p order by row_number() over (order by rand()) limit 1)",
            "(select max(w) from (select nullif(row_number() over (partition by rand() < 0.5), 1) as w from posts) q)",
            "(select r from posts where id = 1)",
            "(select w.v from w where w.id = 1)",
            "(select max(x.v) from (select w.v from w) x where x.v > 0)",
            "(with k as (select id, if(rand() < 0.5, id, null) as v from posts) select max(k.v) from k)",
            "(select c.v from c where c.id = 1)",
            "(select @x := if(@x is null, 1, null) from posts where id = 1)",
            "@x",
            "@x + 1",
        ] {
            let sql = format!("with w as (select id, if(rand() < 0.5, id, null) as v from users), c as (select * from w), w2 as (select * from c) select d.m from (select id, if(rand() < 0.5, id, null) as r, {subquery} as m from users) d where d.m is not null");
            assert_eq!(tested(&query(&sql), &none()), Vec::<usize>::new(), "{sql}");
        }
        // Nor one that reads a variable or an expression named by its text through the select list,
        // or an alias of a spelling MySQL may read as the name: a no-break space it keeps, and a
        // character past print it drops from the name it looks up.
        for sql in [
            "select d.m from (select id, @x as r, (select r from posts where id = 1) as m from users) d where d.m is not null",
            "select d.m from (select id, if(rand() < 0.5, id, null) as `\u{a0}r`, (select `\u{a0}r` from posts where id = 1) as m from users) d where d.m is not null",
            "select d.m from (select id, if(rand() < 0.5, id, null) as `\u{1}r`, (select `\u{1}r` from posts where id = 1) as m from users) d where d.m is not null",
            "select d.m from (select id, if(rand() < 0.5, id, null) as `\u{1}r`, (select r from posts where id = 1) as m from users) d where d.m is not null",
            "select d.m from (select id, if(rand() < 0.5, id, null), (select `if(rand() < 0.5, id, null)` from posts where id = 1) as m from users) d where d.m is not null",
        ] {
            assert_eq!(tested(&query(sql), &none()), Vec::<usize>::new(), "{sql}");
        }
        // A LATERAL table's own column, qualified, and one a subquery computes from a column that
        // holds, through a derived table or beside one whose other column does not.
        for sql in [
            "select x.m from users u join lateral (select p.title as m from posts p where p.user_id = u.id) x on true where x.m is not null",
            "select x.m from (select id, (select max(id) from posts where user_id = users.id) as m from users) x where x.m is not null",
            "select x.m from (select u.id, (select p.title from posts p where p.user_id = u.id order by p.id desc limit 1) as m from (select * from users) u) x where x.m is not null",
            "select x.m from (select (select count(*) from posts p where p.user_id = z.id) as m from (select id, if(rand() < 0.5, id, null) as v from users) z) x where x.m is not null",
            "select x.m from (select (select j.v from json_table(u.doc, '$' columns (v int path '$')) j) as m from users u) x where x.m is not null",
            "select x.m from (select case when exists (select 1 from posts p where p.user_id = u.id) then u.name end as m from users u) x where x.m is not null",
            "select x.m from (select u.id as user_id, (select max(id) from posts where user_id = u.id) as m from users u) x where x.m is not null",
            "select x.title from (select id, (select max(title) from posts where user_id = users.id) as title from users) x where x.title is not null",
            "select x.m from (select upper(u.name) as title, (select max(title) from posts where user_id = u.id) as m from users u) x where x.m is not null",
            "select x.m from (select u.id as `\u{a0}r`, (select max(id) from posts where user_id = `\u{a0}r`) as m from users u) x where x.m is not null",
            "select x.m from (select json_value(doc, '$.a' returning signed) as m from users) x where x.m is not null",
            "with k as (select * from posts) select x.m from (select (select max(k.title) from k where k.user_id = users.id) as m from users) x where x.m is not null",
            "select x.m from (select (with k as (select * from posts) select max(k.title) from k where k.user_id = users.id) as m from users) x where x.m is not null",
            "select x.m from (select (select d.title from (select p.title, p.user_id, row_number() over (partition by p.user_id order by p.id desc) as rn from posts p) d where d.rn = 1 and d.user_id = users.id) as m from users) x where x.m is not null",
            "select x.m from (select id, (select group_concat(p.title order by p.id) from posts p where (p.user_id, p.id) in ((users.id, 1))) as m from users) x where x.m is not null",
        ] {
            assert_eq!(tested(&query(sql), &none()), vec![0], "{sql}");
        }
        // Where no outer join null-extends it, a computed column is NULL only where what it reads is.
        assert_eq!(tested(&query("select x.m from (select concat(name, 'a') as m from users) x where x.m is not null"), &none()), vec![0]);
        // A view's own query, as the server stores it, its names qualified with its schema, but for
        // those of a WITH query it reads again inside another WITH.
        let v = crate::mysql::Views::from_rows(&[vec![serde_json::json!("app"), serde_json::json!("v"), serde_json::json!("app"), serde_json::json!(2)]], Vec::new());
        let view = |columns: [&str; 2], text: &str| Views {
            viewed: &v,
            schema: Some("app".to_string()),
            definitions: HashMap::from([("v".to_string(), query(text))]),
            columns: HashMap::from([("v".to_string(), columns.map(str::to_string).to_vec())]),
        };
        let rebound = view(["user_id", "m"], "with `z` as (select `posts`.`user_id` AS `user_id`,`posts`.`id` AS `x` from `posts`) select `p`.`user_id` AS `user_id`,`p`.`x` AS `m` from (with `posts` as (select `app`.`users`.`id` AS `user_id`,(1 + 1) AS `id` from `app`.`users`) select `z`.`user_id` AS `user_id`,`z`.`x` AS `x` from `z`) `p`");
        assert_eq!(tested(&query(&format!("select p.m {join} v p on p.user_id = u.id where p.m is not null")), &rebound), Vec::<usize>::new());
        let constant = view(["user_id", "m"], "select `app`.`posts`.`user_id` AS `user_id`,(1 + 1) AS `m` from `app`.`posts`");
        let sql = format!("select p.m {join} v p on p.user_id = u.id where p.m is not null");
        assert_eq!(reduce(&query(&sql), &constant), None);
        assert_eq!(tested(&query(&sql), &constant), Vec::<usize>::new());
        assert!(reduce(&query(&format!("select p.m {join} v p on p.user_id = u.id where p.user_id is not null")), &constant).is_some());
        // The copy that materializes the statement reads the view through a derived table.
        assert_eq!(reduce(&query(&format!("select p.m {join} (select * from v) p on p.user_id = u.id where p.m is not null")), &constant), None);
        // A view with a column list stores its query with the query's own names, so its columns
        // are read by place: `m` is `1 + 1`, named so, and `user_id` is `1 + 1` named `m`.
        let listed = view(["user_id", "m"], "select `app`.`posts`.`user_id` AS `user_id`,(1 + 1) AS `1 + 1` from `app`.`posts`");
        assert_eq!(reduce(&query(&sql), &listed), None);
        assert_eq!(tested(&query(&format!("select m {join} v on v.user_id = u.id where m is not null")), &listed), Vec::<usize>::new());
        let swapped = view(["m", "user_id"], "select `app`.`posts`.`user_id` AS `user_id`,(1 + 1) AS `m` from `app`.`posts`");
        assert_eq!(reduce(&query(&format!("select p.m {join} v p on p.m = u.id where p.user_id is not null")), &swapped), None);
        assert!(reduce(&query(&format!("select p.m {join} v p on p.m = u.id where p.m is not null")), &swapped).is_some());
        let passed = view(["user_id", "m"], "select `app`.`posts`.`user_id` AS `user_id`,`app`.`posts`.`title` AS `m` from `app`.`posts`");
        assert!(reduce(&query(&sql), &passed).is_some());
        assert_eq!(tested(&query(&sql), &passed), vec![0]);
        // A view whose query the engine does not hold proves nothing; a table proves its row.
        // A view of another schema of the name has none of this one's query.
        let row = |schema: &str| vec![serde_json::json!(schema), serde_json::json!("v"), serde_json::json!("app"), serde_json::json!(0)];
        let both = crate::mysql::Views::from_rows(&[row("app"), row("other"), row("App")], Vec::new());
        let elsewhere = Views { viewed: &both, ..view(["user_id", "m"], "select `app`.`posts`.`user_id` AS `user_id`,`app`.`posts`.`title` AS `m` from `app`.`posts`") };
        assert!(reduce(&query(&sql), &elsewhere).is_some());
        assert_eq!(reduce(&query(&format!("select p.m {join} other.v p on p.user_id = u.id where p.m is not null")), &elsewhere), None);
        // A server that keeps case keeps `App` another schema, whose view of the name is another.
        assert_eq!(reduce(&query(&format!("select p.m {join} App.v p on p.user_id = u.id where p.m is not null")), &elsewhere), None);
        assert!(reduce(&query(&format!("select p.m {join} app.v p on p.user_id = u.id where p.m is not null")), &elsewhere).is_some());
        let unread = Views::over(&v);
        assert_eq!(reduce(&query(&sql), &unread), None);
        assert!(reduce(&query(&format!("select p.m {join} posts p on p.user_id = u.id where p.m is not null")), &unread).is_some());
    }

    #[test]
    fn an_expression_with_a_parameter_anywhere_is_no_one_value() {
        // Every placeholder reads `?`, so `escape ?` in the select list and in the WHERE look alike.
        assert_eq!(tested(&query("select case when title like 'a%' escape ? then 1 end as n from posts where case when title like 'a%' escape ? then 1 end is not null"), &none()), Vec::<usize>::new());
        assert_eq!(tested(&query("select case when title like 'a%' escape '!' then 1 end as n from posts where case when title like 'a%' escape '!' then 1 end is not null"), &none()), vec![0]);
    }

    #[test]
    fn a_variable_is_no_column_a_test_proves() {
        // The statement may assign it between the test and the read, as a stored function does.
        assert_eq!(tested(&query("select clr() as c, @x as v from users where @x is not null"), &none()), Vec::<usize>::new());
        assert_eq!(strict("@x is not null and p.id > 0"), ["p.id"]);
    }

    #[test]
    fn a_left_join_on_true_of_one_row_is_inner() {
        assert!(reduced("select c.n from users u left join (select count(*) as n from posts) c on true").is_some_and(|q| !q.contains("LEFT")));
        assert!(reduced("select c.n from users u left join lateral (select count(*) as n from posts p where p.user_id = u.id) c on 1").is_some_and(|q| !q.contains("LEFT")));
        // An ON that can fail, a grouped count and a LIMIT that can remove the row null-extend.
        assert_eq!(reduced("select c.n from users u left join (select count(*) as n from posts) c on c.n > 0"), None);
        assert_eq!(reduced("select c.n from users u left join (select count(*) as n from posts group by user_id) c on true"), None);
        assert_eq!(reduced("select c.n from users u left join (select count(*) as n from posts limit 0) c on true"), None);
        assert_eq!(reduced("select c.n from users u left join (select count(*) as n from posts) c on 0"), None);
    }

    #[test]
    fn a_test_is_strict_where_null_makes_it_never_true() {
        assert_eq!(strict("p.published_at is not null"), ["p.published_at"]);
        assert_eq!(strict("p.id > 0 and u.id < 10"), ["p.id", "u.id"]);
        assert_eq!(strict("p.id = 1 or p.id in (2, 3)"), ["p.id"]);
        assert_eq!(strict("lower(p.title) like 'h%'"), ["p.title"]);
        assert_eq!(strict("p.n + 1 between 1 and 3"), ["p.n"]);
        assert_eq!(strict("not (p.n > 0)"), ["p.n"]);
        assert_eq!(strict("not (p.n is null)"), ["p.n"]);
        assert_eq!(strict("p.flag"), ["p.flag"]);
        assert_eq!(strict("p.flag is true"), ["p.flag"]);
        assert_eq!(strict("p.id in (select id from c)"), ["p.id"]);
        // Through the functions and operators measured strict, at the arguments they are strict in.
        assert_eq!(strict("json_unquote(json_extract(p.doc, '$.t')) = 'x'"), ["p.doc"]);
        assert_eq!(strict("p.doc->>'$.t' = 'x'"), ["p.doc"]);
        assert_eq!(strict("substring(p.title, 1, p.n) = 'x'"), ["p.title", "p.n"]);
        assert_eq!(strict("trim(leading p.pad from p.title) = 'x'"), ["p.title", "p.pad"]);
        assert_eq!(strict("timestampdiff(day, p.at, now()) > 1"), ["p.at"]);
        assert_eq!(strict("(p.n div 2 = 1) xor (p.m & 1)"), ["p.n", "p.m"]);
        // A CASE where each result it can give is NULL for a column, a NULL included, and a
        // missing ELSE's; not where one result gives a value for it.
        assert_eq!(strict("case when p.n is null then null else p.n end > 0"), ["p.n"]);
        assert_eq!(strict("case p.k when 1 then p.n + 1 when 2 then p.n * p.m end = 3"), ["p.n"]);
        assert_eq!(strict("case when p.k then p.n end = 3"), ["p.n"]);
        assert!(strict("case when p.n is null then 0 else p.n end > 0").is_empty());
        assert_eq!(strict("p.n member of (p.doc)"), ["p.n", "p.doc"]);
        assert_eq!(strict("date_add(p.at, interval p.n day) < now()"), ["p.at", "p.n"]);
        assert_eq!(strict("p.id in (1, p.n)"), ["p.id"]);
        assert_eq!(strict("p.n between p.lo and p.hi"), ["p.n"]);
        assert_eq!(strict("concat_ws(p.sep, p.title) = 'x'"), ["p.sep"]);
        assert_eq!(strict("greatest(p.n, p.m, 0) > 1"), ["p.n", "p.m"]);
        assert_eq!(strict("nullif(p.title, p.sep) = 'x'"), ["p.title"]);
        // At the number of arguments the call has: a later patch replaces a NULL one, and a
        // `json_contains_path` that the first path settles reads no other.
        assert_eq!(strict("json_merge_patch(p.doc, p.patch) is not null"), ["p.patch"]);
        assert_eq!(strict("json_merge_patch(p.doc, p.patch, p.last) is not null"), ["p.last"]);
        assert_eq!(strict("json_contains_path(p.doc, 'one', p.first, p.second)"), ["p.doc", "p.first"]);
        assert_eq!(strict("json_set(p.doc, '$.a', p.v, p.path, 1) is not null"), ["p.doc", "p.path"]);
        assert_eq!(strict("elt(1, p.title) = 'x'"), ["p.title"]);
        // A floating cast read through an operator, or compared, is NULL where its column is.
        assert_eq!(strict("second(-cast(p.n as double)) is not null"), ["p.n"]);
        assert_eq!(strict("cast(p.n as double) > 0"), ["p.n"]);
        // What NULL can pass: an OR whose arms test different columns, `IS NULL`, `<=>`,
        // `coalesce`, `IS NOT TRUE`, NOT over a test that is true for NULL, and a `NOT IN` over a
        // subquery, which is true for NULL where the subquery is empty.
        for test in [
            "p.published_at is not null or u.email is not null",
            "p.id is null",
            "p.title <=> 'x'",
            "not (p.title <=> 'x')",
            "coalesce(p.published_at, '2000-01-01') > '1999-01-01'",
            "ifnull(p.n, 0) = 0",
            "p.flag is not true",
            "not (p.n is not null)",
            "not (p.n > 0 and p.m > 0)",
            "p.id not in (select id from c)",
            "concat_ws(',', p.title) = 'x'",
            "nullif('x', p.title) = 'x'",
            "json_set('{}', '$.a', p.n) is not null",
            "week('2026-01-01', p.mode) = 1",
            "json_merge_patch('{}', cast(p.n as char), '1') is not null",
            "elt(1, p.title, 'y') = 'x'",
            "concat(p.n, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12) = 'x'",
            "if(p.n > 0, 1, 0) = 0",
            "char(p.n) = ''",
            "1 between p.lo and 2",
            "`lower`(p.title) = 'x'",
            // 0 for a NULL number, date or BIT; a time read from a NULL floating cast is a zero time.
            "is_ipv4(p.n) is not null",
            "is_ipv6(p.n) = 0",
            "json_valid(p.at) = 0",
            "second(cast(p.n as double)) = 0",
            "minute(convert(p.n, real)) = 0",
            "extract(second from cast(p.n as float)) = 0",
            "cast(cast(p.n as double) as time) is not null",
            "date_format(cast(p.n as double precision), '%s') = '00'",
            "second(case when p.k then cast(p.n as double) end) = 0",
            "hour(case p.k when 1 then 0 else case when p.m then convert(p.n, float) end end) = 0",
        ] {
            assert_eq!(strict(test), Vec::<String>::new(), "{test}");
        }
    }

    #[test]
    fn the_strict_rows_are_in_lower_case_and_apart() {
        for (i, (name, fewest, most, strict)) in STRICT_FUNCTIONS.iter().enumerate() {
            assert_eq!(*name, name.to_ascii_lowercase());
            assert!(1 <= *fewest && fewest <= most, "{name}");
            if let At(positions) = strict {
                assert!(!positions.is_empty() && positions.windows(2).all(|w| w[0] < w[1]) && positions.iter().all(|p| p < most), "{name}");
            }
            // No two rows of one function cover one number of arguments.
            assert!(STRICT_FUNCTIONS[i + 1..].iter().all(|(other, lo, hi, _)| other != name || hi < fewest || lo > most), "{name}");
        }
    }

    #[test]
    fn an_outer_join_whose_null_extension_a_strict_test_rejects_is_inner() {
        assert_eq!(
            reduced("select u.name, p.title from users u left join posts p on p.user_id = u.id where p.published_at is not null").as_deref(),
            Some("SELECT u.name, p.title FROM users u INNER JOIN posts p ON p.user_id = u.id WHERE p.published_at IS NOT NULL")
        );
        // The left side of a RIGHT JOIN, inside a nested join, and an inner join's ON clause,
        // which rejects the null extension of the joins before it.
        assert!(reduced("select 1 from posts p right join users u on p.user_id = u.id where p.title like 'h%'").is_some_and(|s| !s.contains("RIGHT")));
        assert!(reduced("select 1 from users u left join (posts p left join comments c on c.post_id = p.id) on p.user_id = u.id where c.id > 0").is_some_and(|s| !s.contains("LEFT")));
        assert!(reduced("select 1 from comments c left join posts p on p.id = c.post_id join users u on u.id = p.user_id").is_some_and(|s| !s.contains("LEFT")));
        // A test of the other side, a test that is not strict, an unqualified column (the
        // engine does not know whose it is), a LEFT JOIN's own ON, and no WHERE prove nothing.
        for sql in [
            "select 1 from users u left join posts p on p.user_id = u.id where u.email is not null",
            "select 1 from users u left join posts p on p.user_id = u.id where p.id is null",
            "select 1 from users u left join posts p on p.user_id = u.id where p.id > 0 or u.id > 0",
            "select 1 from users u left join posts p on p.user_id = u.id where coalesce(p.id, 0) = 0",
            "select 1 from users u left join posts p on p.user_id = u.id where published_at is not null",
            "select 1 from comments c left join posts p on p.id = c.post_id left join users u on u.id = p.user_id",
            "select 1 from users u left join posts p on p.user_id = u.id",
            "select 1 from users u left join posts p on p.user_id = u.id union select 2",
        ] {
            assert_eq!(reduced(sql), None, "{sql}");
        }
        // A later LEFT JOIN made inner by the WHERE lends its ON clause to the one before it.
        assert!(reduced("select 1 from comments c left join posts p on p.id = c.post_id left join users u on u.id = p.user_id where u.name > ''").is_some_and(|s| !s.contains("LEFT")));
    }

    #[test]
    fn a_qualifier_two_from_items_answer_to_without_regard_to_case_proves_nothing() {
        // Where the server keeps case, `A` and `a` are two items and a test of one says nothing of
        // the other. Where it folds names, a table's alias stands beside a derived table's that
        // differs from it in case alone, and `c.x` is the derived table's, which has the column.
        for sql in [
            "select a.c from t A left join t a on a.id = A.id + 100 where A.id > 0",
            "select d.w from (select c as w from t) D left join (select c as w from t) d on d.w = D.w + 100 where D.w is not null",
            "select c.id from (select 7 x) C left join t c on c.id = C.x + 100 where c.x > 0",
            // A server that folds names folds `Ä` to `ä` too.
            "select ä.id from (select 7 as x) Ä left join t ä on false where ä.x > 0",
        ] {
            assert_eq!(reduced(sql), None, "{sql}");
        }
        assert_eq!(tested(&query("select a.c as ac from t A left join t a on a.id = A.id + 100 where A.c is not null"), &none()), Vec::<usize>::new());
        // One item alone in another case is that item, as on a server that folds names.
        assert!(reduced("select p.title from users U left join posts P on P.user_id = U.id where p.title like 'h%'").is_some());
        assert_eq!(tested(&query("select P.title from users u left join posts p on p.user_id = u.id where p.title is not null"), &none()), vec![0]);
    }

    #[test]
    fn an_aggregate_under_a_plain_group_by_follows_its_argument() {
        let probe = |sql: &str| grouped_probe(&query(sql), &none()).map(|(q, follows, always)| (q.to_string(), follows, always));
        // The arguments, read from the rows before they are grouped, and the JSON aggregates.
        assert_eq!(
            probe("select distinct user_id, sum(a) as s, max(distinct b), count(*), json_arrayagg(b) as j, json_objectagg(a, b) from t where a > 0 group by user_id having count(*) > 1 order by s limit 2"),
            Some(("SELECT a, b FROM t WHERE a > 0".into(), vec![1, 2], vec![4, 5]))
        );
        assert_eq!(probe("with w as (select a from t) select a, min(a) from w group by a"), Some(("WITH w AS (SELECT a FROM t) SELECT a FROM w".into(), vec![1], vec![])));
        // No GROUP BY, a ROLLUP, a window call, a wildcard, an expression over an aggregate and
        // the aggregates that are NULL otherwise prove nothing.
        for sql in [
            "select sum(a) from t",
            "select user_id, sum(a) from t group by user_id with rollup",
            "select user_id, sum(a) from t group by rollup(user_id)",
            "select user_id, sum(a) over () from t group by user_id, a",
            "select *, sum(a) from t group by user_id",
            "select user_id, sum(a) + 1 from t group by user_id",
            "select user_id, var_samp(a), stddev_samp(a), group_concat(a), `sum`(a), app.sum(a) from t group by user_id",
            "select user_id, a from t union all select user_id, max(a) from t group by user_id",
        ] {
            assert_eq!(probe(sql), None, "{sql}");
        }
    }

    #[test]
    fn an_aggregate_whose_group_the_having_keeps_a_row_of_follows_what_it_keeps() {
        let probe = |sql: &str| grouped_probe(&query(sql), &none()).map(|(q, follows, always)| (q.to_string(), follows, always));
        // A value the HAVING keeps of an argument makes its aggregates never NULL, with no column
        // to prepare, under a GROUP BY and without one.
        let four = "sum(amt), min(amt), max(amt), avg(amt)";
        let positions = |sql: &str| probe(sql).map(|(_, follows, always)| (follows, always));
        for having in ["count(amt) > 0", "0 < count(amt)", "count(amt) >= 1", "1 <= count(amt)", "count(amt) = 2", "count(amt) <> 0", "count(amt) between 1 and 5", "count(amt) not between 0 and 2", "count(amt) <=> 3", "count(distinct amt) > 0", "count(distinct amt, tax) >= 1", "sum(amt) > 0", "max(amt) is not null", "not (min(amt) is null)", "avg(amt)", "min(amt) is false", "sum(amt) > count(*)", "json_length(json_arrayagg(amt)) > 0 and max(amt) <> 0", "count(amt) > 0 or max(amt) < 0", "(count(amt) >= 1 and min(qty) > 0) or (max(amt) < 4 and min(tax) < 7)"] {
            assert_eq!(positions(&format!("select store, {four} from sales group by store having {having}")), Some((vec![], vec![1, 2, 3, 4])), "{having}");
            assert_eq!(positions(&format!("select {four} from sales having {having}")), Some((vec![], vec![0, 1, 2, 3])), "{having}");
        }
        // A row the HAVING keeps, and one of no FROM and no WHERE: the arguments' flags decide.
        for (sql, probed) in [
            ("select sum(qty), json_arrayagg(id) from sales where qty > 4 having count(*) >= 1", "SELECT qty FROM sales WHERE qty > 4"),
            ("select sum(qty), json_arrayagg(id) from sales having json_arrayagg(id) is not null", "SELECT qty FROM sales"),
            ("select sum(qty), json_arrayagg(id) from sales having count(tax) > 0", "SELECT qty FROM sales"),
            ("select sum(qty), json_arrayagg(id) from sales having count(1) > 2", "SELECT qty FROM sales"),
            ("select sum(qty), json_arrayagg(id) from sales having count(*) > 0 or sum(amt) > 0", "SELECT qty FROM sales"),
            ("select sum(1), json_arrayagg(1)", "SELECT 1"),
            ("select sum(1), json_arrayagg(1) from dual", "SELECT 1 FROM dual"),
        ] {
            assert_eq!(probe(sql), Some((probed.into(), vec![0], vec![1])), "{sql}");
        }
        // A HAVING that a group with no row passes, or with no row where the argument is not NULL,
        // a ROLLUP, and a WHERE over no FROM keep nothing of it.
        for sql in [
            "select sum(amt), json_arrayagg(id) from sales",
            "select sum(amt), json_arrayagg(id) from sales having count(*) >= 0",
            "select sum(amt), json_arrayagg(id) from sales having count(amt) = 0",
            "select sum(amt), json_arrayagg(id) from sales having count(amt) <> 1",
            "select sum(amt), json_arrayagg(id) from sales having count(amt) < 1",
            "select sum(amt), json_arrayagg(id) from sales having count(amt) between 0 and 1",
            "select sum(amt), json_arrayagg(id) from sales having count(amt) not between 1 and 2",
            "select sum(amt), json_arrayagg(id) from sales having count(amt) <= 3",
            "select sum(amt), json_arrayagg(id) from sales having 2 > count(amt)",
            "select sum(amt), json_arrayagg(id) from sales having count(amt) <=> 0",
            "select sum(amt), json_arrayagg(id) from sales having count(amt) between 0 and ?",
            "select sum(amt), json_arrayagg(id) from sales having count(amt) between ? and 5",
            "select sum(amt), json_arrayagg(id) from sales having count(amt) not between 1 and ?",
            "select sum(amt), json_arrayagg(id) from sales having count(amt) > 1e-4",
            "select sum(amt), json_arrayagg(id) from sales having count(amt) > ?",
            "select sum(amt), json_arrayagg(id) from sales having count(*) > 0 or true",
            "select sum(amt), json_arrayagg(id) from sales having count(*) = 0 or avg(amt) > 0",
            "select sum(amt), json_arrayagg(id) from sales having max(amt) is null",
            "select sum(amt), json_arrayagg(id) from sales having not (max(amt) is not null)",
            "select sum(amt), json_arrayagg(id) from sales having avg(amt) is not true",
            "select sum(amt), json_arrayagg(id) from sales having ifnull(max(amt), 0) >= 0",
            "select sum(amt), json_arrayagg(id) from sales having coalesce(sum(amt), 42) > 0",
            "select sum(amt), json_arrayagg(id) from sales having sum(amt) <=> 0",
            "select sum(amt), json_arrayagg(id) from sales having count(*) over () > 0",
            "select sum(amt), json_arrayagg(id) from sales having `count`(amt) > 0",
            "select sum(amt), json_arrayagg(id) from sales having app.count(amt) > 0",
            "select sum(amt), json_arrayagg(id) from sales having group_concat(amt) is not null",
            "select sum(amt), json_arrayagg(id) from sales having (select count(*) from pending) > 0",
            "select sum(amt), json_arrayagg(id) from sales having not is_ipv4(max(amt))",
            "select sum(amt), json_arrayagg(id) from sales having json_valid(max(amt)) = 0",
            "select sum(amt), json_arrayagg(id) from sales having second(cast(max(amt) as double)) is not null",
            "select sum(amt), json_arrayagg(id) from sales having second(case when count(*) >= 0 then cast(max(amt) as double) end) is not null",
            "select sum(amt), json_arrayagg(id) from sales group by store with rollup having count(amt) > 0",
            "select sum(1), json_arrayagg(1) where false",
            "select sum(1), json_arrayagg(1) from dual where 1 = 1",
        ] {
            assert_eq!(probe(sql), None, "{sql}");
        }
        // A value the HAVING keeps is one of the argument written the same way, read the same way
        // in both places: never one of another argument, of a call or a parameter that each read
        // may answer otherwise, or of a column a merged table computes so, nor of a constant one
        // on the side an outer join null-extends.
        for (sql, probed) in [
            ("select max(amt) from sales having count(tax) > 0", "SELECT amt FROM sales"),
            ("select max(amt) from sales having count(sales.amt) > 0", "SELECT amt FROM sales"),
            ("select max(amt) from sales having count(AMT) > 0", "SELECT amt FROM sales"),
            ("select max(amt) from sales having count(amt) > 0 or count(tax) > 0", "SELECT amt FROM sales"),
            ("select max(amt) from sales having count(*) > 0 and min(tax) > 0", "SELECT amt FROM sales"),
            ("select max(if(rand() < 0.5, amt, null)) from sales having count(if(rand() < 0.5, amt, null)) > 0", "SELECT if(rand() < 0.5, amt, NULL) FROM sales"),
            ("select max(nullif(amt, 0)) from sales having count(nullif(amt, 0)) > 0", "SELECT nullif(amt, 0) FROM sales"),
            ("select max(?) from sales having count(?) > 0", "SELECT ? FROM sales"),
            ("select max(@v) from sales having count(@v) > 0", "SELECT @v FROM sales"),
            ("select max(s.v) from (select if(rand() < 0.5, qty, null) as v from sales) s having count(s.v) > 0", "SELECT s.v FROM (SELECT if(rand() < 0.5, qty, NULL) AS v FROM sales) s"),
            ("select max(s.v) from (select all if(rand() < 0.5, qty, null) as v from sales) s having count(s.v) > 0", "SELECT s.v FROM (SELECT ALL if(rand() < 0.5, qty, NULL) AS v FROM sales) s"),
            ("with s as (select if(rand() < 0.5, qty, null) as v from sales) select max(v) from s having count(v) > 0", "WITH s AS (SELECT if(rand() < 0.5, qty, NULL) AS v FROM sales) SELECT v FROM s"),
            ("select max(p.m) from stores u left join (select store, 1 + 1 as m from sales) p on p.store = u.id having count(p.m) > 0", "SELECT p.m FROM stores u LEFT JOIN (SELECT store, 1 + 1 AS m FROM sales) p ON p.store = u.id"),
        ] {
            assert_eq!(probe(sql), Some((probed.into(), vec![0], vec![])), "{sql}");
        }
        // Where the server keeps the case of names, `t` and `T` are two tables.
        for sql in ["select max(t.x) from a t join b T on true having count(T.x) > 0", "select max(T.x) from a t join b T on true having count(T.x) > 0 or count(t.x) > 0"] {
            assert!(probe(sql).is_some_and(|(_, follows, always)| follows == [0] && always.is_empty()), "{sql}");
        }
        // One read as it is stored, as a materialized table's, an outer join's column that a
        // count reads NULL on a null-extended row, an expression of such columns, and a select
        // list's alias of the name, which the HAVING's aggregate does not read.
        for sql in [
            "select max(s.v) from (select if(rand() < 0.5, qty, null) as v from sales limit 10) s having count(s.v) > 0",
            "select max(s.v) from (select distinct if(rand() < 0.5, qty, null) as v from sales) s having count(s.v) > 0",
            "select max(p.amt) from stores u left join sales p on p.store = u.id group by u.id having count(p.amt) > 0",
            "select max(p.m) from stores u left join (select store, amt + 1 as m from sales) p on p.store = u.id group by u.id having count(p.m) > 0",
            "select max(qty * 2 + 1) from sales having count(qty * 2 + 1) > 0",
            "select max(amt) as amt from sales having count(amt) > 0",
            "select max(1) from sales having count(1) > 0",
        ] {
            assert!(probe(sql).is_some_and(|(_, follows, always)| follows.is_empty() && always == [0]), "{sql}");
        }
    }
}

/// The tables of the session's schema a plain SELECT reads by name, as it writes them, whose
/// CHECKs [`checked`] reads; none for a SELECT whose columns it reads nothing of.
pub(crate) fn checked_tables(q: &Query) -> Vec<String> {
    let Some(select) = checkable(q) else { return Vec::new() };
    // Only a column of the select list is narrowed: a list of none asks nothing.
    let columns = select.projection.iter().any(|item| matches!(item, SelectItem::UnnamedExpr(e) | SelectItem::ExprWithAlias { expr: e, .. } if column(e).is_some()));
    if !columns {
        return Vec::new();
    }
    let mut names: Vec<String> = checked_items(q, select).into_iter().map(|(_, table)| table).collect();
    names.sort();
    names.dedup();
    names
}

/// The SELECT [`checked`] reads: a plain one whose select list positions say which column each
/// result column is, with no ROLLUP, which adds rows of NULLs.
fn checkable(q: &Query) -> Option<&ast::Select> {
    let SetExpr::Select(select) = q.body.as_ref() else { return None };
    let positional = !select.projection.iter().any(|i| matches!(i, SelectItem::Wildcard(_) | SelectItem::QualifiedWildcard(..)));
    (positional && !rolls_up(&select.group_by)).then_some(select)
}

/// Each table a SELECT's FROM names in the session's schema, through its joins, by the name its
/// columns are qualified with (in lower case) and its own name as written; never a WITH query of
/// that name.
fn checked_items(q: &Query, select: &ast::Select) -> Vec<(String, String)> {
    let mut factors = Vec::new();
    for item in &select.from {
        flatten(&item.relation, &mut factors);
        for join in &item.joins {
            flatten(&join.relation, &mut factors);
        }
    }
    factors
        .into_iter()
        .filter_map(|factor| match factor {
            TableFactor::Table { name, alias, args: None, .. } => {
                let [ast::ObjectNamePart::Identifier(table)] = name.0.as_slice() else { return None };
                // A table, for certain: no WITH query in scope may go by its name, as the server
                // compares names.
                let ctes: Vec<&str> = declared(q).map(|(cte, _)| cte.alias.name.value.as_str()).collect();
                if crate::mysql_names::with_query(ctes, &table.value) != crate::mysql_names::Reads::Table {
                    return None;
                }
                Some((alias.as_ref().map_or(&table.value, |a| &a.name.value).to_ascii_lowercase(), table.value.clone()))
            }
            _ => None,
        })
        .collect()
}

/// One conjunct of a branch of a CHECK ([`reylo_engine_core::implied`]), in the shapes
/// `engine/postgres/src/infer/implied.rs` reads on Postgres, as MySQL prints them: `col IS NOT NULL`; `col <> v`, `NOT (col = v)` and `col NOT
/// IN (v, …)`, FALSE where the column equals a value; `col = n` of an integer, FALSE where the column
/// equals another; `col IS NULL`; a column taken as a truth value, under NOT, IS [NOT] TRUE and IS
/// [NOT] FALSE; anything else, never FALSE for certain.
#[derive(Debug, Clone, PartialEq)]
enum Atom {
    Holds(String),
    Differs(String, Vec<Expr>),
    /// `col = n` of an integer: FALSE wherever the column equals another integer.
    Is(String, i128),
    Missing(String),
    /// FALSE wherever the column is true (`when`), or wherever it is false.
    Unless(String, bool),
    Other,
}

/// A bare column of a CHECK, in lower case.
fn checked_column(e: &Expr) -> Option<String> {
    match strip(e) {
        Expr::Identifier(i) if !i.value.starts_with('@') => Some(i.value.to_ascii_lowercase()),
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
        let e = strip(e);
        let read = || -> Option<Atom> {
            Some(match e {
                Expr::IsNotNull(inner) => Atom::Holds(checked_column(inner)?),
                Expr::IsNull(inner) => Atom::Missing(checked_column(inner)?),
                // MySQL prints a column taken as a truth value as `0 <> col`, and NOT of one as `0 = col`.
                Expr::BinaryOp { left, op: BinaryOperator::NotEq, right } => match (checked_column(left), checked_column(right)) {
                    (Some(c), _) => Atom::Differs(c, vec![strip(right).clone()]),
                    (None, Some(c)) => Atom::Differs(c, vec![strip(left).clone()]),
                    _ => return None,
                },
                Expr::BinaryOp { left, op: BinaryOperator::Eq, right } => match (checked_column(left), checked_column(right)) {
                    (Some(c), _) => Atom::Is(c, checked_integer(right)?),
                    (None, Some(c)) => Atom::Is(c, checked_integer(left)?),
                    _ => return None,
                },
                // A list is compared under one collation, which any element's COLLATE or binary
                // string sets: each must be a literal read under the column's.
                Expr::InList { expr, list, negated: true } if list.iter().all(plain_literal) => Atom::Differs(checked_column(expr)?, list.iter().map(|v| strip(v).clone()).collect()),
                Expr::UnaryOp { op: UnaryOperator::Not, expr } => match strip(expr) {
                    Expr::BinaryOp { left, op: BinaryOperator::Eq, right } => Atom::Differs(checked_column(left)?, vec![strip(right).clone()]),
                    other => Atom::Unless(checked_column(other)?, true),
                },
                Expr::IsFalse(inner) | Expr::IsNotTrue(inner) => Atom::Unless(checked_column(inner)?, true),
                Expr::IsTrue(inner) | Expr::IsNotFalse(inner) => Atom::Unless(checked_column(inner)?, false),
                Expr::Identifier(_) => Atom::Unless(checked_column(e)?, false),
                _ => return None,
            })
        };
        read().unwrap_or(Atom::Other)
    }
}

/// An integer literal, written as one.
fn checked_integer(e: &Expr) -> Option<i128> {
    match strip(e) {
        Expr::Value(v) => match &v.value {
            ast::Value::Number(n, _) if !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) => n.parse().ok(),
            _ => None,
        },
        _ => None,
    }
}

/// The operands of an AND, through nested ANDs and parentheses.
fn and_terms(e: &Expr) -> Vec<&Expr> {
    match strip(e) {
        Expr::BinaryOp { left, op: BinaryOperator::And, right } => and_terms(left).into_iter().chain(and_terms(right)).collect(),
        other => vec![other],
    }
}

/// The arms of an OR, through nested ORs and parentheses.
fn or_terms(e: &Expr) -> Vec<&Expr> {
    match strip(e) {
        Expr::BinaryOp { left, op: BinaryOperator::Or, right } => or_terms(left).into_iter().chain(or_terms(right)).collect(),
        other => vec![other],
    }
}

/// A literal as a test or a CHECK writes it: a number, or a string with the introducer it has, in
/// lower case. A string must be ASCII with no backslash, so that it is the same characters in
/// every session's character set and under every SQL mode.
fn checked_literal(e: &Expr) -> Option<(Option<String>, &ast::Value)> {
    match strip(e) {
        Expr::Value(v) => match &v.value {
            ast::Value::Number(..) => Some((None, &v.value)),
            ast::Value::SingleQuotedString(s) if s.is_ascii() && !s.contains('\\') => Some((None, &v.value)),
            _ => None,
        },
        Expr::Prefixed { prefix, value } => match checked_literal(value)? {
            (None, value @ ast::Value::SingleQuotedString(_)) => Some((Some(prefix.value.to_ascii_lowercase()), value)),
            _ => None,
        },
        _ => None,
    }
}

/// Whether a literal is compared under the column's collation: a number, or a string with no
/// introducer or one of a character set ASCII is the same characters in, never a binary string.
fn plain_literal(e: &Expr) -> bool {
    match checked_literal(e) {
        Some((None, _)) => true,
        Some((Some(prefix), _)) => matches!(prefix.as_str(), "_utf8mb4" | "_utf8mb3" | "_utf8" | "_latin1" | "_ascii"),
        None => false,
    }
}

/// Whether a test's literal and a CHECK's are one value: the same number or string, the CHECK's
/// string read in a character set ASCII is the same characters in (the one of the session that made
/// the CHECK, which MySQL prints as an introducer) where the test's has no introducer. A string a
/// CHECK reads as binary compares its bytes where the test compares by the column's collation.
fn same_checked_literal(test: &Expr, check: &Expr) -> bool {
    let (Some((a, x)), Some((b, y))) = (checked_literal(test), checked_literal(check)) else { return false };
    x == y
        && match (a.as_deref(), b.as_deref()) {
            (None, None) => true,
            (None, Some(b)) => matches!(b, "_utf8mb4" | "_utf8mb3" | "_utf8" | "_latin1" | "_ascii"),
            (Some(a), Some(b)) => a == b,
            (Some(_), None) => false,
        }
}

/// What a column's data type makes a CHECK's comparison of it mean: a string compares by its
/// collation (not CHAR, which `PAD_CHAR_TO_FULL_LENGTH` reads padded), and an integer exactly, taken
/// as a truth value too; anything else (a float or a DECIMAL compared as a double, a date or a
/// TIMESTAMP read in the session's time zone or as a number, YEAR) reads no literal for certain.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    String,
    Integer,
    Other,
}

impl Kind {
    fn of(data_type: &str) -> Kind {
        match data_type.to_ascii_lowercase().as_str() {
            "varchar" | "text" | "tinytext" | "mediumtext" | "longtext" | "enum" | "set" => Kind::String,
            "tinyint" | "smallint" | "mediumint" | "int" | "bigint" => Kind::Integer,
            _ => Kind::Other,
        }
    }
}

/// What a WHERE says of one table's row: columns equal to a literal, boolean columns' truth, and
/// the columns it is strict in.
#[derive(Default)]
struct CheckFacts<'a> {
    equals: Vec<(String, &'a Expr)>,
    truths: Vec<(String, bool)>,
    holds: Vec<String>,
}

/// The positions of a plain SELECT's select list whose item is a bare column of a table that the
/// table's enforced CHECKs (`rows`, those [`crate::mysql`]'s `DEFINITIONS_QUERY` answers, by table)
/// hold to a value in every row the WHERE keeps. A row of a table passes each of its CHECKs, TRUE
/// or NULL, so one shaped `B1 OR … OR col IS NOT NULL` holds `col` to a value wherever each other
/// branch is FALSE, which a branch is where a conjunct of it is ([`Atom`]), and a conjunct is where a
/// top-level test of the WHERE about the same table's row says so: an equality with a literal,
/// a column taken as a truth value, or a test strict in the column. A bare column is read as the
/// table's only where the FROM is that table alone, and a table an outer join may null takes only a
/// claim a test of its own row proves, which a row of NULLs fails. A CHECK of the column alone
/// needs no test. A table's CHECKs are those of the table the server names for the name the
/// statement writes (`named`), and a conjunct reads only where the column's data type, which the
/// definition lists beside the CHECKs, gives it one meaning ([`Kind`]).
pub(crate) fn checked(q: &Query, rows: &[Vec<serde_json::Value>], named: &crate::mysql_names::Answers) -> Vec<usize> {
    let Some(select) = checkable(q) else { return Vec::new() };
    let items = checked_items(q, select);
    if items.is_empty() {
        return Vec::new();
    }
    let mut factors = Vec::new();
    for item in &select.from {
        flatten(&item.relation, &mut factors);
        for join in &item.joins {
            flatten(&join.relation, &mut factors);
        }
    }
    let alone = factors.len() == 1 && items.len() == 1;
    let every = from_names(&select.from);
    let nullable = nulled(&select.from);
    // A column of a FROM item, by the item's name.
    let owner = |parts: &[String]| -> Option<(String, String)> {
        match parts {
            [column] if alone => Some((items[0].0.clone(), column.clone())),
            // Every item of the FROM counted, derived tables and WITH queries too: with
            // `lower_case_table_names` 0, `t` and `T` are two items.
            [item, column] if every.iter().filter(|name| *name == item).count() == 1 && items.iter().any(|(name, _)| name == item) => Some((item.clone(), column.clone())),
            _ => None,
        }
    };
    let tests: Vec<&Expr> = select.selection.as_ref().map(and_terms).unwrap_or_default();
    let strict: Vec<Vec<String>> = select.selection.as_ref().map(strict_in).unwrap_or_default();
    let mut held: Vec<(String, String)> = Vec::new();
    for (item, table) in &items {
        // The table the server reads for the name, whose rows came back under its own name.
        let Some(server) = named.name(table) else { continue };
        let ours = |row: &&Vec<serde_json::Value>| row.first().and_then(serde_json::Value::as_str) == Some(server);
        // Its CHECKs and its columns, as a JSON object, or as its text.
        let definition: serde_json::Value = rows.iter().find(ours).and_then(|row| row.get(3)).and_then(|v| match v {
            serde_json::Value::String(text) => serde_json::from_str(text).ok(),
            other => Some(other.clone()),
        }).unwrap_or_default();
        let list = |key: &str| definition.get(key).and_then(serde_json::Value::as_array).cloned().unwrap_or_default();
        // A virtual generated column holds no value of its own: each read computes it again, in its
        // own session, where the CHECK read what the writer's computed.
        let columns = list("columns");
        let stored = |c: &&serde_json::Value| !c.get("x").and_then(serde_json::Value::as_str).is_some_and(|extra| extra.to_ascii_uppercase().contains("VIRTUAL GENERATED"));
        let kinds: HashMap<String, Kind> = columns.iter().filter(stored).filter_map(|c| Some((c.get("n")?.as_str()?.to_ascii_lowercase(), Kind::of(c.get("t")?.as_str()?)))).collect();
        let kind = |c: &str| kinds.get(c).copied().unwrap_or(Kind::Other);
        let mut facts = CheckFacts::default();
        let mine = |e: &Expr| column(e).and_then(|parts| owner(parts.as_slice())).filter(|(of, _)| of == item).map(|(_, c)| c);
        for &test in &tests {
            match test {
                Expr::BinaryOp { left, op: BinaryOperator::Eq, right } => {
                    for (c, value) in [(left, right), (right, left)] {
                        if let Some(c) = mine(&**c).filter(|_| checked_literal(value).is_some()) {
                            facts.equals.push((c, strip(value)));
                        }
                    }
                }
                Expr::UnaryOp { op: UnaryOperator::Not, expr } => facts.truths.extend(mine(&**expr).map(|c| (c, false))),
                Expr::IsTrue(inner) => facts.truths.extend(mine(&**inner).map(|c| (c, true))),
                Expr::IsFalse(inner) => facts.truths.extend(mine(&**inner).map(|c| (c, false))),
                e @ (Expr::Identifier(_) | Expr::CompoundIdentifier(_)) => facts.truths.extend(mine(e).map(|c| (c, true))),
                _ => {}
            }
        }
        facts.holds.extend(strict.iter().filter_map(|parts| owner(parts.as_slice())).filter(|(of, _)| of == item).map(|(_, c)| c));
        let falsified = |atom: &Atom| match atom {
            // A string compares as one with a string column, a number as one with an integer column;
            // and a truth value is the value `<> 0`, compared as MySQL compares it with 0.
            Atom::Differs(c, values) => {
                let read = |w: &Expr| match checked_literal(w) {
                    Some((_, ast::Value::Number(..))) => kind(c) == Kind::Integer,
                    Some(_) => kind(c) == Kind::String,
                    None => false,
                };
                facts.equals.iter().any(|(f, v)| f == c && values.iter().any(|w| read(w) && same_checked_literal(v, w))) || (kind(c) == Kind::Integer && values.iter().any(|w| checked_integer(w) == Some(0)) && facts.truths.contains(&(c.clone(), false)))
            }
            Atom::Is(c, n) => kind(c) == Kind::Integer && (facts.equals.iter().any(|(f, v)| f == c && checked_integer(v).is_some_and(|m| m != *n)) || (*n == 0 && facts.truths.contains(&(c.clone(), true)))),
            Atom::Missing(c) => kinds.contains_key(c) && facts.holds.contains(c),
            Atom::Unless(c, when) => kind(c) == Kind::Integer && facts.truths.contains(&(c.clone(), *when)),
            Atom::Holds(_) | Atom::Other => false,
        };
        let checks = list("checks");
        let clauses = checks.iter().filter_map(serde_json::Value::as_str).filter_map(crate::mysql::check_clause).filter_map(|text| crate::mysql::parse_expr(&text));
        for check in clauses {
            for clause in and_terms(&check) {
                let branches: Vec<Vec<Atom>> = or_terms(clause).into_iter().map(|b| and_terms(b).into_iter().map(Atom::read).collect()).collect();
                let found = reylo_engine_core::implied::held(&branches, |atom| falsified(atom).then_some(()));
                held.extend(found.into_iter().filter(|h| (h.factual || !nullable.contains(item)) && kinds.contains_key(&h.column)).map(|h| (item.clone(), h.column)));
            }
        }
    }
    select
        .projection
        .iter()
        .enumerate()
        .filter(|(_, p)| match p {
            SelectItem::UnnamedExpr(e) | SelectItem::ExprWithAlias { expr: e, .. } => column(e).and_then(|parts| owner(parts.as_slice())).is_some_and(|read| held.contains(&read)),
            _ => false,
        })
        .map(|(i, _)| i)
        .collect()
}
