//! Whether a SELECT returns one row at most, from the unique keys of what it reads: tables, and
//! derived tables, WITH queries and views through the keys their own statements keep.
//!
//! One SELECT's FROM is flattened out of its joins into items and the equalities that may pin
//! one. Call an item **determined** when every row of the FROM carries the same row of it, or that
//! row's null extension; when every item is, the FROM has one row at most. The closure that finds
//! them, as the Postgres engine's:
//!
//! 1. A WHERE conjunct `r.k = v` for each column of a unique key of item `r`, where `v` reads no
//!    column of `r` and only columns of determined items (or no column), determines `r` in any
//!    join: the `=` rejects a null-extended row.
//! 2. The same equalities in the ON clause of an inner join determine either side, and of a LEFT
//!    JOIN its right side (RIGHT JOIN mirrors it). A USING and a NATURAL join are the ON of the
//!    equalities they stand for ([`From::merge`]). A FULL JOIN is refused.
//! 3. A derived table, a WITH query or a view that is one row at most is determined.
//! 4. A LATERAL derived table bounded so is determined once every other item is: it is computed
//!    anew for each row of the rest.
//!
//! A derived table's, a WITH query's or a view's unique keys are read from its statement
//! ([`output_keys`]), and pin it as a table's pin the table.
//!
//! An equality pins a key column only where it compares the column as it is: with a value of the
//! column's class ([`compares_as_is`]), and with a column only where both are exact numbers or both
//! strings the server compares as the key's index does ([`Held::pinned_by`]). An exact number
//! compared with a FLOAT or DOUBLE compares as a double.

use crate::mysql::{builtin, casts_to_text, compares_as_is, const_limit, deterministic, has_aggregate, is_dual, is_variable, lists_aggregate, names_column, one_before_limit, output_position, reads_column, select_of, value_class, Class, Keys};
use crate::mysql_names::Reads;
use syntax::mysql::ast::{self, Distinct, Expr, GroupByExpr, JoinConstraint, JoinOperator, ObjectNamePart, Query, Select, SelectItem, SelectItemQualifiedWildcardKind, SetExpr, TableFactor, TableWithJoins};
use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;

/// One WITH query in scope: its name as written, its body (`None` for one of a RECURSIVE WITH),
/// how many of the entries before it its body sees, and the names its column list gives its
/// columns, by position.
pub(crate) type Cte<'a> = (String, Option<&'a Query>, usize, Vec<String>);

/// The collation of a binary string: a BINARY, a VARBINARY or a BLOB.
pub(crate) const BINARY: &str = "binary";

/// The WITH queries in scope, outermost first.
pub(crate) type Ctes<'a> = Vec<Cte<'a>>;

/// `outer` with a query's own WITH queries after it.
pub(crate) fn ctes_of<'a>(q: &'a Query, outer: &[Cte<'a>]) -> Ctes<'a> {
    let mut out: Ctes<'a> = outer.to_vec();
    if let Some(w) = &q.with {
        for c in &w.cte_tables {
            let body = (!w.recursive).then_some(c.query.as_ref());
            // A WITH query's body sees the ones before it, and with RECURSIVE itself too.
            let sees = out.len();
            out.push((c.alias.name.value.clone(), body, sees, c.alias.columns.iter().map(|c| c.name.value.to_ascii_lowercase()).collect()));
        }
    }
    out
}

/// One column of a key of a derived table's rows: its name in their output, in lower case, and
/// what it holds.
#[derive(Debug, Clone)]
pub(crate) struct Part {
    name: String,
    held: Held,
}

type Key = Vec<Part>;

/// What a column holds, where the engine can tell: what it compares as, and its type as the catalog
/// writes it with its collation (`bigint`, `varchar(10) latin1_bin`) and the collation its strings
/// compare under, where it passes a column of a table or a view through.
#[derive(Debug, Clone, Default, PartialEq)]
struct Held {
    class: Option<Class>,
    ty: Option<String>,
    collation: Option<String>,
}

impl Held {
    /// Whether a column that holds `value` equals one value at most of a key column that holds
    /// `self`: both are exact numbers, or both are strings and the server compares them under the
    /// key's own collation, which its index tells its values apart by, or byte for byte, which finds
    /// no two of them equal either. Of two columns it compares byte for byte where either is a
    /// binary string, whatever the other's collation. Where their collations differ otherwise it
    /// takes one that may find two of the key's values equal: `utf8mb4_bin` ignores the trailing
    /// spaces `utf8mb4_0900_ai_ci` counts, and a `latin1` key converts to the other's character set.
    fn pinned_by(&self, value: &Held) -> bool {
        if self.class.is_some_and(Class::exact) {
            return value.class.is_some_and(Class::exact);
        }
        match (&self.collation, &value.collation) {
            (Some(key), Some(value)) => key == value || [key, value].into_iter().any(|collation| collation == BINARY),
            _ => false,
        }
    }

    /// What it holds as a column of the key a GROUP BY or a DISTINCT gives its rows. The server may
    /// sort the rows to group them, and of a text under a PAD SPACE collation it sorts by the first
    /// `max_sort_length` bytes alone, so one longer text may come back as several rows: no other
    /// column finds one row by it. A binary string sorts whole, and so does a text under a NO PAD
    /// collation, which are the `_0900_` ones.
    fn grouped(self) -> Held {
        Held { collation: self.collation.filter(|collation| collation == BINARY || collation.contains("_0900_")), ..self }
    }

    /// What a set operation's column holds, of a left side's column that holds `self` and a right
    /// side's that holds `other`. Both of one type, the column is the left side's as it is.
    /// Otherwise the server converts both sides' values to a type that takes either, in which two of
    /// one side's may be one value: `BIGINT` and `DOUBLE` make a `DOUBLE`, `latin1_bin` and
    /// `utf8mb4_0900_ai_ci` text an `utf8mb4_0900_ai_ci` one, `TIMESTAMP` and `DATETIME` a
    /// `DATETIME`. Of that type only two exact numbers say what it compares as: an exact number, wide
    /// where either is.
    fn joined(&self, other: &Held) -> Held {
        if self.ty.is_some() && self.ty == other.ty {
            return self.clone();
        }
        let class = match (self.class, other.class) {
            // A wide BIT keeps its class beside another BIT, and beside another number is a BIGINT
            // or a DECIMAL, which it pins no more than.
            (Some(a), Some(b)) if a.exact() && b.exact() => Some(if a == Class::Bits || b == Class::Bits {
                Class::Bits
            } else if a == Class::Wide || b == Class::Wide {
                Class::Wide
            } else {
                Class::Number
            }),
            _ => None,
        };
        Held { class, ty: None, collation: None }
    }
}

pub(crate) enum Source<'a> {
    /// A table, by the name the statement gives it.
    Table(String),
    /// A derived table, a WITH query or a view, with the WITH queries its statement sees, and
    /// whether that statement sees the FROM items of an enclosing query ([`From::enclosed`]).
    Query(&'a Query, Ctes<'a>, bool),
    /// A LATERAL derived table, which sees the FROM items of the query it is in.
    Lateral(&'a Query, Ctes<'a>),
    /// Anything the proof does not read: a table function, a recursive WITH query.
    Other,
}

pub(crate) struct Item<'a> {
    /// The name its columns go by, as written.
    alias: String,
    pub(crate) source: Source<'a>,
    /// Whether an outer join can null-extend it.
    nullable: bool,
    /// Whether its alias renames its columns where the proof cannot follow: a table's or a LATERAL
    /// derived table's.
    pub(crate) renamed: bool,
    /// The names a derived table's, a WITH query's or a view's columns go by, by position, where a
    /// column list renames them.
    pub(crate) columns: Vec<String>,
}

struct Conjunct<'a> {
    /// A condition the statement writes, or an equality a USING or a NATURAL join stands for.
    expr: Cow<'a, Expr>,
    /// For an ON clause, the items its names may be of, which are those its join joins.
    sees: Option<Range<usize>>,
    /// For a join's, the items it may pin; `None` for the WHERE, which may pin any.
    may_pin: Option<Vec<usize>>,
    /// Whether it holds of every row the FROM returns.
    inner: bool,
}

/// A column a USING or a NATURAL join merges, in lower case. A bare name for it reads the left side's
/// column (the right side's under a RIGHT JOIN), or one equal to it.
struct Merged {
    column: String,
    /// The items the join joins.
    items: Range<usize>,
    /// The item whose column a bare name reads as it is: none where the two sides' types differ, or
    /// are not known.
    of: Option<usize>,
}

/// A column a USING or a NATURAL join merges, as the join reads it alone: the item of each side whose
/// column it compares, where the proof knows both, and [`Merged::of`].
#[derive(Clone)]
struct Merging {
    column: String,
    sides: Option<(usize, usize)>,
    of: Option<usize>,
}

/// A join of the items `left` and `right`.
struct Joined {
    left: Range<usize>,
    right: Range<usize>,
    /// The items its condition may pin.
    may_pin: Vec<usize>,
    inner: bool,
    /// Whether it is a RIGHT JOIN.
    mirrored: bool,
}

/// Where a column reference points.
pub(crate) enum Placed {
    Item(usize, String),
    /// A column of an enclosing query.
    Outside,
    Unknown,
}

pub(crate) struct From<'a> {
    pub(crate) items: Vec<Item<'a>>,
    conjuncts: Vec<Conjunct<'a>>,
    /// The columns USING and NATURAL joins merge, a join's after those of the joins inside it.
    merges: Vec<Merged>,
    /// Whether a NATURAL join merges columns the proof cannot name, so that any bare name may be one.
    natural: bool,
    pub(crate) refused: Option<&'static str>,
    /// Whether the SELECT sees the FROM items of an enclosing query, as a LATERAL derived table's
    /// does and every query inside one: there a qualifier that matches one of its own items only in
    /// another case is, on a server that keeps case, an enclosing item's spelled the same.
    enclosed: bool,
    /// Whether the server folds the comparisons of the SELECT's WHERE and inner joins
    /// ([`From::compares`]): it does where the SELECT is a query of its own, or is merged into
    /// one outside any outer join's nullable side, and not where it is merged onto that side, whose
    /// ON then holds its WHERE ([`From::child_folds`]).
    folds: bool,
    keys: &'a Keys,
    /// The WITH queries the SELECT sees, which its subqueries see too.
    ctes: Ctes<'a>,
}

impl<'a> From<'a> {
    pub(crate) fn read(s: &'a Select, ctes: &[Cte<'a>], enclosed: bool, folds: bool, keys: &'a Keys) -> From<'a> {
        let mut from = From { items: Vec::new(), conjuncts: Vec::new(), merges: Vec::new(), natural: false, refused: None, enclosed, folds, keys, ctes: ctes.to_vec() };
        for twj in &s.from {
            from.flatten(twj, ctes, false);
        }
        // An ON whose bare name is read as a column a join around it merges, which it does not see.
        if from.merges_any() {
            let mut tests = std::mem::take(&mut from.conjuncts);
            let beyond = |name: &Vec<String>, sees: &Range<usize>| matches!(name.as_slice(), [column] if from.merged(column).flatten().is_some_and(|i| !sees.contains(&i)));
            tests.retain(|c| {
                let Some(sees) = c.sees.as_ref().filter(|sees| sees.len() < from.items.len()) else { return true };
                crate::mysql_nulls::read(&c.expr).is_some_and(|names| !names.own.iter().chain(&names.nested).any(|name| beyond(name, sees)))
            });
            from.conjuncts = tests;
        }
        if let Some(w) = &s.selection {
            for expr in conjuncts(w) {
                from.conjuncts.push(Conjunct { expr: Cow::Borrowed(expr), sees: None, may_pin: None, inner: true });
            }
        }
        from
    }

    fn flatten(&mut self, twj: &'a TableWithJoins, ctes: &[Cte<'a>], nullable: bool) {
        let start = self.items.len();
        self.factor(&twj.relation, ctes, nullable);
        for join in &twj.joins {
            enum Kind {
                Inner,
                Left,
                Right,
            }
            let (kind, constraint) = match &join.join_operator {
                JoinOperator::Join(c) | JoinOperator::Inner(c) | JoinOperator::CrossJoin(c) | JoinOperator::StraightJoin(c) => (Kind::Inner, c),
                JoinOperator::Left(c) | JoinOperator::LeftOuter(c) => (Kind::Left, c),
                JoinOperator::Right(c) | JoinOperator::RightOuter(c) => (Kind::Right, c),
                _ => {
                    self.refused = Some("a FULL JOIN returns a row for each side that matches nothing, and the engine reads no other join than inner, left and right");
                    return;
                }
            };
            let middle = self.items.len();
            self.factor(&join.relation, ctes, nullable || matches!(kind, Kind::Left));
            let end = self.items.len();
            if matches!(kind, Kind::Right) {
                for item in &mut self.items[start..middle] {
                    item.nullable = true;
                }
            }
            let (may_pin, inner): (Vec<usize>, bool) = match kind {
                Kind::Inner => ((start..end).collect(), true),
                Kind::Left => ((middle..end).collect(), false),
                Kind::Right => ((start..middle).collect(), false),
            };
            let joined = Joined { left: start..middle, right: middle..end, may_pin, inner, mirrored: matches!(kind, Kind::Right) };
            match constraint {
                JoinConstraint::On(on) => {
                    for expr in conjuncts(on) {
                        self.conjuncts.push(Conjunct { expr: Cow::Borrowed(expr), sees: Some(start..end), may_pin: Some(joined.may_pin.clone()), inner });
                    }
                }
                JoinConstraint::Using(_) | JoinConstraint::Natural => match self.merging(constraint, &joined) {
                    Some(merging) => self.merge(merging, &joined),
                    None => self.natural = true,
                },
                JoinConstraint::None => {}
            }
        }
    }

    /// Read a join that merges columns as the equalities it stands for, one for each.
    fn merge(&mut self, merging: Vec<Merging>, join: &Joined) {
        for Merging { column, sides, of } in merging {
            if let Some((l, r)) = sides {
                let [left, right] = [l, r].map(|i| Box::new(Expr::CompoundIdentifier(vec![ast::Ident::new(self.items[i].alias.clone()), ast::Ident::new(column.clone())])));
                self.conjuncts.push(Conjunct { expr: Cow::Owned(Expr::BinaryOp { left, op: ast::BinaryOperator::Eq, right }), sees: None, may_pin: Some(join.may_pin.clone()), inner: join.inner });
            }
            self.merges.push(Merged { column, items: join.left.start..join.right.end, of });
        }
    }

    /// The columns a USING or a NATURAL join merges, read once while a [`finding`] runs: what each
    /// side's column holds is read through the queries that side reads. `None` for a NATURAL join that
    /// may merge a column the proof cannot name, an INVISIBLE one among them.
    fn merging(&self, constraint: &JoinConstraint, join: &Joined) -> Option<Vec<Merging>> {
        found_at(|found| &mut found.merges, std::ptr::from_ref(constraint) as usize, &self.ctes, self.enclosed, self.folds, || {
            let columns: Vec<String> = match constraint {
                JoinConstraint::Using(names) => names.iter().filter_map(|name| Some(name.0.last()?.as_ident()?.value.to_ascii_lowercase())).collect(),
                _ => {
                    let shown = |side: &Range<usize>| Some(side.clone().map(|i| self.columns(i).filter(|columns| self.star(i).as_ref() == Some(columns))).collect::<Option<Vec<_>>>()?.concat());
                    let (left, right) = shown(&join.left).zip(shown(&join.right))?;
                    left.into_iter().filter(|column| right.contains(column)).collect()
                }
            };
            Some(columns.into_iter().map(|column| {
                let sides = self.holder(&column, &join.left).zip(self.holder(&column, &join.right));
                let of = sides.filter(|(l, r)| {
                    let ty = self.held(*l, &column).ty;
                    ty.is_some() && ty == self.held(*r, &column).ty
                });
                Merging { column, sides, of: of.map(|(l, r)| if join.mirrored { r } else { l }) }
            }).collect())
        })
    }

    /// The item of one side of a join whose column a USING or a NATURAL join of the name compares: the
    /// one item there that has the column, or the one whose column a join inside the side merged it
    /// into. The server refuses a name two of them have.
    fn holder(&self, column: &str, side: &Range<usize>) -> Option<usize> {
        if self.natural {
            return None;
        }
        if let Some(merged) = self.merges.iter().rev().find(|m| m.column == column && side.start <= m.items.start && m.items.end <= side.end) {
            return merged.of;
        }
        let mut having = side.clone().filter(|i| self.columns(*i).is_some_and(|columns| columns.iter().any(|c| c == column)));
        having.next().filter(|_| having.next().is_none())
    }

    /// For a bare name, in lower case, that a USING or a NATURAL join may merge, the item whose column
    /// it reads as it is, if it reads one so ([`Merged::of`]). The last such join is the outermost,
    /// whose column the name is.
    fn merged(&self, column: &str) -> Option<Option<usize>> {
        if self.natural {
            return Some(None);
        }
        self.merges.iter().rev().find(|m| m.column == column).map(|m| m.of)
    }

    /// Whether a join merges columns, which a `*` then lists first.
    pub(crate) fn merges_any(&self) -> bool {
        self.natural || !self.merges.is_empty()
    }

    fn factor(&mut self, factor: &'a TableFactor, ctes: &[Cte<'a>], nullable: bool) {
        let named = |a: &ast::TableAlias| (a.name.value.clone(), !a.columns.is_empty());
        match factor {
            TableFactor::Table { name, alias, args: None, .. } => {
                let table = match name.0.as_slice() {
                    [ObjectNamePart::Identifier(t)] => Some(t.value.clone()),
                    // A view's statement names each table with the view's own schema, spelled as it
                    // is: one that differs from it in case alone is another where the server keeps case.
                    [ObjectNamePart::Identifier(s), ObjectNamePart::Identifier(t)] if self.keys.schema.as_deref() == Some(s.value.as_str()) => Some(t.value.clone()),
                    _ => None,
                };
                let Some(table) = table else {
                    let alias = alias.as_ref().map(|a| a.name.value.clone()).unwrap_or_default();
                    self.items.push(Item { alias, source: Source::Other, nullable, renamed: true, columns: Vec::new() });
                    return;
                };
                let lower = table.to_ascii_lowercase();
                let own: Vec<String> = alias.as_ref().map(|a| a.columns.iter().map(|c| c.name.value.to_ascii_lowercase()).collect()).unwrap_or_default();
                let (alias, renamed) = alias.as_ref().map(named).unwrap_or_else(|| (table.clone(), false));
                let unqualified = name.0.len() == 1;
                let reads = match unqualified {
                    true => crate::mysql_names::with_query(ctes.iter().map(|(n, _, _, _)| n.as_str()), &table),
                    false => Reads::Table,
                };
                let (source, columns) = match reads {
                    // A WITH query MySQL may read otherwise where it is read has no rows to follow,
                    // nor has a name one server reads as a WITH query and another as a table.
                    Reads::With(_) if self.keys.rebound.has(&lower) => (Source::Other, Vec::new()),
                    Reads::Unknown => (Source::Other, Vec::new()),
                    Reads::With(at) => match ctes[at].1 {
                        Some(body) => (Source::Query(body, ctes[..ctes[at].2].to_vec(), self.enclosed), overlay(&ctes[at].3, &own)),
                        None => (Source::Other, Vec::new()),
                    },
                    // A view's statement sees none of the WITH queries of the statement that reads it.
                    Reads::Table => match self.keys.view(&table) {
                        // The stored definition leaves out a view's column list, which renames its
                        // columns by position: the view's own columns, in order, are their names.
                        Some(view) => {
                            match (self.keys.columns(&table), output_names(view, &[], false, self.keys)) {
                                (Some(named), Some(defined)) if named.len() == defined.len() => (Source::Query(view, Vec::new(), false), overlay(if named == defined { &[] } else { &named }, &own)),
                                _ => (Source::Other, Vec::new()),
                            }
                        }
                        None => (Source::Table(table), Vec::new()),
                    },
                };
                let renamed = renamed && matches!(source, Source::Table(_) | Source::Other);
                self.items.push(Item { alias, source, nullable, renamed, columns });
            }
            TableFactor::Derived { lateral, subquery, alias, .. } => {
                let columns: Vec<String> = alias.as_ref().map(|a| a.columns.iter().map(|c| c.name.value.to_ascii_lowercase()).collect()).unwrap_or_default();
                let (alias, renamed) = alias.as_ref().map(named).unwrap_or_default();
                let item = if *lateral { Item { alias, source: Source::Lateral(subquery, ctes.to_vec()), nullable, renamed, columns: Vec::new() } } else { Item { alias, source: Source::Query(subquery, ctes.to_vec(), self.enclosed), nullable, renamed: false, columns } };
                self.items.push(item);
            }
            TableFactor::NestedJoin { table_with_joins, alias: None } => self.flatten(table_with_joins, ctes, nullable),
            TableFactor::NestedJoin { .. } => self.refused = Some("a join with an alias of its own hides the names of the tables it joins"),
            _ => {
                let alias = match factor {
                    TableFactor::Table { alias, .. } | TableFactor::JsonTable { alias, .. } | TableFactor::Function { alias, .. } | TableFactor::UNNEST { alias, .. } => alias.as_ref(),
                    _ => None,
                };
                match alias {
                    Some(a) => self.items.push(Item { alias: a.name.value.clone(), source: Source::Other, nullable, renamed: true, columns: Vec::new() }),
                    None => self.refused = Some("a FROM item the engine cannot name"),
                }
            }
        }
    }

    /// The columns of item `i`, in lower case, where they are known.
    fn columns(&self, i: usize) -> Option<Vec<String>> {
        let item = &self.items[i];
        if item.renamed {
            return None;
        }
        match &item.source {
            Source::Table(t) => self.keys.columns(t),
            Source::Query(q, ctes, enclosed) => renamed_names(output_names(q, ctes, *enclosed, self.keys)?, &item.columns),
            Source::Lateral(q, ctes) => output_names(q, ctes, true, self.keys),
            Source::Other => None,
        }
    }

    /// The columns a `*` reads of item `i`: a table's but its INVISIBLE ones.
    pub(crate) fn star(&self, i: usize) -> Option<Vec<String>> {
        match &self.items[i].source {
            Source::Table(t) if !self.items[i].renamed => self.keys.star(t),
            _ => self.columns(i),
        }
    }

    /// The item a qualifier names ([`crate::mysql_names::item`]).
    pub(crate) fn named(&self, qualifier: &str) -> Option<usize> {
        crate::mysql_names::item(self.items.iter().map(|it| it.alias.as_str()), qualifier)
    }

    /// The item a column reference reads.
    fn place(&self, parts: &[ast::Ident]) -> Placed {
        let qualified = |q: &ast::Ident, c: &ast::Ident| match self.named(&q.value) {
            // Spelled otherwise than the item, it may be an enclosing item's ([`From::enclosed`]).
            Some(i) if self.enclosed && self.items[i].alias != q.value => Placed::Unknown,
            Some(i) if !self.items[i].renamed => Placed::Item(i, c.value.to_ascii_lowercase()),
            Some(_) => Placed::Unknown,
            // Two items it may match: either may be the one it reads.
            None if self.items.iter().any(|it| crate::mysql_names::may_match(&it.alias, &q.value)) => Placed::Unknown,
            None => Placed::Outside,
        };
        match parts {
            [q, c] => qualified(q, c),
            // The view's own schema as it is spelled ([`From::factor`]).
            [s, q, c] if self.keys.schema.as_deref() == Some(s.value.as_str()) => qualified(q, c),
            [c] => {
                let c = &c.value.to_ascii_lowercase();
                if let Some(of) = self.merged(c) {
                    return of.map_or(Placed::Unknown, |i| Placed::Item(i, c.clone()));
                }
                let mut known = true;
                let mut having = Vec::new();
                for i in 0..self.items.len() {
                    match self.columns(i) {
                        Some(columns) if columns.contains(c) => having.push(i),
                        Some(_) => {}
                        None => known = false,
                    }
                }
                match having.as_slice() {
                    [i] => Placed::Item(*i, c.clone()),
                    [] if known => Placed::Outside,
                    // Without the columns, a bare name is the one item's, or the one item's
                    // whose key holds a column of the name.
                    [] if self.items.len() == 1 => Placed::Item(0, c.clone()),
                    [] => {
                        let owners: Vec<usize> = (0..self.items.len())
                            .filter(|i| matches!(&self.items[*i].source, Source::Table(t) if self.keys.keys(t).iter().flatten().any(|k| k == c)))
                            .collect();
                        match owners.as_slice() {
                            [i] => Placed::Item(*i, c.clone()),
                            _ => Placed::Unknown,
                        }
                    }
                    _ => Placed::Unknown,
                }
            }
            _ => Placed::Unknown,
        }
    }

    pub(crate) fn place_expr(&self, e: &Expr) -> Option<Placed> {
        match e {
            _ if is_variable(e) => None,
            // A system variable (`@@version`, `@@session.sql_mode`) is no item's, though one may have
            // a column of that name in quotes.
            Expr::Identifier(i) if !names_column(i) => Some(Placed::Outside),
            Expr::CompoundIdentifier(parts) if parts.first().is_some_and(|i| !names_column(i)) => Some(Placed::Outside),
            Expr::Identifier(i) => Some(self.place(std::slice::from_ref(i))),
            Expr::CompoundIdentifier(parts) => Some(self.place(parts)),
            Expr::Nested(inner) => self.place_expr(inner),
            _ => None,
        }
    }

    /// The items an expression reads, or `None` when one of its columns cannot be placed or it
    /// holds what the walk does not read.
    fn reads(&self, e: &Expr) -> Option<Vec<usize>> {
        if is_variable(e) {
            return None;
        }
        match e {
            Expr::Identifier(_) | Expr::CompoundIdentifier(_) => match self.place_expr(e)? {
                Placed::Item(i, _) => Some(vec![i]),
                Placed::Outside => Some(Vec::new()),
                Placed::Unknown => None,
            },
            Expr::Value(_) | Expr::TypedString { .. } => Some(Vec::new()),
            Expr::Nested(inner) | Expr::UnaryOp { expr: inner, .. } | Expr::Cast { expr: inner, .. } => self.reads(inner),
            Expr::BinaryOp { left, right, .. } => {
                let mut out = self.reads(left)?;
                out.extend(self.reads(right)?);
                Some(out)
            }
            Expr::Function(f) => match &f.args {
                ast::FunctionArguments::None => Some(Vec::new()),
                ast::FunctionArguments::List(list) => {
                    let mut out = Vec::new();
                    for a in &list.args {
                        match a {
                            ast::FunctionArg::Unnamed(ast::FunctionArgExpr::Expr(x)) => out.extend(self.reads(x)?),
                            _ => return None,
                        }
                    }
                    Some(out)
                }
                ast::FunctionArguments::Subquery(_) => None,
            },
            _ => None,
        }
    }

    /// What column `column` of item `i` holds.
    fn held(&self, i: usize, column: &str) -> Held {
        match &self.items[i].source {
            Source::Table(t) => Held { class: self.keys.class_of(t, column), ty: self.keys.type_of(t, column), collation: self.keys.collation_of(t, column) },
            Source::Query(q, ctes, enclosed) => Output::read(column, &self.items[i].columns).map_or_else(Held::default, |output| output_held(q, ctes, *enclosed, self.keys, output)),
            Source::Lateral(q, ctes) => output_held(q, ctes, true, self.keys, Output::Named(column)),
            Source::Other => Held::default(),
        }
    }

    /// Whether `e` is `column = value` for this column of item `i`, where the value reads no column
    /// of `i`, only columns of `done` items and of enclosing queries, gives every row one value,
    /// and compares the column as it is.
    ///
    /// A row compares field by field, each field against the value at its place: `(a, b) = (x,
    /// y)`, `(a, b) = (SELECT x, y …)`, and `(a, b) IN (SELECT x, y …)` of one row at most. An IN
    /// list of one value is that value's `=`. `folded` says the server folds the comparison
    /// ([`From::compares`]).
    fn equates(&self, e: &Expr, i: usize, column: &str, held: &Held, done: &[bool], folded: bool) -> bool {
        let own = |side: &Expr| matches!(self.place_expr(side), Some(Placed::Item(j, c)) if j == i && c == column);
        let eq = |left: &Expr, right: &Expr| Expr::BinaryOp { left: Box::new(left.clone()), op: ast::BinaryOperator::Eq, right: Box::new(right.clone()) };
        match e {
            Expr::InSubquery { expr, subquery, negated: false } => match expr.as_ref() {
                Expr::Tuple(fields) => fields.iter().enumerate().any(|(at, field)| own(field) && self.subquery_value(subquery, at, fields.len(), held, i, done, true, folded)),
                expr => own(expr) && self.subquery_value(subquery, 0, 1, held, i, done, true, folded),
            },
            // `IN (v)` of one value compares as `= v` where the key is an exact number: IN converts
            // its values by a type of its own, which for a temporal key and a number is not the
            // key's. `IN ((SELECT …))` is an IN of the subquery's every row, however the
            // parentheses read.
            Expr::InList { expr, list, negated: false } if list.len() == 1 && !is_subquery(&list[0]) && held.class.is_some_and(Class::exact) => self.equates(&eq(expr, &list[0]), i, column, held, done, folded),
            Expr::BinaryOp { left, op: ast::BinaryOperator::Eq, right } => match (left.as_ref(), right.as_ref()) {
                (Expr::Tuple(l), Expr::Tuple(r)) => l.len() == r.len() && l.iter().zip(r).any(|(a, b)| self.equates(&eq(a, b), i, column, held, done, folded)),
                (Expr::Tuple(fields), Expr::Subquery(q)) | (Expr::Subquery(q), Expr::Tuple(fields)) => fields.iter().enumerate().any(|(at, field)| own(field) && self.subquery_value(q, at, fields.len(), held, i, done, false, folded)),
                _ => [(left, right), (right, left)].into_iter().any(|(side, value)| {
                    own(side)
                        && match value.as_ref() {
                            Expr::Subquery(q) => self.subquery_value(q, 0, 1, held, i, done, false, folded),
                            value => self.reads(value).is_some_and(|read| read.iter().all(|j| *j != i && done[*j])) && self.compares(held, value, folded),
                        }
                }),
            },
            _ => false,
        }
    }

    /// Whether the value at place `at` of subquery `q`'s row, compared with a key column of item `i`
    /// that holds `held`, is one value for every row: a plain SELECT over tables, which reads no column of `i`,
    /// of this FROM only `done` items' and otherwise only its own tables' and enclosing queries',
    /// calls nothing that changes from row to row, and returns what a column would that pins the
    /// key's ([`Held::pinned_by`]). The server refuses a
    /// scalar subquery of more than one row; IN takes any number, so for it (`bounded`) the
    /// subquery must be proved to return one row at most.
    fn subquery_value(&self, q: &Query, at: usize, count: usize, held: &Held, i: usize, done: &[bool], bounded: bool, folded: bool) -> bool {
        let Some(s) = plain(q) else { return false };
        // The value at place `at` of a row of `count`, where every item is one value: a `*` is as
        // many as it expands to.
        let values: Option<Vec<&Expr>> = s.projection.iter().map(|item| match item {
            SelectItem::UnnamedExpr(value) | SelectItem::ExprWithAlias { expr: value, .. } => Some(value),
            _ => None,
        }).collect();
        let Some(values) = values.filter(|v| v.len() == count) else { return false };
        let value = values[at];
        let GroupByExpr::Expressions(group, modifiers) = &s.group_by else { return false };
        if q.with.is_some() || !modifiers.is_empty() {
            return false;
        }
        // The subquery may be a copy that lives no longer than this call, which no answer kept by its place
        // may outlive.
        let sub = finding(|| From::read(s, &self.ctes, true, folded, self.keys));
        if sub.refused.is_some() || sub.merges_any() || !sub.items.iter().all(|it| matches!(it.source, Source::Table(_)) && !it.renamed) {
            return false;
        }
        // Its ORDER BY picks which row a LIMIT keeps, so a column of the query around there is a
        // value per row as well.
        let ordered: Vec<&Expr> = match q.order_by.as_ref().map(|o| &o.kind) {
            None => Vec::new(),
            Some(ast::OrderByKind::Expressions(terms)) => terms.iter().map(|t| &t.expr).collect(),
            Some(_) => return false,
        };
        let limits: Vec<&Expr> = match &q.limit_clause {
            None => Vec::new(),
            Some(ast::LimitClause::LimitOffset { limit, offset, limit_by }) => limit.iter().chain(offset.iter().map(|o| &o.value)).chain(limit_by).collect(),
            Some(ast::LimitClause::OffsetCommaLimit { offset, limit }) => vec![offset, limit],
        };
        // An ON clause sees only the items its join joins, so a bare name there that is not one of
        // theirs is an enclosing query's even where a sibling of the join holds it: only a
        // qualified name is placed there.
        let on = sub.conjuncts.iter().filter(|c| c.may_pin.is_some()).map(|c| &*c.expr);
        // Every value of the row, not the compared one alone: another may pick which row a LIMIT
        // keeps (`ORDER BY 2`), and so read a column of the query around.
        let exprs = values.iter().copied().chain(sub.conjuncts.iter().filter(|c| c.may_pin.is_none()).map(|c| &*c.expr)).chain(group).chain(s.having.iter()).chain(ordered).chain(limits);
        exprs.into_iter().all(|e| self.one_value_beside(&sub, e, i, done, true)) && on.into_iter().all(|e| self.one_value_beside(&sub, e, i, done, false))
            && held.pinned_by(&sub.output_held(value))
            && (!bounded || at_most_one_in(q, &self.ctes, true, folded, self.keys).is_ok())
    }

    /// Whether `e`, an expression of subquery `sub` of this FROM, reads only `sub`'s own columns,
    /// enclosing queries' and `done` items' other than `i`, names none by a bare name unless
    /// `bare`, and calls nothing that changes from row to row but `min`, `max` and `count`, which
    /// give the subquery's rows one value.
    fn one_value_beside(&self, sub: &From, e: &Expr, i: usize, done: &[bool], bare: bool) -> bool {
        let all = |e: &Expr| self.one_value_beside(sub, e, i, done, bare);
        if is_variable(e) {
            return false;
        }
        match e {
            Expr::Identifier(_) if !bare => false,
            // In an ON clause, a qualifier this FROM also has may name its item rather than the
            // subquery's: a sibling of the join, which the clause does not see, may reuse it.
            Expr::CompoundIdentifier(parts) if !bare && parts.len() >= 2 && self.items.iter().any(|it| crate::mysql_names::may_match(&it.alias, &parts[parts.len() - 2].value)) => false,
            Expr::Identifier(_) | Expr::CompoundIdentifier(_) => match sub.place_expr(e) {
                Some(Placed::Item(..)) => true,
                Some(Placed::Outside) => match self.place_expr(e) {
                    Some(Placed::Item(j, _)) => j != i && done[j],
                    Some(Placed::Outside) => true,
                    _ => false,
                },
                _ => false,
            },
            Expr::Value(_) | Expr::TypedString { .. } => true,
            Expr::Nested(inner) | Expr::UnaryOp { expr: inner, .. } | Expr::Cast { expr: inner, .. } | Expr::IsNull(inner) | Expr::IsNotNull(inner) => all(inner),
            Expr::BinaryOp { left, right, .. } => all(left) && all(right),
            Expr::InList { expr, list, .. } => all(expr) && list.iter().all(all),
            Expr::Between { expr, low, high, .. } => all(expr) && all(low) && all(high),
            Expr::Function(f) if f.over.is_none() && f.filter.is_none() && f.within_group.is_empty() => {
                let counted = matches!(builtin(f).as_str(), "min" | "max" | "count");
                (counted || deterministic(&Expr::Function(ast::Function { args: ast::FunctionArguments::None, ..f.clone() })))
                    && match &f.args {
                        ast::FunctionArguments::None => true,
                        ast::FunctionArguments::List(list) => list.clauses.is_empty() && list.args.iter().all(|a| match a {
                            ast::FunctionArg::Unnamed(ast::FunctionArgExpr::Expr(x)) => all(x),
                            ast::FunctionArg::Unnamed(ast::FunctionArgExpr::Wildcard) => counted,
                            _ => false,
                        }),
                        ast::FunctionArguments::Subquery(_) => false,
                    }
            }
            _ => false,
        }
    }

    /// What a subquery's one column holds: a column of its own, as `min` and `max` keep it, or a
    /// count, a BIGINT.
    fn output_held(&self, e: &Expr) -> Held {
        match e {
            Expr::Nested(inner) => self.output_held(inner),
            Expr::Function(f) if builtin(f) == "count" => Held { class: Some(Class::Wide), ..Held::default() },
            Expr::Function(f) if matches!(builtin(f).as_str(), "min" | "max") => match &f.args {
                ast::FunctionArguments::List(list) if list.clauses.is_empty() => match list.args.as_slice() {
                    [ast::FunctionArg::Unnamed(ast::FunctionArgExpr::Expr(x))] => self.output_held(x),
                    _ => Held::default(),
                },
                _ => Held::default(),
            },
            _ => match self.place_expr(e) {
                Some(Placed::Item(j, c)) => self.held(j, &c),
                _ => Held::default(),
            },
        }
    }

    /// Whether a key column that holds `held` compared with `value` compares as it is, and the value
    /// is one value for every row. `folded` says the server folds the comparison, which it does in a
    /// WHERE and in an inner join's ON outside any outer join, and not in an outer join's ON.
    fn compares(&self, held: &Held, value: &Expr, folded: bool) -> bool {
        let class = held.class;
        if !reads_column(value) {
            let read = value_class(value);
            // A DATETIME to a hundredth of a second compares a number as a double, which its
            // microseconds are lost in, where it reads it from a placeholder or cannot convert it
            // ([`Class::Fine`]): only a string, as a cast to one is, and a date or time keep them.
            let mut top = value;
            while let Expr::Nested(inner) = top {
                top = inner;
            }
            let temporal = matches!(top, Expr::TypedString { .. }) || matches!(top, Expr::Cast { data_type, .. } if ["date", "time"].iter().any(|t| data_type.to_string().to_ascii_lowercase().starts_with(t)));
            let string = read == Some(Class::Text) || (matches!(top, Expr::Cast { .. } | Expr::Convert { .. }) && casts_to_text(top));
            if class == Some(Class::Fine) && read.is_some() && !string && !temporal {
                return false;
            }
            // Where it folds the comparison, the server converts a placeholder or a literal (`1e0`,
            // `-1e0`) to a BIGINT's or a wide DECIMAL's type, or finds it out of range; elsewhere it
            // compares one a driver binds as a double, or a literal with an exponent, as a double.
            if class == Some(Class::Wide) && (read.is_none() || (read == Some(Class::Computed) && literal(value))) {
                return folded && deterministic(value);
            }
            return deterministic(value) && compares_as_is(class, read);
        }
        matches!(self.place_expr(value), Some(Placed::Item(j, c)) if held.pinned_by(&self.held(j, &c)))
    }

    /// Whether the equalities pin every column of one of `keys`, the unique keys of item `i`.
    fn key_pinned(&self, i: usize, keys: &[Key], done: &[bool], constant: bool) -> bool {
        let item = &self.items[i];
        if item.renamed {
            return false;
        }
        let usable = |c: &Conjunct| match &c.may_pin {
            None => true,
            Some(may) => may.contains(&i) && (!constant || (c.inner && !item.nullable)),
        };
        keys.iter().any(|key| !key.is_empty() && key.iter().all(|part| self.conjuncts.iter().any(|c| usable(c) && self.equates(&c.expr, i, &part.name, &part.held, done, self.folds && (c.may_pin.is_none() || (c.inner && !item.nullable))))))
    }

    /// Whether the server folds the comparisons of query `q`, item `i`'s: where it computes `q` on its
    /// own ([`materialized`]), and where it merges `q` into this SELECT outside any outer join's
    /// nullable side, in a SELECT that folds its own.
    fn child_folds(&self, i: usize, q: &Query) -> bool {
        materialized(q) || (self.folds && !self.items[i].nullable)
    }

    /// The unique keys of item `i`'s rows, each column by the name the item gives it.
    fn item_keys(&self, i: usize) -> Vec<Key> {
        if self.items[i].renamed {
            return Vec::new();
        }
        match &self.items[i].source {
            Source::Table(t) => self
                .keys
                .keys(t)
                .iter()
                .map(|key| key.iter().map(|c| Part { name: c.clone(), held: Held { collation: self.keys.key_collation(t, c), ..self.held(i, c) } }).collect())
                .collect(),
            Source::Query(q, ctes, enclosed) => renamed_keys(output_keys(q, ctes, *enclosed, self.child_folds(i, q), self.keys), &self.items[i].columns, || output_names(q, ctes, *enclosed, self.keys)),
            Source::Lateral(q, ctes) => output_keys(q, ctes, true, self.child_folds(i, q), self.keys),
            Source::Other => Vec::new(),
        }
    }

    /// Which items are determined: the closure in the module's docs. With `constant`, only items
    /// no row null-extends count, pinned by the WHERE or by inner joins: every row of the FROM then
    /// carries the same row of each, which is what grouping and DISTINCT ask. `done` names the
    /// items taken as determined from the start, and `keys` are each item's ([`From::item_keys`]).
    fn determined(&self, mut done: Vec<bool>, keys: &[Vec<Key>], constant: bool) -> Vec<bool> {
        let n = self.items.len();
        let per_row: Vec<bool> = self.items.iter().map(|it| matches!(it.source, Source::Lateral(..))).collect();
        let varies = self.varying();
        loop {
            let mut changed = false;
            let steady: Vec<bool> = done.iter().zip(&varies).map(|(d, v)| *d && !v).collect();
            for i in 0..n {
                if done[i] {
                    continue;
                }
                let item = &self.items[i];
                let rest = || (0..n).all(|j| j == i || done[j] || (!constant && per_row[j]));
                let pinned = match &item.source {
                    Source::Table(_) => self.key_pinned(i, &keys[i], &steady, constant),
                    _ if constant && item.nullable => false,
                    Source::Query(q, ctes, enclosed) => at_most_one_in(q, ctes, *enclosed, self.child_folds(i, q), self.keys).is_ok() || self.key_pinned(i, &keys[i], &steady, constant),
                    Source::Lateral(q, ctes) => rest() && (at_most_one_in(q, ctes, true, self.child_folds(i, q), self.keys).is_ok() || self.key_pinned(i, &keys[i], &steady, constant)),
                    Source::Other => false,
                };
                if pinned {
                    done[i] = true;
                    changed = true;
                }
            }
            if !changed {
                return done;
            }
        }
    }

    /// Which items' columns may differ from row to row however few rows they have: the server may
    /// merge a derived table, a WITH query or a view into the query that reads it and call a
    /// function of it again for each row it meets, where it calls one whose every call may differ
    /// ([`calls_nondeterministic`]). Such an item pins no other, and its columns are no one value
    /// to group or to tell rows apart by.
    fn varying(&self) -> Vec<bool> {
        self.items
            .iter()
            .map(|it| match &it.source {
                Source::Query(q, ctes, _) => !materialized(q) && query_varies(q, ctes, self.keys, VIEW_DEPTH),
                Source::Lateral(q, ctes) => query_varies(q, ctes, self.keys, VIEW_DEPTH),
                _ => false,
            })
            .collect()
    }

    fn all_keys(&self) -> Vec<Vec<Key>> {
        (0..self.items.len()).map(|i| self.item_keys(i)).collect()
    }

    /// Whether every row of the FROM carries the same value of `e`: a column of a `constant` item,
    /// a column the WHERE equates to a value, or a value itself.
    fn pinned(&self, e: &Expr, constant: &[bool]) -> bool {
        match self.place_expr(e) {
            Some(Placed::Item(i, column)) => {
                // A varying item's column is no one value, a WHERE's equality with it included: a
                // merged derived table computes it again in the WHERE and in the select list.
                let varies = self.varying()[i];
                (constant[i] && !varies) || !varies && {
                    let held = self.held(i, &column);
                    let none = vec![false; self.items.len()];
                    self.conjuncts.iter().any(|c| c.may_pin.is_none() && self.equates(&c.expr, i, &column, &held, &none, self.folds))
                }
            }
            Some(_) => false,
            None => !reads_column(e) && deterministic(e),
        }
    }

    /// Why the closure leaves the FROM more than one row, from its first undetermined item.
    fn why_not(&self, determined: &[bool]) -> String {
        let Some(i) = determined.iter().position(|d| !d) else { return "every table is pinned to one row".into() };
        let item = &self.items[i];
        match &item.source {
            Source::Table(t) => match self.keys.keys(t) {
                [] => format!("`{t}` has no unique index the engine can read, so nothing bounds the rows a WHERE matches"),
                keys => {
                    let shown: Vec<String> = keys.iter().map(|k| format!("({})", k.join(", "))).collect();
                    if self.items.len() == 1 {
                        format!("the WHERE does not equate every column of a unique key of `{t}` — it has {}", shown.join(", "))
                    } else {
                        format!("a join returns a row per pair it matches, and the WHERE and ON clauses do not equate every column of a unique key of `{}` to values or to columns of tables pinned to one row — it has {}", item.alias, shown.join(", "))
                    }
                }
            },
            Source::Query(..) | Source::Lateral(..) => format!("`{}` returns any number of rows, and the WHERE does not equate every column of a unique key of its rows", item.alias),
            Source::Other => format!("`{}` in the FROM is a table function or a recursive WITH query, which returns any number of rows", item.alias),
        }
    }

    /// The item and the column that the select list passes through at place `at` of its `width`
    /// columns, where it does. Each star's columns are counted, so none where they are unknown, or
    /// come to another width than what reads the list says it has.
    fn output_at(&self, s: &Select, at: usize, width: usize) -> Option<(usize, String)> {
        enum Entry<'e> {
            Written(&'e Expr),
            Starred(usize, String),
        }
        let mut list = Vec::new();
        let star = |i: usize| Some(self.star(i)?.into_iter().map(move |column| Entry::Starred(i, column)));
        for item in &s.projection {
            match item {
                SelectItem::UnnamedExpr(e) | SelectItem::ExprWithAlias { expr: e, .. } => list.push(Entry::Written(e)),
                SelectItem::Wildcard(_) if !self.merges_any() => {
                    for i in 0..self.items.len() {
                        list.extend(star(i)?);
                    }
                }
                SelectItem::QualifiedWildcard(SelectItemQualifiedWildcardKind::ObjectName(name), _) => {
                    let [ObjectNamePart::Identifier(q)] = name.0.as_slice() else { return None };
                    list.extend(star(self.named(&q.value)?)?);
                }
                _ => return None,
            }
        }
        if list.len() != width {
            return None;
        }
        match list.into_iter().nth(at)? {
            Entry::Starred(i, column) => Some((i, column)),
            Entry::Written(e) => match self.place_expr(e)? {
                Placed::Item(i, column) => Some((i, column)),
                _ => None,
            },
        }
    }

    /// The output name of column `column` of item `i`, where the select list keeps it unchanged. A
    /// `*` keeps no INVISIBLE column.
    fn output(&self, s: &Select, i: usize, column: &str) -> Option<String> {
        let starred = || self.star(i).is_some_and(|c| c.iter().any(|c| c == column));
        s.projection.iter().find_map(|item| match item {
            SelectItem::UnnamedExpr(e) => match self.place_expr(e)? {
                Placed::Item(j, c) if j == i && c == column => Some(c),
                _ => None,
            },
            SelectItem::ExprWithAlias { expr, alias } => match self.place_expr(expr)? {
                Placed::Item(j, c) if j == i && c == column => Some(alias.value.to_ascii_lowercase()),
                _ => None,
            },
            // A column a join merges stands once, as its one item's.
            SelectItem::Wildcard(_) if self.merged(column).is_none_or(|of| of == Some(i)) && starred() => Some(column.to_string()),
            SelectItem::QualifiedWildcard(SelectItemQualifiedWildcardKind::ObjectName(name), _) => match name.0.as_slice() {
                [ObjectNamePart::Identifier(q)] if self.named(&q.value) == Some(i) && starred() => Some(column.to_string()),
                _ => None,
            },
            _ => None,
        })
    }
}

/// MySQL's built-in functions whose every call may give another value ([`calls_nondeterministic`]).
pub(crate) const VARYING: &[&str] = &["rand", "uuid", "uuid_short", "sysdate", "random_bytes", "last_insert_id", "row_count", "found_rows"];

/// Whether a statement's text calls a built-in whose every call may give another value: `RAND()`,
/// `UUID()`, `UUID_SHORT()`, `SYSDATE()`, `RANDOM_BYTES()`, and the counts of the statement's own
/// writes, `LAST_INSERT_ID()`, `ROW_COUNT()` and `FOUND_ROWS()`. `NOW()` reads the statement's
/// start, once.
fn calls_nondeterministic(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    VARYING.iter().any(|name| {
        lower.match_indices(name).any(|(at, _)| {
            let before = lower[..at].chars().next_back().is_none_or(|c| !(c.is_ascii_alphanumeric() || c == '_' || c == '$' || c == '`'));
            before && lower[at + name.len()..].trim_start().starts_with('(')
        })
    })
}

/// How many WITH queries and views deep [`query_varies`] reads before it takes a query to vary.
const VIEW_DEPTH: usize = 4;

/// Whether a query calls a function whose every call may differ ([`calls_nondeterministic`]), in
/// its own text, in a WITH query in `ctes` it may read, or in a view it reads, `depth` deep. A
/// WITH query of a RECURSIVE WITH, whose body the scope does not carry, may.
fn query_varies(q: &Query, ctes: &[Cte], keys: &Keys, depth: usize) -> bool {
    if calls_nondeterministic(&q.to_string()) || lists_unvouched(q) {
        return true;
    }
    // The names it reads as it parses them, a WITH query's around it among them, since it reads
    // those as it reads a table.
    let read = tables_anywhere(q, keys.schema.as_deref());
    let withs = ctes.iter().filter(|(name, ..)| read.iter().any(|t| crate::mysql_names::may_match(t, name))).any(|(_, body, sees, _)| depth == 0 || body.is_none_or(|b| query_varies(b, &ctes[..(*sees).min(ctes.len())], keys, depth - 1)));
    withs || read.iter().filter_map(|t| keys.view(t)).any(|view| depth == 0 || query_varies(view, &[], keys, depth - 1))
}

/// MySQL 8.4's built-in functions that give every call over the same arguments in one statement
/// one value, by name: its help tables' functions but its aggregates, window functions and those
/// [`calls_nondeterministic`] names, and the locking ones. A newer release's are unknown, and
/// [`calls_unvouched`] takes them to vary.
pub(crate) const BUILTINS: &[&str] = &[
    "abs", "acos", "adddate", "addtime", "aes_decrypt", "aes_encrypt", "any_value", "ascii", "asin", "atan", "atan2", "bin", "bin_to_uuid", "bit_count",
    "bit_length", "cast", "ceil", "ceiling", "char", "char_length", "character_length", "charset", "coalesce", "coercibility", "collation", "compress",
    "concat", "concat_ws", "conv", "convert", "convert_tz", "cos", "cot", "crc32", "curdate", "current_date", "current_role", "current_time",
    "current_timestamp", "current_user", "curtime", "database", "date", "date_add", "date_format", "date_sub", "datediff", "day", "dayname", "dayofmonth",
    "dayofweek", "dayofyear", "degrees", "div", "elt", "exp", "export_set", "extract", "field", "find_in_set", "floor", "format", "format_bytes",
    "format_pico_time", "from_base64", "from_days", "from_unixtime", "geometrycollection", "get_format", "greatest", "grouping", "hex", "hour",
    "icu_version", "if", "ifnull", "inet6_aton", "inet6_ntoa", "inet_aton", "inet_ntoa", "insert", "instr", "is_ipv4", "is_ipv4_compat", "is_ipv4_mapped",
    "is_ipv6", "is_uuid", "json_array", "json_array_append", "json_array_insert", "json_contains", "json_contains_path", "json_depth", "json_extract",
    "json_insert", "json_keys", "json_length", "json_merge", "json_merge_patch", "json_merge_preserve", "json_object", "json_overlaps", "json_pretty",
    "json_quote", "json_remove", "json_replace", "json_schema_valid", "json_schema_validation_report", "json_search", "json_set", "json_storage_free",
    "json_storage_size", "json_table", "json_type", "json_unquote", "json_valid", "json_value", "last_day", "lcase", "least", "left", "length", "like",
    "linestring", "ln", "load_file", "localtime", "localtimestamp", "locate", "log", "log10", "log2", "lower", "lpad", "ltrim", "make_set", "makedate",
    "maketime", "mbrcontains", "mbrcoveredby", "mbrcovers", "mbrdisjoint", "mbrequals", "mbrintersects", "mbroverlaps", "mbrtouches", "mbrwithin", "md5",
    "microsecond", "mid", "minute", "mod", "month", "monthname", "multilinestring", "multipoint", "multipolygon", "name_const", "now", "nullif", "oct",
    "octet_length", "ord", "period_add", "period_diff", "pi", "point", "polygon", "position", "pow", "power", "quarter", "quote", "radians", "regexp",
    "regexp_instr", "regexp_like", "regexp_replace", "regexp_substr", "repeat", "replace", "reverse", "right", "roles_graphml", "round", "rpad", "rtrim",
    "schema", "sec_to_time", "second", "session_user", "sha1", "sha2", "sign", "sin", "soundex", "space", "sqrt", "st_area", "st_asbinary", "st_asgeojson",
    "st_astext", "st_buffer", "st_buffer_strategy", "st_centroid", "st_collect", "st_contains", "st_convexhull", "st_crosses", "st_difference",
    "st_dimension", "st_disjoint", "st_distance", "st_distance_sphere", "st_endpoint", "st_envelope", "st_equals", "st_exteriorring", "st_frechetdistance",
    "st_geohash", "st_geomcollfromtext", "st_geomcollfromwkb", "st_geometryn", "st_geometrytype", "st_geomfromgeojson", "st_geomfromtext",
    "st_geomfromwkb", "st_hausdorffdistance", "st_interiorringn", "st_intersection", "st_intersects", "st_isclosed", "st_isempty", "st_issimple",
    "st_isvalid", "st_latfromgeohash", "st_latitude", "st_length", "st_linefromtext", "st_linefromwkb", "st_lineinterpolatepoint",
    "st_lineinterpolatepoints", "st_longfromgeohash", "st_longitude", "st_makeenvelope", "st_mlinefromtext", "st_mlinefromwkb", "st_mpointfromtext",
    "st_mpointfromwkb", "st_mpolyfromtext", "st_mpolyfromwkb", "st_numgeometries", "st_numinteriorrings", "st_numpoints", "st_overlaps",
    "st_pointatdistance", "st_pointfromgeohash", "st_pointfromtext", "st_pointfromwkb", "st_pointn", "st_polyfromtext", "st_polyfromwkb", "st_simplify",
    "st_srid", "st_startpoint", "st_swapxy", "st_symdifference", "st_touches", "st_transform", "st_union", "st_validate", "st_within", "st_x", "st_y",
    "str_to_date", "strcmp", "subdate", "substr", "substring", "substring_index", "subtime", "system_user", "tan", "time", "time_format", "time_to_sec",
    "timediff", "timestamp", "timestampadd", "timestampdiff", "to_base64", "to_days", "to_seconds", "trim", "truncate", "ucase", "uncompress",
    "uncompressed_length", "unhex", "unix_timestamp", "upper", "user", "utc_date", "utc_time", "utc_timestamp", "uuid_to_bin", "version", "week",
    "weekday", "weekofyear", "weight_string", "year", "yearweek",
];

/// Whether a call is to a function the engine vouches gives every call over the same arguments one
/// value: a built-in ([`BUILTINS`]), an aggregate or a window function.
pub(crate) fn vouched(f: &ast::Function) -> bool {
    let name = builtin(f);
    f.over.is_some() || crate::mysql::AGGREGATES.contains(&name.as_str()) || BUILTINS.contains(&name.as_str())
}

/// Whether an expression calls a function the engine cannot vouch gives every call one value:
/// neither a built-in ([`BUILTINS`]) nor an aggregate, as a stored function the database declares
/// `NOT DETERMINISTIC` may be; or holds a form the walk does not read. A select list that calls
/// one varies ([`query_varies`]).
pub(crate) fn calls_unvouched(e: &Expr) -> bool {
    match e {
        Expr::Identifier(_) | Expr::CompoundIdentifier(_) | Expr::Value(_) | Expr::TypedString { .. } => false,
        Expr::Function(f) => {
            !vouched(f)
                || match &f.args {
                    ast::FunctionArguments::None => false,
                    ast::FunctionArguments::List(list) => list.args.iter().any(|a| match a {
                        ast::FunctionArg::Unnamed(ast::FunctionArgExpr::Expr(x)) | ast::FunctionArg::Named { arg: ast::FunctionArgExpr::Expr(x), .. } | ast::FunctionArg::ExprNamed { arg: ast::FunctionArgExpr::Expr(x), .. } => calls_unvouched(x),
                        ast::FunctionArg::Unnamed(ast::FunctionArgExpr::Wildcard) => false,
                        _ => true,
                    }),
                    ast::FunctionArguments::Subquery(q) => lists_unvouched(q),
                }
        }
        Expr::Nested(inner)
        | Expr::UnaryOp { expr: inner, .. }
        | Expr::Cast { expr: inner, .. }
        | Expr::IsNull(inner)
        | Expr::IsNotNull(inner)
        | Expr::IsTrue(inner)
        | Expr::IsNotTrue(inner)
        | Expr::IsFalse(inner)
        | Expr::IsNotFalse(inner)
        | Expr::IsUnknown(inner)
        | Expr::IsNotUnknown(inner)
        | Expr::Floor { expr: inner, .. }
        | Expr::Ceil { expr: inner, .. }
        | Expr::Extract { expr: inner, .. }
        | Expr::Convert { expr: inner, .. }
        | Expr::Collate { expr: inner, .. } => calls_unvouched(inner),
        Expr::BinaryOp { left, right, .. } | Expr::IsDistinctFrom(left, right) | Expr::IsNotDistinctFrom(left, right) | Expr::Position { expr: left, r#in: right } => calls_unvouched(left) || calls_unvouched(right),
        Expr::Like { expr, pattern, escape_char, .. } => calls_unvouched(expr) || calls_unvouched(pattern) || escape_char.as_deref().is_some_and(calls_unvouched),
        Expr::RLike { expr, pattern, .. } => calls_unvouched(expr) || calls_unvouched(pattern),
        Expr::Substring { expr, substring_from, substring_for, .. } => calls_unvouched(expr) || substring_from.as_deref().is_some_and(calls_unvouched) || substring_for.as_deref().is_some_and(calls_unvouched),
        Expr::Trim { expr, trim_what, trim_characters, .. } => calls_unvouched(expr) || trim_what.as_deref().is_some_and(calls_unvouched) || trim_characters.iter().flatten().any(calls_unvouched),
        Expr::InList { expr, list, .. } => calls_unvouched(expr) || list.iter().any(calls_unvouched),
        Expr::Between { expr, low, high, .. } => calls_unvouched(expr) || calls_unvouched(low) || calls_unvouched(high),
        Expr::Case { operand, conditions, else_result, .. } => operand.as_deref().is_some_and(calls_unvouched) || conditions.iter().any(|c| calls_unvouched(&c.condition) || calls_unvouched(&c.result)) || else_result.as_deref().is_some_and(calls_unvouched),
        Expr::Interval(i) => calls_unvouched(&i.value),
        Expr::MemberOf(m) => calls_unvouched(&m.value) || calls_unvouched(&m.array),
        Expr::Tuple(items) => items.iter().any(calls_unvouched),
        // The server folds a subquery of no table into the query around it (`(select pick())` is
        // `pick()`, `pick() in (select 1)` is `pick() = 1`), and then merges as if it were not there.
        Expr::Subquery(q) => lists_unvouched(q),
        // EXISTS reads no value of its subquery's select list, only whether a row passes, unless a
        // HAVING reads the list by an alias.
        Expr::Exists { subquery, .. } => reads_unvouched(subquery, plain(subquery).is_none_or(|s| s.having.is_some())),
        Expr::InSubquery { expr, subquery, .. } => calls_unvouched(expr) || lists_unvouched(subquery),
        Expr::MatchAgainst { .. } => false,
        _ => true,
    }
}

/// Whether the server computes a derived table, WITH query or view once and stores its rows,
/// never merging it into the query that reads it, so that every row reads one value of each of its
/// columns: one with a LIMIT, a set operation, DISTINCT, GROUP BY, HAVING, an aggregate or a
/// window function, or no table
/// (https://dev.mysql.com/doc/refman/8.4/en/derived-table-optimization.html). A LATERAL one is
/// computed again for each row it is joined to. An aggregate counts only where the walk reads it
/// as this block's ([`crate::mysql::calls_aggregate_surely`]): one it does not read may be a
/// subquery's.
pub(crate) fn materialized(q: &Query) -> bool {
    if q.limit_clause.is_some() {
        return true;
    }
    match q.body.as_ref() {
        SetExpr::Query(inner) => materialized(inner),
        SetExpr::Select(s) => {
            let grouped = !matches!(&s.group_by, GroupByExpr::Expressions(keys, modifiers) if keys.is_empty() && modifiers.is_empty());
            s.from.is_empty() || matches!(s.distinct, Some(Distinct::Distinct)) || grouped || s.having.is_some() || s.projection.iter().filter_map(crate::mysql::item_expr).any(|e| crate::mysql::calls_aggregate_surely(e) || crate::mysql::calls_window_anywhere(e))
        }
        _ => true,
    }
}

/// Whether a query, or a derived table or WITH query inside it, lists a value [`calls_unvouched`]
/// makes, or decides which rows it keeps by one: the server may merge each level into the one
/// around it.
fn lists_unvouched(q: &Query) -> bool {
    reads_unvouched(q, true)
}

/// [`lists_unvouched`], reading the select list only where `listed`: EXISTS reads no value of it.
fn reads_unvouched(q: &Query, listed: bool) -> bool {
    if q.with.iter().flat_map(|w| &w.cte_tables).any(|c| lists_unvouched(&c.query)) {
        return true;
    }
    if let SetExpr::Query(inner) = q.body.as_ref() {
        return reads_unvouched(inner, listed);
    }
    // A FROM item's: a derived table's own, and each join's ON, which decides which rows meet.
    fn joined(twj: &TableWithJoins) -> bool {
        factor(&twj.relation) || twj.joins.iter().any(|j| factor(&j.relation) || crate::mysql::join_on(&j.join_operator).is_some_and(calls_unvouched))
    }
    fn factor(f: &TableFactor) -> bool {
        match f {
            TableFactor::Derived { subquery, .. } => lists_unvouched(subquery),
            TableFactor::NestedJoin { table_with_joins, .. } => joined(table_with_joins),
            _ => false,
        }
    }
    plain(q).is_some_and(|s| {
        (listed && s.projection.iter().any(|item| matches!(item, SelectItem::UnnamedExpr(e) | SelectItem::ExprWithAlias { expr: e, .. } if calls_unvouched(e))))
            || s.selection.iter().chain(s.having.iter()).any(calls_unvouched)
            || s.from.iter().any(joined)
    })
}

/// The terms of a condition's top-level `AND`.
pub(crate) fn conjuncts(e: &Expr) -> Vec<&Expr> {
    match e {
        Expr::BinaryOp { left, op: ast::BinaryOperator::And, right } => {
            let mut out = conjuncts(left);
            out.extend(conjuncts(right));
            out
        }
        Expr::Nested(inner) => conjuncts(inner),
        other => vec![other],
    }
}

/// The SELECT a query's body is, when it is one.
fn plain(q: &Query) -> Option<&Select> {
    match q.body.as_ref() {
        SetExpr::Select(s) => Some(s),
        _ => None,
    }
}

/// `inner` with the names of `outer` over them, position by position.
fn overlay(inner: &[String], outer: &[String]) -> Vec<String> {
    let mut columns = inner.to_vec();
    for (at, name) in outer.iter().enumerate() {
        match columns.get_mut(at) {
            Some(slot) => *slot = name.clone(),
            None => columns.push(name.clone()),
        }
    }
    columns
}

/// A query's output names after a column list renames them by position; `None` where the list
/// does not name every column, which the server refuses.
fn renamed_names(names: Vec<String>, columns: &[String]) -> Option<Vec<String>> {
    if columns.is_empty() {
        return Some(names);
    }
    (columns.len() == names.len()).then(|| columns.to_vec())
}

/// `keys` of a query's rows, each column by the name a column list gives it; a key whose column the
/// query's own names do not tell apart is dropped.
fn renamed_keys(keys: Vec<Key>, columns: &[String], names: impl FnOnce() -> Option<Vec<String>>) -> Vec<Key> {
    if columns.is_empty() {
        return keys;
    }
    let Some(names) = names().filter(|n| n.len() == columns.len()) else { return Vec::new() };
    let at = |name: &str| {
        let mut found = names.iter().enumerate().filter(|(_, n)| *n == name).map(|(i, _)| i);
        match (found.next(), found.next()) {
            (Some(i), None) => Some(i),
            _ => None,
        }
    };
    keys.into_iter().filter_map(|key| key.into_iter().map(|p| Some(Part { name: columns[at(&p.name)?].clone(), held: p.held })).collect()).collect()
}

/// The names of a query's output columns, in lower case, where the engine can tell them all.
fn output_names(q: &Query, outer: &[Cte], enclosed: bool, keys: &Keys) -> Option<Vec<String>> {
    let s = plain(q)?;
    let ctes = ctes_of(q, outer);
    let from = From::read(s, &ctes, enclosed, true, keys);
    let mut out = Vec::new();
    for item in &s.projection {
        match item {
            SelectItem::UnnamedExpr(Expr::Identifier(i)) => out.push(i.value.to_ascii_lowercase()),
            SelectItem::UnnamedExpr(Expr::CompoundIdentifier(parts)) => out.push(parts.last()?.value.to_ascii_lowercase()),
            SelectItem::ExprWithAlias { alias, .. } => out.push(alias.value.to_ascii_lowercase()),
            SelectItem::Wildcard(_) if !from.merges_any() && from.refused.is_none() => {
                for i in 0..from.items.len() {
                    out.extend(from.star(i)?);
                }
            }
            SelectItem::QualifiedWildcard(SelectItemQualifiedWildcardKind::ObjectName(name), _) => {
                let [ObjectNamePart::Identifier(q)] = name.0.as_slice() else { return None };
                let i = from.named(&q.value)?;
                out.extend(from.star(i)?);
            }
            _ => return None,
        }
    }
    Some(out)
}

/// An output column of a query, as what reads it points at it: by its name, which a derived table's
/// own columns never share, or by its place among how many there are, as a column list and a set
/// operation's sides pair theirs, whose names may repeat.
#[derive(Clone, Copy)]
enum Output<'n> {
    Named(&'n str),
    At(usize, usize),
}

impl<'n> Output<'n> {
    /// The output column read as `name` through a column list, which is empty where there is none.
    fn read(name: &'n str, columns: &[String]) -> Option<Output<'n>> {
        match columns {
            [] => Some(Output::Named(name)),
            _ => columns.iter().position(|c| c == name).map(|at| Output::At(at, columns.len())),
        }
    }
}

/// What an output column of a query holds: what the column it passes through holds, and a set
/// operation's what its two sides' make together ([`Held::joined`]).
fn output_held(q: &Query, outer: &[Cte], enclosed: bool, keys: &Keys, output: Output) -> Held {
    let ctes = ctes_of(q, outer);
    let Some(s) = plain(q) else {
        let columns = body_columns(&q.body, &ctes, enclosed, keys, Reading::All).unwrap_or_default();
        let column = match output {
            Output::Named(name) => columns.into_iter().find(|(n, _)| n == name),
            Output::At(at, width) if columns.len() == width => columns.into_iter().nth(at),
            Output::At(..) => None,
        };
        return column.map(|(_, held)| held).unwrap_or_default();
    };
    let from = From::read(s, &ctes, enclosed, true, keys);
    if from.refused.is_some() {
        return Held::default();
    }
    let name = match output {
        Output::Named(name) => name,
        Output::At(at, width) => return from.output_at(s, at, width).map(|(i, column)| from.held(i, &column)).unwrap_or_default(),
    };
    s.projection
        .iter()
        .find_map(|item| {
            let (expr, out) = match item {
                SelectItem::UnnamedExpr(e) => (e, None),
                SelectItem::ExprWithAlias { expr, alias } => (expr, Some(alias.value.to_ascii_lowercase())),
                SelectItem::Wildcard(_) if !from.merges_any() => {
                    return (0..from.items.len()).find(|i| from.star(*i).is_some_and(|c| c.iter().any(|c| c == name))).map(|i| from.held(i, name));
                }
                _ => return None,
            };
            match from.place_expr(expr)? {
                Placed::Item(i, c) if out.as_deref().unwrap_or(&c) == name => Some(from.held(i, &c)),
                _ => None,
            }
        })
        .unwrap_or_default()
}

/// The table columns that output column `name` (lower case) of a query passes through unchanged,
/// each table by the name the query writes it, read without the catalog: a derived table or a WITH
/// query through its select list, down to a table, and a set operation through each of its sides
/// (one column each). `columns` is a column list that renames the query's columns; `outer` are the
/// WITH queries it sees ([`ctes_of`]), so that none of their names is read as a table. Empty where
/// any side gives none.
/// `enclosed` where the query sees the FROM items of an enclosing query ([`From::enclosed`]).
/// `sole` for the one item that can supply the name alone: of two stars, the first may leave out an
/// INVISIBLE column of the name that the second reads.
pub(crate) fn output_origins(q: &Query, outer: &[Cte], enclosed: bool, columns: &[String], name: &str, sole: bool) -> Vec<(String, String)> {
    let keys = Keys::default();
    let origins = |output| finding(|| body_origins(&q.body, &ctes_of(q, outer), enclosed, &keys, output, sole));
    Output::read(name, columns).and_then(origins).unwrap_or_default()
}

fn body_origins<'a>(body: &'a SetExpr, ctes: &[Cte<'a>], enclosed: bool, keys: &'a Keys, output: Output, sole: bool) -> Option<Vec<(String, String)>> {
    match body {
        SetExpr::Select(s) => select_origins(s, ctes, enclosed, keys, output, sole),
        SetExpr::Query(q) => body_origins(&q.body, &ctes_of(q, ctes), enclosed, keys, output, sole),
        SetExpr::SetOperation { left, right, .. } => {
            let place = match output {
                Output::Named(name) => {
                    let names = body_columns(left, ctes, enclosed, keys, Reading::Names)?;
                    Output::At(names.iter().position(|(n, _)| n == name)?, names.len())
                }
                place => place,
            };
            let mut out = body_origins(left, ctes, enclosed, keys, place, sole)?;
            out.extend(body_origins(right, ctes, enclosed, keys, place, sole)?);
            Some(out)
        }
        _ => None,
    }
}

fn select_origins<'a>(s: &'a Select, ctes: &[Cte<'a>], enclosed: bool, keys: &'a Keys, output: Output, sole: bool) -> Option<Vec<(String, String)>> {
    let from = From::read(s, ctes, enclosed, true, keys);
    if from.refused.is_some() {
        return None;
    }
    let through = |i: usize, column: &str| -> Option<Vec<(String, String)>> {
        if from.items[i].renamed {
            return None;
        }
        match &from.items[i].source {
            Source::Table(t) => Some(vec![(t.clone(), column.to_string())]),
            Source::Query(q, ctes, enclosed) => body_origins(&q.body, &ctes_of(q, ctes), *enclosed, keys, Output::read(column, &from.items[i].columns)?, sole),
            _ => None,
        }
    };
    let name = match output {
        Output::Named(name) => name,
        Output::At(at, width) => {
            let (i, column) = from.output_at(s, at, width)?;
            return through(i, &column);
        }
    };
    // An item written with the name supplies it, whatever stands beside it: a star that had the
    // column too would make the name a duplicate, so the star's is INVISIBLE and left out.
    let written = |item: &SelectItem| match item {
        SelectItem::UnnamedExpr(e) => match crate::mysql_nulls::strip(e) {
            Expr::Identifier(i) => i.value.eq_ignore_ascii_case(name),
            Expr::CompoundIdentifier(parts) => parts.last().is_some_and(|i| i.value.eq_ignore_ascii_case(name)),
            _ => false,
        },
        SelectItem::ExprWithAlias { alias, .. } => alias.value.eq_ignore_ascii_case(name),
        _ => false,
    };
    let stars = || s.projection.iter().filter(|item| matches!(item, SelectItem::Wildcard(_) | SelectItem::QualifiedWildcard(..)));
    if !s.projection.iter().any(written) && sole && stars().count() > 1 {
        return None;
    }
    let supplies = |item: &&SelectItem| written(item) || !s.projection.iter().any(written);
    s.projection.iter().filter(supplies).find_map(|item| match item {
        SelectItem::UnnamedExpr(e) => match from.place_expr(e)? {
            Placed::Item(i, c) if c == name => through(i, &c),
            _ => None,
        },
        SelectItem::ExprWithAlias { expr, alias } if alias.value.eq_ignore_ascii_case(name) => match from.place_expr(expr)? {
            Placed::Item(i, c) => through(i, &c),
            _ => None,
        },
        SelectItem::Wildcard(_) if !from.merges_any() && from.items.len() == 1 => through(0, name),
        SelectItem::QualifiedWildcard(SelectItemQualifiedWildcardKind::ObjectName(n), _) => match n.0.as_slice() {
            [ObjectNamePart::Identifier(q)] => from.named(&q.value).and_then(|i| through(i, name)),
            _ => None,
        },
        _ => None,
    })
}

/// The unique keys of a query's rows: sets of its output columns no two of its rows share a value
/// of every one of (NULL aside, which no `=` matches).
///
/// - A unique key of one of its FROM items, every column of it in the select list unchanged, when
///   every other item is determined against that item: each of its rows then meets one row at
///   most of the rest. A WHERE, a HAVING, a LIMIT and an OFFSET only remove rows, and a window
///   function adds none. A LATERAL derived table is no such item: its rows are computed anew for
///   each row of the rest, so two of them may share a key.
/// - The GROUP BY's expressions, each a column of the select list; not WITH ROLLUP, which adds a
///   row per level.
/// - Under DISTINCT, the whole select list, every entry a column.
///
/// - A set operation's ([`set_keys`]).
///
/// None for a VALUES list.
fn output_keys(q: &Query, outer: &[Cte], enclosed: bool, folds: bool, keys: &Keys) -> Vec<Key> {
    found(|found| &mut found.keys, q, outer, enclosed, folds, || {
        let ctes = ctes_of(q, outer);
        body_keys(&q.body, &ctes, enclosed, folds, keys)
    })
}

/// [`output_keys`] of a query's body, with the WITH queries it sees.
fn body_keys<'a>(body: &'a SetExpr, ctes: &[Cte<'a>], enclosed: bool, folds: bool, keys: &'a Keys) -> Vec<Key> {
    let s = match body {
        SetExpr::Select(s) => s,
        SetExpr::Query(q) => return output_keys(q, ctes, enclosed, folds, keys),
        SetExpr::SetOperation { op, set_quantifier, left, right } => return set_keys(op, set_quantifier, left, right, ctes, enclosed, keys),
        _ => return Vec::new(),
    };
    let from = From::read(s, ctes, enclosed, folds, keys);
    if from.refused.is_some() {
        return Vec::new();
    }
    let mut out = Vec::new();
    // The output column a GROUP BY expression is: a column, a column by its position, or an alias.
    let part = |g: &Expr| -> Option<Part> {
        let placed = match output_position(g) {
            Some(_) => from.place_expr(grouped_by(s, g)?)?,
            // A bare name is a column of the FROM first, and else an alias of the select list.
            None => match from.place_expr(g)? {
                Placed::Item(i, c) => Placed::Item(i, c),
                _ => {
                    let Expr::Identifier(name) = crate::mysql::as_parsed(g) else { return None };
                    let aliased = s.projection.iter().find_map(|item| match item {
                        SelectItem::ExprWithAlias { expr, alias } if alias.value.eq_ignore_ascii_case(&name.value) => Some(expr),
                        _ => None,
                    })?;
                    from.place_expr(aliased)?
                }
            },
        };
        let Placed::Item(i, c) = placed else { return None };
        Some(Part { name: from.output(s, i, &c)?, held: from.held(i, &c).grouped() })
    };
    match &s.group_by {
        GroupByExpr::Expressions(exprs, modifiers) if !exprs.is_empty() => {
            if modifiers.is_empty() {
                out.extend(exprs.iter().map(part).collect::<Option<Key>>());
            }
            return out;
        }
        GroupByExpr::All(_) => return out,
        _ => {}
    }
    if matches!(s.distinct, Some(Distinct::Distinct)) {
        let key: Option<Key> = s
            .projection
            .iter()
            .map(|item| {
                let (e, alias) = match item {
                    SelectItem::UnnamedExpr(e) => (e, None),
                    SelectItem::ExprWithAlias { expr, alias } => (expr, Some(alias.value.to_ascii_lowercase())),
                    _ => return None,
                };
                let Placed::Item(i, c) = from.place_expr(e)? else { return None };
                Some(Part { name: alias.unwrap_or_else(|| c.clone()), held: from.held(i, &c).grouped() })
            })
            .collect();
        out.extend(key);
    }
    let all = from.all_keys();
    let n = from.items.len();
    for r in 0..n {
        if !matches!(from.items[r].source, Source::Table(_) | Source::Query(..)) {
            continue;
        }
        let mut seed = vec![false; n];
        seed[r] = true;
        if !from.determined(seed, &all, false).iter().all(|d| *d) {
            continue;
        }
        // A key column of a table the select list leaves out still counts where the WHERE pins
        // it to one value.
        let fixed = |p: &Part| matches!(from.items[r].source, Source::Table(_)) && from.conjuncts.iter().any(|c| c.may_pin.is_none() && from.equates(&c.expr, r, &p.name, &p.held, &vec![false; n], from.folds));
        for key in &all[r] {
            out.extend(
                key.iter()
                    .filter_map(|p| match from.output(s, r, &p.name) {
                        Some(name) => Some(Some(Part { name, held: p.held.clone() })),
                        None if fixed(p) => None,
                        None => Some(None),
                    })
                    .collect::<Option<Key>>(),
            );
        }
    }
    out
}

/// The keys of a set operation's rows, each column compared as the operation's column is
/// ([`Held::joined`]). Without ALL every operator returns distinct rows, so the whole row is a key,
/// where the engine can tell what every column compares as. A key of either side says nothing of the
/// result: the operation compares its rows under the type and the collation both sides convert to,
/// which may hold two of a key's values equal.
/// both rows.
fn set_keys<'a>(op: &ast::SetOperator, quantifier: &ast::SetQuantifier, left: &'a SetExpr, right: &'a SetExpr, ctes: &[Cte<'a>], enclosed: bool, keys: &'a Keys) -> Vec<Key> {
    let mut out = Vec::new();
    let all = matches!(quantifier, ast::SetQuantifier::All | ast::SetQuantifier::AllByName);
    if all && matches!(op, ast::SetOperator::Union) {
        return out;
    }
    let (Some(l), Some(r)) = (body_columns(left, ctes, enclosed, keys, Reading::All), body_columns(right, ctes, enclosed, keys, Reading::All)) else { return out };
    if l.is_empty() || l.len() != r.len() {
        return out;
    }
    let joined: Vec<(String, Held)> = l.iter().zip(&r).map(|((name, a), (_, b))| (name.clone(), a.joined(b))).collect();
    if !all {
        out.extend(joined.into_iter().map(|(name, held)| held.class.is_some().then_some(Part { name, held })).collect::<Option<Key>>());
    }
    out
}

/// Whether [`body_columns`] reads what each column holds, through the derived tables it reads, or
/// only the names, which [`output_origins`] reads without the catalog.
#[derive(Clone, Copy, PartialEq)]
enum Reading {
    All,
    Names,
}

/// The output columns of a query's body by position, each with its name in lower case and, read
/// `All`, what it holds where it is a column; `None` where the engine cannot name them all. A set
/// operation's are its left side's names, holding what both sides' make together
/// ([`Held::joined`]), read once while a [`finding`] runs: a query reads a WITH query's or a
/// view's set operation as often as it names it, at each level of nesting.
fn body_columns<'a>(body: &'a SetExpr, ctes: &[Cte<'a>], enclosed: bool, keys: &'a Keys, reading: Reading) -> Option<Vec<(String, Held)>> {
    if let (SetExpr::SetOperation { .. }, Reading::All) = (body, reading) {
        return found_at(|found| &mut found.columns, body as *const SetExpr as usize, ctes, enclosed, true, || body_columns_anew(body, ctes, enclosed, keys, reading));
    }
    body_columns_anew(body, ctes, enclosed, keys, reading)
}

fn body_columns_anew<'a>(body: &'a SetExpr, ctes: &[Cte<'a>], enclosed: bool, keys: &'a Keys, reading: Reading) -> Option<Vec<(String, Held)>> {
    match body {
        SetExpr::Select(s) => {
            let from = From::read(s, ctes, enclosed, true, keys);
            if from.refused.is_some() {
                return None;
            }
            let mut out: Vec<(String, Held)> = Vec::new();
            let held = |e: &Expr| match from.place_expr(e) {
                Some(Placed::Item(i, c)) if matches!(reading, Reading::All) => from.held(i, &c),
                _ => Held::default(),
            };
            for item in &s.projection {
                match item {
                    SelectItem::UnnamedExpr(e @ Expr::Identifier(i)) => out.push((i.value.to_ascii_lowercase(), held(e))),
                    SelectItem::UnnamedExpr(e @ Expr::CompoundIdentifier(parts)) => out.push((parts.last()?.value.to_ascii_lowercase(), held(e))),
                    SelectItem::ExprWithAlias { expr, alias } => out.push((alias.value.to_ascii_lowercase(), held(expr))),
                    SelectItem::Wildcard(_) if !from.merges_any() => {
                        for i in 0..from.items.len() {
                            for c in from.star(i)? {
                                let h = if matches!(reading, Reading::All) { from.held(i, &c) } else { Held::default() };
                                out.push((c, h));
                            }
                        }
                    }
                    SelectItem::QualifiedWildcard(SelectItemQualifiedWildcardKind::ObjectName(name), _) => {
                        let [ObjectNamePart::Identifier(q)] = name.0.as_slice() else { return None };
                        let i = from.named(&q.value)?;
                        for c in from.star(i)? {
                            let h = if matches!(reading, Reading::All) { from.held(i, &c) } else { Held::default() };
                            out.push((c, h));
                        }
                    }
                    // An expression the server names by its text: no key's column, and of no known type.
                    SelectItem::UnnamedExpr(_) => out.push((String::new(), Held::default())),
                    _ => return None,
                }
            }
            Some(out)
        }
        SetExpr::Query(q) => body_columns(&q.body, &ctes_of(q, ctes), enclosed, keys, reading),
        SetExpr::SetOperation { left, right, .. } => {
            let (l, r) = (body_columns(left, ctes, enclosed, keys, reading)?, body_columns(right, ctes, enclosed, keys, reading)?);
            (l.len() == r.len()).then(|| l.into_iter().zip(r).map(|((name, a), (_, b))| (name, a.joined(&b))).collect())
        }
        _ => None,
    }
}

/// Prove that a query returns at most one row, or say why the engine cannot.
pub(crate) fn at_most_one(q: &Query, keys: &Keys) -> Result<(), String> {
    finding(|| at_most_one_in(q, &[], false, true, keys))
}

/// Runs `read`, whose every reading of a query is kept to its end ([`Found`]). What it finds is of its
/// own catalog, so a run inside another keeps its own.
pub(crate) fn finding<T>(read: impl FnOnce() -> T) -> T {
    struct Outer(Option<Found>);
    impl Drop for Outer {
        fn drop(&mut self) {
            let outer = self.0.take();
            FOUND.with(|found| *found.borrow_mut() = outer);
        }
    }
    let _outer = Outer(FOUND.with(|found| found.borrow_mut().replace(Found::default())));
    read()
}

/// What [`at_most_one_in`], [`output_keys`] and the others below found of each query while one
/// [`finding`] runs, by the query and the WITH queries it sees. A FROM asks both of each derived table and WITH
/// query it reads, and asks again for each item it seeds a closure with, so answered anew each
/// time, the work would double with each level of nesting. Every query asked about lives as long
/// as the call: in the statement's tree, or among the views of [`Keys`].
#[derive(Default)]
pub(crate) struct Found {
    at_most_one: HashMap<Asked, Result<(), String>>,
    keys: HashMap<Asked, Vec<Key>>,
    /// [`body_columns`] of a set operation, by its place.
    columns: HashMap<Asked, Option<Vec<(String, Held)>>>,
    /// [`From::merging`] of a join, by the place of its USING or NATURAL.
    merges: HashMap<Asked, Option<Vec<Merging>>>,
    /// The values each column of a query holds ([`crate::mysql_literals`]).
    pub(crate) values: HashMap<Asked, Option<crate::mysql_literals::Columns>>,
    /// The values the CHECKs of a table list for its columns, by its place among the catalog's.
    pub(crate) listed: HashMap<Asked, Option<crate::mysql_literals::Listed>>,
}

/// A query, by its place, whether it sees an enclosing query's FROM items, whether the server folds
/// its comparisons ([`From::folds`]), and the WITH queries it sees, each by its name, its body's
/// place, how many before it its body sees, and its column list.
pub(crate) type Asked = (usize, bool, bool, Vec<(String, Option<usize>, usize, Vec<String>)>);

thread_local! {
    static FOUND: RefCell<Option<Found>> = const { RefCell::new(None) };
}

#[cfg(test)]
thread_local! {
    /// How many queries [`found`] proved anew.
    pub(crate) static FINDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// What `find` answers for `q` under `outer`, found once while a [`finding`] runs, and anew outside
/// one. `table` is where the answers of `find`'s kind are kept.
fn found<T: Clone>(table: fn(&mut Found) -> &mut HashMap<Asked, T>, q: &Query, outer: &[Cte], enclosed: bool, folds: bool, find: impl FnOnce() -> T) -> T {
    found_at(table, q as *const Query as usize, outer, enclosed, folds, find)
}

/// [`found`], of what lives at `place` in the statement's tree or a view's.
pub(crate) fn found_at<T: Clone>(table: fn(&mut Found) -> &mut HashMap<Asked, T>, place: usize, outer: &[Cte], enclosed: bool, folds: bool, find: impl FnOnce() -> T) -> T {
    let running = FOUND.with(|found| found.borrow().is_some());
    if !running {
        return find();
    }
    let asked: Asked = (place, enclosed, folds, outer.iter().map(|(name, body, sees, columns)| (name.clone(), body.map(|b| b as *const Query as usize), *sees, columns.clone())).collect());
    if let Some(answer) = FOUND.with(|found| found.borrow_mut().as_mut().and_then(|found| table(found).get(&asked).cloned())) {
        return answer;
    }
    #[cfg(test)]
    FINDS.set(FINDS.get() + 1);
    let answer = find();
    FOUND.with(|found| {
        if let Some(found) = found.borrow_mut().as_mut() {
            table(found).insert(asked, answer.clone());
        }
    });
    answer
}

fn at_most_one_in(q: &Query, outer: &[Cte], enclosed: bool, folds: bool, keys: &Keys) -> Result<(), String> {
    found(|found| &mut found.at_most_one, q, outer, enclosed, folds, || at_most_one_anew(q, outer, enclosed, folds, keys))
}

fn at_most_one_anew(q: &Query, outer: &[Cte], enclosed: bool, folds: bool, keys: &Keys) -> Result<(), String> {
    if matches!(const_limit(q), Some(Some(n)) if (0..=1).contains(&n)) {
        return Ok(());
    }
    // Any other LIMIT, and an OFFSET, only remove rows: the bound is the one the statement has
    // without them.
    if one_before_limit(q).is_ok() {
        return Ok(());
    }
    let s = select_of(q)?;
    // With no FROM, or FROM DUAL, there is one row for the WHERE, a GROUP BY or a HAVING to keep or
    // remove; WITH ROLLUP adds a row for each level of the grouping.
    if (s.from.is_empty() || is_dual(s)) && matches!(&s.group_by, GroupByExpr::Expressions(_, modifiers) if modifiers.is_empty()) {
        return Ok(());
    }
    let ctes = ctes_of(q, outer);
    let from = From::read(s, &ctes, enclosed, folds, keys);
    if let Some(why) = from.refused {
        return Err(why.into());
    }
    let all = from.all_keys();
    let n = from.items.len();
    let grouped: Option<&[Expr]> = match &s.group_by {
        GroupByExpr::Expressions(_, modifiers) if !modifiers.is_empty() => return Err("GROUP BY … WITH ROLLUP adds a row for every level of the grouping".into()),
        GroupByExpr::Expressions(e, _) if !e.is_empty() => Some(e),
        GroupByExpr::All(_) => return Err("GROUP BY ALL returns one row per group".into()),
        _ => None,
    };
    if let Some(group) = grouped {
        if from.determined(vec![false; n], &all, false).iter().all(|d| *d) {
            return Ok(());
        }
        let constant = from.determined(vec![false; n], &all, true);
        if group.iter().all(|g| grouped_by(s, g).is_some_and(|e| from.pinned(e, &constant))) {
            return Ok(());
        }
        return Err("GROUP BY returns one row per group; the engine proves one group only when every GROUP BY expression is pinned to one value: a column of a table whose unique key the WHERE pins, or a column the WHERE equates to a value".into());
    }
    if let Some(having) = &s.having {
        // It keeps the one row of an aggregate with no GROUP BY, its own or the list's, or removes
        // it. With neither, MySQL reads it as a WHERE.
        return if lists_aggregate(s) || has_aggregate(having) { Ok(()) } else { Err("HAVING leaves a row per row it keeps".into()) };
    }
    let determined = from.determined(vec![false; n], &all, false);
    if determined.iter().all(|d| *d) {
        return Ok(());
    }
    if matches!(s.distinct, Some(Distinct::Distinct)) {
        let constant = from.determined(vec![false; n], &all, true);
        let pinned = s.projection.iter().all(|item| match item {
            SelectItem::UnnamedExpr(e) | SelectItem::ExprWithAlias { expr: e, .. } => from.pinned(e, &constant),
            _ => false,
        });
        if pinned {
            return Ok(());
        }
    }
    Err(from.why_not(&determined))
}

/// What a GROUP BY expression groups by: the select list's item at the position MySQL reads it as
/// ([`output_position`]). A `*` spreads as many columns as its FROM items have, which the
/// statement does not say, so only the items before the first one have a position here: None for
/// a position at or past a `*`, or past the list.
fn grouped_by<'a>(s: &'a Select, g: &'a Expr) -> Option<&'a Expr> {
    let Some(n) = output_position(g) else { return Some(g) };
    let mut counted = s.projection.iter().map_while(|item| match item {
        SelectItem::UnnamedExpr(e) | SelectItem::ExprWithAlias { expr: e, .. } => Some(e),
        _ => None,
    });
    counted.nth(n.checked_sub(1)?)
}

/// Every table a query reads anywhere in its FROM trees, as written: every name but one that each
/// server reads as a WITH query ([`crate::mysql_names::with_query`]).
pub(crate) fn tables_anywhere(q: &Query, schema: Option<&str>) -> Vec<String> {
    fn query(q: &Query, ctes: &mut Vec<String>, schema: Option<&str>, out: &mut Vec<String>) {
        let depth = ctes.len();
        if let Some(w) = &q.with {
            for c in &w.cte_tables {
                // A WITH query's body sees the ones before it, and with RECURSIVE itself too: a
                // name it reads otherwise is a table, or a WITH query of an enclosing query.
                if w.recursive {
                    ctes.push(c.alias.name.value.clone());
                    query(&c.query, ctes, schema, out);
                } else {
                    query(&c.query, ctes, schema, out);
                    ctes.push(c.alias.name.value.clone());
                }
            }
        }
        body(&q.body, ctes, schema, out);
        ctes.truncate(depth);
    }
    fn body(b: &SetExpr, ctes: &mut Vec<String>, schema: Option<&str>, out: &mut Vec<String>) {
        match b {
            SetExpr::Select(s) => {
                for twj in &s.from {
                    factor(&twj.relation, ctes, schema, out);
                    for j in &twj.joins {
                        factor(&j.relation, ctes, schema, out);
                    }
                }
                // A subquery in the WHERE, the select list or the HAVING, whose keys and columns
                // say whether it is one value a key can be pinned to.
                let mut found = Vec::new();
                for e in s.selection.iter().chain(s.having.iter()).chain(s.projection.iter().filter_map(|i| match i {
                    SelectItem::UnnamedExpr(e) | SelectItem::ExprWithAlias { expr: e, .. } => Some(e),
                    _ => None,
                })) {
                    crate::mysql::subqueries(e, &mut found);
                }
                for sub in found {
                    query(sub, ctes, schema, out);
                }
            }
            SetExpr::SetOperation { left, right, .. } => {
                body(left, ctes, schema, out);
                body(right, ctes, schema, out);
            }
            SetExpr::Query(q) => query(q, ctes, schema, out),
            _ => {}
        }
    }
    fn factor(f: &TableFactor, ctes: &mut Vec<String>, schema: Option<&str>, out: &mut Vec<String>) {
        match f {
            TableFactor::Table { name, args: None, .. } => match name.0.as_slice() {
                [ObjectNamePart::Identifier(t)] if !matches!(crate::mysql_names::with_query(ctes.iter().map(String::as_str), &t.value), Reads::With(_)) => out.push(t.value.clone()),
                // The view's own schema as it is spelled ([`From::factor`]).
                [ObjectNamePart::Identifier(s), ObjectNamePart::Identifier(t)] if schema == Some(s.value.as_str()) => out.push(t.value.clone()),
                _ => {}
            },
            TableFactor::Derived { subquery, .. } => query(subquery, ctes, schema, out),
            TableFactor::NestedJoin { table_with_joins, .. } => {
                factor(&table_with_joins.relation, ctes, schema, out);
                for j in &table_with_joins.joins {
                    factor(&j.relation, ctes, schema, out);
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    query(q, &mut Vec::new(), schema, &mut out);
    out.sort();
    out.dedup();
    out
}

/// Whether `e` is a subquery, inside any parentheses.
/// Whether a value is a number literal or one negated, which the server folds into a key's type
/// where it folds the comparison: `1e0`, `-1e0`, `(+1e0)`, and not `-(-1e0)`.
fn literal(e: &Expr) -> bool {
    fn bare(e: &Expr) -> &Expr {
        match e {
            Expr::Nested(inner) | Expr::UnaryOp { op: ast::UnaryOperator::Plus, expr: inner } => bare(inner),
            e => e,
        }
    }
    let e = match bare(e) {
        Expr::UnaryOp { op: ast::UnaryOperator::Minus, expr } => bare(expr),
        e => e,
    };
    matches!(e, Expr::Value(v) if matches!(v.value, ast::Value::Number(..)))
}

fn is_subquery(e: &Expr) -> bool {
    match e {
        Expr::Subquery(_) => true,
        Expr::Nested(inner) => is_subquery(inner),
        _ => false,
    }
}
