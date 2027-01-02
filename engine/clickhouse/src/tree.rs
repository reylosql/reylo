//! What ClickHouse's own query tree says of a statement (`EXPLAIN QUERY TREE`, a node a line, two
//! spaces a level), read node by node ([`Tree`]): how many rows it returns, which of the values a
//! write gives its columns depend on a parameter, what its `SETTINGS` set, and, of the tree the
//! server builds before it reads any name (`run_passes = 0`), which items of its select list name
//! their column.
//!
//! How many rows: ClickHouse enforces no unique key, a primary key being a sort key, so no
//! `WHERE id = …` bounds a result. Three things do:
//!
//! - `LIMIT 1`, written as a number, which the tree gives as a constant with nothing under it: at
//!   most one row. A limit the server folded from an expression is none the statement fixes: a
//!   parameter's stand-in is one, and so is a subquery's answer, computed as the tree is built.
//!   `WITH TIES` lifts the bound, and a set operation's root is no query.
//! - An aggregate with no `GROUP BY`: one row, whatever it reads, an empty input included. The
//!   tree is what tells it from an aggregate grouped by nothing (`GROUP BY ()`) or by a constant,
//!   which returns no row over an empty input, and from a view that aggregates, which the tree
//!   leaves a table. An `arrayJoin` after the aggregation makes several rows of the one, and so
//!   does a `WITH FILL`, so neither is bounded. A `HAVING`, a `QUALIFY`, an `OFFSET`, a `LIMIT`
//!   or a `LIMIT BY` may drop the row, and so may a `SETTINGS` clause that names a setting which
//!   drops rows (`empty_result_for_aggregation_by_empty_set`, `limit`, `offset`,
//!   `additional_result_filter`): at most one row. One that names `distributed_group_by_no_merge`
//!   leaves each shard's rows unmerged, and bounds nothing.
//! - No `FROM`: one row, the one of `system.one`, which the tree names in the table's place. What
//!   lifts an aggregate's bound or may drop its row does so here too, and so does a `GROUP BY`; a
//!   `WHERE` may drop the row, and an `arrayJoin` in one makes several of it.
//!
//! The tree's text is the server's to change, so what is not recognized proves nothing, a clause of
//! the query's own included ([`CLAUSES`]), and a tree that does not read as one ([`Tree::read`])
//! proves nothing at all.
//!
//! A parameter is written into what the server is asked as a stand-in of the engine's own, whose
//! type's name carries a comment that numbers the placeholder (`CAST(1, 'UInt8 /*reylo 3*/')`,
//! [`mark`]): the tree writes the text as a constant, which no other node of the tree is, so a
//! user's own `materialize(x)` or `CAST(x, 'UInt8')` is no parameter. Which columns of a SELECT
//! hold values that depend on a parameter ([`flows`]) is what a write is held by: there, what is
//! not recognized depends on one, and so does every column where a stand-in the engine wrote is
//! nowhere in the tree.

use reylo_engine_core::api::Outer;
use std::collections::{HashMap, HashSet};

/// The comment the engine writes after a type's name in each stand-in of the placeholder numbered
/// `k`: the server reads past it, and the tree writes it as it is.
pub fn mark(k: usize) -> String {
    format!(" /*reylo {k}*/")
}

/// What a column's values depend on, of the statement's parameters.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Flow {
    /// The type of each parameter the values are computed from.
    pub of: Vec<String>,
    /// Whether they may be computed from one the tree does not place: a source the engine does
    /// not know, a table function's rows, a row a WITH FILL adds, a stand-in the server folded away.
    pub unknown: bool,
}

impl Flow {
    /// Whether the values depend on a parameter at all.
    pub fn depends(&self) -> bool {
        self.unknown || !self.of.is_empty()
    }
}

/// What a value is computed from, where it is one of them or is computed from them with
/// arithmetic alone.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Operands {
    /// The type of each parameter among them.
    pub parameters: Vec<String>,
    /// The type of each other one: a column's, a constant's.
    pub others: Vec<String>,
}

/// One of the values a choice between values may be.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pick {
    /// A text the statement writes, with no escape in it.
    Text(String),
    /// A NULL the statement writes.
    Null,
    /// Any value of a type, by the type's name: a column's, or what a function computes.
    Typed(String),
}

/// What a query tree proves of the statement's row count.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Rows {
    /// The statement's own `LIMIT` is the constant 1 or 0, with no ties, or the statement is an
    /// aggregate with no `GROUP BY`, or a query with no `FROM`, whose row nothing multiplies.
    pub at_most_one: bool,
    /// The statement is one aggregate with no `GROUP BY`, or a query with no `FROM`, and nothing
    /// drops or adds a row.
    pub one: bool,
    /// The statement is an aggregate with no `GROUP BY` whose row nothing multiplies: what bounds it.
    pub aggregate: bool,
    /// The statement has no `FROM`, and nothing multiplies its row: what bounds it.
    pub tableless: bool,
}

impl Rows {
    /// What two trees of one statement both prove, each of it at another stage or with other
    /// values: the one it runs as, the one before the server's passes put the branch an `if` takes
    /// in its place, and the one with every parameter a value.
    pub fn and(self, other: Rows) -> Rows {
        Rows { at_most_one: self.at_most_one && other.at_most_one, one: self.one && other.one, aggregate: self.aggregate && other.aggregate, tableless: self.tableless && other.tableless }
    }
}

/// What an item of a select list is, as the server parses it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Item {
    /// Any number of columns: a `*`, a table's, a `COLUMNS('…')` matcher, a tuple `untuple` spreads.
    Star,
    /// A column the item names: an alias, or a column read as it is.
    Named,
    /// An expression with no alias, which the server names by its text.
    Unnamed,
}

fn indent(line: &str) -> usize {
    line.len() - line.trim_start_matches(' ').len()
}

/// The `name=value` pairs a `SETTINGS` node writes, each value as far as its first space: the
/// tree writes a text as it is, so a pair may be one a text holds, which only adds a setting.
fn pairs(settings: &str) -> impl Iterator<Item = (&str, &str)> {
    settings.split_whitespace().filter_map(|pair| pair.split_once('='))
}

/// The fields of a node's line that only the server writes, `key: value` after its id: of the
/// root query and of a sort, whose lines hold no name or text of the statement's.
fn fields(text: &str) -> Vec<(&str, &str)> {
    text.split(", ").skip(1).filter_map(|field| field.split_once(": ")).collect()
}

/// A function node's name and its kind (`ordinary`, `aggregate`): the fields after its id and
/// any alias.
fn function(text: &str) -> Option<(&str, Option<&str>)> {
    let mut rest = text.strip_prefix("FUNCTION id: ")?.split_once("function_name: ")?.1.split(", ");
    let name = rest.next()?;
    Some((name, rest.next().and_then(|kind| kind.strip_prefix("function_type: "))))
}

/// The whole number a `CONSTANT` node holds, as `constant_value: UInt64_1` writes it.
fn constant(line: &str) -> Option<u64> {
    let node = line.trim_start();
    if !node.starts_with("CONSTANT ") {
        return None;
    }
    let value = node.split("constant_value: ").nth(1)?.split(',').next()?;
    let (ty, digits) = value.rsplit_once('_')?;
    (ty.starts_with("UInt") || ty.starts_with("Int")).then(|| digits.parse().ok()).flatten()
}

/// Why a statement's result is one Reylo does not read whole, where the tree shows it: the
/// totals of `WITH TOTALS` come beside the rows, in a part of the result that the rows' format
/// leaves out, and a `SETTINGS` clause of the statement's own that changes how a result is
/// written outranks what the run time asks for. Read off the root's line and its `SETTINGS` line,
/// a level under it, whether or not the rest reads as a tree: this refuses, so it reads what it can.
pub fn unread(lines: &[&str]) -> Option<String> {
    let root = lines.first().filter(|l| l.starts_with("QUERY id: "))?;
    if fields(root).contains(&("is_group_by_with_totals", "1")) {
        return Some("WITH TOTALS returns its totals beside the rows, and a typed result is its rows alone: write WITH ROLLUP, whose totals are rows, or select the totals in a statement of their own.".to_string());
    }
    // The top query's own settings: `SETTINGS a=1 b=x`, a level under the root.
    let settings = lines.iter().find_map(|l| l.strip_prefix("  SETTINGS "))?;
    let set = |name: &str| pairs(settings).any(|(key, value)| key == name && value != "0");
    ["output_format_binary_encode_types_in_binary_format", "extremes"]
        .into_iter()
        .find(|name| set(name))
        .map(|name| format!("The statement's SETTINGS turns on {name}, which changes what a result holds beside its rows, and Reylo reads rows alone: take the setting out."))
}

/// The settings that may drop the one row an aggregate returns, which a `SETTINGS` clause names
/// as the session's own are read (`ROW_SETTINGS`).
const DROPS: [&str; 4] = ["empty_result_for_aggregation_by_empty_set", "limit", "offset", "additional_result_filter"];

/// The sections a query's node may have, beside its `SETTINGS`, whose part in how many rows it
/// returns is known here. A later server's clause may add rows or drop them: 26.9's `LIMIT AFTER` and
/// `LIMIT UNTIL` do both.
const CLAUSES: [&str; 18] = [
    "WITH", "CORRELATED COLUMNS", "PROJECTION COLUMNS", "PROJECTION", "JOIN TREE", "PREWHERE", "WHERE", "GROUP BY", "HAVING", "WINDOW", "QUALIFY", "ORDER BY", "INTERPOLATE", "LIMIT BY LIMIT", "LIMIT BY OFFSET",
    "LIMIT BY", "LIMIT", "OFFSET",
];

/// The setting that has each shard of a distributed table answer for itself: a row for each, of an
/// aggregate or within a limit.
pub const UNMERGED: &str = "distributed_group_by_no_merge";

/// What the tree's lines prove.
pub fn rows(lines: &[&str]) -> Rows {
    Tree::read(lines, &[]).map(|tree| tree.rows()).unwrap_or_default()
}

/// What the lines prove of a tree with every parameter a value ([`rows`]): a pass may have taken
/// a parameter's value apart there (a tuple compared with one is compared part by part), so no
/// constant says whether the statement wrote it, and each fold of a value the run knows may be one.
pub fn rows_with_values(lines: &[&str]) -> Rows {
    Tree::read(lines, &[]).map(|tree| tree.proved(true)).unwrap_or_default()
}

/// The server's tree of a SELECT, a node a line: how far in it stands, and its text, with where
/// each node's lines end, the node it stands under and the lines a level under it, each found once
/// as the tree is read ([`Tree::read`]).
pub(crate) struct Tree<'a> {
    nodes: Vec<(usize, &'a str)>,
    /// Where the node of each id is first written: one that stands in several places is written whole at each.
    ids: HashMap<&'a str, usize>,
    /// The lines that are a query's column names, and no nodes.
    names: Vec<bool>,
    /// Past the last line under each node.
    ends: Vec<usize>,
    /// The node each line stands a level under: none for the root.
    parents: Vec<Option<usize>>,
    /// The lines a level under each node, node after node: those of the node at `i` are
    /// `under[starts[i]..starts[i + 1]]`.
    under: Vec<usize>,
    starts: Vec<usize>,
    /// The type of each placeholder the statement's stand-ins number, read only where a stand-in is
    /// ([`Tree::marker`]): a tree read with them answers every other question as one read without.
    types: &'a [String],
}

/// A `COLUMN` node's name, its type, and the id of the node its values come from.
fn column(text: &str) -> Option<(&str, &str, &str)> {
    let rest = text.strip_prefix("COLUMN id: ")?;
    let (rest, source) = rest.rsplit_once(", source_id: ")?;
    let (rest, ty) = rest.rsplit_once(", result_type: ")?;
    Some((rest.split_once("column_name: ")?.1, ty, source))
}

impl<'a> Tree<'a> {
    /// The tree the lines are, where they are one. A name or a text with a line break in it
    /// parts its node's line, and what stands under the rest of the line would be read as
    /// under nothing, or as a node the query does not have. So every line is a level under one
    /// before it, each list has the nodes it counts, and each query its columns once, as many
    /// as it computes.
    pub(crate) fn read(lines: &[&'a str], types: &'a [String]) -> Option<Tree<'a>> {
        let placed = |(i, line): (usize, &&str)| match i {
            0 => indent(line) == 0,
            _ => indent(line) > 0 && indent(line) % 2 == 0 && indent(line) <= indent(lines[i - 1]) + 2,
        };
        if lines.is_empty() || !lines.iter().enumerate().all(placed) {
            return None;
        }
        let tree = Tree::of(lines, types);
        let counted = |i: usize| match tree.nodes[i].1.rsplit_once("nodes: ").map(|(_, count)| count.parse::<usize>()) {
            Some(Ok(count)) => count == tree.children(i).len(),
            _ => false,
        };
        let once = |i: usize| {
            let sections = |name: &str| tree.children(i).iter().filter(|&&child| tree.nodes[child].1 == name).count();
            sections("PROJECTION") <= 1 && sections("PROJECTION COLUMNS") <= 1 && tree.columns(i).is_none_or(|columns| tree.listed(i, "PROJECTION").is_some_and(|items| items.len() == columns.len()))
        };
        let sound = (0..tree.nodes.len()).filter(|&i| !tree.names[i]).all(|i| match tree.kind(i) {
            "LIST" => counted(i),
            "QUERY" => once(i),
            _ => true,
        });
        sound.then_some(tree)
    }

    /// The tree of lines each a level under one before it at most, as [`Tree::read`] holds them.
    fn of(lines: &[&'a str], types: &'a [String]) -> Tree<'a> {
        let nodes: Vec<(usize, &str)> = lines.iter().map(|line| (indent(line), line.trim_start_matches(' '))).collect();
        let mut names = vec![false; nodes.len()];
        let mut ids = HashMap::new();
        let mut columns: Option<usize> = None;
        // A node's lines end at the first line after it that stands no further in. The nodes whose
        // lines have not ended yet are open, each further in than the one before it.
        let mut ends = vec![nodes.len(); nodes.len()];
        let mut open: Vec<usize> = Vec::new();
        for (i, &(depth, text)) in nodes.iter().enumerate() {
            while let Some(ended) = open.pop_if(|&mut at| nodes[at].0 >= depth) {
                ends[ended] = i;
            }
            open.push(i);
            if columns.is_some_and(|under| depth > under) {
                names[i] = true;
                continue;
            }
            columns = (text == "PROJECTION COLUMNS").then_some(depth);
            let kind = text.split(' ').next().unwrap_or_default();
            if let Some(id) = text[kind.len()..].strip_prefix(" id: ") {
                ids.entry(id.split(',').next().unwrap_or_default()).or_insert(i);
            }
        }
        // A line under a node stands a level under it, so the line after a node, where it is under
        // it, is its first child, and each child's lines end where the next child begins.
        let mut parents = vec![None; nodes.len()];
        let mut under = Vec::with_capacity(nodes.len());
        let mut starts = Vec::with_capacity(nodes.len() + 1);
        for i in 0..nodes.len() {
            starts.push(under.len());
            let mut child = i + 1;
            while child < ends[i] {
                under.push(child);
                parents[child] = Some(i);
                child = ends[child];
            }
        }
        starts.push(under.len());
        Tree { nodes, ids, names, ends, parents, under, starts, types }
    }

    fn kind(&self, i: usize) -> &'a str {
        self.nodes[i].1.split(' ').next().unwrap_or_default()
    }

    /// Past the last line under the node at `i`.
    fn end(&self, i: usize) -> usize {
        self.ends[i]
    }

    /// The lines a level under the node at `i`.
    fn children(&self, i: usize) -> &[usize] {
        &self.under[self.starts[i]..self.starts[i + 1]]
    }

    /// The node the node at `i` stands a level under.
    fn parent(&self, i: usize) -> Option<usize> {
        self.parents[i]
    }

    /// The nodes under the node at `i` that are of its own query: those of a subquery inside it left out.
    fn own(&self, i: usize) -> Vec<usize> {
        let mut out = Vec::new();
        let mut j = i + 1;
        while j < self.end(i) {
            if matches!(self.kind(j), "QUERY" | "UNION") {
                j = self.end(j);
                continue;
            }
            if !self.names[j] {
                out.push(j);
            }
            j += 1;
        }
        out
    }

    fn section(&self, i: usize, name: &str) -> Option<usize> {
        self.children(i).iter().copied().find(|&child| self.nodes[child].1 == name)
    }

    /// The nodes of the list that a section of the node at `i` holds.
    fn listed(&self, i: usize, name: &str) -> Option<&[usize]> {
        let list = self.children(self.section(i, name)?).iter().copied().find(|&child| self.kind(child) == "LIST")?;
        Some(self.children(list))
    }

    /// Whether the node at `i` is a sort that fills in rows: `ORDER BY … WITH FILL`.
    fn filled(&self, i: usize) -> bool {
        self.kind(i) == "SORT" && fields(self.nodes[i].1).contains(&("with_fill", "1"))
    }

    /// The placeholder the node at `i` numbers, where it is the type's name of one of the
    /// engine's stand-ins: a text constant that ends in the engine's comment ([`mark`]).
    fn marker(&self, i: usize) -> Option<usize> {
        let (rest, ty) = self.nodes[i].1.strip_prefix("CONSTANT id: ")?.rsplit_once(", constant_value_type: ")?;
        let value = rest.split_once("constant_value: ")?.1;
        let k: usize = value.strip_suffix("*/'").filter(|_| ty == "String")?.rsplit_once(" /*reylo ")?.1.parse().ok()?;
        (k < self.types.len()).then_some(k)
    }

    /// What the server computed the node at `i` from, where it is a constant it folded: the node
    /// under its `EXPRESSION`. The node itself otherwise.
    fn unfolded(&self, i: usize) -> usize {
        match self.kind(i) {
            "CONSTANT" => self.section(i, "EXPRESSION").and_then(|expression| self.children(expression).first().copied()).unwrap_or(i),
            _ => i,
        }
    }

    /// The placeholder the node at `i` stands for, where it is one of the engine's stand-ins: a
    /// column, `materialize(defaultValueOfTypeName(…))`, or a constant, `CAST(…, …)`, whose
    /// type's name is marked, or a type's default, `defaultValueOfTypeName(…)`.
    fn stand_in(&self, i: usize) -> Option<usize> {
        let (name, _) = function(self.nodes[i].1)?;
        let arguments = self.listed(i, "ARGUMENTS")?;
        let last = self.unfolded(*arguments.last()?);
        match name {
            "CAST" | "_CAST" | "defaultValueOfTypeName" => self.marker(last),
            "materialize" if arguments.len() == 1 => self.stand_in(last).filter(|_| function(self.nodes[last].1).is_some_and(|(inner, _)| inner == "defaultValueOfTypeName")),
            _ => None,
        }
    }

    /// What the node at `i` is computed from, added to `operands`, where it is an operand or an
    /// arithmetic operator's result: a parameter's stand-in, a column or a constant, each by its
    /// type, and the operands of each of an operator's arguments.
    fn operands_of(&self, i: usize, operands: &mut Operands) -> Option<()> {
        let text = self.nodes[i].1;
        if let Some(k) = self.stand_in(i) {
            operands.parameters.push(self.types[k].clone());
            return Some(());
        }
        if let Some((_, ty, _)) = column(text) {
            operands.others.push(ty.to_string());
            return Some(());
        }
        if text.starts_with("CONSTANT id: ") {
            // A constant the server computed keeps what computed it under it: where that is
            // arithmetic, its operands are the value's, and the constant is one by its own type
            // otherwise.
            let folded = Some(self.unfolded(i)).filter(|&computed| computed != i).and_then(|computed| {
                let mut inner = Operands::default();
                self.operands_of(computed, &mut inner).map(|_| inner)
            });
            match folded {
                Some(inner) => {
                    operands.parameters.extend(inner.parameters);
                    operands.others.extend(inner.others);
                }
                None => operands.others.push(text.rsplit_once(", constant_value_type: ")?.1.to_string()),
            }
            return Some(());
        }
        let (name, _) = function(text)?;
        if !matches!(name, "plus" | "minus" | "multiply" | "divide" | "modulo" | "negate" | "intDiv" | "abs") {
            return None;
        }
        self.listed(i, "ARGUMENTS")?.iter().try_for_each(|&argument| self.operands_of(argument, operands))
    }

    /// The results of the choice between values the node at `i` is, where it is one: an `if`'s
    /// two, a `multiIf`'s after each condition and its last, and a `CASE`'s after each value it
    /// compares with and its last.
    fn results(&self, i: usize) -> Option<Vec<usize>> {
        let (name, _) = function(self.nodes[i].1)?;
        let arguments = self.listed(i, "ARGUMENTS")?;
        let count = arguments.len();
        let places: Vec<usize> = match name {
            "if" if count == 3 => vec![1, 2],
            "multiIf" if count >= 3 && count % 2 == 1 => (1..count).step_by(2).chain([count - 1]).collect(),
            "caseWithExpression" if count >= 4 && count % 2 == 0 => (2..count - 1).step_by(2).chain([count - 1]).collect(),
            _ => return None,
        };
        Some(places.into_iter().map(|place| arguments[place]).collect())
    }

    /// The values the node at `i` may be, added to `picks`: each result of a choice, a text or a
    /// NULL the statement writes, or any value of the type its line says. `None` where its line
    /// says no type.
    fn picks(&self, i: usize, picks: &mut Vec<Pick>) -> Option<()> {
        if let Some(results) = self.results(i) {
            return results.into_iter().try_for_each(|result| self.picks(result, picks));
        }
        let text = self.nodes[i].1;
        // A constant with nothing under it is one the statement writes, and no computed one.
        let written = self.end(i) == i + 1;
        picks.push(if let Some(constant) = text.strip_prefix("CONSTANT id: ") {
            let (value, ty) = constant.split_once("constant_value: ")?.1.rsplit_once(", constant_value_type: ")?;
            match value.strip_prefix('\'').and_then(|value| value.strip_suffix('\'')) {
                Some(value) if written && ty == "String" && !value.contains(['\\', '\'']) => Pick::Text(value.to_string()),
                _ if written && value == "NULL" && ty == "Nullable(Nothing)" => Pick::Null,
                _ => Pick::Typed(ty.to_string()),
            }
        } else if let Some((_, ty, _)) = column(text) {
            Pick::Typed(ty.to_string())
        } else {
            Pick::Typed(text.strip_prefix("FUNCTION id: ")?.rsplit_once("result_type: ")?.1.to_string())
        });
        Some(())
    }

    /// What the lines from `from` to `to` compute depends on, added to `flow`: each parameter
    /// whose stand-in is among them, and those the values of each column among them depend on.
    fn collect(&self, from: usize, to: usize, seen: &mut HashSet<(usize, usize)>, flow: &mut Flow) {
        for i in (from..to).filter(|&i| !self.names[i]) {
            if let Some(k) = self.marker(i) {
                flow.of.push(self.types[k].clone());
            }
            if self.kind(i) == "COLUMN" {
                match column(self.nodes[i].1) {
                    Some((name, ty, source)) => self.sourced(source, name, ty, seen, flow),
                    None => flow.unknown = true,
                }
            }
        }
    }

    /// What the column `name` of the node with the id `source` depends on, added to `flow`. A
    /// source the engine does not know may be anything, so its columns may depend on a parameter.
    fn sourced(&self, source: &str, name: &str, ty: &str, seen: &mut HashSet<(usize, usize)>, flow: &mut Flow) {
        let Some(&at) = self.ids.get(source) else {
            flow.unknown = true;
            return;
        };
        match self.kind(at) {
            // A join's column holds the columns it joins under it, a lambda's argument, whose source
            // is the lambda or its list of arguments, is of what its function is given, and an
            // INTERPOLATE's column is the query's own: each is read where it stands.
            "JOIN" | "LAMBDA" | "ARGUMENTS" | "INTERPOLATE" => {}
            // A table's rows are its own, and a table function's are of its arguments, in a way
            // no type of theirs says.
            "TABLE" | "TABLE_FUNCTION" => {
                let mut given = Flow::default();
                self.collect(at + 1, self.end(at), seen, &mut given);
                flow.unknown |= given.depends();
            }
            // The expression the ARRAY JOIN unfolds into the column.
            "ARRAY_JOIN" => {
                let named: Vec<usize> = self.listed(at, "JOIN EXPRESSIONS").unwrap_or_default().iter().copied().filter(|&c| column(self.nodes[c].1).is_some_and(|(joined, ..)| joined == name)).collect();
                flow.unknown |= named.is_empty();
                for c in named {
                    if seen.insert((at, c)) {
                        self.collect(c + 1, self.end(c), seen, flow);
                    }
                }
            }
            "QUERY" | "UNION" => {
                let columns = self.columns(at).unwrap_or_default();
                let line = |c: usize| self.nodes[columns[c]].1;
                // The column by its name and its type, or by its name where a union's type is another.
                let own = format!("{name} {ty}");
                let mut places: Vec<usize> = (0..columns.len()).filter(|&c| line(c) == own).collect();
                if places.is_empty() {
                    places = (0..columns.len()).filter(|&c| line(c).strip_prefix(name).is_some_and(|rest| rest.starts_with(' '))).collect();
                }
                flow.unknown |= places.is_empty();
                for c in places {
                    self.produced(at, c, seen, flow);
                }
            }
            _ => flow.unknown = true,
        }
    }

    /// The lines of the columns of the query at `i`, each a name and a type, or of a set
    /// operation's first query.
    fn columns(&self, i: usize) -> Option<&[usize]> {
        match self.kind(i) {
            "QUERY" => Some(self.children(self.section(i, "PROJECTION COLUMNS")?)),
            "UNION" => self.columns(*self.listed(i, "QUERIES")?.first()?),
            _ => None,
        }
    }

    /// Whether the column numbered `c` of the query at `i` is a conversion to a type the statement
    /// names: a `CAST` at the top of what it computes, or of what the server folded it from,
    /// whose type is a constant the statement writes, with nothing under it that it was computed
    /// from. A column read from a subquery is what the subquery's column is, and a set
    /// operation's what each of its queries' is.
    fn converted(&self, i: usize, c: usize, seen: &mut HashSet<(usize, usize)>) -> bool {
        match self.kind(i) {
            "QUERY" => {
                let Some(item) = self.listed(i, "PROJECTION").and_then(|items| items.get(c).copied()) else { return false };
                // What a constant was folded from stands under it.
                let top = self.unfolded(item);
                if function(self.nodes[top].1).is_some_and(|(name, _)| matches!(name, "CAST" | "_CAST")) {
                    // The type it converts to is its last argument.
                    let named = self.listed(top, "ARGUMENTS").and_then(|arguments| arguments.last().copied());
                    return named.is_some_and(|ty| self.kind(ty) == "CONSTANT" && self.end(ty) == ty + 1);
                }
                // A subquery's column, by its name and its type, each one it may be.
                let Some((name, ty, source)) = column(self.nodes[top].1) else { return false };
                let Some(&at) = self.ids.get(source) else { return false };
                let Some(columns) = self.columns(at) else { return false };
                let own = format!("{name} {ty}");
                let places: Vec<usize> = (0..columns.len()).filter(|&place| self.nodes[columns[place]].1 == own).collect();
                seen.insert((i, c)) && !places.is_empty() && places.into_iter().all(|place| self.converted(at, place, seen))
            }
            "UNION" => self.listed(i, "QUERIES").is_some_and(|queries| !queries.is_empty() && queries.iter().all(|&query| self.converted(query, c, seen))),
            _ => false,
        }
    }

    /// What the column numbered `c` of the query at `i` depends on, added to `flow`: in a set
    /// operation, the column of each of its queries.
    fn produced(&self, i: usize, c: usize, seen: &mut HashSet<(usize, usize)>, flow: &mut Flow) {
        match self.kind(i) {
            // A column read a second time has been added.
            "QUERY" if !seen.insert((i, c)) => {}
            "QUERY" => match self.listed(i, "PROJECTION").and_then(|items| items.get(c).copied()) {
                Some(item) => self.collect(item, self.end(item), seen, flow),
                None => flow.unknown = true,
            },
            "UNION" => match self.listed(i, "QUERIES") {
                Some(queries) => queries.iter().for_each(|&query| self.produced(query, c, seen, flow)),
                None => flow.unknown = true,
            },
            _ => flow.unknown = true,
        }
    }

    /// What the tree proves ([`rows`]).
    pub(crate) fn rows(&self) -> Rows {
        self.proved(false)
    }

    /// What the tree proves, with every parameter a value where `valued` ([`rows_with_values`]).
    fn proved(&self, valued: bool) -> Rows {
        if self.kind(0) != "QUERY" {
            return Rows::default();
        }
        let nodes: Vec<usize> = (0..self.nodes.len()).filter(|&i| !self.names[i]).collect();
        // A setting a SETTINGS clause names, the statement's own or a subquery's.
        let set = |names: &[&str]| nodes.iter().filter_map(|&i| self.nodes[i].1.strip_prefix("SETTINGS ")).flat_map(pairs).any(|(name, _)| names.contains(&name));
        let known = |s: usize| CLAUSES.contains(&self.nodes[s].1) || self.nodes[s].1.starts_with("SETTINGS");
        // A filter on the result is SQL in its setting's text, and one that calls a function may call
        // `arrayJoin`, which makes several rows of one. The text may go on over the lines after.
        let expands = nodes.iter().any(|&i| self.nodes[i].1.starts_with("SETTINGS ") && self.nodes[i].1.contains("additional_result_filter=") && self.nodes[i..].iter().any(|(_, text)| text.contains('(')));
        if set(&[UNMERGED]) || expands || !self.children(0).iter().all(|&s| known(s)) {
            return Rows::default();
        }
        let root = fields(self.nodes[0].1);
        let section = |name: &str| self.section(0, name);
        let ties = root.contains(&("is_limit_with_ties", "1"));
        // The LIMIT's first line is its value; under it, the expression it was folded from, where it
        // was: a value with nothing under it is a number the statement writes.
        let limit = match section("LIMIT") {
            None => Some(None),
            Some(at) => (self.end(at) == at + 2).then(|| constant(self.nodes[at + 1].1)).flatten().map(Some),
        };
        let settings = set(&DROPS);
        let grouped = root.iter().any(|(key, _)| key.starts_with("is_group_by") || *key == "group_by_type") || section("GROUP BY").is_some();
        let dropped = ["HAVING", "QUALIFY", "OFFSET", "LIMIT BY", "LIMIT BY LIMIT"].iter().any(|s| section(s).is_some());
        let filled = nodes.iter().any(|&i| self.filled(i));
        // What a constant the server folded was computed from stands under its `EXPRESSION`, as a
        // sort's expression stands under the sort's.
        let under_constant = |k: usize| self.nodes[k].1 == "EXPRESSION" && self.parent(k).is_some_and(|c| self.kind(c) == "CONSTANT");
        // An aggregate makes the row only where no constant folds it away. In a query that aggregates
        // with no GROUP BY, what is no aggregate's is a constant, a parameter among them when the
        // statement runs, whatever stand-in this tree shows for it: so an aggregate is dropped where it
        // stands in a choice (`if`, `multiIf`, `CASE`) anywhere but its first condition, which every
        // run reads, and another of its conditions holds no aggregate, since a condition that is a
        // constant settles the choice before what comes after it, a later condition included; in an
        // argument of `and`, which the server's passes fold to a constant wherever the constants its
        // comparisons hold contradict each other, aggregates or not (`count() >= 5 AND count() <= 2`, a
        // `BETWEEN` whose bounds a parameter crosses); in one of `or` beside one that holds none; in one past an
        // argument of `coalesce` or `ifNull` that holds none, and where the server already folded it
        // into a constant. Each of those folds only where the call holds a value the server computes,
        // which it may compute otherwise when the statement runs: a parameter, whose every stand-in and
        // value the statement's text marks `/*reylo k*/`, a subquery, or any constant the server
        // computed, with what it was computed from under it (`now()`, which the server computes as it
        // reads the statement, a subquery's answer). A call of aggregates and of the numbers and
        // strings the statement writes folds as it is checked as it does when it runs, and the tree
        // after the passes shows it.
        let computed = |j: usize| valued || (j..self.end(j)).any(|k| under_constant(k) || (!self.names[k] && (self.nodes[k].1.contains("/*reylo ") || (k != j && self.kind(k) == "QUERY"))));
        // An aggregate of this query's own: one in a subquery is that query's, and one the server
        // folded into a constant is a constant.
        let holds_aggregate = |j: usize| {
            let mut k = j;
            while k < self.end(j) {
                if matches!(self.kind(k), "QUERY" | "UNION") || under_constant(k) {
                    k = self.end(k);
                    continue;
                }
                if !self.names[k] && function(self.nodes[k].1).is_some_and(|(_, kind)| kind == Some("aggregate")) {
                    return true;
                }
                k += 1;
            }
            false
        };
        let unconditional = |i: usize| {
            let mut child = i;
            loop {
                let Some(up) = self.parent(child) else { return true };
                if under_constant(up) {
                    return false;
                }
                if self.kind(up) != "LIST" {
                    return true;
                }
                let Some(arguments) = self.parent(up).filter(|&a| self.nodes[a].1 == "ARGUMENTS") else { return true };
                let Some(call) = self.parent(arguments) else { return true };
                let siblings = self.children(up);
                let place = siblings.iter().position(|&a| a == child).unwrap_or(0);
                let name = function(self.nodes[call].1).map_or("", |(name, _)| name);
                let dropped = computed(call) && match self.results(call) {
                    Some(results) if place > 0 => siblings.iter().filter(|&&a| a != child && !results.contains(&a)).any(|&condition| !holds_aggregate(condition)),
                    _ => match name {
                        "and" => true,
                        "or" => siblings.iter().any(|&other| other != child && !holds_aggregate(other)),
                        "coalesce" | "ifNull" => siblings[..place].iter().any(|&before| !holds_aggregate(before)),
                        _ => false,
                    },
                };
                if dropped {
                    return false;
                }
                child = call;
            }
        };
        let aggregated = section("PROJECTION").is_some_and(|at| self.own(at).into_iter().any(|i| function(self.nodes[i].1).is_some_and(|(_, kind)| kind == Some("aggregate")) && unconditional(i)));
        // An arrayJoin in what the statement computes after it aggregates; one in what it reads, its
        // tables and its WHERE, multiplies the rows the aggregate takes in.
        let joins = |s: usize| self.own(s).into_iter().any(|i| function(self.nodes[i].1).is_some_and(|(name, _)| name == "arrayJoin"));
        let filter = |s: usize| matches!(self.nodes[s].1, "WHERE" | "PREWHERE");
        let multiplied = self.children(0).iter().any(|&s| self.nodes[s].1 != "JOIN TREE" && !filter(s) && joins(s));
        let aggregate = aggregated && !multiplied && !grouped && !filled;
        // A query with no FROM reads the one row of `system.one`. The name is the line's last field,
        // and the node's one line, so no text another table's name holds is taken for it.
        let single = section("JOIN TREE").is_some_and(|at| matches!(self.children(at), [t] if self.kind(*t) == "TABLE" && self.children(*t).is_empty() && self.nodes[*t].1.split_once(", table_name: ").is_some_and(|(_, name)| name == "system.one")));
        let filters: Vec<usize> = self.children(0).iter().copied().filter(|&s| filter(s)).collect();
        let tableless = single && !multiplied && !grouped && !filled && !filters.iter().any(|&s| joins(s));
        let at_most_one = aggregate || tableless || (!ties && matches!(limit, Some(Some(0 | 1))));
        let kept = matches!(limit, Some(None)) || matches!(limit, Some(Some(n)) if n >= 1);
        let one = (aggregate || (tableless && filters.is_empty())) && !dropped && !settings && !ties && kept;
        Rows { at_most_one, one, aggregate, tableless }
    }

    /// Which of the SELECT's columns depend on a parameter ([`flows`]).
    pub(crate) fn flows(&self, written: &[usize]) -> Option<Vec<Flow>> {
        let count = self.columns(0)?.len();
        let within = |from: usize, to: usize| {
            let mut flow = Flow::default();
            self.collect(from, to, &mut HashSet::new(), &mut flow);
            flow
        };
        let nodes: Vec<usize> = (0..self.nodes.len()).filter(|&i| !self.names[i]).collect();
        if nodes.iter().any(|&i| self.nodes[i].1 == "INTERPOLATE" && within(i + 1, self.end(i)).depends()) {
            return None;
        }
        let mut flows: Vec<Flow> = (0..count)
            .map(|c| {
                let mut flow = Flow::default();
                self.produced(0, c, &mut HashSet::new(), &mut flow);
                flow
            })
            .collect();
        let shown: HashSet<usize> = nodes.iter().filter_map(|&i| self.marker(i)).collect();
        // A row a WITH FILL adds is of the parameters that bound it, whatever its columns compute.
        let filled = nodes.iter().any(|&i| self.filled(i)) && !shown.is_empty();
        if filled || written.iter().any(|k| !shown.contains(k)) {
            flows.iter_mut().for_each(|flow| flow.unknown = true);
        }
        Some(flows)
    }

    /// What each of the SELECT's columns is computed from ([`operands`]).
    pub(crate) fn operands(&self) -> Vec<Option<Operands>> {
        if self.kind(0) != "QUERY" {
            return Vec::new();
        }
        let computed = |item: usize| {
            let mut operands = Operands::default();
            self.operands_of(item, &mut operands).map(|_| operands)
        };
        self.listed(0, "PROJECTION").unwrap_or_default().iter().map(|&item| computed(item)).collect()
    }

    /// The values each of the SELECT's columns is one of ([`choices`]).
    pub(crate) fn choices(&self) -> Vec<Option<Vec<Pick>>> {
        if self.kind(0) != "QUERY" {
            return Vec::new();
        }
        let root = fields(self.nodes[0].1);
        let adds_rows = root.iter().any(|&(key, value)| (key, value) == ("is_group_by_with_totals", "1") || key == "group_by_type") || self.listed(0, "ORDER BY").unwrap_or_default().iter().any(|&sort| self.filled(sort));
        if adds_rows {
            return vec![None; self.columns(0).map_or(0, |columns| columns.len())];
        }
        let chosen = |item: usize| {
            self.results(item)?;
            let mut picks = Vec::new();
            self.picks(item, &mut picks).map(|_| picks)
        };
        self.listed(0, "PROJECTION").unwrap_or_default().iter().map(|&item| chosen(item)).collect()
    }

    /// The names of what the statement reads rows from ([`tables`]).
    pub(crate) fn tables(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for j in 0..self.nodes.len() {
            let read = matches!(self.kind(j), "IDENTIFIER" | "TABLE_FUNCTION") && self.parent(j).is_some_and(|p| matches!(self.nodes[p].1, "JOIN TREE" | "TABLE EXPRESSION" | "LEFT TABLE EXPRESSION" | "RIGHT TABLE EXPRESSION"));
            // The name is the line's last field, and may hold a comma of its own: `` `sales, archive` ``.
            let name = [", identifier: ", ", table_function_name: "].into_iter().find_map(|key| self.nodes[j].1.split_once(key)).map(|(_, name)| name);
            if let Some(name) = name.filter(|&name| read && name != "system.one" && !out.iter().any(|seen| seen == name)) {
                out.push(name.to_string());
            }
        }
        out
    }

    /// Which of the SELECT's columns are each a conversion to a type the statement names ([`conversions`]).
    pub(crate) fn conversions(&self) -> Option<Vec<bool>> {
        let count = self.columns(0)?.len();
        Some((0..count).map(|c| self.converted(0, c, &mut HashSet::new())).collect())
    }

    /// Whether a `SETTINGS` clause of the statement turns the setting `name` on ([`setting`]).
    pub(crate) fn setting(&self, name: &str) -> bool {
        let set = |i: usize| self.nodes[i].1.strip_prefix("SETTINGS ").into_iter().flat_map(pairs).any(|(key, value)| key == name && value != "0");
        (0..self.nodes.len()).any(|i| !self.names[i] && set(i))
    }

    /// How many `SETTINGS` clauses the tree shows of the statement's own query ([`clauses`]).
    pub(crate) fn clauses(&self) -> usize {
        let top = |i: usize| {
            let mut at = self.parent(i);
            while let Some(j) = at {
                if !matches!(self.kind(j), "QUERY" | "UNION" | "QUERIES" | "LIST") {
                    return false;
                }
                at = self.parent(j);
            }
            true
        };
        (0..self.nodes.len()).filter(|&i| !self.names[i] && self.kind(i) == "SETTINGS" && top(i)).count()
    }

    /// The value ClickHouse checks against an INSERT column when the planner knows it.
    /// A subquery passes on a constant (including through the SELECT * added for settings),
    /// a join no longer does, and a union does only for the same field in every branch.
    pub(crate) fn projected_constant(&self, index: usize) -> Option<&'a str> {
        let mut pending = vec![(0, index)];
        let mut value = None;
        while let Some((q, c)) = pending.pop() {
            if self.kind(q) == "UNION" {
                let branches = self.listed(q, "QUERIES")?;
                if branches.is_empty() {
                    return None;
                }
                pending.extend(branches.iter().map(|&branch| (branch, c)));
                continue;
            }
            let item = *self.listed(q, "PROJECTION")?.get(c)?;
            let text = self.nodes[item].1;
            if self.kind(item) == "CONSTANT" {
                let field = text.split_once("constant_value: ")?.1.rsplit_once(", constant_value_type: ")?.0;
                if value.replace(field).is_some_and(|previous| previous != field) {
                    return None;
                }
                continue;
            }
            let (name, ty, source) = column(text)?;
            let from = *self.ids.get(source)?;
            if self.children(self.section(q, "JOIN TREE")?) != [from] {
                return None;
            }
            let own = format!("{name} {ty}");
            let place = self.columns(from)?.iter().position(|&i| self.nodes[i].1 == own)?;
            pending.push((from, place));
        }
        value
    }

    /// What about a SELECT a query written around it would undo, of the tree the server builds as it parses it: a set
    /// operation's own ORDER BY and LIMIT are its last SELECT's. A LIMIT BY keeps rows of each group, and pages none.
    pub(crate) fn outer(&self) -> Option<Outer> {
        let has = |name: &str| self.section(0, name).is_some();
        match self.kind(0) {
            "QUERY" => Some(Outer { order: has("ORDER BY"), picks: has("ORDER BY") && has("LIMIT BY"), limit: has("LIMIT") || has("OFFSET"), ..Outer::default() }),
            "UNION" => Some(Outer::default()),
            _ => None,
        }
    }

    /// What each item of the SELECT's list is, of the tree the server builds as it parses it ([`items`]).
    pub(crate) fn items(&self) -> Option<Vec<Item>> {
        let mut query = 0;
        while self.kind(query) == "UNION" {
            query = *self.listed(query, "QUERIES")?.first()?;
        }
        if self.kind(query) != "QUERY" {
            return None;
        }
        let item = |i: usize| {
            let text = self.nodes[i].1;
            match self.kind(i) {
                "MATCHER" => Item::Star,
                _ if function(text).is_some_and(|(name, _)| name == "untuple") => Item::Star,
                "IDENTIFIER" => Item::Named,
                _ if text.split_once(", ").is_some_and(|(_, rest)| rest.starts_with("alias: ")) => Item::Named,
                _ => Item::Unnamed,
            }
        };
        Some(self.listed(query, "PROJECTION")?.iter().map(|&i| item(i)).collect())
    }
}

/// Which of a SELECT's columns hold values that depend on a parameter, from the server's tree of
/// the SELECT with each parameter written as one of the engine's stand-ins, whose placeholder's
/// type `types` gives by its number. The tree has each alias and each `WITH` written out where it
/// is used, each `*` as its columns, and each column of a subquery by the query it comes from, so
/// a column depends on a parameter where its expression holds one, or reads a column that does:
/// of a subquery, a set operation, an `ARRAY JOIN` or a table function. A row a `WITH FILL` adds
/// is of the parameters that bound it. A parameter that only keeps rows, in a `WHERE` or a join's
/// condition, is in no column. Every column may depend on one where the tree does not show the
/// stand-in of each placeholder in `written`, the ones the SELECT holds: the server folded it into
/// what it computed. `None` where the lines are no query's tree, and where an `INTERPOLATE`
/// computes with a parameter: it converts what it computes to its column's type, inside the SELECT.
pub fn flows(lines: &[&str], types: &[String], written: &[usize]) -> Option<Vec<Flow>> {
    Tree::read(lines, types)?.flows(written)
}

/// What each of a SELECT's columns is computed from, where it is one operand or is computed from
/// several with arithmetic operators alone: a sum, a difference, a product, a quotient, a
/// remainder, a negation, an absolute value. `None` of a column anything else computes, and of
/// every column where the lines are no one query's tree.
pub fn operands(lines: &[&str], types: &[String]) -> Vec<Option<Operands>> {
    Tree::read(lines, types).map(|tree| tree.operands()).unwrap_or_default()
}

/// The values each of a SELECT's columns is one of, where the column is a choice between values:
/// an `if`, a `multiIf` or a `CASE`, whose results may be such choices themselves. `None` of any
/// other column, of every column where the lines are no one query's tree, and of every column of
/// a query that adds rows of its own after it computes its columns, whose values are no result of
/// the choice: the rows its own WITH FILL adds, and those of its totals, rollup, cube or grouping
/// sets. A query it reads from may add rows, each of which the choice is computed for.
pub fn choices(lines: &[&str]) -> Vec<Option<Vec<Pick>>> {
    Tree::read(lines, &[]).map(|tree| tree.choices()).unwrap_or_default()
}

/// The names of what a statement reads rows from, as it writes them, from the tree the server
/// builds before it reads any name (`EXPLAIN QUERY TREE run_passes = 0`): each table a FROM or a
/// JOIN names, in every subquery and WITH query too, a view among them, and the name of each table
/// function, a parameterized view's among them; a WITH query's own name and another table
/// function's name name no table. `system.one`, the table of one row a query with no FROM reads,
/// is left out: every query reads its row.
pub fn tables(lines: &[&str]) -> Vec<String> {
    Tree::read(lines, &[]).map(|tree| tree.tables()).unwrap_or_default()
}

/// What a statement's tree, as the server resolves it (`EXPLAIN QUERY TREE`), has the server run
/// beside reading rows ([`reached`]).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Reached {
    /// Each function it calls but an aggregate or a window function, all of which are the
    /// server's own, with the text of the call's first argument where that is a string constant:
    /// the dictionary a `dictGet` reads, the table a `joinGet` does.
    pub calls: Vec<(String, Option<String>)>,
    /// Each table it reads, as the tree writes it: `database.table`, neither part quoted.
    pub tables: Vec<String>,
    /// The name of each table function it reads rows from.
    pub table_functions: Vec<String>,
    /// Whether it holds a scalar subquery the server left out, writing a call of `__getScalar` in
    /// its place, as it does for a large value unless asked with
    /// `enable_scalar_subquery_optimization = 0`: what that query runs is not here.
    pub hidden: bool,
}

/// What the tree the server resolves a statement to runs ([`Reached`]), its subqueries' and the
/// folded constants' included: a constant the server folded keeps what it computed it from under
/// it, a scalar subquery's query among them. `None` where the lines are no tree, or hold a name
/// the server did not resolve.
///
/// A name, an alias and a setting's text are the statement's, written as they are, a line break
/// in one included, so what one writes may read as a line or a field of the server's, and may
/// part a line of the server's in two. The server writes each field whole, so each call, table
/// and table function is read wherever a line holds its field, whatever the line begins with: what
/// a name writes only adds to what the statement runs.
pub fn reached(lines: &[&str]) -> Option<Reached> {
    let tree = Tree::read(lines, &[])?;
    let mut out = Reached::default();
    for i in 0..tree.nodes.len() {
        let line = server_fields(tree.nodes[i].1);
        let text = &*line;
        let kind = text.split_once(" id: ").map(|(kind, _)| kind);
        // The first argument of the call the line begins: the first node of its list, where it is
        // a string constant.
        let first = (kind == Some("FUNCTION")).then(|| tree.listed(i, "ARGUMENTS").and_then(|args| args.first().copied()).and_then(|arg| string_constant(tree.nodes[arg].1))).flatten();
        for (at, field) in text.match_indices("function_name: ") {
            let rest = &text[at + field.len()..];
            let (name, after) = rest.split_once(", ").unwrap_or((rest, ""));
            if text[..at].ends_with("table_") {
                if !out.table_functions.iter().any(|seen| seen == name) {
                    out.table_functions.push(name.to_string());
                }
                continue;
            }
            let kind = after.strip_prefix("function_type: ").map(|kind| kind.split(", ").next().unwrap_or_default());
            out.hidden |= name == "__getScalar";
            if !matches!(kind, Some("aggregate" | "window")) {
                out.calls.push((name.to_string(), first.clone()));
            }
        }
        // A table's name runs to the line's end, but for what modifies it, which the server writes
        // after it, opening with whether it reads it with FINAL ([`crate::does`] reads it both ways).
        for (at, field) in text.match_indices("table_name: ") {
            let name = &text[at + field.len()..];
            if name != "system.one" && !out.tables.iter().any(|seen| seen == name) {
                out.tables.push(name.to_string());
            }
        }
        // An argument a table function reads itself, as a format's or a database's name, which
        // the server leaves for it: a name anywhere else is one it did not resolve.
        if kind == Some("IDENTIFIER") {
            let parent = |j: usize| (0..j).rev().find(|&k| tree.nodes[k].0 + 2 == tree.nodes[j].0);
            let list = parent(i).filter(|&j| tree.kind(j) == "LIST");
            let arguments = list.and_then(parent).filter(|&j| tree.nodes[j].1 == "ARGUMENTS");
            if !arguments.and_then(parent).is_some_and(|j| tree.kind(j) == "TABLE_FUNCTION") {
                return None;
            }
        }
    }
    Some(out)
}

/// A line as far as what it holds may be a field of the server's: a constant's value, which the
/// server writes in quotes with every quote, backslash and line break in it escaped, left out.
fn server_fields(line: &str) -> std::borrow::Cow<'_, str> {
    let value = line.trim_start().starts_with("CONSTANT id: ").then(|| Some((line.find("constant_value: ")?, line.rfind(", constant_value_type: ")?))).flatten();
    match value {
        Some((start, end)) if start < end => format!("{}{}", &line[..start], &line[end..]).into(),
        _ => line.into(),
    }
}

/// The text a `CONSTANT` node of a `String` holds, where it holds no escape but a quote's: the
/// server writes a text between quotes, a quote in it after a backslash.
fn string_constant(text: &str) -> Option<String> {
    let (rest, ty) = text.strip_prefix("CONSTANT id: ")?.rsplit_once(", constant_value_type: ")?;
    let value = rest.split_once("constant_value: ")?.1.strip_prefix('\'')?.strip_suffix('\'')?;
    let unescaped = value.replace("\\'", "'");
    (ty == "String" && !unescaped.contains('\\')).then_some(unescaped)
}

/// Which of a SELECT's columns are each a conversion to a type the statement names, a `CAST` at
/// the top of what the column computes: the type such a column has is the statement's to say,
/// whatever value a parameter the server read as a constant has. `None` where the lines are no
/// query's tree.
pub fn conversions(lines: &[&str]) -> Option<Vec<bool>> {
    Tree::read(lines, &[])?.conversions()
}

/// Whether a `SETTINGS` clause of the statement turns the setting `name` on, to any value but 0, as
/// its tree writes them, a subquery's included. The tree writes a text a setting is given as it
/// is, so a clause may seem to set a setting it does not: one that seems to turn it on only adds a
/// refusal, and none is read as turning it off. `None` where the lines are no query's tree, which
/// may set it either way.
pub fn setting(lines: &[&str], name: &str) -> Option<bool> {
    Some(Tree::read(lines, &[])?.setting(name))
}

/// How many `SETTINGS` clauses the tree shows of the statement's own query, or of the queries of
/// its set operation, and not a subquery's. Where that clause sets `limit` or `offset`, the server
/// writes them as the query's own LIMIT and OFFSET and shows none of the clause, so this is held to
/// how many its parse has; a subquery's clause it keeps, and writes again at each place the
/// subquery is read. `None` where the lines are no query's tree.
pub fn clauses(lines: &[&str]) -> Option<usize> {
    Some(Tree::read(lines, &[])?.clauses())
}

/// What each item of a SELECT's list is, from the server's tree of the statement as it parses it,
/// before it reads any name (`EXPLAIN QUERY TREE run_passes = 0`): that tree keeps each alias on
/// its node, right after the node's id, keeps a `*` a matcher, and has a column read as it is be
/// the name it is written as. Of a set operation, its first query's: its columns are named by
/// that query. `None` where the lines are no such tree.
pub fn items(lines: &[&str]) -> Option<Vec<Item>> {
    Tree::read(lines, &[])?.items()
}

/// Where a node of a statement's parse stands, as far as what the server computes of it as it
/// checks the statement, before it reads any row: in a subquery that gives a value, which it runs
/// then, and in a lambda, which it computes then where the lambda's array is a constant; and among
/// the arguments of a SQL function, which the server computes wherever the function's body puts
/// them, as the catalog's reader says ([`parse`] never does).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Place {
    pub value: bool,
    pub lambda: bool,
    pub argument: bool,
}

impl Place {
    /// Where a node stands that stands in both places, as a view's query read in two.
    pub fn or(self, other: Place) -> Place {
        Place { value: self.value || other.value, lambda: self.lambda || other.lambda, argument: self.argument || other.argument }
    }
}

/// A call as a statement's parse writes it ([`parse`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Call {
    /// The function's name, as the statement writes it.
    pub name: String,
    /// Whether one of its arguments is written as `materialize(…)`, the statement's own and not
    /// the engine's stand-in for a parameter: a full column, which the server computes the call for
    /// only with the rows it reads.
    pub materialized: bool,
    pub place: Place,
    /// The functions whose arguments it stands among, the nearest first.
    pub within: Vec<String>,
    /// Each of its arguments that is a name alone, as the parse writes it.
    pub columns: Vec<String>,
}

/// What a statement's parse calls and reads, each with where it stands ([`parse`]).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct Parse {
    pub calls: Vec<Call>,
    /// Each name read as a table, as the parse writes it (`db.t` or `t`): a table of a FROM or a
    /// JOIN, and the set an `IN` reads.
    pub tables: Vec<(String, Place)>,
    /// Each table function's name, a parameterized view's among them.
    pub table_functions: Vec<(String, Place)>,
}

/// The sections a subquery stands under that is a table, whose rows the server reads only as the
/// statement runs.
const TABLE_SECTIONS: [&str; 4] = ["JOIN TREE", "TABLE EXPRESSION", "LEFT TABLE EXPRESSION", "RIGHT TABLE EXPRESSION"];

/// The functions whose second argument is a set the server builds only as the statement runs:
/// `IN (…)`, as `= ANY (…)` is parsed too, and its kin.
const SETS: [&str; 8] = ["in", "notIn", "nullIn", "notNullIn", "globalIn", "globalNotIn", "globalNullIn", "globalNotNullIn"];

/// The table functions whose argument is a query read as a table.
const QUERIED: [&str; 2] = ["view", "viewIfPermitted"];

/// What the parse of a statement (`EXPLAIN QUERY TREE run_passes = 0`), which the server builds
/// before it reads a name and runs nothing for, calls and reads, each with where it stands
/// ([`Place`]). `None` where the lines are no tree.
///
/// A subquery gives a value but where it is a table: of a FROM or a JOIN, of `view(…)`, the set of
/// an `IN`, or one of a set operation's queries. The query of `EXISTS` gives one, which the server
/// computes as a scalar subquery's. A WITH query read as a table (`WITH s AS (…)`) stands wherever a
/// name reads it: the server reads it in that place. A name a WITH clause gives a subquery
/// (`WITH (…) AS w`) gives its value.
pub(crate) fn parse(lines: &[&str]) -> Option<Parse> {
    let tree = Tree::read(lines, &[])?;
    let text = |i: usize| tree.nodes[i].1;
    let named = |i: usize, key: &str| text(i).split_once(key).map(|(_, name)| name.to_string());
    let called = |i: usize| function(text(i)).map(|(name, _)| name);
    // Whether the node at `i` is a set read as the statement runs: the second argument of an
    // `IN`, the query `view(…)` reads.
    let set = |i: usize| {
        let Some(list) = tree.parent(i).filter(|&p| tree.kind(p) == "LIST") else { return false };
        let Some(call) = tree.parent(list).filter(|&a| text(a) == "ARGUMENTS").and_then(|a| tree.parent(a)) else { return false };
        if tree.kind(call) == "TABLE_FUNCTION" {
            // Its name, without what the server writes of FINAL or SAMPLE after it.
            return named(call, ", table_function_name: ").is_some_and(|name| QUERIED.iter().any(|queried| name.split(", ").next().is_some_and(|name| queried.eq_ignore_ascii_case(name))));
        }
        match called(call) {
            Some(name) if SETS.contains(&name) => tree.children(list).get(1) == Some(&i),
            _ => false,
        }
    };
    let read = |q: usize| -> Read {
        let Some(parent) = tree.parent(q) else { return Read::Table };
        if TABLE_SECTIONS.contains(&text(parent)) || set(q) {
            return Read::Table;
        }
        match tree.parent(parent).filter(|_| tree.kind(parent) == "LIST").map(text) {
            Some("QUERIES") => Read::Table,
            // A WITH query read as a table, which the server writes with no alias before its name.
            Some("WITH") => match cte_name(text(q)) {
                Some(name) => Read::With(name.to_string()),
                None => Read::Value,
            },
            _ => Read::Value,
        }
    };
    // Each name read as a table, by its node: under a table's section, or as a set.
    let tables: Vec<usize> = (0..tree.nodes.len()).filter(|&j| tree.kind(j) == "IDENTIFIER" && (tree.parent(j).is_some_and(|p| TABLE_SECTIONS.contains(&text(p))) || set(j))).collect();
    let at = |i: usize| place(&tree, i, &mut Vec::new(), &read, &tables);
    // The engine's stand-in for a parameter, `materialize(defaultValueOfTypeName('T /*reylo k*/'))`,
    // whose value the type check also gives as a constant.
    let stand_in = |m: usize| {
        let argument = tree.listed(m, "ARGUMENTS").filter(|args| args.len() == 1).map(|args| args[0]);
        argument.is_some_and(|a| called(a) == Some("defaultValueOfTypeName") && (a + 1..tree.end(a)).any(|d| text(d).starts_with("CONSTANT id: ") && text(d).contains(" /*reylo ")))
    };
    let mut out = Parse::default();
    for i in 0..tree.nodes.len() {
        match tree.kind(i) {
            "FUNCTION" => {
                let args = tree.listed(i, "ARGUMENTS").unwrap_or_default();
                let materialized = args.iter().any(|&a| called(a) == Some("materialize") && !stand_in(a));
                let (place, within) = at(i);
                let columns: Vec<String> = args.iter().filter(|&&a| tree.kind(a) == "IDENTIFIER").filter_map(|&a| named(a, ", identifier: ")).collect();
                // Each name the line writes as a call's: a name of the statement's may write one too.
                for (from, key) in text(i).match_indices("function_name: ") {
                    let rest = &text(i)[from + key.len()..];
                    out.calls.push(Call { name: rest.split_once(", ").map_or(rest, |(name, _)| name).to_string(), materialized, place, within: within.clone(), columns: columns.clone() });
                }
            }
            "TABLE_FUNCTION" => out.table_functions.extend(named(i, ", table_function_name: ").map(|name| (name, at(i).0))),
            _ => {}
        }
    }
    // Whether the name at `j` reads a WITH query a query it stands in gives that name, which
    // shadows any table of the catalog's; a name in the WITH query itself reads the table.
    let with = |j: usize, name: &str| {
        std::iter::successors(tree.parent(j), |&k| tree.parent(k)).any(|q| tree.kind(q) == "QUERY" && defines(&tree, q, j, name, true))
    };
    for &j in &tables {
        if let Some(name) = named(j, ", identifier: ").filter(|name| name != "system.one" && !with(j, name)) {
            out.tables.push((name, at(j).0));
        }
    }
    Some(out)
}

/// How a query of a statement's parse is read ([`parse`]): as a table, as a value, or as the WITH
/// query of its name, which stands wherever a name reads it.
enum Read {
    Table,
    Value,
    With(String),
}

fn cte_name(text: &str) -> Option<&str> {
    text.split_once(", ")?.1.strip_prefix("is_subquery: 1, is_cte: 1, cte_name: ")
}

/// A name given by this query shadows an outer one, except in the definition itself.
/// Table and expression names are separate: a column alias does not hide a FROM source.
fn defines(tree: &Tree<'_>, query: usize, reader: usize, name: &str, table: bool) -> bool {
    let given = |&i: &usize| {
        if i <= reader && reader < tree.end(i) {
            return false;
        }
        let text = tree.nodes[i].1;
        if table {
            cte_name(text) == Some(name)
        } else {
            text.split_once(", ").is_some_and(|(_, rest)| rest.starts_with("alias: ")) && alias(text) == Some(name)
        }
    };
    tree.listed(query, "WITH").is_some_and(|items| items.iter().any(given))
        || (!table && tree.listed(query, "PROJECTION").is_some_and(|items| items.iter().any(given)))
}

/// The alias a node's line gives it, as the server writes one after the node's id: up to the
/// next of the server's fields.
fn alias(text: &str) -> Option<&str> {
    let rest = text.split_once(", alias: ")?.1;
    let field = |at: usize| rest[at + 2..].split_once(": ").is_some_and(|(key, _)| !key.is_empty() && key.bytes().all(|b| b.is_ascii_lowercase() || b == b'_'));
    Some(rest.match_indices(", ").map(|(at, _)| at).find(|&at| field(at)).map_or(rest, |at| &rest[..at]))
}

/// A lambda binds its parameters in an ARGUMENTS section. ClickHouse 25.11 writes them
/// as a list of identifiers, 26.8 as ARGUMENT nodes.
fn binds(tree: &Tree<'_>, lambda: usize, name: &str) -> bool {
    tree.children(lambda).iter().any(|&a| {
        tree.kind(a) == "ARGUMENTS" && (a + 1..tree.end(a)).any(|i| {
            let key = match tree.kind(i) {
                "ARGUMENT" => ", name: ",
                "IDENTIFIER" => ", identifier: ",
                _ => return false,
            };
            tree.nodes[i].1.split_once(key).is_some_and(|(_, n)| n == name)
        })
    })
}

/// Where the node at `i` of a parse stands ([`parse`]), through each query it stands in, with the
/// functions whose arguments it stands among, the nearest first; `tables` being the names read as
/// tables. A node a name stands for stands wherever the name is read too: a WITH query read as a
/// table there and only there, and an expression with an alias wherever the alias is, since the
/// server puts the expression in its place. Each alias's readers contribute once to the union,
/// even when a later alias reads the earlier one more than once.
fn place(tree: &Tree<'_>, i: usize, seen: &mut Vec<usize>, read: &dyn Fn(usize) -> Read, tables: &[usize]) -> (Place, Vec<String>) {
    let mut out = Place::default();
    let mut within: Vec<String> = Vec::new();
    // An alias belongs to its query, including nested queries. Where a WITH binding reaches
    // another UNION branch the server writes it in that branch's WITH as well.
    let readers = |k: usize, name: &str, cte: bool| -> Vec<usize> {
        let scope = std::iter::successors(tree.parent(k), |&p| tree.parent(p)).find(|&p| tree.kind(p) == "QUERY").unwrap_or(0);
        // Only follow a reference as far as its nearest binding.
        let bound = |j: usize| std::iter::successors(tree.parent(j), |&p| tree.parent(p)).take_while(|&p| p != scope).any(|p| match tree.kind(p) {
            "LAMBDA" => !tables.contains(&j) && !(p < k && k < tree.end(p)) && binds(tree, p, name),
            "QUERY" => defines(tree, p, j, name, cte),
            _ => false,
        });
        (scope..tree.end(scope))
            .filter(|&j| (j < k || j >= tree.end(k)) && tree.kind(j) == "IDENTIFIER")
            // A field reads an expression's value, but s.r is a column of the rows FROM s,
            // not a second, scalar use of the WITH query s.
            .filter(|&j| tree.nodes[j].1.split_once(", identifier: ").is_some_and(|(_, n)| n == name || (!cte && n.strip_prefix(name).is_some_and(|rest| rest.starts_with('.')))))
            .filter(|&j| !bound(j))
            .collect()
    };
    let mut at = Some(i);
    while let Some(k) = at {
        if k != i {
            match tree.kind(k) {
                "LAMBDA" => out.lambda = true,
                "FUNCTION" => within.extend(function(tree.nodes[k].1).map(|(name, _)| name.to_string())),
                "QUERY" | "UNION" => match read(k) {
                    Read::Table => {}
                    Read::Value => out.value = true,
                    Read::With(name) => {
                        if !seen.contains(&k) {
                            seen.push(k);
                            // As a table where a name reads it so; anywhere else, as a value.
                            for j in readers(k, &name, true) {
                                let (there, functions) = place(tree, j, seen, read, tables);
                                out = out.or(if tables.contains(&j) { there } else { Place { value: true, ..there } });
                                within.extend(functions);
                            }
                        }
                        return (out, within);
                    }
                },
                _ => {}
            }
        }
        // An expression's alias, but a table's, whose name reads its rows and not its node.
        let table = tree.parent(k).is_some_and(|p| TABLE_SECTIONS.contains(&tree.nodes[p].1));
        if let Some(name) = alias(tree.nodes[k].1).filter(|_| !table && !seen.contains(&k)) {
            seen.push(k);
            for j in readers(k, name, false) {
                let (there, functions) = place(tree, j, seen, read, tables);
                out = out.or(there);
                within.extend(functions);
            }
        }
        at = tree.parent(k);
    }
    (out, within)
}

/// The lines of one of the engine's stand-ins of a column as the server's tree writes them,
/// `depth` spaces in, its nodes numbered from `id`: of the placeholder numbered `k`, of the type `ty`.
#[cfg(test)]
pub(crate) fn stand_in(depth: usize, id: usize, ty: &str, k: usize) -> String {
    let d = " ".repeat(depth);
    let name = ty.replace('\'', "\\'");
    format!("{d}FUNCTION id: {id}, function_name: materialize, function_type: ordinary, result_type: {ty}\n{d}  ARGUMENTS\n{d}    LIST id: {}, nodes: 1\n{d}      FUNCTION id: {}, function_name: defaultValueOfTypeName, function_type: ordinary, result_type: {ty}\n{d}        ARGUMENTS\n{d}          LIST id: {}, nodes: 1\n{d}            CONSTANT id: {}, constant_value: '{name}{}', constant_value_type: String", id + 1, id + 2, id + 3, id + 4, mark(k))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The server's own trees, of ClickHouse 26.9, each of the statement named above it.
    const FLOWS: &[(&str, &str, &[&str], &[bool])] = &[
        // a subquery's column, read through a star: SELECT * FROM (SELECT 11 AS id, materialize(defaultValueOfTypeName('UInt64 /*reylo 0*/')) AS a)
        ("a subquery's column, read through a star", r#"QUERY id: 0
  PROJECTION COLUMNS
    id UInt8
    a UInt64
  PROJECTION
    LIST id: 1, nodes: 2
      COLUMN id: 2, column_name: id, result_type: UInt8, source_id: 3
      COLUMN id: 4, column_name: a, result_type: UInt64, source_id: 3
  JOIN TREE
    QUERY id: 3, alias: __table1, is_subquery: 1
      PROJECTION COLUMNS
        id UInt8
        a UInt64
      PROJECTION
        LIST id: 5, nodes: 2
          CONSTANT id: 6, constant_value: UInt64_11, constant_value_type: UInt8
          FUNCTION id: 7, function_name: materialize, function_type: ordinary, result_type: UInt64
            ARGUMENTS
              LIST id: 8, nodes: 1
                CONSTANT id: 9, constant_value: UInt64_0, constant_value_type: UInt64
                  EXPRESSION
                    FUNCTION id: 10, function_name: defaultValueOfTypeName, function_type: ordinary, result_type: UInt64
                      ARGUMENTS
                        LIST id: 11, nodes: 1
                          CONSTANT id: 12, constant_value: 'UInt64 /*reylo 0*/', constant_value_type: String
      JOIN TREE
        TABLE id: 13, alias: __table2, table_name: system.one"#, &["UInt64"], &[false, true]),
        // a WITH's name, and a name of what computes with it: WITH materialize(defaultValueOfTypeName('UInt64 /*reylo 0*/')) AS x SELECT 10, x, x + 1 AS y
        ("a WITH's name, and a name of what computes with it", r#"QUERY id: 0
  PROJECTION COLUMNS
    10 UInt8
    x UInt64
    y UInt64
  PROJECTION
    LIST id: 1, nodes: 3
      CONSTANT id: 2, constant_value: UInt64_10, constant_value_type: UInt8
      FUNCTION id: 3, function_name: materialize, function_type: ordinary, result_type: UInt64
        ARGUMENTS
          LIST id: 4, nodes: 1
            CONSTANT id: 5, constant_value: UInt64_0, constant_value_type: UInt64
              EXPRESSION
                FUNCTION id: 6, function_name: defaultValueOfTypeName, function_type: ordinary, result_type: UInt64
                  ARGUMENTS
                    LIST id: 7, nodes: 1
                      CONSTANT id: 8, constant_value: 'UInt64 /*reylo 0*/', constant_value_type: String
      FUNCTION id: 9, function_name: plus, function_type: ordinary, result_type: UInt64
        ARGUMENTS
          LIST id: 10, nodes: 2
            FUNCTION id: 3, function_name: materialize, function_type: ordinary, result_type: UInt64
              ARGUMENTS
                LIST id: 4, nodes: 1
                  CONSTANT id: 5, constant_value: UInt64_0, constant_value_type: UInt64
                    EXPRESSION
                      FUNCTION id: 6, function_name: defaultValueOfTypeName, function_type: ordinary, result_type: UInt64
                        ARGUMENTS
                          LIST id: 7, nodes: 1
                            CONSTANT id: 8, constant_value: 'UInt64 /*reylo 0*/', constant_value_type: String
            CONSTANT id: 11, constant_value: UInt64_1, constant_value_type: UInt8
  JOIN TREE
    TABLE id: 12, alias: __table1, table_name: _temporary_and_external_tables._tmp_967a4063-211d-4f17-84de-a4c490d71a34, temporary_table_name: table"#, &["UInt64"], &[false, true, true]),
        // a set operation's column, of any of its queries: SELECT id FROM src UNION ALL SELECT materialize(defaultValueOfTypeName('UInt64 /*reylo 0*/'))
        ("a set operation's column, of any of its queries", r#"UNION id: 0, union_mode: UNION_ALL
  QUERIES
    LIST id: 1, nodes: 2
      QUERY id: 2, alias: __table1
        PROJECTION COLUMNS
          id UInt8
        PROJECTION
          LIST id: 3, nodes: 1
            COLUMN id: 4, column_name: id, result_type: UInt8, source_id: 5
        JOIN TREE
          TABLE id: 5, alias: __table2, table_name: default.src
      QUERY id: 6, alias: __table3
        PROJECTION COLUMNS
          materialize(defaultValueOfTypeName('UInt64 /*reylo 0*/')) UInt64
        PROJECTION
          LIST id: 7, nodes: 1
            FUNCTION id: 8, function_name: materialize, function_type: ordinary, result_type: UInt64
              ARGUMENTS
                LIST id: 9, nodes: 1
                  CONSTANT id: 10, constant_value: UInt64_0, constant_value_type: UInt64
                    EXPRESSION
                      FUNCTION id: 11, function_name: defaultValueOfTypeName, function_type: ordinary, result_type: UInt64
                        ARGUMENTS
                          LIST id: 12, nodes: 1
                            CONSTANT id: 13, constant_value: 'UInt64 /*reylo 0*/', constant_value_type: String
        JOIN TREE
          TABLE id: 14, alias: __table4, table_name: _temporary_and_external_tables._tmp_378e95f3-7892-4b99-a3e5-d52e5c42eed5, temporary_table_name: table"#, &["UInt64"], &[true]),
        // a common table expression's column: WITH c AS (SELECT id, materialize(defaultValueOfTypeName('UInt64 /*reylo 0*/')) + 1 AS v FROM src) SELECT c.id, v FROM c
        ("a common table expression's column", r#"QUERY id: 0
  PROJECTION COLUMNS
    id UInt8
    v UInt64
  PROJECTION
    LIST id: 1, nodes: 2
      COLUMN id: 2, column_name: id, result_type: UInt8, source_id: 3
      COLUMN id: 4, column_name: v, result_type: UInt64, source_id: 3
  JOIN TREE
    QUERY id: 3, alias: __table1, is_subquery: 1, is_cte: 1, cte_name: c
      PROJECTION COLUMNS
        id UInt8
        v UInt64
      PROJECTION
        LIST id: 5, nodes: 2
          COLUMN id: 6, column_name: id, result_type: UInt8, source_id: 7
          FUNCTION id: 8, function_name: plus, function_type: ordinary, result_type: UInt64
            ARGUMENTS
              LIST id: 9, nodes: 2
                FUNCTION id: 10, function_name: materialize, function_type: ordinary, result_type: UInt64
                  ARGUMENTS
                    LIST id: 11, nodes: 1
                      CONSTANT id: 12, constant_value: UInt64_0, constant_value_type: UInt64
                        EXPRESSION
                          FUNCTION id: 13, function_name: defaultValueOfTypeName, function_type: ordinary, result_type: UInt64
                            ARGUMENTS
                              LIST id: 14, nodes: 1
                                CONSTANT id: 15, constant_value: 'UInt64 /*reylo 0*/', constant_value_type: String
                CONSTANT id: 16, constant_value: UInt64_1, constant_value_type: UInt8
      JOIN TREE
        TABLE id: 7, alias: __table2, table_name: default.src"#, &["UInt64"], &[false, true]),
        // an ARRAY JOIN's column, and no column of a join or of a condition: SELECT id, e, y FROM src ARRAY JOIN [materialize(defaultValueOfTypeName('UInt64 /*reylo 0*/'))] AS e JOIN o USING (id) WHERE id IN (SELECT materialize(defaultValueOfTypeName('UInt64 /*reylo 1*/')))
        ("an ARRAY JOIN's column, and no column of a join or of a condition", r#"QUERY id: 0
  PROJECTION COLUMNS
    id UInt8
    e UInt64
    y UInt64
  PROJECTION
    LIST id: 1, nodes: 3
      COLUMN id: 2, column_name: id, result_type: UInt8, source_id: 3
      COLUMN id: 4, column_name: __array_join_exp_1, result_type: UInt64, source_id: 5
      COLUMN id: 6, column_name: y, result_type: UInt64, source_id: 7
  JOIN TREE
    JOIN id: 8, strictness: ALL, kind: INNER
      LEFT TABLE EXPRESSION
        ARRAY_JOIN id: 5, is_left: 0
          TABLE EXPRESSION
            TABLE id: 3, alias: __table2, table_name: default.src
          JOIN EXPRESSIONS
            LIST id: 9, nodes: 1
              COLUMN id: 10, alias: __array_join_exp_1, column_name: __array_join_exp_1, result_type: UInt64, source_id: 5
                EXPRESSION
                  FUNCTION id: 11, function_name: array, function_type: ordinary, result_type: Array(UInt64)
                    ARGUMENTS
                      LIST id: 12, nodes: 1
                        FUNCTION id: 13, function_name: materialize, function_type: ordinary, result_type: UInt64
                          ARGUMENTS
                            LIST id: 14, nodes: 1
                              CONSTANT id: 15, constant_value: UInt64_0, constant_value_type: UInt64
                                EXPRESSION
                                  FUNCTION id: 16, function_name: defaultValueOfTypeName, function_type: ordinary, result_type: UInt64
                                    ARGUMENTS
                                      LIST id: 17, nodes: 1
                                        CONSTANT id: 18, constant_value: 'UInt64 /*reylo 0*/', constant_value_type: String
      RIGHT TABLE EXPRESSION
        TABLE id: 7, alias: __table3, table_name: default.o
      JOIN EXPRESSION
        LIST id: 19, nodes: 1
          COLUMN id: 20, column_name: id, result_type: UInt8, source_id: 8
            EXPRESSION
              LIST id: 21, nodes: 2
                COLUMN id: 22, column_name: id, result_type: UInt8, source_id: 3
                COLUMN id: 23, column_name: id, result_type: UInt8, source_id: 7
  WHERE
    FUNCTION id: 24, function_name: in, function_type: ordinary, result_type: UInt8
      ARGUMENTS
        LIST id: 25, nodes: 2
          COLUMN id: 2, column_name: id, result_type: UInt8, source_id: 3
          QUERY id: 26, is_subquery: 1
            PROJECTION COLUMNS
              materialize(defaultValueOfTypeName('UInt64 /*reylo 1*/')) UInt64
            PROJECTION
              LIST id: 27, nodes: 1
                FUNCTION id: 28, function_name: materialize, function_type: ordinary, result_type: UInt64
                  ARGUMENTS
                    LIST id: 29, nodes: 1
                      CONSTANT id: 30, constant_value: UInt64_0, constant_value_type: UInt64
                        EXPRESSION
                          FUNCTION id: 31, function_name: defaultValueOfTypeName, function_type: ordinary, result_type: UInt64
                            ARGUMENTS
                              LIST id: 32, nodes: 1
                                CONSTANT id: 33, constant_value: 'UInt64 /*reylo 1*/', constant_value_type: String
            JOIN TREE
              TABLE id: 34, alias: __table1, table_name: system.one"#, &["UInt64", "UInt64"], &[false, true, false]),
        // a parameter that only keeps rows is in no column: SELECT id, x FROM src WHERE x = materialize(defaultValueOfTypeName('UInt64 /*reylo 0*/')) ORDER BY id LIMIT 3
        ("a parameter that only keeps rows is in no column", r#"QUERY id: 0
  PROJECTION COLUMNS
    id UInt8
    x UInt64
  PROJECTION
    LIST id: 1, nodes: 2
      COLUMN id: 2, column_name: id, result_type: UInt8, source_id: 3
      COLUMN id: 4, column_name: x, result_type: UInt64, source_id: 3
  JOIN TREE
    TABLE id: 3, alias: __table1, table_name: default.src
  WHERE
    FUNCTION id: 5, function_name: equals, function_type: ordinary, result_type: UInt8
      ARGUMENTS
        LIST id: 6, nodes: 2
          COLUMN id: 4, column_name: x, result_type: UInt64, source_id: 3
          FUNCTION id: 7, function_name: materialize, function_type: ordinary, result_type: UInt64
            ARGUMENTS
              LIST id: 8, nodes: 1
                CONSTANT id: 9, constant_value: UInt64_0, constant_value_type: UInt64
                  EXPRESSION
                    FUNCTION id: 10, function_name: defaultValueOfTypeName, function_type: ordinary, result_type: UInt64
                      ARGUMENTS
                        LIST id: 11, nodes: 1
                          CONSTANT id: 12, constant_value: 'UInt64 /*reylo 0*/', constant_value_type: String
  ORDER BY
    LIST id: 13, nodes: 1
      SORT id: 14, sort_direction: ASCENDING, with_fill: 0
        EXPRESSION id
          COLUMN id: 2, column_name: id, result_type: UInt8, source_id: 3
  LIMIT
    CONSTANT id: 15, constant_value: UInt64_3, constant_value_type: UInt64"#, &["UInt64"], &[false, false]),
        // a scalar subquery that holds one: SELECT 1, (SELECT max(x) FROM src WHERE x = materialize(defaultValueOfTypeName('UInt64 /*reylo 0*/')))
        ("a scalar subquery that holds one", r#"QUERY id: 0
  PROJECTION COLUMNS
    1 UInt8
    _subquery_1 Nullable(UInt64)
  PROJECTION
    LIST id: 1, nodes: 2
      CONSTANT id: 2, constant_value: UInt64_1, constant_value_type: UInt8
      CONSTANT id: 3, constant_value: UInt64_0, constant_value_type: Nullable(UInt64)
        EXPRESSION
          QUERY id: 4, is_subquery: 1
            PROJECTION COLUMNS
              max(x) UInt64
            PROJECTION
              LIST id: 5, nodes: 1
                FUNCTION id: 6, function_name: max, function_type: aggregate, result_type: UInt64
                  ARGUMENTS
                    LIST id: 7, nodes: 1
                      COLUMN id: 8, column_name: x, result_type: UInt64, source_id: 9
            JOIN TREE
              TABLE id: 9, table_name: default.src
            WHERE
              FUNCTION id: 10, function_name: equals, function_type: ordinary, result_type: UInt8
                ARGUMENTS
                  LIST id: 11, nodes: 2
                    COLUMN id: 8, column_name: x, result_type: UInt64, source_id: 9
                    FUNCTION id: 12, function_name: materialize, function_type: ordinary, result_type: UInt64
                      ARGUMENTS
                        LIST id: 13, nodes: 1
                          CONSTANT id: 14, constant_value: UInt64_0, constant_value_type: UInt64
                            EXPRESSION
                              FUNCTION id: 15, function_name: defaultValueOfTypeName, function_type: ordinary, result_type: UInt64
                                ARGUMENTS
                                  LIST id: 16, nodes: 1
                                    CONSTANT id: 17, constant_value: 'UInt64 /*reylo 0*/', constant_value_type: String
  JOIN TREE
    TABLE id: 18, alias: __table1, table_name: _temporary_and_external_tables._tmp_0e6405ef-e816-460c-a677-0896b5f63c68, temporary_table_name: table"#, &["UInt64"], &[false, true]),
        // a constant of a parameter's type, and not the statement's own conversion: SELECT x IN (CAST(1, 'UInt64 /*reylo 0*/'), 2), x, CAST(x, 'UInt64'), position('abc' IN CAST('a', 'String /*reylo 1*/')) FROM src WHERE id = CAST(1, 'UInt8') LIMIT CAST(1, 'UInt64 /*reylo 2*/')
        ("a constant of a parameter's type, and not the statement's own conversion", r#"QUERY id: 0
  PROJECTION COLUMNS
    in(x, (CAST(1, 'UInt64 /*reylo 0*/'), 2)) UInt8
    x UInt64
    CAST(x, 'UInt64') UInt64
    position(CAST('a', 'String /*reylo 1*/'), 'abc') UInt64
  PROJECTION
    LIST id: 1, nodes: 4
      FUNCTION id: 2, function_name: in, function_type: ordinary, result_type: UInt8
        ARGUMENTS
          LIST id: 3, nodes: 2
            COLUMN id: 4, column_name: x, result_type: UInt64, source_id: 5
            CONSTANT id: 6, constant_value: Tuple_(UInt64_1, UInt64_2), constant_value_type: Tuple(UInt64, UInt8)
              EXPRESSION
                FUNCTION id: 7, function_name: tuple, function_type: ordinary, result_type: Tuple(UInt64, UInt8)
                  ARGUMENTS
                    LIST id: 8, nodes: 2
                      CONSTANT id: 9, constant_value: UInt64_1, constant_value_type: UInt64
                        EXPRESSION
                          FUNCTION id: 10, function_name: CAST, function_type: ordinary, result_type: UInt64
                            ARGUMENTS
                              LIST id: 11, nodes: 2
                                CONSTANT id: 12, constant_value: UInt64_1, constant_value_type: UInt8
                                CONSTANT id: 13, constant_value: 'UInt64 /*reylo 0*/', constant_value_type: String
                      CONSTANT id: 14, constant_value: UInt64_2, constant_value_type: UInt8
      COLUMN id: 4, column_name: x, result_type: UInt64, source_id: 5
      FUNCTION id: 15, function_name: CAST, function_type: ordinary, result_type: UInt64
        ARGUMENTS
          LIST id: 16, nodes: 2
            COLUMN id: 4, column_name: x, result_type: UInt64, source_id: 5
            CONSTANT id: 17, constant_value: 'UInt64', constant_value_type: String
      CONSTANT id: 18, constant_value: UInt64_0, constant_value_type: UInt64
        EXPRESSION
          FUNCTION id: 19, function_name: position, function_type: ordinary, result_type: UInt64
            ARGUMENTS
              LIST id: 20, nodes: 2
                CONSTANT id: 21, constant_value: 'a', constant_value_type: String
                  EXPRESSION
                    FUNCTION id: 22, function_name: CAST, function_type: ordinary, result_type: String
                      ARGUMENTS
                        LIST id: 23, nodes: 2
                          CONSTANT id: 24, constant_value: 'a', constant_value_type: String
                          CONSTANT id: 25, constant_value: 'String /*reylo 1*/', constant_value_type: String
                CONSTANT id: 26, constant_value: 'abc', constant_value_type: String
  JOIN TREE
    TABLE id: 5, alias: __table1, table_name: default.src
  WHERE
    FUNCTION id: 27, function_name: equals, function_type: ordinary, result_type: UInt8
      ARGUMENTS
        LIST id: 28, nodes: 2
          COLUMN id: 29, column_name: id, result_type: UInt8, source_id: 5
          CONSTANT id: 30, constant_value: UInt64_1, constant_value_type: UInt8
            EXPRESSION
              FUNCTION id: 31, function_name: CAST, function_type: ordinary, result_type: UInt8
                ARGUMENTS
                  LIST id: 32, nodes: 2
                    CONSTANT id: 33, constant_value: UInt64_1, constant_value_type: UInt8
                    CONSTANT id: 34, constant_value: 'UInt8', constant_value_type: String
  LIMIT
    CONSTANT id: 35, constant_value: UInt64_1, constant_value_type: UInt64
      EXPRESSION
        FUNCTION id: 36, function_name: CAST, function_type: ordinary, result_type: UInt64
          ARGUMENTS
            LIST id: 37, nodes: 2
              CONSTANT id: 38, constant_value: UInt64_1, constant_value_type: UInt8
              CONSTANT id: 39, constant_value: 'UInt64 /*reylo 2*/', constant_value_type: String"#, &["UInt64", "String", "UInt64"], &[true, false, false, true]),
        // a table function's rows are of its arguments: SELECT number, 1 FROM numbers(CAST(3, 'UInt64 /*reylo 0*/'))
        ("a table function's rows are of its arguments", r#"QUERY id: 0
  PROJECTION COLUMNS
    number UInt64
    1 UInt8
  PROJECTION
    LIST id: 1, nodes: 2
      COLUMN id: 2, column_name: number, result_type: UInt64, source_id: 3
      CONSTANT id: 4, constant_value: UInt64_1, constant_value_type: UInt8
  JOIN TREE
    TABLE_FUNCTION id: 3, alias: __table1, table_function_name: numbers
      ARGUMENTS
        LIST id: 5, nodes: 1
          CONSTANT id: 6, constant_value: UInt64_3, constant_value_type: UInt64
            EXPRESSION
              FUNCTION id: 7, function_name: CAST, function_type: ordinary, result_type: UInt64
                ARGUMENTS
                  LIST id: 8, nodes: 2
                    CONSTANT id: 9, constant_value: UInt64_3, constant_value_type: UInt8
                    CONSTANT id: 10, constant_value: 'UInt64 /*reylo 0*/', constant_value_type: String"#, &["UInt64"], &[true, false]),
        // a row a WITH FILL adds is of what bounds it: SELECT id, 1 FROM src ORDER BY id WITH FILL TO CAST(9, 'UInt8 /*reylo 0*/')
        ("a row a WITH FILL adds is of what bounds it", r#"QUERY id: 0
  PROJECTION COLUMNS
    id UInt8
    1 UInt8
  PROJECTION
    LIST id: 1, nodes: 2
      COLUMN id: 2, column_name: id, result_type: UInt8, source_id: 3
      CONSTANT id: 4, constant_value: UInt64_1, constant_value_type: UInt8
  JOIN TREE
    TABLE id: 3, alias: __table1, table_name: default.src
  ORDER BY
    LIST id: 5, nodes: 1
      SORT id: 6, sort_direction: ASCENDING, with_fill: 1
        EXPRESSION id
          COLUMN id: 2, column_name: id, result_type: UInt8, source_id: 3
        FILL TO
          CONSTANT id: 7, constant_value: UInt64_9, constant_value_type: UInt8
            EXPRESSION
              FUNCTION id: 8, function_name: CAST, function_type: ordinary, result_type: UInt8
                ARGUMENTS
                  LIST id: 9, nodes: 2
                    CONSTANT id: 10, constant_value: UInt64_9, constant_value_type: UInt8
                    CONSTANT id: 11, constant_value: 'UInt8 /*reylo 0*/', constant_value_type: String"#, &["UInt8"], &[true, true]),
    ];

    #[test]
    fn a_statement_reads_the_tables_its_froms_and_joins_name() {
        let tree = "QUERY id: 0
  PROJECTION
    LIST id: 1, nodes: 1
      QUERY id: 2, is_subquery: 1
        PROJECTION
          LIST id: 3, nodes: 1
            IDENTIFIER id: 4, identifier: total
        JOIN TREE
          IDENTIFIER id: 5, alias: o, identifier: shop.orders
  JOIN TREE
    JOIN id: 6, locality: UNSPECIFIED, strictness: ALL, kind: INNER
      LEFT TABLE EXPRESSION
        IDENTIFIER id: 7, alias: u, identifier: users
      RIGHT TABLE EXPRESSION
        TABLE_FUNCTION id: 8, table_function_name: numbers
          ARGUMENTS
            LIST id: 9, nodes: 1
              CONSTANT id: 10, constant_value: UInt64_3, constant_value_type: UInt8
      JOIN EXPRESSION
        IDENTIFIER id: 11, identifier: users.id";
        let lines: Vec<&str> = tree.lines().collect();
        assert_eq!(super::tables(&lines), ["shop.orders", "users", "numbers"]);
        // A name is the line's last field, a comma of its own and all.
        assert_eq!(super::tables(&["QUERY id: 0", "  PROJECTION", "    LIST id: 1, nodes: 1", "      IDENTIFIER id: 2, identifier: x", "  JOIN TREE", "    IDENTIFIER id: 3, alias: s, identifier: sales, archive"]), ["sales, archive"]);
        // A query with no FROM reads the one row of system.one.
        assert!(super::tables(&["QUERY id: 0", "  PROJECTION", "    LIST id: 1, nodes: 1", "      CONSTANT id: 2, constant_value: UInt64_1, constant_value_type: UInt8", "  JOIN TREE", "    IDENTIFIER id: 3, identifier: system.one"]).is_empty());
    }

    #[test]
    fn a_column_is_a_conversion_where_a_cast_stands_at_its_top() {
        let read = |tree: &str| conversions(&tree.lines().collect::<Vec<_>>());
        let query = |items: &str, count: usize| format!("QUERY id: 0\n  PROJECTION COLUMNS{}\n  PROJECTION\n    LIST id: 1, nodes: {count}\n{items}\n  JOIN TREE\n    TABLE id: 3, table_name: app.t", (0..count).map(|i| format!("\n    c{i} UInt8")).collect::<String>());
        // A CAST, one the server folded a constant from, and what is neither: a function that computes, and a table's column.
        let to = |depth: usize, id: usize| format!("\n{0}ARGUMENTS\n{0}  LIST id: {id}, nodes: 2\n{0}    COLUMN id: {1}, column_name: c4, result_type: UInt64, source_id: 3\n{0}    CONSTANT id: {2}, constant_value: 'UInt8', constant_value_type: String", " ".repeat(depth), id + 1, id + 2);
        let items = format!(
            "      FUNCTION id: 4, function_name: _CAST, function_type: ordinary, result_type: UInt8{}\n      CONSTANT id: 5, constant_value: UInt64_1, constant_value_type: UInt8\n        EXPRESSION\n          FUNCTION id: 6, function_name: CAST, function_type: ordinary, result_type: UInt8{}\n      FUNCTION id: 7, function_name: tupleElement, function_type: ordinary, result_type: UInt8\n      CONSTANT id: 8, constant_value: UInt64_1, constant_value_type: UInt8\n        EXPRESSION\n          FUNCTION id: 9, function_name: tupleElement, function_type: ordinary, result_type: UInt8\n      COLUMN id: 10, column_name: c4, result_type: UInt8, source_id: 3",
            to(8, 20),
            to(12, 30)
        );
        let items = items.as_str();
        assert_eq!(read(&query(items, 5)), Some(vec![true, true, false, false, false]));
        // A CAST to a type the statement computes names no one type: the constant it converts to was folded from something.
        let computed = query(items, 5).replacen("constant_value: 'UInt8', constant_value_type: String", "constant_value: 'UInt8', constant_value_type: String\n              EXPRESSION\n                FUNCTION id: 40, function_name: if, function_type: ordinary, result_type: String", 1);
        assert_eq!(read(&computed), Some(vec![false, true, false, false, false]));
        // A subquery's column is what the subquery's is, and a set operation's what each of its queries' is.
        let (_, starred, ..) = FLOWS[0];
        assert_eq!(read(starred), Some(vec![false, false]));
        let cast = |depth: usize| format!("{0}ARGUMENTS\n{0}  LIST id: 50, nodes: 2\n{0}    CONSTANT id: 51, constant_value: UInt64_1, constant_value_type: UInt8\n{0}    CONSTANT id: 52, constant_value: 'UInt8', constant_value_type: String", " ".repeat(depth));
        let through = format!("QUERY id: 0\n  PROJECTION COLUMNS\n    v UInt8\n  PROJECTION\n    LIST id: 1, nodes: 1\n      COLUMN id: 2, column_name: v, result_type: UInt8, source_id: 3\n  JOIN TREE\n    QUERY id: 3, is_subquery: 1\n      PROJECTION COLUMNS\n        v UInt8\n      PROJECTION\n        LIST id: 4, nodes: 1\n          FUNCTION id: 5, function_name: CAST, function_type: ordinary, result_type: UInt8\n{}", cast(12));
        let through = through.as_str();
        assert_eq!(read(through), Some(vec![true]));
        let union = format!("UNION id: 0, union_mode: UNION_ALL\n  QUERIES\n    LIST id: 1, nodes: 2\n      QUERY id: 2\n        PROJECTION COLUMNS\n          v UInt8\n        PROJECTION\n          LIST id: 3, nodes: 1\n            FUNCTION id: 4, function_name: CAST, function_type: ordinary, result_type: UInt8\n{0}\n      QUERY id: 5\n        PROJECTION COLUMNS\n          v UInt8\n        PROJECTION\n          LIST id: 6, nodes: 1\n            FUNCTION id: 7, function_name: plus, function_type: ordinary, result_type: UInt8\n{0}", cast(14));
        assert_eq!(read(&union), Some(vec![false]));
        assert_eq!(read(&union.replace("function_name: plus", "function_name: _CAST")), Some(vec![true]));
        assert_eq!(read("Expression"), None);
    }

    /// The types of a statement's placeholders, by their numbers.
    fn typed(types: &[&str]) -> Vec<String> {
        types.iter().map(|ty| ty.to_string()).collect()
    }

    /// Whether each column depends on a parameter, of a SELECT that holds each placeholder of `types`.
    fn depends(lines: &[&str], types: &[&str]) -> Option<Vec<bool>> {
        flows(lines, &typed(types), &(0..types.len()).collect::<Vec<_>>()).map(|flows| flows.iter().map(Flow::depends).collect())
    }

    #[test]
    fn a_column_s_parameters_are_told_by_the_stand_ins_the_engine_numbered() {
        let read = |tree: &str, types: &[&str]| flows(&tree.lines().collect::<Vec<_>>(), &typed(types), &(0..types.len()).collect::<Vec<_>>()).unwrap();
        let flow = |of: &[&str], unknown: bool| Flow { of: of.iter().map(|ty| ty.to_string()).collect(), unknown };
        // Each stand-in a column's values come from, by its placeholder's type, through a subquery and a name.
        let (_, starred, ..) = FLOWS[0];
        assert_eq!(read(starred, &["UInt64"]), [flow(&[], false), flow(&["UInt64"], false)]);
        let (_, named, ..) = FLOWS[1];
        assert_eq!(read(named, &["UInt64"])[2], flow(&["UInt64"], false));
        // A table function's rows are of its arguments in a way no type says, and so is a row a WITH FILL adds.
        let (_, numbers, ..) = FLOWS[8];
        assert_eq!(read(numbers, &["UInt64"]), [flow(&[], true), flow(&[], false)]);
        let (_, filled, ..) = FLOWS[9];
        assert!(read(filled, &["UInt8"]).iter().all(|flow| flow.unknown));
        // A stand-in the tree does not show was folded into what the server computed: any column may hold it.
        let (_, kept, ..) = FLOWS[5];
        let lines: Vec<&str> = kept.lines().collect();
        assert_eq!(flows(&lines, &typed(&["UInt64", "UInt8"]), &[0]).unwrap(), [flow(&[], false), flow(&[], false)]);
        assert!(flows(&lines, &typed(&["UInt64", "UInt8"]), &[0, 1]).unwrap().iter().all(|flow| flow.unknown));
        // A user's own materialize and CAST are no stand-ins, and neither is a marker past the placeholders.
        let own = starred.replace("'UInt64 /*reylo 0*/'", "'UInt64'");
        assert_eq!(flows(&own.lines().collect::<Vec<_>>(), &typed(&["UInt64"]), &[]).unwrap(), [flow(&[], false), flow(&[], false)]);
        assert_eq!(read(starred, &[]), [flow(&[], false), flow(&[], false)]);
    }

    #[test]
    fn a_column_is_a_choice_of_values_where_an_if_or_a_case_gives_it() {
        let query = |item: &str| format!("QUERY id: 0\n  PROJECTION COLUMNS\n    c0 String\n  PROJECTION\n    LIST id: 1, nodes: 1\n{item}\n  JOIN TREE\n    TABLE id: 3, table_name: app.t");
        let read = |item: &str| choices(&query(item).lines().collect::<Vec<_>>());
        // A node of a function's arguments, as far in as `depth` functions are.
        let node = |depth: usize, text: &str| format!("{:1$}{text}", "", 6 + 6 * depth);
        let text = |id: usize, value: &str| node(1, &format!("CONSTANT id: {id}, constant_value: '{value}', constant_value_type: String"));
        let condition = |id: usize| node(1, &format!("FUNCTION id: {id}, function_name: materialize, function_type: ordinary, result_type: Bool"));
        let chosen = |name: &str, arguments: &[String]| format!("      FUNCTION id: 2, function_name: {name}, function_type: ordinary, result_type: String\n        ARGUMENTS\n          LIST id: 4, nodes: {}\n{}", arguments.len(), arguments.join("\n"));
        let texts = |values: &[&str]| Some(values.iter().map(|value| Pick::Text(value.to_string())).collect::<Vec<_>>());
        assert_eq!(read(&chosen("if", &[condition(5), text(6, "paid"), text(7, "new")])), [texts(&["paid", "new"])]);
        assert_eq!(read(&chosen("multiIf", &[condition(5), text(6, "a"), condition(8), text(7, "b"), text(9, "c")])), [texts(&["a", "b", "c"])]);
        // A CASE that compares a value gives the result after each value it compares with, and its last.
        let compared = node(1, "CONSTANT id: 10, constant_value: UInt64_1, constant_value_type: UInt8");
        assert_eq!(read(&chosen("caseWithExpression", &[condition(5), compared.clone(), text(6, "a"), compared.replace("id: 10", "id: 11"), text(7, "b"), text(9, "c")])), [texts(&["a", "b", "c"])]);
        // A result may be a choice itself, a NULL, or any value of a type: a column's, a function's, a constant's that is computed or holds an escape.
        let inner = format!("{}\n{}\n{}\n{}\n{}\n{}", node(1, "FUNCTION id: 20, function_name: if, function_type: ordinary, result_type: Nullable(String)"), node(1, "  ARGUMENTS"), node(1, "    LIST id: 21, nodes: 3"), condition(22).replacen("", "      ", 1), text(23, "late").replacen("", "      ", 1), node(2, "CONSTANT id: 24, constant_value: NULL, constant_value_type: Nullable(Nothing)"));
        let column = node(1, "COLUMN id: 30, column_name: status, result_type: Enum8('new' = 1), source_id: 3");
        assert_eq!(read(&chosen("multiIf", &[condition(5), inner, condition(8), column, text(9, "it\\\\'s")])), [Some(vec![Pick::Text("late".into()), Pick::Null, Pick::Typed("Enum8('new' = 1)".into()), Pick::Typed("String".into())])]);
        let lowered = node(1, "FUNCTION id: 40, function_name: lower, function_type: ordinary, result_type: String");
        assert_eq!(read(&chosen("if", &[condition(5), text(6, "paid"), lowered])), [Some(vec![Pick::Text("paid".into()), Pick::Typed("String".into())])]);
        // Another function is no choice, and neither is what is no query's tree.
        assert_eq!(read(&chosen("concat", &[text(6, "paid"), text(7, "new")])), [None]);
        assert!(choices(&["Expression"]).is_empty());
        // A query that adds rows of its own gives values that are no result of the choice: a filled row's is the empty text.
        let labels = chosen("if", &[condition(5), text(6, "paid"), text(7, "new")]);
        for (from, to) in [("QUERY id: 0\n", "QUERY id: 0, is_group_by_with_totals: 1\n"), ("QUERY id: 0\n", "QUERY id: 0, group_by_type: rollup\n"), ("  JOIN TREE", "  ORDER BY\n    LIST id: 50, nodes: 1\n      SORT id: 51, sort_direction: ASCENDING, with_fill: 1\n        EXPRESSION\n          COLUMN id: 52, column_name: number, result_type: UInt64, source_id: 3\n  JOIN TREE")] {
            assert_eq!(choices(&query(&labels).replacen(from, to, 1).lines().collect::<Vec<_>>()), [None], "{to}");
        }
        // A query it reads from may add rows: the choice is computed for each of them.
        let source = "  JOIN TREE\n    QUERY id: 3, alias: __table1, is_subquery: 1\n      PROJECTION COLUMNS\n        number UInt64\n      PROJECTION\n        LIST id: 60, nodes: 1\n          COLUMN id: 61, column_name: number, result_type: UInt64, source_id: 62\n      JOIN TREE\n        TABLE id: 62, table_name: app.t\n      ORDER BY\n        LIST id: 63, nodes: 1\n          SORT id: 64, sort_direction: ASCENDING, with_fill: 1\n            EXPRESSION\n              COLUMN id: 61, column_name: number, result_type: UInt64, source_id: 62";
        assert_eq!(choices(&query(&labels).replacen("  JOIN TREE\n    TABLE id: 3, table_name: app.t", source, 1).lines().collect::<Vec<_>>()), [texts(&["paid", "new"])]);
    }

    #[test]
    fn a_column_s_operands_are_what_arithmetic_alone_computes_it_from() {
        let query = |ty: &str, item: &str| format!("QUERY id: 0\n  PROJECTION COLUMNS\n    c0 {ty}\n  PROJECTION\n    LIST id: 1, nodes: 1\n{item}\n  JOIN TREE\n    TABLE id: 3, table_name: app.t");
        let types = typed(&["UInt8", "UInt64"]);
        let read = |ty: &str, item: &str| operands(&query(ty, item).lines().collect::<Vec<_>>(), &types);
        let of = |parameters: &[&str], others: &[&str]| Some(Operands { parameters: parameters.iter().map(|ty| ty.to_string()).collect(), others: others.iter().map(|ty| ty.to_string()).collect() });
        // A parameter, a column and a constant are each an operand, by its type.
        let column = "COLUMN id: 11, column_name: n, result_type: UInt32, source_id: 3";
        let constant = "CONSTANT id: 12, constant_value: UInt64_3, constant_value_type: UInt8";
        assert_eq!(read("UInt8", &stand_in(6, 10, "UInt8", 0)), [of(&["UInt8"], &[])]);
        assert_eq!(read("UInt32", &format!("      {column}")), [of(&[], &["UInt32"])]);
        // A user's own materialize is no parameter.
        assert_eq!(read("UInt8", &stand_in(6, 10, "UInt8", 0).replace(" /*reylo 0*/", "")), [None]);
        // An operator's operands are those of its arguments, an operator's among them included.
        let operator = |name: &str, arguments: &[String]| format!("      FUNCTION id: 2, function_name: {name}, function_type: ordinary, result_type: UInt64\n        ARGUMENTS\n          LIST id: 4, nodes: {}\n{}", arguments.len(), arguments.join("\n"));
        let inner = format!("            FUNCTION id: 20, function_name: multiply, function_type: ordinary, result_type: UInt16\n              ARGUMENTS\n                LIST id: 21, nodes: 2\n{}\n                  {constant}", stand_in(18, 60, "UInt8", 0));
        assert_eq!(read("UInt64", &operator("plus", &[format!("            {column}"), inner.clone()])), [of(&["UInt8"], &["UInt32", "UInt8"])]);
        // A parameter written as a constant is its conversion to its type, the type's name marked.
        let converted = "            FUNCTION id: 30, function_name: CAST, function_type: ordinary, result_type: UInt64\n              ARGUMENTS\n                LIST id: 31, nodes: 2\n                  CONSTANT id: 32, constant_value: UInt64_1, constant_value_type: UInt8\n                  CONSTANT id: 33, constant_value: 'UInt64 /*reylo 1*/', constant_value_type: String";
        assert_eq!(read("UInt64", &operator("minus", &[format!("            {column}"), converted.to_string()])), [of(&["UInt64"], &["UInt32"])]);
        // Any other function computes what is no arithmetic on its arguments: a choice, a hash, a conversion.
        for name in ["if", "cityHash64", "toUInt64", "length"] {
            assert_eq!(read("UInt64", &operator(name, &[format!("            {column}"), inner.clone()])), [None], "{name}");
        }
        assert_eq!(read("UInt64", &operator("plus", &[format!("            {column}"), converted.replace("CAST", "toUInt64")])), [None]);
        // A constant the server computed with arithmetic stands for what it was computed from, and any other is an operand by its own type.
        let folded = |name: &str| format!("            CONSTANT id: 40, constant_value: UInt64_3, constant_value_type: UInt16\n              EXPRESSION\n                FUNCTION id: 41, function_name: {name}, function_type: ordinary, result_type: UInt16\n                  ARGUMENTS\n                    LIST id: 42, nodes: 2\n                      CONSTANT id: 43, constant_value: UInt64_1, constant_value_type: UInt8\n                      CONSTANT id: 44, constant_value: UInt64_2, constant_value_type: UInt8");
        assert_eq!(read("UInt64", &operator("plus", &[stand_in(12, 50, "UInt8", 0), folded("plus")])), [of(&["UInt8"], &["UInt8", "UInt8"])]);
        assert_eq!(read("UInt64", &operator("plus", &[stand_in(12, 50, "UInt8", 0), folded("bitOr")])), [of(&["UInt8"], &["UInt16"])]);
        assert!(operands(&["Expression"], &[]).is_empty());
    }

    #[test]
    fn a_column_depends_on_a_parameter_where_the_tree_says_its_values_come_from_one() {
        for (what, tree, types, expected) in FLOWS {
            let lines: Vec<&str> = tree.lines().collect();
            assert_eq!(depends(&lines, types).as_deref(), Some(*expected), "{what}");
        }
        // What is no query's tree says nothing, and neither does one a line of which stands where no node can.
        assert_eq!(depends(&[], &[]), None);
        assert_eq!(depends(&["Expression"], &[]), None);
        let (_, tree, ..) = FLOWS[0];
        let parted = tree.replacen("alias: __table1", "alias: a\nb", 1);
        assert_eq!(depends(&parted.lines().collect::<Vec<_>>(), &["UInt64"]), None);
        // A list with a node more than it counts is one a name forged, and so is a query's second list of columns.
        let forged = tree.replacen("      COLUMN id: 2, column_name: id, result_type: UInt8, source_id: 3", "      COLUMN id: 2, column_name: id, result_type: UInt8, source_id: 3\n      CONSTANT id: 98, constant_value: UInt64_1, constant_value_type: UInt8", 1);
        assert_ne!(forged, tree);
        assert_eq!(depends(&forged.lines().collect::<Vec<_>>(), &["UInt64"]), None);
        let twice = tree.replacen("  PROJECTION\n", "  PROJECTION COLUMNS\n    id UInt8\n  PROJECTION\n", 1);
        assert_eq!(depends(&twice.lines().collect::<Vec<_>>(), &["UInt64"]), None);
        // An INTERPOLATE that computes with a parameter converts it inside the SELECT, which no column's type shows.
        let filled = "QUERY id: 0\n  PROJECTION COLUMNS\n    a UInt8\n  PROJECTION\n    LIST id: 1, nodes: 1\n      COLUMN id: 2, column_name: a, result_type: UInt8, source_id: 3\n  JOIN TREE\n    TABLE id: 3, table_name: app.t\n  INTERPOLATE\n    LIST id: 4, nodes: 1\n      INTERPOLATE id: 5\n        EXPRESSION\n          COLUMN id: 2, column_name: a, result_type: UInt8, source_id: 3\n        INTERPOLATE_EXPRESSION\n";
        let filled = format!("{filled}{}", stand_in(10, 6, "UInt64", 0));
        assert_eq!(depends(&filled.lines().collect::<Vec<_>>(), &["UInt64"]), None);
        assert_eq!(depends(&filled.lines().collect::<Vec<_>>(), &[]), Some(vec![false]));
        // A source the tree does not show, or one of a kind the engine does not know, may be a parameter's.
        let unknown = "QUERY id: 0\n  PROJECTION COLUMNS\n    a UInt8\n    b UInt8\n  PROJECTION\n    LIST id: 1, nodes: 2\n      COLUMN id: 2, column_name: a, result_type: UInt8, source_id: 9\n      COLUMN id: 4, column_name: b, result_type: UInt8, source_id: 3\n  JOIN TREE\n    TABLE id: 3, table_name: app.t";
        assert_eq!(depends(&unknown.lines().collect::<Vec<_>>(), &[]), Some(vec![true, false]));
        let other = unknown.replace("TABLE id: 3, table_name: app.t", "SOMETHING id: 3");
        assert_eq!(depends(&other.lines().collect::<Vec<_>>(), &[]), Some(vec![true, true]));
    }

    #[test]
    fn a_node_s_lines_parent_and_children_are_those_its_indentation_says() {
        // Shapes drawn from a fixed seed, each line at most a level under the one before it, as
        // `Tree::read` holds them.
        let mut seed: u64 = 7;
        let mut draw = |bound: usize| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) as usize % bound
        };
        for _ in 0..1000 {
            let mut depths = vec![0];
            for _ in 0..draw(60) {
                let last = depths[depths.len() - 1];
                depths.push(2 + 2 * draw(last / 2 + 1));
            }
            let lines: Vec<String> = depths.iter().enumerate().map(|(i, &depth)| format!("{:depth$}LIST id: {i}", "")).collect();
            let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
            let tree = Tree::of(&lines, &[]);
            let count = depths.len();
            for i in 0..count {
                let end = (i + 1..count).find(|&j| depths[j] <= depths[i]).unwrap_or(count);
                assert_eq!(tree.end(i), end);
                assert_eq!(tree.children(i), (i + 1..end).filter(|&j| depths[j] == depths[i] + 2).collect::<Vec<_>>());
                assert_eq!(tree.parent(i), (0..i).rev().find(|&k| depths[k] + 2 == depths[i]));
            }
        }
    }

    #[test]
    fn a_tree_read_with_its_placeholders_types_answers_the_rest_as_one_read_without() {
        // A write's SELECT is read once, with the types, for every question of it: those no
        // placeholder's type decides, a choice of texts, a conversion and a SETTINGS clause.
        let chosen = format!("QUERY id: 0\n  PROJECTION COLUMNS\n    c0 String\n  PROJECTION\n    LIST id: 1, nodes: 1\n      FUNCTION id: 2, function_name: if, function_type: ordinary, result_type: String\n        ARGUMENTS\n          LIST id: 3, nodes: 3\n{}\n            CONSTANT id: 20, constant_value: 'paid', constant_value_type: String\n            CONSTANT id: 21, constant_value: 'new', constant_value_type: String\n  JOIN TREE\n    TABLE id: 30, table_name: app.t\n  SETTINGS max_threads=1 cast_keep_nullable=1", stand_in(12, 10, "UInt8", 0));
        let (_, converted, ..) = FLOWS[7];
        for (tree, types) in [(chosen.as_str(), &["UInt8"][..]), (converted, &["UInt64", "String", "UInt64"][..])] {
            let lines: Vec<&str> = tree.lines().collect();
            let types = typed(types);
            let (with, without) = (Tree::read(&lines, &types).unwrap(), Tree::read(&lines, &[]).unwrap());
            let answers = |tree: &Tree| (tree.conversions(), tree.choices(), tree.clauses(), tree.setting("cast_keep_nullable"));
            assert_eq!(answers(&with), answers(&without), "{tree}");
        }
    }

    #[test]
    fn a_result_that_is_more_than_rows_or_written_otherwise_is_refused() {
        assert_eq!(unread(&["QUERY id: 0", "  PROJECTION COLUMNS", "    a UInt8"]), None);
        assert!(unread(&["QUERY id: 0, is_group_by_with_totals: 1", "  PROJECTION COLUMNS"]).unwrap().starts_with("WITH TOTALS returns its totals beside the rows"));
        assert!(unread(&["QUERY id: 0", "  SETTINGS max_threads=1 extremes=1"]).unwrap().contains("turns on extremes"));
        assert!(unread(&["QUERY id: 0", "  SETTINGS output_format_binary_encode_types_in_binary_format=1"]).unwrap().contains("output_format_binary_encode_types_in_binary_format"));
        // A setting that is off, another setting, and a subquery's own say nothing.
        assert_eq!(unread(&["QUERY id: 0", "  SETTINGS extremes=0 max_threads=1"]), None);
        assert_eq!(unread(&["QUERY id: 0", "  JOIN TREE", "    QUERY id: 3, is_subquery: 1", "      SETTINGS extremes=1"]), None);
    }

    fn read(tree: &str) -> Rows {
        let lines: Vec<&str> = tree.lines().collect();
        rows(&lines)
    }

    const AGGREGATE: &str = "QUERY id: 0\n  PROJECTION COLUMNS\n    n UInt64\n  PROJECTION\n    LIST id: 1, nodes: 1\n      FUNCTION id: 2, function_name: count, function_type: aggregate, result_type: UInt64\n  JOIN TREE\n    TABLE id: 3, alias: __table1, table_name: app.users";

    #[test]
    fn an_aggregate_with_no_group_by_is_one_row() {
        assert_eq!(read(AGGREGATE), Rows { at_most_one: true, one: true, aggregate: true, ..Rows::default() });
        let limited = format!("{AGGREGATE}\n  LIMIT\n    CONSTANT id: 4, constant_value: UInt64_10, constant_value_type: UInt64");
        assert_eq!(read(&limited), Rows { at_most_one: true, one: true, aggregate: true, ..Rows::default() });
        let one = format!("{AGGREGATE}\n  LIMIT\n    CONSTANT id: 4, constant_value: UInt64_1, constant_value_type: UInt64");
        assert_eq!(read(&one), Rows { at_most_one: true, one: true, aggregate: true, ..Rows::default() });
        // An aggregate a value only the run knows can fold away makes no row: a choice's result or a
        // condition past its first, an argument of `and`, one past the first of `coalesce`, and one
        // the server already folded into a constant. Under an operator that keeps every argument, or
        // as a choice's first condition, it does, and so it does where the call holds nothing but
        // aggregates and constants the statement writes, which fold as it is checked.
        let parameter = |k: usize| {
            let id = 100 + 10 * k;
            format!("            FUNCTION id: {id}, function_name: materialize, function_type: ordinary, result_type: UInt8\n              ARGUMENTS\n                LIST id: {}, nodes: 1\n                  CONSTANT id: {}, constant_value: UInt64_0, constant_value_type: UInt8\n                    EXPRESSION\n                      FUNCTION id: {}, function_name: defaultValueOfTypeName, function_type: ordinary, result_type: UInt8\n                        ARGUMENTS\n                          LIST id: {}, nodes: 1\n                            CONSTANT id: {}, constant_value: \\'UInt8 /*reylo {k}*/\\', constant_value_type: String", id + 1, id + 2, id + 3, id + 4, id + 5)
        };
        let written = |k: usize| format!("            CONSTANT id: {}, constant_value: UInt64_1, constant_value_type: UInt8", 20 + k);
        let around_with = |call: &str, places: usize, at: usize, value: &dyn Fn(usize) -> String| {
            let arguments: Vec<String> = (0..places).map(|k| if k == at { "            FUNCTION id: 9, function_name: count, function_type: aggregate, result_type: UInt64".to_string() } else { value(k) }).collect();
            let item = format!("      FUNCTION id: 2, function_name: {call}, function_type: ordinary, result_type: UInt64\n        ARGUMENTS\n          LIST id: 8, nodes: {places}\n{}", arguments.join("\n"));
            AGGREGATE.replace("      FUNCTION id: 2, function_name: count, function_type: aggregate, result_type: UInt64", &item)
        };
        let around = |call: &str, places: usize, at: usize| around_with(call, places, at, &parameter);
        for (call, places, at, makes_the_row) in [("multiIf", 3, 1, false), ("multiIf", 3, 0, true), ("multiIf", 5, 2, false), ("caseWithExpression", 4, 1, false), ("caseWithExpression", 4, 0, true), ("if", 3, 2, false), ("and", 2, 1, false), ("coalesce", 2, 1, false), ("coalesce", 2, 0, true), ("plus", 2, 1, true)] {
            assert_eq!(read(&around(call, places, at)).aggregate, makes_the_row, "{call} at {at}");
        }
        for (call, places, at) in [("multiIf", 3, 1), ("multiIf", 5, 2), ("if", 3, 2), ("and", 2, 1), ("coalesce", 2, 1)] {
            assert!(read(&around_with(call, places, at, &written)).aggregate, "{call} at {at}, written");
        }
        // A conjunction whose comparisons' constants contradict folds to 0, aggregates and all:
        // `count() BETWEEN {p:Int64} AND max(1)`, as ClickHouse 26.9 trees it before its passes,
        // which with 9223372036854775807 derive `max(1) >= 9223372036854775807` of a UInt8. With
        // the bound written, the passes fold it as the statement is checked, and the tree after
        // them shows it.
        assert_eq!(read("QUERY id: 0\n  PROJECTION COLUMNS\n    c0 UInt8\n  PROJECTION\n    LIST id: 1, nodes: 1\n      FUNCTION id: 2, function_name: and, function_type: ordinary, result_type: UInt8\n        ARGUMENTS\n          LIST id: 3, nodes: 2\n            FUNCTION id: 4, function_name: greaterOrEquals, function_type: ordinary, result_type: UInt8\n              ARGUMENTS\n                LIST id: 5, nodes: 2\n                  FUNCTION id: 6, function_name: count, function_type: aggregate, result_type: UInt64\n                  FUNCTION id: 7, function_name: materialize, function_type: ordinary, result_type: Int64\n                    ARGUMENTS\n                      LIST id: 8, nodes: 1\n                        CONSTANT id: 9, constant_value: Int64_0, constant_value_type: Int64\n                          EXPRESSION\n                            FUNCTION id: 10, function_name: defaultValueOfTypeName, function_type: ordinary, result_type: Int64\n                              ARGUMENTS\n                                LIST id: 11, nodes: 1\n                                  CONSTANT id: 12, constant_value: \\'Int64 /*reylo 0*/\\', constant_value_type: String\n            FUNCTION id: 13, function_name: lessOrEquals, function_type: ordinary, result_type: UInt8\n              ARGUMENTS\n                LIST id: 14, nodes: 2\n                  FUNCTION id: 15, function_name: count, function_type: aggregate, result_type: UInt64\n                  FUNCTION id: 16, function_name: max, function_type: aggregate, result_type: UInt8\n                    ARGUMENTS\n                      LIST id: 17, nodes: 1\n                        CONSTANT id: 18, constant_value: UInt64_1, constant_value_type: UInt8\n  JOIN TREE\n    TABLE id: 19, alias: __table1, table_name: app.t1").aggregate, false);
        assert_eq!(read("QUERY id: 0\n  PROJECTION COLUMNS\n    c0 UInt8\n  PROJECTION\n    LIST id: 1, nodes: 1\n      FUNCTION id: 2, function_name: and, function_type: ordinary, result_type: UInt8\n        ARGUMENTS\n          LIST id: 3, nodes: 2\n            FUNCTION id: 4, function_name: greaterOrEquals, function_type: ordinary, result_type: UInt8\n              ARGUMENTS\n                LIST id: 5, nodes: 2\n                  FUNCTION id: 6, function_name: count, function_type: aggregate, result_type: UInt64\n                  CONSTANT id: 7, constant_value: UInt64_9223372036854775807, constant_value_type: UInt64\n            FUNCTION id: 8, function_name: lessOrEquals, function_type: ordinary, result_type: UInt8\n              ARGUMENTS\n                LIST id: 9, nodes: 2\n                  FUNCTION id: 10, function_name: count, function_type: aggregate, result_type: UInt64\n                  FUNCTION id: 11, function_name: max, function_type: aggregate, result_type: UInt8\n                    ARGUMENTS\n                      LIST id: 12, nodes: 1\n                        CONSTANT id: 13, constant_value: UInt64_1, constant_value_type: UInt8\n  JOIN TREE\n    TABLE id: 14, alias: __table1, table_name: app.t1").aggregate, true);
        // A value the server computes as it reads the statement may be another when it runs:
        // `if(toHour(now()) < 12, count(), 0)`, as ClickHouse 26.9 trees it before its passes,
        // keeps its aggregate in the morning and drops it in the afternoon.
        assert!(!read("QUERY id: 0\n  PROJECTION COLUMNS\n    a UInt64\n  PROJECTION\n    LIST id: 1, nodes: 1\n      FUNCTION id: 2, function_name: if, function_type: ordinary, result_type: UInt64\n        ARGUMENTS\n          LIST id: 3, nodes: 3\n            CONSTANT id: 4, constant_value: UInt64_0, constant_value_type: UInt8\n              EXPRESSION\n                FUNCTION id: 5, function_name: less, function_type: ordinary, result_type: UInt8\n                  ARGUMENTS\n                    LIST id: 6, nodes: 2\n                      CONSTANT id: 7, constant_value: UInt64_14, constant_value_type: UInt8\n                        EXPRESSION\n                          FUNCTION id: 8, function_name: toHour, function_type: ordinary, result_type: UInt8\n                            ARGUMENTS\n                              LIST id: 9, nodes: 1\n                                CONSTANT id: 10, constant_value: UInt64_1796854232, constant_value_type: DateTime\n                                  EXPRESSION\n                                    FUNCTION id: 11, function_name: now, function_type: ordinary, result_type: DateTime\n                      CONSTANT id: 12, constant_value: UInt64_12, constant_value_type: UInt8\n            FUNCTION id: 13, function_name: count, function_type: aggregate, result_type: UInt64\n            CONSTANT id: 14, constant_value: UInt64_0, constant_value_type: UInt8\n  JOIN TREE\n    TABLE id: 15, alias: __table1, table_name: probe.t").aggregate);
        // Aggregates beside aggregates, with nothing only the run knows: `count() > 0 OR sum(n) > 0`,
        // `count() > 0 AND sum(n) > 0`.
        let both = |call: &str| around_with(call, 2, 1, &written).replace("            CONSTANT id: 20, constant_value: UInt64_1, constant_value_type: UInt8", "            FUNCTION id: 10, function_name: sum, function_type: aggregate, result_type: UInt64");
        assert!(read(&both("or")).aggregate && read(&both("and")).aggregate);
        // With every parameter a value, any constant may be a parameter's: the same `and` makes no row.
        assert!(!rows_with_values(&both("and").lines().collect::<Vec<_>>()).aggregate);
        // An aggregate of a subquery the server folded is no aggregate of this query's: with it the
        // condition is a constant, `if((SELECT count() FROM t) = {p:UInt8}, NULL, avg(n))`.
        let subquery = around_with("if", 3, 2, &written).replace("            CONSTANT id: 20, constant_value: UInt64_1, constant_value_type: UInt8", "            CONSTANT id: 20, constant_value: UInt64_1, constant_value_type: UInt8\n              EXPRESSION\n                QUERY id: 30, is_subquery: 1\n                  PROJECTION COLUMNS\n                    count() UInt64\n                  PROJECTION\n                    LIST id: 31, nodes: 1\n                      FUNCTION id: 32, function_name: count, function_type: aggregate, result_type: UInt64\n                  JOIN TREE\n                    TABLE id: 33, table_name: app.t");
        assert_eq!(read(&subquery).aggregate, false);
        // A window's ORDER BY holds its expression under the sort's EXPRESSION, a live aggregate there: the condition of
        // `if(row_number() OVER (ORDER BY sum(number)) > 0, max(number), 0)` is no constant, as ClickHouse 26.9 trees it.
        let window = "QUERY id: 0\n  PROJECTION COLUMNS\n    a UInt64\n  PROJECTION\n    LIST id: 1, nodes: 1\n      FUNCTION id: 2, function_name: if, function_type: ordinary, result_type: UInt64\n        ARGUMENTS\n          LIST id: 3, nodes: 3\n            FUNCTION id: 4, function_name: greater, function_type: ordinary, result_type: UInt8\n              ARGUMENTS\n                LIST id: 5, nodes: 2\n                  FUNCTION id: 6, function_name: row_number, function_type: window, result_type: UInt64\n                    WINDOW\n                      WINDOW id: 7, frame_type: RANGE, frame_begin_type: unbounded preceding, frame_end_type: current\n                        ORDER BY\n                          LIST id: 8, nodes: 1\n                            SORT id: 9, sort_direction: ASCENDING, with_fill: 0\n                              EXPRESSION\n                                FUNCTION id: 10, function_name: sum, function_type: aggregate, result_type: UInt64\n                                  ARGUMENTS\n                                    LIST id: 11, nodes: 1\n                                      COLUMN id: 12, column_name: number, result_type: UInt64, source_id: 13\n                  CONSTANT id: 14, constant_value: UInt64_0, constant_value_type: UInt8\n            FUNCTION id: 15, function_name: max, function_type: aggregate, result_type: UInt64\n              ARGUMENTS\n                LIST id: 16, nodes: 1\n                  COLUMN id: 12, column_name: number, result_type: UInt64, source_id: 13\n            CONSTANT id: 17, constant_value: UInt64_0, constant_value_type: UInt8\n  JOIN TREE\n    TABLE_FUNCTION id: 13, alias: __table1, table_function_name: numbers\n      ARGUMENTS\n        LIST id: 18, nodes: 1\n          CONSTANT id: 19, constant_value: UInt64_3, constant_value_type: UInt8";
        assert_eq!(read(window), Rows { at_most_one: true, one: true, aggregate: true, ..Rows::default() });
        let folded = AGGREGATE.replace("      FUNCTION id: 2, function_name: count, function_type: aggregate, result_type: UInt64", "      CONSTANT id: 2, constant_value: NULL, constant_value_type: Nullable(Nothing)\n        EXPRESSION\n          FUNCTION id: 9, function_name: count, function_type: aggregate, result_type: UInt64");
        assert_eq!(read(&folded).aggregate, false);
    }

    #[test]
    fn what_may_drop_or_add_a_row_leaves_it_unproven() {
        // What may drop the aggregate's row leaves at most one, and what may add rows no bound.
        for (after, bounded) in [
            ("  GROUP BY\n    LIST id: 4, nodes: 1\n      CONSTANT id: 5, constant_value: Tuple_(), constant_value_type: Tuple()", false),
            ("  HAVING\n    FUNCTION id: 6, function_name: greater, function_type: ordinary, result_type: UInt8", true),
            ("  OFFSET\n    CONSTANT id: 13, constant_value: UInt64_0, constant_value_type: UInt64", true),
            ("  LIMIT\n    CONSTANT id: 4, constant_value: UInt64_0, constant_value_type: UInt64", true),
            ("  SETTINGS empty_result_for_aggregation_by_empty_set=1", true),
            ("  ORDER BY\n    LIST id: 6, nodes: 1\n      SORT id: 7, sort_direction: ASCENDING, with_fill: 1", false),
            ("  ORDER BY\n    LIST id: 6, nodes: 1\n      SORT id: 7, sort_direction: ASCENDING, with_fill: 0\n        FUNCTION id: 8, function_name: arrayJoin, function_type: ordinary, result_type: UInt8", false),
            ("  QUALIFY\n    FUNCTION id: 4, function_name: equals, function_type: ordinary, result_type: UInt8", true),
        ] {
            let found = read(&format!("{AGGREGATE}\n{after}"));
            assert_eq!((found.one, found.at_most_one), (false, bounded), "{after}");
        }
        assert_eq!(read(&AGGREGATE.replace("QUERY id: 0", "QUERY id: 0, is_group_by_with_totals: 1")), Rows::default());
        // A setting that drops rows, named with others, in the statement's clause or a subquery's;
        // any other setting leaves the row, and so does a window the statement names.
        for (after, one) in [
            ("  SETTINGS join_use_nulls=1 offset=1", false),
            ("  SETTINGS max_threads=2 additional_result_filter=n > 5", false),
            ("  JOIN TREE\n    QUERY id: 3, is_subquery: 1\n      SETTINGS limit=1", false),
            ("  SETTINGS join_use_nulls=1 max_threads=2", true),
            ("  SETTINGS limits=1 max_offset=2", true),
            ("  WINDOW\n    LIST id: 4, nodes: 1\n      WINDOW id: 5, alias: w, frame_type: RANGE", true),
            // A string a clause sets may hold a line break, and the settings after it stand on the next line.
            ("  SETTINGS log_comment=a\nb empty_result_for_aggregation_by_empty_set=1", false),
            // An aggregate's limit folded from a subquery's answer may be none.
            ("  LIMIT\n    CONSTANT id: 4, constant_value: UInt64_1, constant_value_type: UInt64\n      EXPRESSION\n        QUERY id: 5, is_subquery: 1", false),
        ] {
            assert_eq!(read(&format!("{AGGREGATE}\n{after}")).one, one, "{after}");
        }
        // Each shard of a distributed table answers for itself where the statement says so: nothing is bounded.
        assert_eq!(read(&format!("{AGGREGATE}\n  SETTINGS distributed_group_by_no_merge=1")), Rows::default());
        // A constant's text is no function's line.
        let quoted = AGGREGATE.replace("      FUNCTION id: 2, function_name: count, function_type: aggregate, result_type: UInt64", "      CONSTANT id: 2, constant_value: \\'x, function_type: aggregate\\', constant_value_type: String");
        assert_eq!(read(&quoted), Rows::default());
        // An arrayJoin in what the aggregate reads multiplies its input, not its row.
        let read_from = format!("{AGGREGATE}\n  WHERE\n    FUNCTION id: 9, function_name: arrayJoin, function_type: ordinary, result_type: UInt8");
        assert!(read(&read_from).one);
        // An arrayJoin in the list makes several rows of the one, and an aggregate inside a
        // subquery is the subquery's.
        let joined = AGGREGATE.replace("      FUNCTION id: 2, function_name: count, function_type: aggregate, result_type: UInt64", "      FUNCTION id: 2, function_name: count, function_type: aggregate, result_type: UInt64\n      FUNCTION id: 7, function_name: arrayJoin, function_type: ordinary, result_type: UInt8");
        assert_eq!(read(&joined), Rows::default());
        let inner = "QUERY id: 0\n  PROJECTION\n    LIST id: 1, nodes: 1\n      CONSTANT id: 2, constant_value: UInt64_5, constant_value_type: Nullable(UInt64)\n        EXPRESSION\n          QUERY id: 3, is_subquery: 1\n            PROJECTION\n              LIST id: 4, nodes: 1\n                FUNCTION id: 5, function_name: count, function_type: aggregate, result_type: UInt64\n  JOIN TREE\n    TABLE id: 10, table_name: app.users";
        assert_eq!(read(inner), Rows::default());
        // A view that aggregates is a table to the statement that reads it.
        assert_eq!(read("QUERY id: 0\n  PROJECTION\n    LIST id: 1, nodes: 1\n      COLUMN id: 2, column_name: n, result_type: UInt64, source_id: 3\n  JOIN TREE\n    TABLE id: 3, alias: __table1, table_name: app.counted"), Rows::default());
    }

    #[test]
    fn a_query_with_no_from_is_one_row() {
        const ONE: &str = "QUERY id: 0\n  PROJECTION COLUMNS\n    one UInt8\n  PROJECTION\n    LIST id: 1, nodes: 1\n      CONSTANT id: 2, constant_value: UInt64_1, constant_value_type: UInt8\n  JOIN TREE\n    TABLE id: 3, alias: __table1, table_name: system.one";
        assert_eq!(read(ONE), Rows { at_most_one: true, one: true, tableless: true, ..Rows::default() });
        let array_join = "FUNCTION id: 9, function_name: arrayJoin, function_type: ordinary, result_type: UInt8";
        // (one row, at most one row)
        for (after, one, bounded) in [
            ("  LIMIT\n    CONSTANT id: 4, constant_value: UInt64_1, constant_value_type: UInt64".to_string(), true, true),
            ("  WHERE\n    CONSTANT id: 4, constant_value: UInt64_0, constant_value_type: UInt8".into(), false, true),
            ("  OFFSET\n    CONSTANT id: 4, constant_value: UInt64_1, constant_value_type: UInt64".into(), false, true),
            ("  SETTINGS limit=0".into(), false, true),
            ("  SETTINGS additional_result_filter=arrayJoin([one, one]) > 0".into(), false, false),
            ("  SETTINGS additional_result_filter=\narrayJoin([one, one]) > 0".into(), false, false),
            // A clause of a later server: `LIMIT UNTIL one = 1`, as ClickHouse 26.9 trees it.
            ("  LIMIT UNTIL\n    FUNCTION id: 4, function_name: equals, function_type: ordinary, result_type: UInt8".into(), false, false),
            (format!("  WHERE\n    {array_join}"), false, false),
            (format!("  ORDER BY\n    LIST id: 6, nodes: 1\n      SORT id: 7, sort_direction: ASCENDING, with_fill: 0\n        EXPRESSION\n          {array_join}"), false, false),
            ("  ORDER BY\n    LIST id: 6, nodes: 1\n      SORT id: 7, sort_direction: ASCENDING, with_fill: 1".into(), false, false),
            ("  GROUP BY\n    LIST id: 4, nodes: 1\n      CONSTANT id: 5, constant_value: UInt64_1, constant_value_type: UInt8".into(), false, false),
        ] {
            let found = read(&format!("{ONE}\n{after}"));
            assert_eq!((found.one, found.at_most_one), (one, bounded), "{after}");
        }
        assert_eq!(read(&ONE.replace("CONSTANT id: 2, constant_value: UInt64_1, constant_value_type: UInt8", array_join)), Rows::default());
        // Beside another table, or as another table's name or alias, `system.one` is no lone row.
        assert_eq!(read(&ONE.replace("TABLE id: 3, alias: __table1, table_name: system.one", "JOIN id: 3, strictness: ALL, kind: INNER\n      LEFT TABLE EXPRESSION\n        TABLE id: 4, alias: __table1, table_name: system.one\n      RIGHT TABLE EXPRESSION\n        TABLE id: 5, alias: __table2, table_name: app.t")), Rows::default());
        for named in ["alias: __table1, table_name: app.a, table_name: system.one", "alias: a, table_name: system.one, table_name: app.t", "alias: __table1, table_name: app.system.one", "alias: __table1, table_name: system.one\n      x.t"] {
            assert_eq!(read(&ONE.replace("alias: __table1, table_name: system.one", named)), Rows::default(), "{named}");
        }
    }

    #[test]
    fn a_limit_of_one_is_at_most_one_row() {
        let limited = "QUERY id: 0\n  PROJECTION\n    LIST id: 1, nodes: 1\n      COLUMN id: 2, column_name: id, result_type: UInt64, source_id: 3\n  JOIN TREE\n    TABLE id: 3, table_name: app.users\n  LIMIT\n    CONSTANT id: 4, constant_value: UInt64_1, constant_value_type: UInt64";
        assert_eq!(read(limited), Rows { at_most_one: true, ..Rows::default() });
        // A limit folded from an expression is not the statement's to fix: a parameter as the
        // limit is written as a cast when the tree is asked, and a subquery's answer is computed
        // as the tree is built. The tree shows under the value what it was folded from.
        for folded in ["      EXPRESSION\n        FUNCTION id: 5, function_name: CAST, function_type: ordinary, result_type: UInt64", "      EXPRESSION\n        QUERY id: 5, is_subquery: 1"] {
            assert_eq!(read(&format!("{limited}\n{folded}")), Rows::default());
        }
        assert_eq!(read(&limited.replace("QUERY id: 0", "QUERY id: 0, is_limit_with_ties: 1")), Rows::default());
        assert_eq!(read(&limited.replace("UInt64_1,", "UInt64_2,")), Rows::default());
        // A set operation's root is no query, and neither is text the engine does not know.
        assert_eq!(read("UNION id: 0, union_mode: UNION_ALL\n  QUERIES\n    LIST id: 1, nodes: 2"), Rows::default());
        assert_eq!(read(""), Rows::default());
    }

    /// The server's tree, of ClickHouse 26.9, of `SELECT count() AS n, 'function_name: arrayJoin,' AS s FROM users WHERE name NOT IN ('retry with limit=5', 'with_fill: 1')`.
    const TEXTS: &str = r#"QUERY id: 0
  PROJECTION COLUMNS
    n UInt64
    s String
  PROJECTION
    LIST id: 1, nodes: 2
      FUNCTION id: 2, function_name: count, function_type: aggregate, result_type: UInt64
      CONSTANT id: 3, constant_value: 'function_name: arrayJoin,', constant_value_type: String
  JOIN TREE
    TABLE id: 4, alias: __table1, table_name: default.users
  WHERE
    FUNCTION id: 5, function_name: notIn, function_type: ordinary, result_type: UInt8
      ARGUMENTS
        LIST id: 6, nodes: 2
          COLUMN id: 7, column_name: name, result_type: String, source_id: 4
          CONSTANT id: 8, constant_value: Tuple_('retry with limit=5', 'with_fill: 1'), constant_value_type: Tuple(String, String)"#;

    #[test]
    fn a_text_the_statement_writes_is_no_setting_no_sort_and_no_function() {
        assert_eq!(read(TEXTS), Rows { at_most_one: true, one: true, aggregate: true, ..Rows::default() });
        let choices = choices(&TEXTS.lines().collect::<Vec<_>>());
        assert_eq!(choices, [None, None]);
    }

    #[test]
    fn a_setting_is_what_the_tree_s_settings_clauses_set_it_to() {
        let set = |tree: &str| setting(&tree.lines().collect::<Vec<_>>(), "cast_keep_nullable");
        let query = |settings: &str| format!("QUERY id: 0\n  PROJECTION COLUMNS\n    n UInt8\n  PROJECTION\n    LIST id: 1, nodes: 1\n      CONSTANT id: 2, constant_value: UInt64_1, constant_value_type: UInt8\n  JOIN TREE\n    TABLE id: 3, table_name: system.one{settings}");
        // Off, and on in a clause, which a text another setting is given may only seem to be.
        assert_eq!(set(&query("\n  SETTINGS cast_keep_nullable=0")), Some(false));
        assert_eq!(set(&query("\n  SETTINGS max_threads=1 cast_keep_nullable=1")), Some(true));
        assert_eq!(set(&query("\n  SETTINGS cast_keep_nullable=0 log_comment=x cast_keep_nullable=1")), Some(true));
        // A subquery's own clause, off and on.
        let inner = |value: &str| query("").replace("    TABLE id: 3, table_name: system.one", &format!("    QUERY id: 3, alias: __table1, is_subquery: 1\n      PROJECTION COLUMNS\n        n UInt8\n      PROJECTION\n        LIST id: 4, nodes: 1\n          CONSTANT id: 5, constant_value: UInt64_1, constant_value_type: UInt8\n      JOIN TREE\n        TABLE id: 6, table_name: system.one\n      SETTINGS cast_keep_nullable={value}"));
        assert_eq!(set(&inner("0")), Some(false));
        assert_eq!(set(&inner("1")), Some(true));
        // Another setting of a name it begins, a text it holds, and none at all say nothing.
        assert_eq!(set(&query("\n  SETTINGS cast_keep_nullable_x=1")), Some(false));
        assert_eq!(set(&query("")), Some(false));
        // A text with a line break in it parts the clause's line, and what follows reads as no tree's.
        assert_eq!(set(&query("\n  SETTINGS log_comment=a\nb cast_keep_nullable=0")), None);
        // The statement's own clause, and no subquery's.
        let count = |tree: &str| clauses(&tree.lines().collect::<Vec<_>>());
        assert_eq!((count(&query("")), count(&query("\n  SETTINGS max_threads=1")), count(&inner("1")), count(&format!("{}\n  SETTINGS max_threads=1", inner("1")))), (Some(0), Some(1), Some(0), Some(1)));
        let union = "UNION id: 0, union_mode: UNION_ALL\n  QUERIES\n    LIST id: 1, nodes: 1\n      QUERY id: 2\n        PROJECTION\n          LIST id: 3, nodes: 0\n        SETTINGS max_threads=1";
        assert_eq!(count(union), Some(1));
    }

    /// The server's tree before it reads any name, of ClickHouse 26.9, of `WITH 1 AS w SELECT count() "row count", id, t.n, n AS m, * EXCEPT (s), t.*, COLUMNS('i'), untuple(tup), tup.a, 2, 'x, alias: y', (n + 1 AS k) FROM t LIMIT 3`.
    const PARSED: &str = r#"QUERY id: 0
  WITH
    LIST id: 1, nodes: 1
      CONSTANT id: 2, alias: w, constant_value: UInt64_1, constant_value_type: UInt8
  PROJECTION
    LIST id: 3, nodes: 12
      FUNCTION id: 4, alias: row count, function_name: count, function_type: ordinary
      IDENTIFIER id: 5, identifier: id
      IDENTIFIER id: 6, identifier: t.n
      IDENTIFIER id: 7, alias: m, identifier: n
      MATCHER id: 8, matcher_type: ASTERISK
        LIST id: 9, nodes: 1
          EXCEPT COLUMN TRANSFORMER id: 10, except_transformer_type: COLUMN_LIST, identifiers: s
      MATCHER id: 11, matcher_type: ASTERISK, qualified_identifier: t
      MATCHER id: 12, matcher_type: COLUMNS_REGEXP, columns_pattern: i
      FUNCTION id: 13, function_name: untuple, function_type: ordinary
        ARGUMENTS
          LIST id: 14, nodes: 1
            IDENTIFIER id: 15, identifier: tup
      IDENTIFIER id: 16, identifier: tup.a
      CONSTANT id: 17, constant_value: UInt64_2, constant_value_type: UInt8
      CONSTANT id: 18, constant_value: 'x, alias: y', constant_value_type: String
      FUNCTION id: 19, alias: k, function_name: plus, function_type: ordinary
        ARGUMENTS
          LIST id: 20, nodes: 2
            IDENTIFIER id: 21, identifier: n
            CONSTANT id: 22, constant_value: UInt64_1, constant_value_type: UInt8
  JOIN TREE
    IDENTIFIER id: 23, identifier: t
  LIMIT
    CONSTANT id: 24, constant_value: UInt64_3, constant_value_type: UInt8"#;

    #[test]
    fn an_item_names_its_column_where_the_parse_gives_it_an_alias_or_reads_a_column() {
        use Item::{Named, Star, Unnamed};
        let read = |tree: &str| items(&tree.lines().collect::<Vec<_>>());
        // An alias with AS or without, a column as it is, any star, and what neither names; the WITH's alias is no item.
        assert_eq!(read(PARSED), Some(vec![Named, Named, Named, Named, Star, Star, Star, Star, Named, Unnamed, Unnamed, Named]));
        // A set operation's columns are its first query's.
        let union = format!("UNION id: 0, union_mode: UNION_ALL\n  QUERIES\n    LIST id: 30, nodes: 2\n{}\n      QUERY id: 31\n        PROJECTION\n          LIST id: 32, nodes: 1\n            IDENTIFIER id: 33, identifier: id", PARSED.lines().map(|line| format!("      {line}")).collect::<Vec<_>>().join("\n"));
        assert_eq!(read(&union).map(|items| items.len()), Some(12));
        // What is no tree says nothing.
        assert_eq!(read("Expression"), None);
        assert_eq!(read(&PARSED.replacen("alias: row count", "alias: row\ncount", 1)), None);
    }

    /// The parse of each statement above it, as ClickHouse 26.9 writes it (`EXPLAIN QUERY TREE run_passes = 0`).
    const PARSES: &[(&str, &str)] = &[
        (
            "SELECT side_effect('x') AS r, side_effect(materialize('x')) AS m, side_effect(materialize(defaultValueOfTypeName('String /*reylo 0*/'))) AS p, side_effect(materialize(materialize(defaultValueOfTypeName('String /*reylo 0*/')))) AS q",
            r#"QUERY id: 0
  PROJECTION
    LIST id: 1, nodes: 4
      FUNCTION id: 2, alias: r, function_name: side_effect, function_type: ordinary
        ARGUMENTS
          LIST id: 3, nodes: 1
            CONSTANT id: 4, constant_value: 'x', constant_value_type: String
      FUNCTION id: 5, alias: m, function_name: side_effect, function_type: ordinary
        ARGUMENTS
          LIST id: 6, nodes: 1
            FUNCTION id: 7, function_name: materialize, function_type: ordinary
              ARGUMENTS
                LIST id: 8, nodes: 1
                  CONSTANT id: 9, constant_value: 'x', constant_value_type: String
      FUNCTION id: 10, alias: p, function_name: side_effect, function_type: ordinary
        ARGUMENTS
          LIST id: 11, nodes: 1
            FUNCTION id: 12, function_name: materialize, function_type: ordinary
              ARGUMENTS
                LIST id: 13, nodes: 1
                  FUNCTION id: 14, function_name: defaultValueOfTypeName, function_type: ordinary
                    ARGUMENTS
                      LIST id: 15, nodes: 1
                        CONSTANT id: 16, constant_value: 'String /*reylo 0*/', constant_value_type: String
      FUNCTION id: 17, alias: q, function_name: side_effect, function_type: ordinary
        ARGUMENTS
          LIST id: 18, nodes: 1
            FUNCTION id: 19, function_name: materialize, function_type: ordinary
              ARGUMENTS
                LIST id: 20, nodes: 1
                  FUNCTION id: 21, function_name: materialize, function_type: ordinary
                    ARGUMENTS
                      LIST id: 22, nodes: 1
                        FUNCTION id: 23, function_name: defaultValueOfTypeName, function_type: ordinary
                          ARGUMENTS
                            LIST id: 24, nodes: 1
                              CONSTANT id: 25, constant_value: 'String /*reylo 0*/', constant_value_type: String
  JOIN TREE
    IDENTIFIER id: 26, identifier: system.one"#,
        ),
        (
            "SELECT (SELECT side_effect(materialize('x'))) AS c",
            r#"QUERY id: 0
  PROJECTION
    LIST id: 1, nodes: 1
      QUERY id: 2, alias: c, is_subquery: 1
        PROJECTION
          LIST id: 3, nodes: 1
            FUNCTION id: 4, function_name: side_effect, function_type: ordinary
              ARGUMENTS
                LIST id: 5, nodes: 1
                  FUNCTION id: 6, function_name: materialize, function_type: ordinary
                    ARGUMENTS
                      LIST id: 7, nodes: 1
                        CONSTANT id: 8, constant_value: 'x', constant_value_type: String
        JOIN TREE
          IDENTIFIER id: 9, identifier: system.one
  JOIN TREE
    IDENTIFIER id: 10, identifier: system.one"#,
        ),
        (
            "WITH s AS (SELECT side_effect(materialize('x')) AS r) SELECT r FROM s",
            r#"QUERY id: 0
  WITH
    LIST id: 1, nodes: 1
      QUERY id: 2, is_subquery: 1, is_cte: 1, cte_name: s
        PROJECTION
          LIST id: 3, nodes: 1
            FUNCTION id: 4, alias: r, function_name: side_effect, function_type: ordinary
              ARGUMENTS
                LIST id: 5, nodes: 1
                  FUNCTION id: 6, function_name: materialize, function_type: ordinary
                    ARGUMENTS
                      LIST id: 7, nodes: 1
                        CONSTANT id: 8, constant_value: 'x', constant_value_type: String
        JOIN TREE
          IDENTIFIER id: 9, identifier: system.one
  PROJECTION
    LIST id: 10, nodes: 1
      IDENTIFIER id: 11, identifier: r
  JOIN TREE
    IDENTIFIER id: 12, identifier: s"#,
        ),
        (
            "WITH s AS (SELECT side_effect(materialize('x')) AS r) SELECT (SELECT max(r) FROM s) AS x",
            r#"QUERY id: 0
  WITH
    LIST id: 1, nodes: 1
      QUERY id: 2, is_subquery: 1, is_cte: 1, cte_name: s
        PROJECTION
          LIST id: 3, nodes: 1
            FUNCTION id: 4, alias: r, function_name: side_effect, function_type: ordinary
              ARGUMENTS
                LIST id: 5, nodes: 1
                  FUNCTION id: 6, function_name: materialize, function_type: ordinary
                    ARGUMENTS
                      LIST id: 7, nodes: 1
                        CONSTANT id: 8, constant_value: 'x', constant_value_type: String
        JOIN TREE
          IDENTIFIER id: 9, identifier: system.one
  PROJECTION
    LIST id: 10, nodes: 1
      QUERY id: 11, alias: x, is_subquery: 1
        PROJECTION
          LIST id: 12, nodes: 1
            FUNCTION id: 13, function_name: max, function_type: ordinary
              ARGUMENTS
                LIST id: 14, nodes: 1
                  IDENTIFIER id: 15, identifier: r
        JOIN TREE
          IDENTIFIER id: 16, identifier: s
  JOIN TREE
    IDENTIFIER id: 17, identifier: system.one"#,
        ),
        (
            "WITH (SELECT side_effect(materialize('x'))) AS w SELECT w",
            r#"QUERY id: 0
  WITH
    LIST id: 1, nodes: 1
      QUERY id: 2, alias: w, is_subquery: 1
        PROJECTION
          LIST id: 3, nodes: 1
            FUNCTION id: 4, function_name: side_effect, function_type: ordinary
              ARGUMENTS
                LIST id: 5, nodes: 1
                  FUNCTION id: 6, function_name: materialize, function_type: ordinary
                    ARGUMENTS
                      LIST id: 7, nodes: 1
                        CONSTANT id: 8, constant_value: 'x', constant_value_type: String
        JOIN TREE
          IDENTIFIER id: 9, identifier: system.one
  PROJECTION
    LIST id: 10, nodes: 1
      IDENTIFIER id: 11, identifier: w
  JOIN TREE
    IDENTIFIER id: 12, identifier: system.one"#,
        ),
        (
            "SELECT 1 FROM t WHERE name IN (SELECT side_effect(materialize(name)) FROM t) AND EXISTS (SELECT side_effect(materialize('x')))",
            r#"QUERY id: 0
  PROJECTION
    LIST id: 1, nodes: 1
      CONSTANT id: 2, constant_value: UInt64_1, constant_value_type: UInt8
  JOIN TREE
    IDENTIFIER id: 3, identifier: t
  WHERE
    FUNCTION id: 4, function_name: and, function_type: ordinary
      ARGUMENTS
        LIST id: 5, nodes: 2
          FUNCTION id: 6, function_name: in, function_type: ordinary
            ARGUMENTS
              LIST id: 7, nodes: 2
                IDENTIFIER id: 8, identifier: name
                QUERY id: 9, is_subquery: 1
                  PROJECTION
                    LIST id: 10, nodes: 1
                      FUNCTION id: 11, function_name: side_effect, function_type: ordinary
                        ARGUMENTS
                          LIST id: 12, nodes: 1
                            FUNCTION id: 13, function_name: materialize, function_type: ordinary
                              ARGUMENTS
                                LIST id: 14, nodes: 1
                                  IDENTIFIER id: 15, identifier: name
                  JOIN TREE
                    IDENTIFIER id: 16, identifier: t
          FUNCTION id: 17, function_name: exists, function_type: ordinary
            ARGUMENTS
              LIST id: 18, nodes: 1
                QUERY id: 19, is_subquery: 1
                  PROJECTION
                    LIST id: 20, nodes: 1
                      FUNCTION id: 21, function_name: side_effect, function_type: ordinary
                        ARGUMENTS
                          LIST id: 22, nodes: 1
                            FUNCTION id: 23, function_name: materialize, function_type: ordinary
                              ARGUMENTS
                                LIST id: 24, nodes: 1
                                  CONSTANT id: 25, constant_value: 'x', constant_value_type: String
                  JOIN TREE
                    IDENTIFIER id: 26, identifier: system.one"#,
        ),
        (
            "SELECT arrayMap(x -> side_effect(materialize(x)), tags) AS a FROM t",
            r#"QUERY id: 0
  PROJECTION
    LIST id: 1, nodes: 1
      FUNCTION id: 2, alias: a, function_name: arrayMap, function_type: ordinary
        ARGUMENTS
          LIST id: 3, nodes: 2
            LAMBDA id: 4
              ARGUMENTS id: 5
                ARGUMENT id: 0, name: x
              EXPRESSION
                FUNCTION id: 6, function_name: side_effect, function_type: ordinary
                  ARGUMENTS
                    LIST id: 7, nodes: 1
                      FUNCTION id: 8, function_name: materialize, function_type: ordinary
                        ARGUMENTS
                          LIST id: 9, nodes: 1
                            IDENTIFIER id: 10, identifier: x
            IDENTIFIER id: 11, identifier: tags
  JOIN TREE
    IDENTIFIER id: 12, identifier: t"#,
        ),
        (
            "SELECT side_effect(materialize('x')) AS r UNION ALL SELECT name FROM t",
            r#"UNION id: 0, union_mode: UNION_ALL
  QUERIES
    LIST id: 1, nodes: 2
      QUERY id: 2
        PROJECTION
          LIST id: 3, nodes: 1
            FUNCTION id: 4, alias: r, function_name: side_effect, function_type: ordinary
              ARGUMENTS
                LIST id: 5, nodes: 1
                  FUNCTION id: 6, function_name: materialize, function_type: ordinary
                    ARGUMENTS
                      LIST id: 7, nodes: 1
                        CONSTANT id: 8, constant_value: 'x', constant_value_type: String
        JOIN TREE
          IDENTIFIER id: 9, identifier: system.one
      QUERY id: 10
        PROJECTION
          LIST id: 11, nodes: 1
            IDENTIFIER id: 12, identifier: name
        JOIN TREE
          IDENTIFIER id: 13, identifier: t"#,
        ),
        (
            "SELECT 1 FROM a1.ex AS e JOIN v ON 1 WHERE name IN vm",
            r#"QUERY id: 0
  PROJECTION
    LIST id: 1, nodes: 1
      CONSTANT id: 2, constant_value: UInt64_1, constant_value_type: UInt8
  JOIN TREE
    JOIN id: 3, strictness: ALL, kind: INNER
      LEFT TABLE EXPRESSION
        IDENTIFIER id: 4, alias: e, identifier: a1.ex
      RIGHT TABLE EXPRESSION
        IDENTIFIER id: 5, identifier: v
      JOIN EXPRESSION
        CONSTANT id: 6, constant_value: UInt64_1, constant_value_type: UInt8
  WHERE
    FUNCTION id: 7, function_name: in, function_type: ordinary
      ARGUMENTS
        LIST id: 8, nodes: 2
          IDENTIFIER id: 9, identifier: name
          IDENTIFIER id: 10, identifier: vm"#,
        ),
        (
            "SELECT * FROM executable('side.sh', TabSeparated, 'r String'), vp(p = 'x'), view(SELECT side_effect(materialize('x')) AS r), numbers((SELECT count() FROM t))",
            r#"QUERY id: 0
  PROJECTION
    LIST id: 1, nodes: 1
      MATCHER id: 2, matcher_type: ASTERISK
  JOIN TREE
    CROSS JOIN id: 3
      TABLE EXPRESSION
        TABLE_FUNCTION id: 4, table_function_name: executable
          ARGUMENTS
            LIST id: 5, nodes: 3
              CONSTANT id: 6, constant_value: 'side.sh', constant_value_type: String
              IDENTIFIER id: 7, identifier: TabSeparated
              CONSTANT id: 8, constant_value: 'r String', constant_value_type: String
      TABLE EXPRESSION
        TABLE_FUNCTION id: 9, table_function_name: vp
          ARGUMENTS
            LIST id: 10, nodes: 1
              FUNCTION id: 11, function_name: equals, function_type: ordinary
                ARGUMENTS
                  LIST id: 12, nodes: 2
                    IDENTIFIER id: 13, identifier: p
                    CONSTANT id: 14, constant_value: 'x', constant_value_type: String
      TABLE EXPRESSION
        TABLE_FUNCTION id: 15, table_function_name: view
          ARGUMENTS
            LIST id: 16, nodes: 1
              QUERY id: 17
                PROJECTION
                  LIST id: 18, nodes: 1
                    FUNCTION id: 19, alias: r, function_name: side_effect, function_type: ordinary
                      ARGUMENTS
                        LIST id: 20, nodes: 1
                          FUNCTION id: 21, function_name: materialize, function_type: ordinary
                            ARGUMENTS
                              LIST id: 22, nodes: 1
                                CONSTANT id: 23, constant_value: 'x', constant_value_type: String
                JOIN TREE
                  IDENTIFIER id: 24, identifier: system.one
      TABLE EXPRESSION
        TABLE_FUNCTION id: 25, table_function_name: numbers
          ARGUMENTS
            LIST id: 26, nodes: 1
              QUERY id: 27, is_subquery: 1
                PROJECTION
                  LIST id: 28, nodes: 1
                    FUNCTION id: 29, function_name: count, function_type: ordinary
                JOIN TREE
                  IDENTIFIER id: 30, identifier: t"#,
        ),
    ];

    #[test]
    fn a_parse_says_where_each_call_and_table_stands() {
        let parse = |k: usize| super::parse(&PARSES[k].1.lines().collect::<Vec<_>>()).unwrap_or_else(|| panic!("{}", PARSES[k].0));
        let side = |k: usize| parse(k).calls.into_iter().filter(|call| call.name == "side_effect").map(|call| (call.materialized, call.place)).collect::<Vec<_>>();
        let top = Place::default();
        let value = Place { value: true, ..Place::default() };
        // A constant; the statement's materialize(…); the engine's stand-in for a parameter, and
        // the statement's materialize(…) around one.
        assert_eq!(side(0), [(false, top), (true, top), (false, top), (true, top)]);
        // A scalar subquery; a WITH query read as a table, and read in a scalar subquery; the
        // subquery a WITH clause names.
        assert_eq!(side(1), [(true, value)]);
        assert_eq!(side(2), [(true, top)]);
        // A name that reads a WITH query is no table of the catalog's, but in the WITH query itself.
        assert!(parse(2).tables.is_empty());
        let shadow = super::parse(&r#"QUERY id: 0
  WITH
    LIST id: 1, nodes: 1
      QUERY id: 2, is_subquery: 1, is_cte: 1, cte_name: ex
        PROJECTION
          LIST id: 3, nodes: 1
            MATCHER id: 4, matcher_type: ASTERISK
        JOIN TREE
          IDENTIFIER id: 5, identifier: ex
  PROJECTION
    LIST id: 6, nodes: 1
      MATCHER id: 7, matcher_type: ASTERISK
  JOIN TREE
    IDENTIFIER id: 8, identifier: ex"#.lines().collect::<Vec<_>>()).unwrap();
        assert_eq!(shadow.tables, [("ex".to_string(), top)]);
        assert_eq!(side(3), [(true, value)]);
        assert_eq!(side(4), [(true, value)]);
        // An IN's set, which the server reads as the statement runs, and the query of EXISTS,
        // which it computes as a value.
        assert_eq!(side(5), [(true, top), (true, value)]);
        assert_eq!(side(6), [(true, Place { lambda: true, ..Place::default() })]);
        // The functions a call stands among the arguments of.
        assert_eq!(parse(6).calls.iter().find(|call| call.name == "side_effect").map(|call| call.within.clone()), Some(vec!["arrayMap".to_string()]));
        // A set operation's query.
        assert_eq!(side(7), [(true, top)]);
        // The tables of a FROM and a JOIN, and an IN's set.
        assert_eq!(parse(8).tables, [("a1.ex".to_string(), top), ("v".to_string(), top), ("vm".to_string(), top)]);
        // Table functions, the query of view(…) read as a table, and a subquery whose value a
        // table function's argument is; a format's name and a parameter's are no tables.
        let functions = parse(9);
        assert_eq!(functions.table_functions.iter().map(|(name, _)| name.as_str()).collect::<Vec<_>>(), ["executable", "vp", "view", "numbers"]);
        assert_eq!(side(9), [(true, top)]);
        assert!(functions.calls.iter().any(|call| call.name == "count" && call.place == value));
        assert_eq!(functions.tables, [("t".to_string(), value)]);
    }

    #[test]
    fn only_a_read_of_the_binding_carries_its_call() {
        let side = |lines: &str| super::parse(&lines.lines().collect::<Vec<_>>()).unwrap().calls.into_iter().find(|call| call.name == "side_effect").unwrap().place;
        // Qualifying the column of a WITH query changes neither a table read nor a scalar one.
        for k in [2, 3] {
            assert_eq!(side(&PARSES[k].1.replace("identifier: r", "identifier: s.r")), side(PARSES[k].1));
        }
        // A global WITH is repeated across UNION branches, where one reads s as a scalar.
        let indent = |k: usize, depth: usize| PARSES[k].1.lines().map(|line| format!("{}{line}", " ".repeat(depth))).collect::<Vec<_>>().join("\n");
        let shared = format!("UNION id: 30, union_mode: UNION_ALL\n  QUERIES\n    LIST id: 31, nodes: 2\n{}\n{}", indent(2, 6), indent(3, 6));
        let calls = super::parse(&shared.lines().collect::<Vec<_>>()).unwrap().calls;
        assert_eq!(calls.iter().filter(|call| call.name == "side_effect").map(|call| call.place.value).collect::<Vec<_>>(), [false, true]);
        // A WITH local to a derived table cannot reach a scalar subquery outside it.
        let local = format!("QUERY id: 20\n  PROJECTION\n    LIST id: 21, nodes: 1\n      QUERY id: 22, is_subquery: 1\n        JOIN TREE\n          IDENTIFIER id: 23, identifier: s\n  JOIN TREE\n{}", indent(2, 4));
        assert_eq!(side(&local), Place::default());
        // An unrelated column in another branch is not a read of the first branch's alias.
        let union = PARSES[7].1.replace("IDENTIFIER id: 12, identifier: name", "QUERY id: 12, is_subquery: 1
              PROJECTION
                LIST id: 14, nodes: 1
                  IDENTIFIER id: 15, identifier: r");
        assert_eq!(side(&union), Place::default());
        // SELECT side_effect(materialize(name)) AS x, arrayMap(x -> x, tags) FROM t.
        // With a different argument the lambda captures x instead.
        let lambda = "QUERY id: 0
  PROJECTION
    LIST id: 1, nodes: 2
      FUNCTION id: 2, alias: x, function_name: side_effect, function_type: ordinary
        ARGUMENTS
          LIST id: 3, nodes: 1
            FUNCTION id: 4, function_name: materialize, function_type: ordinary
              ARGUMENTS
                LIST id: 5, nodes: 1
                  IDENTIFIER id: 6, identifier: name
      FUNCTION id: 7, function_name: arrayMap, function_type: ordinary
        ARGUMENTS
          LIST id: 8, nodes: 2
            LAMBDA id: 9
              ARGUMENTS id: 10
                ARGUMENT id: 0, name: x
              EXPRESSION
                IDENTIFIER id: 11, identifier: x
            IDENTIFIER id: 12, identifier: tags
  JOIN TREE
    IDENTIFIER id: 13, identifier: t";
        assert_eq!(side(lambda), Place::default());
        assert!(side(&lambda.replace(", name: x", ", name: y")).lambda);
        let old = lambda.replace("ARGUMENTS id: 10\n                ARGUMENT id: 0, name: x", "ARGUMENTS \n                LIST id: 10, nodes: 1\n                  IDENTIFIER id: 14, identifier: x");
        assert_eq!(side(&old), Place::default());
        assert!(side(&old.replace("id: 14, identifier: x", "id: 14, identifier: y")).lambda);
    }

    /// The parse of each statement above it where a name carries what it names elsewhere, as ClickHouse 26.9 writes it.
    const NAMED: &[(&str, &str)] = &[
        (
            "WITH side_effect(materialize('t')) AS a SELECT (SELECT a) AS c",
            r#"QUERY id: 0
  WITH
    LIST id: 1, nodes: 1
      FUNCTION id: 2, alias: a, function_name: side_effect, function_type: ordinary
        ARGUMENTS
          LIST id: 3, nodes: 1
            FUNCTION id: 4, function_name: materialize, function_type: ordinary
              ARGUMENTS
                LIST id: 5, nodes: 1
                  CONSTANT id: 6, constant_value: 't', constant_value_type: String
  PROJECTION
    LIST id: 7, nodes: 1
      QUERY id: 8, alias: c, is_subquery: 1
        PROJECTION
          LIST id: 9, nodes: 1
            IDENTIFIER id: 10, identifier: a
        JOIN TREE
          IDENTIFIER id: 11, identifier: system.one
  JOIN TREE
    IDENTIFIER id: 12, identifier: system.one"#,
        ),
        (
            "SELECT side_effect(materialize('t')) AS a, (SELECT a) AS c",
            r#"QUERY id: 0
  PROJECTION
    LIST id: 1, nodes: 2
      FUNCTION id: 2, alias: a, function_name: side_effect, function_type: ordinary
        ARGUMENTS
          LIST id: 3, nodes: 1
            FUNCTION id: 4, function_name: materialize, function_type: ordinary
              ARGUMENTS
                LIST id: 5, nodes: 1
                  CONSTANT id: 6, constant_value: 't', constant_value_type: String
      QUERY id: 7, alias: c, is_subquery: 1
        PROJECTION
          LIST id: 8, nodes: 1
            IDENTIFIER id: 9, identifier: a
        JOIN TREE
          IDENTIFIER id: 10, identifier: system.one
  JOIN TREE
    IDENTIFIER id: 11, identifier: system.one"#,
        ),
        (
            "WITH side_effect(materialize('t')) AS a SELECT h(a) AS r",
            r#"QUERY id: 0
  WITH
    LIST id: 1, nodes: 1
      FUNCTION id: 2, alias: a, function_name: side_effect, function_type: ordinary
        ARGUMENTS
          LIST id: 3, nodes: 1
            FUNCTION id: 4, function_name: materialize, function_type: ordinary
              ARGUMENTS
                LIST id: 5, nodes: 1
                  CONSTANT id: 6, constant_value: 't', constant_value_type: String
  PROJECTION
    LIST id: 7, nodes: 1
      FUNCTION id: 8, alias: r, function_name: h, function_type: ordinary
        ARGUMENTS
          LIST id: 9, nodes: 1
            IDENTIFIER id: 10, identifier: a
  JOIN TREE
    IDENTIFIER id: 11, identifier: system.one"#,
        ),
        (
            "SELECT side_effect(materialize(name)) AS a FROM t AS u WHERE a <> ''",
            r#"QUERY id: 0
  PROJECTION
    LIST id: 1, nodes: 1
      FUNCTION id: 2, alias: a, function_name: side_effect, function_type: ordinary
        ARGUMENTS
          LIST id: 3, nodes: 1
            FUNCTION id: 4, function_name: materialize, function_type: ordinary
              ARGUMENTS
                LIST id: 5, nodes: 1
                  IDENTIFIER id: 6, identifier: name
  JOIN TREE
    IDENTIFIER id: 7, alias: u, identifier: t
  WHERE
    FUNCTION id: 8, function_name: notEquals, function_type: ordinary
      ARGUMENTS
        LIST id: 9, nodes: 2
          IDENTIFIER id: 10, identifier: a
          CONSTANT id: 11, constant_value: '', constant_value_type: String"#,
        ),
        (
            "SELECT r FROM VIEW(SELECT side_effect(materialize('x')) AS r) FINAL",
            r#"QUERY id: 0
  PROJECTION
    LIST id: 1, nodes: 1
      IDENTIFIER id: 2, identifier: r
  JOIN TREE
    TABLE_FUNCTION id: 3, table_function_name: view, final: 1
      ARGUMENTS
        LIST id: 4, nodes: 1
          QUERY id: 5
            PROJECTION
              LIST id: 6, nodes: 1
                FUNCTION id: 7, alias: r, function_name: side_effect, function_type: ordinary
                  ARGUMENTS
                    LIST id: 8, nodes: 1
                      FUNCTION id: 9, function_name: materialize, function_type: ordinary
                        ARGUMENTS
                          LIST id: 10, nodes: 1
                            CONSTANT id: 11, constant_value: 'x', constant_value_type: String
            JOIN TREE
              IDENTIFIER id: 12, identifier: system.one"#,
        ),
    ];

    #[test]
    fn a_named_expression_stands_wherever_its_name_is_read() {
        let parse = |k: usize| super::parse(&NAMED[k].1.lines().collect::<Vec<_>>()).unwrap_or_else(|| panic!("{}", NAMED[k].0));
        let side = |k: usize| parse(k).calls.into_iter().find(|call| call.name == "side_effect").map(|call| (call.place, call.within)).unwrap();
        let value = Place { value: true, ..Place::default() };
        // A WITH clause's expression and a column's, read in a scalar subquery.
        assert_eq!(side(0).0, value);
        assert_eq!(side(1).0, value);
        // An inner WITH rebinds a. Without it the subquery captures the outer call above.
        let inner = NAMED[1].1.replace("is_subquery: 1", "is_subquery: 1\n        WITH\n          LIST id: 12, nodes: 1\n            CONSTANT id: 13, alias: a, constant_value: 'local', constant_value_type: String");
        let parsed = super::parse(&inner.lines().collect::<Vec<_>>()).unwrap();
        assert_eq!(parsed.calls.iter().find(|call| call.name == "side_effect").unwrap().place, Place::default());
        // Read among a function's arguments.
        assert_eq!(side(2), (Place::default(), vec!["h".to_string()]));
        // Read in a WHERE, and a table's alias, which names its rows.
        assert_eq!(side(3), (Place::default(), vec!["notEquals".to_string()]));
        // The query of view(…), read as a table whatever modifies it.
        assert_eq!(side(4).0, Place::default());
    }
}
