//! SQLite's resolved parse tree, as `csrc/reylo_sqlite.c` serializes it: what SQLite itself
//! resolved while preparing the statement against an in-memory replay of the schema DDL.
//!
//! Every member the walker always writes is required, so that one it stops writing, or spells
//! otherwise, fails the analysis with an error naming it, where a default would read it as
//! `false`, `0` or nothing: for a fact such as "on the null-extended side of a join", the unsound
//! answer. A member the walker writes for some objects only has `#[serde(default)]` and says when
//! it is absent; where that turns on the object's kind (a node's `op`, a write's `kind`), the
//! members of each kind are required once the object is read ([`Members`]). A member no struct
//! declares is refused, so the walker writes nothing the analysis does not read.
use serde::de::{self, value::MapAccessDeserializer, DeserializeSeed, Deserializer, IntoDeserializer, MapAccess, SeqAccess, Visitor};
use serde::Deserialize;
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::{CStr, CString};
use std::marker::PhantomData;
use std::os::raw::{c_char, c_int, c_void};
use std::sync::{Arc, Mutex};

/// The serializer keeps the replays of the last few schemas and one statement's capture in globals
/// of its SQLite, which is built without mutexes, so calls are serialized. What each replay says of
/// its tables is kept here, under the same lock.
static REPLAYS: Mutex<Facts> = Mutex::new(Facts(RefCell::new(Vec::new())));

/// The version of the tree's format, which the walker writes as the tree's first member
/// (`REYLO_TREE_VERSION` in `csrc/reylo_sqlite.c`): a tree of another is refused, by both numbers,
/// before anything in it is read. A change to what either side reads or writes moves both.
pub const TREE_VERSION: u32 = 16; // replay: the facts of its tables are written once

#[derive(Debug, Deserialize)]
#[serde(remote = "Self", rename_all = "camelCase", deny_unknown_fields)]
pub struct Tree {
    #[serde(deserialize_with = "tree_version")]
    pub version: u32,
    // Absent, with `columns`, `params`, `readonly` and `tables`, when `error` is set.
    /// The top-level SELECT, or the SELECT that feeds an INSERT.
    #[serde(default)]
    pub statement: Option<Sel>,
    #[serde(default)]
    pub dml: Option<Dml>,
    /// An UPDATE ... FROM's SELECT, which SQLite builds to find the rows it writes: the target
    /// table first, then the FROM's items, under the UPDATE's WHERE, resolved there alone (`dml`'s
    /// WHERE is not). Absent for any other statement.
    #[serde(default)]
    pub update_from: Option<Sel>,
    #[serde(default)]
    pub returning: Option<Vec<Col>>,
    /// A CREATE TABLE ... AS's SELECT, which runs as the table is made: a command, which nothing
    /// types by it, but whose calls run. Absent for any other statement.
    #[serde(default)]
    pub ddl_select: Option<Sel>,
    /// The public column metadata: the names tsc sees and the declared type.
    #[serde(default)]
    pub columns: Vec<PublicColumn>,
    #[serde(default)]
    pub params: Vec<PublicParam>,
    #[serde(default)]
    pub readonly: bool,
    /// The number of the replay the statement was prepared on, which no other of the process has.
    #[serde(default)]
    replay: i32,
    /// The facts of each table the statement reads or writes, by its name, as the walker writes
    /// them: `None` where [`Facts`] keeps the table's, from which `tables` is filled in.
    #[serde(default, rename = "tables")]
    written: HashMap<String, Option<TableInfo>>,
    #[serde(skip)]
    pub tables: HashMap<String, Arc<TableInfo>>,
    /// Each virtual table the statement reads or writes, which `tables` leaves out, by its name.
    #[serde(default)]
    pub virtual_tables: HashMap<String, VirtualTable>,
    /// Each table of the schema whose own schema calls a function whose code is the host's
    /// ([`Tree::host_calls`]), by the name its DDL spells: SQLite runs it as it writes a row of the
    /// table, and a CHECK's as `PRAGMA integrity_check` and `quick_check` check one.
    #[serde(default)]
    pub host_tables: HashMap<String, HostTable>,
    /// Each view the statement reads, which `tables` leaves out too, by the name its DDL spells.
    #[serde(default)]
    pub views: Vec<String>,
    /// Whether the statement, or a view it reads, calls a function whose code is the host's: one
    /// the host's connection registers, one its SQLite lists that the embedded one lacks, or one
    /// its schema calls that the embedded one lacks, each of which the replay stubs.
    #[serde(default)]
    pub host_calls: bool,
    /// Each other function it calls, in a view it reads too, that SQLite does not mark innocuous,
    /// as it marks a function with side effects, by its name, lowercased.
    #[serde(default)]
    pub unsafe_calls: Vec<String>,
    /// The schema's triggers, as SQLite parsed them.
    #[serde(default)]
    pub triggers: Vec<TriggerInfo>,
    /// The statement's PRAGMA, as SQLite read it; absent for any other statement.
    #[serde(default)]
    pub pragma: Option<PragmaInfo>,
    /// Absent when the statement prepared.
    #[serde(default)]
    pub error: Option<TreeError>,
    pub schema_errors: Vec<SchemaError>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TreeError {
    pub message: String,
    pub offset: i64,
    /// The length of what `offset` points at, where the serializer knows it; absent otherwise.
    #[serde(default)]
    pub length: Option<usize>,
    /// The function, as the statement spells it, that the embedded SQLite has and the host's
    /// SQLite does not list; `view` names the view that calls it, when one does. Each is absent
    /// where it names nothing.
    #[serde(default)]
    pub missing_function: Option<String>,
    #[serde(default)]
    pub view: Option<String>,
    /// The schema of a `schema.table` the statement reads, where the database has no such
    /// schema; absent otherwise.
    #[serde(default)]
    pub missing_schema: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(remote = "Self", rename_all = "camelCase", deny_unknown_fields)]
pub struct SchemaError {
    /// The DDL step that failed; absent where `function` is set.
    #[serde(default)]
    pub index: usize,
    /// Set when the failed step registered a host function rather than replaying DDL; absent
    /// otherwise.
    #[serde(default)]
    pub function: Option<String>,
    pub message: String,
}

/// A trigger of the schema: its table, as its DDL spells it, its timing (`before`, `after`, or
/// `instead` for one on a view) and its event (`insert`, `update` or `delete`).
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TriggerInfo {
    pub table: String,
    pub timing: String,
    pub event: String,
}

/// A virtual table: its module's name (`fts5`, `pragma_table_info`), as the DDL spells it, and
/// whether it is the module's own table, which SQLite makes for a module a statement calls by its
/// name (`json_each(…)`, `pragma_table_info`, `dbstat`), and no table of the schema.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct VirtualTable {
    pub module: String,
    pub eponymous: bool,
}

/// A table whose schema calls a function of the host's: in a default or a CHECK, which an INSERT or
/// an UPDATE runs; where `deletes`, in an index or a generated column, which a DELETE runs too; and
/// where `checks`, in a CHECK, an index or a generated column, which `PRAGMA integrity_check` and
/// `quick_check` run; and in each of `columns`, a VIRTUAL generated column, which SQLite computes
/// wherever a statement reads it, itself or through another VIRTUAL one (an upsert's DO UPDATE's
/// reads are [`Tree::host_calls`]: SQLite resolves it after the INSERT's tree is written).
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HostTable {
    pub deletes: bool,
    pub checks: bool,
    pub columns: Vec<String>,
}

impl HostTable {
    /// Whether writing a row of the table runs one: deleting it, or inserting or updating it.
    pub fn runs(&self, deleting: bool) -> bool {
        !deleting || self.deletes
    }
}

/// A PRAGMA: its name, lowercased and its schema left off, and whether it is given a value
/// (`PRAGMA x = v`, `PRAGMA x(v)`).
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PragmaInfo {
    pub name: String,
    pub value: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PublicColumn {
    pub name: String,
    #[serde(deserialize_with = "present")]
    pub declared: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PublicParam {
    #[serde(deserialize_with = "present")]
    pub name: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TableInfo {
    /// The table is temporary, so a table of the main schema may have its name.
    temp: bool,
    pub strict: bool,
    /// The table is WITHOUT ROWID: its primary key is its rows' key (libSQL's `vector_top_k` returns it).
    pub without_rowid: bool,
    #[serde(deserialize_with = "present")]
    pub rowid_alias: Option<String>,
    /// A NOT NULL, UNIQUE or PRIMARY KEY of the table is declared ON CONFLICT IGNORE: a write
    /// that breaks it, with no OR clause of its own, skips the row.
    pub ignores: bool,
    /// A NOT NULL of the table is declared ON CONFLICT IGNORE: a write of NULL to it, with no OR
    /// clause of its own, skips the row.
    pub ignores_null: bool,
    /// The PRIMARY KEY or a UNIQUE of the table is declared ON CONFLICT REPLACE: a write that
    /// breaks it, with no OR clause of its own, deletes the row it conflicts with.
    pub replaces: bool,
    /// The table's key is AUTOINCREMENT: an INSERT counts it in `sqlite_sequence`.
    pub autoincrement: bool,
    pub columns: Vec<ColumnInfo>,
    pub unique_keys: Vec<Vec<String>>,
    pub partial_keys: Vec<PartialKey>,
    /// The table's CHECKs, each over its own columns.
    pub checks: Vec<Node>,
}

/// A partial unique index: a key of the rows its WHERE keeps, alone.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PartialKey {
    pub columns: Vec<String>,
    /// Over the table's own columns, as a CHECK.
    #[serde(rename = "where")]
    pub where_: Node,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ColumnInfo {
    pub name: String,
    pub declared: String,
    pub affinity: String,
    pub not_null: bool,
    /// A CHECK of the table tests the column IS NOT NULL among its conjuncts, or a NOT NULL generated
    /// column is NULL wherever it is: a write of NULL fails.
    pub checked_not_null: bool,
    /// A generated column, which no INSERT writes.
    pub generated: bool,
    /// The column declares a DEFAULT other than the bare `NULL`, which an INSERT that leaves it out
    /// writes.
    pub has_default: bool,
    /// The key whose values the column holds ([`Key`]), `None` for none.
    #[serde(deserialize_with = "present")]
    pub key: Option<Key>,
}

/// The single-column PRIMARY KEY whose values a column holds: its own, or the one its foreign key
/// references, as `columnKey` in `csrc/reylo_sqlite.c` decides. Its table and column are as their
/// DDL spells them.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Key {
    pub table: String,
    pub column: String,
    /// The key column's affinity.
    pub affinity: String,
}

#[derive(Debug, Deserialize)]
#[serde(remote = "Self", rename_all = "camelCase", deny_unknown_fields)]
pub struct Sel {
    /// The walker's id for the arm, which names it as an aggregate's owner ([`Node::owner`]).
    pub id: u32,
    pub columns: Vec<Col>,
    /// The rows after the first of a multi-row VALUES, whose first row is `columns`; absent for
    /// any other SELECT.
    #[serde(default)]
    pub rows: Vec<Vec<Node>>,
    pub from: Vec<From>,
    #[serde(rename = "where", deserialize_with = "present")]
    pub where_: Option<Node>,
    pub group_by: Vec<Node>,
    #[serde(deserialize_with = "present")]
    pub having: Option<Node>,
    pub order_by: Vec<Node>,
    #[serde(deserialize_with = "present")]
    pub limit: Option<Node>,
    #[serde(deserialize_with = "present")]
    pub offset: Option<Node>,
    pub distinct: bool,
    pub aggregate: bool,
    pub values: bool,
    pub window: bool,
    /// The set operator between this arm and `prior`; both are absent from an arm with none
    /// before it.
    #[serde(default)]
    pub op: Option<String>,
    /// The arms before this one, which the walker lists beside it ([`Arms`]).
    #[serde(skip)]
    pub prior: Option<Box<Sel>>,
}

impl Sel {
    /// This arm and the arms before it, the last first, for a walk to take one after another, as
    /// SQLite's own walk does, where a walk into each `prior` would take a frame of stack for each.
    pub fn arms(&self) -> impl Iterator<Item = &Sel> {
        std::iter::successors(Some(self), |arm| arm.prior.as_deref())
    }

    /// Every expression of every arm, depth first, each with where it is in a view, if it is in
    /// one ([`Tree::each_node`]).
    fn each_node<'a>(&'a self, view: Option<InView<'a>>, f: &mut dyn FnMut(&'a Node, Option<InView<'a>>)) {
        for arm in self.arms() {
            arm.arm_nodes(&|_| view, view, f);
        }
    }

    /// A view's query: each of its result columns marked by its place, and the rest of it not.
    fn view_nodes<'a>(&'a self, view: InView<'a>, f: &mut dyn FnMut(&'a Node, Option<InView<'a>>)) {
        for arm in self.arms() {
            arm.arm_nodes(&|i| Some(InView { column: Some(i), ..view }), Some(view), f);
        }
    }

    /// One arm's expressions: its result columns where `column` places each, the rest where `view` does.
    fn arm_nodes<'a>(&'a self, column: &dyn Fn(usize) -> Option<InView<'a>>, view: Option<InView<'a>>, f: &mut dyn FnMut(&'a Node, Option<InView<'a>>)) {
        for (i, c) in self.columns.iter().enumerate() {
            c.expr.each_node(column(i), f);
        }
        for item in &self.from {
            if let Some(q) = &item.subquery {
                match (view, item.view) {
                    // A view the statement itself reads: its columns by their place.
                    (None, true) => q.view_nodes(InView { name: item.table.as_deref().unwrap_or(""), cursor: item.cursor, column: None, maybe: false }, f),
                    // A view a view reads, whose columns SQLite may leave out as it may the outer one's.
                    (Some(v), true) => q.each_node(Some(InView { maybe: true, ..v }), f),
                    _ => q.each_node(view, f),
                }
            }
            for n in item.args.iter().chain(&item.on) {
                n.each_node(view, f);
            }
        }
        for n in self.rows.iter().flatten().chain(&self.where_).chain(&self.group_by).chain(&self.having).chain(&self.limit).chain(&self.offset) {
            n.each_node(view, f);
        }
        // A view's ORDER BY, which SQLite may leave out.
        for n in &self.order_by {
            n.each_node(view.map(|v| InView { maybe: true, ..v }), f);
        }
    }
}

/// Where an expression is in a view the statement reads: the view as the statement names it, the
/// cursor the statement reads it by, and the place of the view's result column the expression is
/// in, or `None` in the rest of the view's query, which runs for every row it reads; `maybe` where
/// SQLite may run it or not, in a view that view reads or an ORDER BY of a view's.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct InView<'a> {
    pub name: &'a str,
    pub cursor: i64,
    pub column: Option<usize>,
    pub maybe: bool,
}

impl Tree {
    /// Every arm of every SELECT in the statement: [`Tree::each_node`] reaches each subquery an
    /// expression holds, and each arm here the subqueries of its FROM items.
    pub fn each_arm<'a>(&'a self, f: &mut dyn FnMut(&'a Sel)) {
        let mut pending: Vec<&Sel> = self.statement.iter().chain(&self.update_from).chain(&self.ddl_select).collect();
        self.each_node(&mut |n, _| pending.extend(n.select.as_deref()));
        while let Some(sel) = pending.pop() {
            for arm in sel.arms() {
                f(arm);
                pending.extend(arm.from.iter().filter_map(|item| item.subquery.as_deref()));
            }
        }
    }

    /// Every expression of the statement as SQLite resolved it, its views expanded, depth first:
    /// each with where it is in a view the statement reads, where it is in one.
    pub fn each_node<'a>(&'a self, f: &mut dyn FnMut(&'a Node, Option<InView<'a>>)) {
        for s in self.statement.iter().chain(&self.update_from).chain(&self.ddl_select) {
            s.each_node(None, f);
        }
        for c in self.returning.iter().flatten() {
            c.expr.each_node(None, f);
        }
        if let Some(dml) = &self.dml {
            let upserts = dml.upserts.iter().flat_map(|u| u.set.iter().map(|s| &s.expr).chain(&u.where_));
            for n in dml.values.iter().flatten().chain(dml.set.iter().map(|s| &s.expr)).chain(&dml.where_).chain(upserts) {
                n.each_node(None, f);
            }
        }
    }
}

impl Node {
    fn each_node<'a>(&'a self, view: Option<InView<'a>>, f: &mut dyn FnMut(&'a Node, Option<InView<'a>>)) {
        f(self, view);
        if let Some(q) = &self.select {
            q.each_node(view, f);
        }
        for child in self.left.iter().chain(&self.right).chain(&self.filter_where) {
            child.each_node(view, f);
        }
        for child in self.list.iter().chain(&self.args).chain(&self.order_by).chain(&self.partition_by) {
            child.each_node(view, f);
        }
    }
}

/// A compound's arms drop one after another, not each inside the next, so a compound of any
/// number of arms takes no more stack than one (`crate::stack`).
impl Drop for Sel {
    fn drop(&mut self) {
        let mut prior = self.prior.take();
        while let Some(mut arm) = prior {
            prior = arm.prior.take();
        }
    }
}

impl<'de> Deserialize<'de> for Sel {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_any(Arms).map(|sel| *sel)
    }
}

/// A SELECT: one arm's object, or a compound's arms, the last first, which the walker lists side
/// by side, as SQLite walks them, rather than each inside the next, so that the tree nests no
/// deeper for a subquery in whichever arm reads it; they are chained back through `prior`.
struct Arms;

// Boxed as it is read: an unoptimized build gives every frame that holds a `Sel` by value room
// for it, and the frames of a SELECT's reading are on the stack for each SELECT it nests.
impl<'de> Visitor<'de> for Arms {
    type Value = Box<Sel>;

    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("an object, or a list of objects")
    }

    fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Box<Sel>, A::Error> {
        Sel::deserialize(MapAccessDeserializer::new(map)).map(Box::new)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Box<Sel>, A::Error> {
        let mut arms = Vec::new();
        while let Some(Arm(arm)) = seq.next_element()? {
            arms.push(arm);
        }
        let last = arms.into_iter().rev().reduce(|prior, mut arm| {
            arm.prior = Some(prior);
            arm
        });
        last.ok_or_else(|| de::Error::invalid_length(0, &self))
    }
}

/// One arm of a compound, an object.
struct Arm(Box<Sel>);

impl<'de> Deserialize<'de> for Arm {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Sel::deserialize(d).map(|arm| Arm(Box::new(arm)))
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Col {
    #[serde(deserialize_with = "present")]
    pub name: Option<String>,
    pub named: bool,
    pub expr: Node,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct From {
    pub cursor: i64,
    /// A table by the name its DDL spells, whatever case the statement writes it in, and a
    /// table-valued function by its module's name; a view, a WITH query or a subquery as written.
    #[serde(deserialize_with = "present")]
    pub table: Option<String>,
    #[serde(deserialize_with = "present")]
    pub alias: Option<String>,
    /// On the nullable side of an outer join.
    pub outer: bool,
    /// Joined by a RIGHT or FULL JOIN, which keeps the rows of the side before it that match nothing.
    pub right: bool,
    /// Before a RIGHT or FULL JOIN, which null-extends it.
    pub left_of_right: bool,
    pub tab_func: bool,
    /// A table-valued function's arguments (`json_each(:ids)`); empty for anything else.
    pub args: Vec<Node>,
    /// For libSQL's `vector_top_k('docs_emb', …)`, the table whose rows the index it names holds,
    /// which `tables` describes; `None` where the index is not written as a string or names no index.
    #[serde(deserialize_with = "present")]
    pub vector_table: Option<String>,
    pub cte: bool,
    /// A recursive WITH query's read of itself, inside the query, which has no subquery of its own.
    pub recursive: bool,
    pub view: bool,
    #[serde(rename = "virtual")]
    pub virtual_: bool,
    #[serde(deserialize_with = "present")]
    pub subquery: Option<Box<Sel>>,
    #[serde(deserialize_with = "present")]
    pub on: Option<Node>,
}

/// An INSERT, an UPDATE (`kind` `update`, or `upsert` for an upsert's DO UPDATE) or a DELETE: each
/// kind's members are required by [`Members`], and absent from the other kinds.
#[derive(Debug, Deserialize)]
#[serde(remote = "Self", rename_all = "camelCase", deny_unknown_fields)]
pub struct Dml {
    pub kind: String,
    pub table: String,
    // An INSERT's and an UPDATE's.
    #[serde(default)]
    pub on_error: String,
    // An INSERT's.
    /// Each ON CONFLICT clause, in the order SQLite tries them.
    #[serde(default)]
    pub upserts: Vec<Upsert>,
    /// The target column per value position; `None` where SQLite could not name one.
    #[serde(default)]
    pub columns: Vec<Option<String>>,
    #[serde(default)]
    pub values: Option<Vec<Node>>,
    /// 1 for one VALUES row, the row count for a multi-row VALUES (whose rows are `statement`'s),
    /// -1 for a SELECT source.
    #[serde(default)]
    pub rows: i64,
    // An UPDATE's.
    #[serde(default)]
    pub set: Vec<SetItem>,
    // An UPDATE's and a DELETE's.
    #[serde(rename = "where", default)]
    pub where_: Option<Node>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Upsert {
    pub do_update: bool,
    pub set: Vec<SetItem>,
    #[serde(rename = "where", deserialize_with = "present")]
    pub where_: Option<Node>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetItem {
    #[serde(deserialize_with = "present")]
    pub column: Option<String>,
    pub expr: Node,
}

/// One expression node. `op` names the kind; `op`, `aff`, `outerOn` and `innerOn` are every node's,
/// `indexed` any node's where it holds, and the members after them belong to some kinds only,
/// absent from the others: [`Members`] requires the ones a node's kind always has.
#[derive(Debug, Deserialize)]
#[serde(remote = "Self", rename_all = "camelCase", deny_unknown_fields)]
pub struct Node {
    pub op: String,
    /// `sqlite3ExprAffinity`: integer, real, text, blob, numeric or none.
    pub aff: String,
    /// A WHERE term that came from an outer join's ON clause, which SQLite moves into the WHERE:
    /// it restricts the join's right side (the cursor `join`, present with it) and removes no row.
    pub outer_on: bool,
    #[serde(default)]
    pub join: i64,
    /// A WHERE term that came from an inner join's ON clause, whose right side `join` is too.
    pub inner_on: bool,
    /// SQLite may read the expression's value from an index on it, an expression the index keeps
    /// or an indexed VIRTUAL column's, rather than compute it (`sqlite3IndexedExprLookup`): the
    /// value as the index stored it, with no JSON subtype.
    #[serde(default)]
    pub indexed: bool,
    // A column's (`column`), and `index` a variable's and a select_column's too. A column SQLite
    // resolved to no table has `table` null and nothing after `register`; a rowid read by no
    // declared column has no `declared` and no `coll`.
    #[serde(default)]
    pub cursor: i64,
    #[serde(default)]
    pub index: i64,
    #[serde(default)]
    pub table: Option<String>,
    #[serde(default)]
    pub column: Option<String>,
    #[serde(default)]
    pub declared: Option<String>,
    /// A column's, and a cast's: the affinity it converts to.
    #[serde(default)]
    pub affinity: Option<String>,
    #[serde(default)]
    pub not_null: bool,
    #[serde(default)]
    pub rowid: bool,
    #[serde(default)]
    pub outer: bool,
    /// The column's table is STRICT.
    #[serde(default)]
    pub strict: bool,
    /// The column is generated.
    #[serde(default)]
    pub generated: bool,
    /// The column is VIRTUAL and computed by a function or from another generated column: its
    /// value, computed where it is read, may carry the JSON subtype.
    #[serde(default)]
    pub subtype: bool,
    /// The column is a view's, as a write through the view's INSTEAD OF trigger reads it.
    #[serde(default)]
    pub view: bool,
    /// Where the column is one a qualified `t.*` yields beside a later RIGHT or FULL JOIN's USING
    /// (or NATURAL), which SQLite reads as t's own from 3.54: the columns every earlier release
    /// reads the merged value from instead, each a column reference of its own.
    #[serde(default)]
    pub merged_from: Vec<Node>,
    /// The column of the row the statement wrote, as its RETURNING reads it: from the registers
    /// that hold the row, with no cursor (`cursor` is -1, which no FROM item has).
    #[serde(default)]
    pub register: bool,
    /// The column's collation, which a comparison with it uses where the column decides.
    #[serde(default)]
    pub coll: Option<String>,
    /// The key whose values the column holds ([`Key`]); `None` for none, and for the rowid of a
    /// table with no `INTEGER PRIMARY KEY`. Boxed, as every node carries the member and few have one.
    #[serde(default)]
    pub key: Option<Box<Key>>,
    // A variable's and a function's.
    #[serde(default)]
    pub name: Option<String>,
    /// A function's: the byte its name starts at in the statement SQLite prepared; absent where
    /// the call is a view's, whose text is the view's own, or SQLite keeps no offset for it (a
    /// join's ON term).
    #[serde(default)]
    pub at: Option<usize>,
    // A literal's.
    #[serde(default)]
    pub value: Option<String>,
    // A function's.
    #[serde(default)]
    pub agg: bool,
    /// An aggregate's: the arm whose rows it reads, by its [`Sel::id`], as SQLite resolved it: the
    /// innermost whose FROM items its arguments, ORDER BY or FILTER read, or the one it is written
    /// in where they read none. `None` where the walker could not place it.
    #[serde(default)]
    pub owner: Option<u32>,
    /// A window call, or an aggregate with a FILTER, which SQLite holds as a window as well.
    #[serde(default)]
    pub window: bool,
    /// A window call: one with an OVER clause, which has every member from `partition_by` to
    /// `filter`.
    #[serde(default)]
    pub over: bool,
    #[serde(default)]
    pub distinct: bool,
    /// A call whose value turns on its arguments alone, wherever and however often SQLite
    /// computes it in one run of the statement: of a function SQLite builds in, or an extension
    /// the engine knows has, that is marked constant and is not the clock's, which SQLite reads
    /// again at each step. Never one the host registers, nor an aggregate's or a window call's.
    #[serde(default)]
    pub pure: bool,
    #[serde(default)]
    pub args: Vec<Node>,
    /// An aggregate's own ORDER BY, absent where it has none, or a window call's.
    #[serde(default)]
    pub order_by: Vec<Node>,
    /// A window call's PARTITION BY.
    #[serde(default)]
    pub partition_by: Vec<Node>,
    /// A window call's frame: where it starts (`unbounded`, which is UNBOUNDED PRECEDING,
    /// `preceding`, `current` or `following`) and ends (`unbounded` is UNBOUNDED FOLLOWING), and
    /// what it excludes (`no`, `current`, `group` or `ties`), a named window's included.
    #[serde(default)]
    pub frame_start: Option<String>,
    #[serde(default)]
    pub frame_end: Option<String>,
    #[serde(default)]
    pub exclude: Option<String>,
    /// A window call with a FILTER.
    #[serde(default)]
    pub filter: bool,
    /// What a FILTER keeps, an aggregate's as well as a window call's; absent where there is none.
    #[serde(default)]
    pub filter_where: Option<Box<Node>>,
    // The operands: `left` a cast's, an IN's, a BETWEEN's, a CASE's, a row value's and a
    // select_column's, null where it has none; `list` an IN's (or `select`), a BETWEEN's, a CASE's
    // and a row value's; `select` a subquery's. Any other operator writes the operands it has.
    #[serde(default)]
    pub left: Option<Box<Node>>,
    #[serde(default)]
    pub right: Option<Box<Node>>,
    #[serde(default)]
    pub list: Vec<Node>,
    #[serde(default)]
    pub select: Option<Box<Sel>>,
}

/// An object whose members turn on its kind, which its struct, holding every kind's members, cannot
/// require: once it is read, each member [`Members::required`] names must have been in it.
trait Members: Sized {
    /// The struct's own reader, which `#[serde(remote = "Self")]` derives.
    fn read<'de, D: Deserializer<'de>>(d: D) -> Result<Self, D::Error>;
    /// What it is, for a message: `a column node`.
    fn kind(&self) -> String;
    /// The members an object of its kind always has.
    fn required(&self) -> Vec<&'static str>;
}

impl Members for Tree {
    fn read<'de, D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Tree::deserialize(d)
    }
    fn kind(&self) -> String {
        "the tree of a statement that prepared".into()
    }
    fn required(&self) -> Vec<&'static str> {
        if self.error.is_some() { Vec::new() } else { vec!["replay", "statement", "dml", "updateFrom", "returning", "columns", "params", "readonly", "ddlSelect", "tables", "virtualTables", "hostTables", "views", "hostCalls", "unsafeCalls", "triggers", "pragma"] }
    }
}

impl Members for SchemaError {
    fn read<'de, D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        SchemaError::deserialize(d)
    }
    fn kind(&self) -> String {
        "a failed DDL step".into()
    }
    fn required(&self) -> Vec<&'static str> {
        if self.function.is_some() { Vec::new() } else { vec!["index"] }
    }
}

impl Members for Dml {
    fn read<'de, D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Dml::deserialize(d)
    }
    fn kind(&self) -> String {
        format!("a write of kind `{}`", self.kind)
    }
    fn required(&self) -> Vec<&'static str> {
        match self.kind.as_str() {
            "insert" => vec!["onError", "upserts", "columns", "values", "rows"],
            "update" | "upsert" => vec!["onError", "set", "where"],
            "delete" => vec!["where"],
            _ => Vec::new(),
        }
    }
}

impl Members for Node {
    fn read<'de, D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Node::deserialize(d)
    }
    fn kind(&self) -> String {
        format!("a `{}` node", self.op)
    }
    fn required(&self) -> Vec<&'static str> {
        let mut members = Vec::new();
        if self.outer_on || self.inner_on {
            members.push("join");
        }
        match self.op.as_str() {
            "column" => {
                members.extend(["cursor", "index", "table", "register"]);
                if self.table.is_some() {
                    members.extend(["column", "affinity", "notNull", "rowid", "outer", "strict", "view", "generated", "subtype", "key"]);
                }
            }
            "variable" => members.extend(["name", "index"]),
            "integer" | "float" | "string" | "blob" | "truefalse" | "id" => members.push("value"),
            "function" => {
                members.extend(["name", "agg", "window", "over", "distinct", "pure", "args"]);
                if self.agg {
                    members.push("owner");
                }
                if self.over {
                    members.extend(["partitionBy", "orderBy", "frameStart", "frameEnd", "exclude", "filter"]);
                }
            }
            "cast" => members.extend(["affinity", "left"]),
            "in" => members.push("left"),
            "between" | "case" | "vector" => members.extend(["left", "list"]),
            "select" | "exists" => members.push("select"),
            "select_column" => members.extend(["index", "left"]),
            _ => {}
        }
        members
    }
}

macro_rules! read_with_members {
    ($($t:ty),*) => {$(
        impl<'de> Deserialize<'de> for $t {
            fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                d.deserialize_map(Checked(PhantomData))
            }
        }
    )*};
}
read_with_members!(Tree, SchemaError, Dml, Node);

/// Reads an object through [`Members::read`], noting each member's name, then refuses it if a
/// member [`Members::required`] names was not among them.
struct Checked<T>(PhantomData<T>);

impl<'de, T: Members> Visitor<'de> for Checked<T> {
    type Value = T;

    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("an object")
    }

    fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<T, A::Error> {
        let mut seen = Vec::new();
        let value = T::read(MapAccessDeserializer::new(Noting { map, seen: &mut seen }))?;
        match value.required().into_iter().find(|member| !seen.iter().any(|s| s == member)) {
            Some(member) => Err(de::Error::custom(format!("missing field `{member}` of {}", value.kind()))),
            None => Ok(value),
        }
    }
}

/// A map's entries, as they are, with each key's name noted.
struct Noting<'a, A> {
    map: A,
    seen: &'a mut Vec<String>,
}

impl<'de, A: MapAccess<'de>> MapAccess<'de> for Noting<'_, A> {
    type Error = A::Error;

    fn next_key_seed<K: DeserializeSeed<'de>>(&mut self, seed: K) -> Result<Option<K::Value>, A::Error> {
        let Some(key) = self.map.next_key::<String>()? else { return Ok(None) };
        let read = seed.deserialize(<&str as IntoDeserializer<'de, A::Error>>::into_deserializer(key.as_str()))?;
        self.seen.push(key);
        Ok(Some(read))
    }

    fn next_value_seed<V: DeserializeSeed<'de>>(&mut self, seed: V) -> Result<V::Value, A::Error> {
        self.map.next_value_seed(seed)
    }
}

/// The tree's version, refused unless it is [`TREE_VERSION`].
fn tree_version<'de, D: Deserializer<'de>>(d: D) -> Result<u32, D::Error> {
    let version = u32::deserialize(d)?;
    if version != TREE_VERSION {
        return Err(de::Error::custom(format!("the tree is of version {version}, and this engine reads version {TREE_VERSION}")));
    }
    Ok(version)
}

/// A member the walker always writes, null or not. Serde reads a missing `Option` as `None`, unless
/// a function of the member's own reads it, as this one does, changing nothing else.
fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<Option<T>, D::Error> {
    Option::<T>::deserialize(d)
}

extern "C" {
    fn reylo_sqlite_analyze(ddl: *const *const c_char, n: c_int, sql: *const c_char, sent: *const c_char, functions: *const *const c_char, arities: *const c_int, n_functions: c_int, host: *const *const c_char, host_arities: *const c_int, host_kinds: *const c_char, n_host: c_int, kept: Option<extern "C" fn(*const c_void, c_int, *const c_char) -> c_int>, facts: *const c_void) -> *mut c_char;
    fn reylo_sqlite_free(p: *mut c_char);
    fn reylo_sqlite_version() -> *const c_char;
    fn reylo_sqlite_method_index(ddl: *const c_char) -> c_int;
    #[cfg(test)]
    fn reylo_sqlite_replays(kept: *mut c_int, open: *mut c_int, built: *mut c_int) -> c_int;
}

/// Whether `ddl` is an index of an access method SQLite doesn't have, as Turso's own engine writes
/// them (`CREATE INDEX docs_fts ON docs USING fts (body)`), read by SQLite's own tokenizer: the rows
/// the replay leaves out without a word, and the only ones a host may read a schema past.
pub fn method_index(ddl: &str) -> bool {
    let Ok(ddl) = CString::new(ddl) else { return false };
    // The tokenizer only reads the text, which outlives the call.
    unsafe { reylo_sqlite_method_index(ddl.as_ptr()) != 0 }
}

/// The version of the embedded SQLite, as `3.54.1`: the one that prepares every statement the
/// engine types, whichever SQLite reads the database file or runs the statement.
pub fn version() -> &'static str {
    // A string constant of the library.
    unsafe { CStr::from_ptr(reylo_sqlite_version()) }.to_str().unwrap_or_default()
}

/// A function the host's SQLite lists (`pragma_function_list`): its name, its argument count as
/// SQLite keeps it (-1 for any number) and its kind, `s` for a scalar, `a` for an aggregate, `w`
/// for a window function.
pub type Listed<'a> = (&'a str, i32, char);

/// What the schema says of the tables of the last few replays, by each replay's number, the one used
/// last at the end. The walker writes a table's facts, its CHECKs' expressions among them, once for
/// all the statements prepared on a replay: a schema that changes is replayed under another number,
/// so nothing here is ever out of date.
struct Facts(RefCell<Vec<(i32, HashMap<String, Arc<TableInfo>>)>>);

impl Facts {
    /// How many replays' facts are kept: as many as the walker keeps replays (`MAX_REPLAYS`). It
    /// writes again whatever is not here, so the number bounds the memory alone.
    const KEPT: usize = 4;

    /// The walker's question of each table: whether its facts are here.
    extern "C" fn kept(facts: *const c_void, replay: c_int, table: *const c_char) -> c_int {
        // `analyze_held` passes itself, and the walker a name that ends in a NUL, for the call alone.
        let (facts, table) = unsafe { (&*facts.cast::<Facts>(), CStr::from_ptr(table)) };
        facts.0.borrow().iter().any(|(number, tables)| *number == replay && tables.contains_key(&*table.to_string_lossy())) as c_int
    }

    /// Fills in the tree's tables: keeps those the walker wrote, but for a temporary one, and takes
    /// the rest from those kept.
    fn settle(&self, tree: &mut Tree) -> Result<(), String> {
        if tree.written.is_empty() {
            return Ok(());
        }
        let mut replays = self.0.borrow_mut();
        let (_, mut kept) = match replays.iter().position(|(number, _)| *number == tree.replay) {
            Some(at) => replays.remove(at),
            None => (tree.replay, HashMap::new()),
        };
        for (name, info) in std::mem::take(&mut tree.written) {
            let info = match info.map(Arc::new) {
                Some(info) => {
                    if !info.temp {
                        kept.insert(name.clone(), info.clone());
                    }
                    info
                }
                None => kept.get(&name).cloned().ok_or_else(|| format!("the embedded SQLite's answer left out the table {name}"))?,
            };
            tree.tables.insert(name, info);
        }
        if replays.len() == Self::KEPT {
            replays.remove(0);
        }
        replays.push((tree.replay, kept));
        Ok(())
    }
}

/// Prepares `sql` against the schema `ddl` inside the embedded SQLite and returns what it resolved.
/// `functions` are the host's own scalar functions, by name and argument count (-1 for any): the
/// replay registers a stub for each, so a statement that calls one prepares. `host` is every
/// function the host's SQLite has, when the host could list them: the replay registers a stub for
/// one the embedded build has no function of that name for, and the prepare refuses a call to one
/// the embedded build has and the host does not. `sent` is the statement as the application runs it,
/// whose text names the columns.
pub fn analyze(ddl: &[String], sql: &str, sent: &str, functions: &[(&str, i32)], host: Option<&[Listed]>) -> Result<Tree, String> {
    analyze_held(&REPLAYS.lock().unwrap_or_else(|e| e.into_inner()), ddl, sql, sent, functions, host)
}

/// [`analyze`], with [`REPLAYS`] held.
fn analyze_held(facts: &Facts, ddl: &[String], sql: &str, sent: &str, functions: &[(&str, i32)], host: Option<&[Listed]>) -> Result<Tree, String> {
    let owned: Vec<CString> = ddl.iter().map(|d| CString::new(d.replace('\0', " ")).unwrap()).collect();
    let pointers: Vec<*const c_char> = owned.iter().map(|c| c.as_ptr()).collect();
    let names: Vec<CString> = functions.iter().map(|(n, _)| CString::new(n.replace('\0', " ")).unwrap()).collect();
    let name_pointers: Vec<*const c_char> = names.iter().map(|c| c.as_ptr()).collect();
    let arities: Vec<c_int> = functions.iter().map(|(_, a)| *a as c_int).collect();
    let listed = host.unwrap_or_default();
    let host_names: Vec<CString> = listed.iter().map(|(n, _, _)| CString::new(n.replace('\0', " ")).unwrap()).collect();
    let host_pointers: Vec<*const c_char> = host_names.iter().map(|c| c.as_ptr()).collect();
    let host_arities: Vec<c_int> = listed.iter().map(|(_, a, _)| *a as c_int).collect();
    let host_kinds: Vec<c_char> = listed.iter().map(|(_, _, k)| if k.is_ascii() { *k as u8 as c_char } else { b's' as c_char }).collect();
    let n_host = if host.is_some() { listed.len() as c_int } else { -1 };
    let sql = CString::new(sql.replace('\0', " ")).map_err(|e| e.to_string())?;
    let sent = CString::new(sent.replace('\0', " ")).map_err(|e| e.to_string())?;
    let json = unsafe {
        let p = reylo_sqlite_analyze(pointers.as_ptr(), pointers.len() as c_int, sql.as_ptr(), sent.as_ptr(), name_pointers.as_ptr(), arities.as_ptr(), name_pointers.len() as c_int, host_pointers.as_ptr(), host_arities.as_ptr(), host_kinds.as_ptr(), n_host, Some(Facts::kept), (facts as *const Facts).cast());
        if p.is_null() {
            return Err("the embedded SQLite returned nothing".into());
        }
        let text = CStr::from_ptr(p).to_string_lossy().into_owned();
        reylo_sqlite_free(p);
        text
    };
    let mut tree = parse(&json)?;
    facts.settle(&mut tree)?;
    Ok(tree)
}

/// The walker's answer as a [`Tree`], or why it is not one: a member missing or not declared names it.
fn parse(json: &str) -> Result<Tree, String> {
    // The tree nests as deeply as the statement, which SQLite bounds at 1,000 levels of an
    // expression (SQLITE_MAX_EXPR_DEPTH) and the walker at as many nested SELECTs, past
    // serde_json's default limit of 128; the engine's stack has the room for both at once (`crate::stack`).
    let mut reader = serde_json::Deserializer::from_str(json);
    reader.disable_recursion_limit();
    <Tree as Deserialize>::deserialize(&mut reader).map_err(|e| format!("the embedded SQLite's answer did not parse: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    /// A prepared statement's tree, `select a from t`, as the walker writes it.
    fn tree() -> Value {
        let column = json!({ "op": "column", "aff": "none", "outerOn": false, "innerOn": false, "cursor": 0, "index": 0, "register": false, "table": "t", "column": "a", "declared": "", "affinity": "blob", "coll": "BINARY", "notNull": false, "rowid": false, "generated": false, "subtype": false, "outer": false, "strict": false, "view": false, "key": null });
        let from = json!({ "cursor": 0, "table": "t", "alias": null, "outer": false, "right": false, "leftOfRight": false, "tabFunc": false, "args": [], "vectorTable": null, "cte": false, "recursive": false, "view": false, "virtual": false, "subquery": null, "on": null });
        let statement = json!({ "id": 1, "columns": [{ "name": "a", "named": false, "expr": column }], "from": [from], "where": null, "groupBy": [], "having": null, "orderBy": [], "limit": null, "offset": null, "distinct": false, "aggregate": false, "values": false, "window": false });
        json!({ "version": TREE_VERSION, "replay": 1, "statement": statement, "dml": null, "updateFrom": null, "returning": null, "ddlSelect": null, "columns": [{ "name": "a", "declared": null }], "params": [], "readonly": true, "tables": {}, "virtualTables": {}, "hostTables": {}, "views": [], "hostCalls": false, "unsafeCalls": [], "triggers": [], "pragma": null, "schemaErrors": [] })
    }

    fn read(tree: &Value) -> Result<Tree, String> {
        parse(&tree.to_string())
    }

    #[test]
    fn a_member_the_walker_always_writes_is_required_and_one_it_does_not_is_refused() {
        assert!(read(&tree()).is_ok());
        // A column reference's outer-join mark, which a default would read as `false`.
        let mut t = tree();
        t["statement"]["columns"][0]["expr"].as_object_mut().unwrap().remove("outer");
        assert!(read(&t).unwrap_err().contains("missing field `outer` of a `column` node"), "{:?}", read(&t));
        // And the key its values are, which a default would read as none: as unsound as a key it is not.
        let mut t = tree();
        t["statement"]["columns"][0]["expr"].as_object_mut().unwrap().remove("key");
        assert!(read(&t).unwrap_err().contains("missing field `key` of a `column` node"), "{:?}", read(&t));
        // Every node's own, and a FROM item's.
        for (at, member) in [("/statement/columns/0/expr", "outerOn"), ("/statement/from/0", "outer"), ("/statement", "where"), ("", "readonly"), ("", "schemaErrors")] {
            let mut t = tree();
            t.pointer_mut(at).unwrap().as_object_mut().unwrap().remove(member);
            assert!(read(&t).unwrap_err().contains(&format!("`{member}`")), "{member}: {:?}", read(&t));
        }
        // A member no struct declares.
        let mut t = tree();
        t["statement"]["columns"][0]["expr"]["canBeNull"] = json!(true);
        assert!(read(&t).unwrap_err().contains("unknown field `canBeNull`"), "{:?}", read(&t));
        // A column SQLite resolved to no table has no member after `register`.
        let mut t = tree();
        t["statement"]["columns"][0]["expr"] = json!({ "op": "column", "aff": "none", "outerOn": false, "innerOn": false, "cursor": 0, "index": 0, "table": null, "register": false });
        assert!(read(&t).is_ok());
        // A failed statement's tree has no statement.
        assert!(read(&json!({ "version": TREE_VERSION, "error": { "message": "no such table: x", "offset": 14 }, "schemaErrors": [] })).is_ok());
    }

    /// The replays' upkeep: how many may be kept, how many are, how many connections they hold
    /// open, and how many were built.
    struct Replays {
        bound: i32,
        kept: i32,
        open: i32,
        built: i32,
    }

    /// Read with [`REPLAYS`] held, as every test of the replays holds it throughout, so that no other
    /// test's statement builds or drops one in between.
    fn replays(_held: &Facts) -> Replays {
        let (mut kept, mut open, mut built) = (0, 0, 0);
        let bound = unsafe { reylo_sqlite_replays(&mut kept, &mut open, &mut built) };
        Replays { bound, kept, open, built }
    }

    fn ddl(steps: &[&str]) -> Vec<String> {
        steps.iter().map(|s| s.to_string()).collect()
    }

    fn names(t: &Tree) -> Vec<&str> {
        t.columns.iter().map(|c| c.name.as_str()).collect()
    }

    #[test]
    fn schemas_taken_in_turn_keep_their_replays_and_one_past_the_bound_closes_the_oldest() {
        let held = REPLAYS.lock().unwrap_or_else(|e| e.into_inner());
        let run = |ddl: &[String], sql: &str| analyze_held(&held, ddl, sql, sql, &[], None).unwrap();
        // A's virtual tables are disconnected as its replay closes.
        let a = ddl(&["create table turn_a (x integer not null)", "create virtual table turn_ft using fts5(body)", "create virtual table turn_box using rtree(id, x0, x1)"]);
        let b = ddl(&["create table turn_b (y text)"]);
        let before = replays(&held);
        for _ in 0..3 {
            assert!(run(&a, "select x from turn_a").error.is_none());
            assert!(run(&b, "select y from turn_b").error.is_none());
        }
        let after = replays(&held);
        assert_eq!(after.built - before.built, 2, "A and B, each built once");
        // As many schemas again as may be kept: each is built, the replay used longest ago is
        // closed to make room for it, and no connection outlives its replay.
        let turns: Vec<Vec<String>> = (0..after.bound).map(|i| ddl(&[&format!("create table turn_{i} (z)")])).collect();
        let turn = |i: usize| run(&turns[i], &format!("select z from turn_{i}"));
        for i in 0..turns.len() {
            assert!(turn(i).error.is_none());
            let now = replays(&held);
            assert!(now.kept <= now.bound && now.kept == now.open, "{} kept, {} open, {} at most", now.kept, now.open, now.bound);
        }
        let full = replays(&held);
        assert_eq!((full.kept, full.built - after.built), (full.bound, full.bound), "each built, and as many kept as may be");
        // The first is used again, so A, closed by now, is built again in the place of the second.
        assert!(turn(0).error.is_none());
        assert!(run(&a, "select x from turn_a").error.is_none());
        assert!(turn(0).error.is_none());
        assert_eq!(replays(&held).built - full.built, 1, "A built again, and the first kept");
        assert!(turn(1).error.is_none());
        assert_eq!(replays(&held).built - full.built, 2, "the second closed");
    }

    #[test]
    fn a_call_is_pure_where_its_function_is_marked_constant_and_reads_no_clock() {
        let schema = ddl(&["create table pure_t (a text, b blob)"]);
        let calls = |sql: &str, functions: &[(&str, i32)], host: Option<&[Listed]>| -> Vec<(String, bool)> {
            let t = analyze(&schema, sql, sql, functions, host).unwrap();
            assert!(t.error.is_none(), "{sql}: {:?}", t.error);
            t.statement.as_ref().unwrap().columns.iter().map(|c| (c.expr.name.clone().unwrap_or_default(), c.expr.pure)).collect()
        };
        let pure = |sql: &str| calls(sql, &[], None);
        // SQLite's own, marked constant: the operators and the shorthand it parses to calls too.
        assert_eq!(
            pure("select lower(a), unhex(a), unhex(a, ' '), unistr(a), if(a, 1, 2), coalesce(a, 1), likely(a), max(a, 1), a -> '$', a like 'x', abs(1), pi() from pure_t"),
            [("lower", true), ("unhex", true), ("unhex", true), ("unistr", true), ("if", true), ("coalesce", true), ("likely", true), ("max", true), ("->", true), ("like", true), ("abs", true), ("pi", true)].map(|(n, p)| (n.to_string(), p))
        );
        // The clock's, which SQLite marks constant but reads the time for again at each step, its
        // shorthand, what it marks as changing between statements, and what it marks volatile.
        assert_eq!(
            pure("select date('now'), strftime('%f', a), timediff('now', a), current_timestamp, sqlite_version(), random(), randomblob(1), changes(), last_insert_rowid() from pure_t"),
            [("date", false), ("strftime", false), ("timediff", false), ("current_timestamp", false), ("sqlite_version", false), ("random", false), ("randomblob", false), ("changes", false), ("last_insert_rowid", false)].map(|(n, p)| (n.to_string(), p))
        );
        // An aggregate's and a window call's value is its rows'.
        assert_eq!(pure("select max(a), count(*), row_number() over (), max(a) over () from pure_t").into_iter().map(|(_, p)| p).collect::<Vec<_>>(), [false; 4]);
        // An extension's flags say it of a function of its own.
        assert_eq!(
            pure("select a regexp 'x', regexp_substr(a, 'x'), uuid_blob(a), vector32('[1]'), uuid4() from pure_t"),
            [("regexp", true), ("regexp_substr", true), ("uuid_blob", true), ("vector32", true), ("uuid4", false)].map(|(n, p)| (n.to_string(), p))
        );
        // A function the host registers is its code, in a built-in's place too, for the argument
        // count it takes.
        assert_eq!(calls("select lower(a), lower(a, 1), app_fn(a) from pure_t", &[("lower", 2), ("app_fn", 1)], None), [("lower", true), ("lower", false), ("app_fn", false)].map(|(n, p)| (n.to_string(), p)));
        assert_eq!(calls("select lower(a), upper(a) from pure_t", &[("lower", -1)], None), [("lower", false), ("upper", true)].map(|(n, p)| (n.to_string(), p)));
        let host: [Listed; 2] = [("lower", 1, 'S'), ("upper", 1, 's')];
        assert_eq!(calls("select lower(a), upper(a) from pure_t", &[], Some(&host)), [("lower", false), ("upper", true)].map(|(n, p)| (n.to_string(), p)));
    }

    #[test]
    fn a_table_s_facts_are_read_once_and_only_for_its_own_schema() {
        let held = REPLAYS.lock().unwrap_or_else(|e| e.into_inner());
        let run = |ddl: &[String], sql: &str| analyze_held(&held, ddl, sql, sql, &[], None).unwrap();
        let schema = |checks: &str| ddl(&[&format!("create table once_t (id integer primary key, state text{checks})"), "create table once_u (id integer primary key, t integer references once_t)"]);
        let listed = schema(" check (state in ('open', 'shut'))");
        let first = run(&listed, "select state from once_t").tables;
        assert_eq!((first.len(), first["once_t"].checks.len()), (1, 1));
        // A write of a table that a read came to first: it has the keys its values are.
        let written = run(&listed, "insert into once_t (id, state) select t, 'open' from once_u").tables;
        assert!(Arc::ptr_eq(&first["once_t"], &written["once_t"]));
        let key = |table: &str, column: usize| written[table].columns[column].key.as_ref().map(|k| (k.table.clone(), k.column.clone()));
        assert_eq!(key("once_t", 0), Some(("once_t".into(), "id".into())));
        assert_eq!(key("once_t", 1), None);
        assert_eq!(key("once_u", 1), Some(("once_t".into(), "id".into())));
        // The same table's name in a schema with another CHECK, and in the first again.
        assert!(run(&schema(""), "select state from once_t").tables["once_t"].checks.is_empty());
        assert!(Arc::ptr_eq(&first["once_t"], &run(&listed, "select id from once_t where state = 'open'").tables["once_t"]));
        // A temporary table of a main one's name, each read after the other.
        let both = ddl(&["create table once_b (state text check (state = 'open'))", "create temp table once_b (state text)"]);
        assert_eq!(["main", "temp", "main", "temp"].map(|s| run(&both, &format!("select state from {s}.once_b")).tables["once_b"].checks.len()), [1, 0, 1, 0]);
        // The replay closed to make room for others, and built again: read again, and the same.
        assert_eq!(Facts::KEPT as i32, replays(&held).bound);
        for i in 0..Facts::KEPT {
            run(&ddl(&[&format!("create table once_{i} (z)")]), &format!("select z from once_{i}"));
        }
        let again = run(&listed, "select state from once_t").tables;
        assert!(!Arc::ptr_eq(&first["once_t"], &again["once_t"]));
        assert_eq!(format!("{:?}", first["once_t"]), format!("{:?}", again["once_t"]));
    }

    #[test]
    fn a_table_s_facts_are_the_same_whichever_statement_reads_them_first() {
        let held = REPLAYS.lock().unwrap_or_else(|e| e.into_inner());
        let schema = [
            "create table first_p (id integer primary key, code text not null unique on conflict replace)",
            "create table first_t (id integer primary key autoincrement, p integer references first_p, code text references first_p (code), state text not null default 'open' check (state in ('open', 'shut')), \
             note text collate nocase, size integer generated always as (length(note)) virtual not null, tag text as (lower(state)) stored, at text default current_timestamp, \
             check (state = 'open' or (note is not null and length(note) between 1 and 9 and at > date('2020-01-01'))))",
            "create unique index first_open on first_t (p) where state = 'open' and lower(note) <> ''",
            "create unique index first_note on first_t (note collate nocase)",
            "create index first_lower on first_t (lower(note), size)",
            "create view first_v as select t.*, p.code as p_code from first_t t left join first_p p on p.id = t.p",
        ];
        let statements = [
            "select state from first_t where lower(note) = ?1",
            "select p.id, t.size from first_p p left join first_t t on t.p = p.id and t.state = 'open'",
            "select p_code, (select max(size) from first_v) from first_v group by 1",
            "insert into first_t (p, note) values (?1, ?2)",
            "insert into first_t (id, p, note) select id, id, code from first_p where true on conflict (id) do update set note = excluded.note where first_t.state = 'open' returning *",
            "update first_t set note = lower(?1), p = q.id from first_p q where q.code = first_t.code returning size",
            "delete from first_t where p in (select id from first_p) returning id",
        ];
        let mut facts: HashMap<String, String> = HashMap::new();
        for (i, sql) in statements.iter().enumerate() {
            // A replay of its own, by a table no other has.
            let ddl: Vec<String> = schema.iter().map(|s| s.to_string()).chain([format!("create table first_{i} (z)")]).collect();
            let t = analyze_held(&held, &ddl, sql, sql, &[], None).unwrap();
            assert!(t.error.is_none() && t.schema_errors.is_empty(), "{sql}: {:?} {:?}", t.error, t.schema_errors);
            assert!(t.tables.contains_key("first_t"), "{sql}");
            for (name, info) in &t.tables {
                let read = format!("{info:?}");
                assert_eq!(facts.entry(name.clone()).or_insert_with(|| read.clone()), &read, "{sql}: {name}");
            }
        }
    }

    #[test]
    fn a_kept_replay_reports_its_own_failed_steps_and_triggers() {
        let held = REPLAYS.lock().unwrap_or_else(|e| e.into_inner());
        let run = |ddl: &[String], sql: &str| analyze_held(&held, ddl, sql, sql, &[], None).unwrap();
        let broken = ddl(&["create table own_a (x integer)", "create table own_broken (", "create trigger own_t after insert on own_a begin select 1; end"]);
        let clean = ddl(&["create table own_b (y)"]);
        let first = run(&broken, "select x from own_a");
        let built = replays(&held).built;
        let other = run(&clean, "select y from own_b");
        let again = run(&broken, "select x from own_a");
        assert_eq!(replays(&held).built, built + 1, "the broken schema's replay is kept");
        for t in [&first, &again] {
            assert_eq!(t.schema_errors.iter().map(|e| e.index).collect::<Vec<_>>(), [1], "{:?}", t.schema_errors);
            assert_eq!(t.triggers.iter().map(|t| (t.table.as_str(), t.timing.as_str(), t.event.as_str())).collect::<Vec<_>>(), [("own_a", "after", "insert")]);
        }
        assert!(other.schema_errors.is_empty() && other.triggers.is_empty(), "{:?} {:?}", other.schema_errors, other.triggers);
    }

    #[test]
    fn a_replay_is_kept_by_everything_it_is_built_from() {
        let held = REPLAYS.lock().unwrap_or_else(|e| e.into_inner());
        let run = |ddl: &[String], sql: &str, functions: &[(&str, i32)], host: Option<&[Listed]>| analyze_held(&held, ddl, sql, sql, functions, host).unwrap();
        let error = |t: Tree| t.error.map(|e| e.message).unwrap_or_default();
        // Two steps, and one step holding both with a byte between them that SQLite reads as no token.
        let steps = ddl(&["create table by_t (a)", "create table by_u (b)"]);
        let joined = ddl(&["create table by_t (a)\u{1}create table by_u (b)"]);
        assert_eq!(error(run(&steps, "select b from by_u", &[], None)), "");
        assert_eq!(error(run(&joined, "select b from by_u", &[], None)), "no such table: by_u");
        // As many steps either way, split at different places.
        let late = ddl(&["create table by_p (a)", "create table by_q (b)\u{1}create table by_r (c)"]);
        let early = ddl(&["create table by_p (a)\u{1}create table by_q (b)", "create table by_r (c)"]);
        assert_eq!(error(run(&late, "select a from by_p", &[], None)), "");
        assert_eq!(error(run(&early, "select a from by_p", &[], None)), "no such table: by_p");
        // Two functions of the host's, and one whose name holds both.
        let t = ddl(&["create table by_v (c)"]);
        assert_eq!(error(run(&t, "select by_g(1, 2)", &[("by_f", 1), ("by_g", 2)], None)), "");
        assert_eq!(error(run(&t, "select by_g(1, 2)", &[("by_f/1\u{2}by_g", 2)], None)), "no such function: by_g");
        // A function's argument count, and the argument count and kind of one the host's SQLite lists.
        assert_eq!(error(run(&t, "select by_h(1)", &[("by_h", 1)], None)), "");
        assert_eq!(error(run(&t, "select by_h(1)", &[("by_h", 2)], None)), "wrong number of arguments to function by_h()");
        let aggregate = |kind: char| run(&t, "select by_k(c) from by_v", &[], Some(&[("by_k", 1, kind)][..])).statement.unwrap().aggregate;
        assert!(aggregate('a'));
        assert!(!aggregate('s'));
        assert!(aggregate('a'));
        let listed = |arity: i32| error(run(&t, "select by_k(c) from by_v", &[], Some(&[("by_k", arity, 'a')][..])));
        assert_eq!(listed(1), "");
        assert_eq!(listed(2), "wrong number of arguments to function by_k()");
    }

    #[test]
    fn a_pragma_given_a_value_leaves_no_replay_behind() {
        let held = REPLAYS.lock().unwrap_or_else(|e| e.into_inner());
        let run = |sql: &str| analyze_held(&held, &ddl(&["create table set_t (a integer)"]), sql, sql, &[], None).unwrap();
        assert_eq!(names(&run("select a from set_t")), ["a"]);
        let kept = replays(&held);
        // SQLite sets it as it prepares the statement, on the connection it prepares it on.
        let set = run("pragma full_column_names = 1");
        assert!(set.error.is_none() && set.pragma.as_ref().is_some_and(|p| p.value), "{:?}", set.pragma);
        let now = replays(&held);
        assert_eq!((now.kept, now.open), (kept.kept - 1, kept.open - 1));
        assert_eq!(names(&run("select a from set_t")), ["a"]);
        // One that only reads changes nothing, and the replay is kept: with no value, or with the
        // table it describes, which SQLite reads as no setting.
        let built = replays(&held).built;
        assert!(run("pragma full_column_names").pragma.is_some_and(|p| !p.value));
        assert!(run("pragma table_info(set_t)").pragma.is_some_and(|p| p.value));
        assert!(run("pragma main.index_list('set_t')").pragma.is_some_and(|p| p.value));
        assert_eq!(names(&run("select a from set_t")), ["a"]);
        assert_eq!(replays(&held).built, built);
    }

    #[test]
    fn a_statement_first_to_read_a_virtual_table_after_a_step_resets_the_schema_reads_as_written() {
        // A step that fails after it changed the schema, a virtual table of a module the replay
        // lacks, resets every table; FTS5's, R*Tree's and FTS4's connections run SQL of their own.
        let missing = "CREATE VIRTUAL TABLE first_vec USING vec0(e float[4])";
        let schemas: [(&[&str], &str, &str); 3] = [
            (&["CREATE VIRTUAL TABLE first_ft using fts5(body)", "CREATE TABLE 'first_ft_data'(id INTEGER PRIMARY KEY, block BLOB)", "CREATE TABLE 'first_ft_idx'(segid, term, pgno, PRIMARY KEY(segid, term)) WITHOUT ROWID", "CREATE TABLE 'first_ft_content'(id INTEGER PRIMARY KEY, c0)", "CREATE TABLE 'first_ft_docsize'(id INTEGER PRIMARY KEY, sz BLOB)", "CREATE TABLE 'first_ft_config'(k PRIMARY KEY, v) WITHOUT ROWID"], "insert into first_ft(body) values (?1)", "first_ft"),
            (&["CREATE VIRTUAL TABLE first_box using rtree(id, x0, x1)", "CREATE TABLE \"first_box_rowid\"(rowid INTEGER PRIMARY KEY,nodeno)", "CREATE TABLE \"first_box_node\"(nodeno INTEGER PRIMARY KEY,data)", "CREATE TABLE \"first_box_parent\"(nodeno INTEGER PRIMARY KEY,parentnode)"], "insert into first_box values (?1, ?2, ?3)", "first_box"),
            (&["CREATE VIRTUAL TABLE first_ft4 using fts4(body)", "CREATE TABLE 'first_ft4_content'(docid INTEGER PRIMARY KEY, 'c0body')", "CREATE TABLE 'first_ft4_segments'(blockid INTEGER PRIMARY KEY, block BLOB)", "CREATE TABLE 'first_ft4_segdir'(level INTEGER,idx INTEGER,start_block INTEGER,leaves_end_block INTEGER,end_block INTEGER,root BLOB,PRIMARY KEY(level, idx))", "CREATE TABLE 'first_ft4_docsize'(docid INTEGER PRIMARY KEY, size BLOB)", "CREATE TABLE 'first_ft4_stat'(id INTEGER PRIMARY KEY, value BLOB)"], "insert into first_ft4(body) values (?1)", "first_ft4"),
        ];
        // What a statement reads and writes, which the module's own SQL would stand in for.
        let reading = |t: &Tree| {
            let (mut tables, mut virtual_tables): (Vec<&String>, Vec<&String>) = (t.tables.keys().collect(), t.virtual_tables.keys().collect());
            tables.sort();
            virtual_tables.sort();
            format!("{:?} {:?} {:?} {:?} {tables:?} {virtual_tables:?}", t.dml.as_ref().map(|d| (&d.kind, &d.table)), t.statement.as_ref().map(|s| s.from.iter().map(|f| &f.table).collect::<Vec<_>>()), names(t), t.pragma.as_ref().map(|p| &p.name))
        };
        let held = REPLAYS.lock().unwrap_or_else(|e| e.into_inner());
        for (steps, sql, table) in schemas {
            let schema: Vec<String> = steps.iter().chain([&missing]).map(|s| s.to_string()).collect();
            // On a replay built for it, then on the same replay kept.
            let built = replays(&held).built;
            let fresh = analyze_held(&held, &schema, sql, sql, &[], None).unwrap();
            let kept = analyze_held(&held, &schema, sql, sql, &[], None).unwrap();
            assert_eq!(replays(&held).built, built + 1);
            assert_eq!(fresh.schema_errors.iter().map(|e| e.message.as_str()).collect::<Vec<_>>(), ["no such module: vec0"]);
            assert_eq!(fresh.dml.as_ref().map(|d| d.table.as_str()), Some(table), "{sql}");
            assert!(fresh.pragma.is_none(), "{sql}: {:?}", fresh.pragma);
            assert_eq!(reading(&fresh), reading(&kept), "{sql}");
        }
    }

    #[test]
    fn a_tree_of_another_version_is_refused_by_both_numbers() {
        let mut t = tree();
        for version in [TREE_VERSION - 1, TREE_VERSION + 1] {
            t["version"] = json!(version);
            let refused = read(&t).unwrap_err();
            assert!(refused.contains(&format!("the tree is of version {version}, and this engine reads version {TREE_VERSION}")), "{refused}");
        }
        t.as_object_mut().unwrap().remove("version");
        assert!(read(&t).unwrap_err().contains("missing field `version`"));
    }
}
