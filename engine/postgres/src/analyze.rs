//! Statement analysis over Postgres's parse tree. Statement kind, locking,
//! read/write sets, called functions, and the columns each parameter is written to whole.
//!
//! The parse tree is walked as generic JSON (the protobuf types serialize), so every
//! clause — including LIMIT, VALUES, and ON CONFLICT — is reached; the crate's own typed
//! traversal covers only a subset of node types.

use syntax::postgres::protobuf::{self, node::Node as NodeEnum};
use serde_json::Value;
use reylo_engine_core::kept::kept;
use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum StatementKind {
    Query,
    Mutation,
}

/// The column a parameter is written to: by name, or by position when an INSERT names no columns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Filled {
    Name(String),
    Position(usize),
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Writes {
    pub parts: Vec<PartialWrite>,
    /// The rewrite event of each assignment in Analysis::bare, in the same order.
    /// A WITH query can write the same table as the outer statement, by another event.
    pub events: Vec<u32>,
}

/// A bare parameter assigned to part of a column. Only the destination
/// part's nullability applies, never the column's key or value constraints.
#[derive(Debug, Clone)]
pub(crate) struct PartialWrite {
    pub param: i32,
    pub relation: String,
    pub column: String,
    pub path: Vec<Part>,
    pub reach: Reach,
}

/// UPDATE ONLY stays on its target. An INSERT can be routed to a
/// partition, and an ordinary UPDATE reaches plain inheritance too.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Reach {
    Only,
    Routed,
    All,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Part {
    Element,
    Field(String),
    Other,
}

/// One strict test that took a table off [`Analysis::nullable_tables`]: the column of it the test
/// is strict in, as written, and the operators, functions and casts its strictness rests on, with
/// their operands, which say for which types a user's of such a name is not the one.
///
/// The column is written `q.f`, which Postgres reads as the column `f` of `q`'s row where the row
/// has one, and otherwise as the call `f(q)` (`transformColumnRef`). The missing side's row is
/// NULL, so its columns are, but a function that isn't strict answers a call over it (`pg_typeof`,
/// `num_nonnulls`, a user's computed field): the test proves the joined row exists only where `f`
/// is a column of `q` for certain, as the statement's scope says with the catalog's columns
/// ([`crate::levels::Level::has_column`]), or no function goes by `f`.
#[derive(Debug, Clone, PartialEq)]
pub struct Witness {
    pub column: Vec<String>,
    pub(crate) calls: Vec<crate::infer::StrictCall>,
}

impl Witness {
    /// The name the test selects from the row, `f` of `q.f`.
    pub(crate) fn field(&self) -> &str {
        self.column.last().map_or("", String::as_str)
    }
}

impl From<crate::infer::Strict> for Witness {
    fn from(s: crate::infer::Strict) -> Witness {
        Witness { column: s.column, calls: s.calls }
    }
}

#[derive(Debug, Clone)]
pub struct Analysis {
    pub kind: StatementKind,
    /// `select`, `insert`, `update`, `delete` or `merge`.
    pub statement: &'static str,
    pub has_locking: bool,
    /// The relations it reads: every one a FROM item, a subquery or a WITH query names, wherever
    /// it stands, but a name a WITH query of the statement takes, which is that query.
    pub read_set: Vec<String>,
    /// The relations an INSERT, an UPDATE, a DELETE or a MERGE writes, a WITH query's included.
    pub write_set: Vec<String>,
    /// The relations it reads by Postgres's own scoping: a name is a WITH query's where that query
    /// is in scope, and the table's anywhere else, as inside the query's own body (`WITH users AS
    /// (SELECT * FROM users)`). What its verdicts on what it writes and may do ask about, while the
    /// inference, which looks a relation up by its name alone, reads [`Analysis::read_set`].
    pub named: Vec<String>,
    /// Function names called anywhere in the statement.
    pub functions: Vec<String>,
    /// The names a field selection writes, but those of [`Analysis::columns`]: a qualified column's
    /// last (`f` of `t.f` and of `s.t.f`, the rest naming its relation), and each an indirection
    /// selects (`f` of `(x).f`). Postgres calls a function of the name on the row or the value where it has no
    /// column or field of the name (`transformColumnRef`, `ParseFuncOrColumn`), so each is a name the
    /// statement may call, beside [`Analysis::functions`], where one argument can call a function of
    /// it ([`crate::errors::calls`]).
    pub fields: Vec<String>,
    /// Each `t.f` whose `t` is a relation, as `(t, f)`, the relation as the statement writes it:
    /// every FROM item and write target the statement calls `t` is that relation, and nothing else
    /// goes by the name; and each `s.t.f`, which names its relation by schema and name. Where the relation has a column `f`, `t.f` is that column; else a call, as
    /// [`Analysis::fields`] are.
    pub columns: Vec<(String, String)>,
    /// Operator names written anywhere in the statement (`=`, `~~` for LIKE, an `ANY`'s and an
    /// `IN`'s operator); the comparisons a statement makes without writing them (a `CASE x WHEN`,
    /// a `USING`, a `BETWEEN`) are not among them.
    pub operators: Vec<String>,
    /// The names of the types the statement casts to or declares (`::int`, `AS t(a text)`).
    pub types: Vec<String>,
    /// Whether a row the statement writes may change a key another table's foreign key refers
    /// to: an UPDATE, a DELETE, a MERGE, or an INSERT whose ON CONFLICT updates.
    pub changes_keys: bool,
    /// Each parameter written whole, bare or under a cast, in VALUES or SET,
    /// including MERGE actions and ON CONFLICT. (parameter number, relation, column)
    pub filled: Vec<(i32, String, Filled)>,
    /// Each parameter of `filled` or `selected` written bare, including an element of
    /// a row assignment. Such a parameter takes the column's nullability;
    /// a cast one is its cast's type, never null.
    pub bare: Vec<(i32, String, Filled)>,
    /// Each parameter that is, bare or under a cast, a whole column of the one SELECT that feeds
    /// an INSERT: written whole, as a VALUES item is, which the check of a parameter cast to
    /// `nullable(…)` against a column that refuses null reads beside `filled`.
    pub selected: Vec<(i32, String, Filled)>,
    /// The INSERT of each entry of `selected`, by its place among the statement's writes.
    pub selecting: Vec<usize>,
    /// Byte offsets of parameters converted by assignment, including those
    /// assigned to a field or subscript rather than the whole column.
    pub written_at: Vec<usize>,
    /// The entries of `filled` that an UPDATE not written `ONLY` writes, wherever it stands, a
    /// data-modifying WITH included: it reaches the rows of the relation's children of plain
    /// inheritance too. An INSERT, its ON CONFLICT's SET included, puts its rows in the relation
    /// itself, and through partitioning in a partition, never in such a child.
    pub inherited_fills: Vec<(i32, String, Filled)>,
    /// Whether RETURNING produces rows (for defaulting `returns`).
    pub has_returning: bool,
    /// Nullability degradation triggers: an outer join anywhere, a repeated table, a set op.
    pub has_outer_join: bool,
    /// Tables on the nullable side of an outer join (the right side of a LEFT JOIN, the left
    /// of a RIGHT JOIN, both of a FULL JOIN): their columns may be null on the result.
    pub nullable_tables: Vec<String>,
    /// The tables a strict top-level WHERE, or a strict ON conjunct of an inner join above the
    /// outer join that nulls them, took off `nullable_tables`, each with every witness that did:
    /// the operators, functions and casts its strictness rests on (none for `IS NOT NULL`; see
    /// `infer::Strict`). A test proves the joined row exists only when those are the built-in
    /// ones, and its `q.f` is a column of `q` ([`Witness`]), which the parse alone cannot know: a
    /// host with the catalog's word puts back a table no witness holds for.
    pub reductions: Vec<(String, Vec<Witness>)>,
    /// Each WITH query's name beside every relation it reads itself. The describe traces a column
    /// read through the query to its table, so an outer join that nulls the query nulls those
    /// tables too, and those of the WITH queries among them in turn ([`Analysis::nulled_tables`]).
    pub with_tables: Vec<(String, Vec<String>)>,
    pub has_repeated_table: bool,
    pub has_set_op: bool,
    /// `GROUP BY ROLLUP`, `CUBE`, or `GROUPING SETS` in the top SELECT: a grouping column is NULL
    /// in the rows that aggregate over it, whatever the catalog says about the column. A nested
    /// query's null the tables it reads instead ([`Analysis::nullable_tables`]).
    pub has_grouping_sets: bool,
    /// Whether a write stands below the top statement, in a WITH query: `statement` then names
    /// one of the statement's writes, not each.
    pub nested_writes: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AnalyzeError {
    Parse(String),
    /// The statement nests deeper than the engine reads ([`crate::stack::MAX_DEPTH`]).
    TooDeep,
    NotOneStatement(usize),
    UnsupportedStatement,
}

impl std::fmt::Display for AnalyzeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AnalyzeError::Parse(m) => write!(f, "SQL does not parse: {m}"),
            AnalyzeError::TooDeep => write!(f, "the statement nests deeper than the analysis reads: {}", reach()),
            AnalyzeError::NotOneStatement(n) => write!(f, "expected exactly one statement, found {n}"),
            AnalyzeError::UnsupportedStatement => f.write_str("only SELECT, INSERT, UPDATE, DELETE and MERGE statements are typed"),
        }
    }
}

/// How deeply the analysis reads a statement ([`crate::stack::MAX_DEPTH`]), in the shapes deep SQL takes.
fn reach() -> String {
    format!(
        "at most {} levels of its parse tree, which is about {} levels of an expression such as `a + b + …`, a nested CASE or json_build_object, or {} nested subqueries",
        crate::stack::MAX_DEPTH,
        crate::stack::MAX_DEPTH / 2,
        crate::stack::MAX_DEPTH / 6
    )
}

/// The note on a statement [`AnalyzeError::TooDeep`] refuses, which is typed from the server's
/// describe alone.
pub fn too_deep_note() -> String {
    format!("This statement nests deeper than the analysis reads, so it is typed from the server's describe alone: each column it returns may be null, in any number of rows. The analysis reads {}.", reach())
}

/// Analyze one rewritten statement (placeholders already `$n`).
pub fn analyze(sql: &str) -> Result<Analysis, AnalyzeError> {
    with_writes(sql).map(|(analysis, _)| analysis)
}

type Parsed = (Analysis, Writes);

pub(crate) fn with_writes(sql: &str) -> Result<Parsed, AnalyzeError> {
    kept("analyze::with_writes", sql, || crate::stack::run(|| analyze_here(sql))).as_ref().clone()
}

fn analyze_here(sql: &str) -> Result<Parsed, AnalyzeError> {
    let parsed = crate::stack::view(sql).map_err(|e| match e {
        syntax::postgres::Error::TooDeep => AnalyzeError::TooDeep,
        e => AnalyzeError::Parse(clean_parse_error(&e.to_string())),
    })?;
    if parsed.protobuf.stmts.len() != 1 {
        return Err(AnalyzeError::NotOneStatement(parsed.protobuf.stmts.len()));
    }
    let top = parsed.protobuf.stmts[0]
        .stmt
        .as_ref()
        .and_then(|s| s.node.as_ref())
        .ok_or(AnalyzeError::UnsupportedStatement)?;
    let (top_kind, statement) = match top {
        // `SELECT … INTO` creates the table it fills: Postgres runs it as `CREATE TABLE … AS`, a
        // command, which returns no rows.
        NodeEnum::SelectStmt(s) if creates_table(s) => return Err(AnalyzeError::UnsupportedStatement),
        NodeEnum::SelectStmt(_) => (StatementKind::Query, "select"),
        NodeEnum::InsertStmt(_) => (StatementKind::Mutation, "insert"),
        NodeEnum::UpdateStmt(_) => (StatementKind::Mutation, "update"),
        NodeEnum::DeleteStmt(_) => (StatementKind::Mutation, "delete"),
        NodeEnum::MergeStmt(_) => (StatementKind::Mutation, "merge"),
        _ => return Err(AnalyzeError::UnsupportedStatement),
    };

    let tree = parsed.json().map_err(|e| AnalyzeError::Parse(e.to_string()))?;
    let top_select = tree.pointer("/stmts/0/stmt/node/SelectStmt");
    let has_grouping_sets = top_select.is_some_and(groups_by_sets);
    let (surfacing, uncorrelated) = grouped_scopes(&tree);
    let every_table = relnames_in(&tree);

    let mut kind = top_kind;
    let mut has_locking = false;
    let mut has_returning = false;
    let mut has_outer_join = false;
    let mut has_set_op = false;
    let mut has_repeated_table = false;
    let mut writes = 0usize;
    let mut nullable_tables: Vec<String> = Vec::new();
    let mut relnames: Vec<String> = Vec::new();
    // How many times the statement reads each relation name, anywhere in it.
    let mut occurrences: HashMap<String, usize> = HashMap::new();
    let mut functions: Vec<String> = Vec::new();
    let mut fields: Vec<String> = Vec::new();
    // Each `t.f` as `(t, f)`, and what each FROM item and write target goes by: the relation where it is one.
    let mut qualified: Vec<(String, String)> = Vec::new();
    let mut named_columns: Vec<(String, String)> = Vec::new();
    let mut bound: Vec<(String, Option<String>)> = Vec::new();
    let mut operators: Vec<String> = Vec::new();
    let mut types: Vec<String> = Vec::new();
    // An UPDATE, a DELETE or a MERGE anywhere, a WITH query's included, or an ON CONFLICT that updates.
    let mut changes_keys = false;
    let mut filled: Vec<(i32, String, Filled)> = Vec::new();
    let mut bare: Vec<(i32, String, Filled)> = Vec::new();
    let mut assignments = Writes::default();
    let mut inherited_fills: Vec<(i32, String, Filled)> = Vec::new();
    let mut selected: Vec<(i32, String, Filled)> = Vec::new();
    let mut selecting: Vec<usize> = Vec::new();
    let mut written_at: Vec<usize> = Vec::new();

    let outer_joins = [
        protobuf::JoinType::JoinLeft as i32,
        protobuf::JoinType::JoinRight as i32,
        protobuf::JoinType::JoinFull as i32,
    ];
    let setop_none = protobuf::SetOperation::SetopNone as i32;

    visit(&tree, &mut |key, node| match key {
        "SelectStmt" => {
            // A query nested in the statement that groups by grouping sets has NULL in a key in
            // the rows of a set that leaves it out. Where its rows reach the result, through FROM
            // items and WITH queries, it nulls the tables its keys may read by name, as an outer
            // join nulls its side's, and its own columns are settled by its own probe: those of
            // its own FROM where no outer query is there for a key to read, and every table of
            // the statement elsewhere. One in a subquery expression reaches the result as that
            // expression's value, which the rules read. The top SELECT's own grouping sets are
            // the statement's to settle.
            let reaches = |selects: &[&Value]| selects.iter().any(|b| std::ptr::eq(*b, node));
            if !top_select.is_some_and(|t| std::ptr::eq(t, node)) && reaches(&surfacing) && groups_by_sets(node) {
                let read = if reaches(&uncorrelated) { node.get("from_clause").map(relnames_in).unwrap_or_default() } else { every_table.clone() };
                for rel in read {
                    if !nullable_tables.contains(&rel) {
                        nullable_tables.push(rel);
                    }
                }
            }
            if node.get("locking_clause").and_then(|l| l.as_array()).is_some_and(|l| !l.is_empty()) {
                has_locking = true;
            }
            if let Some(op) = node.get("op").and_then(|o| o.as_i64()) {
                if op != setop_none as i64 && op != 0 {
                    has_set_op = true;
                }
            }
        }
        // A write anywhere makes the statement a mutation, a data-modifying WITH under a SELECT
        // included: `kind` is what a caller routes and wraps in a transaction by. The rows such
        // a statement returns are still the outer SELECT's, which is what `statement` is for.
        "InsertStmt" | "UpdateStmt" | "DeleteStmt" | "MergeStmt" => {
            kind = StatementKind::Mutation;
            writes += 1;
            changes_keys |= key != "InsertStmt";
            let actions = || node.get("merge_when_clauses").and_then(Value::as_array).into_iter().flatten()
                .filter_map(|c| c.pointer("/node/MergeWhenClause"));
            // A MERGE that acts where the source matches no target row joins the source on the
            // nullable side (`transformMergeStmt`), as a LEFT JOIN of it would.
            if key == "MergeStmt" {
                let by_source = actions().any(|c| {
                    c.get("match_kind").and_then(|k| k.as_i64()) == Some(protobuf::MergeMatchKind::MergeWhenNotMatchedBySource as i64)
                        && c.get("command_type").and_then(|k| k.as_i64()) != Some(protobuf::CmdType::CmdNothing as i64)
                });
                if let (true, Some(source)) = (by_source, node.get("source_relation")) {
                    has_outer_join = true;
                    for rel in relnames_in(source) {
                        if !nullable_tables.contains(&rel) {
                            nullable_tables.push(rel);
                        }
                    }
                }
            }
            if node.get("returning_clause").and_then(|c| c.get("exprs")).and_then(|l| l.as_array()).is_some_and(|l| !l.is_empty()) {
                has_returning = true;
            }
            let Some(relname) = node.get("relation").and_then(|r| r.get("relname")).and_then(|r| r.as_str()) else { return };
            // The relation as the statement writes it, schema and all, as `read_set` and
            // `write_set` name it: `kv` and `public.kv` are each looked up as written.
            let schema = node.get("relation").and_then(|r| r.get("schemaname")).and_then(|r| r.as_str()).unwrap_or("");
            let relation = relation_name(schema, relname);
            let relation = relation.as_str();
            // The rows of the relation a write makes go by names of their own: what RETURNING reads
            // before and after the write, `old` and `new` or what `RETURNING WITH (OLD AS o)` calls
            // them, and the row an INSERT proposes, which ON CONFLICT reads as `excluded`.
            let returning = node.get("returning_clause").filter(|c| !c.is_null());
            if returning.and_then(|c| c.get("exprs")).and_then(Value::as_array).is_some_and(|l| !l.is_empty()) {
                let options = returning.and_then(|c| c.get("options")).and_then(Value::as_array).into_iter().flatten();
                let named = options.filter_map(|o| o.pointer("/node/ReturningOption/value").and_then(Value::as_str)).filter(|v| !v.is_empty());
                bound.extend(["old", "new"].into_iter().chain(named).map(|name| (name.to_string(), Some(relation.to_string()))));
            }
            if node.get("on_conflict_clause").is_some_and(|c| !c.is_null()) {
                bound.push(("excluded".to_string(), Some(relation.to_string())));
            }
            // The target is a reading of its table as a FROM item is, which the parse holds apart.
            *occurrences.entry(relname.to_string()).or_default() += 1;
            if relnames.iter().any(|r| r == relname) {
                has_repeated_table = true;
            } else {
                relnames.push(relname.to_string());
            }
            enum Write { Update, Insert, Select }
            let inherited = node.get("relation").and_then(|r| r.get("inh")).and_then(Value::as_bool) != Some(false);
            let mut write = |val: &Value, target: Destination<'_>, kind: Write| {
                let Some(n) = direct_param_number(val) else { return };
                written_at.extend(param_location(val));
                let reach = match kind {
                    Write::Update if inherited => Reach::All,
                    Write::Update => Reach::Only,
                    Write::Insert | Write::Select => Reach::Routed,
                };
                let column = match target {
                    Destination::Position(i) => Filled::Position(i),
                    Destination::Named(rt) => {
                        let Some(name) = rt.get("name").and_then(Value::as_str) else { return };
                        if let Some(items) = rt.get("indirection").and_then(Value::as_array).filter(|items| !items.is_empty()) {
                            if bare_param_number(val).is_some() {
                                assignments.parts.push(PartialWrite { param: n, relation: relation.to_string(), column: name.to_string(), path: part_path(items), reach });
                            }
                            return;
                        }
                        Filled::Name(name.to_string())
                    }
                };
                let entry = (n, relation.to_string(), column);
                if bare_param_number(val).is_some() {
                    bare.push(entry.clone());
                    assignments.events.push(match kind {
                        Write::Update => crate::cardinality::TRIGGER_ROW_UPDATE,
                        Write::Insert | Write::Select => crate::cardinality::TRIGGER_ROW_INSERT,
                    } as u32);
                }
                if reach == Reach::All {
                    inherited_fills.push(entry.clone());
                }
                match kind {
                    Write::Select => {
                        selected.push(entry);
                        selecting.push(writes);
                    }
                    _ => filled.push(entry),
                }
            };
            match key {
                "UpdateStmt" => set_values(node.get("target_list"), |v, c| write(v, c, Write::Update)),
                "InsertStmt" => {
                    // ON CONFLICT updates only the relation being inserted into, not its children.
                    set_values(node.pointer("/on_conflict_clause/target_list"), |v, c| write(v, c, Write::Insert));
                    let columns = node.get("cols");
                    let select = node.pointer("/select_stmt/node/SelectStmt");
                    let rows = select.and_then(|s| s.get("values_lists")).and_then(Value::as_array);
                    for row in rows.into_iter().flatten() {
                        insert_values(columns, row.pointer("/node/List/items"), |v, c| write(v, c, Write::Insert));
                    }
                    // A set operation's columns are any arm's, not direct writes.
                    let plain = select.is_some_and(|s| s.get("op").and_then(Value::as_i64).is_none_or(|op| op == setop_none as i64 || op == 0));
                    if plain && rows.is_none_or(|r| r.is_empty()) {
                        insert_values(columns, select.and_then(|s| s.get("target_list")), |v, c| write(v, c, Write::Select));
                    }
                }
                "MergeStmt" => {
                    for action in actions() {
                        let targets = action.get("target_list");
                        match action.get("command_type").and_then(Value::as_i64) {
                            Some(t) if t == protobuf::CmdType::CmdUpdate as i64 => set_values(targets, |v, c| write(v, c, Write::Update)),
                            Some(t) if t == protobuf::CmdType::CmdInsert as i64 => insert_values(targets, action.get("values"), |v, c| write(v, c, Write::Insert)),
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
        "JoinExpr" => {
            for alias in ["/alias/aliasname", "/join_using_alias/aliasname"] {
                bound.extend(node.pointer(alias).and_then(Value::as_str).map(|alias| (alias.to_string(), None)));
            }
            if let Some(jt) = node.get("jointype").and_then(|j| j.as_i64()) {
                let jt = jt as i32;
                if outer_joins.contains(&jt) {
                    has_outer_join = true;
                }
                let mut mark = |side: &str| {
                    if let Some(sub) = node.get(side) {
                        for rel in relnames_in(sub) {
                            if !nullable_tables.contains(&rel) {
                                nullable_tables.push(rel);
                            }
                        }
                    }
                };
                if jt == protobuf::JoinType::JoinLeft as i32 || jt == protobuf::JoinType::JoinFull as i32 {
                    mark("rarg");
                }
                if jt == protobuf::JoinType::JoinRight as i32 || jt == protobuf::JoinType::JoinFull as i32 {
                    mark("larg");
                }
            }
        }
        "RangeVar" => {
            if let Some(rel) = node.get("relname").and_then(|r| r.as_str()) {
                *occurrences.entry(rel.to_string()).or_default() += 1;
                if relnames.iter().any(|r| r == rel) {
                    has_repeated_table = true;
                } else {
                    relnames.push(rel.to_string());
                }
            }
        }
        "FuncCall" => {
            let name = node
                .get("funcname")
                .and_then(|f| f.as_array())
                .and_then(|parts| parts.last())
                .and_then(|p| p.get("node"))
                .and_then(|n| n.get("String"))
                .and_then(|s| s.get("sval"))
                .and_then(|s| s.as_str());
            if let Some(name) = name {
                if !functions.iter().any(|f| f == name) {
                    functions.push(name.to_string());
                }
            }
        }
        "ColumnRef" => {
            let parts = node.get("fields").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
            // Only the last name may be a call: `a.b.c` is a schema's relation's column, never a
            // column's field, which takes `(a.b).c`.
            match parts.iter().map(|n| n.pointer("/node/String/sval").and_then(Value::as_str)).collect::<Vec<_>>().as_slice() {
                [Some(t), Some(f)] => qualified.push((t.to_string(), f.to_string())),
                // `s.t.f` names its relation, by schema and name, as Postgres looks it up.
                [.., Some(s), Some(t), Some(f)] => named_columns.push((relation_name(s, t), f.to_string())),
                [_, .., _] => parts.last().into_iter().for_each(|n| push_name(&mut fields, n)),
                _ => {}
            }
        }
        // What a FROM item that is no relation goes by.
        "RangeSubselect" | "RangeFunction" | "RangeTableFunc" | "JsonTable" => {
            bound.extend(node.pointer("/alias/aliasname").and_then(Value::as_str).map(|alias| (alias.to_string(), None)));
        }
        "AIndirection" => node.get("indirection").and_then(Value::as_array).into_iter().flatten().for_each(|n| push_name(&mut fields, n)),
        "AExpr" | "SubLink" => {
            if let Some(name) = last_sval(node.get(if key == "AExpr" { "name" } else { "oper_name" })) {
                if !operators.iter().any(|o| o == name) {
                    operators.push(name.to_string());
                }
            }
        }
        "on_conflict_clause" => {
            changes_keys |= node.get("action").and_then(Value::as_i64) == Some(protobuf::OnConflictAction::OnconflictUpdate as i64);
        }
        "type_name" => {
            if let Some(name) = last_sval(node.get("names")) {
                if !types.iter().any(|t| t == name) {
                    types.push(name.to_string());
                }
            }
        }
        _ => {}
    });

    // A strict predicate in the top-level WHERE on a column of an outer-joined table matches
    // only rows where that table's row exists, so its columns keep the catalog's nullability:
    // `LEFT JOIN posts p … WHERE p.id IS NOT NULL` (or `p.views > 0`) is an inner join in effect.
    // This is the planner's own outer-join reduction, read off the text. The nullable tables are
    // names, so a relation reduces only where the statement reads it once, and the test's
    // qualifier is that one occurrence's name in the top-level FROM: a test of `a.id` in a
    // self-join, or of a subquery that goes by the table's name, says nothing of the occurrence
    // the join nulls. A test of `p.f` may be the call `f(p)`, which the host settles ([`Witness`]).
    //
    // A strict ON conjunct of an inner join above the outer join that nulls a relation rejects its
    // null extension too: `posts p LEFT JOIN users u ON … JOIN teams t ON t.id = u.team_id` reads
    // only rows where `u` exists (the planner's `reduce_outer_joins`). The relation must appear
    // once in the statement, in the top-level FROM, so its name is its alone and no outer join
    // above that inner join nulls it again. Each test of the WHERE and of such an ON is a witness
    // of its own, and the host keeps the reduction where any one holds.
    let mut reductions: Vec<(String, Vec<Witness>)> = Vec::new();
    let once = |rel: &str| occurrences.get(rel) == Some(&1);
    if let NodeEnum::SelectStmt(s) = top {
        let aliases = alias_map(&s.from_clause);
        let strict = s.where_clause.as_deref().map(crate::infer::strict_in).unwrap_or_default();
        nullable_tables.retain(|rel| {
            if !once(rel) {
                return true;
            }
            let mut witnesses: Vec<Witness> = strict
                .iter()
                .filter(|st| matches!(st.column.as_slice(), [q, _] if aliases.get(q).is_some_and(|r| r == rel)))
                .map(|st| Witness::from(st.clone()))
                .collect();
            witnesses.extend(s.from_clause.iter().find_map(|item| reduced_by_joins(item, rel)).unwrap_or_default());
            if witnesses.is_empty() {
                return true;
            }
            reductions.push((rel.clone(), witnesses));
            false
        });
    }

    // The relations each WITH query reads directly, by name. A name is read as a WITH query
    // wherever one has it, which nulls more than the query's scope does, never less; the WITH
    // queries it reads in turn are followed where an outer join nulls it ([`Analysis::nulled_tables`]).
    let mut with_tables: Vec<(String, Vec<String>)> = Vec::new();
    let mut with_at: HashMap<String, usize> = HashMap::new();
    visit(&tree, &mut |key, node| {
        if key != "CommonTableExpr" {
            return;
        }
        let Some(name) = node.get("ctename").and_then(|v| v.as_str()) else { return };
        let Some(query) = node.get("ctequery") else { return };
        let mut read = relnames_in(query);
        // A data-modifying query's target is a bare `relation`, not a `RangeVar` node, and the
        // describe traces its RETURNING columns to that table as it does a SELECT's.
        visit(query, &mut |key, stmt| {
            if matches!(key, "InsertStmt" | "UpdateStmt" | "DeleteStmt" | "MergeStmt") {
                if let Some(rel) = stmt.get("relation").and_then(|r| r.get("relname")).and_then(|r| r.as_str()) {
                    read.push(rel.to_string());
                }
            }
        });
        match with_at.get(name) {
            Some(&at) => with_tables[at].1.extend(read),
            None => {
                with_at.insert(name.to_string(), with_tables.len());
                with_tables.push((name.to_string(), read));
            }
        }
    });

    let Relations { read: read_set, written: write_set, named, bound: relations_bound } = relations(&tree);
    bound.extend(relations_bound);
    // A name a function in FROM goes by where it has no alias is the function's: never a relation.
    bound.extend(functions.iter().map(|f| (f.clone(), None)));
    let mut columns: Vec<(String, String)> = named_columns;
    for (t, f) in qualified {
        let mut by = bound.iter().filter(|(name, _)| *name == t).map(|(_, relation)| relation.as_ref());
        match by.next().flatten().filter(|first| by.all(|other| other == Some(*first))) {
            Some(relation) => columns.push((relation.clone(), f)),
            None if !fields.contains(&f) => fields.push(f),
            None => {}
        }
    }
    columns.sort_unstable();
    columns.dedup();

    Ok((Analysis {
        kind,
        statement,
        has_locking,
        read_set,
        write_set,
        named,
        functions,
        fields,
        columns,
        operators,
        types,
        changes_keys,
        filled,
        bare,
        selected,
        selecting,
        written_at,
        inherited_fills,
        has_returning,
        has_outer_join,
        nullable_tables,
        reductions,
        with_tables,
        has_repeated_table,
        has_set_op,
        has_grouping_sets,
        nested_writes: writes > usize::from(statement != "select"),
    }, assignments))
}

impl Analysis {
    /// `tables`, the names an outer join nulls, with every relation a WITH query among them reads.
    pub fn nulled_tables(&self, mut tables: Vec<String>) -> Vec<String> {
        let at: HashMap<&str, usize> = self.with_tables.iter().enumerate().map(|(i, (name, _))| (name.as_str(), i)).collect();
        let mut seen: std::collections::HashSet<String> = tables.iter().cloned().collect();
        let mut next = 0;
        while next < tables.len() {
            if let Some(&i) = at.get(tables[next].as_str()) {
                for t in &self.with_tables[i].1 {
                    if seen.insert(t.clone()) {
                        tables.push(t.clone());
                    }
                }
            }
            next += 1;
        }
        tables
    }
}

/// The parameter numbers a Postgres error at `position` (the 1-based character offset the
/// server reports) is about: the parameter standing at that spot, the parameter under a cast
/// there, or the direct parameter operands of the operator or the function call there —
/// which is where "operator does not exist: text = integer" and "function f(integer) does not
/// exist" point. Empty when nothing bound sits at the position.
pub fn params_at_position(sql: &str, position: usize) -> Vec<i32> {
    crate::stack::run(|| params_at_position_here(sql, position))
}

fn params_at_position_here(sql: &str, position: usize) -> Vec<i32> {
    let Some(offset) = sql.char_indices().nth(position.saturating_sub(1)).map(|(b, _)| b as i64) else {
        return Vec::new();
    };
    let Ok(parsed) = crate::stack::view(sql) else { return Vec::new() };
    let Ok(tree) = parsed.json() else { return Vec::new() };
    let mut out: Vec<i32> = Vec::new();
    let mut push = |n: Option<i32>| {
        if let Some(n) = n {
            if !out.contains(&n) {
                out.push(n);
            }
        }
    };
    visit(&tree, &mut |key, node| {
        if node.get("location").and_then(|l| l.as_i64()) != Some(offset) {
            return;
        }
        match key {
            "ParamRef" => push(node.get("number").and_then(|n| n.as_i64()).map(|n| n as i32)),
            "TypeCast" => push(node.get("arg").and_then(direct_param_number)),
            "AExpr" => {
                push(node.get("lexpr").and_then(direct_param_number));
                push(node.get("rexpr").and_then(direct_param_number));
            }
            "FuncCall" => {
                if let Some(args) = node.get("args").and_then(|a| a.as_array()) {
                    for arg in args {
                        push(direct_param_number(arg));
                    }
                }
            }
            _ => {}
        }
    });
    out
}

/// Where each parameter stands whose place converts its value to a type of its own, as the byte
/// offset of its `$n`: one directly under a cast (`$1::int`, `cast($1 as int)`), and one written
/// by assignment, which takes the destination's type, even for a field or subscript.
/// Each is the type the server gives a parameter used there alone. `None` where the statement
/// does not parse.
pub fn converted_at(sql: &str) -> Option<Vec<usize>> {
    crate::stack::run(|| {
        let parsed = crate::stack::view(sql).ok()?;
        let tree = parsed.json().ok()?;
        let mut out: Vec<usize> = analyze(sql).map(|a| a.written_at).unwrap_or_default();
        visit(&tree, &mut |key, node| {
            if key == "TypeCast" {
                out.extend(node.get("arg").filter(|a| bare_param_number(a).is_some()).and_then(param_location));
            }
        });
        Some(out)
    })
}

/// The name each FROM item goes by → the relation it is, for the plain tables of a FROM. An alias
/// on a join hides the names of the items under it.
fn alias_map(from: &[protobuf::Node]) -> HashMap<String, String> {
    fn walk(node: &protobuf::Node, out: &mut HashMap<String, String>) {
        match node.node.as_ref() {
            Some(NodeEnum::RangeVar(rv)) => {
                out.insert(named_by(rv), rv.relname.clone());
            }
            Some(NodeEnum::JoinExpr(j)) if j.alias.is_none() => {
                if let Some(l) = j.larg.as_deref() {
                    walk(l, out);
                }
                if let Some(r) = j.rarg.as_deref() {
                    walk(r, out);
                }
            }
            _ => {}
        }
    }
    let mut out = HashMap::new();
    for item in from {
        walk(item, &mut out);
    }
    out
}

/// Whether the joins above relation `rel`'s place in a FROM item leave its row existing in every
/// row they return, though an outer join among them nulls it: the witnesses of the inner join's
/// ON conjuncts strict in it that reject its null extension last (`None` when no outer join
/// below nulls it, or when one nulls it again above). Under an alias on a join, none: the alias
/// hides the relation's name from the ON clauses above it, and the host reads a test's name in the
/// top-level FROM, where the join's alias may name another item ([`Witness`]).
fn reduced_by_joins(item: &protobuf::Node, rel: &str) -> Option<Vec<Witness>> {
    /// The joins from `node` down to the relation, each with whether the relation is on its
    /// right side, and the relation's alias.
    fn path<'a>(node: &'a protobuf::Node, rel: &str, out: &mut Vec<(&'a protobuf::JoinExpr, bool)>) -> Option<String> {
        match node.node.as_ref() {
            Some(NodeEnum::RangeVar(rv)) if rv.relname == rel => Some(named_by(rv)),
            Some(NodeEnum::JoinExpr(j)) => {
                for (side, right) in [(j.larg.as_deref(), false), (j.rarg.as_deref(), true)] {
                    out.push((j, right));
                    if let Some(alias) = side.and_then(|s| path(s, rel, out)) {
                        return Some(alias);
                    }
                    out.pop();
                }
                None
            }
            _ => None,
        }
    }
    use protobuf::JoinType;
    let mut joins = Vec::new();
    let alias = path(item, rel, &mut joins)?;
    if joins.iter().any(|(join, _)| join.alias.is_some()) {
        return None;
    }
    let mut nulled = false;
    let mut witnesses: Vec<Witness> = Vec::new();
    for (join, right) in joins.iter().rev() {
        let kind = join.jointype;
        if (kind == JoinType::JoinLeft as i32 && *right) || (kind == JoinType::JoinRight as i32 && !*right) || kind == JoinType::JoinFull as i32 {
            nulled = true;
            witnesses.clear();
        } else if nulled && kind == JoinType::JoinInner as i32 && join.using_clause.is_empty() && !join.is_natural {
            // Any later ON may prove the row present, even when a previous test turns out
            // to be a call. Only another outer join invalidates the earlier tests.
            witnesses.extend(join
                .quals
                .as_deref()
                .map(crate::infer::strict_in)
                .unwrap_or_default()
                .into_iter()
                .filter(|st| matches!(st.column.as_slice(), [q, _] if *q == alias))
                .map(Witness::from));
        }
    }
    (!witnesses.is_empty()).then_some(witnesses)
}

/// The name a table in a FROM goes by, its alias's or its own.
fn named_by(rv: &protobuf::RangeVar) -> String {
    rv.alias.as_ref().map_or_else(|| rv.relname.clone(), |a| a.aliasname.clone())
}

/// A relation's name as `to_regclass` reads it back, the way a statement may write it: each part
/// bare where it is lowercase letters, digits and underscores not starting with a digit, else in
/// double quotes, so a dot or a capital inside a quoted name stays part of it (`"a.b"` is one
/// table, `a.b` the table `b` of the schema `a`). An empty schema leaves the name unqualified,
/// resolved through the search path.
pub fn relation_name(schema: &str, relname: &str) -> String {
    let relname = crate::pgtypes::quote_ident(relname);
    if schema.is_empty() {
        relname
    } else {
        format!("{}.{relname}", crate::pgtypes::quote_ident(schema))
    }
}

/// Adds the name a `String` node holds to `found`, once; `*` and a subscript hold none.
fn push_name(found: &mut Vec<String>, node: &Value) {
    if let Some(name) = node.pointer("/node/String/sval").and_then(Value::as_str) {
        if !found.iter().any(|f| f == name) {
            found.push(name.to_string());
        }
    }
}

/// The relations a statement names, each by [`relation_name`], sorted: [`Analysis::read_set`],
/// [`Analysis::write_set`] and [`Analysis::named`].
#[derive(Default)]
struct Relations {
    read: Vec<String>,
    written: Vec<String>,
    named: Vec<String>,
    /// What each `RangeVar` and write target goes by, its alias or its name, and the relation it is,
    /// or `None` for a WITH query's and one whose alias renames its columns.
    bound: Vec<(String, Option<String>)>,
}

/// The relations the statement reads and those it writes, from one walk of the whole parse tree,
/// so that a relation in any clause is among them: a VALUES list's, a LIMIT's, a CASE's, an
/// argument's or a FILTER's subquery, a `TABLESAMPLE`, an ON CONFLICT or a RETURNING. A relation
/// read is a `RangeVar` node; what an INSERT, an UPDATE, a DELETE or a MERGE writes is the bare
/// `relation` of each, and always a table. An unqualified name a WITH query anywhere in the
/// statement takes is never in `read`; `named` leaves it out only where that query is in scope: in
/// the statement the WITH clause leads and the WITH queries after it, and, under RECURSIVE, in all
/// of them. A locking clause's names are FROM items', read where they stand.
fn relations(tree: &Value) -> Relations {
    #[derive(Default)]
    struct Found {
        read: Vec<(String, String)>,
        ctes: Vec<String>,
        /// Every WITH query's name in the statement, gathered before the walk.
        all_ctes: Vec<String>,
        all: Relations,
    }
    fn part<'v>(v: &'v Value, key: &str) -> &'v str {
        v.get(key).and_then(Value::as_str).unwrap_or("")
    }
    fn walk(v: &Value, scope: &[String], found: &mut Found) {
        let map = match v {
            Value::Object(map) => map,
            Value::Array(items) => return items.iter().for_each(|i| walk(i, scope, found)),
            _ => return,
        };
        // The scope is copied only where a WITH clause adds to it.
        let led;
        let mut scope = scope;
        if let Some(ctes) = map.get("with_clause").and_then(|w| w.get("ctes")).and_then(Value::as_array) {
            let name = |cte: &Value| cte.pointer("/node/CommonTableExpr/ctename").and_then(Value::as_str).map(String::from);
            let recursive = map["with_clause"].get("recursive").and_then(Value::as_bool) == Some(true);
            let mut inner = scope.to_vec();
            if recursive {
                inner.extend(ctes.iter().filter_map(name));
            }
            for cte in ctes {
                walk(cte, &inner, found);
                found.ctes.extend(name(cte));
                if !recursive {
                    inner.extend(name(cte));
                }
            }
            led = inner;
            scope = &led;
        }
        for (key, val) in map {
            match key.as_str() {
                "with_clause" | "locked_rels" => continue,
                "RangeVar" => {
                    let (schema, relname) = (part(val, "schemaname"), part(val, "relname"));
                    // A WITH query's rows are no relation's, and an alias that names columns renames them.
                    let renamed = val.pointer("/alias/colnames").and_then(Value::as_array).is_some_and(|c| !c.is_empty());
                    let relation = (!renamed && !(schema.is_empty() && found.all_ctes.iter().any(|cte| cte == relname))).then(|| relation_name(schema, relname));
                    found.all.bound.push((val.pointer("/alias/aliasname").and_then(Value::as_str).unwrap_or(relname).to_string(), relation));
                    found.read.push((schema.to_string(), relname.to_string()));
                    if !(schema.is_empty() && scope.iter().any(|cte| cte == relname)) {
                        found.all.named.push(relation_name(schema, relname));
                    }
                }
                "InsertStmt" | "UpdateStmt" | "DeleteStmt" | "MergeStmt" => {
                    if let Some(rv) = val.get("relation") {
                        let relation = relation_name(part(rv, "schemaname"), part(rv, "relname"));
                        found.all.bound.push((rv.pointer("/alias/aliasname").and_then(Value::as_str).unwrap_or(part(rv, "relname")).to_string(), Some(relation.clone())));
                        found.all.written.push(relation);
                    }
                }
                _ => {}
            }
            walk(val, scope, found);
        }
    }
    let mut found = Found::default();
    visit(tree, &mut |key, node| {
        if key == "CommonTableExpr" {
            found.all_ctes.extend(node.get("ctename").and_then(Value::as_str).map(String::from));
        }
    });
    walk(tree, &[], &mut found);
    let Found { read, ctes, mut all, .. } = found;
    all.read = read.iter().filter(|(schema, relname)| !(schema.is_empty() && ctes.contains(relname))).map(|(schema, relname)| relation_name(schema, relname)).collect();
    for list in [&mut all.read, &mut all.written, &mut all.named] {
        list.sort_unstable();
        list.dedup();
    }
    all
}

/// Whether a SELECT creates the table it fills: one with an `INTO`, read as Postgres reads it, from
/// the leftmost SELECT of a set operation (`transformOptionalSelectInto`), whose INTO is the whole
/// statement's.
pub(crate) fn creates_table(select: &protobuf::SelectStmt) -> bool {
    let mut leaf = select;
    while leaf.op != protobuf::SetOperation::SetopNone as i32 && leaf.op != 0 {
        let Some(left) = leaf.larg.as_deref() else { break };
        leaf = left;
    }
    leaf.into_clause.is_some()
}

/// The SELECTs, as the parse tree's JSON writes them, whose rows reach the result through FROM
/// items and WITH queries, at any depth; and among them those no outer query is around: the body
/// of a WITH query of the top statement, and of a subquery in its FROM (or a write's FROM, USING
/// or MERGE source) that is not LATERAL, which read only their own FROM and the WITH queries
/// before them.
fn grouped_scopes(tree: &Value) -> (Vec<&Value>, Vec<&Value>) {
    fn select<'v>(s: &'v Value, out: &mut Vec<&'v Value>) {
        out.push(s);
        for cte in s.pointer("/with_clause/ctes").and_then(Value::as_array).into_iter().flatten() {
            if let Some(body) = cte.pointer("/node/CommonTableExpr/ctequery/node/SelectStmt") {
                select(body, out);
            }
        }
        for item in s.get("from_clause").and_then(Value::as_array).into_iter().flatten() {
            from(item, out, &mut Vec::new());
        }
        for arm in ["larg", "rarg"] {
            if let Some(arm) = s.get(arm).filter(|a| !a.is_null()) {
                select(arm, out);
            }
        }
    }
    // `direct` gets the bodies of the non-LATERAL subqueries among the items.
    fn from<'v>(item: &'v Value, out: &mut Vec<&'v Value>, direct: &mut Vec<&'v Value>) {
        if let Some(j) = item.pointer("/node/JoinExpr") {
            for side in ["larg", "rarg"] {
                if let Some(side) = j.get(side) {
                    from(side, out, direct);
                }
            }
        } else if let Some(r) = item.pointer("/node/RangeSubselect") {
            if let Some(body) = r.pointer("/subquery/node/SelectStmt") {
                if r.get("lateral").and_then(Value::as_bool) != Some(true) {
                    direct.push(body);
                }
                select(body, out);
            }
        }
    }
    let (mut surfacing, mut uncorrelated) = (Vec::new(), Vec::new());
    let Some(top) = tree.pointer("/stmts/0/stmt/node").and_then(Value::as_object).and_then(|m| m.values().next()) else { return (surfacing, uncorrelated) };
    for cte in top.pointer("/with_clause/ctes").and_then(Value::as_array).into_iter().flatten() {
        if let Some(body) = cte.pointer("/node/CommonTableExpr/ctequery/node/SelectStmt") {
            uncorrelated.push(body);
            select(body, &mut surfacing);
        }
    }
    if tree.pointer("/stmts/0/stmt/node/SelectStmt").is_some() {
        surfacing.push(top);
        for arm in ["larg", "rarg"] {
            if let Some(arm) = top.get(arm).filter(|a| !a.is_null()) {
                select(arm, &mut surfacing);
            }
        }
    }
    let items = ["from_clause", "using_clause"].into_iter().flat_map(|key| top.get(key).and_then(Value::as_array).into_iter().flatten()).chain(top.get("source_relation"));
    for item in items {
        from(item, &mut surfacing, &mut uncorrelated);
    }
    (surfacing, uncorrelated)
}

/// Whether a SELECT, as the parse tree's JSON writes it, groups by grouping sets: `ROLLUP`, `CUBE`
/// or `GROUPING SETS` in its own GROUP BY.
fn groups_by_sets(select: &Value) -> bool {
    select.get("group_clause").and_then(Value::as_array).is_some_and(|items| items.iter().any(|i| i.pointer("/node/GroupingSet").is_some()))
}

fn relnames_in(v: &Value) -> Vec<String> {
    let mut out = Vec::new();
    visit(v, &mut |key, node| {
        if key == "RangeVar" {
            if let Some(rel) = node.get("relname").and_then(|r| r.as_str()) {
                out.push(rel.to_string());
            }
        }
    });
    out
}

/// The last name of a list of `String` nodes: a function's, an operator's or a type's, without its schema.
pub(crate) fn last_sval(list: Option<&Value>) -> Option<&str> {
    list?.as_array()?.last()?.get("node")?.get("String")?.get("sval")?.as_str()
}

/// Generic walk: calls `f(key, value)` for every object entry, recursing into everything.
pub(crate) fn visit(v: &Value, f: &mut dyn FnMut(&str, &Value)) {
    match v {
        Value::Object(map) => {
            for (k, val) in map {
                f(k, val);
                visit(val, f);
            }
        }
        Value::Array(items) => {
            for item in items {
                visit(item, f);
            }
        }
        _ => {}
    }
}

enum Destination<'a> {
    Named(&'a Value),
    Position(usize),
}

/// Consecutive subscripts address one element of a multidimensional
/// array. A slice instead takes an array, not an element.
fn part_path(items: &[Value]) -> Vec<Part> {
    let mut path = Vec::new();
    for item in items {
        if let Some(name) = item.pointer("/node/String/sval").and_then(Value::as_str) {
            path.push(Part::Field(name.to_string()));
        } else if item.pointer("/node/AIndices/is_slice").and_then(Value::as_bool) == Some(false) {
            if path.last() != Some(&Part::Element) {
                path.push(Part::Element);
            }
        } else {
            return vec![Part::Other];
        }
    }
    path
}

/// SET (a, b) = ($1, $2) has a target per column, each the `colno`th
/// element of the row. A subquery's column is no value written whole.
fn set_values(targets: Option<&Value>, mut write: impl FnMut(&Value, Destination<'_>)) {
    for target in targets.and_then(Value::as_array).into_iter().flatten() {
        let Some(rt) = target.pointer("/node/ResTarget") else { continue };
        let val = match rt.pointer("/val/node/MultiAssignRef") {
            Some(multi) => multi.get("colno").and_then(Value::as_u64).and_then(|c| usize::try_from(c).ok()?.checked_sub(1)).and_then(|i| {
                let args = multi.pointer("/source/node/RowExpr/args")?.as_array()?;
                args.iter().take_while(|arg| !spreads(arg)).nth(i)
            }),
            None => rt.get("val"),
        };
        if let Some(val) = val {
            write(val, Destination::Named(rt));
        }
    }
}

/// A VALUES row or the target list of the SELECT feeding an INSERT.
fn insert_values(columns: Option<&Value>, values: Option<&Value>, mut write: impl FnMut(&Value, Destination<'_>)) {
    let columns = columns.and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
    for (i, item) in values.and_then(Value::as_array).into_iter().flatten().enumerate() {
        let val = item.pointer("/node/ResTarget/val").unwrap_or(item);
        if spreads(val) { break }
        if columns.is_empty() {
            write(val, Destination::Position(i));
        } else if let Some(rt) = columns.get(i).and_then(|c| c.pointer("/node/ResTarget")) {
            write(val, Destination::Named(rt));
        }
    }
}

/// In a VALUES row, a SELECT list or a row assignment, a star shifts every
/// following value out of its syntactic position. See [`crate::infer::spreads`].
fn spreads(wrapper: &Value) -> bool {
    let Some(node) = wrapper.get("node") else { return false };
    let fields = node.get("ColumnRef").and_then(|c| c.get("fields"))
        .or_else(|| node.get("AIndirection")?.get("indirection"));
    fields.and_then(Value::as_array).is_some_and(|items| items.iter().any(|n| n.get("node").is_some_and(|v| v.get("AStar").is_some())))
}

/// The parameter a node is, bare: no cast around it.
fn bare_param_number(wrapper: &Value) -> Option<i32> {
    wrapper.get("node")?.get("ParamRef")?.get("number").and_then(|n| n.as_i64()).map(|n| n as i32)
}

/// Where the parameter a node is, possibly through casts, stands: the byte offset of its `$n`.
fn param_location(wrapper: &Value) -> Option<usize> {
    let inner = wrapper.get("node")?;
    if let Some(p) = inner.get("ParamRef") {
        return p.get("location").and_then(Value::as_u64).map(|l| l as usize);
    }
    inner.get("TypeCast")?.get("arg").and_then(param_location)
}

/// A node wrapper (`{"node": {"ParamRef": …}}`) that is a parameter, possibly through casts.
fn direct_param_number(wrapper: &Value) -> Option<i32> {
    let inner = wrapper.get("node")?;
    if let Some(p) = inner.get("ParamRef") {
        return p.get("number").and_then(|n| n.as_i64()).map(|n| n as i32);
    }
    if let Some(t) = inner.get("TypeCast") {
        return t.get("arg").and_then(direct_param_number);
    }
    None
}

/// Parser error strings carry a location suffix worth keeping, but strip the noisy prefix.
fn clean_parse_error(msg: &str) -> String {
    msg.trim_start_matches("Error { message: \"").trim_end_matches("\" }").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn select_is_query() {
        let a = analyze("SELECT id FROM todos WHERE owner_id = $1").unwrap();
        assert_eq!(a.kind, StatementKind::Query);
        assert_eq!(a.read_set, vec!["todos"]);
        assert!(a.write_set.is_empty());
    }

    #[test]
    fn insert_is_mutation_with_returning() {
        let a = analyze("INSERT INTO todos (title) VALUES ($1) RETURNING id").unwrap();
        assert_eq!(a.kind, StatementKind::Mutation);
        assert!(a.has_returning);
        assert_eq!(a.write_set, vec!["todos"]);
    }

    #[test]
    fn cte_write_makes_select_a_mutation() {
        let a = analyze("WITH ins AS (INSERT INTO audit (x) VALUES ($1) RETURNING id) SELECT id FROM ins").unwrap();
        assert_eq!(a.kind, StatementKind::Mutation);
        assert!(a.write_set.contains(&"audit".to_string()));
    }

    #[test]
    fn locking_clause_detected() {
        let a = analyze("SELECT id FROM todos FOR UPDATE").unwrap();
        assert!(a.has_locking);
    }

    #[test]
    fn a_parameter_written_whole_to_a_column_names_it() {
        use Filled::{Name, Position};
        let a = analyze("INSERT INTO notes (title, body) VALUES ($1, $2::text), ($3, lower($4)) ON CONFLICT (title) DO UPDATE SET body = $5").unwrap();
        let notes = |n: i32, column: &str| (n, "notes".to_string(), Name(column.to_string()));
        assert_eq!(a.filled, vec![notes(5, "body"), notes(1, "title"), notes(2, "body"), notes(3, "title")]);
        let a = analyze("INSERT INTO notes VALUES ($1, $2)").unwrap();
        assert_eq!(a.filled, vec![(1, "notes".into(), Position(0)), (2, "notes".into(), Position(1))]);
        let a = analyze("UPDATE notes SET body = $1, title = upper($2) WHERE id = $3").unwrap();
        assert_eq!(a.filled, vec![(1, "notes".into(), Name("body".into()))]);
        assert!(analyze("SELECT $1::text AS x").unwrap().filled.is_empty());
        // Under every cast Reylo writes, as the bare parameter, and an element of a row value.
        let a = analyze("INSERT INTO notes (a, b, c, d, e) VALUES ($1::int, $2::text, $3::numeric, $4::json, $5::jsonb::json) ON CONFLICT (a) DO UPDATE SET (b, c) = ($6::text, $7)").unwrap();
        let named = |n: i32, column: &str| (n, "notes".to_string(), Name(column.to_string()));
        assert_eq!(a.filled, vec![named(6, "b"), named(7, "c"), named(1, "a"), named(2, "b"), named(3, "c"), named(4, "d"), named(5, "e")]);
        let a = analyze("UPDATE notes SET (title, body) = ($1, $2::text), done = $3::boolean WHERE id = $4::int").unwrap();
        assert_eq!(a.filled, vec![named(1, "title"), named(2, "body"), named(3, "done")]);
        assert!(analyze("UPDATE notes SET (title, body) = (SELECT $1::text, $2::text) WHERE id = 1").unwrap().filled.is_empty());
    }

    #[test]
    fn a_bare_parameter_written_whole_is_named_and_a_cast_one_is_not() {
        use Filled::{Name, Position};
        let named = |n: i32, column: &str| (n, "notes".to_string(), Name(column.to_string()));
        let a = analyze("INSERT INTO notes (a, b, c) VALUES ($1, $2::text, lower($3)) ON CONFLICT (a) DO UPDATE SET (b, c) = ($4, $5::int), d = $6").unwrap();
        assert_eq!(a.bare, vec![named(4, "b"), named(6, "d"), named(1, "a")]);
        // The SELECT that feeds an INSERT, as a VALUES row; not a set operation's arms.
        let a = analyze("INSERT INTO notes (a, b, c) SELECT $1, $2::text, x FROM t").unwrap();
        assert_eq!(a.bare, vec![named(1, "a")]);
        assert_eq!(analyze("INSERT INTO notes SELECT $1, $2").unwrap().bare, vec![(1, "notes".into(), Position(0)), (2, "notes".into(), Position(1))]);
        assert!(analyze("INSERT INTO notes (a) SELECT $1 UNION ALL SELECT $2").unwrap().bare.is_empty());
        assert_eq!(analyze("INSERT INTO notes SELECT $1, t.*, $2 FROM t").unwrap().bare, vec![(1, "notes".into(), Position(0))]);
        assert_eq!(analyze("INSERT INTO notes VALUES ($1, (row(1,2)).*, $2)").unwrap().bare, vec![(1, "notes".into(), Position(0))]);
        assert_eq!(analyze("UPDATE notes SET (a,b,c,d) = ($1, (row(1,2)).*, $2), e = $3").unwrap().bare, vec![named(1, "a"), named(3, "e")]);
        assert_eq!(analyze("UPDATE notes SET a = $1, b = $2::text WHERE id = $3").unwrap().bare, vec![named(1, "a")]);
        // A relation named with its schema keeps it, as the write set names it.
        let a = analyze("UPDATE app.notes SET a = $1 WHERE id = $2").unwrap();
        assert_eq!(a.bare, vec![(1, "app.notes".to_string(), Name("a".into()))]);
        assert_eq!(a.write_set, ["app.notes"]);
    }

    #[test]
    fn field_and_subscript_assignments_convert_but_do_not_fill_the_column() {
        for sql in [
            "UPDATE t SET doc['key'] = $1, pair.x = $2",
            "UPDATE t SET (doc['key'], pair.x) = ($1, $2)",
            "INSERT INTO t (doc['key'], pair.x) VALUES ($1, $2)",
            "INSERT INTO t (doc['key'], pair.x) SELECT $1, $2",
            "INSERT INTO t DEFAULT VALUES ON CONFLICT (id) DO UPDATE SET doc['key'] = $1, pair.x = $2",
            "MERGE INTO t USING s ON t.id = s.id WHEN MATCHED THEN UPDATE SET doc['key'] = $1 WHEN NOT MATCHED THEN INSERT (pair.x) VALUES ($2)",
        ] {
            let (a, Writes { parts, .. }) = with_writes(sql).unwrap();
            assert!(a.filled.is_empty() && a.bare.is_empty() && a.selected.is_empty() && a.inherited_fills.is_empty(), "{sql}");
            assert_eq!(parts.len(), 2, "{sql}");
            assert_eq!(parts[0].path, [Part::Element], "{sql}");
            assert_eq!(parts[1].path, [Part::Field("x".into())], "{sql}");
            assert_eq!(converted_at(sql).unwrap(), sql.match_indices('$').map(|(i, _)| i).collect::<Vec<_>>(), "{sql}");
        }
        let (_, Writes { parts, .. }) = with_writes("UPDATE t SET points[1][2].x = $1, a[1:2] = $2, b[1] = $3::text").unwrap();
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[0].path, [Part::Element, Part::Field("x".into())]);
        assert_eq!(parts[1].path, [Part::Other]);
        let a = analyze("INSERT INTO t (doc['key'], author) VALUES ($1, $2)").unwrap();
        assert_eq!(a.bare, [(2, "t".to_string(), Filled::Name("author".to_string()))]);
    }

    #[test]
    fn merge_actions_write_the_target_by_name_or_position() {
        let sql = "MERGE INTO notes n USING src s ON n.id=s.id WHEN MATCHED THEN UPDATE SET (a,b)=($1, $2::int) WHEN NOT MATCHED THEN INSERT (b,a) VALUES ($3,$4)";
        let m = analyze(sql).unwrap();
        let named = |n, column: &str| (n, "notes".to_string(), Filled::Name(column.to_string()));
        assert_eq!(m.filled, [named(1, "a"), named(2, "b"), named(3, "b"), named(4, "a")]);
        assert_eq!(m.bare, [named(1, "a"), named(3, "b"), named(4, "a")]);
        assert_eq!(m.inherited_fills, [named(1, "a"), named(2, "b")]);
        assert_eq!(m.written_at, sql.match_indices('$').map(|(i, _)| i).collect::<Vec<_>>());
        let m = analyze("MERGE INTO notes n USING src s ON n.id=s.id WHEN NOT MATCHED THEN INSERT VALUES (s.id, $1, $2 + 1)").unwrap();
        assert_eq!(m.bare, [(1, "notes".to_string(), Filled::Position(1))]);
    }

    #[test]
    fn a_dot_or_a_capital_inside_a_quoted_name_stays_part_of_it() {
        let a = analyze(r#"INSERT INTO "a.b" (id) SELECT id FROM a.b JOIN "Users" u ON true JOIN app."x.y" ON true RETURNING id"#).unwrap();
        assert_eq!(a.write_set, [r#""a.b""#]);
        assert_eq!(a.read_set, [r#""Users""#, "a.b", r#"app."x.y""#]);
        let a = analyze(r#"UPDATE "a.b" SET note = $1 WHERE id = 1"#).unwrap();
        assert_eq!(a.bare, vec![(1, r#""a.b""#.to_string(), Filled::Name("note".into()))]);
        // A WITH query's name is never a table, but a schema-qualified one of its name is.
        let a = analyze(r#"WITH "a.b" AS (SELECT 1) SELECT * FROM "a.b", public."a.b""#).unwrap();
        assert_eq!(a.read_set, [r#"public."a.b""#]);
        assert_eq!(relation_name("", r#"say "hi""#), r#""say ""hi""""#);
        // An UPDATE's FROM is walked before its WITH, and still names the WITH query.
        let a = analyze("WITH stale AS (SELECT id FROM posts) UPDATE posts SET v = 1 FROM stale WHERE posts.id = stale.id").unwrap();
        assert_eq!(a.read_set, ["posts"]);
        assert_eq!(a.write_set, ["posts"]);
        // A write's target is a table, even one a WITH query of the statement is named like.
        let a = analyze("WITH users AS (SELECT 1 AS id) UPDATE users SET v = 1 FROM users u2 RETURNING users.id").unwrap();
        assert_eq!(a.write_set, ["users"]);
        assert!(a.read_set.is_empty());
    }

    #[test]
    fn a_relation_is_read_wherever_the_statement_names_it() {
        // Every clause a subquery may stand in, each read by a statement of its own.
        for sql in [
            "SELECT (SELECT array_agg(w) FROM v)[1]",
            "SELECT 1 LIMIT (SELECT max(w) FROM v)",
            "SELECT 1 OFFSET (SELECT max(w) FROM v)",
            "VALUES ((SELECT max(w) FROM v))",
            "SELECT CASE (SELECT max(w) FROM v) WHEN 1 THEN 'a' END",
            "SELECT count(*) FILTER (WHERE EXISTS (SELECT 1 FROM v)) FROM t",
            "SELECT row_number() OVER (ORDER BY (SELECT max(w) FROM v)) FROM t",
            "SELECT row_number() OVER w FROM t WINDOW w AS (PARTITION BY (SELECT max(w) FROM v))",
            "SELECT string_agg(name, ',' ORDER BY (SELECT max(w) FROM v)) FROM t",
            "SELECT ARRAY[(SELECT max(w) FROM v)]",
            "SELECT make_interval(days => (SELECT max(w) FROM v))",
            "SELECT DISTINCT ON ((SELECT max(w) FROM v)) 1",
            "SELECT ((SELECT max(w) FROM v))::text COLLATE \"C\"",
            "SELECT (SELECT max(w) FROM v) IN (SELECT 1)",
            "SELECT 1 FROM t GROUP BY GROUPING SETS ((SELECT max(w) FROM v))",
            "SELECT id FROM v TABLESAMPLE system (100)",
            "INSERT INTO t (id) VALUES (1) ON CONFLICT (id) DO UPDATE SET id = (SELECT max(w) FROM v)",
            "INSERT INTO t (id) VALUES (1) RETURNING (SELECT max(w) FROM v)",
            "MERGE INTO t USING s ON t.id = s.id WHEN MATCHED AND EXISTS (SELECT 1 FROM v) THEN DELETE",
            "SELECT * FROM XMLTABLE('/r' PASSING (SELECT x FROM v) COLUMNS a int)",
        ] {
            let a = analyze(sql).unwrap();
            assert!(a.read_set.contains(&"v".to_string()), "{sql}: {:?}", a.read_set);
            assert!(a.named.contains(&"v".to_string()), "{sql}: {:?}", a.named);
        }
        // A name a WITH query takes is the table's where that query is not in scope: in its own
        // body, and in a WITH query before it.
        for sql in ["WITH v AS (SELECT * FROM v) SELECT id FROM v", "WITH a AS (SELECT id FROM v), v AS (SELECT 1 AS id) SELECT id FROM a"] {
            let a = analyze(sql).unwrap();
            assert!(!a.read_set.contains(&"v".to_string()), "{sql}: {:?}", a.read_set);
            assert!(a.named.contains(&"v".to_string()), "{sql}: {:?}", a.named);
        }
        for sql in [
            "WITH v AS (SELECT 1 AS id) SELECT id FROM v WHERE id IN (SELECT id FROM v)",
            "WITH v AS (SELECT 1 AS id), a AS (SELECT id FROM v) SELECT id FROM a",
            "WITH RECURSIVE v AS (SELECT 1 AS id UNION ALL SELECT id + 1 FROM v WHERE id < 9) SELECT id FROM v",
            "WITH RECURSIVE a AS (SELECT id FROM v), v AS (SELECT 1 AS id) SELECT id FROM a",
            "WITH v AS (SELECT 1 AS id) INSERT INTO t SELECT id FROM v",
            "WITH v AS (SELECT 1 AS id) (SELECT id FROM v) UNION (SELECT id FROM v)",
        ] {
            assert!(analyze(sql).unwrap().named.iter().all(|n| n != "v"), "{sql}");
        }
        assert_eq!(analyze("SELECT (WITH v AS (SELECT 1) SELECT 1 FROM v), (SELECT 1 FROM v)").unwrap().named, ["v"]);
        // A locking clause names FROM items, never relations of their own.
        let a = analyze("SELECT u.id FROM users u FOR UPDATE OF u").unwrap();
        assert_eq!((a.read_set, a.named), (vec!["users".to_string()], vec!["users".to_string()]));
    }

    #[test]
    fn a_field_selection_names_what_it_may_call() {
        let fields = |sql: &str| {
            let mut fields = analyze(sql).unwrap().fields;
            fields.sort_unstable();
            fields
        };
        assert!(fields("SELECT t.touch FROM t").is_empty());
        assert_eq!(analyze("SELECT t.touch FROM t").unwrap().columns, [("t".to_string(), "touch".to_string())]);
        assert_eq!(fields("SELECT s.touch FROM (SELECT 1) s"), ["touch"]);
        assert_eq!(fields("SELECT (t).touch FROM t"), ["touch"]);
        assert_eq!(fields("SELECT x.nextval FROM to_regclass('s') x"), ["nextval"]);
        assert_eq!(fields("SELECT (p.home).stamp FROM people p"), ["stamp"]);
        assert!(fields("SELECT app.people.stamp FROM app.people").is_empty());
        assert_eq!(fields("SELECT ('s'::regclass).nextval"), ["nextval"]);
        assert!(fields("SELECT t.*, id, (t.a)[1] FROM t").is_empty());
        // What a write sets is a column, and a function never.
        assert!(fields("UPDATE people SET home.city = 'x', id = 1").is_empty());
    }

    #[test]
    fn a_qualified_column_of_a_relation_names_the_relation() {
        let columns = |sql: &str| analyze(sql).unwrap().columns;
        let pair = |t: &str, f: &str| (t.to_string(), f.to_string());
        assert_eq!(columns("SELECT t.name, u.path FROM t JOIN app.pages u ON true WHERE (t).x = 1"), [pair("app.pages", "path"), pair("t", "name")]);
        assert_eq!(columns("SELECT app.pages.path, pages.id, x.app.pages.v FROM app.pages"), [pair("app.pages", "id"), pair("app.pages", "path"), pair("app.pages", "v")]);
        assert_eq!(columns("UPDATE t AS w SET a = 1 FROM u WHERE w.name = u.name RETURNING w.path"), [pair("t", "name"), pair("t", "path"), pair("u", "name")]);
        // A FROM item that is no relation, a WITH query, a function, a join's alias, and a name two
        // FROM items share with different relations.
        for sql in [
            "SELECT s.f FROM (SELECT 1 AS f) s",
            "WITH c AS (SELECT 1 AS f) SELECT c.f FROM c",
            "SELECT x.f FROM unnest(ARRAY[1]) x",
            "SELECT unnest.f FROM unnest(ARRAY[1])",
            "SELECT j.f FROM (t JOIN u USING (id)) j",
            "SELECT x.f FROM t AS x (a, b)",
            "SELECT (SELECT q.f FROM t JOIN u USING (id) AS q) FROM v q",
            "INSERT INTO t AS x (id) VALUES (1) ON CONFLICT (id) DO UPDATE SET a = (SELECT excluded.f FROM v excluded)",
            "UPDATE t SET a = 1 RETURNING WITH (OLD AS o) (SELECT o.f FROM v o)",
            "DELETE FROM t RETURNING (SELECT old.f FROM v old)",
            "SELECT x.f FROM t x WHERE EXISTS (SELECT 1 FROM u x)",
            "SELECT t.f FROM t, (SELECT 1 AS f) t2 WHERE t2.f = 1 UNION SELECT t.f FROM (SELECT 1 AS f) t",
        ] {
            assert!(columns(sql).iter().all(|(_, f)| f != "f"), "{sql}: {:?}", columns(sql));
        }
        // A write's own rows are its relation's, and where no write makes them, `old`, `new` and
        // `excluded` are aliases like any other.
        assert_eq!(columns("UPDATE t SET a = 1 RETURNING new.f, old.g"), [pair("t", "f"), pair("t", "g")]);
        assert_eq!(columns("INSERT INTO app.t (a) VALUES (1) ON CONFLICT (a) DO UPDATE SET b = excluded.f RETURNING WITH (OLD AS o) o.g"), [pair("app.t", "f"), pair("app.t", "g")]);
        assert_eq!(columns("SELECT new.f - old.f FROM v old JOIN v new ON true, v excluded WHERE excluded.f = 1"), [pair("v", "f")]);
    }

    #[test]
    fn select_into_is_a_command_that_creates_a_table() {
        for sql in [
            "SELECT * INTO c2 FROM c",
            "SELECT * INTO c2 FROM c UNION ALL SELECT * FROM c",
            "(SELECT * INTO c2 FROM c) INTERSECT (SELECT * FROM c)",
            "((SELECT * INTO c2 FROM c) EXCEPT SELECT * FROM c) UNION SELECT * FROM c",
            "WITH x AS (SELECT 1 AS a) SELECT * INTO c2 FROM x",
        ] {
            assert!(matches!(analyze(sql), Err(AnalyzeError::UnsupportedStatement)), "{sql}");
        }
        assert!(analyze("SELECT * FROM c UNION ALL SELECT * FROM c").is_ok());
    }

    #[test]
    fn nullable_side_of_outer_joins() {
        let a = analyze("SELECT p.id, u.name FROM posts p LEFT JOIN users u ON u.id = p.author_id").unwrap();
        assert_eq!(a.nullable_tables, vec!["users"]);
        let b = analyze("SELECT * FROM a RIGHT JOIN b ON true").unwrap();
        assert_eq!(b.nullable_tables, vec!["a"]);
        let c = analyze("SELECT * FROM a FULL JOIN b ON true").unwrap();
        assert_eq!(c.nullable_tables, vec!["b", "a"]);
        let d = analyze("SELECT * FROM a JOIN b ON true").unwrap();
        assert!(d.nullable_tables.is_empty());
    }

    #[test]
    fn a_strict_test_in_the_where_or_a_later_inner_join_reduces_an_outer_join() {
        let reduced = |sql: &str| {
            let a = analyze(sql).unwrap();
            (a.nullable_tables, a.reductions.into_iter().map(|(rel, witnesses)| (rel, witnesses.len())).collect::<Vec<_>>())
        };
        // The shapes beyond a bare comparison: a strict function, an OR of strict arms, IN, LIKE.
        for sql in [
            "SELECT p.id FROM posts p LEFT JOIN users u ON u.id = p.author_id WHERE lower(u.name) = 'x'",
            "SELECT p.id FROM posts p LEFT JOIN users u ON u.id = p.author_id WHERE u.name LIKE 'a%' OR u.name LIKE 'b%'",
            "SELECT p.id FROM posts p LEFT JOIN users u ON u.id = p.author_id WHERE u.name IN ('a', 'b')",
            "SELECT p.id FROM posts p LEFT JOIN users u ON u.id = p.author_id WHERE u.age BETWEEN 1 AND 9",
            "SELECT p.id FROM posts p LEFT JOIN users u ON u.id = p.author_id WHERE NOT (u.name IS NULL)",
            // A later inner join's ON reads `u`'s column, so the null-extended rows fail it.
            "SELECT p.id FROM posts p LEFT JOIN users u ON u.id = p.author_id JOIN teams t ON t.id = u.team_id",
        ] {
            let (nullable, reductions) = reduced(sql);
            assert!(nullable.is_empty(), "{sql}: {nullable:?}");
            assert_eq!(reductions.len(), 1, "{sql}");
        }
        for sql in [
            // One arm is not strict in `u`, an `IS NULL` keeps the null extension, and the
            // later join is itself a LEFT JOIN.
            "SELECT p.id FROM posts p LEFT JOIN users u ON u.id = p.author_id WHERE u.name = 'a' OR p.id = 1",
            "SELECT p.id FROM posts p LEFT JOIN users u ON u.id = p.author_id WHERE u.name IS NULL",
            "SELECT p.id FROM posts p LEFT JOIN users u ON u.id = p.author_id LEFT JOIN teams t ON t.id = u.team_id",
            // `coalesce` answers for a NULL, and so does `||` over arrays.
            "SELECT p.id FROM posts p LEFT JOIN users u ON u.id = p.author_id WHERE coalesce(u.name, 'x') = 'x'",
            // An outer join above the inner join nulls `u` again.
            "SELECT a.id FROM a LEFT JOIN (posts p LEFT JOIN users u ON u.id = p.author_id JOIN teams t ON t.id = u.team_id) ON p.id = a.post_id",
            // The test reads another occurrence of the table than the one the join nulls, or a
            // subquery that goes by the table's name.
            "SELECT b.name FROM users a LEFT JOIN users b ON b.id = a.boss WHERE a.id = $1",
            "SELECT x.name FROM (SELECT b.name FROM users a LEFT JOIN users b ON b.id = a.boss) x, users u WHERE u.id = $1",
            "SELECT u.name FROM posts p LEFT JOIN users u ON u.id = p.author_id CROSS JOIN (SELECT 1 AS id) AS users WHERE users.id = 1",
            "SELECT u.name FROM posts p LEFT JOIN users u ON u.id = p.author_id JOIN teams t ON t.id = u.team_id, users v WHERE v.id = 1",
            // An alias on the join hides `u`: `u.a` reads the join's column, which may be `posts`'s,
            // and an ON inside the join reduces nothing, since the host reads its `u` as the alias.
            "SELECT u.a FROM (posts p LEFT JOIN users u ON u.id = p.author_id) AS u(a) WHERE u.a IS NOT NULL",
            "SELECT 1 FROM (posts p LEFT JOIN users u ON u.id = p.author_id) AS u(a) JOIN teams t ON t.id = u.a",
            "SELECT 1 FROM (posts p LEFT JOIN users u ON u.id = p.author_id JOIN teams t ON t.id = u.n) AS u(n)",
        ] {
            let (nullable, _) = reduced(sql);
            assert!(nullable.contains(&"users".to_string()), "{sql}: {nullable:?}");
        }
        // A table the statement reads by its own name.
        let (nullable, _) = reduced("SELECT posts.id FROM posts LEFT JOIN users ON users.id = posts.author_id WHERE users.name = 'x'");
        assert!(nullable.is_empty(), "{nullable:?}");
        // The WHERE's tests and a later inner join's are each a witness, for the host to take the one it proves.
        let (_, reductions) = reduced("SELECT p.id FROM posts p LEFT JOIN users u ON u.id = p.author_id JOIN teams t ON t.id = u.team_id WHERE u.name = 'x'");
        assert_eq!(reductions, vec![("users".to_string(), 2)]);
    }

    #[test]
    fn an_outer_join_that_nulls_a_with_query_nulls_what_it_reads() {
        // The describe traces `t.label` through both queries to `tags`, so `tags` is nulled too.
        let a = analyze("WITH t AS (SELECT * FROM tags), u AS (SELECT * FROM t JOIN bar ON true) SELECT * FROM people p LEFT JOIN u ON false").unwrap();
        assert_eq!(a.nullable_tables, vec!["u"]);
        assert_eq!(a.nulled_tables(a.nullable_tables.clone()), vec!["u", "t", "bar", "tags"]);
        // A query no outer join nulls brings nothing.
        let b = analyze("WITH t AS (SELECT * FROM tags) SELECT * FROM t LEFT JOIN people p ON false").unwrap();
        assert_eq!(b.nulled_tables(b.nullable_tables.clone()), vec!["people"]);
        // A data-modifying query brings its target, whose RETURNING columns the describe traces.
        let c = analyze("WITH i AS (INSERT INTO tags VALUES (1, 'a') RETURNING *) SELECT * FROM bar b LEFT JOIN i ON false").unwrap();
        assert_eq!(c.nulled_tables(c.nullable_tables.clone()), vec!["i", "tags"]);
    }

    #[test]
    fn a_long_chain_of_with_queries_reads_in_time_linear_in_its_length() {
        // Each query reads the one before: an outer join that nulls the last nulls every query of
        // the chain and the table under it, found once each rather than once per query per pass.
        let n = 3_000;
        let chain = (1..n).fold("WITH c0 AS (SELECT * FROM tags)".to_string(), |q, i| format!("{q}, c{i} AS (SELECT * FROM c{})", i - 1));
        let a = analyze(&format!("{chain} SELECT * FROM people p LEFT JOIN c{} ON false", n - 1)).unwrap();
        let nulled = a.nulled_tables(a.nullable_tables.clone());
        assert_eq!(nulled.len(), n + 1);
        assert_eq!(nulled.last().map(String::as_str), Some("tags"));
    }

    #[test]
    fn outer_join_and_repeated_table_flags() {
        let a = analyze("SELECT a.id FROM a LEFT JOIN b ON b.a_id = a.id").unwrap();
        assert!(a.has_outer_join);
        let b = analyze("SELECT x.id FROM t x JOIN t y ON y.parent = x.id").unwrap();
        assert!(b.has_repeated_table);
        let c = analyze("SELECT 1 UNION SELECT 2").unwrap();
        assert!(c.has_set_op);
        assert!(analyze("SELECT owner_id, count(*) FROM todos GROUP BY ROLLUP (owner_id)").unwrap().has_grouping_sets);
        let nested = analyze("SELECT x FROM (SELECT a AS x FROM t GROUP BY CUBE (a)) s JOIN u ON true").unwrap();
        assert!(!nested.has_grouping_sets);
        assert_eq!(nested.nullable_tables, vec!["t".to_string()]);
        // A key that may read an outer query's column nulls every table.
        let lateral = analyze("SELECT s.x FROM o, LATERAL (SELECT o.a AS x FROM u GROUP BY ROLLUP (o.a)) s").unwrap();
        assert_eq!(lateral.nullable_tables, vec!["o".to_string(), "u".to_string()]);
        // One in a subquery expression reaches the result as the expression's value alone.
        assert!(analyze("SELECT o.a FROM o WHERE EXISTS (SELECT 1 FROM u GROUP BY ROLLUP (o.a))").unwrap().nullable_tables.is_empty());
        assert!(!analyze("SELECT owner_id, count(*) FROM todos GROUP BY owner_id").unwrap().has_grouping_sets);
        // A write in a WITH query stands below the statement's own, or below a SELECT.
        let nested = |sql: &str| analyze(sql).unwrap().nested_writes;
        assert!(nested("WITH i AS (INSERT INTO t VALUES (1) RETURNING *) UPDATE u SET a = 1 FROM i RETURNING i.a"));
        assert!(nested("WITH i AS (INSERT INTO t VALUES (1) RETURNING *) SELECT a FROM i"));
        assert!(!nested("INSERT INTO t VALUES (1) RETURNING a"));
        assert!(!nested("WITH s AS (SELECT 1 AS a) UPDATE u SET a = s.a FROM s RETURNING u.a"));
    }

    #[test]
    fn parameters_at_an_error_position() {
        // Postgres points "operator does not exist" at the operator, a datatype mismatch at the
        // expression, and "function does not exist" at the function name.
        let sql = "SELECT id FROM todos WHERE title = $1::int4 AND lower($2::int4) = 'x'";
        let pos = |needle: &str| sql.find(needle).unwrap() + 1;
        assert_eq!(params_at_position(sql, pos("= $1")), vec![1]);
        assert_eq!(params_at_position(sql, pos("$1")), vec![1]);
        assert_eq!(params_at_position(sql, pos("::int4 AND")), vec![1]);
        assert_eq!(params_at_position(sql, pos("lower")), vec![2]);
        assert!(params_at_position(sql, pos("todos")).is_empty());
        let both = "SELECT $1::int4 = $2::text";
        assert_eq!(params_at_position(both, both.find("= $2").unwrap() + 1), vec![1, 2]);
        assert!(params_at_position("SELECT (", 3).is_empty());
    }

    #[test]
    fn two_statements_rejected() {
        assert!(matches!(analyze("SELECT 1; SELECT 2"), Err(AnalyzeError::NotOneStatement(2))));
    }

    #[test]
    fn functions_collected_everywhere() {
        // greatest()/least() parse as MinMaxExpr, not FuncCall; abs() is a real call in LIMIT.
        let a = analyze("SELECT count(*), lower(title) FROM todos LIMIT abs($1::int)").unwrap();
        assert!(a.functions.contains(&"count".to_string()));
        assert!(a.functions.contains(&"lower".to_string()));
        assert!(a.functions.contains(&"abs".to_string()));
    }

    #[test]
    fn operators_and_types_collected_everywhere() {
        let a = analyze("SELECT x::numeric, y FROM t, jsonb_to_recordset($2) AS r(y citext) WHERE a = ANY($1::int[]) AND b LIKE 'x%' AND c IN (SELECT d FROM u) AND e @> '{}'::jsonb").unwrap();
        for o in ["=", "~~", "@>"] {
            assert!(a.operators.contains(&o.to_string()), "{o}: {:?}", a.operators);
        }
        for t in ["numeric", "int4", "jsonb", "citext"] {
            assert!(a.types.contains(&t.to_string()), "{t}: {:?}", a.types);
        }
        assert!(!a.changes_keys);
        for (sql, changes) in [
            ("INSERT INTO t (a) VALUES (1)", false),
            ("INSERT INTO t (a) VALUES (1) ON CONFLICT (a) DO NOTHING", false),
            ("INSERT INTO t (a) VALUES (1) ON CONFLICT (a) DO UPDATE SET a = 2", true),
            ("UPDATE t SET a = 1", true),
            ("DELETE FROM t", true),
            ("WITH d AS (DELETE FROM t RETURNING a) SELECT a FROM d", true),
        ] {
            assert_eq!(analyze(sql).unwrap().changes_keys, changes, "{sql}");
        }
    }
}
