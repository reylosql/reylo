//! The SQLite analysis, over SQLite's own resolved tree ([`crate::sqlite_tree`], produced by
//! `csrc/reylo_sqlite.c` from a patched amalgamation). SQLite resolves the names, the join sides,
//! every parameter's context and the DML target columns itself, and reports each expression's
//! affinity. What SQLite has no facts for stays here, as explicit tables: the result type and
//! nullability of the built-in functions, the type a function gives its arguments, the arithmetic
//! rule, and the row-count proof from the unique keys. The host runs two queries, one for the
//! schema DDL and one for the functions its SQLite has; everything else happens inside the engine.
//!
//! Two entries share the code: [`analyze`], replayed through the [`Host`] like every dialect, and
//! [`analyze_ddl`], for a host that holds a live connection and runs [`DDL_QUERY`] and
//! [`FUNCTIONS_QUERY`] on it itself, with [`Extras`] naming the scalar functions it registers there.

use crate::analysis::{bare, constant_key, diag, KeyClause, ResultTarget};
use crate::api::{Analysis, Column, Param, Scope};
use crate::dialect::Dialect;
use crate::fresh::Tables;
use crate::host::{as_str, Host, Lazy};
use crate::lex::{self, Lexed, Target};
use crate::sqlite_tree::{self as tree, From, Node, Sel, TableInfo, Tree};
use crate::types::{Cardinality, Field, FloatType, Kind, StatementKind, StringType, TupleType, Type};
use reylo_engine_core::implied::{self, excluded, held, implied, passing, Condition};
use reylo_engine_core::literal::{any_of, narrow, narrow_inside, same_values, Held, Literal};
use reylo_engine_core::schema::sqlite_int8_declared;

/// What the analysis reasons in: a value's storage class by the affinity name SQLite gives it
/// (`integer`, `real`, `text`, `blob`, `numeric`; `int8` for a value a column declared 64 bits wide
/// holds, `bool` for a truth value or a column declared BOOLEAN), the JSON a constructor builds,
/// or nothing known. The analysis hands each result column and parameter on as the format's type
/// ([`descriptor`]).
#[derive(Debug, Clone, PartialEq)]
enum Ty {
    Scalar { name: String },
    /// A `numeric` scalar that is a column's value as it is, under the type its table declares, as
    /// written (`DATE`, `uuid`, `BOOLEAN`): what a parameter beside it is, and what a value passed
    /// on (`max(created_at)`) still is. Two of different names are both `numeric` ([`one_name`]).
    /// `holds` is the one storage class a CHECK keeps the column to ([`class_kept`]), which its
    /// values are then of.
    Declared { name: String, holds: Option<&'static str> },
    /// A table's column read as it is inside a document: the type it has anywhere, under the type its
    /// table declares, as a result column's is ([`descriptor`]). `exact` where it holds that alone.
    Read { of: Box<Ty>, declared: String, exact: bool },
    Object { fields: Vec<TyField> },
    List { of: Box<Ty>, nullable_items: bool },
    /// A JSON array of exactly these values, in this order, each with whether it may be null.
    Tuple { items: Vec<(Ty, bool)> },
    /// A JSON object of any keys, each value one of these, with whether it may be null.
    Record { values: Vec<(Ty, bool)> },
    /// One of these documents, each JSON a constructor built ([`choice`]): what a `CASE`, `iif`,
    /// `coalesce`, `min`, `max`, `lag` or a compound hands back where each of its values builds one.
    Choice { options: Vec<Ty> },
    /// A scalar inside a document that is one of these values: the constants the statement writes,
    /// or a column's a CHECK lists ([`Analyzer::values`]). With none, it is always NULL.
    Constant { of: Box<Ty>, values: Vec<Literal> },
    Json { schema: Option<serde_json::Value> },
    Unknown,
}

#[derive(Debug, Clone, PartialEq)]
struct TyField {
    name: String,
    ty: Ty,
    nullable: bool,
}
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// The schema, as SQLite stores it: its `sql` column is the DDL the engine replays into its
/// in-memory copy. The replayed entry asks the host for it; a host with a connection of its own
/// runs it there and hands the rows to [`analyze_ddl`].
pub const DDL_QUERY: &str = "select sql from sqlite_schema where sql is not null and type in ('table', 'view', 'index', 'trigger') order by rowid";

/// The functions the host's SQLite has, which decide what a statement may call: SQLite builds
/// differ in them (the math functions, `soundex`, a newer release's additions), and the embedded
/// one has every optional family, so it alone would accept a call the host then refuses to run.
/// The replayed entry asks the host for it; a host with a connection of its own runs it there and
/// hands the rows to [`Extras::host`] through [`host_functions`]. A SQLite that cannot answer (an
/// old one whose pragma lacks these columns, or a service that refuses the pragma) is taken to
/// have what the embedded one has.
pub const FUNCTIONS_QUERY: &str = "select name, narg, type, builtin from pragma_function_list";

/// One row of [`FUNCTIONS_QUERY`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostFunction {
    pub name: String,
    /// The argument count as SQLite keeps it: -1 for any number.
    pub arity: i32,
    /// `s` for a scalar function, `a` for an aggregate, `w` for a window function.
    pub kind: char,
    /// Whether it is one SQLite builds in, rather than one the host's connection registers or an
    /// extension loads, which may stand in for a built-in of the same name (an application's own
    /// `lower()`).
    pub builtin: bool,
}

/// The rows of [`FUNCTIONS_QUERY`] as the host's function list; `None` when there is none to
/// read, since every SQLite has functions and an empty list would refuse every call.
pub fn host_functions(rows: &[Vec<serde_json::Value>]) -> Option<Vec<HostFunction>> {
    let listed: Vec<HostFunction> = rows
        .iter()
        .filter_map(|row| {
            let name = row.first().and_then(as_str)?.to_string();
            let arity = row.get(1).and_then(|v| v.as_i64().or_else(|| v.as_str()?.parse().ok())).unwrap_or(-1) as i32;
            let kind = row.get(2).and_then(as_str).and_then(|k| k.chars().next()).unwrap_or('s');
            let builtin = row.get(3).and_then(|v| v.as_i64().or_else(|| v.as_str()?.parse().ok())).is_none_or(|b| b != 0);
            Some(HostFunction { name, arity, kind, builtin })
        })
        .collect();
    (!listed.is_empty()).then_some(listed)
}

/// A scalar function the host registers on its own connection, which the engine's replay cannot
/// see: the replay registers a stub under the same name and argument count, so a statement calling
/// it prepares, and the function table types a call as `returns`, NULL only when an argument is.
/// A function the host vouches for as total, Postgres's `Trust::total` in SQLite's terms: NULL only
/// when an argument is, with the argument count SQLite resolves a call by.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TotalFunction {
    pub name: String,
    /// How many arguments it takes; -1 for any number.
    pub arity: i32,
    /// The storage class its value lands in.
    pub returns: Affinity,
}

/// A storage class a value lands in, as SQLite names a column's affinity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Affinity {
    Integer,
    Real,
    Text,
    Blob,
    Numeric,
    /// Any storage class: SQLite's "none".
    Any,
}

impl Affinity {
    /// The affinity's name, as the tree and the type model spell it.
    pub fn name(self) -> &'static str {
        match self {
            Affinity::Integer => "integer",
            Affinity::Real => "real",
            Affinity::Text => "text",
            Affinity::Blob => "blob",
            Affinity::Numeric => "numeric",
            Affinity::Any => "none",
        }
    }
}

/// What a host says of the SQLite on its own connection: the functions it registers there, and
/// the functions that SQLite has ([`FUNCTIONS_QUERY`]; `None` when it cannot list them).
#[derive(Debug, Clone, Default)]
pub struct Extras {
    pub total: Vec<TotalFunction>,
    pub host: Option<Vec<HostFunction>>,
}

impl Extras {
    /// The registration a call resolves to: SQLite prefers a host function over a built-in of the
    /// same name and argument count.
    fn function(&self, name: &str, args: usize) -> Option<&TotalFunction> {
        self.total.iter().find(|f| f.name.eq_ignore_ascii_case(name) && (f.arity < 0 || f.arity as usize == args))
    }
}

/// [`analyze_ddl`]'s answer: the analysis, and what the tree adds for a host that types a result
/// column by the spelling its table declares.
#[derive(Debug, Clone)]
pub struct SqliteAnalysis {
    pub analysis: Analysis,
    /// Per result column, the declared type of the table column it reads
    /// (`sqlite3_column_decltype`, through subqueries and views); `None` for an expression. Empty
    /// when the statement did not prepare.
    pub declared: Vec<Option<String>>,
    /// `sqlite3_stmt_readonly`; false when the statement did not prepare.
    pub readonly: bool,
    /// The unique keys of every table the statement reads or writes (through views and
    /// subqueries), by the table's name as its DDL spells it: every unique, non-partial index over
    /// plain columns, the `INTEGER PRIMARY KEY`, and `rowid` for a rowid table without one. The keys
    /// the row-count proof reads for every row, for a host that runs that proof over text of its own. Empty when
    /// the statement did not prepare.
    pub unique_keys: HashMap<String, Vec<Vec<String>>>,
    /// Per result column, whether it is a truth value: a comparison, `IN`, `BETWEEN`, `EXISTS`,
    /// `IS`, `IS NULL`, `NOT`, `AND`, `OR`, `TRUE` or `FALSE`, a `like`, `glob`, `regexp` or `match`
    /// call, or a `CASE`, `coalesce`, `ifnull`, `iif`, scalar subquery or subquery column whose
    /// every value is one. SQLite stores one as the integer 0 or 1, and its type stays `integer`;
    /// a host that types by meaning reads it as a boolean. Empty when the
    /// statement did not prepare.
    pub booleans: Vec<bool>,
}

/// The replayed entry: the host answers [`DDL_QUERY`] and [`FUNCTIONS_QUERY`] (session-scoped,
/// asked in one round), the rest is [`run`]. `marked` names the parameters cast to `nullable(…)`.
pub fn analyze(sql: &str, lexed: &Lexed, host: &Host, marked: &[String]) -> Lazy<Analysis> {
    let schema = host.rows(DDL_QUERY, Vec::new(), Scope::Session);
    let functions = host.rows(FUNCTIONS_QUERY, Vec::new(), Scope::Session);
    let (rows, functions) = (schema?, functions?);
    let ddl: Vec<String> = match rows {
        Ok(rows) => rows.iter().filter_map(|r| r.first().and_then(as_str)).map(String::from).collect(),
        Err(e) => return Some(bare(sql, lexed, Dialect::Sqlite, vec![diag(format!("Cannot read the schema: {}", e.message), 0, 1, 5)])),
    };
    // A host that cannot list its functions keeps the embedded SQLite's.
    let extras = Extras { total: Vec::new(), host: functions.ok().and_then(|rows| host_functions(&rows)) };
    Some(run(sql, lexed, &ddl, &extras, marked).analysis)
}

/// The direct entry, for a host with a connection of its own: `ddl` is the `sql` column of
/// [`DDL_QUERY`] run there, `extras` the functions it registers there. No round trip; a lex
/// error, a prepare error (SQLite's own message, at its offset) and a replay failure come back as
/// diagnostics, as on the replayed path.
pub fn analyze_ddl(sql: &str, ddl: &[String], extras: &Extras) -> SqliteAnalysis {
    crate::stack::run(|| analyze_ddl_here(sql, ddl, extras))
}

fn analyze_ddl_here(sql: &str, ddl: &[String], extras: &Extras) -> SqliteAnalysis {
    match crate::analysis::lexed(sql, Dialect::Sqlite) {
        Ok(lexed) => run(sql, &lexed, ddl, extras, &[]),
        Err(analysis) => SqliteAnalysis { analysis, declared: Vec::new(), readonly: false, unique_keys: HashMap::new(), booleans: Vec::new() },
    }
}

/// How the statement writes its result columns: a write's `RETURNING`, or a query's select list, the
/// first arm's of a compound, whose names are the result's. SQLite has expanded each `*` by now, into
/// columns it names. `None` for a write without `RETURNING`.
fn result_targets(t: &Tree) -> Option<Vec<ResultTarget>> {
    // `RETURNING`'s names are not resolved yet where the serializer reads them.
    let target = |c: &tree::Col| if c.named || matches!(c.expr.op.as_str(), "column" | "id" | "dot") { ResultTarget::Named } else { ResultTarget::Unnamed(None) };
    if let Some(returning) = &t.returning {
        return Some(returning.iter().map(target).collect());
    }
    let mut first = t.statement.as_ref().filter(|_| t.dml.is_none())?;
    while let Some(prior) = first.prior.as_deref() {
        first = prior;
    }
    // `values (1, 2)`: named column1 and column2 by SQLite, by nothing in the statement.
    if first.values {
        return Some(vec![ResultTarget::Unnamed(None); first.columns.len()]);
    }
    Some(first.columns.iter().map(target).collect())
}

/// The statements the SQLite analysis reads; any other is a command ([`lex::Statement`]).
const KINDS: &[&str] = &["select", "with", "values", "insert", "replace", "update", "delete"];

fn run(sql: &str, lexed: &Lexed, ddl: &[String], extras: &Extras, marked: &[String]) -> SqliteAnalysis {
    let failed = |analysis: Analysis| SqliteAnalysis { analysis, declared: Vec::new(), readonly: false, unique_keys: HashMap::new(), booleans: Vec::new() };
    let statement = match lex::one_statement(sql, lexed, Dialect::Sqlite, KINDS) {
        Ok(statement) => statement,
        Err(message) => return failed(bare(sql, lexed, Dialect::Sqlite, vec![diag(message, 0, sql.trim_end().len(), 10)])),
    };
    // SQLite prepares the `?n` rewrite, not the author's text: its own `:name` ends at the first
    // dot, so `:auth.user_id` survives only as a number. `?n` is the lexer's n-th parameter, which
    // is how `params` matches them back, and an error offset maps back through the rewrite.
    let numbered = lex::rewrite(sql, lexed, Target::Numbered);
    let rewritten = lex::rewrite(sql, lexed, Target::Question);
    let functions: Vec<(&str, i32)> = extras.total.iter().map(|f| (f.name.as_str(), f.arity)).collect();
    let listed = listed(extras.host.as_deref());
    // libSQL's `ALTER TABLE t ALTER COLUMN c TO <definition>` is prepared as the RENAME COLUMN of
    // the same column, which SQLite has, to a name no table has: it prepares where libSQL's does,
    // on an existing table and column, and the definition is libSQL's to read when it runs.
    let alter = if lexed.params.is_empty() { alter_column(&numbered.sql) } else { None };
    let (prepared, sent) = match &alter {
        Some((stand_in, _)) => (stand_in.as_str(), stand_in.as_str()),
        None => (numbered.sql.as_str(), rewritten.sql.as_str()),
    };
    let t = match tree::analyze(ddl, prepared, sent, &functions, listed.as_deref()) {
        Ok(t) => t,
        Err(message) => return failed(bare(sql, lexed, Dialect::Sqlite, vec![diag(message, 0, sql.trim_end().len(), 6)])),
    };
    let skipping = skipping_triggers(&t.triggers);
    let mut diagnostics = Vec::new();
    if let Some(err) = &t.error {
        // An offset into the stand-in past its RENAME is one character past the ALTER it replaced.
        let offset = |o: usize| match &alter {
            Some((_, after)) if o >= *after => o - 1,
            _ => o,
        };
        let start = usize::try_from(err.offset).map_or(0, |o| numbered.to_original(offset(o))).min(sql.len());
        let length = match err.length {
            Some(length) if err.offset >= 0 => length,
            _ if err.offset >= 0 => token_len(&sql[start..]),
            _ => sql.trim_end().len(),
        };
        let message = match (&err.missing_function, &err.missing_schema) {
            // The embedded SQLite has the function; the SQLite the statement will run on does not.
            // A call in the statement is named as the statement spells it.
            (Some(name), _) => match &err.view {
                Some(view) => format!("no such function: {name} on this database's SQLite (the view {view} calls it)"),
                None => format!("no such function: {} on this database's SQLite", sql.get(start..start + length).filter(|w| w.eq_ignore_ascii_case(name)).unwrap_or(name)),
            },
            // The replay holds the database file's own schema. An ATTACH is an act of the
            // application's connection at run time, and nothing in the file names it.
            (None, Some(schema)) => format!("{}: the database has no schema `{schema}`. A database the application attaches at run time (ATTACH ... AS {schema}) is not in the file the type check reads, so a table in it cannot be typed", err.message),
            (None, None) => err.message.clone(),
        };
        let message = if matches!(statement, lex::Statement::Command(_)) { lex::refused_command(&message) } else { message };
        diagnostics.push(diag(message, start, length, 6));
        // A statement that fails against the replayed schema often fails because a replay step did.
        for e in &t.schema_errors {
            let message = match &e.function {
                Some(name) => format!("The schema replay could not register the host function {name}: {}", e.message),
                None => format!("The schema replay skipped statement {}: {}", e.index + 1, e.message),
            };
            diagnostics.push(diag(message, 0, 1, 8));
        }
        return failed(bare(sql, lexed, Dialect::Sqlite, diagnostics));
    }
    // SQLite prepared the `?n` rewrite, so each of its parameters is one the lexer numbered. Any
    // other is one SQLite reads and the lexer does not (`:été`, whose name the lexer ends before):
    // it stayed in the text, takes no value and would run as NULL. An error where it stands.
    for p in t.params.iter().filter(|p| !lexed_parameter(p, lexed)) {
        // Where it stands: the first place its name is written outside a string, a quoted name or a comment.
        let text = |start: &usize| lexed.opaque.iter().any(|(from, to)| (*from..*to).contains(start));
        let at = p.name.as_deref().and_then(|name| sql.match_indices(name).map(|(start, _)| start).find(|start| !text(start)).map(|start| (start, name.len())));
        let written = p.name.as_deref().unwrap_or("a ? in this statement");
        let (start, length) = at.unwrap_or((0, sql.trim_end().len()));
        diagnostics.push(diag(format!("SQLite reads {written} as a parameter that Reylo does not bind; name a parameter with the letters a to z, digits and underscores, starting with a letter or an underscore"), start, length, 1));
    }
    // A JSON object of an odd count of arguments, which SQLite prepares and refuses when it runs;
    // only the built-in constructors, which a function the host registers under the name overrides
    // (`Extras::function`). The host's list names the built-ins with any argument count (-1).
    let registered = |name: &str| extras.total.iter().any(|f| f.name.eq_ignore_ascii_case(name)) || extras.host.iter().flatten().any(|f| f.name.eq_ignore_ascii_case(name) && f.arity >= 0);
    // Read from the tree, which holds a view's calls too: SQLite prepared the `?n` rewrite, which
    // each call's offset maps back through.
    // A call in a view runs only where SQLite runs it: in a result column the statement reads,
    // and never certainly in a view the view reads or in a view's ORDER BY.
    let constructors: Vec<&str> = ["json_object", "jsonb_object"].into_iter().filter(|n| !registered(n)).collect();
    let mut read: HashSet<(i64, i64)> = HashSet::new();
    t.each_node(&mut |n, _| {
        if n.op == "column" {
            read.insert((n.cursor, n.index));
        }
    });
    let mut calls = Vec::new();
    // An EXPLAIN runs nothing of the statement it explains.
    let explained = matches!(&statement, lex::Statement::Command(kind) if kind == "explain");
    t.each_node(&mut |n, view| {
        if explained {
            return;
        }
        let Some(name) = n.name.as_deref().filter(|name| n.op == "function" && constructors.contains(name)) else { return };
        if view.is_some_and(|v| v.maybe || v.column.is_some_and(|c| !read.contains(&(v.cursor, c as i64)))) {
            return;
        }
        // A quoted name's offset is its opening quote's.
        let at = n.at.map(|at| numbered.to_original(at)).map(|start| (start, name.len() + if sql[start..].starts_with(['"', '`', '[']) { 2 } else { 0 }));
        calls.push(crate::analysis::PairedCall { name: name.to_string(), count: n.args.len(), variadic: false, at, view: view.map(|v| v.name.to_string()) });
    });
    diagnostics.extend(crate::analysis::odd_pairs(sql, &calls));
    // A parameter as a whole sort or group key is an error; the rest is typed all the same.
    diagnostics.extend(constant_keys(sql, lexed, &t));
    // An INSERT that leaves out a column that refuses NULL and has no default: SQLite prepares it
    // and refuses each row it inserts. An EXPLAIN of one, a command, inserts nothing.
    if let (false, Some(message)) = (matches!(statement, lex::Statement::Command(_)), unwritten(&t, &skipping)) {
        let (start, length) = insert_target_at(sql, lexed).unwrap_or((0, sql.trim_end().len()));
        diagnostics.push(diag(message, start, length, 16));
    }
    // The parameters cast to `nullable(…)`, by the `?n` the tree names each by.
    let nullable_params: HashSet<String> = lexed.params.iter().enumerate().filter(|(_, name)| marked.contains(name)).map(|(k, _)| format!("?{}", k + 1)).collect();
    let a = Analyzer { tree: &t, extras, skipping: &skipping, nullable_values: nullable_params.clone(), nullable_params, written: std::cell::RefCell::new(HashSet::new()), level: std::cell::RefCell::new(Level::default()), shapes: std::cell::RefCell::new(HashMap::new()), parsed: std::cell::RefCell::new(HashMap::new()), unwritable: std::cell::RefCell::new(None), checked: std::cell::RefCell::new(HashSet::new()), recursion: std::cell::RefCell::new(Vec::new()), own_document: std::cell::Cell::new(false), settled: std::cell::RefCell::new(HashMap::new()), proofs: std::cell::RefCell::new(HashMap::new()), keys: std::cell::RefCell::new(HashMap::new()), bound: std::cell::RefCell::new(HashMap::new()), stable_columns: std::cell::RefCell::new(HashMap::new()), varying_columns: std::cell::RefCell::new(HashMap::new()), groups: groups(&t), beside: std::cell::RefCell::new(HashMap::new()), wheres: std::cell::OnceCell::new(), tested: std::cell::Cell::new(false), stored: std::cell::Cell::new(false), selected: std::cell::RefCell::new(HashMap::new()), narrowed: std::cell::Cell::new(false), derived: std::cell::RefCell::new(HashMap::new()) };
    let a = Analyzer { nullable_values: a.bare_nullable().into_iter().chain(a.nullable_params.iter().cloned()).collect(), ..a };
    // A command (DDL, a PRAGMA, a transaction's control) has no tree to read: SQLite's prepare
    // says what it takes and returns, and nothing says where a column comes from, so each is of
    // no known type and may be NULL. One that returns no rows runs as a write does.
    if let lex::Statement::Command(kind) = statement {
        let columns: Vec<Column> = t.columns.iter().map(|c| Column::new(c.name.clone(), Type::unknown(), true)).collect();
        let cardinality = if columns.is_empty() { Cardinality::None } else { Cardinality::Many };
        let capabilities = crate::capabilities::of_command(&rewritten.sql, &kind, &t);
        let analysis = Analysis {
            foreign_key_writes: false,
            kind: Some(StatementKind::of(&kind)),
            comment: None,
            params: a.params(lexed).0,
            columns,
            cardinality,
            cardinality_reason: None,
            key: None,
            unique: Vec::new(),
            order: Vec::new(),
            ordered: false,
            outer: None,
            value: false,
            rewritten,
            sql_mode: None,
            style: lexed.style,
            diagnostics,
            unresolved: Vec::new(),
            structured: Vec::new(),
            errors: None,
            capabilities: Some(capabilities),
            read_only: false,
            notes: Vec::new(),
            tables: None,
            does: None,
            places: Default::default(),
            update_reads: Vec::new(),
        };
        return SqliteAnalysis { analysis, declared: t.columns.iter().map(|c| c.declared.clone()).collect(), readonly: t.readonly, unique_keys: HashMap::new(), booleans: vec![false; t.columns.len()] };
    }
    // The parameters first: a column that hands one back is the type it is bound as, which may be
    // what another place gives it (`coalesce(name, :d), coalesce(score, :d)` binds :d as text). The
    // columns are then typed afresh, with no answer kept from typing the parameters.
    let (params, refused, bound) = a.params(lexed);
    let a = Analyzer {
        bound: std::cell::RefCell::new(bound),
        written: std::cell::RefCell::new(HashSet::new()),
        level: std::cell::RefCell::new(Level::default()),
        shapes: std::cell::RefCell::new(HashMap::new()),
        parsed: std::cell::RefCell::new(HashMap::new()),
        unwritable: std::cell::RefCell::new(None),
        checked: std::cell::RefCell::new(HashSet::new()),
        recursion: std::cell::RefCell::new(Vec::new()),
        settled: std::cell::RefCell::new(HashMap::new()),
        proofs: std::cell::RefCell::new(HashMap::new()),
        keys: std::cell::RefCell::new(HashMap::new()),
        derived: std::cell::RefCell::new(HashMap::new()),
        ..a
    };
    let (facts, kind) = a.columns();
    a.written_values();
    // A value a JSON function writes that no type states, wherever its document's type goes: a
    // column's, and one a write stores, which no column of the statement's own shows. Beside any
    // other error: one that leaves the statement typed (a parameter alone as a sort key) leaves
    // this one true too.
    if let Some(why) = a.unwritable.borrow_mut().take() {
        diagnostics.push(diag(why, 0, sql.trim_end().len(), reylo_engine_core::schema::UNWRITTEN));
    }
    let booleans = a.booleans();
    let held = Held::read(t.columns.len(), |tested| a.literals(tested));
    // A truth value SQLite computes is a boolean, which the oracle holds to 0 and 1; a column
    // declared BOOLEAN, read or passed through, holds whatever was stored in it, and the loader's
    // run time reads it as a truth value by its name, refusing any other value (src/values.ts).
    let mut columns: Vec<Column> = facts
        .into_iter()
        .zip(a.flags())
        .zip(&booleans)
        .zip(&t.columns)
        .zip(a.exacts())
        .enumerate()
        .map(|(i, (((((name, fact), flag), computed), public), exact))| {
            let ty = if flag { Ty::Scalar { name: "bool".into() } } else { fact.ty };
            let typed = |exact: bool| descriptor(&ty, public.declared.as_deref(), *computed, exact);
            // A listed value is of its declared type in any table: a CHECK over text lets no blob by.
            let (ty, whole) = held.narrow(i, &typed(true)).unwrap_or_else(|| (typed(exact), None));
            Column { whole, ..Column::new(name, ty, !fact.non_null) }
        })
        .collect();
    for (column, identity) in columns.iter_mut().zip(a.identities()) {
        column.identity = identity;
    }
    // A parameter cast to `nullable(…)` and written whole to a column that refuses null would be
    // refused at run time for the null its type allows: an error at the parameter.
    for (numbered, table, column) in refused {
        let name = numbered.strip_prefix('?').and_then(|k| k.parse::<usize>().ok()).and_then(|k| lexed.params.get(k.checked_sub(1)?));
        let Some(at) = name.and_then(|name| lexed.placeholders.iter().find(|p| &p.name == name)) else { continue };
        let written = &sql[at.start..at.end];
        diagnostics.push(diag(format!("The parameter {written} is cast to nullable(…), but it is written to {table}.{column}, which refuses null: cast it to its type alone."), at.start, at.end - at.start, crate::structured::CODE));
    }
    let (cardinality, reason) = a.cardinality();
    let (capabilities, reads) = crate::capabilities::of_statement(&t);
    let mut analysis = Analysis {
        foreign_key_writes: false,
        kind: (!kind.is_empty()).then(|| StatementKind::of(&kind)),
        comment: None,
        params,
        columns,
        cardinality,
        cardinality_reason: reason,
        key: None,
        unique: Vec::new(),
        order: Vec::new(),
        ordered: false,
        outer: match (&t.dml, &t.statement) {
            (None, Some(s)) => Some(reylo_engine_core::api::Outer { order: !s.order_by.is_empty(), limit: s.limit.is_some() || s.offset.is_some(), ..Default::default() }),
            _ => None,
        },
        value: false,
        rewritten,
        sql_mode: None,
        style: lexed.style,
        diagnostics,
        unresolved: Vec::new(),
        structured: Vec::new(),
        errors: None,
        capabilities: Some(capabilities),
        // A SELECT writes no row of its own on SQLite, which has no locking clause.
        read_only: reads && !kind.is_empty() && StatementKind::of(&kind) == StatementKind::Select,
        notes: Vec::new(),
        tables: Some(tables(&t)),
        does: None,
        places: Default::default(),
        update_reads: Vec::new(),
    };
    crate::analysis::names(sql, Dialect::Sqlite, &mut analysis, result_targets(&t).as_deref(), &|_| None);
    drawn_names(sql, ddl, &mut analysis);
    let unique_keys = t.tables.iter().map(|(name, info)| (name.clone(), info.unique_keys.clone())).collect();
    SqliteAnalysis { analysis, declared: t.columns.iter().map(|c| c.declared.clone()).collect(), readonly: t.readonly, unique_keys, booleans }
}

/// SQLite names the columns of one name a view, a subquery or a WITH query gives apart, `c0`, `c0:1`
/// up to `c0:4`, and past the fourth with a number it draws at random each time it reads the schema
/// or prepares the statement (`sqlite3ColumnsFromExprList`): such a column's name is no name a run
/// gives it, and a row keyed by it changes from run to run. A name of a number past 4 beside a
/// column of its own name, or of another number of it, is refused, where neither the statement nor
/// the schema writes it: a name either writes, as an alias `"09:30"` beside `"09:00"` or a column
/// a `create table … as` stored, is the same each time. SQLite finds two names the same as it
/// compares names, with ASCII's letters in either case, and a name is written bare or in quotes
/// that double a quote it holds.
fn drawn_names(sql: &str, ddl: &[String], analysis: &mut Analysis) {
    let numbered = |name: &str| name.rsplit_once(':').and_then(|(base, n)| (!n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())).then(|| (base.to_string(), n.parse::<u64>().unwrap_or(u64::MAX))));
    let mut found = Vec::new();
    for (i, column) in analysis.columns.iter().enumerate() {
        let Some((base, _)) = numbered(&column.name).filter(|&(_, n)| n > 4) else { continue };
        let beside = analysis.columns.iter().enumerate().any(|(k, other)| k != i && (other.name.eq_ignore_ascii_case(&base) || numbered(&other.name).is_some_and(|(b, _)| b.eq_ignore_ascii_case(&base))));
        let spellings: Vec<String> = std::iter::once(column.name.clone()).chain(['"', '`', '\''].map(|q| column.name.replace(q, &format!("{q}{q}")))).collect();
        let written = std::iter::once(sql).chain(ddl.iter().map(String::as_str)).any(|text| spellings.iter().any(|name| text.contains(name.as_str())));
        if beside && !written {
            let message = format!("Column {} is one of several columns named {base}, which SQLite names apart with a number, and past the fourth with one it draws anew each time it reads the schema or prepares the statement, so its name differs from run to run. Give the columns names of their own with `as` where the view, subquery or WITH query makes them.", i + 1);
            found.push(crate::analysis::diag(message, 0, sql.trim_end().len(), crate::analysis::UNNAMED_COLUMN));
        }
    }
    // A name drawn so is no name to type a row by: the statement gives no columns.
    if !found.is_empty() {
        analysis.columns.clear();
    }
    analysis.diagnostics.extend(found);
}

/// The host's functions as the walker takes them, the kind of one SQLite does not build in in
/// capitals.
fn listed(host: Option<&[HostFunction]>) -> Option<Vec<tree::Listed<'_>>> {
    host.map(|host| host.iter().map(|f| (f.name.as_str(), f.arity, if f.builtin { f.kind } else { f.kind.to_ascii_uppercase() })).collect())
}

/// Whether a row an INSERT writes may change a key a foreign key refers to, as the embedded SQLite
/// parsed the statement and the schema: as a REPLACE (`REPLACE INTO`, `INSERT OR REPLACE`), which
/// deletes the row it conflicts with; with no OR clause of its own, into a table that declares its
/// PRIMARY KEY or a UNIQUE ON CONFLICT REPLACE, however its DDL spells the clause
/// ([`tree::TableInfo::replaces`]); or through an upsert's DO UPDATE. A foreign key's action follows
/// the delete or the update. The statement is prepared again on the replay the analysis made, from
/// the same answers. True where it does not prepare, or writes no table the tree describes.
pub(crate) fn may_cascade(analysis: &Analysis, host: &Host) -> Lazy<bool> {
    let schema = host.rows(DDL_QUERY, Vec::new(), Scope::Session);
    let functions = host.rows(FUNCTIONS_QUERY, Vec::new(), Scope::Session);
    let (Ok(rows), functions) = (schema?, functions?) else { return Some(true) };
    let ddl: Vec<String> = rows.iter().filter_map(|r| r.first().and_then(as_str)).map(String::from).collect();
    let host_functions = functions.ok().and_then(|rows| host_functions(&rows));
    let sql = &analysis.rewritten.sql;
    let Ok(t) = tree::analyze(&ddl, sql, sql, &[], listed(host_functions.as_deref()).as_deref()) else { return Some(true) };
    let Some(dml) = t.dml.as_ref() else { return Some(true) };
    let replaces = |info: &Arc<TableInfo>| match dml.on_error.as_str() {
        "replace" => true,
        "default" => info.replaces,
        _ => false,
    };
    Some(t.tables.get(&dml.table).is_none_or(replaces) || dml.upserts.iter().any(|u| u.do_update))
}

/// The tables of the host's schema whose own schema calls a function of the host's
/// ([`tree::Tree::host_tables`]), by the names the replay of it gives them, from the answers the
/// analysis read; none where the host can't say its schema, which the analysis refuses first.
pub(crate) fn host_tables(host: &Host) -> Lazy<Vec<(String, tree::HostTable)>> {
    let schema = host.rows(DDL_QUERY, Vec::new(), Scope::Session);
    let functions = host.rows(FUNCTIONS_QUERY, Vec::new(), Scope::Session);
    let (Ok(rows), functions) = (schema?, functions?) else { return Some(Vec::new()) };
    let ddl: Vec<String> = rows.iter().filter_map(|r| r.first().and_then(as_str)).map(String::from).collect();
    let host_functions = functions.ok().and_then(|rows| host_functions(&rows));
    let t = tree::analyze(&ddl, "select 1", "select 1", &[], listed(host_functions.as_deref()).as_deref()).ok();
    Some(t.map(|t| t.host_tables.into_iter().collect()).unwrap_or_default())
}

/// Whether a WITH query reads itself: an arm of its statement has a FROM item SQLite marks as the
/// query's recursive read of itself.
fn reads_itself(sel: &Sel) -> bool {
    let mut arm = Some(sel);
    while let Some(a) = arm {
        if a.from.iter().any(|f| f.recursive) {
            return true;
        }
        arm = a.prior.as_deref();
    }
    false
}

/// The tables the statement names, as SQLite resolved them, for its errors pass: each table
/// and view a FROM clause reads, in subqueries, WITH queries and expressions too, and the table it
/// writes. A view is named, never what it reads; a WITH query, a subquery and a table-valued
/// function are no table. SQLite expands a view into a subquery as it does a derived table, and
/// marks both a view: a view keeps the name the statement writes, a derived table has none. A
/// recursive WITH query's reference to itself has no subquery, and is marked recursive. SQLite
/// resolved each name where it stands, so a table of a WITH query's name read outside its scope
/// is still read.
fn tables(t: &Tree) -> Tables {
    #[derive(Default)]
    struct Walk {
        read: Vec<String>,
    }
    impl Walk {
        fn node(&mut self, n: &Node) {
            if let Some(q) = &n.select {
                self.sel(q);
            }
            for child in n.left.iter().chain(&n.right) {
                self.node(child);
            }
            for child in n.list.iter().chain(&n.args) {
                self.node(child);
            }
        }
        fn sel(&mut self, s: &Sel) {
            for s in s.arms() {
                self.arm(s);
            }
        }
        fn arm(&mut self, s: &Sel) {
            for c in &s.columns {
                self.node(&c.expr);
            }
            for f in &s.from {
                if f.cte || f.subquery.is_some() && f.table.is_none() {
                    if let Some(q) = &f.subquery {
                        self.sel(q);
                    }
                } else if !f.tab_func && !f.recursive {
                    self.read.extend(f.table.clone());
                }
                for n in f.args.iter().chain(&f.on) {
                    self.node(n);
                }
            }
            for n in s.rows.iter().flatten().chain(&s.where_).chain(&s.group_by).chain(&s.having).chain(&s.order_by).chain(&s.limit).chain(&s.offset) {
                self.node(n);
            }
        }
    }
    let mut walk = Walk::default();
    if let Some(s) = &t.statement {
        walk.sel(s);
    }
    for c in t.returning.iter().flatten() {
        walk.node(&c.expr);
    }
    let mut write = Vec::new();
    if let Some(dml) = &t.dml {
        write.push(dml.table.clone());
        let upsert = dml.upserts.iter().flat_map(|u| u.set.iter().map(|s| &s.expr).chain(&u.where_));
        for n in dml.values.iter().flatten().chain(dml.set.iter().map(|s| &s.expr)).chain(&dml.where_).chain(upsert) {
            walk.node(n);
        }
    }
    let Walk { read } = walk;
    Tables { read, write, ..Default::default() }
}

/// Whether SQLite's parameter is one the lexer read: the statement is prepared as its `?n` rewrite,
/// which names the lexer's parameters `?1` to `?N`.
fn lexed_parameter(p: &tree::PublicParam, lexed: &Lexed) -> bool {
    p.name.as_deref().and_then(|name| name.strip_prefix('?')).and_then(|k| k.parse::<usize>().ok()).is_some_and(|k| (1..=lexed.params.len()).contains(&k))
}

/// The error of each parameter that is, bare or under casts and collations, a whole key of an
/// ORDER BY (a statement's, a window's or an aggregate's), a GROUP BY or a window's PARTITION BY,
/// anywhere in the statement, at the placeholder as the author wrote it. A key that only holds a
/// parameter (`case :sort when 'name' then name end`) is none.
fn constant_keys(sql: &str, lexed: &Lexed, t: &Tree) -> Vec<crate::api::Diagnostic> {
    fn param(n: &Node) -> Option<i64> {
        match n.op.as_str() {
            "variable" => Some(n.index),
            "cast" | "collate" => n.left.as_deref().and_then(param),
            _ => None,
        }
    }
    /// Every parameter an expression reads, at any depth.
    fn reads(n: &Node, out: &mut HashSet<i64>) {
        if n.op == "variable" {
            out.insert(n.index);
        }
        for child in n.left.iter().chain(&n.right).map(|b| b.as_ref()).chain(&n.list).chain(&n.args).chain(&n.order_by).chain(&n.partition_by) {
            reads(child, out);
        }
    }
    #[derive(Default)]
    struct Walk {
        found: Vec<(i64, KeyClause, bool)>,
    }
    impl Walk {
        fn keys(&mut self, list: &[Node], clause: KeyClause) {
            self.found.extend(list.iter().filter_map(param).map(|index| (index, clause, list.len() == 1)));
        }
        /// A select's own ORDER BY and GROUP BY. SQLite resolves a key that is a position or a
        /// result column's alias (`order by 2`, `group by tag`) to a copy of that column's
        /// expression, so a key that is a parameter the select list reads is such a copy: the
        /// diagnostics are the statement's with each use a parameter of its own ([`crate::uses`]).
        fn select_keys(&mut self, s: &Sel) {
            let mut listed = HashSet::new();
            s.columns.iter().for_each(|c| reads(&c.expr, &mut listed));
            for (list, clause) in [(&s.group_by, KeyClause::GroupBy), (&s.order_by, KeyClause::OrderBy)] {
                let alone = list.len() == 1;
                self.found.extend(list.iter().filter_map(param).filter(|index| !listed.contains(index)).map(|index| (index, clause, alone)));
            }
        }
        fn node(&mut self, n: &Node) {
            self.keys(&n.order_by, KeyClause::OrderBy);
            self.keys(&n.partition_by, KeyClause::PartitionBy);
            if let Some(q) = &n.select {
                self.sel(q);
            }
            for child in n.left.iter().chain(&n.right) {
                self.node(child);
            }
            for child in n.list.iter().chain(&n.args).chain(&n.order_by).chain(&n.partition_by) {
                self.node(child);
            }
        }
        fn sel(&mut self, s: &Sel) {
            for s in s.arms() {
                self.arm(s);
            }
        }
        fn arm(&mut self, s: &Sel) {
            self.select_keys(s);
            for c in &s.columns {
                self.node(&c.expr);
            }
            for f in &s.from {
                if let Some(q) = &f.subquery {
                    self.sel(q);
                }
                for n in f.args.iter().chain(&f.on) {
                    self.node(n);
                }
            }
            for n in s.rows.iter().flatten().chain(&s.where_).chain(&s.group_by).chain(&s.having).chain(&s.order_by).chain(&s.limit).chain(&s.offset) {
                self.node(n);
            }
        }
    }
    let mut walk = Walk::default();
    if let Some(s) = &t.statement {
        walk.sel(s);
    }
    for c in t.returning.iter().flatten() {
        walk.node(&c.expr);
    }
    if let Some(dml) = &t.dml {
        let upsert = dml.upserts.iter().flat_map(|u| u.set.iter().map(|s| &s.expr).chain(&u.where_));
        for n in dml.values.iter().flatten().chain(dml.set.iter().map(|s| &s.expr)).chain(&dml.where_).chain(upsert) {
            walk.node(n);
        }
    }
    // SQLite prepared the `?n` rewrite, whose n is the lexer's n-th parameter; the diagnostics are
    // the statement's with each use a parameter of its own ([`crate::uses`]), so it names one use.
    let mut out: Vec<_> = walk
        .found
        .into_iter()
        .filter_map(|(index, clause, alone)| {
            let name = lexed.params.get(usize::try_from(index).ok()?.checked_sub(1)?)?;
            let p = lexed.placeholders.iter().find(|p| &p.name == name)?;
            Some(constant_key(sql, p.start, p.end, clause, alone))
        })
        .collect();
    out.sort_by_key(|d| d.start);
    out.dedup_by_key(|d| d.start);
    out
}

/// The error of an INSERT that leaves out a column it must write: one that is NOT NULL, has no
/// default and is neither the rowid's alias nor generated (a WITHOUT ROWID table's key columns are
/// NOT NULL whatever they declare). The NOT NULL is checked before any uniqueness, so neither OR
/// REPLACE (which writes the default, and there is none), nor a UNIQUE's ON CONFLICT IGNORE, nor an
/// upsert keeps the row. Nothing is said where the row may be skipped rather than refused: under OR
/// IGNORE, on a table that declares a NOT NULL ON CONFLICT IGNORE, and under any BEFORE or INSTEAD
/// OF trigger on the insert, which can `RAISE(IGNORE)`. A target SQLite names no column for is the
/// rowid of a table with no alias for it, since it refuses any other name it does not know.
fn unwritten(t: &Tree, skipping: &HashMap<String, i32>) -> Option<String> {
    let dml = t.dml.as_ref().filter(|d| d.kind == "insert")?;
    let info = t.tables.get(&dml.table)?;
    let ignored = dml.on_error == "ignore" || (dml.on_error == "default" && info.ignores_null);
    let triggered = skipping.get(&dml.table.to_ascii_lowercase()).is_some_and(|mask| mask & TRIGGER_ROW_INSERT != 0);
    if ignored || triggered {
        return None;
    }
    let written = |name: &str| dml.columns.iter().flatten().any(|c| c.eq_ignore_ascii_case(name));
    let alias = |name: &str| info.rowid_alias.as_deref().is_some_and(|a| a.eq_ignore_ascii_case(name));
    let missing: Vec<String> = info.columns.iter().filter(|c| c.not_null && !c.has_default && !c.generated && !alias(&c.name) && !written(&c.name)).map(|c| format!("\"{}\"", c.name)).collect();
    match missing.as_slice() {
        [] => None,
        [one] => Some(format!("Column {one} of \"{}\" is NOT NULL with no default, and this insert leaves it out, so SQLite refuses every row it inserts.", dml.table)),
        many => Some(format!("Columns {} of \"{}\" are NOT NULL with no default, and this insert leaves them out, so SQLite refuses every row it inserts.", many.join(", "), dml.table)),
    }
}

/// Where an INSERT names its table: the name after the first INTO that is a word of code, not
/// text, a comment or a placeholder; a quoted part and a schema's included. `None` where there is
/// no such INTO.
fn insert_target_at(sql: &str, lexed: &Lexed) -> Option<(usize, usize)> {
    let bytes = sql.as_bytes();
    // A byte of a word: a letter, a digit, `_`, `$`, or any byte of a character past ASCII.
    let word = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || b == b'$' || b >= 0x80;
    let word_end = |mut at: usize| {
        while at < bytes.len() && word(bytes[at]) {
            at += 1;
        }
        at
    };
    // The text, comments and placeholders, in order, which the scan for INTO passes once.
    let mut spans: Vec<(usize, usize)> = lexed.opaque.iter().copied().chain(lexed.placeholders.iter().map(|p| (p.start, p.end))).collect();
    spans.sort_unstable();
    let mut next = 0;
    let comment = |at: usize| lexed.opaque.iter().find(|(from, _)| *from == at && (sql[at..].starts_with("--") || sql[at..].starts_with("/*"))).map(|(_, to)| *to);
    // Past whitespace and comments.
    let gap = |mut at: usize| loop {
        while at < bytes.len() && bytes[at].is_ascii_whitespace() {
            at += 1;
        }
        match comment(at) {
            Some(to) => at = to,
            None => return at,
        }
    };
    // The end of one part of a name: a quoted one's closing quote, a bare one's last letter.
    let part = |at: usize| match lexed.opaque.iter().find(|(from, _)| *from == at) {
        Some((_, to)) => Some(*to),
        None => Some(word_end(at)).filter(|end| *end > at),
    };
    let mut at = 0;
    let into = loop {
        if at >= bytes.len() {
            return None;
        }
        while spans.get(next).is_some_and(|(_, to)| *to <= at) {
            next += 1;
        }
        if let Some((_, to)) = spans.get(next).filter(|(from, _)| *from <= at) {
            at = *to;
        } else if word(bytes[at]) {
            let end = word_end(at);
            if sql[at..end].eq_ignore_ascii_case("into") {
                break end;
            }
            at = end;
        } else {
            at += 1;
        }
    };
    let start = gap(into);
    let mut end = part(start)?;
    let dot = gap(end);
    if bytes.get(dot) == Some(&b'.') {
        end = part(gap(dot + 1))?;
    }
    Some((start, end - start))
}

fn token_len(rest: &str) -> usize {
    rest.trim_start().chars().take_while(|c| c.is_alphanumeric() || *c == '_' || *c == ':' || *c == '$' || *c == '@' || *c == '?').count().max(1)
}

/// What an expression is: its affinity as the type model, and whether it can be NULL.
#[derive(Debug, Clone)]
struct Fact {
    ty: Ty,
    non_null: bool,
}

/// A place the parameters' walk finds a parameter: its `?n`, what its context gives it, and what the
/// column it stands bare beside there gives it ([`Analyzer::beside`]).
type Place = (String, Fact, Beside);

/// What a column gives a parameter it is compared with, or whole written to it: its identity
/// ([`identity`]); and, of one compared with it, the strings its CHECKs list, which the parameter takes.
#[derive(Debug, Clone, Default, PartialEq)]
struct Beside {
    identity: Option<String>,
    values: Option<Vec<Literal>>,
}

impl Fact {
    fn new(aff: &str, non_null: bool) -> Fact {
        Fact { ty: affinity_type(aff), non_null }
    }
    fn unknown() -> Fact {
        Fact { ty: Ty::Unknown, non_null: false }
    }
}

/// SQLite's storage classes as the format's types: a 64-bit integer, a double that holds the
/// infinities (a NaN is stored as NULL), text that is never validated as UTF-8, and bytes.
fn int64() -> Type {
    Type::integer(64)
}
fn real() -> Type {
    Type::new(Kind::Float(FloatType { exponent_bits: 11, mantissa_bits: 52, infinity: true, ..FloatType::default() }))
}
fn text() -> Type {
    Type::new(Kind::String(StringType { encoding: Some("UTF-8".into()), ill_formed: true, ..StringType::default() }))
}

/// What a column of an affinity holds outside a STRICT table: an INTEGER or NUMERIC one any
/// storage class, a REAL one a float, text or bytes, a TEXT one text or bytes. So does a value
/// computed from an INTEGER one's ([`LAX`]), under `INTEGER`.
fn stored(aff: &str) -> Type {
    let members = match aff {
        "real" => vec![real(), text(), Type::bytes()],
        "text" => vec![text(), Type::bytes()],
        _ => vec![int64(), real(), text(), Type::bytes()],
    };
    Type::union(members)
}

/// The format's type of a value the analysis typed `ty` ([`Ty`]). A column read as it is
/// (`declared`, the type its table declares, through subqueries and views) holds what its affinity
/// stores, under that name: SQLite keeps what it cannot convert as it is. One that is `exact`, in a
/// STRICT table or a rowid, holds its declared type alone ([`Analyzer::exacts`]). A value the statement
/// computes is the storage class the analysis gives it, a 64-bit column's under `BIGINT` and a
/// column declared BOOLEAN's under `BOOLEAN`, the names a client reads it by; a truth value SQLite
/// computes (`computed`) is a boolean, delivered as 1 or 0.
fn descriptor(ty: &Ty, declared: Option<&str>, computed: bool, exact: bool) -> Type {
    // SQLite gives a compound's column the first arm's declared type: it names the value only
    // where the value is what a column of that type holds.
    let declared = declared.map(str::trim).filter(|d| !d.is_empty()).filter(|d| match ty {
        Ty::Scalar { name } if name == "bool" => is_boolean_declared(d),
        Ty::Scalar { .. } => !is_boolean_declared(d) && (column_type(d, affinity(d), false) == *ty || lax(column_type(d, affinity(d), false)) == *ty),
        Ty::Declared { name, .. } => name == d && !is_boolean_declared(d),
        _ => false,
    });
    match ty {
        // A truth value is one by the analysis alone ([`Analyzer::truth`]), as `bool`: any other
        // value of a BOOLEAN column's (`max(done)`) stays a number.
        Ty::Declared { name, holds } => held_type(*holds).named(declared.unwrap_or(if is_boolean_declared(name) { "NUMERIC" } else { name })),
        Ty::Scalar { name } if name == "bool" && computed => Type::boolean(),
        Ty::Scalar { name } if name == "bool" => stored("numeric").named(declared.unwrap_or("BOOLEAN")),
        Ty::Scalar { name } => match (declared, name.as_str()) {
            (Some(d), "integer" | "int8") if exact => int64().named(d),
            (Some(d), WIDE) => int64().named(d),
            (Some(d), "real") if exact => real().named(d),
            (Some(d), "text") if exact => text().named(d),
            (Some(d), "blob") if exact => Type::bytes().named(d),
            (Some(d), aff) => stored(if aff == "int8" { "integer" } else { aff }).named(d),
            (None, "integer") => int64(),
            (None, WIDE) => int64().named("BIGINT"),
            (None, LAX) => stored("integer").named("INTEGER"),
            // A 64-bit column's value passed on holds what a read of the column does.
            (None, "int8") => stored("integer").named("BIGINT"),
            (None, "real") => real(),
            (None, "text") => text(),
            (None, "blob") => Type::bytes(),
            (None, "numeric") => stored("numeric").named("NUMERIC"),
            // A number SQLite computes from what may be either, named by no declared type.
            (None, "number") => reylo_engine_core::structured::sqlite_number(),
            _ => Type::unknown(),
        },
        Ty::Object { .. } | Ty::List { .. } | Ty::Tuple { .. } | Ty::Record { .. } | Ty::Choice { .. } => Type::json_of(crate::types::Slot::non_null(content(ty))),
        Ty::Json { schema: Some(schema) } => Type::json_schema_of(schema.clone()),
        Ty::Json { schema: None } => Type::json(),
        Ty::Constant { .. } | Ty::Read { .. } => content(ty),
        Ty::Unknown => Type::unknown(),
    }
}

/// A value inside a document SQLite built: an object's fields and an array's items, each the
/// value SQLite wrote there, a [`LAX`] one and a 64-bit column's an integer or a REAL's number, the
/// second under `BIGINT`, by which a client reads it as a 64-bit integer. A column read as it is has
/// the type it has anywhere, less the blob a column that is not STRICT may keep: a value that is
/// never anything else is refused ([`reylo_engine_core::schema::refused`]).
fn content(ty: &Ty) -> Type {
    match ty {
        Ty::Object { fields } => Type::structure(fields.iter().map(|f| Field::new(f.name.clone(), content(&f.ty), f.nullable)).collect()),
        Ty::List { of, nullable_items } => Type::array(crate::types::Slot::new(content(of), *nullable_items)),
        Ty::Tuple { items } => Type::new(Kind::Tuple(TupleType { elements: items.iter().map(|(t, nullable)| crate::types::Slot::new(content(t), *nullable)).collect(), ..TupleType::default() })),
        // An object of any keys: a map from them.
        Ty::Record { values } => {
            let ty = reylo_engine_core::shape::one_of(values.iter().map(|(t, _)| content(t)).collect());
            let rest = crate::types::Slot::new(ty, values.iter().any(|(_, nullable)| *nullable));
            reylo_engine_core::shape::record(rest)
        }
        Ty::Choice { options } => reylo_engine_core::shape::one_of(options.iter().map(content).collect()),
        Ty::Constant { of, values } => {
            // A listed value is of its declared type in any table: a CHECK over text lets no blob by.
            let ty = match of.as_ref() {
                Ty::Read { of, declared, .. } => content(&Ty::Read { of: of.clone(), declared: declared.clone(), exact: true }),
                of => content(of),
            };
            narrow_inside(&ty, values).unwrap_or(ty)
        }
        Ty::Scalar { name } if name == TRUTH => Type::boolean(),
        Ty::Scalar { name } if name == LAX => Type::union(vec![int64(), real()]).named("INTEGER"),
        Ty::Scalar { name } if name == "int8" => Type::union(vec![int64(), real()]).named("BIGINT"),
        Ty::Read { of, declared, exact } if scalar_name(of) != Some("blob") => without_bytes(descriptor(of, Some(declared), false, *exact)),
        Ty::Read { of, .. } => content(of),
        other => without_bytes(descriptor(other, None, false, false)),
    }
}

/// A type without the blob a column that is not STRICT may keep beside its own type's values.
fn without_bytes(ty: Type) -> Type {
    match ty.kind {
        Kind::Union(u) if u.members.iter().any(|m| matches!(m.kind, Kind::Bytes(_))) => {
            Type { kind: Type::union(u.members.into_iter().filter(|m| !matches!(m.kind, Kind::Bytes(_))).collect()).kind, ..ty }
        }
        kind => Type { kind, ..ty },
    }
}

/// The name the values of a column's key ([`tree::Key`]) carry in TypeScript, for TypeScript alone
/// (`Param::identity`, `Column::identity`): `main.<table>.<column>`, each name as [`quote_name`]
/// writes it, where the column and its key both hold integers or both text, by their affinity.
/// `None` for any other column, and for one with no key.
fn identity(affinity: Option<&str>, key: Option<&tree::Key>) -> Option<String> {
    let key = key?;
    (matches!(key.affinity.as_str(), "integer" | "text") && affinity == Some(key.affinity.as_str())).then(|| format!("main.{}.{}", quote_name(&key.table), quote_name(&key.column)))
}

/// The identity of a column read whole. For `t.*`, older SQLite may read a USING
/// column from another table. Even equal integer types need not name the same key.
/// A derived supplier with no key cannot vouch for the identity either.
fn column_identity(n: &Node) -> Option<String> {
    if n.op != "column" || n.merged_from.iter().any(|m| m.key != n.key || m.affinity != n.affinity) {
        return None;
    }
    identity(n.affinity.as_deref(), n.key.as_deref())
}

/// A name in an identity: bare where it is ASCII letters, digits and underscores, not starting
/// with a digit, and in double quotes otherwise, each one in it doubled, so that two tables or
/// columns of different names never share one (`main."m.n".a` beside `main.m."n.a"`).
fn quote_name(name: &str) -> String {
    let bare = name.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_') && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    if bare { name.to_string() } else { format!("\"{}\"", name.replace('"', "\"\"")) }
}

/// The type of a table column's values: its affinity, except that a column declared with no type,
/// or `ANY` in a STRICT table, holds a value of any storage class, and that a column declared with
/// a 64-bit integer's name ([`sqlite_int8_declared`]) is `int8`, the type Postgres's `int8` and MySQL's
/// `BIGINT` are: the declared width decides, on every database (wiki/driver-decoding.md). (`ANY` in
/// a table that is not STRICT is a declared type like any other, with NUMERIC affinity.)
fn column_type(declared: &str, aff: &str, strict: bool) -> Ty {
    let declared = declared.trim();
    if declared.is_empty() || (strict && declared.eq_ignore_ascii_case("any")) {
        Ty::Unknown
    } else if aff == "integer" && sqlite_int8_declared(declared) {
        Ty::Scalar { name: "int8".into() }
    } else if aff == "numeric" {
        Ty::Declared { name: declared.to_string(), holds: None }
    } else {
        affinity_type(aff)
    }
}

/// A type without the name its column declares: `numeric` for a [`Ty::Declared`], or what the storage
/// class it holds is to the rest of the statement ([`held_name`]), and any other as it is.
fn undeclared(t: &Ty) -> Ty {
    if let Ty::Declared { holds, .. } = t { affinity_type(held_name(*holds)) } else { t.clone() }
}

/// The scalar a [`Ty::Declared`]'s value is to what is computed from it. An INTEGER's is a number, as
/// one of a column no CHECK keeps to it: a parameter beside an `integer` is bound as an INTEGER, and
/// `sum(price) / :n` would divide as whole numbers do.
fn held_name(holds: Option<&'static str>) -> &'static str {
    match holds {
        Some("integer") => "number",
        Some(class) => class,
        None => "numeric",
    }
}

/// A type as its column's declaration alone gives it, without the storage class a CHECK keeps it to.
fn unchecked(t: &Ty) -> Ty {
    if let Ty::Declared { name, .. } = t { Ty::Declared { name: name.clone(), holds: None } } else { t.clone() }
}

/// The format's type of a [`Ty::Declared`]'s values: those of the storage class it holds alone, or all
/// a NUMERIC column stores.
fn held_type(holds: Option<&str>) -> Type {
    match holds {
        Some("integer") => int64(),
        Some("real") => real(),
        Some("text") => text(),
        Some("blob") => Type::bytes(),
        _ => stored("numeric"),
    }
}

/// The one storage class a CHECK keeps a column's values to, NULL aside: `typeof(id) = 'blob'`, alone,
/// in an AND, or beside the column's own `id is null` under an OR.
fn class_kept(check: &Node, column: &str) -> Option<&'static str> {
    let reads = |n: &Node| n.op == "column" && n.column.as_deref().is_some_and(|c| c.eq_ignore_ascii_case(column));
    if let Some((of, class)) = class_tested(check) {
        return Some(class).filter(|_| reads(of));
    }
    let (left, right) = (check.left.as_deref()?, check.right.as_deref()?);
    let null = |n: &Node| n.op == "isnull" && n.left.as_deref().is_some_and(reads);
    match check.op.as_str() {
        "and" => class_kept(left, column).or_else(|| class_kept(right, column)),
        "or" if null(left) => class_kept(right, column),
        "or" if null(right) => class_kept(left, column),
        _ => None,
    }
}

/// What a test `typeof(id) = 'blob'` reads and the storage class it is TRUE of, which a NULL is not.
fn class_tested(n: &Node) -> Option<(&Node, &'static str)> {
    let class = |of: &Node, value: &Node| {
        let typed = of.op == "function" && of.name.as_deref() == Some("typeof") && value.op == "string";
        ["integer", "real", "text", "blob"].into_iter().find(|c| typed && value.value.as_deref() == Some(c))
    };
    let (left, right) = (n.left.as_deref()?, n.right.as_deref()?);
    let (of, class) = class(left, right).map(|c| (left, c)).or_else(|| class(right, left).map(|c| (right, c))).filter(|_| matches!(n.op.as_str(), "=" | "is"))?;
    Some((of.args.first()?, class))
}

/// The one type two are where they differ in no more than their columns' declared names: that type,
/// under the name where both declare one, in whichever case each table writes it, and under none
/// where they don't, since either's name would be wrong for the other's value. Two a CHECK keeps to
/// one storage class are of it still, under the affinity's name.
fn one_name(a: &Ty, b: &Ty) -> Option<Ty> {
    match (a, b) {
        (Ty::Declared { name: x, holds }, Ty::Declared { name: y, holds: other }) if x.eq_ignore_ascii_case(y) => Some(Ty::Declared { name: x.clone(), holds: holds.filter(|h| Some(*h) == *other) }),
        (Ty::Declared { holds: Some(x), .. }, Ty::Declared { holds: Some(y), .. }) if x == y => Some(Ty::Declared { name: "NUMERIC".into(), holds: Some(*x) }),
        _ if a == b => Some(a.clone()),
        _ => Some(undeclared(a)).filter(|t| *t == undeclared(b)),
    }
}

/// The one type several are ([`one_name`]). A storage class a CHECK keeps a column to is part of it
/// only where every one is of that class: beside any other, each is what its table declares.
fn one_type(types: &[Ty]) -> Option<Ty> {
    let of = |types: &[Ty]| types.split_first().and_then(|(first, rest)| rest.iter().try_fold(first.clone(), |ty, t| one_name(&ty, t)));
    of(types).or_else(|| of(&types.iter().map(unchecked).collect::<Vec<_>>()))
}

/// The type of a value compared with several at once, as `:x IN (a, b)` and `:x BETWEEN a AND b`
/// compare one: the first's, under its column's declared name only where the others whose types are
/// known are of that name too ([`one_type`]). They are read only where the first has a name.
fn first_of(mut facts: impl Iterator<Item = Fact>) -> Option<Fact> {
    let first = facts.next()?;
    if !matches!(first.ty, Ty::Declared { .. }) {
        return Some(first);
    }
    let types: Vec<Ty> = std::iter::once(first.ty.clone()).chain(facts.map(|f| f.ty).filter(|t| !matches!(t, Ty::Unknown))).collect();
    Some(Fact { ty: one_type(&types).unwrap_or_else(|| undeclared(&unchecked(&first.ty))), ..first })
}

/// An affinity name as the type model; `none` is unknown.
fn affinity_type(aff: &str) -> Ty {
    match aff {
        "integer" | "real" | "text" | "blob" | "numeric" | "number" => Ty::Scalar { name: aff.to_string() },
        _ => Ty::Unknown,
    }
}

fn scalar_name(t: &Ty) -> Option<&str> {
    match t {
        Ty::Scalar { name } => Some(name.as_str()),
        Ty::Declared { holds, .. } => Some(held_name(*holds)),
        Ty::Read { of, .. } => scalar_name(of),
        _ => None,
    }
}

fn is_numeric(t: &Ty) -> bool {
    matches!(scalar_name(t), Some("integer" | "int8" | WIDE | "real" | "numeric" | LAX | "number"))
}

/// The type of the number SQLite computes from a value of type `t` where it converts the value to
/// a number first (`ceil`, `sum`, `-x`): an INTEGER stays an INTEGER and a REAL a REAL, a value
/// that may be a REAL ([`LAX`], a 64-bit column's) may stay one, and any other value, a NUMERIC's
/// or text that reads as a number (`'9007199254740993'`), may become either, which `number` is.
fn as_number(t: &Ty) -> Ty {
    let name = match scalar_name(t) {
        Some("integer" | WIDE) => "integer",
        Some("int8" | LAX) => LAX,
        Some("real") => "real",
        _ => "number",
    };
    Ty::Scalar { name: name.into() }
}

/// An INTEGER that may be a REAL: a column of INTEGER affinity outside a STRICT table, which keeps
/// a REAL it cannot convert (`0.5`, `1e20`, the text `'1.5'`), and what passes its value through
/// or computes from it (`coalesce(n, 0)`, `max(n)`, `n + 1`, `sum(n)`), and an INTEGER's
/// arithmetic that may pass 64 bits ([`overflowing`]). Its descriptor is the
/// column's union, under `INTEGER`, which the run time reads as a number: it returns the REAL as
/// it is and refuses the text and the BLOB the union also holds. A parameter beside one is an
/// INTEGER's ([`unlax`]).
const LAX: &str = "lax_integer";

/// An INTEGER the statement writes past ±(2^53 − 1), where a JavaScript number stops being exact
/// ([`wide`]): exactly that INTEGER, under `BIGINT`, which the run time reads as a BigInt. Unlike a
/// 64-bit column's `int8`, it never holds a REAL, and a parameter beside one is an INTEGER's.
const WIDE: &str = "wide_integer";

/// A truth value SQLite computes, inside a document ([`Analyzer::truth`]): it writes one there as 1 or 0. One
/// a column declared BOOLEAN holds is a `bool`, as a result column that reads it is.
const TRUTH: &str = "truth";

/// A value of an INTEGER column outside a STRICT table, or of one of its subqueries' or views', as
/// [`LAX`]; any other type as it is.
fn lax(t: Ty) -> Ty {
    if scalar_name(&t) == Some("integer") { Ty::Scalar { name: LAX.into() } } else { t }
}

/// The type a parameter is bound as where the statement gives it `ty`: one compared with built JSON
/// as the text it is compared with, one where an INTEGER or a REAL serves (`coalesce(:n, 1.5)`) as
/// a REAL's number, and one beside a [`LAX`] or [`WIDE`] value as an INTEGER's.
fn bound_as(ty: &Ty) -> Ty {
    if matches!(ty, Ty::Declared { .. }) { ty.clone() } else if scalar_name(ty) == Some("number") { Ty::Scalar { name: "real".into() } } else { unlax(textual(ty)) }
}

/// The type the arguments of a call other than `i` share ([`shared`]), which a parameter written at
/// `i` of `coalesce`, `min` and their kind takes ([`Analyzer::argument`]).
fn others_type(args: &[Fact], i: usize) -> Ty {
    shared(&args.iter().enumerate().filter(|(j, _)| *j != i).map(|(_, f)| f).collect::<Vec<_>>())
}

/// The values of a call that hands back one of its arguments (`coalesce`, `ifnull`, `nullif`), a
/// parameter still being typed ([`Analyzer::typing`]) of the type it will be bound as, the one the
/// others give it ([`others_type`]): `coalesce(:x, 'none')` is text, though `'none'` is never reached
/// where `:x` is never NULL. Beside a 64-bit column's value the parameter stays of no type: its
/// number may be bound as a REAL, which that value, a BigInt, does not hold.
fn handed(n: &Node, args: &[Fact], typing: &dyn Fn(&Node) -> bool) -> Vec<Fact> {
    args.iter()
        .enumerate()
        .map(|(i, a)| match others_type(args, i) {
            ty if matches!(a.ty, Ty::Unknown) && n.args.get(i).is_some_and(typing) && !matches!(ty, Ty::Unknown) && scalar_name(&ty) != Some("int8") => Fact { ty: bound_as(&ty), non_null: a.non_null },
            _ => a.clone(),
        })
        .collect()
}

/// A parameter's type beside a [`LAX`] or [`WIDE`] value: the INTEGER it is bound as.
fn unlax(t: Ty) -> Ty {
    if matches!(scalar_name(&t), Some(LAX | WIDE)) { Ty::Scalar { name: "integer".into() } } else { t }
}

/// Whether a type is an integer's: SQLite's INTEGER, or a column declared 64 bits wide.
fn is_integral(t: &Ty) -> bool {
    matches!(scalar_name(t), Some("integer" | "int8" | WIDE))
}

/// The type several arms share: one type when they agree, `int8` for a mix of integers of which
/// one is a 64-bit column's (`coalesce(user_id, 0)`: any integer is exact as a BigInt), [`LAX`] for
/// one of an INTEGER and a value that may be a REAL, `numeric` for a mix with a NUMERIC value,
/// `number` for another mix of numbers, each value keeping its own storage class
/// (`coalesce(n, 1.5)` is the INTEGER `n` where it is not NULL), one of several documents where
/// each builds one ([`choice`]): the text SQLite hands back is one of them whatever it did to their
/// subtype, unknown otherwise. Arms a CHECK keeps to storage classes that share none share what
/// their tables declare ([`unchecked`]).
fn shared(facts: &[&Fact]) -> Ty {
    let ty = shared_as_read(facts);
    if !matches!(ty, Ty::Unknown) || !facts.iter().any(|f| matches!(f.ty, Ty::Declared { holds: Some(_), .. })) {
        return ty;
    }
    let declared: Vec<Fact> = facts.iter().map(|f| Fact { ty: unchecked(&f.ty), non_null: f.non_null }).collect();
    shared_as_read(&declared.iter().collect::<Vec<_>>())
}

/// [`shared`], over the types as they are.
fn shared_as_read(facts: &[&Fact]) -> Ty {
    let known: Vec<&Ty> = facts.iter().map(|f| &f.ty).filter(|t| !matches!(t, Ty::Unknown)).collect();
    let Some(first) = known.first() else { return Ty::Unknown };
    // Built JSON is text to SQLite: beside a value of no known type (a parameter:
    // `coalesce(:doc, json_array())`), or another type, it is the text it is.
    if known.len() < facts.len() && known.iter().any(|t| is_built(t)) {
        return Ty::Scalar { name: "text".into() };
    }
    if let Some(ty) = known.iter().try_fold((*first).clone(), |ty, t| one_name(&ty, t)) {
        return ty;
    }
    if let Some(ty) = widened(&known).filter(is_built) {
        return ty;
    }
    if let Some(ty) = choice(&known) {
        return ty;
    }
    let known: Vec<Ty> = known.iter().map(|t| textual(t)).collect();
    let known: Vec<&Ty> = known.iter().collect();
    let first = known[0];
    if known.iter().all(|t| *t == first) {
        return first.clone();
    }
    if let Some(ty) = one_integer(&known) {
        return ty;
    }
    if known.iter().all(|t| is_numeric(t)) {
        // A NUMERIC value is a number or the text it could not convert (a DATE's '2024-01-01'),
        // beside a number too.
        let numeric = known.iter().any(|t| scalar_name(t) == Some("numeric"));
        return Ty::Scalar { name: if numeric { "numeric" } else { "number" }.into() };
    }
    Ty::Unknown
}

/// The arguments of `coalesce` or `ifnull` it can hand back: each up to the first that is never
/// NULL, after which none is reached.
fn reached(args: &[Fact]) -> &[Fact] {
    let count = args.iter().position(|f| f.non_null).map_or(args.len(), |i| i + 1);
    &args[..count]
}

/// The type of a value SQLite hands back from one of `values` (a compound's arms, `CASE`'s results,
/// `coalesce`'s arguments): the type [`shared`] finds over them. A value of no known type, such as
/// a column declared without a type, `json_extract` or a parameter nothing gave a type, may be of
/// any storage class, so the result is unknown too; a parameter still being typed
/// ([`Analyzer::typing`]) takes the others' type, and a NULL literal says nothing of the type.
fn values_type(values: &[(&Node, &Fact)], typing: &dyn Fn(&Node) -> bool) -> Ty {
    let valued: Vec<&Fact> = values.iter().filter(|(e, _)| e.op != "null").map(|(_, f)| *f).collect();
    if values.iter().any(|(e, f)| matches!(f.ty, Ty::Unknown) && e.op != "null" && !typing(e)) {
        return Ty::Unknown;
    }
    shared(&valued)
}

/// Whether a type is JSON a constructor built, which SQLite returns as text.
fn is_built(t: &Ty) -> bool {
    matches!(t, Ty::Object { .. } | Ty::List { .. } | Ty::Tuple { .. } | Ty::Record { .. } | Ty::Choice { .. } | Ty::Json { .. })
}

/// The most documents a [`Ty::Choice`] holds, its own and those of every choice inside them
/// ([`documents_within`]): a value one of more is typed as none of them, the text it is, or any
/// JSON inside a document. A choice inside another keeps the document a constructor built where any
/// JSON stood before, so the count also bounds how many deep they nest, which is otherwise only
/// SQLite's own bound on an expression's depth.
const MAX_DOCUMENTS: usize = 64;

/// How many documents the choices inside a type hold, at any depth.
fn documents_within(t: &Ty) -> usize {
    match t {
        Ty::Choice { options } => options.len() + options.iter().map(documents_within).sum::<usize>(),
        Ty::Object { fields } => fields.iter().map(|f| documents_within(&f.ty)).sum(),
        Ty::List { of, .. } => documents_within(of),
        Ty::Tuple { items } | Ty::Record { values: items } => items.iter().map(|(t, _)| documents_within(t)).sum(),
        _ => 0,
    }
}

/// The most values a document `json()` reads back through a query holds for its type to stand
/// ([`Analyzer::parsed`]): one of more is any JSON. A WITH query that writes the one before it twice
/// holds twice its values, so a chain of them would otherwise hold a number exponential in its text.
const MAX_VALUES: usize = 1024;

/// How many values a document of a type holds in its fields and items, at any depth.
fn values_within(t: &Ty) -> usize {
    match t {
        Ty::Choice { options } => options.iter().map(values_within).sum(),
        Ty::Object { fields } => fields.iter().map(|f| 1 + values_within(&f.ty)).sum(),
        Ty::List { of, .. } => 1 + values_within(of),
        Ty::Tuple { items } | Ty::Record { values: items } => items.iter().map(|(t, _)| 1 + values_within(t)).sum(),
        _ => 0,
    }
}

/// The documents several values are, where each builds one whose shape the statement says (an
/// object, an array or a choice of them, never any JSON): one of them, each listed once and a
/// choice's own options in its place, those that differ only in their constants as one
/// ([`widen`]), up to [`MAX_DOCUMENTS`], an empty array (`json_array()`)
/// beside a list one of the list's (`coalesce(json_group_array(x), json_array())` is the list).
/// `None` where a value is anything else, as text beside a document is, or where they are more.
fn choice(types: &[&Ty]) -> Option<Ty> {
    let mut options: Vec<Ty> = Vec::new();
    for t in types {
        let each = match t {
            Ty::Choice { options } => options.as_slice(),
            _ => std::slice::from_ref(*t),
        };
        for o in each {
            if !matches!(o, Ty::Object { .. } | Ty::List { .. } | Ty::Tuple { .. } | Ty::Record { .. }) {
                return None;
            }
            match options.iter().enumerate().find_map(|(at, known)| Some((at, widen(known, o, false)?))) {
                Some((at, ty)) => options[at] = ty,
                None if options.len() == MAX_DOCUMENTS => return None,
                None => options.push(o.clone()),
            }
        }
    }
    if options.iter().any(|o| matches!(o, Ty::List { .. })) {
        options.retain(|o| !matches!(o, Ty::Tuple { items } if items.is_empty()));
    }
    match options.len() {
        0 => None,
        1 => options.pop(),
        n if n + options.iter().map(documents_within).sum::<usize>() > MAX_DOCUMENTS => None,
        _ => Some(Ty::Choice { options }),
    }
}

/// A type as SQLite's storage class: built JSON is text.
fn textual(t: &Ty) -> Ty {
    if is_built(t) { Ty::Scalar { name: "text".into() } } else { t.clone() }
}

/// The one type of several integers, which are not all alike; none where one is no integer. A [`LAX`]
/// beside an INTEGER may still be a REAL; beside a 64-bit column's it is a BigInt, which the run time
/// refuses a REAL as. INTEGERs one of which the statement writes past 2^53 are read as BigInts, which
/// hold them all.
fn one_integer(types: &[&Ty]) -> Option<Ty> {
    let of = |name: &str| Some(Ty::Scalar { name: name.into() });
    let any = |name: &str| types.iter().any(|t| scalar_name(t) == Some(name));
    if !types.iter().all(|t| is_integral(t) || matches!(scalar_name(t), Some(LAX | TRUTH))) {
        return None;
    }
    if any("int8") { of("int8") } else if any(LAX) { of(LAX) } else { of(if any(WIDE) { WIDE } else { "integer" }) }
}

/// The one type several are where they differ only in their constants, in that one holds an INTEGER
/// where another holds one of another width or a [`LAX`], or a value that may be null where another's may not, at any depth
/// of a document: each one's constants, and the integer that holds both ([`one_integer`]), which may be null.
fn widened(types: &[&Ty]) -> Option<Ty> {
    let (first, rest) = types.split_first()?;
    rest.iter().try_fold((*first).clone(), |acc, t| widen(&acc, t, true))
}

/// Two types as one ([`widened`]), or, without `loosely`, where they differ in their constants
/// alone: the constants of both, or any value where one of them is any.
fn widen(a: &Ty, b: &Ty, loosely: bool) -> Option<Ty> {
    let nullable = |n: bool, m: bool| (n == m || loosely).then_some(n || m);
    let each = |x: &[(Ty, bool)], y: &[(Ty, bool)]| {
        let one = |((a, n), (b, m)): (&(Ty, bool), &(Ty, bool))| Some((widen(a, b, loosely)?, nullable(*n, *m)?));
        (x.len() == y.len()).then(|| x.iter().zip(y).map(one).collect::<Option<Vec<_>>>()).flatten()
    };
    // A column read as it is beside another value is what its declared type's values are.
    let read = |t: &Ty| if let Ty::Read { of, .. } = t { of.as_ref().clone() } else { t.clone() };
    match (a, b) {
        _ if a == b => Some(a.clone()),
        (Ty::Read { .. }, _) | (_, Ty::Read { .. }) if !matches!(a, Ty::Constant { .. }) && !matches!(b, Ty::Constant { .. }) => widen(&read(a), &read(b), loosely),
        (Ty::Constant { of: x, values: v }, Ty::Constant { of: y, values: w }) if x == y => {
            let more = w.iter().filter(|l| !v.contains(l));
            Some(Ty::Constant { of: x.clone(), values: v.iter().chain(more).cloned().collect() })
        }
        (Ty::Constant { of, .. }, other) | (other, Ty::Constant { of, .. }) => widen(of, other, loosely),
        (Ty::Scalar { .. }, Ty::Scalar { .. }) if loosely => one_integer(&[a, b]),
        // Two of different names, or one of them of none, hold what their storage classes do.
        (Ty::Declared { .. }, Ty::Declared { .. } | Ty::Scalar { .. }) | (Ty::Scalar { .. }, Ty::Declared { .. }) if loosely => widen(&undeclared(a), &undeclared(b), loosely),
        (Ty::Object { fields: f }, Ty::Object { fields: g }) if f.len() == g.len() => {
            // A key that holds one constant in the one and another in the other tells them apart, so a field
            // that may be null in the one alone keeps them so.
            let constants = |ty: &Ty| match ty {
                Ty::Constant { values, .. } => values.clone(),
                _ => Vec::new(),
            };
            let told = |(f, g): (&TyField, &TyField)| {
                let (v, w) = (constants(&f.ty), constants(&g.ty));
                !v.is_empty() && !w.is_empty() && !v.iter().any(|value| w.contains(value))
            };
            if f.iter().zip(g).any(|(f, g)| f.nullable != g.nullable) && f.iter().zip(g).any(told) {
                return None;
            }
            let one = |(f, g): (&TyField, &TyField)| Some(TyField { ty: widen(&f.ty, (f.name == g.name).then_some(&g.ty)?, loosely)?, nullable: nullable(f.nullable, g.nullable)?, ..f.clone() });
            Some(Ty::Object { fields: f.iter().zip(g).map(one).collect::<Option<_>>()? })
        }
        (Ty::List { of: x, nullable_items: n }, Ty::List { of: y, nullable_items: m }) => Some(Ty::List { of: Box::new(widen(x, y, loosely)?), nullable_items: nullable(*n, *m)? }),
        (Ty::Tuple { items: x }, Ty::Tuple { items: y }) => Some(Ty::Tuple { items: each(x, y)? }),
        (Ty::Record { values: x }, Ty::Record { values: y }) => Some(Ty::Record { values: each(x, y)? }),
        (Ty::Choice { options: x }, Ty::Choice { options: y }) if x.len() == y.len() => Some(Ty::Choice { options: x.iter().zip(y).map(|(a, b)| widen(a, b, false)).collect::<Option<_>>()? }),
        _ => None,
    }
}

/// Whether a value carries SQLite's JSON subtype, which makes a JSON function that reads it nest
/// it as JSON, where text without it is a string. Every JSON function sets it on what it returns,
/// and a `jsonb_*` blob is read as JSON alike. On SQLite 3.53.4 it passed through `coalesce`,
/// `ifnull`, `nullif`, `iif`, `CASE`, `likely`, `COLLATE`, unary plus, a cast to text, `min` and
/// `max` (the aggregates and the scalars), an aggregate with a FILTER and a scalar subquery, and
/// was dropped by a subquery's or view's column, a WITH query's, `lag`, a scalar subquery that
/// sorts its rows and a window call in a statement with a second window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Carry {
    /// Never: the value is read as the type it has.
    No,
    /// Always, where it is not NULL.
    Yes,
    /// On some SQLite builds or for some values: the engine says nothing of how it reads.
    Maybe,
}

/// Several values', one of which is the value: no subtype only where none has it.
fn combine(carries: &[Carry]) -> Carry {
    if carries.iter().all(|c| *c == Carry::No) {
        Carry::No
    } else if carries.iter().all(|c| *c == Carry::Yes) {
        Carry::Yes
    } else {
        Carry::Maybe
    }
}

/// A value as a JSON function reads it ([`Analyzer::json_fact`]).
struct JsonFact {
    ty: Ty,
    non_null: bool,
    carry: Carry,
}

/// Whether a built-in returns JSON: every JSON function that returns a document or a value of
/// one (`json_extract`, `->`, `json_quote`), and every `jsonb_*` one, whose blob a JSON function
/// reads as JSON. `->>`, `json_type`, `json_valid` and `json_array_length` return plain values,
/// and `json_pretty` is the engine's to leave unsaid.
fn is_json_result(name: &str) -> bool {
    name.starts_with("jsonb")
        || matches!(
            name,
            "json" | "json_object" | "json_array" | "json_group_array" | "json_group_object" | "json_insert" | "json_replace" | "json_set" | "json_remove" | "json_patch" | "json_extract" | "->" | "json_quote"
        )
}

/// The built-ins that hand back one of their arguments as it is, subtype or not.
const PASSING: &[&str] = &["min", "max", "lag", "lead", "first_value", "last_value", "nth_value"];

/// The built-ins whose value is a new one of their own, which carries no subtype.
const PLAIN: &[&str] = &[
    "row_number", "rank", "dense_rank", "ntile", "percent_rank", "cume_dist", "count", "total", "sum", "avg", "group_concat", "string_agg", "abs", "round", "length", "instr",
    "json_valid", "octet_length", "json_array_length", "json_type", "unicode", "like", "glob", "regexp", "match", "concat", "concat_ws", "substr", "substring", "printf", "format",
    "upper", "lower", "trim", "ltrim", "rtrim", "replace", "char", "date", "time", "datetime", "julianday", "unixepoch", "strftime", "timediff", "hex", "quote", "typeof",
    "soundex", "sqlite_version", "sqlite_source_id", "current_date", "current_time", "current_timestamp", "random", "last_insert_rowid", "changes", "total_changes",
    "randomblob", "zeroblob", "->>", "atan", "atan2", "asinh", "sinh", "cosh", "tanh", "exp", "degrees", "radians", "ceil", "ceiling", "floor", "trunc", "sign", "acos", "acosh",
    "asin", "atanh", "cos", "sin", "tan", "ln", "log", "log10", "log2", "mod", "pow", "power", "sqrt", "pi",
    "bm25", "highlight", "snippet", "offsets", "matchinfo",
];

/// A value without the subtype, as SQLite writes it into JSON: an INTEGER (a 64-bit column's too)
/// as a number, a REAL as a number (an infinity as `9.0e+999`, which JSON.parse reads as one), a
/// TEXT as a string, and a NUMERIC as either. A BLOB stays one, which core's table of JSON writers
/// refuses: SQLite reads it as JSONB. A value of no known storage class may be any JSON.
fn in_json(t: &Ty) -> Ty {
    match scalar_name(t) {
        Some("integer" | "int8" | WIDE | "real" | "text" | "numeric" | "blob" | LAX | "number") => t.clone(),
        _ => Ty::Unknown,
    }
}

/// The FROM lists in scope, innermost last: a column reference names a cursor of one of them.
type ScopeStack<'a> = Vec<&'a [From]>;

struct Analyzer<'a> {
    tree: &'a Tree,
    extras: &'a Extras,
    /// Per table (lowercase), the events (`TRIGGER_ROW_INSERT`, `_UPDATE`, `_DELETE`) a BEFORE or
    /// INSTEAD OF trigger fires on: its `SELECT RAISE(IGNORE)` skips the row.
    skipping: &'a HashMap<String, i32>,
    /// The parameters (`?n`) the caller may pass NULL for because they are cast to `nullable(…)`;
    /// with the bare ones written whole to a column that may hold NULL ([`Analyzer::params`]),
    /// every other one is a non-null value, as on Postgres and MySQL.
    nullable_params: HashSet<String>,
    /// The parameters (`?n`) whose value may be NULL: those of `nullable_params`, and each one
    /// that is, bare, the whole value written to a column that may hold NULL, which the caller may
    /// pass NULL for ([`Analyzer::bare_nullable`]).
    nullable_values: HashSet<String>,
    /// The target's columns (lowercase) the statement writes a non-null value to in every row its
    /// RETURNING reads ([`Analyzer::written_non_null`]).
    written: std::cell::RefCell<HashSet<String>>,
    /// What the WHERE and the grouping of the SELECT arm whose columns are being typed prove.
    level: std::cell::RefCell<Level>,
    /// The JSON each constructor builds, by its node ([`Analyzer::shape`]).
    shapes: std::cell::RefCell<HashMap<usize, Option<Ty>>>,
    /// What `json()` reads in its argument ([`Analyzer::parsed`]), by the argument's address.
    parsed: std::cell::RefCell<HashMap<usize, Option<Fact>>>,
    /// Why the first value a JSON function writes that core's table of JSON writers refuses
    /// cannot be written ([`Analyzer::refuse_unwritten`]).
    unwritable: std::cell::RefCell<Option<String>>,
    /// The nodes checked for a value no JSON writer can write, by their address: each once, so a
    /// statement nested deep is read in time linear in its size.
    checked: std::cell::RefCell<HashSet<usize>>,
    /// The recursive WITH queries being settled, innermost last: each one's name and what its reads
    /// of itself are taken to be ([`Analyzer::recursive_column`]).
    recursion: std::cell::RefCell<Vec<(String, Vec<Fact>)>>,
    /// Whether what was typed since it was last unset reads a document of a recursive WITH query's own
    /// ([`Analyzer::parsed`]).
    own_document: std::cell::Cell<bool>,
    /// Each recursive WITH query's settled columns, by its node.
    settled: std::cell::RefCell<HashMap<usize, Vec<Fact>>>,
    /// What [`Analyzer::exactly_one`] (`true`) and [`Analyzer::at_most_one`] (`false`) found of each
    /// SELECT, by its node. A FROM asks both of a subquery, and more than once, so without them each
    /// level of nesting would ask every level below it again.
    proofs: std::cell::RefCell<HashMap<(usize, bool), Result<(), String>>>,
    /// Each SELECT's [`Analyzer::output_keys`], by its node.
    keys: std::cell::RefCell<HashMap<usize, Vec<Vec<i64>>>>,
    /// Each parameter's (`?n`) type as it is bound ([`Analyzer::params`]), which is what its value
    /// is wherever the statement hands it back, unknown for one nothing gave a type; empty while the
    /// parameters are being typed.
    bound: std::cell::RefCell<HashMap<String, Ty>>,
    /// Whether column `k` of a subquery, a view or a WITH query is stable ([`Analyzer::stable`]),
    /// by the SELECT's node and `k`, each worked out once: a chain of views whose columns each read
    /// several of the view below is read in time linear in its size.
    stable_columns: std::cell::RefCell<HashMap<(usize, usize), bool>>,
    /// Whether column `k` of one may be another value each time it is read
    /// ([`Analyzer::varying_column`]), kept as `stable_columns` is.
    varying_columns: std::cell::RefCell<HashMap<(usize, usize), bool>>,
    /// What each arm's grouping proves of the rows its aggregates read, by its [`Sel::id`]: an
    /// aggregate reads the rows of the arm SQLite resolved it to ([`Node::owner`]).
    groups: HashMap<u32, Group>,
    /// The identity ([`identity`]) of each place a parameter stands that compares it, as equal or not,
    /// with, or writes it whole to, a column that has one, by the parameter's node
    /// ([`Analyzer::note_compared`]); the parameters' walk takes each as it finds the place.
    beside: std::cell::RefCell<HashMap<usize, Beside>>,
    /// The WHERE of each SELECT arm, by its FROM ([`Analyzer::wheres`]).
    wheres: std::cell::OnceCell<HashMap<*const From, &'a Node>>,
    /// Whether a column's values leave out those a WHERE is FALSE of, as a result column's do and a
    /// document's don't, and whether one did ([`Analyzer::literals`]).
    tested: std::cell::Cell<bool>,
    narrowed: std::cell::Cell<bool>,
    /// Whether only the values a table's CHECKs list for a column are read, and a constant's is none
    /// ([`Analyzer::stored_values`]).
    stored: std::cell::Cell<bool>,
    /// The values of column `i` of each SELECT, by its node, `i`, `tested` and `stored`, each read once: a
    /// chain of queries whose columns each read one of the query before twice is read in time linear in its
    /// size.
    selected: std::cell::RefCell<HashMap<(usize, usize, bool, bool), Option<Vec<Literal>>>>,
    /// Column `k` of a subquery, a view or a WITH query as a reference reads it
    /// ([`Analyzer::derived_column`]), by the SELECT's node, `k` and the cursors around it that are
    /// NULL to it ([`Analyzer::around`]). It starts empty once the parameters are typed, and in each
    /// round of a recursive WITH query, whose assumption holds in that round alone.
    derived: std::cell::RefCell<HashMap<(usize, usize, Vec<i64>), Fact>>,
}

/// What one SELECT arm's WHERE and grouping prove of the expressions in its select list.
#[derive(Debug, Clone, Default)]
struct Level {
    /// Columns (cursor, name) a strict WHERE test rejects NULL in, each one value wherever the row
    /// reads it ([`Analyzer::stable`]): not NULL in a returned row.
    narrowed: HashSet<(i64, String)>,
    /// Cursors of outer-joined items a returned row has a row of: a strict WHERE test reads one of
    /// their columns, which a null-extended row holds NULL in however often it computes it, or the
    /// join never null-extends them ([`Analyzer::paired`]).
    reduced: HashSet<i64>,
    /// The cursors of the arm's own FROM items where it aggregates over a group that may have no
    /// row ([`filled`]): with no GROUP BY, over no rows it still returns one row, in which a column
    /// outside an aggregate's arguments is NULL, whatever its table declares and its WHERE tests.
    lone: HashSet<i64>,
    /// How many aggregate calls the expression being typed stands inside: their arguments are
    /// read from the rows aggregated, each a row that is there.
    aggregating: u32,
    /// The same cursors of the arms around this one, each read here outside its arm's
    /// aggregates: a subquery's read of such an arm's column (`(select e.name)`) is NULL in the
    /// row that arm returns over no rows.
    around: HashSet<i64>,
    /// The cursors of the arm each aggregate call the expression stands inside belongs to
    /// ([`Node::owner`]), this one or one around it: `(select json_group_array(name) from posts)`
    /// over `users` aggregates the users, and reads their rows, each one there, though an arm
    /// around theirs may still be in the row it returns over no rows.
    owned: HashSet<i64>,
    /// Expressions other than columns, as written ([`written`]), that a strict WHERE test of the arm
    /// is strict in and that are one value wherever the row computes them ([`Analyzer::tested`]):
    /// not NULL in a returned row. Inside an aggregate's arguments, a strict test of its FILTER
    /// adds to these and to `narrowed` and `reduced` ([`Analyzer::aggregated`]).
    tested: HashSet<String>,
    /// The arm has a window call. SQLite then computes the arm's aggregates in a subquery and
    /// reads each back as that subquery's column, which drops the JSON subtype:
    /// `json_object('a', json_group_array(x))` beside `count(*) over ()` is `{"a":"[1]"}` on
    /// 3.45.1 to 3.54.1.
    windowed: bool,
    /// What the branch of a CASE the expression being typed stands in adds.
    taken: Taken,
}

/// What holds of a row that takes a branch of a CASE or an `iif`, those around it included: its WHEN is
/// TRUE and each before it was not, which say of the row what a WHERE's terms do ([`Level`]).
#[derive(Debug, Clone, Default)]
struct Taken {
    narrowed: HashSet<(i64, String)>,
    reduced: HashSet<i64>,
    tested: HashSet<String>,
    /// Each test, of the columns it reads by their places ([`place`]).
    tests: Vec<Condition>,
}

/// A WHEN of a CASE, or a condition of an `iif`, in one of its branches.
#[derive(Clone, Copy)]
struct When<'n> {
    /// What a simple CASE compares with it.
    base: Option<&'n Node>,
    test: &'n Node,
    /// Whether it is the branch's own, which is TRUE there, or one before it, which was FALSE or NULL.
    holds: bool,
}

/// A branch's value, none where it is the ELSE left out, and the WHENs that say which rows take it.
type Branch<'n> = (Option<&'n Node>, Vec<When<'n>>);

/// How many WHENs a CASE has at most whose later branches are read by the ones before them, and how many a
/// branch is read by at most, those of the CASEs around it among them.
const MAX_WHENS: usize = 64;

/// The branches of a CASE or an `iif`, in the order it tries them, the ELSE last.
fn branches(n: &Node) -> Vec<Branch<'_>> {
    // Tests and values alternate, and an odd tail is the ELSE.
    let (base, arms) = if n.op == "case" { (n.left.as_deref(), &n.list) } else { (None, &n.args) };
    let mut out = Vec::with_capacity(arms.len() / 2 + 1);
    let mut failed = Vec::new();
    for pair in arms.chunks_exact(2) {
        let when = When { base, test: &pair[0], holds: true };
        out.push((Some(&pair[1]), failed.iter().copied().chain([when]).collect()));
        if arms.len() / 2 <= MAX_WHENS {
            failed.push(When { holds: false, ..when });
        }
    }
    out.push((arms.chunks_exact(2).remainder().first(), failed));
    out
}

impl<'n> When<'n> {
    /// What is not NULL in a row the test is so of ([`strict_all`]).
    fn strict(&self, extras: &Extras) -> Vec<&'n Node> {
        match (self.base, self.holds) {
            (None, true) => strict_all(self.test, extras),
            (None, false) => strict_failed(self.test, extras),
            (Some(base), true) => [base, self.test].into_iter().flat_map(|x| answering(x, extras)).collect(),
            (Some(_), false) => Vec::new(),
        }
    }

    fn condition(&self, own: &dyn Fn(&Node) -> Option<String>) -> Condition {
        let condition = match self.base {
            Some(base) => equal(base, self.test, own),
            None => condition(self.test, own),
        };
        if self.holds { condition } else { Condition::untrue(condition) }
    }
}

/// Which column of the FROM a reference reads.
fn place(n: &Node) -> String {
    format!("{}.{}", n.cursor, n.index)
}

/// What an arm's grouping proves of the rows each aggregate it owns reads ([`Node::owner`]).
#[derive(Debug)]
struct Group {
    /// The cursors of its FROM items.
    cursors: HashSet<i64>,
    /// Every group it returns a row of has a row ([`filled`]). An aggregate that is NULL only over
    /// no rows or nothing but NULLs then follows its argument.
    filled: bool,
    /// Columns (cursor, index) its HAVING holds only where a count of them is positive ([`counted`]):
    /// every group it returns a row of has a row where the column is not NULL.
    counted: HashSet<(i64, i64)>,
}

/// Each arm's [`Group`], by its [`Sel::id`].
fn groups(t: &Tree) -> HashMap<u32, Group> {
    let mut out = HashMap::new();
    t.each_arm(&mut |sel| {
        let counted = sel.having.as_ref().map(|h| counted(h, sel.id)).unwrap_or_default();
        out.insert(sel.id, Group { cursors: sel.from.iter().map(|f| f.cursor).collect(), filled: filled(sel), counted });
    });
    out
}

/// Whether every group an arm returns a row of has a row: it groups by something, a HAVING it
/// filters its groups by holds only where a count of its own is positive, or it reads its one row
/// from no FROM and no WHERE.
fn filled(sel: &Sel) -> bool {
    !sel.group_by.is_empty() || (sel.from.is_empty() && sel.where_.is_none()) || sel.having.as_ref().is_some_and(|h| least_count(h, &|c| own_count(c, sel.id)) >= 1)
}

/// Whether `n` is a `count` arm `arm` owns ([`Node::owner`]), a FILTER's too: it counts rows of the
/// arm's groups.
fn own_count(n: &Node, arm: u32) -> bool {
    n.op == "function" && n.agg && !n.over && n.owner == Some(arm) && n.name.as_deref() == Some("count")
}

/// The columns (cursor, index) a HAVING of arm `arm` holds only where a count of them is positive:
/// `count(x)`, `count(distinct x)` and a FILTER's count of `x` count rows of the group where `x` is
/// not NULL.
fn counted(having: &Node, arm: u32) -> HashSet<(i64, i64)> {
    let mut out = HashSet::new();
    let mut nodes = vec![having];
    while let Some(n) = nodes.pop() {
        if let Some(x) = n.args.first().filter(|x| own_count(n, arm) && x.op == "column") {
            let of = |c: &Node| own_count(c, arm) && c.args.first().is_some_and(|y| y.op == "column" && (y.cursor, y.index) == (x.cursor, x.index));
            if least_count(having, &of) >= 1 {
                out.insert((x.cursor, x.index));
            }
        }
        nodes.extend(n.left.iter().chain(&n.right).map(|x| &**x).chain(&n.list));
    }
    out
}

/// The least number of rows a count `counts` takes finds in a group a HAVING keeps, as on Postgres:
/// what a comparison of one with an integer literal lets through (`count(*) > 0`, `1 <= count(x)`,
/// `count(x) != 0`, `count(x) between 1 and 3`, and the count alone, true where it is not 0), the
/// most either term of an AND asks for, the least either term of an OR does, and 0 for anything else.
fn least_count(n: &Node, counts: &dyn Fn(&Node) -> bool) -> i64 {
    if counts(n) {
        return 1;
    }
    let Some(left) = n.left.as_deref() else { return 0 };
    match (n.op.as_str(), n.right.as_deref()) {
        ("and", Some(right)) => least_count(left, counts).max(least_count(right, counts)),
        ("or", Some(right)) => least_count(left, counts).min(least_count(right, counts)),
        // `x BETWEEN a AND b` is `x >= a AND x <= b`.
        ("between", _) if counts(left) => n.list.first().and_then(integer).unwrap_or(0),
        (op, Some(right)) => {
            // A literal on the left mirrors the comparison.
            let (mirrored, literal) = match (counts(left), counts(right)) {
                (true, _) => (false, integer(right)),
                (_, true) => (true, integer(left)),
                _ => return 0,
            };
            match (op, mirrored, literal) {
                (">", false, Some(k)) | ("<", true, Some(k)) => k.saturating_add(1),
                (">=", false, Some(k)) | ("<=", true, Some(k)) | ("=" | "is", _, Some(k)) => k,
                ("!=" | "is not", _, Some(0)) => 1,
                _ => 0,
            }
        }
        _ => 0,
    }
}

/// The parameter a value is under the conversion a `::type` cast compiles to: `CAST(?n AS type)`,
/// or the `json(?n)` of a `::json` where no function the host registers takes the name.
fn cast_variable<'n>(n: &'n Node, extras: &Extras) -> Option<&'n String> {
    let inner = match n.op.as_str() {
        "cast" => n.left.as_deref(),
        "function" if matches!(n.name.as_deref(), Some("json" | "jsonb")) && n.args.len() == 1 && extras.function(n.name.as_deref().unwrap_or(""), 1).is_none() => n.args.first(),
        _ => None,
    }?;
    inner.name.as_ref().filter(|_| inner.op == "variable")
}

/// What a SELECT arm's WHERE proves of its own FROM items, by the strict tests at its top level
/// (not the ON terms of outer joins SQLite moved there). A test
/// narrows the columns `stable` holds of ([`Analyzer::stable`]), and reduces the outer-joined items
/// of all it reads. A table's CHECKs, by `tables`, narrow the columns that would fail one if NULL in
/// the rows the tests keep ([`reylo_engine_core::implied`]).
fn level_of(sel: &Sel, tables: &HashMap<String, Arc<TableInfo>>, extras: &Extras, stable: &dyn Fn(&Node) -> bool) -> Level {
    let own: HashSet<i64> = sel.from.iter().map(|f| f.cursor).collect();
    let outer: HashSet<i64> = sel.from.iter().filter(|f| f.outer).map(|f| f.cursor).collect();
    // A RIGHT or FULL JOIN null-extends the items before it after their inner joins' ON terms
    // removed rows: those terms narrow none of their columns.
    let extended: HashSet<i64> = sel.from.iter().filter(|f| f.left_of_right).map(|f| f.cursor).collect();
    let (mut narrowed, mut strict) = (HashSet::new(), HashSet::new());
    let terms: Vec<&Node> = conjuncts(sel.where_.as_ref()).into_iter().filter(|t| !t.outer_on).collect();
    for &term in &terms {
        for x in strict_all(term, extras).into_iter().filter(|x| x.op == "column" && own.contains(&x.cursor) && !(term.inner_on && extended.contains(&x.cursor))) {
            let Some(column) = x.column.clone() else { continue };
            strict.insert(x.cursor);
            if stable(x) {
                narrowed.insert((x.cursor, column));
            }
        }
    }
    narrowed.extend(checked_items(&sel.from, &terms, &[], tables, extras));
    let reduced = strict.into_iter().filter(|c| outer.contains(c)).collect();
    let lone = if sel.aggregate && !filled(sel) { own } else { HashSet::new() };
    Level { narrowed, reduced, lone, aggregating: 0, around: HashSet::new(), owned: HashSet::new(), tested: HashSet::new(), windowed: sel.window, taken: Taken::default() }
}

/// The columns, each by its item's cursor and its name, that the CHECKs of a FROM's tables hold to a value
/// in the rows `terms`, a WHERE's, keep, of those that take a branch of a CASE by `whens`.
fn checked_items(from: &[From], terms: &[&Node], whens: &[When], tables: &HashMap<String, Arc<TableInfo>>, extras: &Extras) -> Vec<(i64, String)> {
    let mut out = Vec::new();
    for item in from {
        let Some(info) = item.table.as_ref().filter(|_| item.subquery.is_none() && !item.cte && !item.virtual_ && !item.tab_func).and_then(|t| tables.get(t)) else { continue };
        let tests: Vec<&Node> = terms.iter().copied().filter(|t| !(t.inner_on && item.left_of_right)).collect();
        out.extend(checked(&tests, whens, info, extras, &|n| n.cursor == item.cursor, item.outer || item.left_of_right).into_iter().map(|column| (item.cursor, column)));
    }
    out
}

/// The columns of a table its CHECKs hold to a value in the rows `terms` keep ([`facts`]) and `whens` tell
/// apart, where the row may be one of NULLs an outer join adds (`outer`).
fn checked(terms: &[&Node], whens: &[When], info: &TableInfo, extras: &Extras, own: &dyn Fn(&Node) -> bool, outer: bool) -> Vec<String> {
    if info.checks.is_empty() {
        return Vec::new();
    }
    let checks: Vec<Condition> = info.checks.iter().map(|c| condition(c, &|n| stored_column(info, n))).collect();
    let read = |n: &Node| stored_column(info, n).filter(|_| own(n));
    let mut facts = facts(terms, info, extras, own);
    for when in whens {
        facts.push(when.condition(&read));
        facts.extend(when.strict(extras).into_iter().filter(|x| x.op == "column").filter_map(read).map(Condition::holds));
    }
    held(&checks, &facts, outer)
}

/// The column of the table an expression is, but a generated one, which may be computed again where it
/// is read.
fn stored_column(info: &TableInfo, n: &Node) -> Option<String> {
    n.column.clone().filter(|column| info.columns.iter().any(|c| c.name == *column && !c.generated))
}

/// What `terms`, each TRUE of a row of a table, say of the row: each as a test of its columns, and
/// each column that holds a value, since a term is NULL where it is. `own` tells the table's columns
/// from another item's.
fn facts(terms: &[&Node], info: &TableInfo, extras: &Extras, own: &dyn Fn(&Node) -> bool) -> Vec<Condition> {
    let read = |n: &Node| stored_column(info, n).filter(|_| own(n));
    terms.iter().flat_map(|t| std::iter::once(condition(t, &read)).chain(strict_all(t, extras).into_iter().filter_map(read).map(Condition::holds))).collect()
}

/// A CHECK, a partial index's WHERE or a test of a statement's as [`reylo_engine_core::implied`]
/// reads it, where `own` names each column of the one table whose row it is of. A column compares
/// with a literal as written: any with a number, and one that converts no string to a number with a
/// string, under a collation of SQLite's own.
fn condition(n: &Node, own: &dyn Fn(&Node) -> Option<String>) -> Condition {
    let column = |n: &Node| own(n).filter(|_| n.op == "column");
    let read = |n: &Node| condition(n, own);
    // TRUE only of a value, and FALSE of a NULL.
    if let Some(of) = class_tested(n).and_then(|(of, _)| column(of)) {
        return Condition::All(vec![Condition::holds(of), Condition::Other]);
    }
    let known = match (n.op.as_str(), n.left.as_deref(), n.right.as_deref()) {
        ("and", Some(l), Some(r)) => Some(Condition::All(vec![read(l), read(r)])),
        ("or", Some(l), Some(r)) => Some(Condition::any(vec![read(l), read(r)])),
        ("not", Some(l), _) => Some(Condition::not(read(l))),
        ("isnull", Some(l), _) => column(l).map(Condition::Null),
        ("notnull", Some(l), _) => column(l).map(Condition::holds),
        ("in", Some(l), _) if n.select.is_none() => one_of(l, &n.list.iter().collect::<Vec<_>>(), own),
        ("=", Some(l), Some(r)) => Some(equal(l, r, own)),
        ("!=", Some(l), Some(r)) => Some(Condition::not(equal(l, r, own))),
        // Text a table that is not STRICT keeps in the column is false where it is no number, and is not 0.
        ("column", ..) if numeric(n) => column(n).map(|c| Condition::OneOf(c, vec![Literal::Boolean(true)])),
        _ => None,
    };
    known.unwrap_or(Condition::Other)
}

/// `l = r` as [`condition`] reads it, which a simple CASE's base and its WHEN compare as too.
fn equal(l: &Node, r: &Node, own: &dyn Fn(&Node) -> Option<String>) -> Condition {
    let truth = |n: &Node| (condition(n, own), own(n).filter(|_| n.op == "column"));
    one_of(l, &[r], own).or_else(|| one_of(r, &[l], own)).unwrap_or_else(|| Condition::same(truth(l), truth(r)))
}

fn numeric(n: &Node) -> bool {
    matches!(n.affinity.as_deref(), Some("integer" | "real" | "numeric"))
}

/// That the column `of` is one of these literals.
fn one_of(of: &Node, values: &[&Node], own: &dyn Fn(&Node) -> Option<String>) -> Option<Condition> {
    let collated = of.coll.as_deref().is_none_or(|c| ["BINARY", "NOCASE", "RTRIM"].iter().any(|own| c.eq_ignore_ascii_case(own)));
    // SQLite reads an integer past 64 bits as a REAL, which other integers equal.
    let integer = |text: &str| text.parse::<i64>().ok().map(|n| Literal::Number(n.to_string()));
    // SQLite writes `in ('a')` as `= +'a'`.
    let literals = values.iter().map(|v| v.left.as_deref().filter(|_| v.op == "pos").unwrap_or(v)).map(|v| match (v.op.as_str(), v.left.as_deref()) {
        ("string", _) if !numeric(of) && collated => v.value.clone().map(Literal::Text),
        ("integer", _) => integer(v.value.as_deref()?),
        ("neg", Some(digits)) if digits.op == "integer" => integer(&format!("-{}", digits.value.as_deref()?)),
        ("truefalse", _) => integer(if v.value.as_deref()?.eq_ignore_ascii_case("true") { "1" } else { "0" }),
        _ => None,
    });
    Some(Condition::one_of(own(of).filter(|_| of.op == "column")?, literals.collect::<Option<_>>()?))
}

/// Which arguments of a call to a built-in make it NULL where they are NULL.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Strict {
    /// Every argument.
    Every,
    /// These positions, from 0; NULL elsewhere may give a value.
    At(&'static [usize]),
}

use Strict::{At, Every};

/// SQLite's built-in scalar functions that are NULL wherever one of the arguments named is NULL, a
/// row for calls of from its first number of arguments to its second, both included. The engine's
/// tests measure every row against the SQLite rusqlite bundles, with its math, percentile and
/// geopoly functions: each call at every number of arguments a row covers, with that argument NULL
/// and the others drawn from values chosen to give a value in its place (numbers at their bounds,
/// empty and non-empty text and blobs, JSON documents and paths, dates and modifiers, formats),
/// which it never does; and every scalar function that SQLite lists, at every position, is here
/// wherever it measures as such, but where a SQLite a driver runs answers otherwise. A call of
/// another number of arguments, and a function not here, claims nothing.
///
/// Each row was also measured so on SQLite 3.38.5 to 3.47.0, libSQL's and the Turso engine's
/// (0.8.3), where they have the function. These were not, and are left out: `json_valid(NULL)` is 0 before 3.42
/// (and in a build with `SQLITE_LEGACY_JSON_VALID`); `json_extract` of two paths or more writes a
/// NULL path as JSON's null in an array before 3.45; and on the Turso engine `json_set`,
/// `json_insert`, `json_replace` and their `jsonb_` forms edit a NULL document, `json_remove`
/// takes a NULL path as no edit, `jsonb_remove` edits a NULL document, and `jsonb(NULL)` is a
/// blob (0.6.1 and 0.7.2). `json_array_insert` and `jsonb_array_insert`, new in SQLite 3.54, were
/// measured on no other.
///
/// `nullif(a, NULL)` is `a`, `concat_ws` skips a NULL after its separator, `printf` and `format`
/// write a NULL value as nothing, `json_pretty` reads a NULL indent as the default one, and
/// `geopoly_regular` and `geopoly_contains_point` read a NULL coordinate as 0. `replace(X, '', Z)` is X whatever Z
/// is, so `replace` is NULL for a NULL replacement only behind a pattern that is a text literal
/// other than '' ([`strict_args`]). With one argument `min` and `max` are the aggregates; `iif`
/// and `if` of two have no ELSE, so they are NULL wherever their condition or their value is.
const NULL_STRICT: &[(&str, usize, usize, Strict)] = &[
    // Text.
    ("concat_ws", 2, 8, At(&[0])), ("format", 1, 8, At(&[0])), ("glob", 2, 2, Every), ("instr", 2, 2, Every), ("length", 1, 1, Every), ("like", 2, 3, Every), ("lower", 1, 1, Every), ("ltrim", 1, 2, Every), ("octet_length", 1, 1, Every), ("printf", 1, 8, At(&[0])), ("replace", 3, 3, At(&[0, 1])), ("rtrim", 1, 2, Every), ("substr", 2, 3, Every), ("substring", 2, 3, Every), ("trim", 1, 2, Every), ("unhex", 1, 2, Every), ("unicode", 1, 1, Every), ("unistr", 1, 1, Every), ("upper", 1, 1, Every),
    // Numbers.
    ("abs", 1, 1, Every), ("acos", 1, 1, Every), ("acosh", 1, 1, Every), ("asin", 1, 1, Every), ("asinh", 1, 1, Every), ("atan", 1, 1, Every), ("atan2", 2, 2, Every), ("atanh", 1, 1, Every), ("ceil", 1, 1, Every), ("ceiling", 1, 1, Every), ("cos", 1, 1, Every), ("cosh", 1, 1, Every), ("degrees", 1, 1, Every), ("exp", 1, 1, Every), ("floor", 1, 1, Every), ("ln", 1, 1, Every), ("log", 1, 2, Every), ("log10", 1, 1, Every), ("log2", 1, 1, Every), ("mod", 2, 2, Every), ("pow", 2, 2, Every), ("power", 2, 2, Every), ("radians", 1, 1, Every), ("round", 1, 2, Every), ("sign", 1, 1, Every), ("sin", 1, 1, Every), ("sinh", 1, 1, Every), ("sqrt", 1, 1, Every), ("tan", 1, 1, Every), ("tanh", 1, 1, Every), ("trunc", 1, 1, Every),
    // Dates and times.
    ("date", 1, 6, Every), ("datetime", 1, 6, Every), ("julianday", 1, 6, Every), ("strftime", 1, 6, Every), ("time", 1, 6, Every), ("timediff", 2, 2, Every), ("unixepoch", 1, 6, Every),
    // JSON.
    ("->", 2, 2, Every), ("->>", 2, 2, Every), ("json", 1, 1, Every), ("json_array_length", 1, 2, Every), ("json_error_position", 1, 1, Every), ("json_extract", 2, 2, Every), ("json_patch", 2, 2, Every), ("json_pretty", 1, 2, At(&[0])), ("json_remove", 1, 8, At(&[0])), ("json_type", 1, 2, Every),
    ("jsonb_extract", 2, 8, Every), ("jsonb_patch", 2, 2, Every),
    // Geopoly.
    ("geopoly_area", 1, 1, Every), ("geopoly_bbox", 1, 1, Every), ("geopoly_blob", 1, 1, Every), ("geopoly_ccw", 1, 1, Every), ("geopoly_contains_point", 3, 3, At(&[0])), ("geopoly_json", 1, 1, Every), ("geopoly_overlap", 2, 2, Every), ("geopoly_regular", 4, 4, At(&[2, 3])), ("geopoly_svg", 1, 8, At(&[0])), ("geopoly_within", 2, 2, Every), ("geopoly_xform", 7, 7, At(&[0])),
    // The rest.
    ("if", 2, 2, Every), ("iif", 2, 2, Every), ("likelihood", 2, 2, At(&[0])), ("likely", 1, 1, Every), ("max", 2, 8, Every), ("min", 2, 8, Every), ("nullif", 2, 2, At(&[0])), ("sqlite_compileoption_used", 1, 1, Every), ("unlikely", 1, 1, Every),
];

/// The arguments of a call that make it NULL where they are NULL, by [`NULL_STRICT`]: none for an
/// aggregate or a window call, or for a function the host registers over a built-in's name, which
/// is the one the call resolves to. `replace`'s replacement is one behind a pattern that is a text
/// literal other than ''.
fn strict_args(n: &Node, extras: &Extras) -> Vec<usize> {
    let Some(name) = n.name.as_deref().filter(|_| n.op == "function" && !n.agg && !n.window) else { return Vec::new() };
    if extras.function(name, n.args.len()).is_some() {
        return Vec::new();
    }
    strict_positions(name, n.args.len(), n.args.get(1).and_then(literal_text))
}

/// The arguments of a call of the built-in `name` with `count` arguments that make it NULL where
/// they are NULL ([`NULL_STRICT`]), given the text literal its second argument is, if it is one.
fn strict_positions(name: &str, count: usize, second: Option<&str>) -> Vec<usize> {
    let Some((.., strict)) = NULL_STRICT.iter().find(|(f, fewest, most, _)| *f == name && (*fewest..=*most).contains(&count)) else { return Vec::new() };
    let mut positions: Vec<usize> = match strict {
        Every => (0..count).collect(),
        At(positions) => positions.to_vec(),
    };
    if name == "replace" && second.is_some_and(|p| !p.is_empty()) {
        positions.push(2);
    }
    positions
}

/// What a test at the top level of a WHERE or a FILTER is strict in: the columns and the
/// expressions on the way to them, each of which is NULL where the test rejects the row. Under AND
/// the ones any arm is, and under OR the ones every arm is; `IS NOT NULL` and `IN`, what the tested
/// value answers NULL for; `BETWEEN`, what the value or a bound does; any other test, a
/// comparison, a `LIKE` or a bare value, what it answers NULL for ([`answering`]). `IS` and `IS
/// NOT` compare NULL like a value, and reject nothing.
fn strict_all<'n>(n: &'n Node, extras: &Extras) -> Vec<&'n Node> {
    let nulls = |x: &'n Node| answering(x, extras);
    match n.op.as_str() {
        // A searched CASE whose only non-NULL result is 1 can pass only under
        // that WHEN. The odd last entry, if any, is its ELSE.
        "case" if n.left.is_none() && (n.list.len() % 2 == 0 || n.list.last().is_some_and(|x| x.op == "null")) => {
            let mut arms = n.list.chunks_exact(2).filter(|pair| pair[1].op != "null");
            let mut found = nulls(n);
            if let Some(pair) = arms.next().filter(|pair| integer(&pair[1]) == Some(1) && arms.next().is_none()) {
                found.extend(strict_all(&pair[0], extras));
            }
            found
        }
        "and" => n.left.iter().chain(n.right.iter()).flat_map(|x| strict_all(x, extras)).collect(),
        "or" => {
            let (Some(l), Some(r)) = (n.left.as_deref(), n.right.as_deref()) else { return Vec::new() };
            let right = strict_all(r, extras);
            strict_all(l, extras).into_iter().filter(|c| right.iter().any(|x| same(x, c))).collect()
        }
        // `x IN (SELECT …)` is NULL or false for a NULL `x`.
        "notnull" | "in" => n.left.as_deref().map(nulls).unwrap_or_default(),
        // `x BETWEEN a AND b` is `x >= a AND x <= b`, never true for a NULL bound.
        "between" => n.left.iter().map(|x| &**x).chain(&n.list).flat_map(nulls).collect(),
        // `NOT (x IS NULL)` is `x IS NOT NULL`; any other NOT is NULL where its operand is.
        "not" if n.left.as_deref().is_some_and(|inner| inner.op == "isnull") => n.left.as_deref().and_then(|inner| inner.left.as_deref()).map(nulls).unwrap_or_default(),
        _ => nulls(n),
    }
}

/// What is not NULL in a row a test is FALSE or NULL of, as one before a CASE's branch was: what `IS NULL`
/// tests, and under OR what either side says.
fn strict_failed<'n>(n: &'n Node, extras: &Extras) -> Vec<&'n Node> {
    let (left, right) = (n.left.as_deref(), n.right.as_deref());
    match (n.op.as_str(), left, right) {
        ("isnull", Some(x), _) => answering(x, extras),
        ("not", Some(inner), _) if inner.op == "notnull" => inner.left.as_deref().map(|x| answering(x, extras)).unwrap_or_default(),
        ("or", Some(l), Some(r)) => [l, r].into_iter().flat_map(|x| strict_failed(x, extras)).collect(),
        _ => Vec::new(),
    }
}

/// Whether two expressions are one column, or one expression as written ([`written`]), whose kind
/// tells most pairs apart with neither written out.
fn same(a: &Node, b: &Node) -> bool {
    match (a.op.as_str(), b.op.as_str()) {
        ("column", "column") => a.cursor == b.cursor && a.column.is_some() && a.column == b.column,
        ("column", _) | (_, "column") => false,
        (kind, other) => kind == other && written(a).is_some_and(|w| written(b) == Some(w)),
    }
}

/// An expression as written, as SQLite resolved it, without where it is written: two writings of
/// it give the same text. `None` for one that holds a subquery, which may read another row each
/// time it runs, a COLLATE, whose collation the tree does not name, or a window call, whose rows it names
/// in part.
fn written(n: &Node) -> Option<String> {
    if n.select.is_some() || n.filter_where.is_some() || n.over || n.op == "collate" {
        return None;
    }
    let all = |nodes: &[Node]| nodes.iter().map(written).collect::<Option<Vec<_>>>().map(|w| w.join(","));
    let one = |node: &Option<Box<Node>>| match node {
        Some(x) => written(x),
        None => Some(String::new()),
    };
    Some(format!(
        "{}:{}:{:?}:{}:{:?}:{:?}:{:?}:{}:{}:{}({})[{}]<{}|{}>{{{}}}",
        n.op, n.aff, n.value, n.cursor, n.column, n.name, n.coll, n.index, n.agg, n.distinct,
        all(&n.args)?, all(&n.list)?, one(&n.left)?, one(&n.right)?, all(&n.order_by)?,
    ))
}

/// The expressions an expression answers NULL for, itself among them, each NULL wherever it is:
/// a column it reads; through arithmetic, concatenation, a bitwise operator, a comparison, NOT, a
/// cast or a COLLATE, whatever an operand answers NULL for; through `IN` and `BETWEEN`, whatever
/// the tested value does (a bound or a list member that is NULL leaves the answer false where
/// another settles it); through a built-in, whatever the arguments [`strict_args`] names answer
/// NULL for; through a CASE, whatever each result it can give answers NULL for, a NULL answering
/// NULL for every one and a CASE with no ELSE giving NULL where no WHEN holds. A row value is NULL
/// in none of its fields: `(NULL, 1) = (1, 2)` is false.
fn answering<'n>(n: &'n Node, extras: &Extras) -> Vec<&'n Node> {
    let mut out = vec![n];
    out.extend(reaching(n, extras));
    out
}

/// What [`answering`] reads beneath an expression.
fn reaching<'n>(n: &'n Node, extras: &Extras) -> Vec<&'n Node> {
    match n.op.as_str() {
        "+" | "-" | "*" | "/" | "%" | "||" | "&" | "|" | "<<" | ">>" | "=" | "!=" | "<" | "<=" | ">" | ">=" => n.left.iter().chain(n.right.iter()).flat_map(|x| answering(x, extras)).collect(),
        "neg" | "pos" | "~" | "not" | "cast" | "collate" | "between" => n.left.as_deref().map(|x| answering(x, extras)).unwrap_or_default(),
        // `x IN (SELECT …)` is false where the subquery returns no row; a list is never empty.
        "in" if n.select.is_none() => n.left.as_deref().map(|x| answering(x, extras)).unwrap_or_default(),
        "function" => strict_args(n, extras).into_iter().filter_map(|i| n.args.get(i)).flat_map(|x| answering(x, extras)).collect(),
        // `list` alternates WHEN and THEN; an odd tail is the ELSE.
        "case" => {
            fn null(x: &Node) -> bool {
                match x.op.as_str() {
                    "null" => true,
                    "cast" | "collate" => x.left.as_deref().is_some_and(null),
                    _ => false,
                }
            }
            let results = n.list.chunks(2).filter_map(|pair| if pair.len() == 2 { Some(&pair[1]) } else { None });
            let otherwise = if n.list.len() % 2 == 1 { n.list.last() } else { None };
            let each: Vec<Vec<&Node>> = results.chain(otherwise).filter(|x| !null(x)).map(|x| answering(x, extras)).collect();
            match each.split_first() {
                Some((first, rest)) => first.iter().copied().filter(|c| rest.iter().all(|r| r.iter().any(|x| same(x, c)))).collect(),
                None => Vec::new(),
            }
        }
        _ => Vec::new(),
    }
}

/// The RENAME COLUMN that stands in for libSQL's `ALTER TABLE t ALTER [COLUMN] c TO <definition>`
/// ([`run`]): the statement up to its second ALTER, `rename`, the statement on to its TO, and a
/// name no table has; with the byte offset in it where the statement's own text resumes, one past
/// where it does in the statement. `None` for any other statement.
fn alter_column(sql: &str) -> Option<(String, usize)> {
    let words = words(sql);
    let keyword = |i: usize, want: &str| words.get(i).is_some_and(|(w, quoted, _)| !quoted && w.eq_ignore_ascii_case(want));
    if !keyword(0, "alter") || !keyword(1, "table") {
        return None;
    }
    // The table's name, with its schema when it has one.
    let alter = if keyword(3, ".") { 5 } else { 3 };
    if !keyword(alter, "alter") {
        return None;
    }
    let column = if keyword(alter + 1, "column") { alter + 2 } else { alter + 1 };
    if !keyword(column + 1, "to") {
        return None;
    }
    // `words` counts characters; the text is sliced by bytes.
    let byte = |chars: usize| sql.char_indices().nth(chars).map_or(sql.len(), |(at, _)| at);
    let at = byte(words[alter].2);
    let to = byte(words[column + 1].2) + 2;
    Some((format!("{}rename{} \"reylo libsql column\"", &sql[..at], &sql[at + 5..to]), at + 6))
}

/// The words of a statement as SQLite's tokenizer splits them: a name or a keyword, and each
/// other character alone; comments are none. A quoted name (`"a b"`, `` `a` ``, `[a]`, `'a'`) is
/// one word without its quotes, and is marked, since it is never a keyword. Each word comes with
/// the index of the character it starts at.
fn words(sql: &str) -> Vec<(String, bool, usize)> {
    let chars: Vec<char> = sql.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
        } else if c == '-' && chars.get(i + 1) == Some(&'-') {
            i += chars[i..].iter().position(|c| *c == '\n').unwrap_or(chars.len() - i);
        } else if c == '/' && chars.get(i + 1) == Some(&'*') {
            i += 2;
            while i < chars.len() && !(chars[i] == '*' && chars.get(i + 1) == Some(&'/')) {
                i += 1;
            }
            i += 2;
        } else if matches!(c, '"' | '`' | '\'' | '[') {
            // A doubled quote inside the name is the quote itself; `[` ends at the first `]`.
            let close = if c == '[' { ']' } else { c };
            let mut name = String::new();
            let at = i;
            i += 1;
            while i < chars.len() {
                if chars[i] == close {
                    if close != ']' && chars.get(i + 1) == Some(&close) {
                        i += 1;
                    } else {
                        break;
                    }
                }
                name.push(chars[i]);
                i += 1;
            }
            i += 1;
            out.push((name, true, at));
        } else if c.is_alphanumeric() || c == '_' || c == '$' || !c.is_ascii() {
            let end = chars[i..].iter().position(|c| !(c.is_alphanumeric() || *c == '_' || *c == '$' || !c.is_ascii())).map_or(chars.len(), |n| i + n);
            out.push((chars[i..end].iter().collect(), false, i));
            i = end;
        } else {
            out.push((c.to_string(), false, i));
            i += 1;
        }
    }
    out
}

/// The events of a row trigger, as bits: Postgres's `pg_trigger.tgtype` values, which the two
/// proofs have always shared.
const TRIGGER_ROW_INSERT: i32 = 4;
const TRIGGER_ROW_DELETE: i32 = 8;
const TRIGGER_ROW_UPDATE: i32 = 16;

/// The events per table, in ASCII lowercase as SQLite compares names, that some BEFORE or INSTEAD
/// OF trigger fires on, as SQLite parsed the schema's triggers.
fn skipping_triggers(triggers: &[tree::TriggerInfo]) -> HashMap<String, i32> {
    let mut out: HashMap<String, i32> = HashMap::new();
    for trigger in triggers.iter().filter(|t| t.timing != "after") {
        let bit = match trigger.event.as_str() {
            "insert" => TRIGGER_ROW_INSERT,
            "update" => TRIGGER_ROW_UPDATE,
            "delete" => TRIGGER_ROW_DELETE,
            _ => TRIGGER_ROW_INSERT | TRIGGER_ROW_UPDATE | TRIGGER_ROW_DELETE,
        };
        *out.entry(trigger.table.to_ascii_lowercase()).or_default() |= bit;
    }
    out
}

/// The SQLite engines beside its own that the app runs on ([`Analyzer::app_runs`]).
#[derive(Debug, Clone, Copy)]
struct AppEngines {
    turso: bool,
    libsql: bool,
}

/// When a function's result can be NULL.
#[derive(Clone, Copy)]
enum Nulls {
    /// Never, whatever the arguments.
    Never,
    /// Only when an argument can be.
    IfArgs,
    /// Always possibly (an aggregate over no rows, a lookup that can miss).
    Always,
}

impl Analyzer<'_> {
    // ---- result columns ---------------------------------------------------------------------

    fn columns(&self) -> (Vec<(String, Fact)>, String) {
        let t = self.tree;
        let kind = t.dml.as_ref().map(|d| if d.kind == "upsert" { "insert".to_string() } else { d.kind.clone() }).unwrap_or_else(|| if t.statement.is_some() { "select".into() } else { String::new() });
        let facts: Vec<Fact> = if let Some(returning) = &t.returning {
            let written = self.written_non_null();
            *self.written.borrow_mut() = written;
            returning.iter().map(|c| self.type_of(&c.expr, &Vec::new())).collect()
        } else if let (Some(sel), None) = (&t.statement, &t.dml) {
            (0..sel.columns.len()).map(|i| self.select_column(sel, i, &Vec::new())).collect()
        } else {
            Vec::new()
        };
        let columns = t
            .columns
            .iter()
            .enumerate()
            .map(|(i, public)| {
                (public.name.clone(), facts.get(i).cloned().unwrap_or_else(Fact::unknown))
            })
            .collect();
        (columns, kind)
    }

    /// Per result column, the values it holds, where it holds no other: a RETURNING list's, and a
    /// select's, whose every arm a UNION joins adds its values, where an INTERSECT's or an EXCEPT's
    /// arm only removes rows ([`Analyzer::values`]). Where they are `tested`, they leave out those a
    /// WHERE is FALSE of, and the answer says whether one did.
    fn literals(&self, tested: bool) -> Option<(Vec<Option<Vec<Literal>>>, bool)> {
        self.tested.set(tested);
        self.narrowed.set(false);
        self.selected.borrow_mut().clear();
        let t = self.tree;
        let values = match (&t.returning, &t.statement, &t.dml) {
            (Some(returning), _, _) => returning.iter().map(|c| self.values(&c.expr, &Vec::new())).collect(),
            (None, Some(sel), None) => (0..sel.columns.len()).map(|i| self.select_values(sel, i, &Vec::new())).collect(),
            _ => Vec::new(),
        };
        self.tested.set(false);
        Some((values, self.narrowed.get()))
    }

    /// Column `i` of a select's values, each arm's.
    fn select_values(&self, sel: &Sel, i: usize, scope: &ScopeStack) -> Option<Vec<Literal>> {
        let key = (sel as *const Sel as usize, i, self.tested.get(), self.stored.get());
        if let Some(values) = self.selected.borrow().get(&key) {
            return values.clone();
        }
        // What a branch of a CASE around it holds is of the row there, and the answer is kept for every reader.
        let around = std::mem::take(&mut self.level.borrow_mut().taken);
        let mut arms: Vec<&Sel> = sel.arms().filter(|arm| arm.prior.is_none() || !matches!(arm.op.as_deref(), Some("intersect" | "except"))).collect();
        arms.reverse();
        let values = any_of(arms.into_iter().flat_map(|arm| {
            let mut inner = scope.clone();
            inner.push(&arm.from);
            std::iter::once(arm.columns.get(i).map(|c| &c.expr)).chain(arm.rows.iter().map(|row| row.get(i))).map(|e| self.values(e?, &inner)).collect::<Vec<_>>()
        }));
        self.level.borrow_mut().taken = around;
        self.selected.borrow_mut().insert(key, values.clone());
        values
    }

    /// The values an expression is one of, NULL aside, where they are all known. A constant the statement
    /// writes is itself: a string, which SQLite reads as written, a number in decimal, `TRUE`, `FALSE`
    /// and a number's negation. A column is each value a CHECK keeps it to ([`Analyzer::column_values`]).
    /// A `CASE`, a scalar subquery and a function that hands back one of its arguments, `min` and `max`
    /// among them, is one of the values it picks from, and a unary plus and a `COLLATE` what they are of.
    fn values(&self, n: &Node, scope: &ScopeStack) -> Option<Vec<Literal>> {
        let each = |nodes: &mut dyn Iterator<Item = &Node>| any_of(nodes.map(|x| self.values(x, scope)));
        match n.op.as_str() {
            "null" => Some(Vec::new()),
            "string" | "integer" | "float" | "truefalse" if self.stored.get() => Some(Vec::new()),
            // What an expression is compared by is the collation of a column or of a COLLATE anywhere in it, a
            // CASE's condition included.
            _ if self.stored.get() && collates(n) => None,
            "column" if self.stored.get() && n.coll.as_deref().is_some_and(|c| !c.eq_ignore_ascii_case("BINARY")) => None,
            "string" => Some(vec![Literal::Text(n.value.clone()?)]),
            "integer" | "float" => Some(vec![Literal::Number(n.value.clone()?)]),
            "truefalse" => Some(vec![Literal::Boolean(n.value.as_deref()?.eq_ignore_ascii_case("true"))]),
            "neg" => match self.values(n.left.as_deref()?, scope)?.as_slice() {
                [Literal::Number(v)] => Some(vec![Literal::Number(match v.strip_prefix('-') {
                    Some(positive) => positive.to_string(),
                    None => format!("-{v}"),
                })]),
                _ => None,
            },
            "pos" | "collate" => self.values(n.left.as_deref()?, scope),
            "case" => self.branch_values(n, scope),
            "select" => self.select_values(n.select.as_deref()?, 0, scope),
            "column" => self.column_values(n, scope),
            _ => match self.builtin_name(n)? {
                "coalesce" | "ifnull" => each(&mut n.args.iter()),
                "min" | "max" => self.aggregated(n, scope, || each(&mut n.args.iter())),
                "nullif" | "likely" | "unlikely" | "likelihood" => each(&mut n.args.iter().take(1)),
                "iif" | "if" => self.branch_values(n, scope),
                _ => None,
            },
        }
    }

    fn branch_values(&self, n: &Node, scope: &ScopeStack) -> Option<Vec<Literal>> {
        any_of(branches(n).into_iter().filter_map(|(value, whens)| value.map(|value| self.branch(&whens, scope, || self.values(value, scope)))))
    }

    /// The values a CHECK keeps a column to, or those the subquery, the view or the WITH query it is a
    /// column of gives it, but the ones the WHERE of the SELECT that reads it is FALSE of ([`passing`]).
    /// SQLite may compute a column that is not stable again after the WHERE tested it
    /// ([`Analyzer::stable`]).
    fn column_values(&self, n: &Node, scope: &ScopeStack) -> Option<Vec<Literal>> {
        if n.rowid || !n.merged_from.is_empty() {
            return None;
        }
        let Some((at, f)) = scope.iter().enumerate().rev().find_map(|(at, froms)| Some((at, froms.iter().find(|f| f.cursor == n.cursor)?))) else {
            return self.listed(n.table.as_deref()?, n.column.as_deref()?);
        };
        let values = match f.subquery.as_deref() {
            Some(sub) => self.select_values(sub, usize::try_from(n.index).ok().filter(|_| !reads_itself(sub))?, &scope[..at].to_vec())?,
            None if f.recursive || f.tab_func || f.virtual_ => return None,
            None => self.listed(n.table.as_deref()?, n.column.as_deref()?)?,
        };
        let level = self.level.borrow();
        let tests = self.wheres().get(&scope[at].as_ptr());
        if !self.tested.get() || (tests.is_none() && level.taken.tests.is_empty()) || !self.stable_column(n, scope) {
            return Some(values);
        }
        let read = |x: &Node| (x.op == "column" && x.cursor == n.cursor && x.index == n.index).then(|| place(n));
        let filters = tests.into_iter().flat_map(|tests| conjuncts(Some(tests))).filter(|t| !t.outer_on).map(|t| condition(t, &read));
        let facts: Vec<Condition> = filters.chain(level.taken.tests.iter().cloned()).collect();
        let count = values.len();
        let passing = passing(&place(n), values, &facts);
        self.narrowed.set(self.narrowed.get() || passing.len() < count);
        Some(passing)
    }

    /// The WHERE of each SELECT arm that has one, by its FROM.
    fn wheres(&self) -> &HashMap<*const From, &Node> {
        self.wheres.get_or_init(|| {
            let mut out = HashMap::new();
            self.tree.each_arm(&mut |arm| out.extend(arm.where_.as_ref().map(|tests| (arm.from.as_ptr(), tests))));
            out
        })
    }

    /// The strings or the whole numbers the CHECKs of a table keep a column of it to, each in every
    /// list. A column of TEXT affinity stores a number as text, and compares strings byte by byte: NOCASE
    /// lets `'OPEN'` into a list of `'open'`, and RTRIM `'open '`. One of INTEGER or NUMERIC affinity
    /// stores the text or the REAL of a whole number as the number.
    fn listed(&self, table: &str, column: &str) -> Option<Vec<Literal>> {
        let text = match self.column_info(table, column)?.affinity.as_str() {
            "text" => true,
            "integer" | "numeric" => false,
            _ => return None,
        };
        let exact = |n: &Node| !n.generated && (!text || n.coll.as_deref().is_none_or(|c| c.eq_ignore_ascii_case("BINARY")));
        let own = |n: &Node| n.column.clone().filter(|c| c.eq_ignore_ascii_case(column) && exact(n));
        let checks: Vec<Condition> = self.tree.tables.get(table)?.checks.iter().map(|c| condition(c, &own)).collect();
        // A list with a number in it, which a TEXT column holds as text, is no list of its strings; and
        // `check (n)` is TRUE of every number but 0.
        let written = |v: &Literal| if text { matches!(v, Literal::Text(_)) } else { matches!(v, Literal::Number(_)) };
        implied::listed(&checks, |_, list| list.iter().all(written)).pop().map(|(_, values)| values)
    }

    /// Per result column, whether it is a truth value ([`SqliteAnalysis::booleans`]).
    fn booleans(&self) -> Vec<bool> {
        self.result_truths(false)
    }

    /// Per result column, whether its values are booleans to a host that decodes them: a truth
    /// value, or a column of a table that declares it `BOOLEAN` or `BOOL`, as Prisma's and other
    /// schemas do, read through any subquery or view, or what passes one of those through. SQLite
    /// holds such a column to nothing (`BOOLEAN` is a NUMERIC affinity), so a host reads 0 and 1
    /// and refuses any other value it finds there.
    fn flags(&self) -> Vec<bool> {
        self.result_truths(true)
    }

    fn result_truths(&self, declared: bool) -> Vec<bool> {
        let t = self.tree;
        let truths: Vec<bool> = if let Some(returning) = &t.returning {
            returning.iter().map(|c| self.truth(&c.expr, &Vec::new(), declared)).collect()
        } else if let (Some(sel), None) = (&t.statement, &t.dml) {
            (0..sel.columns.len()).map(|i| self.select_truth(sel, i, &Vec::new(), declared)).collect()
        } else {
            Vec::new()
        };
        (0..t.columns.len()).map(|i| truths.get(i).copied().unwrap_or(false)).collect()
    }

    /// Per result column, whether it holds its declared type alone, as a column of a STRICT table
    /// and a rowid do: read as it is, through subqueries and views, in every arm of a compound.
    fn exacts(&self) -> Vec<bool> {
        let t = self.tree;
        let exact: Vec<bool> = if let Some(returning) = &t.returning {
            returning.iter().map(|c| self.exact(&c.expr, &Vec::new())).collect()
        } else if let (Some(sel), None) = (&t.statement, &t.dml) {
            (0..sel.columns.len()).map(|i| self.select_exact(sel, i, &Vec::new())).collect()
        } else {
            Vec::new()
        };
        (0..t.columns.len()).map(|i| exact.get(i).copied().unwrap_or(false)).collect()
    }

    fn select_exact(&self, sel: &Sel, i: usize, scope: &ScopeStack) -> bool {
        let mut s = Some(sel);
        while let Some(arm) = s {
            let mut inner = scope.clone();
            inner.push(&arm.from);
            if !arm.columns.get(i).is_some_and(|c| self.exact(&c.expr, &inner)) || !arm.rows.is_empty() {
                return false;
            }
            s = arm.prior.as_deref();
        }
        true
    }

    /// The type a table declares for the column an expression reads as it is, through subqueries and
    /// views, a compound's by its first arm, as SQLite gives a result column's.
    fn declares(&self, n: &Node, scope: &ScopeStack) -> Option<String> {
        if n.op != "column" {
            return None;
        }
        let from = scope.iter().rev().find_map(|froms| froms.iter().find(|f| f.cursor == n.cursor));
        let Some(sub) = from.and_then(|f| f.subquery.as_deref()) else { return n.declared.clone().filter(|_| n.table.is_some()) };
        let mut first = sub;
        while let Some(prior) = first.prior.as_deref() {
            first = prior;
        }
        let mut inner = scope.clone();
        inner.push(&first.from);
        self.declares(&first.columns.get(n.index.max(0) as usize)?.expr, &inner)
    }

    fn exact(&self, n: &Node, scope: &ScopeStack) -> bool {
        if n.op != "column" {
            return false;
        }
        // A column an earlier release reads from the columns of `merged_from` is exact only where
        // each of those is ([`Analyzer::column_ref`]).
        if !n.merged_from.iter().all(|m| self.exact(m, scope)) {
            return false;
        }
        for froms in scope.iter().rev() {
            if let Some(f) = froms.iter().find(|f| f.cursor == n.cursor) {
                if let Some(sub) = f.subquery.as_deref() {
                    return self.select_exact(sub, n.index.max(0) as usize, scope);
                }
                break;
            }
        }
        // A generated column of a STRICT table is left out: SQLite checks what it computes only
        // from 3.51, and an app's driver may carry an older SQLite, which stores anything there.
        (n.strict && !n.generated) || n.rowid
    }

    /// Whether column `i` of a select is a truth value in every arm of a compound.
    fn select_truth(&self, sel: &Sel, i: usize, scope: &ScopeStack, declared: bool) -> bool {
        let mut s = Some(sel);
        while let Some(arm) = s {
            let mut inner = scope.clone();
            inner.push(&arm.from);
            if !arm.columns.get(i).is_some_and(|c| self.truth(&c.expr, &inner, declared)) || !arm.rows.iter().all(|row| row.get(i).is_some_and(|e| self.truth(e, &inner, declared))) {
                return false;
            }
            s = arm.prior.as_deref();
        }
        true
    }

    /// Whether an expression is a truth value: what a comparison, a test or a logical operator
    /// answers, and what passes one through unchanged. A NULL arm is no counterexample (`CASE`
    /// without `ELSE`), and nullability is [`Analyzer::type_of`]'s business. `declared`: a table's
    /// column declared `BOOLEAN` or `BOOL` counts as one too ([`Analyzer::flags`]).
    fn truth(&self, n: &Node, scope: &ScopeStack, declared: bool) -> bool {
        let every = |nodes: &mut dyn Iterator<Item = &Node>| {
            let mut any = false;
            for x in nodes {
                if x.op == "null" {
                    continue;
                }
                if !self.truth(x, scope, declared) {
                    return false;
                }
                any = true;
            }
            any
        };
        match n.op.as_str() {
            "=" | "!=" | "<" | "<=" | ">" | ">=" | "is" | "is not" | "isnull" | "notnull" | "in" | "between" | "exists" | "and" | "or" | "not" | "truefalse" => true,
            "collate" => n.left.as_deref().is_some_and(|l| self.truth(l, scope, declared)),
            "function" if !n.agg && !n.window => match n.name.as_deref().unwrap_or("") {
                "like" | "glob" | "regexp" | "match" => self.extras.function(n.name.as_deref().unwrap_or(""), n.args.len()).is_none(),
                // sqlean's tests, which answer 1 or 0.
                "starts_with" | "text_has_prefix" | "text_has_suffix" | "text_contains" | "text_like" | "regexp_like" => self.extras.function(n.name.as_deref().unwrap_or(""), n.args.len()).is_none(),
                // Turso's own engine's, which answer 1 or 0 too.
                "fts_match" | "time_after" | "time_before" | "time_equal" => self.extras.function(n.name.as_deref().unwrap_or(""), n.args.len()).is_none(),
                "likely" | "unlikely" | "likelihood" => n.args.first().is_some_and(|a| self.truth(a, scope, declared)),
                "coalesce" | "ifnull" => every(&mut n.args.iter()),
                "iif" | "if" => every(&mut iif_values(n.args.len()).into_iter().filter_map(|i| n.args.get(i))),
                _ => false,
            },
            // `list` alternates WHEN and THEN; an odd tail is the ELSE.
            "case" => {
                let results = n.list.chunks(2).filter_map(|pair| if pair.len() == 2 { Some(&pair[1]) } else { None });
                let otherwise = if n.list.len() % 2 == 1 { n.list.last() } else { None };
                every(&mut results.chain(otherwise))
            }
            "select" => n.select.as_deref().is_some_and(|sub| self.select_truth(sub, 0, scope, declared)),
            "column" => {
                if !n.merged_from.iter().all(|m| self.truth(m, scope, declared)) {
                    return false;
                }
                for froms in scope.iter().rev() {
                    if let Some(f) = froms.iter().find(|f| f.cursor == n.cursor) {
                        if let Some(sub) = f.subquery.as_deref() {
                            return self.select_truth(sub, n.index.max(0) as usize, scope, declared);
                        }
                        break;
                    }
                }
                declared && !n.rowid && n.declared.as_deref().is_some_and(is_boolean_declared)
            }
            _ => false,
        }
    }

    /// Column `i` of a select: for a compound, the type every arm's value shares ([`values_type`]),
    /// and any arm's nullability. Every row of a multi-row VALUES is an arm.
    fn select_column(&self, sel: &Sel, i: usize, scope: &ScopeStack) -> Fact {
        #[cfg(test)]
        tests::COLUMNS.set(tests::COLUMNS.get() + 1);
        let mut arms: Vec<&Sel> = Vec::new();
        let mut s = Some(sel);
        while let Some(arm) = s {
            arms.push(arm);
            s = arm.prior.as_deref();
        }
        arms.reverse();
        // Each arm's value, and the expression it is.
        let facts: Vec<(Option<&Node>, Fact)> = arms
            .iter()
            .flat_map(|arm| {
                let mut inner = scope.clone();
                inner.push(&arm.from);
                let outer = self.level.replace(self.level_within(arm, &inner));
                let rows = std::iter::once(arm.columns.get(i).map(|c| &c.expr)).chain(arm.rows.iter().map(|row| row.get(i)));
                let facts: Vec<(Option<&Node>, Fact)> = rows.map(|e| (e, e.map(|e| self.type_of(e, &inner)).unwrap_or_else(Fact::unknown))).collect();
                self.level.replace(outer);
                facts
            })
            .collect();
        let Some((_, first)) = facts.first() else { return Fact::unknown() };
        let values: Option<Vec<(&Node, &Fact)>> = facts.iter().map(|(e, f)| Some(((*e)?, f))).collect();
        let ty = match values {
            _ if facts.iter().all(|(_, f)| f.ty == first.ty) => first.ty.clone(),
            Some(values) => values_type(&values, &|e| self.typing(e)),
            None => Ty::Unknown,
        };
        Fact { ty, non_null: facts.iter().all(|(_, f)| f.non_null) }
    }

    /// Column `i` of a recursive WITH query, which reads itself, so that its columns are a fixed
    /// point, and the greatest one is sound. Each column is first taken to be non-null and of the
    /// type its first arm gives it, for the query's reads of itself; the query is typed under that
    /// assumption; a column that comes out nullable, or of another type, is taken so, and the query
    /// is typed again, until nothing changes. What survives holds by induction over the recursion:
    /// the first arm's rows are so on their own account, each later row given the rows it was
    /// computed from, and a UNION's column is non-null only where every arm's is. A query that does
    /// not settle within a few rounds proves nothing.
    fn recursive_column(&self, name: &str, sub: &Sel, i: usize, scope: &ScopeStack) -> Fact {
        let key = sub as *const Sel as usize;
        if let Some(facts) = self.settled.borrow().get(&key) {
            return facts.get(i).cloned().unwrap_or_else(Fact::unknown);
        }
        let mut first = sub;
        while let Some(prior) = first.prior.as_deref() {
            first = prior;
        }
        let width = first.columns.len();
        let mut inner = scope.clone();
        inner.push(&first.from);
        let outer = self.level.replace(self.level_within(first, &inner));
        let mut assumed: Vec<Fact> = first.columns.iter().map(|c| Fact { ty: self.type_of(&c.expr, &inner).ty, non_null: true }).collect();
        self.level.replace(outer);
        // What a round works out under its assumption, a JSON constructor's shape or a recursive
        // WITH query's columns within this one, holds under that assumption alone: each round
        // starts from what was known before the first, and only the round that settles keeps its own.
        let shapes = self.shapes.borrow().clone();
        let parsed = self.parsed.borrow().clone();
        let nested = self.settled.borrow().clone();
        let mut settled = None;
        // A round for each column that comes out nullable, and one for each the constants of a
        // later row's document add to.
        for _ in 0..=2 * (width + 1) {
            *self.shapes.borrow_mut() = shapes.clone();
            *self.parsed.borrow_mut() = parsed.clone();
            *self.settled.borrow_mut() = nested.clone();
            let derived = self.derived.take();
            self.recursion.borrow_mut().push((name.to_string(), assumed.clone()));
            let got: Vec<Fact> = (0..width).map(|k| self.select_column(sub, k, scope)).collect();
            self.recursion.borrow_mut().pop();
            self.derived.replace(derived);
            if got.iter().zip(&assumed).all(|(g, a)| g.ty == a.ty && g.non_null == a.non_null) {
                settled = Some(got);
                break;
            }
            assumed = got.iter().zip(&assumed).map(|(g, a)| Fact { ty: g.ty.clone(), non_null: g.non_null && a.non_null }).collect();
        }
        if settled.is_none() {
            *self.shapes.borrow_mut() = shapes;
            *self.parsed.borrow_mut() = parsed;
            *self.settled.borrow_mut() = nested;
        }
        // Outside every recursive WITH query, its columns are settled and no document is one of its own.
        if self.recursion.borrow().is_empty() {
            self.own_document.set(false);
        }
        let facts = settled.unwrap_or_else(|| vec![Fact::unknown(); width]);
        let fact = facts.get(i).cloned().unwrap_or_else(Fact::unknown);
        self.settled.borrow_mut().insert(key, facts);
        fact
    }

    /// A column reference: through the cursor to a subquery's column, or the table column itself.
    fn column_ref(&self, n: &Node, scope: &ScopeStack) -> Fact {
        // A column SQLite 3.54 reads from t and an app's earlier SQLite from the columns of
        // `merged_from`: t's type where each of those is of it, else of either type, unknown.
        let own = self.own_column(n, scope);
        if n.merged_from.is_empty() {
            return own;
        }
        let ty = one_type(&std::iter::once(own.ty.clone()).chain(n.merged_from.iter().map(|m| self.own_column(m, scope).ty)).collect::<Vec<_>>());
        ty.map_or_else(Fact::unknown, |ty| Fact { ty, ..own })
    }

    fn own_column(&self, n: &Node, scope: &ScopeStack) -> Fact {
        // RETURNING's read of a column the statement wrote a non-null value to in every row it
        // returns, where no BEFORE trigger fires on the write ([`Analyzer::written_non_null`]): no
        // trigger can assign NEW, and RETURNING reports the row before any AFTER trigger runs. A
        // view's INSTEAD OF trigger is no table.
        if n.register && !n.view && !n.generated && n.column.as_ref().is_some_and(|c| self.written.borrow().contains(&c.to_ascii_lowercase())) {
            let aff = n.affinity.as_deref().unwrap_or(&n.aff);
            return Fact { ty: self.declared_type(n, aff), non_null: true };
        }
        // A strict WHERE test on the column, or on any column of its outer-joined item, keeps
        // its NULL (or the item's null extension) out of every returned row.
        let (narrowed, reduced, lone) = {
            let level = self.level.borrow();
            let taken = &level.taken;
            let narrowed = n.column.as_ref().map(|c| (n.cursor, c.clone())).is_some_and(|column| level.narrowed.contains(&column) || taken.narrowed.contains(&column));
            (narrowed, level.reduced.contains(&n.cursor) || taken.reduced.contains(&n.cursor), (level.aggregating == 0 && level.lone.contains(&n.cursor)) || (level.around.contains(&n.cursor) && !level.owned.contains(&n.cursor)))
        };
        for (at, froms) in scope.iter().enumerate().rev() {
            if let Some(f) = froms.iter().find(|f| f.cursor == n.cursor) {
                let index = n.index.max(0) as usize;
                let inner = match (&f.subquery, f.table.as_deref()) {
                    (None, Some("vector_top_k")) if f.tab_func && n.column.as_deref().is_some_and(|c| c.eq_ignore_ascii_case("id")) => self.vector_key(f),
                    // sqlean's series, which Turso Cloud loads: an integer per row, wrapping round
                    // past the largest one rather than stopping.
                    (None, Some("generate_series" | "stats_seq")) if f.tab_func && n.column.as_deref().is_some_and(|c| c.eq_ignore_ascii_case("value")) => Some(Fact::new("integer", true)),
                    (Some(sub), Some(name)) if f.cte && reads_itself(sub) => Some(self.recursive_column(name, sub, index, scope)),
                    (Some(sub), _) => Some(self.derived_column(sub, index, &scope[..at])),
                    // A recursive WITH query's read of itself, inside the query: what it is taken to be.
                    (None, Some(name)) if f.recursive => self.recursion.borrow().iter().rev().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, facts)| facts.get(index).cloned().unwrap_or_else(Fact::unknown)),
                    _ => None,
                };
                if let Some(inner) = inner {
                    self.own_document.set(self.own_document.get() || (f.recursive && f.subquery.is_none() && is_built(&inner.ty)));
                    return Fact { ty: inner.ty, non_null: !lone && (narrowed || (inner.non_null && ((!f.outer && !n.outer) || reduced))) };
                }
                break;
            }
        }
        // An INSERT through a view's INSTEAD OF trigger returns each value as the statement wrote
        // it, with none of the view column's affinity: `values (42)` returns 42 for a TEXT one.
        if n.view && self.tree.dml.as_ref().is_some_and(|d| d.kind == "insert") {
            return Fact::unknown();
        }
        let aff = n.affinity.as_deref().unwrap_or(&n.aff);
        Fact { ty: self.declared_type(n, aff), non_null: !lone && (narrowed || ((n.not_null || n.rowid) && (!n.outer || reduced))) }
    }

    /// The type of a table's column read as it is, by what its table declares ([`column_type`]) and,
    /// for a name SQLite gives no meaning, by the storage class a CHECK keeps it to.
    fn declared_type(&self, n: &Node, aff: &str) -> Ty {
        match (&n.declared, &n.table, &n.column) {
            (Some(declared), Some(table), Some(column)) if !n.rowid && !n.generated => self.with_class(column_type(declared, aff, n.strict), table, column),
            (Some(declared), ..) if !n.rowid => column_type(declared, aff, n.strict),
            _ => affinity_type(aff),
        }
    }

    /// A column's type with the storage class its table's CHECKs keep it to. A BOOLEAN's stays a truth
    /// value, whatever it is stored as.
    fn with_class(&self, ty: Ty, table: &str, column: &str) -> Ty {
        match ty {
            Ty::Declared { name, .. } if !is_boolean_declared(&name) => Ty::Declared { holds: self.tree.tables.get(table).and_then(|t| t.checks.iter().find_map(|c| class_kept(c, column))), name },
            ty => ty,
        }
    }

    /// Column `i` of a subquery, a view or a WITH query that does not read itself, worked out once
    /// ([`Analyzer::derived`]), so that a chain of them whose columns each read several of the one
    /// before is typed in time linear in its size. `scope` holds the arms around the FROM it stands
    /// in, all it can read outside itself: its type rests on which of their items are NULL there
    /// ([`Analyzer::around`]), and on nothing else of where it is read from. One that reads a
    /// document of a recursive WITH query's own tells its reader so ([`Analyzer::own_document`]),
    /// and is worked out at each read.
    fn derived_column(&self, sub: &Sel, i: usize, scope: &[&[From]]) -> Fact {
        let key = (sub as *const Sel as usize, i, self.around(scope));
        if let Some(found) = self.derived.borrow().get(&key) {
            return found.clone();
        }
        let own = self.own_document.replace(false);
        let fact = self.select_column(sub, i, &scope.to_vec());
        if !self.own_document.get() {
            self.derived.borrow_mut().insert(key, fact.clone());
        }
        self.own_document.set(self.own_document.get() || own);
        fact
    }

    /// What libSQL's `vector_top_k` returns as `id`: the key of the row of the table its index
    /// holds, as libSQL 0.10.0's search reads it, which is never NULL. A rowid table's rowid, an
    /// integer, whatever its primary key; a WITHOUT ROWID table's first primary key column, as it
    /// is stored, which is of any storage class: libSQL refuses a vector column in a STRICT table,
    /// so a table with a vector index never is one, and the key comes back with no declared type to
    /// name it by. `None` where the index is not written as a string or names no index.
    fn vector_key(&self, f: &From) -> Option<Fact> {
        let table = self.tree.tables.get(f.vector_table.as_deref()?)?;
        Some(if table.without_rowid { Fact { ty: Ty::Unknown, non_null: true } } else { Fact::new("integer", true) })
    }

    // ---- expressions -------------------------------------------------------------------------

    /// A function call's type: the JSON a constructor builds, or what the function returns for
    /// its arguments' types.
    fn call(&self, n: &Node, scope: &ScopeStack) -> Fact {
        if self.checked.borrow_mut().insert(n as *const Node as usize) {
            self.refuse_unwritten(n, scope);
        }
        // The JSON a `json_*` constructor builds, which SQLite returns as its text.
        if let Some(ty) = self.built_text(n, scope) {
            return Fact { ty, non_null: self.built_non_null(n, scope) };
        }
        if matches!(self.builtin_name(n), Some("iif" | "if")) {
            // A test writes its JSON whichever branch it takes ([`Self::refuse_unwritten`]).
            for test in n.args.chunks_exact(2) {
                let _ = self.type_of(&test[0], scope);
            }
            return self.taken(n, scope);
        }
        let args: Vec<Fact> = n.args.iter().map(|a| self.type_of(a, scope)).collect();
        let fact = self.function(n, &args, scope);
        // A call NULL for a NULL argument ([`NULL_STRICT`]) is NULL where that argument may be,
        // whatever the function's own row says of it.
        let nullable_strict = strict_args(n, &self.extras).iter().any(|i| args.get(*i).is_some_and(|a| !a.non_null));
        Fact { non_null: fact.non_null && !nullable_strict, ..fact }
    }

    /// What a CASE or an `iif` picks from its branches, each read in the rows that take it: NULL where one
    /// may be, or where no test holds and there is no ELSE ([`Analyzer::exhausted`]).
    fn taken(&self, n: &Node, scope: &ScopeStack) -> Fact {
        let results: Vec<Option<(&Node, Fact)>> = branches(n).into_iter().map(|(value, whens)| value.map(|value| (value, self.branch(&whens, scope, || self.type_of(value, scope))))).collect();
        let values: Vec<(&Node, &Fact)> = results.iter().flatten().map(|(e, f)| (*e, f)).collect();
        Fact { ty: values_type(&values, &|e| self.typing(e)), non_null: values.iter().all(|(_, f)| f.non_null) && (values.len() == results.len() || self.exhausted(n, scope)) }
    }

    /// Each value a JSON function writes into a document, as core's table of JSON writers reads it
    /// ([`reylo_engine_core::schema::refused`]): a blob, which SQLite reads as JSONB, is refused
    /// where it is handed to the function, whatever type the document then takes (a `CASE` of a
    /// document and text is any JSON, and `json_set`'s document is), the first one found kept.
    fn refuse_unwritten(&self, n: &Node, scope: &ScopeStack) {
        if self.unwritable.borrow().is_some() {
            return;
        }
        let Some(name) = self.builtin_name(n) else { return };
        let values: Vec<usize> = match name {
            "json_object" | "jsonb_object" => (1..n.args.len()).step_by(2).collect(),
            "json_array" | "jsonb_array" => (0..n.args.len()).collect(),
            "json_group_array" | "jsonb_group_array" | "json_quote" => vec![0],
            "json_group_object" | "jsonb_group_object" => vec![1],
            "json_insert" | "jsonb_insert" | "json_replace" | "jsonb_replace" | "json_set" | "jsonb_set" | "json_array_insert" | "jsonb_array_insert" => (2..n.args.len()).step_by(2).collect(),
            _ => return,
        };
        for arg in values.into_iter().filter_map(|i| n.args.get(i)) {
            let written = Type::json_of(crate::types::Slot::non_null(content(&self.json_fact(arg, scope).ty)));
            if let Some(why) = reylo_engine_core::schema::refused(&written, Dialect::Sqlite) {
                *self.unwritable.borrow_mut() = Some(why);
                return;
            }
        }
    }

    /// The values a write stores, each read as a JSON function reads its arguments, so that a
    /// document it builds there is checked as a column's is ([`Analyzer::refuse_unwritten`]): an
    /// INSERT's VALUES, every arm of the SELECT that feeds one, typed in its own scope as a
    /// column of it is, and an UPDATE's or an upsert's SET values.
    fn written_values(&self) {
        let t = self.tree;
        let Some(dml) = &t.dml else { return };
        let scope: ScopeStack = Vec::new();
        if let Some(sel) = t.statement.as_ref().filter(|_| dml.kind == "insert" || dml.kind == "upsert") {
            let _ = self.select_columns(sel, &scope);
        }
        let set = dml.set.iter().chain(dml.upserts.iter().flat_map(|u| u.set.iter())).map(|item| &item.expr);
        for v in dml.values.iter().flatten().chain(set) {
            let _ = self.json_fact(v, &scope);
        }
    }

    /// Whether JSON a constructor builds ([`Analyzer::shape`]) is never NULL. Every constructor
    /// reads a NULL as a null (`[null]`, `{}`) but `json()` and `jsonb()`, which are NULL where
    /// their argument is, at any depth of them: a scalar subquery that finds no row, or a `CASE` that
    /// takes no branch.
    fn built_non_null(&self, n: &Node, scope: &ScopeStack) -> bool {
        match (self.builtin_name(n), n.args.as_slice()) {
            (Some("json" | "jsonb"), [a]) if !n.agg && !n.window => self.parsed(a, scope).is_some_and(|f| f.non_null),
            _ => true,
        }
    }

    fn type_of(&self, n: &Node, scope: &ScopeStack) -> Fact {
        let fact = wide(n, self.type_here(n, scope));
        if fact.non_null || n.op == "column" || !self.tested_here(n) {
            return fact;
        }
        Fact { non_null: true, ..fact }
    }

    /// Whether the arm's WHERE tested `n` as written ([`Level::tested`]), where the row it reads is
    /// a row the WHERE passed: not over no rows, as an aggregate with no GROUP BY reads its arm's
    /// columns, nor an arm's around this one there.
    fn tested_here(&self, n: &Node) -> bool {
        let level = self.level.borrow();
        if level.tested.is_empty() && level.taken.tested.is_empty() {
            return false;
        }
        let unseen = cursors(n).unwrap_or_default().iter().any(|c| (level.aggregating == 0 && level.lone.contains(c)) || (level.around.contains(c) && !level.owned.contains(c)));
        !unseen && written(n).is_some_and(|w| level.tested.contains(&w) || level.taken.tested.contains(&w))
    }

    fn type_here(&self, n: &Node, scope: &ScopeStack) -> Fact {
        let arg = |x: &Option<Box<Node>>| x.as_deref().map(|x| self.type_of(x, scope)).unwrap_or_else(Fact::unknown);
        match n.op.as_str() {
            "column" => self.column_ref(n, scope),
            "integer" => Fact::new(if integer_literal_fits(n) { "integer" } else { "real" }, true),
            "truefalse" => Fact::new("integer", true),
            "float" => Fact::new("real", true),
            "string" => Fact::new("text", true),
            "blob" => Fact::new("blob", true),
            "null" => Fact::unknown(),
            // A parameter is a non-null value unless the statement means to take NULL for it.
            "variable" => Fact { ty: n.name.as_ref().and_then(|name| self.bound.borrow().get(name).cloned()).unwrap_or(Ty::Unknown), non_null: n.name.as_ref().is_some_and(|name| !self.nullable_values.contains(name)) },
            "function" => {
                self.aggregated(n, scope, || self.call(n, scope))
            }
            "+" | "-" | "*" => {
                let (l, r) = (arg(&n.left), arg(&n.right));
                Fact { ty: overflowing(n, arithmetic(&l.ty, &r.ty)), non_null: l.non_null && r.non_null }
            }
            "/" | "%" => {
                // A zero divisor gives NULL; a literal divisor is one the statement rules out. `%`
                // divides by its divisor cast to INTEGER, which truncates toward zero and
                // saturates as `as i64` does, so `x % 0.5` is NULL on every row.
                let (l, r) = (arg(&n.left), arg(&n.right));
                let divisor = n.right.as_deref().filter(|d| matches!(d.op.as_str(), "integer" | "float")).and_then(|d| d.value.as_deref()?.parse::<f64>().ok());
                let literal_divisor = divisor.is_some_and(|v| if n.op == "%" { v as i64 != 0 } else { v != 0.0 });
                // `%` takes a divisor of -1 as 1, so it never overflows; `/` does.
                let ty = if n.op == "/" { overflowing(n, arithmetic(&l.ty, &r.ty)) } else { arithmetic(&l.ty, &r.ty) };
                Fact { ty, non_null: l.non_null && r.non_null && literal_divisor }
            }
            "||" => {
                let (l, r) = (arg(&n.left), arg(&n.right));
                Fact::new("text", l.non_null && r.non_null)
            }
            "=" | "!=" | "<" | "<=" | ">" | ">=" | "and" | "or" | "in" | "between" | "&" | "|" | "<<" | ">>" => {
                let (l, r) = (arg(&n.left), arg(&n.right));
                // `x IN (SELECT …)` is NULL only for a NULL `x` or beside a NULL the subquery returns, and
                // false over no rows. A subquery of several columns compares row values, whose every column counts.
                let right_non_null = match n.select.as_deref() {
                    Some(sub) => sub.columns.len() == 1 && self.select_column(sub, 0, scope).non_null,
                    None if n.right.is_some() => r.non_null,
                    None => n.list.iter().all(|x| self.type_of(x, scope).non_null),
                };
                Fact::new("integer", l.non_null && right_non_null)
            }
            "is" | "is not" | "isnull" | "notnull" | "exists" => Fact::new("integer", true),
            "not" | "~" => {
                let l = arg(&n.left);
                Fact::new("integer", l.non_null)
            }
            // SQLite reads the literal 2^63 under a minus as its smallest INTEGER, -2^63, though
            // alone it is a REAL.
            "neg" if n.left.as_deref().is_some_and(is_two_to_the_63) => Fact::new("integer", true),
            "neg" => {
                let l = arg(&n.left);
                Fact { ty: overflowing(n, as_number(&l.ty)), non_null: l.non_null }
            }
            // Unary plus does nothing to any storage class: `+name` is the text 'bob'. SQLite's
            // parser also writes a one-element `x IN (e)` as `x = +e`.
            "pos" => arg(&n.left),
            "cast" => {
                let l = arg(&n.left);
                // One to NUMERIC, a DATE's or a BOOLEAN's too, reads text and bytes as the number they
                // begin with, where a column of that affinity keeps what it can't convert.
                let to = n.affinity.as_deref().map_or("none", |to| if to == "numeric" { "number" } else { to });
                Fact::new(to, l.non_null)
            }
            "collate" => arg(&n.left),
            "case" => self.taken(n, scope),
            "select" => {
                // A scalar subquery: its first column, NULL when it finds no row, unless it always
                // finds exactly one (an ungrouped aggregate: `(SELECT count(*) FROM t)`). Its
                // column is then its own answer, so `(SELECT max(x) FROM t)` stays nullable. One of
                // several columns is a row value, which only a comparison reads, and a NULL in any of
                // them may make it NULL.
                let Some(sub) = n.select.as_deref() else { return Fact::unknown() };
                let inner = self.select_column(sub, 0, scope);
                Fact { ty: inner.ty, non_null: inner.non_null && sub.columns.len() == 1 && self.exactly_one(sub).is_ok() }
            }
            _ => Fact::unknown(),
        }
    }

    /// The built-in functions: their result type, and when it is NULL.
    fn function(&self, n: &Node, args: &[Fact], scope: &ScopeStack) -> Fact {
        let name = n.name.as_deref().unwrap_or("");
        let all_non_null = args.iter().all(|a| a.non_null);
        let first = args.first().cloned().unwrap_or_else(Fact::unknown);
        let done = |aff: &str, nulls: Nulls| {
            let non_null = match nulls {
                Nulls::Never => true,
                Nulls::IfArgs => all_non_null,
                Nulls::Always => false,
            };
            Fact::new(aff, non_null)
        };
        let typed = |ty: Ty, nulls: Nulls| Fact { ty, non_null: matches!(nulls, Nulls::Never) || (matches!(nulls, Nulls::IfArgs) && all_non_null) };
        if !n.agg && !n.window {
            if let Some(f) = self.extras.function(name, args.len()) {
                return done(f.returns.name(), Nulls::IfArgs);
            }
        }
        let name = sqlean_alias(name);
        // A column that holds its declared type alone, an INTEGER's, holds no REAL: a `sum` or
        // `avg` of `1e999` and `-1e999` is NaN, which SQLite stores as NULL.
        let arg = n.args.first();
        let integers = arg.is_some_and(|x| is_integral(&first.ty) && self.exact(x, scope));
        if n.window {
            // A frame that always holds the current row has that row, so there `min` and `max`
            // follow their argument, as in a group that has a row, and so do `sum` and `avg` of
            // integers. A window's `group_concat` or `string_agg` stays nullable: before 3.47.0
            // (libSQL and Turso run 3.45.1) it is NULL over a frame of nothing but `''`.
            let has_a_row = holds_current_row(n);
            let summed = if has_a_row && first.non_null && integers { Nulls::Never } else { Nulls::Always };
            return match name {
                "row_number" | "rank" | "dense_rank" | "ntile" => done("integer", Nulls::Never),
                "percent_rank" | "cume_dist" => done("real", Nulls::Never),
                "count" => done("integer", Nulls::Never),
                "total" => done("real", total_nulls(&first)),
                "sum" => typed(as_number(&first.ty), summed),
                "avg" => done("real", summed),
                // `lag` and `lead` hand back their default where the row they read is missing.
                "lag" | "lead" if args.len() >= 3 => typed(values_type(&[(&n.args[0], &args[0]), (&n.args[2], &args[2])], &|e| self.typing(e)), Nulls::Always),
                "min" | "max" => typed(first.ty.clone(), if has_a_row { Nulls::IfArgs } else { Nulls::Always }),
                "lag" | "lead" | "first_value" | "last_value" | "nth_value" => typed(first.ty.clone(), Nulls::Always),
                "group_concat" | "string_agg" => done("text", Nulls::Always),
                _ => Fact::unknown(),
            };
        }
        if n.agg {
            // An aggregate reads the rows of the arm SQLite resolved it to, which may be an arm
            // around the one it is written in. Where that arm's every group has a row, and one of
            // them a non-null argument (every row has one, or a HAVING counted one where the
            // column is one value wherever the row reads it), an aggregate that is NULL only over
            // no rows or nothing but NULLs is not NULL; a `sum` or `avg` only of integers. (A
            // FILTER makes the call a window call in SQLite's tree, and is read above.)
            let group = n.owner.and_then(|id| self.groups.get(&id)).filter(|g| g.filled);
            let present = group.is_some_and(|g| first.non_null || arg.is_some_and(|x| x.op == "column" && g.counted.contains(&(x.cursor, x.index)) && self.stable(x, scope)));
            let nulls = |when: bool| if when { Nulls::Never } else { Nulls::Always };
            return match name {
                "count" => done("integer", Nulls::Never),
                "total" => done("real", total_nulls(&first)),
                "sum" => typed(as_number(&first.ty), nulls(present && integers)),
                "avg" => done("real", nulls(present && integers)),
                "min" | "max" => typed(first.ty.clone(), nulls(present)),
                // A NULL separator writes nothing between the values.
                "group_concat" | "string_agg" => done("text", nulls(present)),
                "json_group_array" | "json_group_object" => done("text", Nulls::Never),
                "jsonb_group_array" | "jsonb_group_object" => done("blob", Nulls::Never),
                // A percentile, SQLite's (`SQLITE_ENABLE_PERCENTILE`) or sqlean's, which Turso
                // Cloud loads: NULL over no rows or nothing but NULLs, and an error on text.
                "median" | "percentile" | "percentile_25" | "percentile_75" | "percentile_90" | "percentile_95" | "percentile_99" => done("real", Nulls::Always),
                // sqlean's spread: 0.0 over no rows, NULL where the sum overflows to NaN.
                "stddev" | "stddev_pop" | "stddev_samp" | "variance" | "var_pop" | "var_samp" => done("real", Nulls::Always),
                _ => Fact::unknown(),
            };
        }
        // A number for SQLite's math functions: a value of INTEGER or REAL type. Any other gives
        // NULL, text that reads as no number included (`sqrt('abc')`, `sign('')`).
        let numbers = all_non_null && args.iter().all(|a| matches!(scalar_name(&a.ty), Some("integer" | "int8" | WIDE | "real" | LAX | "number")));
        match name {
            // An argument after one that is never NULL is never reached: `coalesce((select
            // json_group_array(…) …), '[]')` is the array.
            "coalesce" | "ifnull" => Fact { ty: values_type(&n.args.iter().zip(reached(&handed(n, args, &|e| self.typing(e)))).collect::<Vec<_>>(), &|e| self.typing(e)), non_null: args.iter().any(|a| a.non_null) },
            "nullif" => Fact { ty: handed(n, args, &|e| self.typing(e)).into_iter().next().map_or(Ty::Unknown, |f| f.ty), non_null: false },
            "min" | "max" => Fact { ty: values_type(&n.args.iter().zip(args).collect::<Vec<_>>(), &|e| self.typing(e)), non_null: all_non_null },
            // `abs` of the least integer is an error, not NULL. It converts no value to a number
            // first: text gives a REAL (`abs('-5')` is 5.0), and an INTEGER stays one, as it may
            // be in a column declared BLOB outside a STRICT table.
            "abs" => typed(if scalar_name(&textual(&first.ty)) == Some("text") { Ty::Scalar { name: "real".into() } } else { as_number(&first.ty) }, Nulls::IfArgs),
            "round" => done("real", Nulls::IfArgs),
            "length" | "instr" | "json_valid" | "octet_length" => done("integer", Nulls::IfArgs),
            // A path that finds nothing is NULL: `json_array_length('{}', '$.a')`, `json_type('{}', '$.a')`.
            "json_array_length" => done("integer", if args.len() == 1 { Nulls::IfArgs } else { Nulls::Always }),
            "json_type" => done("text", if args.len() == 1 { Nulls::IfArgs } else { Nulls::Always }),
            // `json_remove(j, '$')` is NULL, and so is a NULL path; with no path it is `json(j)`.
            "json_remove" => done("text", if args.len() == 1 { Nulls::IfArgs } else { Nulls::Always }),
            // `unicode('')` is NULL: an empty string has no first character.
            "unicode" => done("integer", Nulls::Always),
            // Turso's own engine answers `regexp` with NULL for a pattern it can't compile, where
            // sqlean's raises an error.
            "regexp" if self.app_runs().turso => done("integer", Nulls::Always),
            "like" | "glob" | "regexp" | "match" | "likely" | "unlikely" | "likelihood" => {
                if matches!(name, "likely" | "unlikely" | "likelihood") { first.clone() } else { done("integer", Nulls::IfArgs) }
            }
            // `concat` skips NULL arguments (all NULL is ''), and `concat_ws` too, NULL only for a
            // NULL separator.
            "concat" => done("text", Nulls::Never),
            "concat_ws" => Fact::new("text", first.non_null),
            // A blob's slice is a blob, and the slice of an empty blob is NULL (`substr(x'', 1)`):
            // non-null only over text. A parameter there is typed text ([`Analyzer::argument`]).
            "substr" | "substring" => {
                let blob = matches!(scalar_name(&first.ty), Some("blob"));
                let any = matches!(first.ty, Ty::Unknown) && n.args.first().is_some_and(|a| !self.typing(a));
                let ty = if blob { undeclared(&first.ty) } else if any { Ty::Unknown } else { Ty::Scalar { name: "text".into() } };
                Fact { ty, non_null: all_non_null && !blob && !any }
            }
            // NULL where it writes nothing, as for an empty format or one that stops at a
            // conversion SQLite does not know (`printf('%T')`).
            "printf" | "format" => Fact::new("text", n.args.first().and_then(literal_text).is_some_and(printf_writes)),
            "upper" | "lower" | "trim" | "ltrim" | "rtrim" | "replace" | "json" | "json_patch" | "json_pretty" => done("text", Nulls::IfArgs),
            // A NULL argument is a JSON null or the code point 0; a NULL path changes nothing.
            "char" | "json_array" | "json_object" | "json_quote" => done("text", Nulls::Never),
            "json_insert" | "json_replace" | "json_set" => Fact::new("text", first.non_null),
            "jsonb" => done("blob", Nulls::IfArgs),
            // The date and time functions are NULL for a time value they cannot read and for a
            // modifier that fails, so they are non-null only for the current time with modifiers
            // that cannot fail on it (`date()`, `datetime('now', 'localtime')`).
            "date" | "time" | "datetime" => Fact::new("text", read_time(&n.args).always),
            "julianday" => Fact::new("real", read_time(&n.args).always),
            // A REAL with `'subsec'`, as the time value or a modifier (`unixepoch('subsec')`).
            "unixepoch" => {
                let time = read_time(&n.args);
                Fact::new(match time.subsec { Some(false) => "integer", Some(true) => "real", None => "number" }, time.always)
            }
            // A conversion it does not know makes `strftime` NULL (`strftime('%Q')`).
            "strftime" => Fact::new("text", n.args.first().and_then(literal_text).is_some_and(strftime_format) && read_time(n.args.get(1..).unwrap_or_default()).always),
            "timediff" => Fact::new("text", n.args.len() == 2 && read_time(&n.args[..1]).always && read_time(&n.args[1..]).always),
            // `soundex(NULL)` is '?000'.
            "hex" | "quote" | "typeof" => done("text", Nulls::Never),
            // SQLite's `soundex(NULL)` is '?000', and sqlean's, which Turso Cloud loads in its
            // place, is NULL.
            "soundex" => done("text", Nulls::IfArgs),
            "sqlite_version" | "sqlite_source_id" | "current_date" | "current_time" | "current_timestamp" => done("text", Nulls::Never),
            "random" | "last_insert_rowid" | "changes" | "total_changes" => done("integer", Nulls::Never),
            "randomblob" | "zeroblob" => done("blob", Nulls::IfArgs),
            "json_extract" | "jsonb_extract" | "->" | "->>" => Fact::unknown(),
            // Defined on every number, infinities included: NULL only for an argument that is no
            // number.
            "atan" | "atan2" | "asinh" | "sinh" | "cosh" | "tanh" | "exp" | "degrees" | "radians" => Fact::new("real", numbers),
            // An INTEGER comes back as it is, and a REAL rounded as a REAL.
            "ceil" | "ceiling" | "floor" | "trunc" => Fact { ty: as_number(&first.ty), non_null: numbers },
            "sign" => Fact::new("integer", numbers),
            // NULL outside their domain (`sqrt(-1)`, `ln(0)`, `acos(2)`, `mod(1, 0)`,
            // `pow(-1, 0.5)`) and for an infinite argument (`sin(1e999)`).
            "acos" | "acosh" | "asin" | "atanh" | "cos" | "sin" | "tan" | "ln" | "log" | "log10" | "log2" | "mod" | "pow" | "power" | "sqrt" => done("real", Nulls::Always),
            "pi" => done("real", Nulls::Never),
            // The full-text functions, which an FTS table answers for the rows of its own MATCH.
            // FTS5's `bm25` is a real on every row, 0 where no MATCH ranks it; with weights it is
            // NULL where an infinite, an overflowing or a negative one makes the score NaN
            // (`bm25(t, 1e308, 1.0)` on a row that matches twice), which a plain literal below 1e100
            // can't. `highlight` is NULL
            // where its column is, and so is FTS5's `snippet` where its column is (every column,
            // for -1); FTS4's `snippet` has the same name. FTS3's and FTS4's `offsets` and
            // `matchinfo` answer every row.
            "bm25" => {
                let ordinary = |weight: &Node| matches!(weight.op.as_str(), "integer" | "float") && weight.value.as_deref().and_then(|v| v.parse::<f64>().ok()).is_some_and(|v| v < 1e100);
                done("real", if n.args.iter().skip(1).all(ordinary) { Nulls::Never } else { Nulls::Always })
            }
            "highlight" | "snippet" => done("text", Nulls::Always),
            "offsets" => done("text", Nulls::Never),
            "matchinfo" => done("blob", Nulls::Never),
            // libSQL's vectors (`csrc/reylo_sqlite.c`, `openLibsql`), as libSQL 0.10.0 answers: each
            // of these is an error on a NULL argument, never NULL. A vector is a blob, and its text
            // is the JSON-like array `vector_extract` writes (`[1,2,3]`, `[inf]`).
            "vector" | "vector32" | "vector64" | "vector1bit" | "vector8" | "vector16" | "vectorb16" => done("blob", Nulls::Never),
            "vector_extract" => done("text", Nulls::Never),
            // NULL where the distance is NaN, which SQLite stores as NULL: a zero vector's cosine,
            // two empty vectors, infinite components.
            "vector_distance_cos" | "vector_distance_l2" => done("real", Nulls::Always),
            // The marker a vector index is made with returns its argument, whatever a vector column
            // holds: a vector index takes a vector's text as well as its blob.
            "libsql_vector_idx" => Fact { ty: Ty::Unknown, non_null: first.non_null },
            // The sqlean extensions Turso Cloud loads (`csrc/reylo_sqlite.c`, `aTurso`), as
            // libsql-ffi 0.10.0 builds them, each by its own name ([`sqlean_alias`]).
            // uuid: a new identifier every call, and a malformed one read as NULL.
            // Turso's own engine answers `uuid4()` and `uuid7()` with the 16 bytes, where sqlean's,
            // which Turso Cloud loads, write the text; an app that runs both gets either
            // ([`Analyzer::app_runs`]). `uuid7(seconds)`, Turso's alone, is NULL for a value it can't
            // read as a time.
            "uuid4" | "uuid7" if args.is_empty() => match self.app_runs() {
                AppEngines { turso: true, libsql: false } => done("blob", Nulls::Never),
                AppEngines { turso: false, .. } => done("text", Nulls::Never),
                AppEngines { turso: true, libsql: true } => Fact { ty: Ty::Unknown, non_null: true },
            },
            "uuid7" => done("blob", Nulls::Always),
            "gen_random_uuid" | "uuid4_str" | "uuid7_str" => done("text", Nulls::Never),
            "uuid_str" => done("text", Nulls::Always),
            "uuid_blob" => done("blob", Nulls::Always),
            "uuid7_timestamp_ms" => done("integer", Nulls::Always),
            // crypto: a digest of text or bytes; `encode` and `decode` NULL only for a NULL value,
            // and an error for one they cannot read or a format they do not know.
            "md5" | "sha1" | "sha256" | "sha384" | "sha512" | "blake3" => done("blob", Nulls::IfArgs),
            "encode" => Fact::new("text", first.non_null),
            "decode" => Fact::new("blob", first.non_null),
            // fuzzy: a distance is an error on NULL and on text that is not ASCII, never NULL; a
            // phonetic code follows its argument.
            "levenshtein" | "dlevenshtein" | "edit_distance" | "osa_distance" | "hamming" => done("integer", Nulls::Never),
            "jaro_winkler" => done("real", Nulls::Never),
            "caverphone" | "phonetic_hash" | "rsoundex" => done("text", Nulls::IfArgs),
            "translit" => done("text", Nulls::Never),
            "script_code" => done("integer", Nulls::Never),
            // text: NULL where a text argument is (a count or a length is an error there).
            "bit_length" | "char_length" | "character_length" | "text_size" | "text_bitsize" | "text_length" => done("integer", Nulls::IfArgs),
            "strpos" | "text_index" | "text_last_index" | "text_count" => done("integer", Nulls::IfArgs),
            "starts_with" | "text_has_prefix" | "text_has_suffix" | "text_contains" | "text_like" => done("integer", Nulls::IfArgs),
            "btrim" | "left" | "right" | "lpad" | "rpad" | "repeat" | "reverse" | "split_part" | "translate" | "text_trim" | "text_ltrim" | "text_rtrim" | "text_left" | "text_right"
            | "text_lpad" | "text_rpad" | "text_repeat" | "text_reverse" | "text_split" | "text_translate" | "text_title" | "text_casefold" | "text_lower" | "text_upper"
            | "text_replace" | "text_slice" | "text_substring" => done("text", Nulls::IfArgs),
            // Like `concat` and `concat_ws`, they skip a NULL value.
            "text_concat" => done("text", Nulls::Never),
            "text_join" => Fact::new("text", first.non_null),
            // regexp: a match of NULL text is 0, and a NULL pattern an error.
            "regexp_like" => done("integer", Nulls::Never),
            "regexp_substr" | "regexp_capture" => done("text", Nulls::Always),
            // Where nothing matches, or the replacement is NULL, it hands back its value as it was:
            // `regexp_replace(123, 'z', 'x')` is the integer 123.
            "regexp_replace" => Fact { ty: if scalar_name(&first.ty) == Some("text") { undeclared(&first.ty) } else { Ty::Unknown }, non_null: first.non_null },
            // Turso's own engine (`csrc/reylo_sqlite.c`, `aTurso`), as `@tursodatabase/database`
            // 0.8.4 answers. Full-text search: a match is 1 or 0 and a score a real, whatever the
            // arguments, a NULL among them included. A highlight, `fts_highlight(cols…, open, close,
            // query)`, skips a NULL text column and is NULL for a NULL marker or query.
            "fts_match" => done("integer", Nulls::Never),
            "fts_score" => done("real", Nulls::Never),
            "fts_highlight" => Fact::new("text", args.len() >= 3 && args[args.len() - 3..].iter().all(|a| a.non_null)),
            // Its vectors: an error on a NULL argument, as libSQL's are. A dot product of vectors
            // with infinite components is NaN, which SQLite stores as NULL, and so is the Jaccard
            // distance of two zero vectors.
            "vector32_sparse" | "vector_concat" | "vector_slice" => done("blob", Nulls::Never),
            "vector_distance_dot" | "vector_distance_jaccard" => done("real", Nulls::Always),
            // sqlean's time functions: a time is its blob and a duration an integer of
            // nanoseconds. Each is an error on an argument it can't read, NULL included, and an
            // arithmetic overflow is an error too, or clamped. Only `time_date` is NULL, for a date
            // past what it can hold, as the year 300000. `time_get` answers a real for `second` and
            // `epoch`, which carry a fraction, and an integer for every other field it knows (by
            // its exact name), so a field it isn't written with is either.
            "time_date" => done("blob", Nulls::Always),
            "time_now" | "time_unix" | "time_milli" | "time_micro" | "time_nano" | "time_add" | "time_add_date" | "time_trunc" | "time_round"
            | "time_parse" => done("blob", Nulls::Never),
            "time_get_year" | "time_get_month" | "time_get_day" | "time_get_hour" | "time_get_minute" | "time_get_second" | "time_get_nano" | "time_get_weekday"
            | "time_get_yearday" | "time_get_isoyear" | "time_get_isoweek" | "time_to_unix" | "time_to_milli" | "time_to_micro" | "time_to_nano" | "time_after"
            | "time_before" | "time_compare" | "time_equal" | "time_sub" | "time_since" | "time_until" | "dur_ns" | "dur_us" | "dur_ms" | "dur_s" | "dur_m" | "dur_h" => {
                done("integer", Nulls::Never)
            }
            "time_get" => match n.args.get(1).and_then(literal_text) {
                Some("second" | "epoch") => done("real", Nulls::Never),
                Some(_) => done("integer", Nulls::Never),
                None => done("number", Nulls::Never),
            },
            "time_fmt_iso" | "time_fmt_datetime" | "time_fmt_date" | "time_fmt_time" => done("text", Nulls::Never),
            _ => Fact::unknown(),
        }
    }

    /// The SQLite engines the app runs on, which the host names by a function each has alone: Turso's
    /// own engine's `uuid4_str`, and libSQL's `libsql_vector_idx` (as engine/native's SQLite program
    /// lists them from the project's `package.json`). Neither where it names none, as a host that
    /// knows nothing of the app.
    fn app_runs(&self) -> AppEngines {
        let lists = |name: &str| self.extras.host.as_ref().is_some_and(|h| h.iter().any(|f| f.name.eq_ignore_ascii_case(name)));
        AppEngines { turso: lists("uuid4_str"), libsql: lists("libsql_vector_idx") }
    }

    // ---- built JSON ----------------------------------------------------------------------------
    //
    // SQLite's JSON functions answer with text (the `jsonb_*` ones with a blob), so a column a
    // constructor builds was `text`. Its shape is in the statement, as on Postgres and MySQL, and
    // the run time parses the text: what follows types it as the JSON it is. Inside a document a
    // value is what SQLite writes there, measured on SQLite 3.53.4 (wiki/dialects.md): an INTEGER,
    // a REAL and a TEXT as a JSON number or string, NULL as null, a truth value as 1 or 0. A value
    // that carries SQLite's JSON subtype, which every JSON function sets on what it returns, nests
    // as JSON rather than as a string, and the subtype passes through some expressions and not
    // others ([`Carry`]).

    /// The JSON a call that SQLite answers with text builds: a `json_object`, `json_array`,
    /// `json_group_array` or `json_group_object` call, or `json()` of one of those or of a
    /// `jsonb_*` constructor. A `jsonb_*` call is a blob, which stays one.
    fn built_text(&self, n: &Node, scope: &ScopeStack) -> Option<Ty> {
        match self.builtin_name(n)? {
            "json_object" | "json_array" | "json_group_array" | "json_group_object" | "json" => self.shape(n, scope),
            _ => None,
        }
    }

    /// The JSON `json()` reads in its argument, and whether it is never NULL: what a constructor
    /// builds, or a document whose text the argument is (a choice of them, a scalar subquery's, a
    /// subquery's column), which it marks as JSON again whether or not the value kept SQLite's subtype
    /// ([`Analyzer::carry`]). None for one of too many values ([`MAX_VALUES`]), or where it is a document
    /// a recursive WITH query reads of itself, which each row could nest once more, so that no one type
    /// is every row's. Worked out once, as
    /// [`Analyzer::shape`] is: a chain of them reads each for its type and its nullability.
    fn parsed(&self, n: &Node, scope: &ScopeStack) -> Option<Fact> {
        let key = n as *const Node as usize;
        if let Some(found) = self.parsed.borrow().get(&key) {
            return found.clone();
        }
        let fact = match self.shape(n, scope) {
            Some(ty) => Some(Fact { ty, non_null: self.built_non_null(n, scope) }),
            None => {
                let around = self.own_document.replace(false);
                let fact = self.type_of(n, scope);
                let own = self.own_document.replace(around);
                Some(fact).filter(|f| !own && is_built(&f.ty) && !matches!(f.ty, Ty::Json { .. }) && values_within(&f.ty) <= MAX_VALUES)
            }
        };
        self.parsed.borrow_mut().insert(key, fact.clone());
        fact
    }

    /// The built-in a call resolves to: none where the host registers a scalar function of that
    /// name and argument count, which SQLite prefers.
    fn builtin_name<'n>(&self, n: &'n Node) -> Option<&'n str> {
        let name = n.name.as_deref().filter(|_| n.op == "function")?;
        (n.agg || n.window || self.extras.function(name, n.args.len()).is_none()).then_some(name)
    }

    /// The JSON a constructor builds, `json_*` or `jsonb_*`, each value as SQLite writes it
    /// there ([`Analyzer::json_fact`]); `json()` and `jsonb()` of one build the same. Each node's
    /// shape is worked out once: a constructor's nullability and its parent's shape both read it.
    fn shape(&self, n: &Node, scope: &ScopeStack) -> Option<Ty> {
        let key = n as *const Node as usize;
        if let Some(found) = self.shapes.borrow().get(&key) {
            return found.clone();
        }
        let shape = self.aggregated(n, scope, || self.shape_here(n, scope));
        self.shapes.borrow_mut().insert(key, shape.clone());
        shape
    }

    fn shape_here(&self, n: &Node, scope: &ScopeStack) -> Option<Ty> {
        let name = self.builtin_name(n)?;
        let aggregate = n.agg || n.window;
        // What a JSON function reads an argument as, and whether it may be a null there.
        let value = |x: &Node| {
            let f = self.json_fact(x, scope);
            // Or JSON's null, which two objects the statement builds are compared by ([`widen`]).
            let nullable = !f.non_null || (matches!(f.ty, Ty::Json { .. } | Ty::Unknown) && reylo_engine_core::shape::may_be_json_null(&content(&f.ty)));
            // A result column's values, which the WHERE of the select it stands in leaves out some of.
            let around = self.tested.replace(true);
            let values = self.values(x, scope);
            self.tested.set(around);
            match values {
                Some(values) => {
                    let nullable = nullable || values.is_empty();
                    (Ty::Constant { of: Box::new(f.ty), values }, nullable)
                }
                None => (f.ty, nullable),
            }
        };
        match name {
            "json_object" | "jsonb_object" if !aggregate => {
                // An odd count of arguments is an error, and so is a key that is no text.
                if n.args.len() % 2 != 0 {
                    return Some(Ty::Json { schema: None });
                }
                let mut fields: Vec<TyField> = Vec::new();
                let mut dynamic = false;
                for pair in n.args.chunks(2) {
                    let (ty, nullable) = value(&pair[1]);
                    match literal_text(&pair[0]) {
                        // A key written twice is in the text twice, which the result's naming
                        // rules refuse ([`crate::analysis::repeated_field`]).
                        Some(key) => fields.push(TyField { name: key.to_string(), ty, nullable }),
                        None => {
                            dynamic = true;
                            fields.push(TyField { name: String::new(), ty, nullable });
                        }
                    }
                }
                // A key the statement computes: an object of any keys, each value one of these.
                if dynamic {
                    return Some(Ty::Record { values: fields.into_iter().map(|f| (f.ty, f.nullable)).collect() });
                }
                Some(Ty::Object { fields })
            }
            // A JSON array of exactly these values, in this order: a tuple.
            "json_array" | "jsonb_array" if !aggregate => Some(Ty::Tuple { items: n.args.iter().map(value).collect() }),
            // `[]` over no rows, never NULL; a FILTER and a window frame alike.
            "json_group_array" | "jsonb_group_array" if aggregate && n.args.len() == 1 => {
                let (ty, nullable) = value(&n.args[0]);
                Some(Ty::List { of: Box::new(ty), nullable_items: nullable })
            }
            // `{}` over no rows; a key aggregated twice is in the text twice.
            "json_group_object" | "jsonb_group_object" if aggregate && n.args.len() == 2 => {
                let (ty, nullable) = value(&n.args[1]);
                Some(Ty::Record { values: vec![(ty, nullable)] })
            }
            "json" | "jsonb" if !aggregate && n.args.len() == 1 => self.parsed(&n.args[0], scope).map(|f| f.ty),
            _ => None,
        }
    }

    /// A value as a JSON function reads it: its type inside the document, whether it is never
    /// NULL, and whether it carries the JSON subtype. A value that does not carries the type it
    /// has anywhere ([`in_json`]); one that does nests as the JSON it is, one of the documents
    /// its ways build ([`choice`]); a value the engine cannot follow is any JSON, and so is one
    /// that may be read from an index on it ([`Node::indexed`]), as the text the index stored.
    fn json_fact(&self, n: &Node, scope: &ScopeStack) -> JsonFact {
        match self.json_fact_here(n, scope) {
            f if n.indexed && f.carry != Carry::No => JsonFact { ty: Ty::Unknown, non_null: f.non_null, carry: Carry::Maybe },
            f => f,
        }
    }

    fn json_fact_here(&self, n: &Node, scope: &ScopeStack) -> JsonFact {
        let plain = || {
            let f = self.type_of(n, scope);
            let named = |name: &str| Ty::Scalar { name: name.into() };
            let ty = if self.truth(n, scope, false) { named(TRUTH) } else if self.truth(n, scope, true) { named("bool") } else { in_json(&f.ty) };
            let ty = match self.declares(n, scope) {
                Some(declared) if !matches!(ty, Ty::Unknown) => Ty::Read { of: Box::new(ty), declared, exact: self.exact(n, scope) },
                _ => ty,
            };
            JsonFact { ty, non_null: f.non_null, carry: Carry::No }
        };
        let any = JsonFact { ty: Ty::Unknown, non_null: false, carry: Carry::Maybe };
        // A writer inside a value of any JSON is still refused for the blob it writes: typing the
        // value reaches each writer it holds ([`Analyzer::refuse_unwritten`]).
        if self.checked.borrow_mut().insert(n as *const Node as usize) {
            match n.op.as_str() {
                "function" => self.aggregated(n, scope, || self.refuse_unwritten(n, scope)),
                "select" | "column" | "cast" => {
                    let _ = self.type_of(n, scope);
                }
                _ => {}
            }
        }
        match n.op.as_str() {
            "function" => {
                // A function the host registers may set the subtype on what it returns.
                let Some(name) = self.builtin_name(n) else { return any };
                // A window call's value dropped the subtype on 3.53.4 where the statement has a
                // second window (`json_object('w', json_group_array(x) over ())`).
                if n.over && is_json_result(name) {
                    return any;
                }
                // So did an aggregate's value beside a window call ([`Level::windowed`]).
                if self.windowed_aggregate(n) && self.carry(n, scope) != Carry::No {
                    return any;
                }
                if let Some(ty) = self.shape(n, scope) {
                    let non_null = self.built_non_null(n, scope);
                    return JsonFact { ty, non_null, carry: Carry::Yes };
                }
                let first = n.args.first().into_iter();
                let non_null = || self.type_of(n, scope).non_null;
                match name {
                    "coalesce" | "ifnull" => self.json_arms(whole(n.args.iter()), true, scope).map(|f| JsonFact { non_null: f.non_null, ..f }).unwrap_or_else(plain),
                    "nullif" => self.json_arms(whole(first), false, scope).map(|f| JsonFact { non_null: false, ..f }).unwrap_or_else(plain),
                    "likely" | "unlikely" | "likelihood" => self.json_arms(whole(first), false, scope).unwrap_or_else(plain),
                    "iif" | "if" => {
                        self.json_arms(branches(n), false, scope).map(|f| JsonFact { non_null: non_null(), ..f }).unwrap_or_else(plain)
                    }
                    // The aggregate hands back one of its values.
                    "min" | "max" if n.args.len() == 1 && !n.window => self.aggregated(n, scope, || self.json_arms(whole(first), false, scope)).map(|f| JsonFact { non_null: non_null(), ..f }).unwrap_or_else(plain),
                    _ if is_json_result(name) => JsonFact { ty: Ty::Json { schema: None }, non_null: non_null(), carry: Carry::Yes },
                    // `max(a, b)` and `lag(x)` hand back one of their arguments: `max` kept the
                    // subtype on 3.53.4 and `lag` dropped it.
                    _ if PASSING.contains(&name) => {
                        if n.args.iter().all(|a| self.carry(a, scope) == Carry::No) { plain() } else { any }
                    }
                    _ if PLAIN.contains(&name) => plain(),
                    _ => any,
                }
            }
            // A scalar subquery's JSON may have lost the subtype ([`Analyzer::carry`]): wrapped in
            // `json()`, it nests as the JSON it is on every SQLite.
            "select" => if self.carry(n, scope) == Carry::No { plain() } else { any },
            "collate" | "pos" => n.left.as_deref().map_or(any, |l| self.json_fact(l, scope)),
            "case" => match self.json_arms(branches(n), false, scope) {
                Some(f) => JsonFact { non_null: self.type_of(n, scope).non_null, ..f },
                None => plain(),
            },
            // `cast(json_array(1) as text)` kept the subtype on 3.53.4 ([`Analyzer::carry`]).
            "cast" | "column" => if self.carry(n, scope) == Carry::No { plain() } else { any },
            _ => plain(),
        }
    }

    /// A value that is one of `arms`, NULL arms aside: `None` where none carries the subtype, so
    /// the value is the plain one its type says. `coalesce`: an arm after one that is never NULL
    /// is never reached.
    fn json_arms(&self, arms: Vec<Branch>, coalesce: bool, scope: &ScopeStack) -> Option<JsonFact> {
        let mut facts: Vec<JsonFact> = Vec::new();
        for (arm, whens) in arms.into_iter().filter_map(|(arm, whens)| Some((arm.filter(|a| a.op != "null")?, whens))) {
            let f = self.branch(&whens, scope, || self.json_fact(arm, scope));
            let last = coalesce && f.non_null;
            facts.push(f);
            if last {
                break;
            }
        }
        if facts.iter().all(|f| f.carry == Carry::No) {
            return None;
        }
        let non_null = facts.iter().any(|f| f.non_null);
        if !facts.iter().all(|f| f.carry == Carry::Yes) {
            return Some(JsonFact { ty: Ty::Unknown, non_null, carry: Carry::Maybe });
        }
        let types: Vec<&Ty> = facts.iter().map(|f| &f.ty).collect();
        let ty = if types.iter().all(|t| *t == types[0]) { types[0].clone() } else { widened(&types).or_else(|| choice(&types)).unwrap_or(Ty::Unknown) };
        Some(JsonFact { ty, non_null, carry: Carry::Yes })
    }

    /// Whether a value carries SQLite's JSON subtype ([`Carry`]): not for certain where SQLite may
    /// read it from an index on it ([`Node::indexed`]), which keeps none.
    fn carry(&self, n: &Node, scope: &ScopeStack) -> Carry {
        match self.carry_here(n, scope) {
            Carry::Yes if n.indexed => Carry::Maybe,
            carry => carry,
        }
    }

    fn carry_here(&self, n: &Node, scope: &ScopeStack) -> Carry {
        match n.op.as_str() {
            "function" => {
                let Some(name) = self.builtin_name(n) else { return Carry::Maybe };
                let carry = match name {
                    "coalesce" | "ifnull" => self.carries(n.args.iter(), scope),
                    "nullif" | "likely" | "unlikely" | "likelihood" => self.carries(n.args.first().into_iter(), scope),
                    "iif" | "if" => self.carries(iif_values(n.args.len()).into_iter().filter_map(|i| n.args.get(i)), scope),
                    "min" | "max" if n.args.len() == 1 && !n.window => self.carries(n.args.iter(), scope),
                    _ if is_json_result(name) => if n.over { Carry::Maybe } else { Carry::Yes },
                    _ if PASSING.contains(&name) => {
                        if self.carries(n.args.iter(), scope) == Carry::No { Carry::No } else { Carry::Maybe }
                    }
                    _ if PLAIN.contains(&name) => Carry::No,
                    _ => Carry::Maybe,
                };
                if carry != Carry::No && self.windowed_aggregate(n) { Carry::Maybe } else { carry }
            }
            // A scalar subquery kept the subtype on 3.53.4 and drops it on 3.54.1 (the SQLite of
            // Node 26.11's `node:sqlite`): `json_object('n', (select json_object('a', 1)))` is
            // `{"n":{"a":1}}` on one and `{"n":"{\"a\":1}"}` on the other, so a JSON value from one may
            // be either.
            "select" => {
                let Some(sub) = n.select.as_deref() else { return Carry::No };
                match self.select_carry(sub, 0, scope) {
                    Carry::No => Carry::No,
                    _ => Carry::Maybe,
                }
            }
            "collate" | "pos" => n.left.as_deref().map_or(Carry::No, |l| self.carry(l, scope)),
            // A cast to TEXT leaves a text as it is, subtype and all; any other makes the value a
            // number or a blob, which carries none: `cast(json_array(1) as integer)` is 0.
            "cast" if n.affinity.as_deref() != Some("text") => Carry::No,
            "cast" => match n.left.as_deref().map_or(Carry::No, |l| self.carry(l, scope)) {
                Carry::No => Carry::No,
                _ => Carry::Maybe,
            },
            "case" => {
                let results = n.list.chunks(2).filter_map(|pair| if pair.len() == 2 { Some(&pair[1]) } else { None });
                let otherwise = if n.list.len() % 2 == 1 { n.list.last() } else { None };
                self.carries(results.chain(otherwise), scope)
            }
            // A column of a subquery, a view or a WITH query dropped the subtype on 3.53.4
            // (`json_object('a', x) from (select json_array(1) as x)` is `{"a":"[1]"}`), which
            // a SQLite that flattens the subquery may keep. A column an earlier release reads from
            // the columns of `merged_from` carries what any of them does.
            "column" => {
                let carries: Vec<Carry> = std::iter::once(n).chain(&n.merged_from).map(|m| self.column_carry(m, scope)).collect();
                combine(&carries)
            }
            _ => Carry::No,
        }
    }

    /// Whether column `i` of a select carries the subtype, in every arm and row of a compound.
    fn select_carry(&self, sel: &Sel, i: usize, scope: &ScopeStack) -> Carry {
        let mut carries = Vec::new();
        let mut s = Some(sel);
        while let Some(arm) = s {
            self.within(arm, scope, |inner| {
                for e in std::iter::once(arm.columns.get(i).map(|c| &c.expr)).chain(arm.rows.iter().map(|row| row.get(i))).flatten() {
                    carries.push(self.carry(e, inner));
                }
            });
            s = arm.prior.as_deref();
        }
        combine(&carries)
    }

    /// Whether a column reference's value carries the subtype, as its own column has it.
    fn column_carry(&self, n: &Node, scope: &ScopeStack) -> Carry {
        for froms in scope.iter().rev() {
            if let Some(f) = froms.iter().find(|f| f.cursor == n.cursor) {
                if let Some(sub) = f.subquery.as_deref() {
                    return if self.select_carry(sub, n.index.max(0) as usize, scope) == Carry::No { Carry::No } else { Carry::Maybe };
                }
                // `json_each`'s and `json_tree`'s `value` is an element of the document, which
                // may carry the subtype where it is an object or an array: `json_object('k',
                // value) from json_each('[{"a":1}]')` is `{"k":{"a":1}}`. So it is where the
                // document is given through the hidden `json` column, `from json_each where
                // json = …`, which reads the same table without a call.
                if (f.tab_func || f.virtual_) && matches!(f.table.as_deref(), Some("json_each" | "json_tree")) && n.column.as_deref().is_some_and(|c| c.eq_ignore_ascii_case("value")) {
                    return Carry::Maybe;
                }
                break;
            }
        }
        // A VIRTUAL generated column is computed where it is read, its expression's
        // subtype and all; a STORED one is read back from the row, as any column is.
        if n.subtype { Carry::Maybe } else { Carry::No }
    }

    /// Whether one of `arms` is the value, NULL arms aside, carries the subtype.
    fn carries<'n>(&self, arms: impl Iterator<Item = &'n Node>, scope: &ScopeStack) -> Carry {
        let carries: Vec<Carry> = arms.filter(|a| a.op != "null").map(|a| self.carry(a, scope)).collect();
        combine(&carries)
    }

    /// `f` inside the arguments of `n` where it is an aggregate call: they are read from the rows
    /// it aggregates ([`Level`]), where a window call's are read from the statement's own rows.
    /// An aggregate with a FILTER, a window call's as well, reads its arguments only in the rows
    /// the FILTER keeps, in the same evaluation of each row: there a strict test of the FILTER
    /// narrows what a WHERE's would ([`level_of`], [`Analyzer::tested`]), of whichever query's
    /// items, and nowhere else, not in the call's siblings nor in a subquery among its arguments.
    fn aggregated<T>(&self, n: &Node, scope: &ScopeStack, f: impl FnOnce() -> T) -> T {
        let aggregate = n.op == "function" && n.agg && !n.over;
        // A window call's FILTER tests the row the window reads, where an aggregate among its
        // arguments reads its group's rows, which the FILTER never tested: `json(json_group_array(v))`
        // inside `json_group_array(…) filter (where v is not null) over ()` holds the group's NULLs.
        let filter = n.filter_where.as_deref().filter(|_| aggregate || !n.args.iter().any(holds_aggregate));
        if !aggregate && !n.over && filter.is_none() {
            return f();
        }
        let owned = n.owner.filter(|_| aggregate).and_then(|id| self.groups.get(&id)).map(|g| g.cursors.clone());
        let (mut narrowed, mut reduced, mut tested) = (Vec::new(), Vec::new(), Vec::new());
        for x in filter.map(|t| strict_all(t, self.extras)).unwrap_or_default() {
            if x.op == "column" {
                reduced.push(x.cursor);
                narrowed.extend(x.column.clone().filter(|_| self.stable(x, scope)).map(|c| (x.cursor, c)));
            } else if cursors(x).is_some_and(|read| !read.is_empty()) && self.stable(x, scope) {
                tested.extend(written(x));
            }
        }
        let outer = self.level.borrow().clone();
        {
            let mut level = self.level.borrow_mut();
            // It reads other rows than the one a CASE around it tested: a bare column beside an aggregate is
            // one row's of the group.
            level.taken = Taken::default();
            level.aggregating += u32::from(aggregate);
            level.owned.extend(owned.into_iter().flatten());
            level.narrowed.extend(narrowed);
            level.reduced.extend(reduced);
            level.tested.extend(tested);
        }
        let out = f();
        self.level.replace(outer);
        out
    }

    /// Whether a CASE or an `iif` with no ELSE always takes a branch: its tests name every value a CHECK
    /// lists for a column that is never NULL.
    fn exhausted(&self, n: &Node, scope: &ScopeStack) -> bool {
        let Some((None, whens)) = branches(n).pop() else { return false };
        let columns = whens.iter().flat_map(|when| match when.base {
            Some(base) => vec![Some(base)],
            None => vec![when.test.left.as_deref(), when.test.right.as_deref()],
        });
        columns.flatten().filter(|x| x.op == "column").any(|column| {
            let read = |x: &Node| (x.op == "column" && x.cursor == column.cursor && x.index == column.index).then(|| place(column));
            let around = self.tested.replace(false);
            let values = self.stable_column(column, scope).then(|| self.column_values(column, scope)).flatten();
            self.tested.set(around);
            values.is_some_and(|values| excluded(&place(column), &values, &whens.iter().map(|when| when.condition(&read)).collect::<Vec<_>>())) && self.type_of(column, scope).non_null
        })
    }

    /// `f` in a branch of a CASE or an `iif` that `whens` say which rows take, `scope` ending in the FROM
    /// items of the arm it stands in.
    fn branch<T>(&self, whens: &[When], scope: &ScopeStack, f: impl FnOnce() -> T) -> T {
        if whens.is_empty() || self.level.borrow().taken.tests.len() + whens.len() > MAX_WHENS {
            return f();
        }
        let mut taken = self.level.borrow().taken.clone();
        for when in whens {
            for x in when.strict(self.extras) {
                if x.op == "column" {
                    taken.reduced.insert(x.cursor);
                    // The row a RETURNING reads holds each value in a register of its own.
                    taken.narrowed.extend(x.column.clone().filter(|_| x.register || self.stable(x, scope)).map(|c| (x.cursor, c)));
                } else if cursors(x).is_some_and(|read| !read.is_empty()) && self.stable(x, scope) {
                    taken.tested.extend(written(x));
                }
            }
            taken.tests.push(when.condition(&|n| (n.op == "column").then(|| place(n))));
        }
        if let Some(from) = scope.last() {
            let terms: Vec<&Node> = self.wheres().get(&from.as_ptr()).into_iter().flat_map(|tests| conjuncts(Some(tests))).filter(|t| !t.outer_on).collect();
            taken.narrowed.extend(checked_items(from, &terms, whens, &self.tree.tables, self.extras));
        }
        let outer = std::mem::replace(&mut self.level.borrow_mut().taken, taken);
        let out = f();
        self.level.borrow_mut().taken = outer;
        out
    }

    /// Whether `n` is an aggregate call, a FILTER's included, in a query with a window call
    /// ([`Level::windowed`]): its value reaches the expression around it through a subquery's
    /// column. (SQLite refuses an aggregate of a query with a window call inside a subquery.)
    fn windowed_aggregate(&self, n: &Node) -> bool {
        n.op == "function" && n.agg && !n.over && self.level.borrow().windowed
    }

    /// A select arm's level, read from where the analysis stands, `scope` ending in its own FROM
    /// items: what the arm proves of them, and the cursors of the arms around it that are NULL
    /// where it reads them.
    fn level_within(&self, sel: &Sel, scope: &ScopeStack) -> Level {
        let mut level = level_of(sel, &self.tree.tables, self.extras, &|x| self.stable(x, scope));
        level.tested = self.tested(sel, scope);
        level.reduced.extend(self.paired(sel));
        level.around = self.around(&scope[..scope.len() - 1]).into_iter().collect();
        level
    }

    /// The cursors of `scope`'s items that are NULL where a subquery entered from where the analysis
    /// stands reads them: this arm's own, outside its aggregates, and those of the arms around it
    /// that are so already ([`Level::around`]).
    fn around(&self, scope: &[&[From]]) -> Vec<i64> {
        let level = self.level.borrow();
        let null = |c: &i64| level.around.contains(c) || (level.aggregating == 0 && level.lone.contains(c));
        scope.iter().flat_map(|froms| froms.iter()).map(|f| f.cursor).filter(null).collect()
    }

    /// The expressions other than columns a strict WHERE test of an arm is strict in, as written
    /// ([`written`]), that read the arm's own FROM items, and nothing else, as [`level_of`] narrows
    /// columns: one that reads only constants is no value of a row the WHERE passed; and that are
    /// stable, one value wherever the row computes them ([`Self::stable`]), `scope` holding the
    /// arm's items. An arm around this one reads the expression in rows the WHERE never tested, as
    /// an aggregate's one row over none. An inner join's ON narrows nothing where a RIGHT or FULL
    /// JOIN null-extends after it.
    fn tested(&self, sel: &Sel, scope: &ScopeStack) -> HashSet<String> {
        let extended = sel.from.iter().any(|f| f.left_of_right);
        let own: HashSet<i64> = sel.from.iter().map(|f| f.cursor).collect();
        conjuncts(sel.where_.as_ref())
            .into_iter()
            .filter(|t| !t.outer_on && !(t.inner_on && extended))
            .flat_map(|t| strict_all(t, self.extras))
            .filter(|n| n.op != "column" && cursors(n).is_some_and(|read| !read.is_empty() && read.iter().all(|c| own.contains(c))) && self.stable(n, scope))
            .filter_map(written)
            .collect()
    }

    /// `f` over a select arm's own scope and level, as [`Analyzer::select_column`] reads its columns.
    fn within<T>(&self, sel: &Sel, scope: &ScopeStack, f: impl FnOnce(&ScopeStack) -> T) -> T {
        let mut inner = scope.clone();
        inner.push(&sel.from);
        let outer = self.level.replace(self.level_within(sel, &inner));
        let out = f(&inner);
        self.level.replace(outer);
        out
    }

    // ---- written values ----------------------------------------------------------------------

    /// Whether a BEFORE or INSTEAD OF trigger on the table fires on the write.
    fn triggered(&self, dml: &tree::Dml) -> bool {
        let events = match dml.kind.as_str() {
            "update" => TRIGGER_ROW_UPDATE,
            "delete" => TRIGGER_ROW_DELETE,
            _ if dml.upserts.iter().any(|u| u.do_update) => TRIGGER_ROW_INSERT | TRIGGER_ROW_UPDATE,
            _ => TRIGGER_ROW_INSERT,
        };
        self.skipping.get(&dml.table.to_ascii_lowercase()).is_some_and(|mask| mask & events != 0)
    }

    /// The target's columns (lowercase) that hold a non-null value in every row a write with a
    /// RETURNING returns: each value of every row an INSERT writes to the column, its VALUES or its
    /// SELECT's column, and each value every DO UPDATE of an upsert assigns it (a DO NOTHING returns no
    /// row), or each value an UPDATE's SET assigns it, all of them non-null. A column an UPDATE leaves out keeps what the row held, which its WHERE read, as
    /// a DELETE's did ([`Analyzer::kept_non_null`]). One an INSERT leaves out takes its default,
    /// and `excluded.<column>` proves nothing here. Nothing at all where a BEFORE or INSTEAD OF
    /// trigger on the table fires on the write: SQLite leaves undefined what a BEFORE UPDATE
    /// trigger's change to the row being updated does to the update.
    fn written_non_null(&self) -> HashSet<String> {
        let t = self.tree;
        let (Some(dml), Some(_)) = (&t.dml, &t.returning) else { return HashSet::new() };
        if self.triggered(dml) {
            return HashSet::new();
        }
        let scope: ScopeStack = Vec::new();
        let non_null = |known: HashMap<String, bool>| -> HashSet<String> { known.into_iter().filter(|(_, n)| *n).map(|(c, _)| c).collect() };
        let assigned = |items: &[tree::SetItem]| -> HashSet<String> {
            let mut known: HashMap<String, bool> = HashMap::new();
            for item in items {
                let Some(column) = &item.column else { continue };
                *known.entry(column.to_ascii_lowercase()).or_insert(true) &= self.type_of(&item.expr, &scope).non_null;
            }
            non_null(known)
        };
        match dml.kind.as_str() {
            "update" => {
                let mut written = assigned(&dml.set);
                let set: Option<HashSet<String>> = dml.set.iter().map(|item| item.column.as_ref().map(|c| c.to_ascii_lowercase())).collect();
                if let Some(set) = set {
                    written.extend(self.kept_non_null(dml).difference(&set).cloned());
                }
                written
            }
            "delete" => self.kept_non_null(dml),
            "insert" | "upsert" => {
                let mut known: HashMap<String, bool> = HashMap::new();
                for (i, column) in dml.columns.iter().enumerate() {
                    let Some(column) = column else { continue };
                    let fact = match (&dml.values, &t.statement) {
                        (Some(values), _) => values.get(i).map(|v| self.type_of(v, &scope)),
                        (None, Some(sel)) => Some(self.select_column(sel, i, &scope)),
                        (None, None) => None,
                    };
                    *known.entry(column.to_ascii_lowercase()).or_insert(true) &= fact.is_some_and(|f| f.non_null);
                }
                let mut written = non_null(known);
                for upsert in dml.upserts.iter().filter(|u| u.do_update) {
                    let updated = assigned(&upsert.set);
                    written.retain(|c| updated.contains(c));
                }
                written
            }
            _ => HashSet::new(),
        }
    }

    /// The target's columns (lowercase) that hold a value in every row an UPDATE or a DELETE keeps to
    /// write, as a SELECT of the same WHERE proves it of what it returns ([`level_of`]). Only of a write
    /// of one row at most: SQLite finds every row first and reads each again as it writes it, after what
    /// the row before it set off, an AFTER trigger or a foreign key's `on delete set null`, which may
    /// have put a NULL there.
    fn kept_non_null(&self, dml: &tree::Dml) -> HashSet<String> {
        if self.cardinality().0 == Cardinality::Many {
            return HashSet::new();
        }
        let columns: Vec<String> = match &self.tree.update_from {
            // The target is the first item an UPDATE ... FROM joins.
            Some(sel) => {
                let scope: ScopeStack = vec![&sel.from];
                let target = sel.from.first().map(|f| f.cursor);
                level_of(sel, &self.tree.tables, self.extras, &|x| self.stable(x, &scope)).narrowed.into_iter().filter(|(cursor, _)| Some(*cursor) == target).map(|(_, c)| c).collect()
            }
            None => {
                let terms = conjuncts(dml.where_.as_ref());
                let tested = terms.iter().flat_map(|t| strict_all(t, self.extras)).filter(|x| x.op == "column").filter_map(|x| x.column.clone());
                let held = self.tree.tables.get(&dml.table).map(|info| checked(&terms, &[], info, self.extras, &|_| true, false));
                tested.chain(held.into_iter().flatten()).collect()
            }
        };
        columns.into_iter().map(|c| c.to_ascii_lowercase()).collect()
    }

    /// The parameters that are, bare, with no cast, the whole value written to a column that may
    /// hold NULL, and to no column that refuses it: the caller may pass NULL for each
    /// ([`Analyzer::params`]), so the value written may be NULL.
    fn bare_nullable(&self) -> HashSet<String> {
        let t = self.tree;
        let Some(dml) = &t.dml else { return HashSet::new() };
        let mut fills: HashMap<String, bool> = HashMap::new();
        let mut fill = |v: &Node, column: Option<&str>| {
            let (Some(name), Some(column)) = (v.name.as_ref().filter(|_| v.op == "variable"), column) else { return };
            let Some(target) = self.table_column(&dml.table, column) else { return };
            let refuses = target.non_null || self.checked_not_null(&dml.table, column);
            *fills.entry(name.clone()).or_insert(true) &= !refuses;
        };
        if let (Some(sel), "insert" | "upsert") = (&t.statement, dml.kind.as_str()) {
            if sel.prior.is_none() {
                for (i, v) in sel.columns.iter().map(|c| &c.expr).enumerate().chain(sel.rows.iter().flat_map(|row| row.iter().enumerate())) {
                    fill(v, dml.columns.get(i).and_then(|c| c.as_deref()));
                }
            }
        }
        for (i, v) in dml.values.iter().flatten().enumerate() {
            fill(v, dml.columns.get(i).and_then(|c| c.as_deref()));
        }
        for item in dml.set.iter().chain(dml.upserts.iter().flat_map(|u| u.set.iter())) {
            fill(&item.expr, item.column.as_deref());
        }
        fills.into_iter().filter(|(_, nullable)| *nullable).map(|(name, _)| name).collect()
    }

    // ---- parameters --------------------------------------------------------------------------

    /// Every parameter, typed by the context SQLite placed it in; the first typed context wins.
    /// Beside them, each parameter cast to `nullable(…)` that is written whole to a column refusing
    /// NULL, as `(?n, table, column)`, and each parameter's type as it is bound, by its `?n`.
    fn params(&self, lexed: &Lexed) -> (Vec<Param>, Vec<(String, String, String)>, HashMap<String, Ty>) {
        let mut found: Vec<Place> = Vec::new();
        let t = self.tree;
        let checked = |c: Option<&str>| t.dml.as_ref().zip(c).is_some_and(|(dml, c)| self.checked_not_null(&dml.table, c));
        // A parameter that is, bare, with no cast, the whole value written to a column may be null
        // where that column may hold NULL, and no column that refuses NULL it also fills forbids
        // it. A cast one, `CAST(? AS type)` or the `json(?)` a `::json` compiles to, is its cast's
        // type, never the column's.
        let mut fills: HashMap<String, bool> = HashMap::new();
        let mut refused: Vec<(String, String, String)> = Vec::new();
        // The values the CHECKs keep a bare parameter to, by each column it fills: a column with no
        // list limits none, nor does one whose row OR IGNORE or a trigger may skip over the value.
        let listing = t.dml.as_ref().filter(|dml| dml.on_error != "ignore" && !self.triggered(dml));
        let mut kept: HashMap<String, Vec<Literal>> = HashMap::new();
        // The column each bare parameter is written to.
        let mut stored: HashMap<String, String> = HashMap::new();
        let mut fill = |v: &Node, target: &Option<Fact>, column: Option<&str>| {
            let Some(target) = target else { return };
            let refuses = target.non_null || checked(column);
            let bare = v.op == "variable";
            let Some(name) = (if bare { v.name.as_ref() } else { cast_variable(v, self.extras) }) else { return };
            if bare {
                *fills.entry(name.clone()).or_insert(true) &= !refuses;
                if let Some((dml, column)) = t.dml.as_ref().zip(column) {
                    stored.entry(name.clone()).or_insert_with(|| format!("{}.{column}", dml.table));
                }
                let written = t.dml.as_ref().zip(column).and_then(|(dml, c)| self.column_info(&dml.table, c));
                if let Some(id) = written.and_then(|c| identity(Some(c.affinity.as_str()), c.key.as_ref())) {
                    self.beside.borrow_mut().insert(v as *const Node as usize, Beside { identity: Some(id), values: None });
                }
                // A list of whole numbers leaves the parameter a number, as a flag's `Number(on)` is.
                if let Some(list) = listing.zip(column).and_then(|(dml, column)| self.listed(&dml.table, column)).filter(|list| list.iter().all(|v| matches!(v, Literal::Text(_)))) {
                    kept.entry(name.clone()).and_modify(|known| known.retain(|v| list.contains(v))).or_insert(list);
                }
            }
            if let (true, true, Some(column), Some(dml)) = (refuses, self.nullable_params.contains(name), column, t.dml.as_ref()) {
                refused.push((name.clone(), dml.table.clone(), column.to_string()));
            }
        };
        if let Some(sel) = &t.statement {
            let targets: Vec<Option<Fact>> = match &t.dml {
                // The SELECT or the VALUES rows that feed an INSERT: their columns type from the
                // target columns.
                Some(dml) if dml.kind == "insert" => dml.columns.iter().map(|c| c.as_deref().and_then(|c| self.table_column(&dml.table, c))).collect(),
                _ => Vec::new(),
            };
            // Every row of a VALUES list writes its values whole, as the one-row form below does,
            // and so does the one SELECT that feeds an INSERT; a compound's columns are any arm's.
            if sel.prior.is_none() {
                for (i, v) in sel.columns.iter().map(|c| &c.expr).enumerate().chain(sel.rows.iter().flat_map(|row| row.iter().enumerate())) {
                    if let Some(target) = targets.get(i) {
                        fill(v, target, t.dml.as_ref().and_then(|d| d.columns.get(i)).and_then(|c| c.as_deref()));
                    }
                }
            }
            self.walk_select(sel, &Vec::new(), &targets, &mut found);
        }
        if let Some(dml) = &t.dml {
            let scope: ScopeStack = Vec::new();
            if let Some(values) = &dml.values {
                for (i, v) in values.iter().enumerate() {
                    let target = dml.columns.get(i).and_then(|c| c.as_deref()).and_then(|c| self.table_column(&dml.table, c));
                    fill(v, &target, dml.columns.get(i).and_then(|c| c.as_deref()));
                    self.walk(v, Ctx::Typed(target), &scope, &mut found);
                }
            }
            // An UPDATE ... FROM resolves its SET values and its WHERE only on the SELECT SQLite
            // builds for it, of the target and the FROM's items (`updateFromSelect`), so they are
            // typed there. Its last columns are the SET values, in order, each typed as its column;
            // a virtual table's lists every column in its place instead (`updateVirtualTable`), so
            // its SET values are typed as written, and only its WHERE there.
            let from = t.update_from.as_ref();
            let in_order = from.filter(|sel| !sel.from.first().is_some_and(|f| f.virtual_) && sel.columns.len() >= dml.set.len());
            for item in dml.set.iter().chain(dml.upserts.iter().flat_map(|u| u.set.iter())) {
                let target = item.column.as_deref().and_then(|c| self.table_column(&dml.table, c));
                fill(&item.expr, &target, item.column.as_deref());
                if in_order.is_none() {
                    self.walk(&item.expr, Ctx::Typed(target), &scope, &mut found);
                }
            }
            if let Some(sel) = in_order {
                let keys = sel.columns.len() - dml.set.len();
                // The walk reads the SET values where SQLite resolves them, in that SELECT.
                let mut beside = self.beside.borrow_mut();
                for (item, copy) in dml.set.iter().zip(&sel.columns[keys..]) {
                    if let Some(column) = beside.remove(&(&item.expr as *const Node as usize)) {
                        beside.insert(&copy.expr as *const Node as usize, column);
                    }
                }
                drop(beside);
                let targets: Vec<Option<Fact>> = std::iter::repeat_n(None, keys).chain(dml.set.iter().map(|item| item.column.as_deref().and_then(|c| self.table_column(&dml.table, c)))).collect();
                self.walk_select(sel, &scope, &targets, &mut found);
            } else if let Some(sel) = from {
                self.walk_select(sel, &scope, &[], &mut found);
            } else if let Some(w) = &dml.where_ {
                self.walk(w, Ctx::Bool, &scope, &mut found);
            }
            for w in dml.upserts.iter().filter_map(|u| u.where_.as_ref()) {
                self.walk(w, Ctx::Bool, &scope, &mut found);
            }
        }
        if let Some(returning) = &t.returning {
            for c in returning {
                self.walk(&c.expr, Ctx::None, &Vec::new(), &mut found);
            }
        }
        // The tree was prepared over the `?n` rewrite (see `analyze`): SQLite's `?k` is the lexer's
        // k-th parameter, whatever the author wrote.
        // One written more than once is of its first use's type, named only where its uses agree
        // ([`one_type`]); uses of two types are compared, and refused, in `uses.rs`.
        let mut typed: HashMap<&str, Vec<&Fact>> = HashMap::new();
        for (name, fact, _) in found.iter().filter(|(_, f, _)| !matches!(f.ty, Ty::Unknown)) {
            typed.entry(name.as_str()).or_default().push(fact);
        }
        let of_uses = |uses: &[&Fact]| {
            let types: Vec<Ty> = uses.iter().map(|f| f.ty.clone()).collect();
            let ty = one_type(&types).unwrap_or_else(|| types[1..].iter().fold(types[0].clone(), |ty, t| one_name(&ty, t).unwrap_or(ty)));
            Fact { ty, ..uses[0].clone() }
        };
        let mut bound = HashMap::new();
        // A parameter written once takes an identity where every place the walk finds it has that
        // one: SQLite copies a result column it names by its alias into the WHERE or the ORDER BY
        // (`select :p as v … where owner = v`), and drops a place it folds away. One written more
        // than once takes one where every use, typed on its own, takes the same (crate::uses):
        // in the statement as written, one use's copies can stand where another use was dropped.
        let mut written = HashMap::new();
        for p in &lexed.placeholders {
            *written.entry(p.name.as_str()).or_insert(0usize) += 1;
        }
        // The values of the listed column it is compared with are taken as the identity is.
        let mut places: HashMap<&str, Beside> = HashMap::new();
        for (name, _, beside) in &found {
            let agreed = places.entry(name.as_str()).or_insert_with(|| beside.clone());
            if agreed.identity != beside.identity {
                agreed.identity = None;
            }
            if !agreed.values.as_deref().zip(beside.values.as_deref()).is_some_and(|(a, b)| same_values(a, b)) {
                agreed.values = None;
            }
        }
        let params = lexed
            .params
            .iter()
            .enumerate()
            .map(|(k, name)| {
                let numbered = format!("?{}", k + 1);
                let fact = typed.get(numbered.as_str()).map_or_else(Fact::unknown, |uses| of_uses(uses));
                // As it is bound ([`bound_as`]), which is what its value is wherever the statement hands it back.
                let ty = bound_as(&fact.ty);
                bound.insert(numbered.clone(), ty.clone());
                let fact = Fact { ty, ..fact };
                let nullable = fills.get(&numbered).copied().unwrap_or(false) || self.nullable_params.contains(&numbered);
                let ty = match &fact.ty {
                    // Named by its column's declared type, a BOOLEAN's too: it takes what the column returns.
                    Ty::Declared { name, holds } => held_type(*holds).named(name),
                    ty if scalar_name(ty) == Some("int8") => int64().named("BIGINT"),
                    ty => descriptor(ty, None, false, false),
                };
                let Beside { identity, values: compared } = places.remove(numbered.as_str()).filter(|_| written.get(name.as_str()) == Some(&1)).unwrap_or_default();
                let ty = kept.get(&numbered).and_then(|values| narrow(&ty, values)).unwrap_or(ty);
                Param { nullable, identity, compared, stored: stored.remove(&numbered).filter(|_| matches!(ty.base().kind, Kind::String(_))).map(Into::into), ..Param::new(name.clone(), ty) }
            })
            .collect();
        (params, refused, bound)
    }

    /// Notes what the column a parameter is compared with gives it, the parameter bare or under the unary
    /// plus SQLite writes `id IN (:p)` as. Its identity, where they are compared as equal or not (`id = :p`,
    /// `:p = id`, `id != :p` and each parameter of `id IN (:p, :q)`; NOT IN is one of these under a NOT); and
    /// by those, IS and a CASE's WHEN, the strings its CHECKs list, where they are compared byte by byte. By
    /// order it gives neither: every string has a place before or after a listed one, as the `''` a first
    /// page starts after does.
    fn note_compared(&self, n: &Node, scope: &ScopeStack) {
        let param = |v: &Node| -> Option<*const Node> {
            let v = if v.op == "pos" { v.left.as_deref()? } else { v };
            (v.op == "variable").then_some(v as *const Node)
        };
        let note = |column: &Node, value: &Node, equal: bool| {
            let Some(node) = param(value) else { return };
            let beside = Beside { identity: column_identity(column).filter(|_| equal), values: self.stored_values(column, scope) };
            if beside != Beside::default() {
                self.beside.borrow_mut().insert(node as usize, beside);
            }
        };
        // A parameter compared with each of several values.
        let taken = |value: &Node, values: &dyn Fn() -> Option<Vec<Literal>>| {
            if let Some((node, values)) = param(value).and_then(|node| Some((node, values()?))) {
                self.beside.borrow_mut().insert(node as usize, Beside { identity: None, values: Some(values) });
            }
        };
        match (n.op.as_str(), n.left.as_deref(), n.right.as_deref()) {
            (op @ ("=" | "!=" | "is" | "is not"), Some(left), Some(right)) => {
                // Row values compare element by element.
                let rows = left.op == "vector" && right.op == "vector";
                let equal = !rows && matches!(op, "=" | "!=");
                let pairs = if rows { left.list.iter().zip(&right.list).collect() } else { vec![(left, right)] };
                for (left, right) in pairs {
                    note(left, right, equal);
                    note(right, left, equal);
                }
            }
            ("in", Some(left), _) if n.select.is_none() => {
                for value in &n.list {
                    note(left, value, true);
                }
                taken(left, &|| self.read_stored(&|| any_of(n.list.iter().map(|value| self.values(value, scope)))));
            }
            ("in", Some(left), _) => taken(left, &|| self.read_stored(&|| self.select_values(n.select.as_deref()?, 0, scope))),
            // `case status when :s then …`: `list` alternates WHEN and THEN, before an odd ELSE.
            ("case", Some(base), _) => {
                for arm in n.list.chunks_exact(2) {
                    note(base, &arm[0], false);
                }
            }
            _ => {}
        }
    }

    /// The strings the CHECKs of a table keep a column to, where an expression is always such a column's
    /// value, as each subquery, view and WITH query around it passes it on, or a constant that is one of them.
    fn stored_values(&self, n: &Node, scope: &ScopeStack) -> Option<Vec<Literal>> {
        self.read_stored(&|| self.values(n, scope))
    }

    /// The values `read` finds a table's CHECKs list, where they are strings and every value it finds.
    fn read_stored(&self, read: &dyn Fn() -> Option<Vec<Literal>>) -> Option<Vec<Literal>> {
        self.stored.set(true);
        let listed = read();
        self.stored.set(false);
        let listed = listed.filter(|listed| !listed.is_empty() && listed.iter().all(|v| matches!(v, Literal::Text(_))))?;
        let known: HashSet<&Literal> = listed.iter().collect();
        read()?.iter().all(|value| known.contains(value)).then_some(listed)
    }

    /// Per result column, its identity ([`identity`]) where it reads a column whole: a RETURNING
    /// column, or a column of a SELECT of one arm; `None` for any other.
    fn identities(&self) -> Vec<Option<String>> {
        let t = self.tree;
        let read: Vec<&Node> = match (&t.returning, &t.statement, &t.dml) {
            (Some(returning), _, _) => returning.iter().map(|c| &c.expr).collect(),
            (None, Some(sel), None) if sel.prior.is_none() => sel.columns.iter().map(|c| &c.expr).collect(),
            _ => Vec::new(),
        };
        read.into_iter().map(column_identity).collect()
    }

    /// Whether a node is a parameter still being typed ([`Analyzer::params`]): there it takes the type
    /// the values beside it give it, which it is then bound as. Once typed, it is the type it is bound
    /// as, and one nothing gave a type may be any value.
    fn typing(&self, e: &Node) -> bool {
        e.op == "variable" && e.name.as_ref().is_none_or(|name| !self.bound.borrow().contains_key(name))
    }

    /// Whether a CHECK of the table refuses NULL in the column (`check (col is not null)`, or a test of
    /// its storage class with no `is null` beside it). A view
    /// is no table here (its INSTEAD OF trigger says what a write takes), so a parameter written
    /// to one has no target column and takes no NULL.
    fn checked_not_null(&self, table: &str, column: &str) -> bool {
        let own = |n: &Node| n.column.clone().filter(|c| c.eq_ignore_ascii_case(column));
        let fails = |info: &Arc<TableInfo>| !held(&info.checks.iter().map(|c| condition(c, &own)).collect::<Vec<_>>(), &[], false).is_empty();
        self.column_info(table, column).is_some_and(|c| c.checked_not_null) || self.tree.tables.get(table).is_some_and(fails)
    }

    /// A column of a table the statement reads or writes, by its name in any case.
    fn column_info(&self, table: &str, column: &str) -> Option<&tree::ColumnInfo> {
        self.tree.tables.get(table)?.columns.iter().find(|c| c.name.eq_ignore_ascii_case(column))
    }

    fn table_column(&self, table: &str, column: &str) -> Option<Fact> {
        let info = self.tree.tables.get(table)?;
        let col = self.column_info(table, column)?;
        let ty = column_type(&col.declared, &col.affinity, info.strict);
        Some(Fact { ty: if col.generated { ty } else { self.with_class(ty, table, column) }, non_null: col.not_null || info.rowid_alias.as_deref().is_some_and(|a| a.eq_ignore_ascii_case(column)) })
    }

    fn walk_select(&self, sel: &Sel, scope: &ScopeStack, targets: &[Option<Fact>], found: &mut Vec<Place>) {
        // In a compound every arm's column i is one result column: a parameter in one arm takes
        // the type the other arms give it (`SELECT name FROM users UNION ALL SELECT :x`).
        let compound: Vec<Option<Fact>>;
        let targets = if targets.is_empty() && (sel.prior.is_some() || !sel.rows.is_empty()) {
            compound = (0..sel.columns.len())
                .map(|i| {
                    let ty = self.select_column(sel, i, scope).ty;
                    (!matches!(ty, Ty::Unknown)).then_some(Fact { ty, non_null: true })
                })
                .collect();
            compound.as_slice()
        } else {
            targets
        };
        for sel in sel.arms() {
            self.walk_arm(sel, scope, targets, found);
        }
    }

    fn walk_arm(&self, sel: &Sel, scope: &ScopeStack, targets: &[Option<Fact>], found: &mut Vec<Place>) {
        let mut inner = scope.clone();
        inner.push(&sel.from);
        for (i, e) in sel.columns.iter().map(|c| &c.expr).enumerate().chain(sel.rows.iter().flat_map(|row| row.iter().enumerate())) {
            self.walk(e, Ctx::Typed(targets.get(i).cloned().flatten()), &inner, found);
        }
        for f in &sel.from {
            if let Some(sub) = &f.subquery {
                self.walk_select(sub, &inner, &[], found);
            }
            if let Some(on) = &f.on {
                self.walk(on, Ctx::Bool, &inner, found);
            }
            // `json_each` and `json_tree` read JSON text and a path (`IN (SELECT value FROM json_each(:ids))`);
            // libSQL's `vector_top_k` an index's name, a vector, as its text, and a count, which it
            // refuses as a real or as text.
            let json = f.tab_func && matches!(f.table.as_deref(), Some("json_each" | "json_tree"));
            let top_k = f.tab_func && f.table.as_deref() == Some("vector_top_k");
            // sqlean's `generate_series(start, stop, step)`, integers all.
            let series = f.tab_func && matches!(f.table.as_deref(), Some("generate_series" | "stats_seq"));
            for (i, a) in f.args.iter().enumerate() {
                let ctx = match i {
                    0 | 1 if json || top_k => Ctx::Typed(Some(Fact::new("text", true))),
                    2 if top_k => Ctx::Typed(Some(Fact::new("integer", true))),
                    _ if series => Ctx::Typed(Some(Fact::new("integer", true))),
                    _ => Ctx::None,
                };
                self.walk(a, ctx, &inner, found);
            }
        }
        if let Some(w) = &sel.where_ {
            self.walk(w, Ctx::Bool, &inner, found);
        }
        for g in &sel.group_by {
            self.walk(g, Ctx::None, &inner, found);
        }
        if let Some(h) = &sel.having {
            self.walk(h, Ctx::Bool, &inner, found);
        }
        for o in &sel.order_by {
            self.walk(o, Ctx::None, &inner, found);
        }
        for l in sel.limit.iter().chain(sel.offset.iter()) {
            self.walk(l, Ctx::Typed(Some(Fact::new("integer", true))), &inner, found);
        }
    }

    /// Visits every node; a variable takes the type its context gives it.
    fn walk(&self, n: &Node, ctx: Ctx, scope: &ScopeStack, found: &mut Vec<Place>) {
        if n.op == "variable" {
            let fact = match ctx {
                Ctx::Typed(Some(f)) => f,
                Ctx::Typed(None) | Ctx::Row(_) | Ctx::None => Fact::unknown(),
                Ctx::Bool => Fact::new("integer", false),
            };
            let beside = self.beside.borrow_mut().remove(&(n as *const Node as usize)).unwrap_or_default();
            found.push((n.name.clone().unwrap_or_default(), fact, beside));
            return;
        }
        self.note_compared(n, scope);
        let sibling = |other: &Option<Box<Node>>| other.as_deref().map(|o| self.type_of(o, scope));
        let case_results: std::cell::OnceCell<Ty> = std::cell::OnceCell::new();
        let child_ctx = |slot: Position| -> Ctx {
            match n.op.as_str() {
                "=" | "!=" | "<" | "<=" | ">" | ">=" | "is" | "is not" => {
                    let (this, other) = match slot {
                        Position::Left => (&n.left, &n.right),
                        Position::Right => (&n.right, &n.left),
                        _ => return Ctx::None,
                    };
                    // Row values compare element by element, so each element takes the type of
                    // the one it is compared with: `(created_at, id) < (:created_at, :id)`, and a
                    // subquery's columns: `(created_at, id) = (SELECT :at, :id)`.
                    match (this.as_deref(), other.as_deref().and_then(|o| self.row(o, scope))) {
                        (Some(t), Some(row)) if matches!(t.op.as_str(), "vector" | "select") => Ctx::Row(row),
                        _ => Ctx::Typed(sibling(other)),
                    }
                }
                "in" => match slot {
                    // `(created_at, id) IN (SELECT …)`: SQLite writes a list of row values as
                    // a VALUES subquery, which the left side types (see the select walk below).
                    Position::Left if is_vector(&n.left) => n.select.as_deref().map_or(Ctx::None, |s| Ctx::Row(self.select_columns(s, scope))),
                    Position::Left => Ctx::Typed(first_of(n.list.iter().map(|x| self.type_of(x, scope))).or_else(|| n.select.as_deref().map(|s| self.select_column(s, 0, scope)))),
                    Position::List(_) => Ctx::Typed(sibling(&n.left)),
                    _ => Ctx::None,
                },
                "between" => match slot {
                    Position::Left if is_vector(&n.left) => Ctx::Row(self.rows(&n.list.iter().collect::<Vec<_>>(), scope)),
                    Position::Left => Ctx::Typed(first_of(n.list.iter().map(|x| self.type_of(x, scope)))),
                    Position::List(_) => match n.left.as_deref().and_then(|l| self.row(l, scope)) {
                        Some(row) if is_vector(&n.left) => Ctx::Row(row),
                        _ => Ctx::Typed(sibling(&n.left)),
                    },
                    _ => Ctx::None,
                },
                // An element of a row value takes its place's type.
                "vector" => match (slot, &ctx) {
                    (Position::List(i), Ctx::Row(row)) => Ctx::Typed(row.get(i).cloned().flatten()),
                    _ => Ctx::None,
                },
                // One column of a row subquery, as `UPDATE … SET (a, b) = (SELECT …)` writes it.
                "select_column" => match (slot, &ctx) {
                    (Position::Left, Ctx::Typed(Some(f))) => {
                        let mut row = vec![None; n.index.max(0) as usize + 1];
                        row[n.index.max(0) as usize] = Some(f.clone());
                        Ctx::Row(row)
                    }
                    _ => Ctx::None,
                },
                "cast" => Ctx::Typed(Some(Fact::new(n.affinity.as_deref().unwrap_or("none"), true))),
                "+" | "-" | "*" | "/" | "%" => {
                    let other = match slot {
                        Position::Left => sibling(&n.right),
                        _ => sibling(&n.left),
                    };
                    // A number, not a value of the column beside it: `placed_on - :days`.
                    Ctx::Typed(Some(match other.map(|f| Fact { ty: undeclared(&unchecked(&f.ty)), ..f }) {
                        Some(f) if is_numeric(&f.ty) => f,
                        _ => Fact::new("real", true),
                    }))
                }
                "||" => Ctx::Typed(Some(Fact::new("text", true))),
                "neg" | "~" | "&" | "|" | "<<" | ">>" => Ctx::Typed(Some(Fact::new("real", true))),
                // Unary plus hands its operand the context it stands in: `x IN (?)` is `x = +?`.
                // So does a COLLATE, which names how the value compares and leaves it as it is.
                "pos" | "collate" => ctx.clone(),
                "and" | "or" | "not" => Ctx::Bool,
                "case" => match slot {
                    // A WHEN compares with the base when there is one, else it is a condition; a
                    // THEN or ELSE shares the other results' type, or failing that the type the
                    // CASE stands in (`name = CASE WHEN … THEN :a ELSE :b END`).
                    Position::List(i) if i % 2 == 0 && i + 1 < n.list.len() => match &n.left {
                        Some(base) if base.op == "vector" => self.row(base, scope).map_or(Ctx::None, Ctx::Row),
                        Some(base) => Ctx::Typed(Some(self.type_of(base, scope))),
                        None => Ctx::Bool,
                    },
                    // Typed once for the CASE, not once per arm: a CASE of thousands of arms.
                    Position::List(_) => match case_results.get_or_init(|| {
                        let others: Vec<Fact> = n.list.iter().enumerate().filter(|(j, _)| j % 2 == 1 || (*j == n.list.len() - 1 && n.list.len() % 2 == 1)).map(|(_, x)| self.type_of(x, scope)).collect();
                        shared(&others.iter().collect::<Vec<_>>())
                    }) {
                        Ty::Unknown => outer_type(&ctx),
                        ty => Ctx::Typed(Some(Fact { ty: ty.clone(), non_null: true })),
                    },
                    // A base compares with each WHEN value (`CASE :kind WHEN 'a' THEN …`), a row
                    // value element by element.
                    Position::Left if is_vector(&n.left) => {
                        let values: Vec<&Node> = n.list.iter().enumerate().filter(|(j, _)| j % 2 == 0 && j + 1 < n.list.len()).map(|(_, x)| x).collect();
                        Ctx::Row(self.rows(&values, scope))
                    }
                    // A base compares with each WHEN value (`CASE :kind WHEN 'a' THEN …`).
                    Position::Left => {
                        let values: Vec<Fact> = n.list.iter().enumerate().filter(|(j, _)| j % 2 == 0 && j + 1 < n.list.len()).map(|(_, x)| self.type_of(x, scope)).collect();
                        let refs: Vec<&Fact> = values.iter().collect();
                        match shared(&refs) {
                            Ty::Unknown => Ctx::None,
                            ty => Ctx::Typed(Some(Fact { ty, non_null: true })),
                        }
                    }
                    _ => Ctx::None,
                },
                // A function whose result is one of its arguments gives an argument its siblings'
                // type, or failing that the type the call stands in (`name = coalesce(:a, :b)`).
                "function" => match (slot, self.argument(n, i_of(slot), scope)) {
                    (Position::Arg(_), Ctx::Typed(None) | Ctx::None) if matches!(n.name.as_deref(), Some("coalesce" | "ifnull" | "nullif" | "min" | "max")) && !n.agg => outer_type(&ctx),
                    (Position::Arg(i), Ctx::Typed(None) | Ctx::None) if matches!(n.name.as_deref(), Some("iif" | "if")) && iif_values(n.args.len()).contains(&i) => outer_type(&ctx),
                    (Position::Arg(_), c) => c,
                    _ => Ctx::None,
                },
                _ => Ctx::None,
            }
        };
        if let Some(l) = &n.left {
            self.walk(l, child_ctx(Position::Left), scope, found);
        }
        if let Some(r) = &n.right {
            self.walk(r, child_ctx(Position::Right), scope, found);
        }
        for (i, x) in n.list.iter().enumerate() {
            self.walk(x, child_ctx(Position::List(i)), scope, found);
        }
        for (i, x) in n.args.iter().enumerate() {
            self.walk(x, child_ctx(Position::Arg(i)), scope, found);
        }
        if let Some(s) = &n.select {
            // A subquery's columns take the types they are compared with or stand in: `id IN
            // (SELECT :p)`, `id = (SELECT :p)`, `(created_at, id) IN (VALUES (:at, :id))`.
            let targets: Vec<Option<Fact>> = match (n.op.as_str(), &ctx) {
                ("select", Ctx::Row(row)) => row.clone(),
                ("select", Ctx::Typed(Some(f))) => vec![Some(f.clone())],
                ("in", _) => match n.left.as_deref() {
                    Some(l) if l.op == "vector" => self.row(l, scope).unwrap_or_default(),
                    Some(l) => vec![Some(self.type_of(l, scope))],
                    None => Vec::new(),
                },
                _ => Vec::new(),
            };
            self.walk_select(s, scope, &targets, found);
        }
    }

    /// A row value's elements, one fact per place: a vector's elements, or a subquery's columns.
    fn row(&self, n: &Node, scope: &ScopeStack) -> Option<Vec<Option<Fact>>> {
        match n.op.as_str() {
            "vector" => Some(n.list.iter().map(|x| Some(self.type_of(x, scope))).collect()),
            "select" => n.select.as_deref().map(|s| self.select_columns(s, scope)),
            _ => None,
        }
    }

    fn select_columns(&self, sel: &Sel, scope: &ScopeStack) -> Vec<Option<Fact>> {
        (0..sel.columns.len()).map(|i| Some(self.select_column(sel, i, scope))).collect()
    }

    /// The type at each place of several row values (BETWEEN's bounds, a CASE's WHEN values):
    /// the first that has one there ([`first_of`]).
    fn rows(&self, values: &[&Node], scope: &ScopeStack) -> Vec<Option<Fact>> {
        let rows: Vec<Vec<Option<Fact>>> = values.iter().filter_map(|v| self.row(v, scope)).collect();
        let places = rows.iter().map(Vec::len).max().unwrap_or(0);
        (0..places).map(|i| first_of(rows.iter().filter_map(|row| row.get(i)?.clone()).filter(|f| !matches!(f.ty, Ty::Unknown)))).collect()
    }

    /// The type a built-in function gives its argument `i`, for a parameter written there.
    fn argument(&self, n: &Node, i: usize, scope: &ScopeStack) -> Ctx {
        let name = n.name.as_deref().unwrap_or("");
        if !n.agg && !n.window && self.extras.function(name, n.args.len()).is_some() {
            return Ctx::None;
        }
        let name = sqlean_alias(name);
        let text = || Ctx::Typed(Some(Fact::new("text", true)));
        let integer = || Ctx::Typed(Some(Fact::new("integer", true)));
        let real = || Ctx::Typed(Some(Fact::new("real", true)));
        let others = || {
            let facts: Vec<Fact> = n.args.iter().enumerate().map(|(j, a)| if j == i { Fact::unknown() } else { self.type_of(a, scope) }).collect();
            let ty = others_type(&facts, i);
            Ctx::Typed(if matches!(ty, Ty::Unknown) { None } else { Some(Fact { ty, non_null: true }) })
        };
        match name {
            "like" | "glob" | "regexp" | "match" | "upper" | "lower" | "trim" | "ltrim" | "rtrim" | "length" | "hex" | "unicode" | "quote" | "instr" | "replace" | "soundex"
            | "printf" | "format" | "concat" | "concat_ws" | "date" | "time" | "datetime" | "strftime" | "julianday" | "unixepoch" | "timediff" | "json"
            | "json_extract" | "json_type" | "json_valid" | "json_array_length" | "json_quote" | "json_pretty" | "json_insert" | "json_replace" | "json_set"
            | "json_remove" | "json_patch" | "->" | "->>" => text(),
            "substr" | "substring" => {
                if i == 0 { text() } else { integer() }
            }
            "zeroblob" | "randomblob" | "char" => integer(),
            "abs" | "round" | "acos" | "acosh" | "asin" | "asinh" | "atan" | "atan2" | "atanh" | "ceil" | "ceiling" | "cos" | "cosh" | "degrees" | "exp"
            | "floor" | "ln" | "log" | "log10" | "log2" | "mod" | "pow" | "power" | "radians" | "sin" | "sinh" | "sqrt" | "tan" | "tanh" | "trunc" => real(),
            "coalesce" | "ifnull" | "nullif" | "min" | "max" => others(),
            // `lag` and `lead` hand back their default where the row they read is missing, so the
            // value and the default each take the other's type.
            "lag" | "lead" if n.args.len() >= 3 && (i == 0 || i == 2) => {
                let other = self.type_of(&n.args[2 - i], scope);
                Ctx::Typed(if matches!(other.ty, Ty::Unknown) { None } else { Some(Fact { ty: other.ty, non_null: true }) })
            }
            // A condition is a truth value; a value shares the other values' type.
            "iif" | "if" => {
                let values = iif_values(n.args.len());
                if !values.contains(&i) {
                    Ctx::Bool
                } else {
                    let facts: Vec<Fact> = values.iter().filter(|j| **j != i).filter_map(|j| n.args.get(*j)).map(|a| self.type_of(a, scope)).collect();
                    let ty = shared(&facts.iter().collect::<Vec<_>>());
                    Ctx::Typed(if matches!(ty, Ty::Unknown) { None } else { Some(Fact { ty, non_null: true }) })
                }
            }
            "sum" | "avg" | "total" => real(),
            // After the FTS table: `highlight(t, column, open, close)` and `bm25(t, weight, …)`.
            // `snippet` takes its arguments in another order on FTS4 than on FTS5.
            "highlight" if i == 1 => integer(),
            "highlight" if i > 1 => text(),
            "bm25" if i > 0 => real(),
            // libSQL takes a vector as its text (`'[1,2,3]'`) or its blob: a parameter is the text.
            "vector" | "vector32" | "vector64" | "vector1bit" | "vector8" | "vector16" | "vectorb16" | "vector_extract" | "vector_distance_cos" | "vector_distance_l2" => text(),
            // Turso's own engine: its vectors and indexes, full-text search's text and query, a
            // UUID's seconds, and sqlean's times, each a time's blob, a count or a duration's
            // integer, or a field's or a date's text.
            "vector_slice" if i > 0 => integer(),
            "vector32_sparse" | "vector_concat" | "vector_slice" | "vector_distance_dot" | "vector_distance_jaccard" | "fts_match" | "fts_score" | "fts_highlight" => text(),
            // A UUID's seconds; Turso reads no argument after them.
            "uuid7" | "uuid7_str" if i == 0 => integer(),
            "uuid7" | "uuid7_str" => Ctx::None,
            "time_date" | "time_unix" | "time_milli" | "time_micro" | "time_nano" => integer(),
            "time_parse" => text(),
            "time_get" if i == 1 => text(),
            "time_add" | "time_add_date" | "time_round" | "time_fmt_iso" | "time_fmt_datetime" | "time_fmt_date" | "time_fmt_time" if i > 0 => integer(),
            "time_trunc" if i > 0 => Ctx::None,
            t if t.starts_with("time_") => Ctx::Typed(Some(Fact::new("blob", true))),
            // sqlean's, each alias by the name it stands for ([`sqlean_alias`]).
            _ => match name {
                // A count or a length after the text: `left(s, n)`, `lpad(s, n, fill)`,
                // `split_part(s, sep, n)`, `text_slice(s, from, to)`, `regexp_capture(s, re, group)`.
                "left" | "right" | "text_left" | "text_right" | "repeat" | "text_repeat" | "lpad" | "rpad" | "text_lpad" | "text_rpad" if i == 1 => integer(),
                "split_part" | "text_split" | "regexp_capture" if i == 2 => integer(),
                "text_slice" | "text_substring" if i > 0 => integer(),
                "text_replace" if i == 3 => integer(),
                // A value to encode is bytes; a digest takes text as well, and is given text here.
                "encode" if i == 0 => Ctx::None,
                "uuid_str" | "uuid_blob" | "uuid7_timestamp_ms" | "md5" | "sha1" | "sha256" | "sha384" | "sha512" | "blake3" | "encode" | "decode" | "levenshtein" | "dlevenshtein"
                | "edit_distance" | "osa_distance" | "hamming" | "jaro_winkler" | "caverphone" | "phonetic_hash" | "rsoundex" | "translit" | "script_code" | "bit_length"
                | "char_length" | "character_length" | "btrim" | "left" | "right" | "lpad" | "rpad" | "repeat" | "reverse" | "split_part" | "starts_with" | "strpos" | "translate"
                | "regexp_like" | "regexp_substr" | "regexp_capture" | "regexp_replace" => text(),
                t if t.starts_with("text_") => text(),
                // A percentile's value and its rank, between 0 and 100.
                "median" | "percentile" | "percentile_25" | "percentile_75" | "percentile_90" | "percentile_95" | "percentile_99" | "stddev" | "stddev_pop" | "stddev_samp" | "variance"
                | "var_pop" | "var_samp" => real(),
                _ => Ctx::None,
            },
        }
    }

    // ---- the row count -----------------------------------------------------------------------

    fn cardinality(&self) -> (Cardinality, Option<String>) {
        let t = self.tree;
        if let Some(dml) = &t.dml {
            if t.returning.is_none() {
                return (Cardinality::None, None);
            }
            return match dml.kind.as_str() {
                "insert" => {
                    // A row per row of its source: one VALUES row (or DEFAULT VALUES), a VALUES
                    // list's rows, or the rows its SELECT returns.
                    let (rows, why) = if dml.rows == 1 {
                        (Cardinality::One, None)
                    } else if dml.rows > 1 {
                        return (Cardinality::Many, Some(format!("a VALUES list of {} rows returns {} rows", dml.rows, dml.rows)));
                    } else {
                        match &t.statement {
                            Some(sel) => match self.exactly_one(sel) {
                                Ok(()) => (Cardinality::One, None),
                                Err(one_why) => match self.at_most_one(sel) {
                                    Ok(()) => (Cardinality::AtMostOne, Some(one_why)),
                                    Err(why) => return (Cardinality::Many, Some(format!("an INSERT ... SELECT returns a row per row its SELECT returns, and {why}"))),
                                },
                            },
                            None => return (Cardinality::Many, Some("an INSERT ... SELECT returns a row per row its SELECT returns".into())),
                        }
                    };
                    let triggered = |events: i32| self.skipping.get(&dml.table.to_ascii_lowercase()).is_some_and(|mask| mask & events != 0);
                    // With no OR clause of its own, a constraint's own conflict clause applies.
                    let declared_ignore = dml.on_error == "default" && self.tree.tables.get(&dml.table).is_some_and(|t| t.ignores);
                    let can_skip = dml.on_error == "ignore"
                        || declared_ignore
                        || dml.upserts.iter().any(|u| !u.do_update || u.where_.is_some() || triggered(TRIGGER_ROW_UPDATE))
                        || triggered(TRIGGER_ROW_INSERT);
                    if rows == Cardinality::One && can_skip {
                        (Cardinality::AtMostOne, Some("ON CONFLICT DO NOTHING, OR IGNORE, a constraint declared ON CONFLICT IGNORE, a DO UPDATE with a WHERE, or a BEFORE trigger's RAISE(IGNORE) can insert no row".into()))
                    } else {
                        (rows, why)
                    }
                }
                "update" if t.update_from.is_some() => {
                    // UPDATE ... FROM writes each row of its target once, whatever the FROM's
                    // items join to it: at most one where the join pins the target to one row, as
                    // a key of it equated to a value, or to a column of an item pinned to one row.
                    let sel = t.update_from.as_ref().expect("checked by the guard");
                    let target = sel.from.first().filter(|f| f.table.as_deref().is_some_and(|name| name.eq_ignore_ascii_case(&dml.table)) && f.subquery.is_none() && !f.tab_func && !f.virtual_);
                    match target {
                        Some(_) if !sel.from.iter().any(|f| f.right) && self.determined(sel, false)[0] => (Cardinality::AtMostOne, None),
                        _ => (Cardinality::Many, Some(format!("an UPDATE ... FROM writes each row of `{}` its join matches, and the WHERE does not equate every column of a unique key of `{}` to a value or to a column of a relation pinned to one row", dml.table, dml.table))),
                    }
                }
                _ => {
                    // UPDATE or DELETE: the WHERE pins a unique key of the target, or any number.
                    match self.pinned_by_name(&dml.table, dml.where_.as_ref()) {
                        Ok(()) => (Cardinality::AtMostOne, None),
                        Err(why) => (Cardinality::Many, Some(why)),
                    }
                }
            };
        }
        let Some(sel) = &t.statement else { return (Cardinality::None, None) };
        match self.exactly_one(sel) {
            Ok(()) => (Cardinality::One, None),
            Err(one_why) => match self.at_most_one(sel) {
                Ok(()) => (Cardinality::AtMostOne, Some(one_why)),
                Err(why) => (Cardinality::Many, Some(why)),
            },
        }
    }

    fn exactly_one(&self, sel: &Sel) -> Result<(), String> {
        self.proved(sel, true, || self.prove_exactly_one(sel))
    }

    /// [`Self::exactly_one`] or [`Self::at_most_one`] of `sel`, proved once and then read from
    /// `proofs`: neither reads anything but the statement and the schema.
    fn proved(&self, sel: &Sel, exact: bool, prove: impl FnOnce() -> Result<(), String>) -> Result<(), String> {
        let key = (sel as *const Sel as usize, exact);
        if let Some(found) = self.proofs.borrow().get(&key) {
            return found.clone();
        }
        #[cfg(test)]
        tests::PROOFS.set(tests::PROOFS.get() + 1);
        let found = prove();
        self.proofs.borrow_mut().insert(key, found.clone());
        found
    }

    fn prove_exactly_one(&self, sel: &Sel) -> Result<(), String> {
        // A constant LIMIT of a row or more keeps the one row, and so does an OFFSET of 0; a
        // parameter may be 0.
        let keeps = |n: &Node, least: i64| integer(n).is_some_and(|n| n >= least);
        if sel.limit.as_ref().is_some_and(|l| !keeps(l, 1)) || sel.offset.as_ref().is_some_and(|o| integer(o) != Some(0)) {
            return Err("a LIMIT or an OFFSET can remove the row (LIMIT 0, OFFSET 1)".into());
        }
        self.one_before_limit(sel)
    }

    /// Exactly one row before the statement's LIMIT and OFFSET apply.
    fn one_before_limit(&self, sel: &Sel) -> Result<(), String> {
        if sel.prior.is_some() {
            return Err("a set operation (UNION, INTERSECT, EXCEPT) returns any number of rows".into());
        }
        if sel.values && !sel.rows.is_empty() {
            return Err("a VALUES list returns a row per row it lists".into());
        }
        if sel.values {
            return Ok(());
        }
        if !sel.group_by.is_empty() {
            return Err("GROUP BY returns one row per group, and none when nothing matches".into());
        }
        if sel.having.is_some() {
            return Err("HAVING can remove the row".into());
        }
        if self.one_group(sel) {
            return Ok(());
        }
        if sel.from.is_empty() && sel.where_.is_none() {
            return Ok(());
        }
        // A FROM of exactly one row, as `cardinality` proves it: never empty, and one row at most.
        if !sel.from.is_empty() && self.never_empty(sel) && self.arm_at_most_one(sel).is_ok() {
            return Ok(());
        }
        Err("a FROM returns a row per row it matches, and only an aggregate with no GROUP BY collapses them to one".into())
    }

    /// Whether a SELECT with no GROUP BY is one row whatever its FROM matches. SQLite marks it an
    /// aggregate (`SF_Aggregate`) when its result set holds a call that belongs to it: a call with a
    /// FILTER too, and one written in a subquery that reads only this query's columns (`count(a.id)`
    /// in a subquery over `b`, in its ORDER BY or HAVING as well). A call that reads only a query
    /// around this one is that query's, and leaves this one a row per row of its FROM. Turso's own
    /// engine gives some calls written in a subquery to another query, so there the call must stand
    /// outside one.
    fn one_group(&self, sel: &Sel) -> bool {
        sel.aggregate && (!self.app_runs().turso || sel.columns.iter().any(|c| holds_aggregate(&c.expr)))
    }

    /// Whether the FROM returns a row whatever the tables hold: every item is a subquery or a WITH
    /// query of exactly one row, or sits on the nullable side of a LEFT JOIN, which keeps the row
    /// of its other side; and no WHERE term can fail but one from an outer join's ON, which
    /// removes no row. An inner join's ON is a WHERE term here, so `ON 1 = 1` is one that holds.
    /// A VALUES in a FROM is any number of rows: SQLite reads a list of several rows as one such
    /// item, which does not say how many it lists.
    fn never_empty(&self, sel: &Sel) -> bool {
        sel.from.iter().all(|f| !f.right && (f.outer || self.one_row_item(f)))
            && conjuncts(sel.where_.as_ref()).iter().all(|t| t.outer_on || always_holds(t))
    }

    /// Whether a FROM item is a subquery or a WITH query of exactly one row.
    fn one_row_item(&self, f: &From) -> bool {
        f.subquery.as_ref().is_some_and(|sub| !sub.values && self.exactly_one(sub).is_ok())
    }

    /// The cursors of an arm's items that sit on the nullable side of a LEFT JOIN and are never
    /// null-extended: the join's ON holds whatever the rows, and the item is exactly one row, which
    /// every row of the other side pairs with (`left join (select count(*) as n from t) c on true`).
    fn paired(&self, sel: &Sel) -> HashSet<i64> {
        let terms = conjuncts(sel.where_.as_ref());
        sel.from.iter()
            .filter(|f| f.outer && !f.right && !f.left_of_right && f.on.as_ref().is_none_or(always_holds))
            .filter(|f| terms.iter().filter(|t| t.outer_on && t.join == f.cursor).all(|t| always_holds(t)))
            .filter(|f| self.one_row_item(f))
            .map(|f| f.cursor)
            .collect()
    }

    fn at_most_one(&self, sel: &Sel) -> Result<(), String> {
        self.proved(sel, false, || self.prove_at_most_one(sel))
    }

    fn prove_at_most_one(&self, sel: &Sel) -> Result<(), String> {
        if sel.limit.as_ref().and_then(integer).is_some_and(|n| (0..=1).contains(&n)) {
            return Ok(());
        }
        // Any other LIMIT, and an OFFSET, only remove rows: the bound is the one the statement has
        // without them.
        if !sel.values && self.one_before_limit(sel).is_ok() {
            return Ok(());
        }
        if sel.prior.is_none() {
            return self.arm_at_most_one(sel);
        }
        // An INTERSECT returns only rows both sides return, and an EXCEPT only rows of its left
        // side (`prior`, the arms before this one): at most one row when a side it draws every
        // row from is. The arms are read from the last, one after another, each left side proved
        // as any SELECT is.
        let mut arm = sel;
        while let Some(prior) = arm.prior.as_deref() {
            match arm.op.as_deref() {
                Some("intersect") if self.arm_at_most_one(arm).is_ok() => return Ok(()),
                Some("intersect" | "except") => arm = prior,
                _ => break,
            }
            if arm.limit.as_ref().and_then(integer).is_some_and(|n| (0..=1).contains(&n)) || arm.prior.is_none() && (!arm.values && self.one_before_limit(arm).is_ok() || self.arm_at_most_one(arm).is_ok()) {
                return Ok(());
            }
        }
        Err("a set operation (UNION, INTERSECT, EXCEPT) returns any number of rows".into())
    }

    /// The proof for one SELECT arm, its set operation aside: the closure of [`Self::determined`],
    /// as `cardinality` proves it over Postgres's tree. Every FROM item determined is one row
    /// at most; one group at most when every GROUP BY expression is pinned; one row at most from
    /// a DISTINCT over pinned values.
    fn arm_at_most_one(&self, sel: &Sel) -> Result<(), String> {
        if sel.values {
            return Err("a VALUES list returns a row per row it lists".into());
        }
        if !sel.group_by.is_empty() {
            if sel.from.iter().all(|f| !f.right) && self.determined(sel, false).iter().all(|d| *d) {
                return Ok(());
            }
            let constant = self.determined(sel, true);
            if sel.group_by.iter().all(|g| self.pinned(sel, g, &constant)) {
                return Ok(());
            }
            return Err("GROUP BY returns one row per group; the engine proves one group only when every GROUP BY expression is pinned to one value: a column of a relation whose unique key the WHERE pins, or a column the WHERE equates to a value".into());
        }
        // A HAVING keeps the row of an aggregate with no GROUP BY or removes it, and SQLite refuses
        // one on any other query.
        if self.one_group(sel) {
            return Ok(());
        }
        // With no FROM there is one row for the WHERE to keep or remove: SQLite has no
        // set-returning call a select list may make.
        if sel.from.is_empty() {
            return Ok(());
        }
        // A RIGHT or FULL JOIN keeps the rows of each side that match nothing: two rows where
        // each side has one.
        if sel.from.iter().any(|f| f.right) {
            return Err("a RIGHT or FULL JOIN returns a row for each side that matches nothing".into());
        }
        let determined = self.determined(sel, false);
        if determined.iter().all(|d| *d) {
            return Ok(());
        }
        if sel.distinct {
            let constant = self.determined(sel, true);
            if !sel.columns.is_empty() && sel.columns.iter().all(|c| self.pinned(sel, &c.expr, &constant)) {
                return Ok(());
            }
        }
        let i = determined.iter().position(|d| !d).unwrap_or(0);
        let f = &sel.from[i];
        let Some(table) = f.table.as_deref().filter(|_| f.subquery.is_none() && !f.tab_func) else {
            return Err(format!("`{}` in the FROM is a subquery or a table-valued function that returns any number of rows", f.alias.as_deref().or(f.table.as_deref()).unwrap_or("?")));
        };
        let keys = self.tree.tables.get(table).map(|t| t.unique_keys.clone()).unwrap_or_default();
        if keys.is_empty() {
            return Err(format!("`{table}` has no unique index the engine can read, so nothing bounds the rows a WHERE matches"));
        }
        let shown: Vec<String> = keys.iter().map(|k| format!("({})", k.join(", "))).collect();
        if sel.from.len() == 1 {
            Err(format!("the WHERE does not equate every column of a unique key of `{table}` — it has {}", shown.join(", ")))
        } else {
            let name = f.alias.as_deref().unwrap_or(table);
            Err(format!("a join returns a row per pair it matches, and the WHERE and ON clauses do not equate every column of a unique key of `{name}` to values or to columns of relations pinned to one row — it has {}", shown.join(", ")))
        }
    }

    /// Which FROM items are determined: every row carries the same row of each, or its null
    /// extension (see `cardinality`'s `From`). A table is, when a unique key's every column is
    /// equated to a value or to a column of a determined item; a subquery or a WITH query, when the
    /// proof bounds it. SQLite moves every ON term into the WHERE: a term from an outer join's ON
    /// pins only that join's right side, and with `constant`, which asks that every row carry the
    /// same row of an item, never: some rows may meet the null extension instead.
    fn determined(&self, sel: &Sel, constant: bool) -> Vec<bool> {
        let derived = self.derived_keys(sel);
        self.determined_from(sel, vec![false; sel.from.len()], &derived, constant)
    }

    /// The keys of each subquery, WITH query and view in the FROM ([`Self::output_keys`]): they
    /// pin it to one row as a unique index pins a table. None for a table.
    fn derived_keys(&self, sel: &Sel) -> Vec<Vec<Vec<i64>>> {
        sel.from.iter().map(|f| f.subquery.as_ref().map(|sub| self.output_keys(sub)).unwrap_or_default()).collect()
    }

    /// [`Self::determined`], with the items `done` names taken as determined from the start: with
    /// one item alone, whether every row of it meets one row at most of each other item.
    fn determined_from(&self, sel: &Sel, mut done: Vec<bool>, derived: &[Vec<Vec<i64>>], constant: bool) -> Vec<bool> {
        let n = sel.from.len();
        let index: HashMap<i64, usize> = sel.from.iter().enumerate().map(|(i, f)| (f.cursor, i)).collect();
        let terms = conjuncts(sel.where_.as_ref());
        let keys: Vec<Vec<&Vec<String>>> = sel.from.iter().map(|f| self.item_keys(f, &sel.from, &terms)).collect();
        // Which items' own statements call a function that may keep their row at one time and not at another.
        let calls: Vec<bool> = sel.from.iter().map(|f| f.subquery.as_deref().is_some_and(|sub| sub.arms().any(|arm| clauses_call(arm, &may_differ)))).collect();
        let seeded = done.clone();
        // Which items stand in every row: no LEFT JOIN's right side, but where a term rejects its NULLs.
        let present: Vec<bool> = sel.from.iter().map(|f| !f.outer || terms.iter().any(|t| filters(t, &sel.from) && strict_all(t, self.extras).iter().any(|x| x.op == "column" && x.cursor == f.cursor))).collect();
        loop {
            let mut changed = false;
            // A determined item's columns are one value each for pinning another item, but for one
            // that calls a function that may give each row another ([`Self::reads_varying`]).
            let mut steady: Vec<Fixed> = Vec::with_capacity(n);
            for (i, f) in sel.from.iter().enumerate() {
                // A LEFT JOIN's right side is its row or its NULLs beside one row before it, and beside
                // any where its ON reads fixed values alone; but where the ON or the item calls such a
                // function, one or the other, since SQLite may read an item after it first, and the LEFT
                // JOIN again for each of that one's rows.
                let alone = steady.iter().all(|before| *before == Fixed::Yes);
                let read = |t: &Node| cursors(t).is_some_and(|read| read.iter().all(|c| *c == f.cursor || index.get(c).is_none_or(|i| steady.get(*i) == Some(&Fixed::Yes))));
                let alike = |t: &Node| !node_calls(t, &may_differ) && !self.reads_varying(&sel.from, t) && (alone || read(t));
                let fixed = if !done[i] {
                    Fixed::No
                } else if constant || seeded[i] || present[i] || !calls[i] && terms.iter().filter(|t| own_outer(t, f)).all(|t| alike(t)) {
                    Fixed::Yes
                } else {
                    Fixed::OrNull
                };
                steady.push(fixed);
            }
            for i in 0..n {
                if done[i] {
                    continue;
                }
                let f = &sel.from[i];
                // A WHERE term's `=` rejects the null extension, so it pins even an outer join's
                // right side for every row.
                let usable: Vec<&Node> = terms.iter().copied().filter(|t| filters(t, &sel.from) || (!constant && own_outer(t, f))).collect();
                let pinned = if let Some(sub) = &f.subquery {
                    !(constant && f.outer) && (self.at_most_one(sub).is_ok() || self.derived_pinned(&derived[i], f.cursor, &sel.from, &usable, &steady, &index))
                } else {
                    self.key_pinned(&keys[i], f.cursor, &sel.from, &usable, &steady, &index)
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

    /// The unique keys of the rows a FROM item keeps under `terms`, its WHERE's: none for anything
    /// but a table. On the right of a LEFT JOIN, each row met that join's ON too; a RIGHT or FULL
    /// JOIN keeps the rows its ON is not TRUE of.
    fn item_keys(&self, f: &From, from: &[From], terms: &[&Node]) -> Vec<&Vec<String>> {
        let table = f.table.as_deref().filter(|_| f.subquery.is_none() && !f.tab_func && !f.virtual_);
        let Some(info) = table.and_then(|t| self.tree.tables.get(t)) else { return Vec::new() };
        let met: Vec<&Node> = terms.iter().copied().filter(|t| filters(t, from) || (own_outer(t, f) && !f.right)).collect();
        self.table_keys(info, &met, &|n| n.cursor == f.cursor)
    }

    /// The unique keys of the rows of a table that each of `terms` is TRUE of, whose columns `own`
    /// tells: the table's own, and each partial unique index's whose WHERE the terms imply
    /// ([`implied`]).
    fn table_keys<'k>(&self, info: &'k TableInfo, terms: &[&Node], own: &dyn Fn(&Node) -> bool) -> Vec<&'k Vec<String>> {
        let facts = if info.partial_keys.is_empty() { Vec::new() } else { facts(terms, info, self.extras, own) };
        let partial = info.partial_keys.iter().filter(|key| implied(&condition(&key.where_, &|n| stored_column(info, n)), &facts)).map(|key| &key.columns);
        info.unique_keys.iter().chain(partial).collect()
    }

    /// Whether some one of `keys`, of the table read through `cursor`, has every column equated by
    /// one of `terms` to a value: one that reads of this FROM only `fixed` items' columns
    /// ([`Self::pinned_columns`]; an enclosing query's column is one value), calls nothing that
    /// changes from row to row, and carries no COLLATE.
    fn key_pinned(&self, keys: &[&Vec<String>], cursor: i64, from: &[From], terms: &[&Node], fixed: &[Fixed], index: &HashMap<i64, usize>) -> bool {
        let pins: Vec<&str> = terms.iter().flat_map(|t| self.pins(t, cursor, from, fixed, index)).collect();
        keys.iter().any(|key| !key.is_empty() && key.iter().all(|c| pins.iter().any(|p| p.eq_ignore_ascii_case(c))))
    }

    /// Whether `terms` equate every column of one of `keys` (output positions of the subquery read
    /// through `cursor`) to a value, as [`Self::key_pinned`] equates a table's.
    fn derived_pinned(&self, keys: &[Vec<i64>], cursor: i64, from: &[From], terms: &[&Node], fixed: &[Fixed], index: &HashMap<i64, usize>) -> bool {
        let pinned: Vec<i64> = terms.iter().flat_map(|t| self.pinned_columns(t, cursor, from, fixed, index)).map(|c| c.index).collect();
        keys.iter().any(|key| !key.is_empty() && key.iter().all(|p| pinned.contains(p)))
    }

    /// The unique keys of a SELECT's rows, each a set of its output columns by position, no two of
    /// its rows sharing a value of every one of them (NULL aside, which no `=` matches):
    ///
    /// - a unique key of one of its FROM items, every column of it in the select list unchanged,
    ///   when every other item is determined against that item ([`Self::determined_from`]): each
    ///   of its rows then meets one row at most of the rest. A WHERE, a HAVING, a LIMIT and an
    ///   OFFSET only remove rows, and a window function adds none;
    /// - the GROUP BY's expressions, each a column of the select list;
    /// - under DISTINCT, the whole select list, every entry a column.
    ///
    /// None for a set operation or a VALUES list, which may repeat a row.
    fn output_keys(&self, sel: &Sel) -> Vec<Vec<i64>> {
        let key = sel as *const Sel as usize;
        if let Some(found) = self.keys.borrow().get(&key) {
            return found.clone();
        }
        let found = self.read_output_keys(sel);
        self.keys.borrow_mut().insert(key, found.clone());
        found
    }

    fn read_output_keys(&self, sel: &Sel) -> Vec<Vec<i64>> {
        if sel.prior.is_some() {
            return self.compound_keys(sel);
        }
        if sel.values {
            return Vec::new();
        }
        let index: HashMap<i64, usize> = sel.from.iter().enumerate().map(|(i, f)| (f.cursor, i)).collect();
        // The output position of a column of this FROM, kept unchanged.
        let position = |found: &dyn Fn(&Node) -> bool| sel.columns.iter().position(|c| c.expr.op == "column" && index.contains_key(&c.expr.cursor) && found(&c.expr)).map(|p| p as i64);
        let mut keys = Vec::new();
        if !sel.group_by.is_empty() {
            let key: Option<Vec<i64>> = sel.group_by.iter().map(|g| if g.op == "column" { position(&|e: &Node| e.cursor == g.cursor && e.index == g.index) } else { None }).collect();
            keys.extend(key);
            return keys;
        }
        if sel.distinct && !sel.columns.is_empty() && sel.columns.iter().all(|c| c.expr.op == "column" && index.contains_key(&c.expr.cursor)) {
            keys.push((0..sel.columns.len() as i64).collect());
        }
        // A RIGHT or FULL JOIN keeps rows of a side that match nothing, which the closure does not
        // read.
        if sel.from.iter().any(|f| f.right) {
            return keys;
        }
        let derived = self.derived_keys(sel);
        let terms = conjuncts(sel.where_.as_ref());
        let n = sel.from.len();
        for (r, f) in sel.from.iter().enumerate() {
            if f.tab_func || f.virtual_ {
                continue;
            }
            let mut seed = vec![false; n];
            seed[r] = true;
            if !self.determined_from(sel, seed, &derived, false).iter().all(|d| *d) {
                continue;
            }
            if f.subquery.is_some() {
                for key in &derived[r] {
                    keys.extend(key.iter().map(|p| position(&|e: &Node| e.cursor == f.cursor && e.index == *p)).collect::<Option<Vec<i64>>>());
                }
            } else {
                // A key column the select list leaves out still counts where the WHERE pins it to
                // one value.
                let fixed = |c: &str| {
                    let none = vec![Fixed::No; n];
                    terms.iter().filter(|t| !t.outer_on).any(|t| self.pins(t, f.cursor, &sel.from, &none, &index).iter().any(|name| name.eq_ignore_ascii_case(c)))
                };
                for key in self.item_keys(f, &sel.from, &terms).into_iter().filter(|k| !k.is_empty()) {
                    keys.extend(
                        key.iter()
                            .filter_map(|c| match position(&|e: &Node| e.cursor == f.cursor && e.column.as_deref().is_some_and(|name| name.eq_ignore_ascii_case(c))) {
                                Some(p) => Some(Some(p)),
                                None if fixed(c) => None,
                                None => Some(None),
                            })
                            .collect::<Option<Vec<i64>>>(),
                    );
                }
            }
        }
        keys
    }

    /// The keys of a compound SELECT's rows, `sel` its last arm and `prior` the arms before it.
    /// INTERSECT and EXCEPT return only rows of their left side, so they keep its keys, which are
    /// read down the arms one after another. Any operator but UNION ALL returns distinct rows, so the
    /// whole row is a key, where each column is a column on every arm, of one affinity and one
    /// collation, which the comparison that told the rows apart and the one that reads them agree on.
    fn compound_keys(&self, sel: &Sel) -> Vec<Vec<i64>> {
        // The whole row's key of `sel` and of each left side whose keys it keeps, the last first.
        let mut rows = Vec::new();
        let mut keys = Vec::new();
        for top in sel.arms() {
            if top.prior.is_none() {
                keys = self.output_keys(top);
                break;
            }
            let op = top.op.as_deref().unwrap_or("");
            if op != "union all" {
                let arms: Vec<&Sel> = top.arms().collect();
                let width = top.columns.len();
                let alike = width > 0
                    && arms.iter().all(|arm| !arm.values && arm.columns.len() == width)
                    && (0..width).all(|i| {
                        let first = &top.columns[i].expr;
                        first.op == "column" && arms.iter().all(|arm| {
                            let e = &arm.columns[i].expr;
                            e.op == "column" && e.aff == first.aff && e.coll.as_deref().unwrap_or("BINARY").eq_ignore_ascii_case(first.coll.as_deref().unwrap_or("BINARY"))
                        })
                    });
                if alike {
                    rows.push((0..width as i64).collect());
                }
            }
            if op != "intersect" && op != "except" {
                break;
            }
        }
        keys.extend(rows.into_iter().rev());
        keys
    }

    /// The columns of `cursor` a term equates to a value ([`Self::pinned_columns`]), by name.
    fn pins<'n>(&self, t: &'n Node, cursor: i64, from: &[From], fixed: &[Fixed], index: &HashMap<i64, usize>) -> Vec<&'n str> {
        self.pinned_columns(t, cursor, from, fixed, index).into_iter().filter_map(|col| col.column.as_deref()).collect()
    }

    /// The columns of `cursor` a term equates to a value ([`Self::holds_to_one_value`]), where the
    /// value reads no column of `cursor` and of this FROM only `fixed` items' (through `index`), none
    /// that may be another value each time it is read ([`Self::reads_varying`]). Of an
    /// item that is a row of NULLs in some rows, the value must be NULL there, which equals nothing:
    /// `m.tenant` is, and `coalesce(m.tenant, 1)` is a second value.
    fn pinned_columns<'n>(&self, t: &'n Node, cursor: i64, from: &[From], fixed: &[Fixed], index: &HashMap<i64, usize>) -> Vec<&'n Node> {
        let one = |other: &Node, c: i64| c != cursor && index.get(&c).is_none_or(|i| fixed[*i] == Fixed::Yes || fixed[*i] == Fixed::OrNull && self.null_with(other, c));
        let read = |other: &Node| other.select.is_none() && cursors(other).is_some_and(|read| read.iter().all(|c| one(other, *c))) && !self.reads_varying(from, other);
        compared(t).into_iter().filter(|(col, _, _)| col.op == "column" && col.cursor == cursor).filter(|(col, value, collation)| self.holds_to_one_value(col, value, collation, &read)).map(|(col, _, _)| col).collect()
    }

    /// Whether an expression is NULL wherever every column of `cursor` is: it answers NULL for one of
    /// them ([`answering`]), or is a `coalesce` of nothing but such expressions.
    fn null_with(&self, n: &Node, cursor: i64) -> bool {
        let coalesces = n.op == "function" && matches!(n.name.as_deref(), Some("coalesce" | "ifnull")) && self.extras.function(n.name.as_deref().unwrap_or(""), n.args.len()).is_none();
        answering(n, self.extras).iter().any(|x| x.op == "column" && x.cursor == cursor) || coalesces && n.args.iter().all(|arg| self.null_with(arg, cursor))
    }

    /// Whether comparing column `col` with `value` holds it to one value: under a comparison that
    /// leaves the column as it is ([`keeps_column`]), a `collation` its unique index holds to
    /// (BINARY or the key's own), no COLLATE of the value's, which may compare more loosely than
    /// the index distinguishes, and a value that is one for every row: an expression `read`
    /// accepts or a subquery that reads nothing around it, which SQLite runs once, calling nothing
    /// that changes from row to row. A subquery an IN reads must also return one row at most.
    fn holds_to_one_value(&self, col: &Node, value: &Compared, collation: &str, read: &dyn Fn(&Node) -> bool) -> bool {
        let collated = collation.eq_ignore_ascii_case("BINARY") || col.coll.as_deref().is_some_and(|c| c.eq_ignore_ascii_case(collation));
        let one = |other: &Node| !has_op(other, "collate") && keeps_column(col, other) && !self.calls_volatile(other);
        collated
            && match value {
                Compared::Value(other) => one(other) && (scalar_subquery_value(other) || read(other)),
                // A compound or a VALUES of several rows takes each field's affinity from its last
                // row, where the tree holds the first: only a plain SELECT's field is the one compared.
                Compared::Field(sub, at, count) | Compared::In(sub, at, count) => {
                    self_contained(sub)
                        && sub.rows.is_empty()
                        && sub.arms().nth(1).is_none()
                        && sub.columns.len() == *count
                        && one(&sub.columns[*at].expr)
                        && (matches!(value, Compared::Field(..)) || self.at_most_one(sub).is_ok())
                }
            }
    }

    /// Whether every row carries the same value of `e`: a column of a constant item, a column the
    /// WHERE (not an outer join's ON) equates to a value, or a value itself.
    fn pinned(&self, sel: &Sel, e: &Node, constant: &[bool]) -> bool {
        let index: HashMap<i64, usize> = sel.from.iter().enumerate().map(|(i, f)| (f.cursor, i)).collect();
        let constant: Vec<Fixed> = constant.iter().map(|c| if *c { Fixed::Yes } else { Fixed::No }).collect();
        if e.op == "column" {
            // A varying column is no one value, a WHERE's equality with it included: a flattened
            // subquery computes it again in the WHERE and in the select list.
            if self.reads_varying(&sel.from, e) {
                return false;
            }
            if index.get(&e.cursor).is_some_and(|i| constant[*i] == Fixed::Yes) {
                return true;
            }
            let terms = conjuncts(sel.where_.as_ref());
            return terms.iter().filter(|t| filters(t, &sel.from)).flat_map(|t| self.pins(t, e.cursor, &sel.from, &constant, &index)).any(|c| e.column.as_deref().is_some_and(|name| name.eq_ignore_ascii_case(c)));
        }
        e.select.is_none() && !self.calls_volatile(e) && cursors(e).is_some_and(|read| read.iter().all(|c| !index.contains_key(c)))
    }

    /// Whether an expression reads a column of `from`'s that may be another value each time it is
    /// read: one of a subquery, a WITH query or a view that [`Self::varying_column`] says is. SQLite
    /// may flatten such an item into the query that reads it and compute the column again for each
    /// row it meets, so a determined item's is still no one value: `t.id = x.id`, with `x.id` a
    /// `random()`, may match a row of `t` for each, and a `strftime('%f', 'now')` may be another for
    /// each row a DISTINCT keeps.
    fn reads_varying(&self, from: &[From], n: &Node) -> bool {
        node_calls(n, &|x| x.op == "column" && from.iter().find(|f| f.cursor == x.cursor).and_then(|f| f.subquery.as_deref()).is_some_and(|sub| self.varying_column(sub, x.index)))
    }

    /// Whether a column of a subquery, a WITH query or a view may be another value each time it is
    /// read: where its own expression, or that of a column it reads, calls a function that may give
    /// each call another value ([`may_differ`]), or where the WHERE does not hold it to one value
    /// ([`Self::held`]) and one may choose the row it is read from ([`Self::varying_row`]) or whether
    /// an outer join finds it ([`Self::varying_join`]).
    fn varying_column(&self, sub: &Sel, index: i64) -> bool {
        let k = usize::try_from(index).unwrap_or(usize::MAX);
        let key = (sub as *const Sel as usize, k);
        if let Some(found) = self.varying_columns.borrow().get(&key) {
            return *found;
        }
        let varying = select_calls(sub, &may_differ)
            && sub.columns.get(k).is_none_or(|c| {
                let joined = |x: &Node| x.op == "column" && sub.from.iter().any(|f| f.outer && f.cursor == x.cursor);
                node_calls(&c.expr, &may_differ) || self.reads_varying(&sub.from, &c.expr) || (self.varying_row(sub) || node_calls(&c.expr, &joined) && self.varying_join(sub)) && !self.held(sub, &c.expr)
            });
        self.varying_columns.borrow_mut().insert(key, varying);
        varying
    }

    /// Whether a call of a function that may give each call another value ([`may_differ`]) may choose
    /// which row a subquery, a WITH query or a view of one row returns: SQLite may run it again for
    /// each row of an item before it. One in the WHERE of a row a key finds only keeps or removes that
    /// row. One in what a LIMIT cuts finds another, and any in a grouped, DISTINCT, windowed or
    /// compound SELECT changes what it returns.
    fn varying_row(&self, sel: &Sel) -> bool {
        if sel.prior.is_some() || sel.values || sel.distinct || sel.aggregate || !sel.group_by.is_empty() || sel.window || sel.from.iter().any(|f| f.right) {
            return select_calls(sel, &may_differ);
        }
        if sel.limit.is_some() || sel.offset.is_some() {
            return clauses_call(sel, &may_differ);
        }
        sel.from.iter().filter(|f| !f.outer).any(|f| f.subquery.as_deref().is_some_and(|sub| self.varying_row(sub)))
    }

    /// Whether a call of such a function in the ON of an outer join, or in the statement of its right
    /// side, may find that side's row at one time and none at another.
    fn varying_join(&self, sel: &Sel) -> bool {
        conjuncts(sel.where_.as_ref()).iter().any(|t| t.outer_on && (node_calls(t, &may_differ) || self.reads_varying(&sel.from, t))) || sel.from.iter().any(|f| f.outer && f.subquery.as_deref().is_some_and(|sub| select_calls(sub, &may_differ)))
    }

    /// Whether the WHERE of a SELECT holds an expression to one value, whichever rows it keeps: the
    /// expression reads pinned columns alone ([`Self::pinned`]), each of a row a key finds, or one
    /// whose equal values are the same value, as `'a'` and `'A'` under NOCASE and `1` and `1.0` in a
    /// column of no type are not. An aggregate's or a window's value is its rows', and an aggregate
    /// with no GROUP BY is a row of NULLs where none match.
    fn held(&self, sel: &Sel, e: &Node) -> bool {
        if sel.prior.is_some() || sel.aggregate && sel.group_by.is_empty() {
            return false;
        }
        let constant = self.determined(sel, true);
        let exact = |x: &Node| x.coll.as_deref().is_none_or(|c| c.eq_ignore_ascii_case("BINARY")) && matches!(x.affinity.as_deref(), Some("integer" | "real" | "numeric" | "text"));
        let one = |x: &Node, i: usize| (constant[i] || exact(x)) && self.pinned(sel, x, &constant);
        !node_calls(e, &|x| x.op == "function" && (x.agg || x.window || x.over) || x.op == "column" && sel.from.iter().position(|f| f.cursor == x.cursor).is_some_and(|i| !one(x, i)))
    }

    /// The DML form: the target table's columns have no stable cursor, so they match by name.
    fn pinned_by_name(&self, table: &str, where_: Option<&Node>) -> Result<(), String> {
        let equated = self.equated(where_);
        let Some(info) = self.tree.tables.get(table) else { return Err(format!("`{table}` is not a table the engine can read")) };
        let names: HashSet<String> = equated.iter().map(|(_, n)| n.to_ascii_lowercase()).collect();
        let keys = self.table_keys(info, &conjuncts(where_), &|_| true);
        if keys.iter().any(|key| !key.is_empty() && key.iter().all(|c| names.contains(&c.to_ascii_lowercase()))) {
            return Ok(());
        }
        if info.unique_keys.is_empty() {
            return Err(format!("`{table}` has no unique index the engine can read, so nothing bounds the rows a WHERE matches"));
        }
        let shown: Vec<String> = info.unique_keys.iter().map(|k| format!("({})", k.join(", "))).collect();
        Err(format!("the WHERE does not equate every column of a unique key of `{table}` — it has {}", shown.join(", ")))
    }

    /// The columns the WHERE equates to a value: `col = <no column anywhere>` under ANDs, where
    /// the value calls nothing that changes from row to row, or is a subquery that reads nothing
    /// around it; and `col IN (<such a subquery of one row at most>)`.
    fn equated(&self, where_: Option<&Node>) -> HashSet<(i64, String)> {
        let read = |other: &Node| !reads_column(other);
        conjuncts(where_)
            .into_iter()
            .filter(|n| !n.outer_on)
            .flat_map(compared)
            .filter(|(col, value, collation)| col.op == "column" && self.holds_to_one_value(col, value, collation, &read))
            .filter_map(|(col, _, _)| Some((col.cursor, col.column.clone()?)))
            .collect()
    }

    /// Whether `n` calls a function that may give each row another value: one that may give
    /// each call another ([`may_differ`]), or a window call or aggregate, whose value is its
    /// frame's or its group's (`min(1) over (… rows 1 preceding …)` is NULL on the first row and 1
    /// on the next).
    fn calls_volatile(&self, n: &Node) -> bool {
        if n.op == "function" && (n.agg || n.window || n.over) || may_differ(n) {
            return true;
        }
        n.left.as_deref().is_some_and(|x| self.calls_volatile(x)) || n.right.as_deref().is_some_and(|x| self.calls_volatile(x)) || n.list.iter().any(|x| self.calls_volatile(x)) || n.args.iter().any(|x| self.calls_volatile(x))
    }

    /// Whether every evaluation of `n` in one row gives the same value, so that what a test proves
    /// of one evaluation holds of another. SQLite may evaluate a subquery's, a view's or a WITH
    /// query's column again wherever the query around it reads it, having flattened it into that
    /// query or pushed a WHERE term down into it, so `b.v IS NOT NULL` proves nothing of `b.v`
    /// where `v` is `CASE WHEN random() < 0.5 THEN id END`. An expression is stable where it holds
    /// no subquery, which may read another row each time it runs, calls nothing that may give
    /// another value each time ([`may_differ`]), and reads stable columns alone, `scope`
    /// holding their items ([`Self::stable_column`]).
    fn stable(&self, n: &Node, scope: &ScopeStack) -> bool {
        n.select.is_none()
            && !may_differ(n)
            && (n.op != "column" || self.stable_column(n, scope))
            && n.left.iter().chain(&n.right).chain(&n.filter_where).map(|x| &**x).chain(&n.list).chain(&n.args).chain(&n.order_by).chain(&n.partition_by).all(|x| self.stable(x, scope))
    }

    /// Whether a column is one value wherever a row reads it: a table's, a virtual table's and a
    /// table-valued function's, which the row holds; a recursive WITH query's, inside it or out,
    /// since SQLite computes each of its rows once into the queue it reads them back from, and
    /// neither flattens it nor pushes a WHERE term into it; and any other subquery's, view's or
    /// WITH query's where its expression is stable in every arm ([`Self::derived_stable`]). A
    /// column of no item in scope is not.
    fn stable_column(&self, n: &Node, scope: &ScopeStack) -> bool {
        let Some((at, f)) = scope.iter().enumerate().rev().find_map(|(at, froms)| Some((at, froms.iter().find(|f| f.cursor == n.cursor)?))) else { return false };
        match (&f.subquery, usize::try_from(n.index)) {
            (Some(sub), _) if f.cte && reads_itself(sub) => true,
            (Some(sub), Ok(k)) => self.derived_stable(sub, k, &scope[..at]),
            (Some(_), Err(_)) => false,
            (None, _) => true,
        }
    }

    /// Whether column `k` of a subquery, a view or a WITH query that does not read itself is
    /// stable: its expression in every arm, every row of a VALUES, over the arm's own items.
    fn derived_stable(&self, sub: &Sel, k: usize, scope: &[&[From]]) -> bool {
        let key = (sub as *const Sel as usize, k);
        if let Some(found) = self.stable_columns.borrow().get(&key) {
            return *found;
        }
        let stable = sub.arms().all(|arm| {
            let mut inner = scope.to_vec();
            inner.push(&arm.from);
            std::iter::once(arm.columns.get(k).map(|c| &c.expr)).chain(arm.rows.iter().map(|row| row.get(k))).all(|e| e.is_some_and(|e| self.stable(e, &inner)))
        });
        self.stable_columns.borrow_mut().insert(key, stable);
        stable
    }
}

/// Whether comparing key column `col` with `other` leaves the column's values as they are. SQLite
/// applies NUMERIC affinity to both sides where either side's affinity is INTEGER, REAL or NUMERIC,
/// and one side's affinity to both where the other has none, so a TEXT key compared with a number
/// reads '01' and '1' as 1, and a key of no affinity compared with a TEXT side reads 7 as '7'. A
/// numeric key converts nothing it holds: what stays text there is no number.
fn keeps_column(col: &Node, other: &Node) -> bool {
    let numeric = |a: &str| matches!(a, "integer" | "real" | "numeric");
    let none = |a: &str| matches!(a, "blob" | "none");
    numeric(&col.aff) || none(&other.aff) || (col.aff == "text" && other.aff == "text")
}

/// The column an operand reads through casts and unary plus, as SQLite looks for the collation.
fn column_of(n: &Node) -> Option<&Node> {
    match n.op.as_str() {
        "column" => Some(n),
        "cast" | "pos" => n.left.as_deref().and_then(column_of),
        _ => None,
    }
}

/// A string literal's text.
fn literal_text(n: &Node) -> Option<&str> {
    if n.op == "string" { n.value.as_deref() } else { None }
}

/// Values no test tells apart, as branches.
fn whole<'n>(values: impl Iterator<Item = &'n Node>) -> Vec<Branch<'n>> {
    values.map(|value| (Some(value), Vec::new())).collect()
}

/// The arguments of `iif(c1, v1, c2, v2, …, else)` that are its values: each one after a
/// condition, and the last of an odd count, the ELSE.
fn iif_values(count: usize) -> Vec<usize> {
    let mut out: Vec<usize> = (1..count).step_by(2).collect();
    if count >= 3 && count % 2 == 1 {
        out.push(count - 1);
    }
    out
}

/// Whether a call is a window call whose frame always holds the current row, as SQLite resolved
/// it (a named window's frame copied in), with no FILTER. No frame clause is `RANGE BETWEEN
/// UNBOUNDED PRECEDING AND CURRENT ROW`: every row through the current row's last peer, the whole
/// partition without ORDER BY. A frame that starts UNBOUNDED PRECEDING, `n PRECEDING` or at
/// CURRENT ROW and ends at CURRENT ROW, `n FOLLOWING` or UNBOUNDED FOLLOWING holds it in every
/// mode: SQLite refuses a negative offset and, in RANGE mode, finds the current row within any
/// offset of itself, a NULL, an infinity, a text and a blob included (measured on 3.51 and
/// checked by the oracle on the embedded SQLite). A start `n FOLLOWING` or an end `n PRECEDING`
/// can leave the row out, and `EXCLUDE CURRENT ROW` and `EXCLUDE GROUP` do; `EXCLUDE TIES` keeps it.
fn holds_current_row(n: &Node) -> bool {
    let start = matches!(n.frame_start.as_deref(), Some("unbounded" | "preceding" | "current"));
    let end = matches!(n.frame_end.as_deref(), Some("unbounded" | "following" | "current"));
    let exclude = matches!(n.exclude.as_deref(), Some("no" | "ties"));
    n.over && !n.filter && start && end && exclude
}

/// When `total` is NULL: never over integers, but over reals a `1e999` and a `-1e999` add up to
/// NaN, which SQLite gives as NULL.
fn total_nulls(arg: &Fact) -> Nulls {
    if is_integral(&arg.ty) || scalar_name(&arg.ty) == Some(LAX) { Nulls::Never } else { Nulls::Always }
}

/// What a date and time function reads from its time value and modifiers, as SQLite's `isDate`
/// reads them: the one reading of a call's arguments that its type and its nullability both come
/// from.
struct TimeRead {
    /// Whether it always reads them ([`read_time`]).
    always: bool,
    /// Whether `'subsec'` or `'subsecond'`, in any case, holds when the modifiers are read, which
    /// makes `unixepoch` a REAL: set by the time value (the current time, as `'now'` is) or a
    /// modifier, and cleared by a `'utc'` that converts the time, which SQLite reads it afresh
    /// for; `None` where that may go either way. A time value that is no literal is read as no
    /// `'subsec'`.
    subsec: Option<bool>,
}

/// Whether SQLite reads a text as `'subsec'`, which it compares in any case and untrimmed.
fn is_subsec(text: &str) -> bool {
    text.eq_ignore_ascii_case("subsec") || text.eq_ignore_ascii_case("subsecond")
}

/// What a date and time function reads from its arguments ([`TimeRead`]). It always reads them
/// unless SQLite gives NULL: for a time value it cannot read (`date('not a date')`), one outside
/// the julian days 0 to 5373484 it reads (`date(-1)`, `datetime(1e18, 'unixepoch')`), and a
/// modifier that fails (`'weekday 7'`, `'unixepoch'` after a text value) or moves the time out of
/// that range. So it always does only for no time value (the current time), the current time
/// (`'now'` or `'subsec'` in any case, or `current_timestamp`, `current_date` or `current_time`)
/// moved less than a thousand years, or a number literal (a julian day, or a unix time read by a
/// first `'unixepoch'`) whose modifiers keep it in range; and only for literal modifiers that
/// cannot fail on it.
fn read_time(args: &[Node]) -> TimeRead {
    let mut subsec = Some(args.first().and_then(literal_text).is_some_and(is_subsec));
    for m in args.iter().skip(1) {
        subsec = match literal_text(m) {
            Some(m) if is_subsec(m) => Some(true),
            // `'utc'` converts a time not known to be UTC, after `'localtime'` or on SQLite before
            // 3.46.0 the current time too, and the time it converts to has no `'subsec'`.
            Some(m) if m.eq_ignore_ascii_case("utc") => subsec.filter(|s| !s),
            Some(_) => subsec,
            // A modifier that is no literal may be either.
            None => None,
        };
    }
    TimeRead { always: always_reads(args), subsec }
}

/// Whether a date and time function always reads its time value and modifiers ([`read_time`]).
fn always_reads(args: &[Node]) -> bool {
    let Some((value, modifiers)) = args.split_first() else { return true };
    let now = literal_text(value).is_some_and(|v| v.eq_ignore_ascii_case("now") || is_subsec(v))
        || (value.op == "function" && value.args.is_empty() && matches!(value.name.as_deref(), Some("current_timestamp" | "current_date" | "current_time")));
    let number = if matches!(value.op.as_str(), "integer" | "float") { value.value.as_deref().and_then(|v| v.parse::<f64>().ok()).filter(|v| v.is_finite()) } else { None };
    let mut modifiers = modifiers.iter().map(literal_text).peekable();
    let julian_day = match number {
        Some(v) if modifiers.peek().is_some_and(|m| m.is_some_and(|m| m.eq_ignore_ascii_case("unixepoch"))) => {
            modifiers.next();
            v / 86_400.0 + 2_440_587.5
        }
        Some(v) => v,
        None if now => 0.0,
        None => return false,
    };
    // The days the modifiers may move the time by, each at most.
    let mut days = 0.0;
    for m in modifiers {
        let Some(m) = m else { return false };
        let m = m.to_ascii_lowercase();
        days += match m.as_str() {
            "subsec" | "subsecond" => 0.0,
            // `ceiling` and `floor` are new in 3.46.0, and NULL before it (libSQL's 3.45.1).
            "localtime" | "utc" => 1.0,
            "start of day" | "start of month" | "start of year" => 366.0,
            _ if m.len() == 9 && m.starts_with("weekday ") && matches!(m.as_bytes()[8], b'0'..=b'6') => 7.0,
            _ => match shift_days(&m) {
                Some(d) => d,
                None => return false,
            },
        };
    }
    if now {
        days < 365_000.0
    } else {
        // With a margin for the rounding of months and years.
        let margin = if days > 0.0 { days + 400.0 } else { 0.0 };
        julian_day - margin >= 0.0 && julian_day + margin < 5_373_484.0
    }
}

/// How far a modifier `±N unit` (`'+7 days'`, `'-1.5 hours'`) moves a time, in days at most, as
/// SQLite spells one: a number, spaces, and a unit, with or without its plural `s`.
fn shift_days(m: &str) -> Option<f64> {
    let (number, unit) = m.split_once(' ')?;
    let unit = unit.trim_start_matches(' ');
    let unit = unit.strip_suffix('s').unwrap_or(unit);
    let days = match unit {
        "second" => 1.0 / 86_400.0,
        "minute" => 1.0 / 1_440.0,
        "hour" => 1.0 / 24.0,
        "day" => 1.0,
        "month" => 31.0,
        "year" => 366.0,
        _ => return None,
    };
    let digits = number.strip_prefix(['+', '-']).unwrap_or(number);
    let (whole, fraction) = digits.split_once('.').unwrap_or((digits, "0"));
    let all_digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if !all_digits(whole) || !all_digits(fraction) {
        return None;
    }
    Some(digits.parse::<f64>().ok()? * days)
}

/// Whether `printf` with this format writes a character whatever its arguments are. SQLite gives
/// NULL where it wrote none, as for an empty format, and stops at a conversion it does not know
/// (`printf('%T')` is NULL, `printf('a%T')` is 'a'), so a character of the format itself or a `%%`
/// must come before any such conversion. The directive is read as SQLite's `sqlite3_str_vappendf`
/// reads it: flags, a width, a precision and a length, in that loop's order.
fn printf_writes(format: &str) -> bool {
    let b = format.as_bytes();
    let at = |i: usize| b.get(i).copied().unwrap_or(0);
    let mut i = 0;
    loop {
        match at(i) {
            0 => return false,
            b'%' => {}
            _ => return true,
        }
        i += 1;
        // A `%` that ends the format is written as it is.
        if at(i) == 0 {
            return true;
        }
        let mut c = at(i);
        loop {
            match c {
                b'-' | b'+' | b' ' | b'#' | b'!' | b'0' | b',' => {}
                b'l' => {
                    i += 1;
                    if at(i) == b'l' {
                        i += 1;
                    }
                    c = at(i);
                    break;
                }
                b'1'..=b'9' => {
                    while at(i + 1).is_ascii_digit() {
                        i += 1;
                    }
                    if !matches!(at(i + 1), b'.' | b'l') {
                        i += 1;
                        c = at(i);
                        break;
                    }
                }
                b'*' => {
                    if !matches!(at(i + 1), b'.' | b'l') {
                        i += 1;
                        c = at(i);
                        break;
                    }
                }
                b'.' => {
                    i += 1;
                    if at(i) == b'*' {
                        i += 1;
                    } else {
                        while at(i).is_ascii_digit() {
                            i += 1;
                        }
                    }
                    if at(i) != b'l' {
                        c = at(i);
                        break;
                    }
                    i -= 1;
                }
                _ => break,
            }
            i += 1;
            c = at(i);
            if c == 0 {
                break;
            }
        }
        match c {
            b'%' => return true,
            // `T` and `S` are SQLite's own, which a SQL call cannot use: it stops there.
            b's' | b'E' | b'u' | b'G' | b'w' | b'x' | b'c' | b'z' | b'd' | b'e' | b'f' | b'g' | b'Q' | b'i' | b'X' | b'n' | b'o' | b'p' | b'q' | b'r' => i += 1,
            _ => return false,
        }
    }
}

/// Whether every conversion of a `strftime` format is one SQLite knows; any other makes it NULL,
/// as does a `%` that ends the format. `%G`, `%g`, `%U` and `%V` are left out: they are new in
/// 3.46.0, and before it (libSQL and Turso run 3.45.1) they make the call NULL.
fn strftime_format(format: &str) -> bool {
    let mut bytes = format.bytes();
    while let Some(b) = bytes.next() {
        if b == b'%' && !bytes.next().is_some_and(|c| b"deFfHkIljJmMpPRsSTuwWY%".contains(&c)) {
            return false;
        }
    }
    true
}

/// The function a sqlean alias stands for, as the extensions Turso Cloud loads register both:
/// `math_floor` is `floor`, `fuzzy_leven` is `levenshtein`, `stats_p90` is `percentile_90`.
fn sqlean_alias(name: &str) -> &str {
    match name {
        "fuzzy_caver" => "caverphone",
        "fuzzy_damlev" => "dlevenshtein",
        "fuzzy_editdist" => "edit_distance",
        "fuzzy_hamming" => "hamming",
        "fuzzy_jarowin" => "jaro_winkler",
        "fuzzy_leven" => "levenshtein",
        "fuzzy_osadist" => "osa_distance",
        "fuzzy_phonetic" => "phonetic_hash",
        "fuzzy_rsoundex" => "rsoundex",
        "fuzzy_script" => "script_code",
        "fuzzy_soundex" => "soundex",
        "fuzzy_translit" => "translit",
        "stats_median" => "median",
        "stats_perc" => "percentile",
        "stats_p25" => "percentile_25",
        "stats_p75" => "percentile_75",
        "stats_p90" => "percentile_90",
        "stats_p95" => "percentile_95",
        "stats_p99" => "percentile_99",
        "stats_stddev" => "stddev",
        "stats_stddev_pop" => "stddev_pop",
        "stats_stddev_samp" => "stddev_samp",
        "stats_var" => "variance",
        "stats_var_pop" => "var_pop",
        "stats_var_samp" => "var_samp",
        _ => match name.strip_prefix("crypto_").or_else(|| name.strip_prefix("math_")) {
            Some(base @ ("md5" | "sha1" | "sha256" | "sha384" | "sha512" | "blake3" | "encode" | "decode")) if name.starts_with("crypto_") => base,
            Some(
                base @ ("acos" | "acosh" | "asin" | "asinh" | "atan" | "atan2" | "atanh" | "ceil" | "cos" | "cosh" | "degrees" | "exp" | "floor" | "ln" | "log" | "log10" | "log2" | "mod" | "pi"
                | "pow" | "radians" | "round" | "sin" | "sinh" | "sqrt" | "tan" | "tanh" | "trunc"),
            ) if name.starts_with("math_") => base,
            _ => name,
        },
    }
}

/// Whether `n` is a call of a function that may give each call another value, in one row: any
/// scalar call but one whose value turns on its arguments alone ([`Node::pure`], as SQLite's own
/// flags say of the function it resolved to). So `random()`, `changes()`, a date or time function
/// (SQLite reads `'now'` again at each step), and a function the host registers, under its own name
/// or a built-in's. An aggregate's value is its group's and a window call's its row's, each
/// computed once.
fn may_differ(n: &Node) -> bool {
    n.op == "function" && !n.agg && !n.window && !n.over && !n.pure
}

/// An integer literal's value.
/// Whether a WHERE or ON term holds whatever the rows: TRUE, a nonzero integer, or two equal
/// integers compared (`1 = 1`).
fn always_holds(t: &Node) -> bool {
    match (t.op.as_str(), t.left.as_deref().and_then(integer), t.right.as_deref().and_then(integer)) {
        ("=", Some(l), Some(r)) => l == r,
        ("truefalse", ..) => t.value.as_deref().is_some_and(|v| v.eq_ignore_ascii_case("true")),
        _ => integer(t).is_some_and(|n| n != 0),
    }
}

fn integer(n: &Node) -> Option<i64> {
    if n.op == "integer" { n.value.as_deref().and_then(|v| v.parse().ok()) } else { None }
}

/// Whether SQLite reads an integer literal as an INTEGER: a decimal one that fits in 64 bits, or
/// any hexadecimal one, since one past 64 bits is an error. A decimal one past 2^63 - 1 is a REAL.
/// Its digit separators are gone from its text, and leading zeros do not count.
fn integer_literal_fits(n: &Node) -> bool {
    n.value.as_deref().is_none_or(|v| v.starts_with("0x") || v.starts_with("0X") || v.parse::<i64>().is_ok())
}

/// Whether a node is the decimal integer literal 2^63.
fn is_two_to_the_63(n: &Node) -> bool {
    n.op == "integer" && n.value.as_deref().and_then(|v| v.parse::<u64>().ok()) == Some(1 << 63)
}

/// The terms of a condition's top-level `AND`.
fn conjuncts(n: Option<&Node>) -> Vec<&Node> {
    let mut out = Vec::new();
    let mut stack: Vec<&Node> = n.into_iter().collect();
    while let Some(n) = stack.pop() {
        if n.op == "and" {
            stack.extend(n.left.as_deref());
            stack.extend(n.right.as_deref());
        } else {
            out.push(n);
        }
    }
    out
}

/// What a determined item of a FROM is to a value that reads it.
#[derive(Clone, Copy, PartialEq)]
enum Fixed {
    /// Not determined.
    No,
    /// One row, and a row of NULLs beside those rows of a LEFT JOIN's left side its ON finds none for.
    OrNull,
    /// The same row, or the same row of NULLs, in every row.
    Yes,
}

/// Whether a WHERE's term is TRUE of every row a SELECT of `from` returns: one of an outer join's ON
/// is not, nor one of an inner join's before a RIGHT or FULL JOIN, which adds rows of NULLs to what it
/// kept.
fn filters(t: &Node, from: &[From]) -> bool {
    !t.outer_on && !(t.inner_on && from.iter().rev().take_while(|f| f.cursor != t.join).any(|f| f.right))
}

/// Whether a WHERE's term is of the ON of the outer join that joins item `f`.
fn own_outer(t: &Node, f: &From) -> bool {
    t.outer_on && t.join == f.cursor
}

/// The cursors an expression reads, or `None` when it holds a subquery, whose reads the walk
/// does not place.
fn cursors(n: &Node) -> Option<Vec<i64>> {
    if n.select.is_some() {
        return None;
    }
    let mut out = Vec::new();
    if n.op == "column" {
        out.push(n.cursor);
    }
    for child in n.left.iter().chain(n.right.iter()).map(|b| b.as_ref()).chain(n.list.iter()).chain(n.args.iter()) {
        out.extend(cursors(child)?);
    }
    Some(out)
}

/// The type of `a op b` for `+`, `-`, `*`, `/`, `%`: two integers give an integer (a REAL where
/// it passes 64 bits, [`overflowing`]), or a REAL where an operand may be one ([`LAX`], a 64-bit
/// column's), and a REAL on either side a REAL.
/// Each side is converted to a number first, so where neither is a REAL and one may hold text
/// (`s + 0`), or either storage class, the result is either.
fn arithmetic(l: &Ty, r: &Ty) -> Ty {
    match (scalar_name(l), scalar_name(r)) {
        (Some("integer"), Some("integer")) => Ty::Scalar { name: "integer".into() },
        (Some("integer" | "int8" | WIDE | LAX), Some("integer" | "int8" | WIDE | LAX)) => Ty::Scalar { name: LAX.into() },
        (Some("real"), _) | (_, Some("real")) => Ty::Scalar { name: "real".into() },
        _ => Ty::Scalar { name: "number".into() },
    }
}

/// An INTEGER's `+`, `-`, `*` or `/`, or its minus, where it may pass 64 bits: SQLite gives a REAL
/// there (`9223372036854775807 + 1` is 9.22337203685478e+18, and so are `-(-9223372036854775808)`
/// and `-9223372036854775808 / -1`), so the result is an INTEGER that may be a REAL ([`LAX`]). Of
/// literals alone, the result is worked out, and stays an INTEGER where it fits.
fn overflowing(n: &Node, ty: Ty) -> Ty {
    if scalar_name(&ty) != Some("integer") || folded(n).is_some() {
        return ty;
    }
    Ty::Scalar { name: LAX.into() }
}

/// An INTEGER the statement writes, as a literal or literals folded ([`folded`]), is that INTEGER,
/// [`WIDE`] where a JavaScript number cannot hold it exactly, past ±(2^53 − 1): `9007199254740993`
/// and `-9007199254740993` come back BigInts.
fn wide(n: &Node, fact: Fact) -> Fact {
    const SAFE: u64 = (1 << 53) - 1;
    match folded(n) {
        Some(v) => Fact { ty: Ty::Scalar { name: if v.unsigned_abs() > SAFE { WIDE } else { "integer" }.into() }, ..fact },
        None => fact,
    }
}

/// The value of an expression of integer literals alone, where every step fits 64 bits. A
/// hexadecimal literal is the 64-bit two's complement integer its digits write, and the literal
/// 2^63 under a minus is the least INTEGER, as SQLite reads them.
fn folded(n: &Node) -> Option<i64> {
    let side = |x: &Option<Box<Node>>| x.as_deref().and_then(folded);
    match n.op.as_str() {
        "integer" => {
            let v = n.value.as_deref()?;
            match v.strip_prefix("0x").or_else(|| v.strip_prefix("0X")) {
                Some(hex) => u64::from_str_radix(hex, 16).ok().map(|bits| bits as i64),
                None => v.parse::<i64>().ok(),
            }
        }
        "neg" if n.left.as_deref().is_some_and(is_two_to_the_63) => Some(i64::MIN),
        "pos" => side(&n.left),
        "neg" => side(&n.left)?.checked_neg(),
        "+" => side(&n.left)?.checked_add(side(&n.right)?),
        "-" => side(&n.left)?.checked_sub(side(&n.right)?),
        "*" => side(&n.left)?.checked_mul(side(&n.right)?),
        "/" => side(&n.left)?.checked_div(side(&n.right).filter(|d| *d != 0)?),
        _ => None,
    }
}

/// Whether a node of this operator sits anywhere in `n`.
fn has_op(n: &Node, op: &str) -> bool {
    n.op == op || n.left.as_deref().is_some_and(|x| has_op(x, op)) || n.right.as_deref().is_some_and(|x| has_op(x, op)) || n.list.iter().any(|x| has_op(x, op)) || n.args.iter().any(|x| has_op(x, op))
}

/// Whether an expression holds an aggregate call outside its subqueries, one with a FILTER
/// included.
fn holds_aggregate(n: &Node) -> bool {
    (n.op == "function" && n.agg && !n.over) || n.left.iter().chain(&n.right).any(|x| holds_aggregate(x)) || n.list.iter().chain(&n.args).any(holds_aggregate)
}

/// Whether `n` is a scalar subquery that reads nothing of the statement around it: one value for
/// every row, since SQLite runs such a subquery once per statement (`OP_Once`) and takes its first
/// row, or NULL for none. A COLLATE inside it leaves a comparison with it alone: SQLite reads no
/// collation off a subquery.
/// What a WHERE term compares an operand with, pair by pair, each pair with the collation SQLite
/// compares it under (`sqlite3BinaryCompareCollSeq`: the left operand's column's, else the
/// right's): `a = b` either way round; a row field by field, `(a, b) = (x, y)`, each field
/// against the value at its place; a row against a subquery's row, `(a, b) = (SELECT x, y …)`;
/// and `a IN (SELECT x …)` or `(a, b) IN (SELECT x, y …)`, each field against the subquery's
/// column at its place.
enum Compared<'n> {
    Value(&'n Node),
    /// Column `at` of a subquery whose row is `count` values wide, compared by `=`.
    Field(&'n Sel, usize, usize),
    /// Column `at` of a subquery an IN reads, `count` values wide.
    In(&'n Sel, usize, usize),
}

fn compared(t: &Node) -> Vec<(&Node, Compared<'_>, &str)> {
    fn collation<'n>(left: &'n Node, right: Option<&'n Node>) -> &'n str {
        column_of(left).or_else(|| right.and_then(column_of)).and_then(|c| c.coll.as_deref()).unwrap_or("BINARY")
    }
    fn fields(n: &Node) -> Vec<&Node> {
        if n.op == "vector" { n.list.iter().collect() } else { vec![n] }
    }
    match (t.op.as_str(), t.left.as_deref(), t.right.as_deref(), t.select.as_deref()) {
        ("in", Some(left), _, Some(sub)) => {
            let fields = fields(left);
            let count = fields.len();
            fields.into_iter().enumerate().map(|(at, field)| (field, Compared::In(sub, at, count), collation(field, None))).collect()
        }
        ("=", Some(l), Some(r), _) if l.op == "vector" && r.op == "vector" => match l.list.len() == r.list.len() {
            true => l.list.iter().zip(&r.list).flat_map(|(a, b)| [(a, Compared::Value(b), collation(a, Some(b))), (b, Compared::Value(a), collation(a, Some(b)))]).collect(),
            false => Vec::new(),
        },
        ("=", Some(l), Some(r), _) if l.op == "vector" && r.op == "select" => match r.select.as_deref() {
            Some(sub) => l.list.iter().enumerate().map(|(at, field)| (field, Compared::Field(sub, at, l.list.len()), collation(field, None))).collect(),
            None => Vec::new(),
        },
        ("=", Some(l), Some(r), _) if l.op != "vector" && r.op != "vector" => vec![(l, Compared::Value(r), collation(l, Some(r))), (r, Compared::Value(l), collation(l, Some(r)))],
        _ => Vec::new(),
    }
}

fn scalar_subquery_value(n: &Node) -> bool {
    n.op == "select" && n.select.as_deref().is_some_and(self_contained)
}

/// Whether `found` holds of any expression of a SELECT, at any depth: its subqueries', its FROM
/// items' and its set operation's arms' included.
fn select_calls(sel: &Sel, found: &dyn Fn(&Node) -> bool) -> bool {
    sel.arms().any(|sel| clauses_call(sel, found) || sel.columns.iter().map(|c| &c.expr).chain(sel.rows.iter().flatten()).any(|n| node_calls(n, found)))
}

/// [`select_calls`], of one arm's clauses but its select list: what chooses its rows, not their values.
fn clauses_call(sel: &Sel, found: &dyn Fn(&Node) -> bool) -> bool {
    sel.from.iter().any(|f| f.args.iter().chain(f.on.iter()).any(|n| node_calls(n, found)) || f.subquery.as_deref().is_some_and(|s| select_calls(s, found)))
        || sel.where_.iter().chain(&sel.group_by).chain(sel.having.iter()).chain(&sel.order_by).chain(sel.limit.iter()).chain(sel.offset.iter()).any(|n| node_calls(n, found))
}

/// Whether a COLLATE stands anywhere in an expression, outside its subqueries.
fn collates(n: &Node) -> bool {
    n.op == "collate" || n.left.iter().chain(&n.right).map(|x| &**x).chain(&n.list).chain(&n.args).any(collates)
}

/// [`select_calls`], of an expression.
fn node_calls(n: &Node, found: &dyn Fn(&Node) -> bool) -> bool {
    found(n)
        || n.left.iter().chain(n.right.iter()).chain(n.filter_where.iter()).any(|b| node_calls(b, found))
        || n.list.iter().chain(&n.args).chain(&n.order_by).chain(&n.partition_by).any(|c| node_calls(c, found))
        || n.select.as_deref().is_some_and(|s| select_calls(s, found))
}

/// Whether a SELECT reads only columns of its own FROM items, at any depth: none of a query around
/// it, which would make it correlated.
fn self_contained(sel: &Sel) -> bool {
    fn select(sel: &Sel, own: &mut HashSet<i64>, read: &mut Vec<i64>) {
        for sel in sel.arms() {
            for f in &sel.from {
                own.insert(f.cursor);
                f.args.iter().chain(f.on.iter()).for_each(|n| node(n, own, read));
                if let Some(sub) = &f.subquery {
                    select(sub, own, read);
                }
            }
            sel.columns.iter().map(|c| &c.expr).chain(sel.rows.iter().flatten()).chain(sel.where_.iter()).chain(&sel.group_by).chain(sel.having.iter()).chain(&sel.order_by).chain(sel.limit.iter()).chain(sel.offset.iter()).for_each(|n| node(n, own, read));
        }
    }
    fn node(n: &Node, own: &mut HashSet<i64>, read: &mut Vec<i64>) {
        if n.op == "column" {
            read.push(n.cursor);
        }
        n.left.iter().chain(n.right.iter()).chain(n.filter_where.iter()).map(|b| b.as_ref()).chain(&n.list).chain(&n.args).chain(&n.order_by).chain(&n.partition_by).for_each(|c| node(c, own, read));
        if let Some(sub) = &n.select {
            select(sub, own, read);
        }
    }
    let (mut own, mut read) = (HashSet::new(), Vec::new());
    select(sel, &mut own, &mut read);
    read.iter().all(|c| own.contains(c))
}

/// Whether an expression reads any column, at any depth (a subquery's columns included).
fn reads_column(n: &Node) -> bool {
    if n.op == "column" {
        return true;
    }
    n.left.as_deref().is_some_and(reads_column) || n.right.as_deref().is_some_and(reads_column) || n.list.iter().any(reads_column) || n.args.iter().any(reads_column) || n.select.is_some()
}

/// The type the context an expression stands in gives its operand, when it gives one.
fn is_vector(n: &Option<Box<Node>>) -> bool {
    n.as_deref().is_some_and(|n| n.op == "vector")
}

fn outer_type(ctx: &Ctx) -> Ctx {
    match ctx {
        Ctx::Typed(Some(f)) => Ctx::Typed(Some(f.clone())),
        _ => Ctx::None,
    }
}

/// The argument position of a slot (0 for any other slot).
fn i_of(slot: Position) -> usize {
    match slot {
        Position::Arg(i) => i,
        _ => 0,
    }
}

/// The type SQLite's analysis gives a column declared as a structured parameter's member is
/// written, where its describe of the expansion says less: a BOOLEAN, which the expansion's cast
/// gives NUMERIC affinity, named by its declaration as a column declared so is, and one of NUMERIC
/// affinity an insert writes straight to its column (`inserted`), which nothing casts: it is what the
/// column stores. None for every other type.
pub(crate) fn member_type(written: &str, inserted: bool) -> Option<Type> {
    if is_boolean_declared(written) {
        return Some(stored("numeric").named(written.trim()));
    }
    (inserted && affinity(written) == "numeric").then(|| stored("numeric").named("NUMERIC"))
}

/// Whether a column's declared type is `BOOLEAN` or `BOOL`, in any case.
fn is_boolean_declared(declared: &str) -> bool {
    let d = declared.trim();
    d.eq_ignore_ascii_case("boolean") || d.eq_ignore_ascii_case("bool")
}

/// SQLite's five affinity rules over a declared type.
pub fn affinity(declared: &str) -> &'static str {
    let d = declared.to_ascii_uppercase();
    if d.contains("INT") {
        "integer"
    } else if d.contains("CHAR") || d.contains("CLOB") || d.contains("TEXT") {
        "text"
    } else if d.contains("BLOB") || d.is_empty() {
        "blob"
    } else if d.contains("REAL") || d.contains("FLOA") || d.contains("DOUB") {
        "real"
    } else {
        "numeric"
    }
}

/// A parameter's context while walking.
#[derive(Clone)]
enum Ctx {
    Typed(Option<Fact>),
    /// A row value's place: element i takes fact i (`(created_at, id) < (:created_at, :id)`).
    Row(Vec<Option<Fact>>),
    Bool,
    None,
}

#[derive(Clone, Copy)]
enum Position {
    Left,
    Right,
    List(usize),
    Arg(usize),
}

#[cfg(test)]
mod tests {
    use super::*;

    std::thread_local! {
        /// How many times [`Analyzer::exactly_one`] and [`Analyzer::at_most_one`] ran their proof.
        pub(super) static PROOFS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        /// How many times [`Analyzer::select_column`] worked out a column.
        pub(super) static COLUMNS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    #[test]
    fn each_select_is_proved_once_however_deep_it_nests() {
        // Without the cache, 12 levels cost thousands of proofs, where the bound below allows 26.
        let nest = |root: &str, wrap: &dyn Fn(&str) -> String| (0..12).fold(root.to_string(), |q, _| wrap(&q));
        let derived = |q: &str| format!("select * from ({q}) t");
        let left_join = |q: &str| format!("select b.* from (select 1 as one) a left join ({q}) b on true");
        let with = (1..=12).fold("with c0 as (select count(*) as n from users)".to_string(), |q, i| format!("{q}, c{i} as (select n from c{})", i - 1)) + " select n from c12";
        for (sql, cardinality) in [
            (nest("select count(*) as n from users", &derived), "one"),
            (nest("select id from users where id = :id", &derived), "at_most_one"),
            (nest("select id from users", &derived), "many"),
            (with, "one"),
            (nest("select count(*) as n from users", &left_join), "one"),
            (nest("select id from users where id = :id", &left_join), "one"),
            (nest("select id from users", &left_join), "many"),
        ] {
            // The analysis runs on the engine's thread, whose counter is its own: read it there.
            let (found, proofs) = crate::stack::run(|| {
                PROOFS.set(0);
                (analysis(&sql).cardinality, PROOFS.get())
            });
            assert_eq!(found, cardinality, "{sql}");
            // Each SELECT is proved once to return exactly one row and once to return one at most.
            assert!(proofs > 0 && proofs <= 2 * sql.matches("select").count(), "{proofs} proofs: {sql}");
        }
    }

    #[test]
    fn each_column_of_a_chain_of_with_queries_is_worked_out_once_however_often_it_is_read() {
        // Each query's columns read two or three of the one before: worked out again at each read,
        // 13 of them work out the first one's columns over a million times.
        let ddl = vec!["create table invoices (id integer primary key, qty integer not null, acct integer not null, grp integer)".to_string()];
        let first = "with recursive c0 as (select id, qty as a, grp as b, acct as c from invoices)".to_string();
        let chain = (1..=13).fold(first, |q, i| format!("{q}, c{i} as materialized (select id, a + b + c as a, a + b as b, b + c as c from c{})", i - 1));
        // Each reads its column inside its aggregate and beside it, where it is NULL over no rows.
        let lone = (1..=13).fold("with c0 as (select qty as a from invoices)".to_string(), |q, i| format!("{q}, c{i} as (select max(a) + a as a from c{})", i - 1));
        for (sql, typed) in [
            (format!("{lone} select a from c13"), "a: number | null"),
            (format!("{chain} select * from c13"), "id: number; a: number | null; b: number | null; c: number | null"),
            // Read by a query that aggregates with no GROUP BY, which returns a row over none.
            (format!("{chain} select count(*) as n, (select max(x.a) from c13 x) as top from invoices"), "n: number; top: number | null"),
            // Read by a recursive WITH query, which is typed again under each assumption.
            (format!("{chain}, steps(k, v) as (select 1, a from c13 union all select k + 1, v + x.a from steps cross join c13 x where k < 3) select max(v) as top from steps"), "top: number | null"),
        ] {
            // The analysis runs on the engine's thread, whose counter is its own: read it there.
            let (found, columns) = crate::stack::run(|| {
                COLUMNS.set(0);
                (shown(&analyze_ddl(&sql, &ddl, &Extras::default()).analysis), COLUMNS.get())
            });
            assert_eq!(found, typed, "{sql}");
            // Each column of each SELECT once in each of the analysis's passes and rounds.
            assert!(columns <= 20 * sql.matches("select").count(), "{columns} columns worked out: {sql}");
        }
    }

    #[test]
    fn a_column_of_the_row_returning_reads_is_no_from_items() {
        // SQLite numbers the row's columns by the registers that hold them and a subquery's FROM
        // items by their cursors, which count up apart: some column here has the view's number.
        let ddl = vec![
            format!("create table notes (id integer primary key, {}) strict", (0..8).map(|k| format!("t{k} text")).collect::<Vec<_>>().join(", ")),
            "create table counts (n integer not null) strict".to_string(),
            format!("create view totals as select {} from counts", (0..12).map(|k| format!("n + {k} as n{k}")).collect::<Vec<_>>().join(", ")),
        ];
        for write in ["insert into notes (t0) values ('a')", "update notes set t0 = 'a' where id = 1", "delete from notes where id = 1", "insert into notes (id, t0) values (1, 'a') on conflict (id) do update set t0 = 'b'"] {
            for k in 0..8 {
                for before in 0..4 {
                    let sql = format!("{write} returning {}(select json_array(t{k}) from totals where n0 = id) as doc", "(select max(n) from counts), ".repeat(before));
                    let found = analyze_ddl(&sql, &ddl, &Extras::default()).analysis;
                    assert_eq!(ts(&found.columns[before].ty, false), if k == 0 && !write.starts_with("delete") { "[string]" } else { "[string | null]" }, "{sql}");
                }
            }
        }
    }

    #[test]
    fn a_row_assigned_fewer_values_than_columns_is_the_database_s_error() {
        let ddl = vec!["create table t1 (a integer primary key, b, c, d)".to_string(), "create table t2 (w, x, y)".to_string()];
        for sql in ["update t1 set (b, c, d) = (select x, y from t2 where w = a)", "update t1 set (a, a, a, b) = (select 99, 100)"] {
            let a = analyze_ddl(sql, &ddl, &Extras::default()).analysis;
            assert!(!a.diagnostics.is_empty(), "{sql}: {a:?}");
        }
    }

    fn ddl() -> Vec<String> {
        vec![
            "create table users (id integer primary key, name text not null, email text unique, score real, avatar blob, created_at text not null default current_timestamp)".to_string(),
            "create table posts (id integer primary key, user_id integer not null references users(id), title text not null, body text)".to_string(),
        ]
    }

    fn analysis(sql: &str) -> Analysis {
        analyze_ddl(sql, &ddl(), &Extras::default()).analysis
    }

    /// The analysis of `sql`, a statement as the structured pass hands it on, with `names` cast to
    /// `nullable(…)`.
    fn marked(sql: &str, ddl: &[String], names: &[&str]) -> Analysis {
        let names: Vec<String> = names.iter().map(|n| n.to_string()).collect();
        run(sql, &lex::lex(sql, Dialect::Sqlite).unwrap(), ddl, &Extras::default(), &names).analysis
    }

    #[test]
    fn the_facts_are_read_for_every_table_the_statement_names_and_no_with_query() {
        let mut schema = ddl();
        schema.push("create table tags (id integer primary key, post_id integer)".into());
        schema.push("create view titles as select title from posts".into());
        let tables = |sql: &str| {
            let a = analyze_ddl(sql, &schema, &Extras::default()).analysis;
            assert!(a.diagnostics.is_empty(), "{sql}: {:?}", a.diagnostics);
            let mut t = a.tables.expect("the tree names its tables");
            t.read.sort();
            t.read.dedup();
            (t.read, t.write)
        };
        let names = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(tables("select u.id, (select count(*) from posts p where p.user_id = u.id) as n from USERS u where exists (select 1 from tags t where t.id = u.id)"), (names(&["posts", "tags", "users"]), vec![]));
        // A WITH query is no table, and a view is named, not what it reads.
        assert_eq!(tables("with recent as (select user_id from posts) select title from titles join recent on true"), (names(&["posts", "titles"]), vec![]));
        assert_eq!(tables("select value from json_each('[1]')"), (vec![], vec![]));
        assert_eq!(tables("select s.n from (select count(*) as n from posts) s join titles on true"), (names(&["posts", "titles"]), vec![]));
        assert_eq!(tables("update users set score = (with recursive c(n) as (select 1 union all select n + 1 from c where n < 3) select count(*) from c)"), (vec![], names(&["users"])));
        // What an INSERT, an UPDATE and a DELETE write, and the tables they read.
        assert_eq!(tables("insert into tags (post_id) select id from posts"), (names(&["posts"]), names(&["tags"])));
        assert_eq!(tables("update users set name = (select max(title) from posts) where id = 1"), (names(&["posts"]), names(&["users"])));
        assert_eq!(tables("delete from users where id in (select user_id from posts)"), (names(&["posts"]), names(&["users"])));
    }

    #[test]
    fn a_key_declared_on_conflict_replace_is_read_from_sqlite_s_parse_however_the_ddl_spells_it() {
        let replaces = |clause: &str| {
            let ddl = vec![format!("create table p (id integer primary key, email text {clause})")];
            let t = tree::analyze(&ddl, "insert into p (email) values (?1)", "insert into p (email) values (?)", &[], None).expect("the tree parses");
            assert!(t.error.is_none(), "{clause}: {:?}", t.error);
            t.tables["p"].replaces
        };
        for clause in ["unique on conflict replace", "unique on conflict\n  replace", "UNIQUE On Conflict RePlace", "unique on /* the old row goes */ conflict -- and is deleted\n replace"] {
            assert!(replaces(clause), "{clause}");
        }
        // A NOT NULL's REPLACE writes the column's default, and deletes no row.
        for clause in ["unique", "not null on conflict replace default '' unique", "unique on conflict ignore"] {
            assert!(!replaces(clause), "{clause}");
        }
    }

    #[test]
    fn the_schema_replay_reaches_no_file_and_sets_no_pragma() {
        // A row of sqlite_schema may hold more than one statement: SQLite loads the first, and the
        // replay runs the text whole.
        let dir = std::env::temp_dir().join(format!("reylo-sqlite-replay-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (attached, vacuumed) = (dir.join("attached.db"), dir.join("vacuumed.db"));
        let ddl = vec![
            format!("create table t (a integer not null); attach '{}' as x; create table x.y (z)", attached.display()),
            format!("create table u (b); vacuum into '{}'", vacuumed.display()),
            "create table v (c); pragma hard_heap_limit = 1; create table w (d)".to_string(),
        ];
        // What each row made before the refused statement is there.
        let a = analyze_ddl("select a, b, c from t, u, v", &ddl, &Extras::default()).analysis;
        assert!(a.diagnostics.is_empty(), "{:?}", a.diagnostics);
        assert!(!attached.exists() && !vacuumed.exists());
        // A refused statement ends its row's replay, which every statement that fails on what it
        // would have made says, the replay kept from the statement before included.
        for _ in 0..2 {
            let refused = analyze_ddl("select d from w", &ddl, &Extras::default()).analysis;
            let messages: Vec<&str> = refused.diagnostics.iter().map(|d| d.message.as_str()).collect();
            assert_eq!(messages.first(), Some(&"no such table: w"), "{messages:?}");
            assert!(messages.contains(&"The schema replay skipped statement 1: not authorized"), "{messages:?}");
            assert!(messages.contains(&"The schema replay skipped statement 3: not authorized"), "{messages:?}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_table_of_a_with_querys_name_is_read_outside_its_scope() {
        // SQLite resolves each name where it stands: a WITH query of a subquery hides `users` in
        // that subquery alone, and a recursive one's read of itself is no table.
        let read = |sql: &str| {
            let t = tree::analyze(&ddl(), sql, sql, &[], None).expect("the tree parses");
            assert!(t.error.is_none(), "{sql}: {:?}", t.error);
            let mut tables = tables(&t).read;
            tables.sort();
            let named = match crate::capabilities::of_statement(&t).0.tables {
                crate::types::CapabilityTables::Named(named) => named.into_keys().collect::<Vec<_>>(),
                other => panic!("{other:?}"),
            };
            assert_eq!(named, tables, "{sql}");
            tables
        };
        assert_eq!(read("select u.id from users u join (with users as (select 1 as x) select x from users) s on true"), ["users"]);
        assert_eq!(read("select p.id from posts p where exists (with posts as (select 1) select 1 from posts)"), ["posts"]);
        assert_eq!(read("with users as (select id from posts) select id from users"), ["posts"]);
        assert_eq!(read("with recursive c (n) as (select 1 union all select n + 1 from c where n < 3) select n from c"), Vec::<String>::new());
    }

    #[test]
    fn the_tree_describes_the_schema_tables_alone_and_no_with_query() {
        // A WITH query's table belongs to the statement, which frees it as the prepare ends,
        // before the serializer lists the tables: read then, a recursive one nested in another,
        // whose memory SQLite had reused, ended the analysis in a crash.
        let described = |sql: &str| {
            let t = tree::analyze(&ddl(), sql, sql, &[], None).expect("the tree parses");
            assert!(t.error.is_none(), "{sql}: {:?}", t.error);
            let mut names = t.tables.into_keys().collect::<Vec<_>>();
            names.sort();
            names
        };
        assert_eq!(described("with recent as (select user_id from posts) select user_id from recent"), ["posts"]);
        assert_eq!(described("with recursive c (n) as (select 1 union all select n + 1 from c where n < 3) select n from c"), Vec::<String>::new());
        assert_eq!(described("with users as (select id from main.users) select id from users"), ["users"]);
        let nested = "with recursive t (n, x, j) as (select 1, 'a', json_array('a') union all select n + 1, null, \
                      (with recursive u (m, y) as (select 1, t.x union all select m + 1, y from u where m < 2) select json_group_array(y) from u) \
                      from t where n < 3) select n, x, j from t";
        assert_eq!(described(nested), Vec::<String>::new());
        assert!(analysis(nested).diagnostics.is_empty());
    }

    #[test]
    fn a_statement_as_deep_as_the_engine_reads_is_typed_and_one_level_past_it_is_an_error_at_the_bound() {
        // From a thread with a small stack, as a host may call from: the embedded SQLite's
        // recursion, the reading of its tree and the walks over it run on the engine's stack.
        let ddl = vec!["create table users (id integer primary key, name text not null, nick text)".to_string()];
        let small = |sql: String| std::thread::scope(|s| std::thread::Builder::new().stack_size(256 << 10).spawn_scoped(s, || analyze_ddl(&sql, &ddl, &Extras::default()).analysis).unwrap().join().unwrap());
        // The engine's SQLite reads as deep as SQLite's own bound, 1,000 (`csrc/reylo_sqlite.c`), in
        // this unoptimized build too: the deepest statement of each shape it reads, and one past it.
        let reads = |shape: &str, n: usize| small(crate::stack::nested(shape, n)).diagnostics.is_empty();
        let deepest = |shape: &str| {
            let (mut read, mut refused) = (1, 2_000);
            while refused - read > 1 {
                let mid = (read + refused) / 2;
                if reads(shape, mid) { read = mid } else { refused = mid }
            }
            read
        };
        let found: Vec<(&str, usize)> = ["sum", "and_or", "case", "coalesce", "subquery"].into_iter().map(|shape| (shape, deepest(shape))).collect();
        assert_eq!(found, vec![("sum", 1_000), ("and_or", 830), ("case", 623), ("coalesce", 830), ("subquery", 42)]);
        for (shape, n) in found {
            let at = small(crate::stack::nested(shape, n));
            assert!(at.diagnostics.is_empty() && at.kind == Some(StatementKind::Select), "{shape} at {n}: {:?}", at.diagnostics);
            let past = small(crate::stack::nested(shape, n + 1));
            // SQLite's bound on an expression's height, or its parser's stack, whichever the shape reaches first.
            let refused: Vec<&str> = past.diagnostics.iter().map(|d| d.message.as_str()).collect();
            assert!(matches!(refused[..], ["Expression tree is too large (maximum depth 1000)" | "Recursion limit"]), "{shape} at {}: {refused:?}", n + 1);
        }
        // A list does not nest: SQLite's OR is a tree, which its bound counts; an IN list is not.
        let list = (0..5_000).map(|i| i.to_string()).collect::<Vec<_>>().join(", ");
        assert!(small(format!("select id from users where id in ({list})")).diagnostics.is_empty());
    }

    #[test]
    fn a_chain_of_with_queries_nests_as_deep_as_sqlite_nests_views_and_one_query_past_it_is_an_error_at_the_bound() {
        // SQLite reads each view and each WITH query a statement reads as a subquery of its own, so
        // a chain of them, each reading the one before, nests a SELECT per link. SQLite holds a
        // chain of views to 1,000 nested SELECTs, the statement's own counted, and a chain of WITH
        // queries to none: the engine holds both to that bound, in a read as in a write.
        let ddl = vec!["create table users (id integer primary key, name text not null, nick text)".to_string()];
        let small = |sql: String, ddl: &[String]| std::thread::scope(|s| std::thread::Builder::new().stack_size(256 << 10).spawn_scoped(s, || analyze_ddl(&sql, ddl, &Extras::default()).analysis).unwrap().join().unwrap());
        let refused = |a: &Analysis| a.diagnostics.iter().map(|d| d.message.clone()).collect::<Vec<_>>();
        let with = |n: usize| (1..n).fold("with c0 as (select 1 as a)".to_string(), |q, i| format!("{q}, c{i} as (select * from c{})", i - 1));
        let chain = |n: usize| format!("{} select a from c{}", with(n), n - 1);
        let at = small(chain(999), &ddl);
        assert!(at.diagnostics.is_empty(), "{:?}", at.diagnostics);
        assert_eq!((at.cardinality, col(&at, "a")), (Cardinality::One, ("integer".to_string(), false)));
        for sql in [chain(1_000), chain(4_200), format!("delete from users where id in ({} select a from c999)", with(1_000)), format!("{} insert into users (id, name) select a, 'x' from c999", with(1_000))] {
            assert_eq!(refused(&small(sql.clone(), &ddl)), ["VIEWs and/or subqueries nested too deep"], "{}", &sql[sql.len() - 60..]);
        }
        let views: Vec<String> = std::iter::once("create view v0 as select 1 as a".to_string()).chain((1..1_000).map(|i| format!("create view v{i} as select * from v{}", i - 1))).collect();
        assert!(small("select a from v998".to_string(), &views).diagnostics.is_empty());
        assert_eq!(refused(&small("select a from v999".to_string(), &views)), ["VIEWs and/or subqueries nested too deep"]);
    }

    #[test]
    fn a_compound_s_arms_stand_side_by_side_so_a_subquery_nests_as_deep_in_any_of_them() {
        // SQLite walks a compound's arms one after another, and reads the deepest chain of views
        // it accepts in any of them; the engine's bound counts a SELECT inside another, not an
        // arm beside one, so a chain of WITH queries that are each a compound, reading the one
        // before in the first arm, is held to the bound of the plain chain.
        let views: Vec<String> = std::iter::once("create view v0 as select 1 as a".to_string()).chain((1..1_000).map(|i| format!("create view v{i} as select * from v{}", i - 1))).collect();
        for sql in ["select a from v998 union all select 2", "select 2 as a union all select a from v998", "select 2 as a union all select a from v998 union all select 3"] {
            let a = analyze_ddl(sql, &views, &Extras::default()).analysis;
            assert!(a.diagnostics.is_empty(), "{sql}: {:?}", a.diagnostics);
            assert_eq!((a.cardinality, col(&a, "a")), (Cardinality::Many, ("integer".to_string(), false)), "{sql}");
        }
        let with = |n: usize| (1..n).fold("with c0 as (select 1 as a)".to_string(), |q, i| format!("{q}, c{i} as (select a from c{} intersect select 1 except select 2)", i - 1));
        let at = analyze_ddl(&format!("{} select a from c998", with(999)), &[], &Extras::default()).analysis;
        assert!(at.diagnostics.is_empty(), "{:?}", at.diagnostics);
        assert_eq!((at.cardinality, col(&at, "a")), (Cardinality::AtMostOne, ("integer".to_string(), false)));
        let past = analyze_ddl(&format!("{} select a from c999", with(1_000)), &[], &Extras::default()).analysis;
        assert_eq!(past.diagnostics.iter().map(|d| d.message.as_str()).collect::<Vec<_>>(), ["VIEWs and/or subqueries nested too deep"]);
    }

    #[test]
    fn the_engine_s_stack_holds_selects_nested_to_the_bound_over_the_highest_expression() {
        // The deepest tree SQLite's bounds admit at once: WITH queries nested to the bound on
        // SELECTs, each a compound that reads the one before in its first arm, over an expression
        // whose height across a subquery reaches SQLite's bound on it, which an unoptimized build
        // reads on the engine's stack (`crate::stack`).
        let ddl = vec!["create table users (id integer primary key, name text not null, nick text)".to_string()];
        let coalesce = |n: usize, inner: &str| (0..n).fold(inner.to_string(), |e, _| format!("coalesce({e}, name)"));
        let high = format!("with c0 as (select {} as a from users), c1 as (select {} as a from users)", coalesce(500, "nick"), coalesce(490, "(select a from c0)"));
        let sql = (2..997).fold(high, |q, i| format!("{q}, c{i} as (select a from c{} union all select 1)", i - 1)) + " select a from c996";
        let a = analyze_ddl(&sql, &ddl, &Extras::default()).analysis;
        assert!(a.diagnostics.is_empty(), "{:?}", a.diagnostics);
        assert_eq!(a.cardinality, Cardinality::Many);
    }

    #[test]
    fn a_compounds_code_generation_is_held_to_twenty_compounds_of_500_arms_one_inside_another() {
        // SQLite codes the first of a compound's arms inside all the others, so a compound of its
        // 500 arms in each of a chain of WITH queries recurses 500 levels per link: 20 links read,
        // and past them the statement is refused rather than overflow SQLite's own stack.
        let small = |sql: String| std::thread::scope(|s| std::thread::Builder::new().stack_size(256 << 10).spawn_scoped(s, || analyze_ddl(&sql, &[], &Extras::default()).analysis).unwrap().join().unwrap());
        let refused = |a: &Analysis| a.diagnostics.iter().map(|d| d.message.clone()).collect::<Vec<_>>();
        let arms: String = (1..500).map(|_| " union all select 1").collect();
        let chain = |n: usize| (1..n).fold("with c0 as (select 1 as a)".to_string(), |q, i| format!("{q}, c{i} as (select a from c{}{arms})", i - 1)) + &format!(" select count(*) from c{}", n - 1);
        let at = small(chain(20));
        assert!(at.diagnostics.is_empty(), "{:?}", at.diagnostics);
        assert_eq!(refused(&small(chain(30))), ["VIEWs and/or subqueries nested too deep"]);
        // SQLite's bound of 500 arms skips a compound whose last arm is a one-row VALUES, and a
        // chain of VALUES written out, which it codes as arms too; one VALUES list of many rows it
        // codes one row after another.
        let n = 20_000;
        for sql in [format!("select 1{} union all values (1)", " union all select 1".repeat(n)), format!("values (1){}", " union all values (2)".repeat(n))] {
            assert_eq!(refused(&small(sql)), ["VIEWs and/or subqueries nested too deep"]);
        }
        assert!(small(format!("values (1){}", ", (2)".repeat(n))).diagnostics.is_empty());
    }

    #[test]
    fn an_expression_is_held_to_sqlites_bound_through_the_columns_of_the_subqueries_it_reads() {
        // A column of a WITH query or a view stands for the query's expression, which the engine
        // reads through and SQLite's flattener copies in its place, so a chain of them each wrapping
        // the one before adds up: held to SQLite's bound on an expression's depth, 1,000.
        let small = |sql: String, ddl: &[String]| std::thread::scope(|s| std::thread::Builder::new().stack_size(256 << 10).spawn_scoped(s, || analyze_ddl(&sql, ddl, &Extras::default()).analysis).unwrap().join().unwrap());
        let refused = |a: &Analysis| a.diagnostics.iter().map(|d| d.message.clone()).collect::<Vec<_>>();
        let too_tall = ["Expression tree is too large (maximum depth 1000)"];
        let wrap = |e: String, k: usize| (0..k).fold(e, |e, _| format!("coalesce({e}, 0)"));
        let queries = |n: usize, k: usize| (1..n).fold("with c0 as (select 1 as a)".to_string(), |q, i| format!("{q}, c{i} as (select {} as a from c{})", wrap("a".into(), k), i - 1));
        let with = |n: usize, k: usize| format!("{} select a from c{}", queries(n, k), n - 1);
        // 1 + 333 × 3 levels, and one link more.
        let at = small(with(334, 3), &[]);
        assert!(at.diagnostics.is_empty(), "{:?}", at.diagnostics);
        assert_eq!(col(&at, "a"), ("integer".to_string(), false));
        for sql in [with(335, 3), with(999, 50)] {
            assert_eq!(refused(&small(sql, &[])), too_tall);
        }
        let views = |n: usize| std::iter::once("create view v0 as select 1 as a".to_string()).chain((1..n).map(|i| format!("create view v{i} as select {} as a from v{}", wrap("a".into(), 3), i - 1))).collect::<Vec<_>>();
        assert!(small("select a from v333".to_string(), &views(334)).diagnostics.is_empty());
        assert_eq!(refused(&small("select a from v334".to_string(), &views(335))), too_tall);
        // A scalar subquery, a level as SQLite counts it, and a WHERE count as the select list does.
        assert!(small(format!("{} select (select a from c332) as x", queries(333, 3)), &[]).diagnostics.is_empty());
        let tall = wrap("a".into(), 3);
        for sql in [format!("{} select (select {tall} from c332) as x", queries(333, 3)), format!("{} select 1 as x from c332 where {tall} > 0", queries(333, 3))] {
            assert_eq!(refused(&small(sql, &[])), too_tall);
        }
        // A window's ORDER BY, and a write's expressions around a subquery, as SQLite measures them.
        let users = |n: usize| std::iter::once("create table users (id integer primary key, name text not null, nick text)".to_string()).chain(views(n)).collect::<Vec<_>>();
        let (fits, past) = (wrap("a".into(), 2), wrap("a".into(), 3));
        for (at, over) in [
            (format!("{} select row_number() over (order by {fits}) as r from c332", queries(333, 3)), format!("{} select row_number() over (order by {past}) as r from c332", queries(333, 3))),
            (format!("update users set nick = (select {fits} from v332)"), format!("update users set nick = (select {past} from v332)")),
            (format!("delete from users where id = (select {} from v332)", wrap("a".into(), 1)), format!("delete from users where id = (select {fits} from v332)")),
            (format!("delete from users returning (select {fits} from v332) as x"), format!("delete from users returning (select {past} from v332) as x")),
            (format!("insert into users (id, name) values ((select {fits} from v332), 'x')"), format!("insert into users (id, name) values ((select {past} from v332), 'x')")),
            (format!("insert into users (id, name) values (1, 'x') on conflict (id) do update set nick = (select {fits} from v332)"), format!("insert into users (id, name) values (1, 'x') on conflict (id) do update set nick = (select {past} from v332)")),
            ("select (select 1 limit (select a from v332)) as x".to_string(), format!("select (select 1 limit (select {} from v332)) as x", wrap("a".into(), 1))),
            ("select (select 1 limit 1 offset (select a from v332)) as x".to_string(), format!("select (select 1 limit 1 offset (select {} from v332)) as x", wrap("a".into(), 1))),
        ] {
            let read = small(at.clone(), &users(333));
            assert!(read.diagnostics.is_empty(), "{at}: {:?}", read.diagnostics);
            assert_eq!(refused(&small(over, &users(333))), too_tall, "{at}");
        }
    }

    fn col(a: &Analysis, name: &str) -> (String, bool) {
        let c = a.columns.iter().find(|c| c.name == name).unwrap_or_else(|| panic!("no column {name}"));
        (affinity_of(&c.ty).unwrap_or("unknown").to_string(), c.nullable)
    }

    #[test]
    fn returning_reads_a_value_the_statement_wrote_to_the_row() {
        let nullable = |sql: &str| analysis(sql).columns.iter().map(|c| c.nullable).collect::<Vec<_>>();
        // A literal, an expression of written values and a parameter the caller cannot pass NULL
        // for are values; a column the INSERT leaves out takes its default.
        assert_eq!(nullable("insert into users (name, email, score) values ('a', upper(:e), 1.5) returning email, score, avatar, upper(email) as loud"), [false, false, true, false]);
        // A bare parameter written to a column that may hold NULL may be NULL.
        assert_eq!(nullable("insert into users (name, email) values ('a', :e) returning email"), [true]);
        assert_eq!(nullable("update users set email = :e returning email"), [true]);
        // Every row of a VALUES list, and the SELECT that feeds an INSERT, must write a value.
        assert_eq!(nullable("insert into users (name, email) values ('a', 'x'), ('b', null) returning email"), [true]);
        assert_eq!(nullable("insert into users (name, email) values ('a', 'x'), ('b', 'y') returning email"), [false]);
        assert_eq!(nullable("insert into users (name, email) select name, email from users returning email"), [true]);
        assert_eq!(nullable("insert into users (name, email) select name, name from users returning email"), [false]);
        // An UPDATE writes what its SET does, from the row it changes; a column it leaves out keeps
        // what the row held.
        assert_eq!(nullable("update users set email = 'x', score = coalesce(score, 0) where id = 1 returning email, score, avatar"), [false, false, true]);
        assert_eq!(nullable("update users set email = name returning email"), [false]);
        assert_eq!(nullable("update users set email = score returning email"), [true]);
        // An upsert's DO UPDATE must write one too, where a DO NOTHING returns no row.
        assert_eq!(nullable("insert into users (id, name, email) values (1, 'a', 'x') on conflict (id) do update set email = 'y' returning email"), [false]);
        assert_eq!(nullable("insert into users (id, name, email) values (1, 'a', 'x') on conflict (id) do update set name = 'b' returning email"), [true]);
        assert_eq!(nullable("insert into users (id, name, email) values (1, 'a', 'x') on conflict (id) do nothing returning email"), [false]);
        // A BEFORE trigger that fires on the write may change the row, and an AFTER one runs after
        // RETURNING reads it.
        let triggered = |sql: &str, trigger: &str| {
            let mut schema = ddl();
            schema.push(trigger.to_string());
            analyze_ddl(sql, &schema, &Extras::default()).analysis.columns.iter().map(|c| c.nullable).collect::<Vec<_>>()
        };
        assert_eq!(triggered("update users set email = 'x' returning email", "create trigger b before update on users begin select 1; end"), [true]);
        assert_eq!(triggered("insert into users (name, email) values ('a', 'x') on conflict (email) do update set email = 'y' returning email", "create trigger b before update on users begin select 1; end"), [true]);
        assert_eq!(triggered("insert into users (name, email) values ('a', 'x') returning email", "create trigger b before update on users begin select 1; end"), [false]);
        assert_eq!(triggered("insert into users (name, email) values ('a', 'x') returning email", "create trigger a after insert on users begin update users set email = null; end"), [false]);
        // A DELETE returns the row as it was, and a column read elsewhere than the row is the table's.
        assert_eq!(nullable("delete from users where id = 1 returning email"), [true]);
        // What the WHERE read of the row is what it returns, but of a column the SET writes.
        assert_eq!(nullable("delete from users where email = :e returning email, avatar, upper(email) as loud"), [false, true, false]);
        assert_eq!(nullable("update users set name = 'b' where email = :e and score > 1 returning email, score, avatar"), [false, false, true]);
        // Of several rows, what one sets off may null the next before it is read.
        assert_eq!(nullable("delete from users where score > 1 returning score"), [true]);
        assert_eq!(nullable("update users set email = :e where email is not null returning email"), [true]);
        assert_eq!(nullable("update users set name = 'b' where email = :e or id = 1 returning email"), [true]);
        assert_eq!(nullable("update users set name = o.name from users o where users.email = o.email and o.id = 1 returning email, score"), [false, true]);
        assert_eq!(nullable("update users set email = o.name || o.avatar from users o where users.email = o.email returning email"), [true]);
        assert_eq!(triggered("delete from users where email = :e returning email", "create trigger b before delete on users begin update users set email = null where id = old.id; end"), [true]);
        assert_eq!(triggered("delete from users where email = :e returning email", "create trigger b before update on users begin select 1; end"), [false]);
        assert_eq!(nullable("update users set email = 'x' returning (select email from users where id = 2) as other"), [true]);
    }

    fn param(a: &Analysis, name: &str) -> String {
        let p = a.params.iter().find(|p| p.name == name).unwrap_or_else(|| panic!("no param {name}"));
        affinity_of(&p.ty).unwrap_or("unknown").to_string()
    }

    #[test]
    fn the_full_text_functions_are_typed() {
        // Measured on SQLite 3.53.4 over rows with a NULL in each column: `bm25` is a real on
        // every row (0 with no MATCH) and NULL with an infinite weight, `highlight` and FTS5's `snippet` are NULL where their
        // column is, and FTS4's `offsets` and `matchinfo` answer every row.
        let mut schema = ddl();
        schema.push("CREATE VIRTUAL TABLE docs USING fts5(title, body)".into());
        schema.push("CREATE VIRTUAL TABLE notes USING fts4(body)".into());
        let a = |sql: &str| {
            let a = analyze_ddl(sql, &schema, &Extras::default()).analysis;
            assert!(a.diagnostics.is_empty(), "{sql}: {:?}", a.diagnostics);
            a
        };
        let fts5 = a("select rowid as id, bm25(docs) as rank, bm25(docs, :w, 1.0) as weighted, highlight(docs, :col, :open, '</b>') as hit, \
                      snippet(docs, -1, '<b>', '</b>', '…', 8) as excerpt from docs where docs match :q order by rank");
        assert_eq!(col(&fts5, "rank"), ("real".into(), false));
        assert_eq!(col(&fts5, "weighted"), ("real".into(), true));
        let ranked = a("select bm25(docs, 10, 2.5) as rank, bm25(docs, 1e308, 1) as huge, bm25(docs, -1, 1) as negative from docs where docs match :q");
        assert_eq!(["rank", "huge", "negative"].map(|name| col(&ranked, name)), [("real".into(), false), ("real".into(), true), ("real".into(), true)]);
        assert_eq!(col(&fts5, "hit"), ("text".into(), true));
        assert_eq!(col(&fts5, "excerpt"), ("text".into(), true));
        assert_eq!((param(&fts5, "w"), param(&fts5, "col"), param(&fts5, "open"), param(&fts5, "q")), ("real".into(), "integer".into(), "text".into(), "text".into()));
        let fts4 = a("select offsets(notes) as o, matchinfo(notes) as m, snippet(notes) as s from notes where notes match :q");
        assert_eq!(col(&fts4, "o"), ("text".into(), false));
        assert_eq!(col(&fts4, "m"), ("blob".into(), false));
        assert_eq!(col(&fts4, "s"), ("text".into(), true));
        // Inside built JSON, each nests as the value it is.
        let built = a("select json_object('hit', highlight(docs, 0, '<b>', '</b>'), 'rank', bm25(docs)) as j from docs where docs match :q");
        assert_eq!(shown(&built), "j: { hit: string | null; rank: number }");
    }

    #[test]
    fn a_built_in_is_non_null_only_where_sqlite_never_answers_null_for_non_null_arguments() {
        // Every argument below is non-null; each NULL noted is what SQLite 3.53 answers.
        let ddl = vec![
            "create table o (id integer primary key, placed_at text not null, x real not null, n integer not null, b blob not null, v any not null, doc text not null, fmt text not null) strict".to_string(),
            "create table loose (id integer primary key, num numeric not null)".to_string(),
        ];
        let typed = |expr: &str| {
            let a = analyze_ddl(&format!("select {expr} as v from o, loose"), &ddl, &Extras::default()).analysis;
            assert!(a.diagnostics.is_empty(), "{expr}: {:?}", a.diagnostics);
            col(&a, "v")
        };
        let nullable = |expr: &str| typed(expr).1;
        // A time value SQLite cannot read, a number outside its range, a modifier that fails.
        for expr in [
            "date(placed_at)", "time(placed_at)", "datetime(placed_at)", "julianday(placed_at)", "unixepoch(placed_at)", "strftime('%Y', placed_at)",
            "date(placed_at, '+1 day')", "timediff(placed_at, 'now')", "date(n)", "date(x, 'unixepoch')", "date('2024-01-01')", "date(:d)",
            "date('now', 'weekday 7')", "date('now', 'unixepoch')", "date('now', 'julianday')", "date('now', '+8000 years')", "date('now', '+1 day ')",
            "date('now', '+600 years', '+600 years')", "date('now', fmt)", "date('now ')", "strftime('%Q', 'now')", "strftime('%Y%')", "strftime(fmt)",
            "date(5373485)", "datetime(1e18, 'unixepoch')", "date(0, '-1 day')", "date(1700000000, 'unixepoch', 'unixepoch')", "date(1, 'auto')", "date(-1)",
        ] {
            assert!(nullable(expr), "{expr}");
        }
        // The current time with modifiers that cannot fail on it.
        for expr in [
            "date()", "time()", "datetime()", "julianday()", "unixepoch()", "date('now')", "date('NOW')", "datetime('now', 'localtime')", "datetime('now', 'utc')",
            "date('now', 'start of month', '+1 month', '-1 day')", "date('now', 'weekday 0')", "datetime('now', '-7 days', '+1.5 hours', '+30 MINUTES')",
            "date('now', 'subsec')", "strftime('%Y-%m-%d %H:%M:%f %% %j', 'now')", "strftime('%s')", "strftime('')", "timediff('now', 'now')",
            "strftime('%Y', current_timestamp)", "date(current_date, '+1 month')", "datetime(0, 'unixepoch')", "date(2460000.5)", "date(1700000000, 'unixepoch', 'start of day', '+1 day')",
        ] {
            assert!(!nullable(expr), "{expr}");
        }
        assert_eq!(typed("unixepoch()"), ("integer".into(), false));
        assert_eq!(typed("unixepoch('now', 'subsec')"), ("real".into(), false));
        assert_eq!(typed("unixepoch('now', fmt)"), ("number".into(), true));
        // `'subsec'` as the time value is the current time, which `unixepoch` gives as a REAL.
        assert_eq!(typed("unixepoch('subsec')"), ("real".into(), false));
        assert_eq!(typed("unixepoch('SUBSECOND', 'start of day', '+0.125 seconds')"), ("real".into(), false));
        assert_eq!(typed("unixepoch(placed_at, 'subsec')"), ("real".into(), true));
        assert_eq!(typed("unixepoch('subsec ')"), ("integer".into(), true));
        // A `'utc'` that converts the time reads it afresh, with no `'subsec'`.
        assert_eq!(typed("unixepoch('subsec', 'localtime', 'utc')"), ("number".into(), false));
        assert_eq!(typed("unixepoch('subsec', 'utc', 'subsec')"), ("real".into(), false));
        assert_eq!(typed("unixepoch('now', 'utc')"), ("integer".into(), false));
        assert_eq!(typed("unixepoch('now', 'subsec', fmt)"), ("number".into(), true));
        for expr in ["date('subsec')", "datetime('subsecond', 'localtime')", "julianday('SubSec')", "strftime('%f', 'subsec')", "timediff('subsec', 'now')"] {
            assert!(!nullable(expr), "{expr}");
        }
        // Outside a function's domain (`sqrt(-1)`, `ln(0)`, `acos(2)`, `mod(1, 0)`, `pow(-1, 0.5)`)
        // or at an infinity (`sin(1e999)`).
        for f in ["acos(x)", "acosh(x)", "asin(x)", "atanh(x)", "cos(x)", "sin(x)", "tan(x)", "ln(x)", "log(x)", "log(2, x)", "log10(x)", "log2(x)", "mod(n, x)", "pow(x, 0.5)", "power(x, n)", "sqrt(x)", "sqrt(4)"] {
            assert_eq!(typed(f), ("real".into(), true), "{f}");
        }
        // Defined on every number; NULL for an argument that is no number (`sign('')`).
        for f in ["atan(x)", "atan2(x, n)", "asinh(x)", "sinh(x)", "cosh(n)", "tanh(x)", "exp(x)", "degrees(x)", "radians(n)", "ceil(x)", "ceiling(x)", "trunc(x)", "pi()"] {
            assert_eq!(typed(f), ("real".into(), false), "{f}");
        }
        // `ceil`, `floor` and `trunc` hand back an INTEGER as it is.
        assert_eq!(typed("floor(n)"), ("integer".into(), false));
        assert_eq!(typed("sign(x)"), ("integer".into(), false));
        for f in ["sign(placed_at)", "sign(v)", "sign(num)", "ceil(placed_at)", "floor(b)", "exp(v)", "atan2(x, placed_at)", "sinh(num)"] {
            assert!(nullable(f), "{f}");
        }
        // An empty format, or one that stops at a conversion SQLite does not know (`printf('%T')`).
        for f in ["printf(fmt, n)", "printf('', n)", "printf('%T')", "printf('%s', placed_at)", "format('%d%d', n, n)", "printf('%T x')", "printf('%5-dx', n)", "printf('%ls', n)", "printf('%.*s', n, placed_at)", "printf('%-')"] {
            assert!(nullable(f), "{f}");
        }
        for f in ["printf('x%s', null)", "format('-%d', n)", "printf('%%')", "printf('%')", "printf('%s-%d', placed_at, n)", "printf('%5.2f%%', x)", "printf('%-10s|', placed_at)", "printf('%lld:', n)", "printf('%*.*s.', n, n, placed_at)", "printf('a%T')"] {
            assert!(!nullable(f), "{f}");
        }
        // The slice of an empty blob is NULL, and of any blob a blob.
        assert_eq!(typed("substr(placed_at, 2)"), ("text".into(), false));
        assert_eq!(typed("substr(n, 2, 1)"), ("text".into(), false));
        assert_eq!(typed("substr(:s, 2)"), ("text".into(), false));
        assert_eq!(typed("substr(b, 2)"), ("blob".into(), true));
        assert_eq!(typed("substring(v, 1, 2)"), ("unknown".into(), true));
        // A path that finds nothing, and `json_remove(j, '$')`.
        for f in ["json_type(doc, '$.a')", "json_array_length(doc, '$.a')", "json_remove(doc, '$')", "json_remove(doc, '$.a')"] {
            assert!(nullable(f), "{f}");
        }
        for f in ["json_type(doc)", "json_array_length(doc)", "json_remove(doc)", "json(doc)", "json_set(doc, '$.a', null)", "json_patch(doc, doc)", "json_valid(doc)"] {
            assert!(!nullable(f), "{f}");
        }
        assert_eq!(typed("jsonb(doc)"), ("blob".into(), false));
        assert_eq!(typed("(select jsonb_group_array(id) from o)"), ("blob".into(), false));
        // `iif` with an even count of arguments has no ELSE: NULL where no condition holds.
        assert_eq!(typed("iif(n > 0, placed_at)"), ("text".into(), true));
        assert_eq!(typed("iif(n > 0, placed_at, n > 1, doc)"), ("text".into(), true));
        assert_eq!(typed("iif(n > 0, placed_at, n > 1, doc, fmt)"), ("text".into(), false));
        assert_eq!(typed("if(n > 0, x, n > 1, x, 1.5)"), ("real".into(), false));
        // A condition takes a truth value, which SQLite reads as an integer; a value the other values' type.
        assert_eq!(param(&analyze_ddl("select id from o where x = iif(n > 0, 1.5, :c, 2.5, :e)", &ddl, &Extras::default()).analysis, "c"), "integer");
        assert_eq!(param(&analyze_ddl("select id from o where x = iif(n > 0, 1.5, :c, 2.5, :e)", &ddl, &Extras::default()).analysis, "e"), "real");
        // `total` of a `1e999` and a `-1e999` is NaN, which SQLite gives as NULL; of integers never.
        assert_eq!(typed("(select total(x) from o)"), ("real".into(), true));
        assert_eq!(typed("(select total(n) from o)"), ("real".into(), false));
        assert_eq!(typed("total(x) over ()"), ("real".into(), true));
        // What never gives NULL for non-null arguments.
        for f in [
            "abs(x)", "round(x, 2)", "length(b)", "instr(placed_at, '')", "octet_length(b)", "upper(b)", "lower(placed_at)", "trim(placed_at, '')", "replace(placed_at, '', 'x')",
            "char(n)", "hex(b)", "quote(v)", "typeof(v)", "concat(placed_at, null)", "like(placed_at, 'a%')", "glob('*', placed_at)", "json_array(n)", "json_object('a', n)", "json_quote(v)",
        ] {
            assert!(!nullable(f), "{f}");
        }
        assert!(nullable("unicode(placed_at)"));
    }

    #[test]
    fn the_postgres_nullability_rules_hold_on_sqlite() {
        let nullable_param = |sql: &str, name: &str| analysis(sql).params.iter().find(|p| p.name == name).is_some_and(|p| p.nullable);
        // A parameter cast to `nullable(…)` takes NULL, through the WITH query that selects it
        // once too; any other is a value, one the statement coalesces or tests for NULL included.
        let marked_param = |sql: &str, name: &str| marked(sql, &ddl(), &[name]).params.iter().find(|p| p.name == name).is_some_and(|p| p.nullable);
        assert!(marked_param("with input as (select cast(:p as integer) as p) select id from users, input where (input.p is null or score > input.p)", "p"));
        assert!(!nullable_param("with input as (select cast(:p as integer) as p) select id from users, input where score = coalesce(input.p, score)", "p"));
        assert!(!nullable_param("with input as (select :p as p) select id from users, input i where score = ifnull(p, score) and score > i.p", "p"));
        assert!(!nullable_param("select id from users, (select :p as p) s where coalesce(s.p, score) = score", "p"));
        assert!(!nullable_param("with input as (select :p as p) select id from users, input where score = coalesce(input.p, score)", "p"));
        assert!(!nullable_param("with input as (select :p as p) select id from users, input where score > input.p", "p"));
        assert!(!nullable_param("with input as (select :p as p union all select 1) select id from users, input where coalesce(input.p, 0) = 0", "p"));
        assert!(!nullable_param("with input as (select cast(:p as integer) as p) select id from users, input where (input.p is null or score > input.p)", "p"));
        assert!(!nullable_param("select id from users where cast(:p as integer) is null", "p"));
        assert!(!nullable_param("select id from users where :p is not null", "p"));
        assert!(!nullable_param("select id from users where email is :p", "p"));
        assert!(!nullable_param("select id from users where :p is not email", "p"));
        assert!(!nullable_param("select id from users where :p isnull", "p"));
        assert!(!nullable_param("select id from users where score = coalesce(score, :p)", "p"));
        assert!(!nullable_param("select coalesce(:s, 0) as x", "s"));
        assert!(!nullable_param("select id from users where score > :p", "p"));
        assert_eq!(col(&analysis("select upper(:s) as u"), "u"), ("text".into(), false));
        // A strict WHERE narrows the column it tests, and reduces the outer join of its item.
        assert_eq!(col(&analysis("select email from users where email is not null"), "email"), ("text".into(), false));
        assert_eq!(col(&analysis("select email from users where lower(email) = :e or email like 'a%'"), "email").1, false);
        assert_eq!(col(&analysis("select email from users where email like 'a%' or id = 1"), "email").1, true);
        assert_eq!(col(&analysis("select email from users where lower(email) = :e and email like 'a%'"), "email").1, false);
        let reduced = analysis("select p.title, u.name from posts p left join users u on u.id = p.user_id where u.email = :e");
        assert_eq!(col(&reduced, "name"), ("text".into(), false));
        assert_eq!(col(&analysis("select p.title, u.name from posts p left join users u on u.id = p.user_id"), "name"), ("text".into(), true));
        // An ON term is not a WHERE test: the posts that meet no user still have NULL there.
        // Nor is an inner join's, for the rows a RIGHT JOIN after it null-extends.
        let right = analysis("select p.title, u.name from posts p join users u on u.email is not null right join posts q on q.id = 0");
        assert_eq!((col(&right, "title").1, col(&right, "name").1), (true, true));
        assert_eq!(col(&analysis("select u.email from posts p join users u on u.email is not null"), "email").1, false);
        assert_eq!(col(&analysis("select p.title, u.name from posts p left join users u on u.id = p.user_id and u.email = :e"), "name"), ("text".into(), true));
        // Under a plain GROUP BY no group is empty.
        let grouped = analysis("select user_id, max(title) as t, min(id) as m, group_concat(title) as g from posts group by user_id");
        assert_eq!((col(&grouped, "t").1, col(&grouped, "m").1, col(&grouped, "g").1), (false, false, false));
        assert!(col(&analysis("select max(title) as t from posts"), "t").1);
        // `concat` skips NULLs; `concat_ws` is NULL only for a NULL separator.
        let concat = analysis("select concat(email, 'x') as c, concat_ws(',', email) as w, concat_ws(email, 'a') as n from users");
        assert_eq!((col(&concat, "c").1, col(&concat, "w").1, col(&concat, "n").1), (false, false, true));
    }

    #[test]
    fn a_qualified_star_beside_a_right_or_full_using_holds_on_every_release() {
        // SQLite 3.54 reads `t.*`'s column of a later RIGHT or FULL JOIN's USING (or NATURAL) as
        // t's own, NULL where t has no row; every earlier release reads the column the USING
        // merges. Where the joined tables declare it with different types it is either: unknown.
        let ddl = [
            "create table accounts (id integer primary key, name text not null) strict",
            "create table imports (id text not null primary key, note text) strict",
            "create table users (id integer primary key, name text not null)",
            "create table posts (id integer primary key, title text not null)",
            "create view star_imports as select accounts.* from accounts right join imports using (id)",
            "create table ledger (id integer primary key, amount int) strict",
            "create table c (account_id integer primary key) strict",
            "create table orders (ref bigint not null)",
            "create table payments (ref bigint not null)",
            "create table sources (ref text not null) strict",
            "create table loose (id integer)",
        ]
        .map(String::from);
        let typed = |sql: &str, name: &str| {
            let a = analyze_ddl(sql, &ddl, &Extras::default()).analysis;
            assert!(a.diagnostics.is_empty(), "{sql}: {:?}", a.diagnostics);
            col(&a, name)
        };
        for sql in [
            "select accounts.* from accounts right join imports using (id)",
            "select accounts.* from accounts full join imports using (id)",
            "select accounts.* from accounts natural right join imports",
            "select * from star_imports",
            "select s.id from (select accounts.* from accounts right join imports using (id)) s",
            // Through a subquery or a WITH query, by the types the analysis gives their columns.
            "select a.* from (select id from accounts) a right join (select id from imports) b using (id)",
            "select a.* from (select id from accounts) a full join (select id from imports) b using (id)",
            "with a as (select id from accounts), b as (select id from imports) select a.* from a right join b using (id)",
            "select accounts.* from accounts right join (select id from imports) b using (id)",
            // The merged value comes from the tables SQLite resolves a bare USING column to: a
            // RIGHT JOIN's right table, kept by a LEFT JOIN after it.
            "select accounts.* from accounts left join ledger using (id) right join imports using (id)",
            "select accounts.* from accounts right join imports using (id) left join ledger using (id)",
        ] {
            assert_eq!(typed(sql, "id"), ("unknown".into(), true), "{sql}");
        }
        assert_eq!(typed("select a.id from (select id from accounts) a right join (select id from imports) b using (id)", "id"), ("integer".into(), true));
        assert_eq!(typed("select a.* from (select id from users) a right join (select id from posts) b using (id)", "id"), ("integer".into(), true));
        // Where every column the merged value may come from is of t's type, it keeps t's, a
        // BIGINT's included: the type, nullable, of an explicit reference to t's column.
        let exact = |sql: &str, name: &str| {
            let a = analyze_ddl(sql, &ddl, &Extras::default()).analysis;
            assert!(a.diagnostics.is_empty(), "{sql}: {:?}", a.diagnostics);
            let c = a.columns.iter().find(|c| c.name == name).unwrap();
            (serde_json::to_string(&c.ty).unwrap(), c.nullable)
        };
        let bigint = exact("select a.ref from (select ref from orders) a full join (select ref from payments) b using (ref)", "ref");
        for sql in [
            "select a.* from (select ref from orders) a full join (select ref from payments) b using (ref)",
            "select a.* from (select ref from orders) a right join (select ref from payments) b using (ref)",
            "with a as (select ref from orders), b as (select ref from payments) select a.* from a full join b using (ref)",
            "select orders.* from orders right join payments using (ref)",
        ] {
            assert_eq!(exact(sql, "ref"), bigint, "{sql}");
        }
        assert_eq!(typed("select sources.* from sources right join payments using (ref)", "ref"), ("unknown".into(), true));
        // A column of a table that isn't STRICT may hold other than its type, so the merged value
        // may too: the STRICT table's column is no exact integer there.
        let star = exact("select accounts.* from accounts right join loose using (id)", "id");
        assert_ne!(star.0, exact("select accounts.id from accounts right join loose using (id)", "id").0);
        assert_eq!(star.1, true);
        // Of one declared type, t's own column; an explicit reference and the other columns of
        // `t.*`, which every release reads alike, keep theirs; and a LEFT JOIN reads t's alike.
        assert_eq!(typed("select users.* from users right join posts using (id)", "id"), ("integer".into(), true));
        assert_eq!(typed("select accounts.id from accounts right join imports using (id)", "id"), ("integer".into(), true));
        assert_eq!(typed("select accounts.* from accounts right join imports using (id)", "name"), ("text".into(), true));
        assert_eq!(typed("select accounts.* from accounts left join imports using (id)", "id"), ("integer".into(), false));
        // A LEFT JOIN keeps the left table's key, and a RIGHT JOIN on another column takes no part.
        assert_eq!(typed("select accounts.* from accounts left join imports using (id) right join c on c.account_id = accounts.id", "id"), ("integer".into(), true));
        assert_eq!(typed("select accounts.* from accounts left join imports using (id) right join ledger using (id)", "id"), ("integer".into(), true));
    }

    #[test]
    fn a_views_star_is_typed_the_same_the_first_time_its_columns_are_read() {
        // To name a view's columns SQLite expands a copy of its SELECT and frees it, the first time a
        // statement reads the view, then expands another copy to read. What a `t.*` beside a RIGHT or
        // FULL JOIN's USING reads is the second's, whatever memory the first left behind.
        let ddl = [
            "create table accounts (id integer primary key, name text not null) strict",
            "create table imports (id text not null primary key, note text) strict",
            "create table ledger (id integer primary key, amount int) strict",
            "create table users (id integer primary key, name text not null)",
            "create table posts (id integer primary key, title text not null)",
            "create view plain as select id, name from accounts",
            "create view stars as select accounts.* from accounts right join imports using (id)",
            "create view full_stars as select accounts.* from accounts full join imports using (id)",
            "create view natural_stars as select accounts.* from accounts natural right join imports",
            "create view named (id, label) as select accounts.* from accounts right join imports using (id)",
            "create view after_note as select imports.note, accounts.* from accounts right join imports using (id)",
            "create view through_subquery as select s.* from (select accounts.* from accounts right join imports using (id)) s",
            "create view through_with as with q as (select accounts.* from accounts right join imports using (id)) select * from q",
            "create view through_view as select * from stars",
            "create view first_arm as select accounts.* from accounts right join imports using (id) union all select id, name from users",
            "create view second_arm as select id, name from users union all select accounts.* from accounts right join imports using (id)",
            "create view grouped as select a.* from (accounts a join ledger using (id)) right join imports using (id)",
            "create view same_type as select users.* from users right join posts using (id)",
        ];
        let unknown = ("unknown".to_string(), true);
        let integer = |nullable| ("integer".to_string(), nullable);
        for (i, (sql, id)) in [
            ("select * from stars", &unknown),
            ("select * from full_stars", &unknown),
            ("select * from natural_stars", &unknown),
            ("select * from named", &unknown),
            ("select * from after_note", &unknown),
            ("select * from through_subquery", &unknown),
            ("select * from through_with", &unknown),
            ("select * from through_view", &unknown),
            ("select * from first_arm", &unknown),
            ("select * from second_arm", &unknown),
            ("select * from grouped", &unknown),
            ("select s.* from stars s right join ledger using (id)", &unknown),
            ("select a.id from stars a, full_stars b", &unknown),
            ("select s.id from plain p, stars s", &unknown),
            ("with q as (select * from stars) select a.id from q a, q b", &unknown),
            // One view's star is no other's: each of these reads a column with one type.
            ("select p.id from stars s, plain p", &integer(false)),
            ("select p.id from plain p, stars s", &integer(false)),
            ("select id from plain where id in (select id from stars)", &integer(false)),
            ("select * from same_type", &integer(true)),
        ]
        .into_iter()
        .enumerate()
        {
            // A schema of its own, so the first analysis is the first to read the views.
            let mut ddl: Vec<String> = ddl.iter().map(|s| s.to_string()).collect();
            ddl.push(format!("create table schema_{i} (x int)"));
            for read in ["first", "second"] {
                let a = analyze_ddl(sql, &ddl, &Extras::default()).analysis;
                assert!(a.diagnostics.is_empty(), "{sql}: {:?}", a.diagnostics);
                assert_eq!(&col(&a, "id"), id, "{sql}, the {read} read");
            }
            ddl.push(format!("create table tree_{i} (x int)"));
            let read = || format!("{:?}", tree::analyze(&ddl, sql, sql, &[], None).unwrap().statement);
            assert_eq!(read(), read(), "{sql}");
        }
    }

    #[test]
    fn a_cast_parameter_is_its_casts_type_and_a_bare_one_its_columns() {
        // A `:name::type` cast compiles to `CAST(? AS type)`, and `::json` to `json(?)`: the
        // parameter is the cast's type and takes no NULL, written whole or not. A bare one written whole (an INSERT's values, every row of a
        // VALUES list, an UPDATE's or an upsert's SET, a row value's elements) is as nullable as
        // its column; a column a CHECK refuses NULL in, by a conjunct `col is not null`, is not.
        // Neither takes NULL coalesced or tested for NULL; either takes it cast to `nullable(…)`.
        let ddl = vec!["create table users (id integer primary key, name text not null, email text unique, score real, n integer, doc text, meta text not null default '{}', nick text check (nick is not null), code text check (length(code) > 0 and code is not null), tag text check (tag <> '')) strict".to_string()];
        let types = |sql: &str| {
            let a = analyze_ddl(sql, &ddl, &Extras::default()).analysis;
            assert!(a.diagnostics.is_empty(), "{sql}: {:?}", a.diagnostics);
            a.params.iter().map(|p| format!("{}{}", p.name, if p.nullable { "?" } else { "" })).collect::<Vec<_>>().join(" ")
        };
        for (sql, want) in [
            ("insert into users (name, email) values (:name, :email) on conflict (email) do update set name = excluded.name returning id", "name email?"),
            ("insert into users (name, email) values (CAST(:name AS TEXT), CAST(:email AS TEXT)) on conflict (email) do update set name = excluded.name returning id", "name email"),
            ("insert into users (name, email, score, n, doc, meta) values (:name, :email, :score, :n, :doc, :meta)", "name email? score? n? doc? meta"),
            ("insert into users (name, email, score, n, doc, meta) values (CAST(:name AS TEXT), CAST(:email AS TEXT), CAST(:score AS NUMERIC), CAST(:n AS INTEGER), json(:doc), jsonb(:meta))", "name email score n doc meta"),
            ("insert into users (name, email) values (:a, :b), (:c, CAST(:d AS TEXT))", "a b? c d"),
            ("update users set email = :email, name = :name, score = :score, n = CAST(:n AS INTEGER), doc = json(:doc) where id = :id", "email? name score? n doc id"),
            ("update users set (name, email) = (:name, :email) where id = :id", "name email? id"),
            ("update users set (name, email) = (CAST(:name AS TEXT), CAST(:email AS TEXT)) where id = CAST(:id AS INTEGER)", "name email id"),
            ("insert into users (name, email) values ('a', 'b') on conflict (email) do update set email = :e, n = CAST(:n AS INTEGER), name = :name", "e? n name"),
            ("update users set email = CAST(CAST(:e AS INTEGER) AS TEXT), meta = json(:m) where id = 1", "e m"),
            ("insert into users (name, nick, code, tag) values (:name, :nick, :code, :tag)", "name nick code tag?"),
            ("update users set nick = :nick, code = :code, tag = :tag where id = :id", "nick code tag? id"),
            ("update users set n = coalesce(CAST(:n AS INTEGER), n), doc = ifnull(json(:doc), doc), score = coalesce(:s, score) where id = CAST(:id AS INTEGER)", "n doc s id"),
            ("select id from users where (json(:doc) is null or doc = json(:d)) and :x is not null", "doc d x"),
            ("insert into users (name, email) select CAST(:name AS TEXT), CAST(:email AS TEXT)", "name email"),
            ("insert into users (name, email) select :name, :email", "name email?"),
        ] {
            assert_eq!(types(sql), want, "{sql}");
        }
        // Cast to `nullable(…)`, a parameter takes NULL, written whole or not, bare (a typed JSON
        // one is) or under its cast; written whole to a column that refuses NULL, by its NOT NULL
        // or a CHECK, it is an error at the parameter.
        let ddl: Vec<String> = ddl.iter().map(|s| s.to_string()).collect();
        let sql = "insert into users (name, email, nick, doc, meta) values (CAST(:name AS TEXT), CAST(:email AS TEXT), CAST(:nick AS TEXT), :doc, json(:meta))";
        let a = marked(sql, &ddl, &["name", "email", "nick", "doc", "meta"]);
        assert_eq!(a.params.iter().map(|p| p.nullable).collect::<Vec<_>>(), [true; 5]);
        let said = |p: &str, column: &str| format!("The parameter {p} is cast to nullable(…), but it is written to users.{column}, which refuses null: cast it to its type alone.");
        assert_eq!(a.diagnostics.iter().map(|d| (&sql[d.start..d.start + d.length], d.message.clone())).collect::<Vec<_>>(), [(":name", said(":name", "name")), (":nick", said(":nick", "nick")), (":meta", said(":meta", "meta"))]);
        // Written whole by the one SELECT that feeds the INSERT, as a VALUES item is.
        let sql = "insert into users (name, email) select CAST(:name AS TEXT), CAST(:email AS TEXT)";
        let a = marked(sql, &ddl, &["name", "email"]);
        assert_eq!(a.diagnostics.iter().map(|d| (&sql[d.start..d.start + d.length], d.message.clone())).collect::<Vec<_>>(), [(":name", said(":name", "name"))]);
        let a = marked("update users set email = CAST(:e AS TEXT), n = coalesce(CAST(:n AS INTEGER), n) where id = 1", &ddl, &["e", "n"]);
        assert!(a.diagnostics.is_empty(), "{:?}", a.diagnostics);
        assert_eq!(a.params.iter().map(|p| p.nullable).collect::<Vec<_>>(), [true, true]);
    }

    #[test]
    fn a_parameter_takes_the_type_its_call_case_or_compound_stands_in() {
        assert_eq!(param(&analysis("select id from users where name = coalesce(:a, :b)"), "a"), "text");
        assert_eq!(param(&analysis("select id from users where name = coalesce(:a, :b)"), "b"), "text");
        assert_eq!(param(&analysis("select id from users where name = case when id > 1 then :a else :b end"), "a"), "text");
        assert_eq!(param(&analysis("select id from users where name = iif(id > 1, :a, 'x')"), "a"), "text");
        assert_eq!(param(&analysis("select case :kind when 'a' then 1 else 2 end as k from users"), "kind"), "text");
        assert_eq!(param(&analysis("select name from users union all select :x"), "x"), "text");
        assert_eq!(param(&analysis("select :x union all select name from users"), "x"), "text");
        // A call whose result is not an argument's gives none of its own context.
        assert_eq!(param(&analysis("select id from users where name = printf(:f, 1)"), "f"), "text");
        assert_eq!(param(&analysis("select :x as v"), "x"), "unknown");
    }

    #[test]
    fn an_outer_joins_on_term_pins_its_right_side_but_groups_nothing() {
        // SQLite moves the ON terms into the WHERE: `u.id = :id` restricts which user a post
        // meets, and the posts that meet none have NULL there, a second group.
        assert_eq!(analysis("select u.name, count(*) as n from posts p left join users u on u.id = :id and u.id = p.user_id group by u.name").cardinality, "many");
        assert_eq!(analysis("select u.name, count(*) as n from posts p left join users u on u.id = p.user_id where u.id = :id group by u.name").cardinality, "at_most_one");
        // The ON term still pins the right side against a pinned left one.
        assert_eq!(analysis("select p.title, u.name from posts p left join users u on u.id = :u where p.id = :id").cardinality, "at_most_one");
    }

    #[test]
    fn an_insert_returns_no_row_where_something_can_skip_it() {
        let count = |sql: &str, extra: &[&str]| {
            let mut schema = ddl();
            schema.extend(extra.iter().map(|s| s.to_string()));
            analyze_ddl(sql, &schema, &Extras::default()).analysis.cardinality
        };
        let insert = "insert into users (name) values (:n) returning id";
        assert_eq!(count(insert, &[]), "one");
        // A BEFORE trigger's RAISE(IGNORE) skips the row; an AFTER trigger cannot.
        assert_eq!(count(insert, &["create trigger skip before insert on users begin select raise(ignore) where new.name = 'x'; end"]), "at_most_one");
        assert_eq!(count(insert, &["create trigger untimed insert on users begin select 1; end"]), "at_most_one", "BEFORE is the default");
        assert_eq!(count(insert, &["create trigger later after insert on users begin select 1; end"]), "one");
        // `DO UPDATE … WHERE` leaves a conflicting row alone and returns nothing for it.
        assert_eq!(count("insert into users (id, name) values (:id, :n) on conflict (id) do update set name = excluded.name where users.score > 1 returning id", &[]), "at_most_one");
        assert_eq!(count("insert into users (id, name) values (:id, :n) on conflict (id) do update set name = excluded.name returning id", &[]), "one");
        // A later ON CONFLICT clause is tried as the first is.
        assert_eq!(count("insert into users (id, name) values (:id, :n) on conflict (id) do update set name = excluded.name on conflict do nothing returning id", &[]), "at_most_one");
        // A constraint declared ON CONFLICT IGNORE skips the row, unless the statement's own OR
        // clause says otherwise.
        let declared = |sql: &str, table: &str| {
            let schema = vec![table.to_string()];
            analyze_ddl(sql, &schema, &Extras::default()).analysis.cardinality
        };
        assert_eq!(declared("insert into t (k) values (:k) returning id", "create table t (id integer primary key, k text unique on conflict ignore)"), "at_most_one");
        assert_eq!(declared("insert into t (k) values (:k) returning id", "create table t (id integer primary key, k text not null on conflict ignore)"), "at_most_one");
        assert_eq!(declared("insert into t (id) values (:id) returning id", "create table t (id integer primary key on conflict ignore, k text)"), "at_most_one");
        assert_eq!(declared("insert into t (a, b) values (:a, :b) returning a", "create table t (a integer, b integer, unique (a, b) on conflict ignore)"), "at_most_one");
        assert_eq!(declared("insert or abort into t (k) values (:k) returning id", "create table t (id integer primary key, k text unique on conflict ignore)"), "one");
        assert_eq!(declared("insert into t (k) values (:k) returning id", "create table t (id integer primary key, k text unique on conflict replace)"), "one");
    }

    #[test]
    fn a_json_object_of_an_odd_count_is_an_error_where_sqlite_runs_it() {
        let schema: Vec<String> = [
            "create table t (id integer primary key, name text)",
            "create view inner_v as select json_object('a') as j, id from t",
            "create view outer_v as select j, id from inner_v",
            "create view ordered as select id from t order by json_object('a')",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let odd = |sql: &str| analyze_ddl(sql, &schema, &Extras::default()).analysis.diagnostics.iter().filter(|d| d.code == 15).count();
        // A CREATE TABLE ... AS runs its SELECT as it makes the table, and an EXPLAIN runs nothing.
        assert_eq!(odd("create table copied as select json_object('a') as j"), 1);
        assert_eq!(odd("explain create table copied as select json_object('a') as j"), 0);
        assert_eq!(odd("explain select json_object('a') as j"), 0);
        // A view's call runs where the statement reads its column; a view a view reads, and a
        // view's ORDER BY, SQLite may leave out.
        assert_eq!(odd("select j from inner_v"), 1);
        assert_eq!(odd("select id from inner_v"), 0);
        assert_eq!(odd("select count(*) as n from outer_v"), 0);
        assert_eq!(odd("select id from ordered"), 0);
    }

    /// What a statement may do, as the analysis says it, on a schema with an index, an FTS5 table
    /// and its vocabulary, an FTS4 table, a dbstat table and a view.
    fn capabilities_of(sql: &str, extras: &Extras) -> crate::types::Capabilities {
        analysis_of(sql, extras).capabilities.unwrap()
    }

    fn read_only(sql: &str, extras: &Extras) -> bool {
        analysis_of(sql, extras).read_only
    }

    fn analysis_of(sql: &str, extras: &Extras) -> Analysis {
        let schema = [
            "create table t (id integer primary key, name text, data text)",
            "create index t_name on t (name)",
            "create table other (id integer primary key, name text)",
            "create view names as select name from other",
            "create virtual table docs using fts5 (body)",
            "create virtual table words using fts5vocab (docs, row)",
            "create virtual table pages using dbstat",
            "create virtual table notes using fts4 (body)",
        ]
        .map(String::from);
        let analysis = analyze_ddl(sql, &schema, extras).analysis;
        assert!(analysis.diagnostics.is_empty(), "{sql}: {:?}", analysis.diagnostics);
        analysis
    }

    fn named(tables: &[(&str, crate::types::Access)]) -> crate::types::Capabilities {
        let mut capabilities = crate::types::Capabilities::default();
        for (table, access) in tables {
            capabilities.touch(*table, *access);
        }
        capabilities
    }

    /// Any table, with the effects named.
    fn any_table(ddl: bool, session: bool, external: bool) -> crate::types::Capabilities {
        let mut capabilities = crate::types::Capabilities { ddl, session, external, ..Default::default() };
        capabilities.unknown_tables();
        capabilities
    }

    #[test]
    fn a_pragma_does_the_same_as_a_command_and_as_a_table() {
        use crate::types::Access::Read;
        // PRAGMA optimize may run ANALYZE, which makes and writes sqlite_stat1; a check reads every
        // table and changes nothing.
        for (pragma, changes) in [("optimize", true), ("integrity_check", false), ("quick_check", false), ("foreign_key_check", false)] {
            let expected = any_table(changes, false, false);
            for sql in [format!("pragma {pragma}"), format!("select * from pragma_{pragma}"), format!("select * from main.pragma_{pragma}"), format!("select * from pragma_{pragma} where arg = 1"), format!("select count(*) as n from t, pragma_{pragma}"), format!("select * from pragma_{pragma}(1)")] {
                assert_eq!(capabilities_of(&sql, &Extras::default()), expected, "{sql}");
                assert_eq!(read_only(&sql, &Extras::default()), sql.starts_with("select") && !changes, "{sql}");
            }
        }
        // One that reads a setting or the schema reads no table's rows, with or without parentheses.
        for sql in ["select * from pragma_table_info('t')", "select * from pragma_table_info where arg = 't'", "select name from pragma_index_list('t')", "select * from pragma_journal_mode", "select * from pragma_user_version", "select name from pragma_function_list"] {
            assert_eq!(capabilities_of(sql, &Extras::default()), named(&[]), "{sql}");
        }
        assert_eq!(capabilities_of("select t.id, c.name from t join pragma_table_info('t') c", &Extras::default()), named(&[("t", Read)]));
        // A value sets something, but a table to describe or a number of errors to report.
        assert_eq!(capabilities_of("pragma user_version = 5", &Extras::default()), crate::types::Capabilities { ddl: true, session: true, ..named(&[]) });
        assert_eq!(capabilities_of("pragma table_info(t)", &Extras::default()), named(&[]));
        // A limit on the heap is the whole process's.
        assert_eq!(capabilities_of("pragma hard_heap_limit = 1000", &Extras::default()), crate::types::Capabilities { ddl: true, session: true, external: true, ..named(&[]) });
        assert_eq!(capabilities_of("pragma integrity_check(5)", &Extras::default()), any_table(false, false, false));
    }

    #[test]
    fn sqlite_s_own_functions_and_modules_reach_nothing_the_statement_does_not_name() {
        use crate::types::Access::Read;
        let none = Extras::default();
        for (sql, tables) in [
            ("select data ->> '$.a' as a, data -> 'b' as b from t", vec![("t", Read)]),
            ("select value from json_each('[1,2]')", vec![]),
            ("select t.id from t, json_each(t.data) j where j.value = 1", vec![("t", Read)]),
            ("select body from docs where docs match 'x'", vec![("docs", Read)]),
            ("select body from docs('x')", vec![("docs", Read)]),
            ("select highlight(docs, 0, '[', ']') as h from docs where docs match 'x' order by rank", vec![("docs", Read)]),
            ("select term from words where term like 'a%'", vec![("words", Read)]),
            ("select fts5_source_id() as v, sqlite_version() as w, unistr('a') as u", vec![]),
            ("select name from names", vec![("names", Read), ("other", Read)]),
            ("select value from generate_series(1, 3)", vec![]),
            ("select uuid4() as id, vector_extract(vector('[1]')) as v", vec![]),
            ("select id from t where name regexp 'x'", vec![("t", Read)]),
            // Functions SQLite does not mark innocuous, but which read only what they are given.
            ("select snippet(notes) as s, offsets(notes) as o, matchinfo(notes) as m from notes where notes match 'x'", vec![("notes", Read)]),
            ("select median(id) as m, percentile(id, 50) as p from t", vec![("t", Read)]),
            // A FILTER's subquery, and an UPDATE's FROM below, read their tables too.
            ("select count(*) filter (where id in (select id from other)) as n from t", vec![("other", Read), ("t", Read)]),
        ] {
            assert_eq!(capabilities_of(sql, &none), named(&tables), "{sql}");
            assert!(read_only(sql, &none), "{sql}");
        }
        // FTS3's optimize() merges the table's index, a write through a SELECT.
        assert_eq!(capabilities_of("select optimize(notes) as o from notes limit 1", &none), any_table(false, false, false));
        assert!(!read_only("select optimize(notes) as o from notes limit 1", &none));
        // An upsert's DO UPDATE reads what its subquery reads, which SQLite resolves after the INSERT.
        assert_eq!(capabilities_of("insert into t (id, name) values (1, 'x') on conflict (id) do update set name = (select name from other) where t.id in (select id from names)", &none), named(&[("names", Read), ("other", Read), ("t", crate::types::Access::Write)]));
        let mut written = named(&[("other", Read), ("t", crate::types::Access::Write)]);
        assert_eq!(capabilities_of("update t set name = o.name from other o where o.id = t.id", &none), written, "update from");
        written.touch("names", Read);
        assert_eq!(capabilities_of("update t set name = n.name from names n", &none), written, "update from a view");
        // dbstat and sqlite_dbpage read every table's pages, by their module's own table or one of the schema.
        for sql in ["select * from dbstat", "select * from dbstat('main')", "select name from pages", "select pgno from sqlite_dbpage", "select rtreecheck('boxes') as r"] {
            assert_eq!(capabilities_of(sql, &none), any_table(false, false, false), "{sql}");
            assert!(read_only(sql, &none), "{sql}");
        }
        // A write to a virtual table writes what its module keeps, which the statement does not name.
        for sql in ["insert into docs (body) values ('x')", "insert into docs (docs) values ('optimize')", "insert into sqlite_dbpage (pgno, data) values (1, x'00')"] {
            assert_eq!(capabilities_of(sql, &none), any_table(false, false, false), "{sql}");
        }
    }

    #[test]
    fn a_function_of_the_hosts_runs_code_the_engine_does_not_read() {
        let unread = || any_table(true, true, true);
        let registered = Extras { total: vec![TotalFunction { name: "slugify".into(), arity: 1, returns: Affinity::Text }], host: None };
        assert!(!read_only("select slugify(name) as s from t", &registered));
        for sql in [
            "select slugify(name) as s from t",
            "select count(*) filter (where slugify(name) = 'x') as n from t",
            "select id from t where id in (select id from other where slugify(name) = 'x')",
            "update t set name = o.n from (select id, slugify(name) as n from other) o where o.id = t.id",
            "insert into t (name) values (slugify('A')) returning slugify(name) as s",
        ] {
            assert_eq!(capabilities_of(sql, &registered), unread(), "{sql}");
        }
        // In a view the statement reads, too.
        let schema = ["create table t (id integer primary key, name text)", "create view slugs as select slugify(name) as s from t"].map(String::from);
        assert_eq!(analyze_ddl("select s from slugs", &schema, &registered).analysis.capabilities.unwrap(), unread());
        // A function the host's SQLite lists that this one lacks is the host's, load_extension
        // among them, which this SQLite leaves out: without the host's list, a call to it is refused.
        let listing = |names: &[&str]| Extras { total: vec![], host: Some(names.iter().map(|&name| HostFunction { name: name.into(), arity: -1, kind: 's', builtin: true }).collect()) };
        assert_eq!(capabilities_of("select load_extension('x') as e", &listing(&["load_extension"])), unread());
        let refused = analyze_ddl("select load_extension('x') as e", &[], &Extras::default()).analysis;
        assert!(refused.diagnostics.iter().any(|d| d.message.contains("no such function: load_extension")), "{:?}", refused.diagnostics);
        // One both have is this SQLite's, but where the host's SQLite lists one of the name that it
        // does not build in, which the host's connection registers in the built-in's place.
        assert_eq!(capabilities_of("select lower(name) as n from t", &listing(&["lower"])), named(&[("t", crate::types::Access::Read)]));
        let mut replaced = listing(&["lower"]);
        replaced.host.as_mut().unwrap().push(HostFunction { name: "lower".into(), arity: 1, kind: 's', builtin: false });
        assert_eq!(capabilities_of("select lower(name) as n from t", &replaced), unread());
        assert!(!read_only("select lower(name) as n from t", &replaced));
        // An extension's function the host lists as not built in, as SQLite lists FTS5's, is one
        // this build has too, and no stand-in.
        let mut extension = listing(&["match"]);
        extension.host.as_mut().unwrap().push(HostFunction { name: "match".into(), arity: 2, kind: 's', builtin: false });
        assert!(read_only("select body from docs where docs match 'x'", &extension));
        // A default, a CHECK or an index that calls one runs it as a row is written, and a read does not.
        let schema = [
            "create table ids (id text default (app_id()), n integer)",
            "create table checked (data text check (app_valid(data)))",
            "create table indexed (name text)",
            "create index by_slug on indexed (slugify(name))",
            "create table plain (n integer)",
        ]
        .map(String::from);
        let calls = Extras { total: ["app_id", "app_valid"].map(|name| TotalFunction { name: name.into(), arity: if name == "app_id" { 0 } else { 1 }, returns: Affinity::Any }).to_vec(), host: None };
        // SQLite checks no function a DEFAULT names as it makes the table, so where the replay
        // knows none of these names either, the INSERT that takes the default still prepares.
        for extras in [&calls, &Extras::default()] {
            for sql in ["insert into ids (n) values (1)", "insert into checked (data) values ('{}')", "update checked set data = '{}'", "delete from indexed", "select * from pragma_integrity_check", "pragma quick_check"] {
                let analysis = analyze_ddl(sql, &schema, extras).analysis;
                assert!(analysis.diagnostics.is_empty(), "{sql}: {:?}", analysis.diagnostics);
                assert_eq!(analysis.capabilities.unwrap(), unread(), "{sql}");
                assert!(!analysis.read_only, "{sql}");
            }
            // A DELETE runs no default or CHECK, and a read or a key check none of the schema's.
            for (sql, capabilities) in [
                ("select data from checked", named(&[("checked", crate::types::Access::Read)])),
                ("select name from indexed", named(&[("indexed", crate::types::Access::Read)])),
                ("delete from checked", named(&[("checked", crate::types::Access::Write)])),
                ("insert into plain (n) values (1)", named(&[("plain", crate::types::Access::Write)])),
                ("select * from pragma_foreign_key_check", any_table(false, false, false)),
            ] {
                assert_eq!(analyze_ddl(sql, &schema, extras).analysis.capabilities.unwrap(), capabilities, "{sql}");
            }
        }
        // A VIRTUAL generated column is computed where a statement reads it, through another
        // generated column and a view too; a STORED one where a row is written.
        let generated = [
            "create table docs (id integer primary key, body text, valid int generated always as (app_valid(body)) virtual, flag int generated always as (valid + 1) virtual, slug text generated always as (lower(body)) virtual, kept int generated always as (app_valid(body)) stored, kept_flag int generated always as (kept + 1) virtual)",
            "create table marks (id integer primary key, x int)",
            "create view checked_docs as select valid from docs",
        ]
        .map(String::from);
        for extras in [&calls, &Extras::default()] {
            // A VIRTUAL column that reads a STORED one reads its stored value.
            for (sql, runs) in [("select valid from docs", true), ("select flag from docs", true), ("select * from docs", true), ("select valid from checked_docs", true), ("select slug, kept, kept_flag, body from docs", false), ("select count(*) as n from docs", false)] {
                let analysis = analyze_ddl(sql, &generated, extras).analysis;
                assert!(analysis.diagnostics.is_empty(), "{sql}: {:?}", analysis.diagnostics);
                let expected = if runs { unread() } else { named(&[("docs", crate::types::Access::Read)]) };
                assert_eq!(analysis.capabilities.unwrap(), expected, "{sql}");
                assert_eq!(analysis.read_only, !runs, "{sql}");
            }
            // So is one an upsert's DO UPDATE reads.
            let upsert = "insert into marks (id, x) values (1, 2) on conflict (id) do update set x = (select valid from docs limit 1)";
            assert_eq!(analyze_ddl(upsert, &generated, extras).analysis.capabilities.unwrap(), unread(), "{upsert}");
        }
        // A check of the tables runs no default.
        let defaults = ["create table ids (id text default (app_id()), n integer)".to_string()];
        for sql in ["select * from pragma_integrity_check", "pragma quick_check"] {
            let analysis = analyze_ddl(sql, &defaults, &Extras::default()).analysis;
            assert_eq!(analysis.capabilities.unwrap(), any_table(false, false, false), "{sql}");
            assert_eq!(analysis.read_only, sql.starts_with("select"), "{sql}");
        }
    }

    #[test]
    fn every_table_of_a_statement_is_named_however_many() {
        let tables: Vec<String> = (0..300).map(|k| format!("t{k}")).collect();
        let schema: Vec<String> = tables.iter().map(|t| format!("create table {t} (a integer)")).collect();
        let union = tables.iter().map(|t| format!("select a from {t}")).collect::<Vec<_>>().join(" union all ");
        let capabilities = analyze_ddl(&union, &schema, &Extras::default()).analysis.capabilities.unwrap();
        assert_eq!(capabilities, named(&tables.iter().map(|t| (t.as_str(), crate::types::Access::Read)).collect::<Vec<_>>()));
    }

    #[test]
    fn what_a_virtual_table_prepares_as_it_connects_is_not_the_statement() {
        // A virtual table of a module the replay lacks fails after it has changed the schema, which
        // SQLite then unloads, so the next statement on an FTS5 or R*Tree table connects it, and
        // its module prepares statements of its own while SQLite prepares this one.
        let schema = [
            "create table notes (id integer primary key, body text)",
            "create virtual table docs using fts5 (body)",
            "create virtual table boxes using rtree (id, x0, x1)",
            "create virtual table vecs using app_module (embedding)",
        ]
        .map(String::from);
        for (sql, kind, tables) in [
            ("insert into docs (rowid, body) values (1, 'x')", StatementKind::Insert, None),
            ("insert into boxes (id, x0, x1) values (1, 2, 3)", StatementKind::Insert, None),
            ("delete from notes where id in (select rowid from docs where docs match 'x')", StatementKind::Delete, Some(named(&[("docs", crate::types::Access::Read), ("notes", crate::types::Access::Write)]))),
            ("select id from boxes where x0 > 1", StatementKind::Select, Some(named(&[("boxes", crate::types::Access::Read)]))),
        ] {
            let analysis = analyze_ddl(sql, &schema, &Extras::default()).analysis;
            assert_eq!(analysis.kind, Some(kind), "{sql}");
            assert_eq!(analysis.read_only, kind == StatementKind::Select, "{sql}");
            match tables {
                Some(tables) => assert_eq!(analysis.capabilities.unwrap(), tables, "{sql}"),
                None => assert!(analysis.capabilities.unwrap().tables_unknown(), "{sql}"),
            }
        }
    }

    #[test]
    fn a_triggers_header_is_read_whatever_stops_the_replay_making_it() {
        let read = |schema: &[&str], sql: &str| {
            let schema: Vec<String> = schema.iter().map(|s| s.to_string()).collect();
            let a = analyze_ddl(sql, &schema, &Extras::default()).analysis;
            assert!(a.diagnostics.is_empty(), "{sql}: {:?}", a.diagnostics);
            a.cardinality
        };
        let table = "create table t (id integer primary key, name text)";
        let fts = ["CREATE VIRTUAL TABLE docs using fts5(body)", "CREATE TABLE 'docs_content'(id INTEGER PRIMARY KEY, c0)", table];
        // On a shadow table, which SQLite makes with defensive mode off: RAISE(IGNORE) returns no row.
        let shadow = "create trigger skip before insert on docs_content when new.c0 = 'x' begin select raise(ignore); end";
        assert_eq!(read(&[fts[0], fts[1], shadow], "insert into docs_content (id, c0) values (:id, :c) returning id"), "at_most_one");
        // One that writes a shadow table, and one whose body this SQLite does not parse.
        for body in ["insert into docs_content (id) values (1)", "frobnicate new.name"] {
            let trigger = format!("create trigger skip before insert on t begin {body}; end");
            assert_eq!(read(&[fts[0], fts[1], fts[2], &trigger], "insert into t (name) values (:n) returning id"), "at_most_one", "{body}");
        }
        // A trigger the replay could not make is no failed step: another error stands alone.
        let failing: Vec<String> = [fts[0], fts[1], shadow].iter().map(|s| s.to_string()).collect();
        assert_eq!(analyze_ddl("select nope from docs_content", &failing, &Extras::default()).analysis.diagnostics.iter().map(|d| d.message.as_str()).collect::<Vec<_>>(), ["no such column: nope"]);
        // An INSTEAD OF trigger lets a write to its view through all the same.
        let view = "create view v as select id, name from t";
        assert_eq!(read(&[table, view, "create trigger ins instead of insert on v begin frobnicate new.name; end"], "insert into v (name) values (:n)"), "none");
    }

    #[test]
    fn a_trigger_is_read_after_a_step_that_failed_once_it_changed_the_schema() {
        // A virtual table of a module the replay lacks fails after it has changed the schema,
        // which SQLite then unloads: the triggers are still read, and a BEFORE trigger may skip the
        // row an INSERT returns; and their bodies, which call the application's functions, are dropped.
        let schema: Vec<String> = [
            "create table books (id integer primary key, title text)",
            "create trigger skip before insert on books begin select raise(ignore) where app_function(new.title); end",
            "create virtual table notes using app_module(body)",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let insert = analyze_ddl("insert into books (title) values (:t) returning id", &schema, &Extras::default()).analysis;
        assert!(insert.diagnostics.is_empty(), "{:?}", insert.diagnostics);
        assert_eq!(insert.cardinality, "at_most_one");
    }

    #[test]
    fn a_write_to_a_view_goes_through_its_instead_of_trigger() {
        let schema = vec![
            "create table w (id integer primary key, k text not null, v integer)".to_string(),
            "create view wv as select id, k, v from w".to_string(),
            "create trigger wv_insert instead of insert on wv when lookup(new.k) begin insert into w (k, v) values (new.k, new.v); end".to_string(),
            "create trigger \"wv update\" instead of update of v on main.wv begin update w set v = new.v where id = old.id; end".to_string(),
        ];
        let analysis = |sql: &str| analyze_ddl(sql, &schema, &Extras::default()).analysis;
        let insert = analysis("insert into wv (k, v) values (42, 9) returning k");
        assert!(insert.diagnostics.is_empty(), "{:?}", insert.diagnostics);
        // Returned as written, with no affinity: the INTEGER 42 for a column of TEXT affinity.
        assert_eq!(col(&insert, "k"), ("unknown".into(), true));
        assert!(analysis("update wv set v = :v where id = :id").diagnostics.is_empty());
        // The trigger fires on an update of `v` alone: SQLite refuses an update of `k`, and so does
        // its type check. A view with no trigger for the write stays read-only.
        assert_eq!(analysis("update wv set k = :k").diagnostics.first().map(|d| d.message.as_str()), Some("cannot modify wv because it is a view"));
        assert_eq!(analysis("delete from wv").diagnostics.first().map(|d| d.message.as_str()), Some("cannot modify wv because it is a view"));
        // SQLite reads the header however it is written: a comment that names another table, a
        // keyword for a name, a schema.
        let mut written = schema.clone();
        written.push("CREATE TRIGGER main.\"before\" /* on w */ INSTEAD OF DELETE ON wv -- on w\n BEGIN DELETE FROM w WHERE id = old.id; END".to_string());
        assert!(analyze_ddl("delete from wv where id = :id", &written, &Extras::default()).analysis.diagnostics.is_empty());
    }

    #[test]
    fn a_unique_key_bounds_only_a_comparison_under_its_own_collation() {
        let count = |sql: &str| {
            let mut schema = ddl();
            schema.push("create table c (id integer primary key, e text collate nocase, b text unique)".into());
            schema.push("create unique index c_e on c (e collate binary)".into());
            analyze_ddl(sql, &schema, &Extras::default()).analysis.cardinality
        };
        // `e` compares under NOCASE, and its unique index tells 'A' from 'a'.
        assert_eq!(count("select id from c where e = :e"), "many");
        assert_eq!(count("select id from c where b = :b"), "at_most_one");
        assert_eq!(count("select id from c where b = :b collate nocase"), "many");
        assert_eq!(count("select e from c where id = :id"), "at_most_one");
    }

    #[test]
    fn a_function_the_host_registers_over_a_built_in_proves_nothing_strict() {
        let lower = Extras { total: vec![TotalFunction { name: "lower".into(), arity: 1, returns: Affinity::Text }], host: None };
        let nullable = |extras: &Extras| col(&analyze_ddl("select email from users where lower(email) = :e", &ddl(), extras).analysis, "email").1;
        assert!(!nullable(&Extras::default()));
        assert!(nullable(&lower));
    }

    #[test]
    fn a_check_keeps_a_text_column_to_the_strings_it_lists() {
        let ddl = [
            "create table orders (id integer primary key, status text not null check (status in ('open', 'paid')), tier varchar(10) check (tier is null or tier in ('free', 'pro', 'max') and tier <> 'max' and tier in ('free', 'pro')), note text)",
            "create table loose (id integer primary key, a text collate nocase check (a in ('open', 'paid')), b text collate rtrim check (b in ('open', 'paid')), c text check (upper(c) in ('OPEN', 'PAID')), d text check (d in ('open', 'paid') or id = 1), e text check (e in ('open' collate nocase)), n integer check (n in (1, 2)), m text check (m in ('1', 2)), u check (u in ('open', 'paid')))",
            "create table odd (id integer primary key, one text check (one in ('only')), a text check (a in ('1', '2') and a in ('1', 2)))",
            "create view v as select id, status as s from orders",
            "create table lowered (id integer primary key, s text check (s in ('open', 'paid')))",
            "create trigger lower_s before insert on lowered begin insert into orders (id, status) values (new.id, lower(new.s)); select raise(ignore); end",
        ]
        .map(String::from);
        let short = |sql: &str| {
            let analysis = analyze_ddl(sql, &ddl, &Extras::default()).analysis;
            let types = |all: Vec<String>| all.join(" ");
            (types(analysis.params.iter().map(|p| p.ty.short()).collect()), types(analysis.columns.iter().map(|c| c.ty.short()).collect()))
        };
        let listed = |sql: &str| short(sql).1.matches('\'').count() / 2;
        assert_eq!(listed("select status, tier from orders"), 4);
        assert_eq!(listed("select x.s from (select s from v) x"), 2);
        assert_eq!(listed("select status from orders union all select 'other'"), 3);
        assert_eq!(listed("select status from orders union all select note from orders"), 0);
        assert_eq!(listed("select a, b, c, d, e, n, m, u from loose"), 0);
        assert_eq!((listed("select one from odd"), listed("select a from odd")), (1, 2));
        assert_eq!(listed("select upper(status) as s from orders"), 0);
        assert_eq!(listed("update orders set note = 'x' returning status"), 2);
        // A bare parameter written whole to the column takes its list, and one cast none.
        let params = |sql: &str| short(sql).0.matches('\'').count() / 2;
        assert_eq!(params("insert into orders (id, status, tier) values (:id, :status, :tier)"), 4);
        assert_eq!(params("update orders set status = :status where id = :id"), 2);
        assert_eq!(params("insert into orders (id, status, note) values (:id, :status, :status)"), 2);
        assert_eq!(params("insert into orders (id, note, status) values (:id, :status, :status)"), 2);
        assert_eq!(params("update orders set status = :status where id = :id and status <> :status"), 2);
        assert_eq!(params("insert into orders (id, status) values (:id, :status::text)"), 0);
        assert_eq!(params("select id from orders where status = :status"), 0);
        assert_eq!(params("insert into loose (id, a) values (:id, :a)"), 0);
        // A row SQLite may skip over a value outside the list, rather than refuse it.
        assert_eq!(params("insert or ignore into orders (id, status) values (:id, :status)"), 0);
        assert_eq!(params("update or ignore orders set status = :status"), 0);
        assert_eq!((params("insert into lowered (id, s) values (:id, :s)"), params("update lowered set s = :s")), (0, 2));
    }

    #[test]
    fn a_parameter_takes_the_strings_of_the_listed_column_it_is_compared_with() {
        let ddl = [
            "create table orders (id integer primary key, status text not null check (status in ('open', 'paid')), was text check (was in ('open', 'paid')), note text, n integer check (n in (1, 2)))",
            "create table loose (id integer primary key, a text collate nocase check (a in ('open', 'paid')), b text collate nocase check (b collate binary in ('open', 'paid')))",
            "create view v as select id, status as s from orders",
        ]
        .map(String::from);
        // How many of each parameter's values the statement compares it with.
        let taken = |sql: &str| analyze_ddl(sql, &ddl, &Extras::default()).analysis.params.iter().map(|p| p.compared.as_ref().map_or(0, Vec::len)).collect::<Vec<_>>();
        for test in ["status = :s", ":s = status", "status != :s", "status is :s", "status is not :s", "status in (:s)", "status not in (:s, 'open')", "case status when :s then 1 end", "(id, status) = (1, :s)", "coalesce(was, status) = :s", "(select max(status) from orders) = :s", "id in (select id from v where s = :s)", "exists (select 1 from loose l where l.id = orders.id and orders.status = :s)", ":s in (status, was)", ":s in (select status from orders)", "coalesce(was, 'open') = :s", ":s in (status, 'open')", "case when note is null then status else was end = :s", "nullif(status, 'open') = :s"] {
            assert_eq!(taken(&format!("select id from orders where {test}")), [2], "{test}");
        }
        assert_eq!(taken("with a as (select s from v union all select was from orders) select s from a where s = :s"), [2]);
        assert_eq!(taken("update orders set note = 'x' where status = :s"), [2]);
        assert_eq!(taken("delete from orders where status in (:a, :b)"), [2, 2]);
        for test in ["status > :s", "status between :s and 'x'", "(id, status) > (1, :s)", "status > :s or (status = :s and id > 1)", "status = cast(:s as text)", "cast(status as text) = :s", "status = :s collate nocase", "status like :s", "status = :s || ''", "status || '' = :s", "status = coalesce(:s, status)", "n = :s", "note = :s", "case when n = 1 then 'a' else 'b' end = :s", "nullif(:s, status) = 'x'", "coalesce(was, 'none') = :s", ":s in (status, note)", "case when note = 'x' collate nocase then status else was end = :s"] {
            assert_eq!(taken(&format!("select id from orders where {test}")), [0], "{test}");
        }
        assert_eq!((taken("select id from loose where a = :s"), taken("select id from loose where b = :s")), (vec![0], vec![0]));
        assert_eq!(taken("select s from (select s from v union all select 'none') where s = :s"), [0]);
        // A query a chain of queries reads twice at each link is read once.
        let chain: String = (1..60).map(|i| format!(", q{i} as materialized (select id, coalesce(s, s) as s from q{})", i - 1)).collect();
        assert_eq!(taken(&format!("with q0 as materialized (select id, status as s from orders){chain} select id from q59 where s = :s")), [2]);
        // SQLite copies a result column into the WHERE that names it, where its parameter is another use.
        assert_eq!(taken("select :s as asked from orders where status = asked"), [0]);
    }

    #[test]
    fn a_strict_column_and_a_rowid_hold_their_declared_type_alone() {
        let ddl = [
            "create table s (id integer primary key, n int not null, x real, t text, b blob, a any, g integer generated always as (n * 2) virtual) strict",
            "create table loose (id integer primary key, n integer not null, t text)",
            "create table desc_key (a integer primary key desc)",
        ]
        .map(String::from);
        let kinds = |sql: &str| {
            let analysis = analyze_ddl(sql, &ddl, &Extras::default()).analysis;
            analysis.columns.iter().map(|c| serde_json::to_value(&c.ty).unwrap()["kind"].as_str().unwrap().to_string()).collect::<Vec<_>>().join(" ")
        };
        assert_eq!(kinds("select id, n, x, t, b, a from s"), "integer integer float string bytes unknown");
        assert_eq!(kinds("select id, n, t from loose"), "integer union union");
        assert_eq!(kinds("select a from desc_key"), "union");
        // A generated column keeps its affinity's union: SQLite before 3.51 never checks it.
        assert_eq!(kinds("select g from s"), "union");
        // Through subqueries, views and every arm of a compound, and no further.
        assert_eq!(kinds("select n, t from (select n, t from s)"), "integer string");
        assert_eq!(kinds("select n from s union all select id from loose"), "integer");
        assert_eq!(kinds("select n from s union all select n from loose"), "union");
        assert_eq!(kinds("select n from s union all values (1)"), "union");
    }

    /// A schema as libSQL 0.10.0 writes it into `sqlite_schema` for a vector column and its
    /// index: its own shadow tables, then the index on the marker function.
    fn libsql_schema() -> Vec<String> {
        [
            "CREATE TABLE docs (id integer primary key, title text not null, emb F32_BLOB(3))",
            "CREATE TABLE libsql_vector_meta_shadow ( name TEXT PRIMARY KEY, metadata BLOB ) WITHOUT ROWID",
            "CREATE TABLE docs_emb_shadow (index_key  INTEGER , data BLOB, PRIMARY KEY (index_key))",
            "CREATE INDEX docs_emb_shadow_idx ON docs_emb_shadow (index_key)",
            "CREATE INDEX docs_emb on docs (libsql_vector_idx(emb))",
            "CREATE TABLE words (k text primary key, e F32_BLOB(2)) WITHOUT ROWID",
            "CREATE INDEX words_e on words (libsql_vector_idx(e, 'metric=l2'))",
        ]
        .map(String::from)
        .to_vec()
    }

    /// The SQLite that reads the file lists none of libSQL's functions, as the engine's program's does.
    fn sqlite_host() -> Extras {
        Extras { total: vec![], host: Some(["lower", "upper", "length", "count"].map(|name| HostFunction { name: name.into(), arity: -1, kind: 's', builtin: true }).to_vec()) }
    }

    /// A schema as Turso's own engine (`@tursodatabase/database` 0.8.4) writes it into
    /// `sqlite_schema` for a full-text index: the table that holds the index's data, its
    /// `backing_btree` index, and the `fts` index, neither of which SQLite can make.
    fn turso_schema() -> Vec<String> {
        [
            "CREATE TABLE docs (id integer PRIMARY KEY, title text, body text NOT NULL)",
            "CREATE TABLE __turso_internal_fts_dir_docs_fts (path TEXT NOT NULL, chunk_no INTEGER NOT NULL, bytes BLOB NOT NULL)",
            "CREATE INDEX IF NOT EXISTS __turso_internal_fts_dir_docs_fts_key ON __turso_internal_fts_dir_docs_fts USING backing_btree (path, chunk_no, bytes)",
            "CREATE INDEX docs_fts ON docs USING fts (title, body)",
            "CREATE TABLE users (id integer PRIMARY KEY, public_id text NOT NULL UNIQUE DEFAULT (uuid4_str()), stamp blob NOT NULL DEFAULT (time_now()), trace text DEFAULT (uuid7_str(1700000000, 1)))",
        ]
        .map(String::from)
        .to_vec()
    }

    /// The functions Turso's own engine lists, as many as these tests read, beside the engine's own.
    fn turso_host(libsql_too: bool) -> Extras {
        let mut names = vec!["lower", "count", "max", "min", "uuid4", "uuid4_str", "uuid7", "fts_match"];
        if libsql_too {
            names.push("libsql_vector_idx");
        }
        Extras { total: vec![], host: Some(names.into_iter().map(|name| HostFunction { name: name.into(), arity: -1, kind: 's', builtin: true }).collect()) }
    }

    #[test]
    fn turso_s_own_engine_bounds_an_aggregate_written_outside_a_subquery() {
        // Measured on `@tursodatabase/database` 0.8.3, which returns a row per user where the call is
        // in a subquery's ORDER BY, or in one inside another.
        for (sql, sqlite, turso) in [
            ("select count(*) as n from users", "one", "one"),
            ("select max(id) as n from users having count(*) > 0", "at_most_one", "at_most_one"),
            ("select (select count(u.id) from users b) as n, count(*) as c from users u", "one", "one"),
            ("select (select max(b.id) from users b order by count(u.id)) as n from users u", "one", "many"),
            ("select (select (select min(u.id) from users c group by c.id) from users b) as n from users u", "one", "many"),
            ("select (select max(b.id) from users b order by count(u.id)) as n from users u having count(*) > 0", "at_most_one", "many"),
        ] {
            for (extras, cardinality) in [(Extras::default(), sqlite), (turso_host(false), turso)] {
                let a = analyze_ddl(sql, &turso_schema(), &extras).analysis;
                assert!(a.diagnostics.is_empty(), "{sql}: {:?}", a.diagnostics);
                assert_eq!(a.cardinality, cardinality, "{sql}");
            }
        }
    }

    #[test]
    fn turso_s_own_engine_s_schema_and_functions_are_typed() {
        // Measured on `@tursodatabase/database` 0.8.4.
        for extras in [Extras::default(), sqlite_host(), turso_host(false)] {
            let a = |sql: &str| {
                let a = analyze_ddl(sql, &turso_schema(), &extras).analysis;
                assert!(a.diagnostics.is_empty(), "{sql}: {:?}", a.diagnostics);
                a
            };
            // The schema replays without the indexes SQLite can't make, and says nothing of them.
            let plain = a("select id, body from docs where id = :id");
            assert_eq!((col(&plain, "id"), col(&plain, "body")), (("integer".into(), false), ("text".into(), false)));
        }
        // Turso's own functions are an app's that runs Turso's engine, and no other SQLite's: sqlean's
        // `uuid7()` takes no seconds.
        for extras in [Extras::default(), sqlite_host()] {
            for sql in ["select fts_match(body, 'kiwi') as m from docs", "select uuid7(1) as u", "select time_unix(1) as t"] {
                assert!(!analyze_ddl(sql, &turso_schema(), &extras).analysis.diagnostics.is_empty(), "{sql}");
            }
        }
        {
            let extras = turso_host(false);
            let a = |sql: &str| {
                let a = analyze_ddl(sql, &turso_schema(), &extras).analysis;
                assert!(a.diagnostics.is_empty(), "{sql}: {:?}", a.diagnostics);
                a
            };
            // A default that calls one of Turso's functions: an insert runs it.
            let added = a("insert into users default values returning id, public_id, trace");
            assert_eq!((col(&added, "public_id"), col(&added, "trace")), (("text".into(), false), ("text".into(), true)));
            let search = a("select id, fts_score(title, body, :q) as score, fts_match(title, body, :q2) as hit, fts_highlight(title, body, '<b>', '</b>', :q3) as a, fts_highlight(title, '<b>', '</b>', 'kiwi') as b, fts_highlight(body, :open, '</b>', 'kiwi') as c from docs where fts_match(title, body, :q4) order by score desc");
            assert_eq!(["score", "hit", "a", "b", "c"].map(|c| col(&search, c)), [("real", false), ("bool", false), ("text", false), ("text", false), ("text", false)].map(|(t, n)| (t.to_string(), n)));
            assert_eq!(["q", "q2", "q3", "q4", "open"].map(|p| param(&search, p)), ["text"; 5].map(String::from));
            // Turso checks a call's argument count only as it runs, so the type check does: a highlight
            // takes a text column at least, and a date three parts, or six, seven or eight.
            for sql in ["select fts_highlight('<b>', '</b>', 'kiwi') as h", "select time_date(2024, 1) as d", "select time_now(1) as t", "select fts_match('kiwi') as m"] {
                assert!(!analyze_ddl(sql, &turso_schema(), &extras).analysis.diagnostics.is_empty(), "{sql}");
            }
            // Any number of text columns.
            let columns = vec!["''"; 99].join(", ");
            a(&format!("select fts_match({columns}, 'kiwi') as m, fts_highlight({columns}, '[', ']', 'kiwi') as h"));
            // A UUID's seconds come first, and Turso reads nothing after them.
            let ignored = a("select uuid7_str(1700000000, :ignored) as u");
            assert_eq!(param(&ignored, "ignored"), "unknown");
            // A NULL query or marker makes the highlight NULL; a NULL text column is skipped.
            let nullable = a("select fts_highlight(body, title, '</b>', 'kiwi') as a from docs");
            assert_eq!(col(&nullable, "a"), ("text".into(), true));
            let ids = a("select uuid4_str() as a, uuid7_str() as b, uuid7_str(:at) as c, uuid7(:at2) as d, gen_random_uuid() as e");
            assert_eq!(["a", "b", "c", "d", "e"].map(|c| col(&ids, c)), [("text", false), ("text", false), ("text", false), ("blob", true), ("text", false)].map(|(t, n)| (t.to_string(), n)));
            assert_eq!((param(&ids, "at"), param(&ids, "at2")), ("integer".into(), "integer".into()));
            let fields = a("select time_get(stamp, 'second') as a, time_get(stamp, 'epoch') as b, time_get(stamp, 'year') as c, time_date(:year, 1, 1) as d from users");
            assert_eq!(["a", "b", "c", "d"].map(|c| col(&fields, c)), [("real", false), ("real", false), ("integer", false), ("blob", true)].map(|(t, n)| (t.to_string(), n)));
            let times = a("select time_now() as a, time_unix(:s) as b, time_get_year(stamp) as c, time_get(stamp, :field) as d, time_fmt_iso(stamp, :offset) as e, time_after(stamp, time_now()) as f, time_sub(time_now(), stamp) as g, dur_h() as h, time_trunc(stamp, 'day') as i, time_parse(:text) as j from users");
            assert_eq!(["a", "b", "c", "d", "e", "f", "g", "h", "i", "j"].map(|c| col(&times, c)), [("blob", false), ("blob", false), ("integer", false), ("number", false), ("text", false), ("bool", false), ("integer", false), ("integer", false), ("blob", false), ("blob", false)].map(|(t, n)| (t.to_string(), n)));
            assert_eq!(["s", "field", "offset", "text"].map(|p| param(&times, p)), ["integer", "text", "integer", "text"].map(String::from));
            let vectors = a("select vector_concat(vector(:a), vector(:b)) as a, vector_slice(vector(:c), :from, 2) as b, vector_distance_dot(vector(:d), vector(:e)) as c, vector_distance_jaccard(vector(:f), vector(:g)) as d, vector32_sparse(:h) as e");
            assert_eq!(["a", "b", "c", "d", "e"].map(|c| col(&vectors, c)), [("blob", false), ("blob", false), ("real", true), ("real", true), ("blob", false)].map(|(t, n)| (t.to_string(), n)));
            assert_eq!((param(&vectors, "a"), param(&vectors, "h"), param(&vectors, "from")), ("text".into(), "text".into(), "integer".into()));
        }
        // `uuid4()` and `uuid7()` answer with bytes on Turso's own engine and with text on sqlean's,
        // and with either where the app runs both.
        let fresh = |extras: &Extras| {
            let a = analyze_ddl("select uuid4() as a, uuid7() as b", &turso_schema(), extras).analysis;
            assert!(a.diagnostics.is_empty(), "{:?}", a.diagnostics);
            (col(&a, "a"), col(&a, "b"))
        };
        assert_eq!(fresh(&turso_host(false)), (("blob".into(), false), ("blob".into(), false)));
        assert_eq!(fresh(&sqlite_host()), (("text".into(), false), ("text".into(), false)));
        assert_eq!(fresh(&turso_host(true)), (("unknown".into(), false), ("unknown".into(), false)));
        // Turso's engine answers NULL for a pattern it can't compile, where sqlean's raises an error.
        let matched = |extras: &Extras| col(&analyze_ddl("select body regexp :re as m from docs", &turso_schema(), extras).analysis, "m");
        assert_eq!((matched(&turso_host(false)), matched(&sqlite_host())), (("bool".into(), true), ("bool".into(), false)));
    }

    #[test]
    fn the_sqlean_functions_turso_cloud_loads_are_typed_whatever_the_host_lists() {
        // Measured on libSQL 0.10.0 with the sqlean extensions libsql-ffi builds.
        let ddl = vec!["create table people (id integer primary key, name text not null, nick text, score real not null) strict".to_string()];
        for extras in [Extras::default(), sqlite_host()] {
            let a = |sql: &str| {
                let a = analyze_ddl(sql, &ddl, &extras).analysis;
                assert!(a.diagnostics.is_empty(), "{sql}: {:?}", a.diagnostics);
                a
            };
            let fresh = a("select uuid4() as a, uuid7() as b, gen_random_uuid() as c, uuid_str(:id) as d, uuid_blob(:raw) as e, uuid7_timestamp_ms(:at) as f");
            assert_eq!(["a", "b", "c", "d", "e", "f"].map(|c| col(&fresh, c)), [("text", false), ("text", false), ("text", false), ("text", true), ("blob", true), ("integer", true)].map(|(t, n)| (t.to_string(), n)));
            assert_eq!(param(&fresh, "id"), "text");
            let digest = a("select md5(name) as a, sha256(nick) as b, crypto_sha1(name) as c, encode(md5(name), 'hex') as d, decode(nick, 'base64') as e from people");
            assert_eq!(["a", "b", "c", "d", "e"].map(|c| col(&digest, c)), [("blob", false), ("blob", true), ("blob", false), ("text", false), ("blob", true)].map(|(t, n)| (t.to_string(), n)));
            let fuzzy = a("select levenshtein(name, :q) as a, fuzzy_leven(nick, :q2) as b, jaro_winkler(name, :q3) as c, caverphone(nick) as d, translit(nick) as e, script_code(name) as f from people");
            assert_eq!(["a", "b", "c", "d", "e", "f"].map(|c| col(&fuzzy, c)), [("integer", false), ("integer", false), ("real", false), ("text", true), ("text", false), ("integer", false)].map(|(t, n)| (t.to_string(), n)));
            assert_eq!(param(&fuzzy, "q"), "text");
            let text = a("select left(name, :n) as a, lpad(nick, 5) as b, split_part(name, ',', 2) as c, text_title(name) as d, strpos(name, 'a') as e, char_length(nick) as f, text_concat(name, nick) as g, text_join(',', name, nick) as h from people");
            assert_eq!(["a", "b", "c", "d", "e", "f", "g", "h"].map(|c| col(&text, c)), [("text", false), ("text", true), ("text", false), ("text", false), ("integer", false), ("integer", true), ("text", false), ("text", false)].map(|(t, n)| (t.to_string(), n)));
            assert_eq!(param(&text, "n"), "integer");
            // sqlean's tests answer 1 or 0.
            let tests = a("select starts_with(name, 'a') as a, text_contains(name, :part) as b, regexp_like(nick, '^a') as c from people");
            assert_eq!(["a", "b", "c"].map(|c| col(&tests, c)), [("bool", false), ("bool", false), ("bool", false)].map(|(t, n)| (t.to_string(), n)));
            // `regexp_replace` hands back a value it changes nothing in as it was: an integer stays one.
            let re = a("select regexp_substr(name, 'a+') as a, regexp_capture(name, 'b(a+)', 1) as b, regexp_replace(name, 'a', 'b') as c, regexp_replace(nick, 'a', 'b') as d, regexp_replace(id, 'z', 'x') as e from people where name regexp 'a'");
            assert_eq!(["a", "b", "c", "d", "e"].map(|c| col(&re, c)), [("text", true), ("text", true), ("text", false), ("text", true), ("unknown", false)].map(|(t, n)| (t.to_string(), n)));
            // An alias takes the parameter types of the function it stands for.
            let aliased = a("select math_floor(:x) as a, fuzzy_soundex(:s) as b, stats_perc(score, :p) as c from people");
            assert_eq!((param(&aliased, "x"), param(&aliased, "s"), param(&aliased, "p")), ("real".into(), "text".into(), "real".into()));
            // `math_floor` is `floor`, read by SQLite's own rules, which sqlean's keep.
            let math = a("select math_floor(score) as a, math_sqrt(score) as b, math_pi() as c from people");
            assert_eq!(["a", "b", "c"].map(|c| col(&math, c)), [("real", false), ("real", true), ("real", false)].map(|(t, n)| (t.to_string(), n)));
            let stats = a("select stddev(score) as a, stats_p90(score) as b, variance(score) as c from people group by name");
            assert_eq!(["a", "b", "c"].map(|c| col(&stats, c)), [("real", true), ("real", true), ("real", true)].map(|(t, n)| (t.to_string(), n)));
            let series = a("select value from generate_series(1, :stop)");
            assert_eq!((col(&series, "value"), param(&series, "stop")), (("integer".to_string(), false), "integer".to_string()));
            assert_eq!(col(&a("select value from stats_seq(1, 3)"), "value"), ("integer".to_string(), false));
            assert!(!analyze_ddl("select value from generate_series", &ddl, &extras).analysis.diagnostics.is_empty());
        }
        // Names this build has of its own keep its function, typed for sqlean's too: `soundex(NULL)`
        // is NULL on Turso Cloud, and `median` a nullable real on both.
        let own = analyze_ddl("select soundex(nick) as a, soundex(name) as b, median(score) as c from people group by name", &ddl, &Extras::default()).analysis;
        assert_eq!(["a", "b", "c"].map(|c| col(&own, c)), [("text", true), ("text", false), ("real", true)].map(|(t, n)| (t.to_string(), n)));
    }

    #[test]
    fn libsql_s_vector_functions_are_typed_whatever_the_host_lists() {
        for extras in [Extras::default(), sqlite_host()] {
            let a = |sql: &str| {
                let a = analyze_ddl(sql, &libsql_schema(), &extras).analysis;
                assert!(a.diagnostics.is_empty(), "{sql}: {:?}", a.diagnostics);
                a
            };
            // The schema replays, its vector index and libSQL's tables with it.
            let plain = a("select id, title from docs where id = :id");
            assert_eq!((col(&plain, "id"), col(&plain, "title")), (("integer".into(), false), ("text".into(), false)));
            // A vector column outside a STRICT table, which libSQL refuses them in, holds what its BLOB affinity stores.
            assert_eq!(a("select emb from docs").columns[0].nullable, true);
            let distance = a("select id, vector_distance_cos(emb, vector(:q)) as d, vector_distance_l2(emb, :r) as l from docs order by d limit 5");
            assert_eq!((col(&distance, "d"), col(&distance, "l")), (("real".into(), true), ("real".into(), true)));
            assert_eq!((param(&distance, "q"), param(&distance, "r")), ("text".into(), "text".into()));
            let made = a("select vector(:v) as v, vector32(:a) as a, vector64(:b) as b, vector8(:c) as c, vector16(:d) as d, vectorb16(:e) as e, vector1bit(:f) as f, vector_extract(emb) as text from docs");
            for name in ["v", "a", "b", "c", "d", "e", "f"] {
                assert_eq!(col(&made, name), ("blob".into(), false), "{name}");
            }
            assert_eq!(col(&made, "text"), ("text".into(), false));
            let insert = a("insert into docs (title, emb) values (:title, vector(:v)) returning id");
            assert_eq!((param(&insert, "title"), param(&insert, "v")), ("text".into(), "text".into()));
        }
    }

    #[test]
    fn vector_top_k_returns_the_key_of_its_index_s_table() {
        for extras in [Extras::default(), sqlite_host()] {
            let a = |sql: &str| {
                let a = analyze_ddl(sql, &libsql_schema(), &extras).analysis;
                assert!(a.diagnostics.is_empty(), "{sql}: {:?}", a.diagnostics);
                a
            };
            // A rowid table's rowid.
            let top = a("select id from vector_top_k('docs_emb', vector(:q), :k)");
            assert_eq!(col(&top, "id"), ("integer".into(), false));
            assert_eq!((param(&top, "q"), param(&top, "k")), ("text".into(), "integer".into()));
            assert_eq!(a("select * from vector_top_k('docs_emb', :q, 5)").columns.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["id"]);
            let joined = a("select d.id, d.title from vector_top_k('docs_emb', vector(:q), 5) as t join docs d on d.id = t.id");
            assert_eq!(col(&joined, "title"), ("text".into(), false));
            // A WITHOUT ROWID table's primary key, of any storage class outside a STRICT table.
            assert_eq!(col(&a("select id from vector_top_k('words_e', :q, 3)"), "id"), ("unknown".into(), false));
            // On the nullable side of an outer join, and from an index named some other way.
            assert_eq!(col(&a("select t.id from docs d left join vector_top_k('docs_emb', d.emb, 1) t"), "id"), ("integer".into(), true));
            assert_eq!(a("select id from vector_top_k(:index, :q, 5)").columns[0].nullable, true);
        }
    }

    #[test]
    fn libsql_s_alter_column_prepares_on_a_table_and_column_that_exist() {
        let a = |sql: &str| analyze_ddl(sql, &libsql_schema(), &Extras::default()).analysis;
        for sql in ["alter table docs alter column title to title text not null", "ALTER TABLE main.docs ALTER emb TO emb F32_BLOB(3) NOT NULL", "alter table \"docs\" alter column \"title\" to \"title\" text"] {
            let altered = a(sql);
            assert!(altered.diagnostics.is_empty(), "{sql}: {:?}", altered.diagnostics);
            assert!(altered.columns.is_empty());
            assert_eq!(altered.cardinality, Cardinality::None);
        }
        let missing = a("alter table docs alter column nope to nope integer");
        assert!(missing.diagnostics.len() == 1 && missing.diagnostics[0].message.starts_with("no such column: \"nope\", so if it is a migration"), "{:?}", missing.diagnostics);
        assert!(!a("alter table nope alter column title to title text").diagnostics.is_empty());
        assert!(!a("alter table docs alter column title").diagnostics.is_empty());
    }

    #[test]
    fn a_table_whose_check_calls_a_function_the_host_lacks_still_replays() {
        // sqlite-jsonschema's function, which the application's connection loads and the type
        // check's does not: CREATE TABLE resolves the CHECK, and the table was left out.
        let ddl = vec!["create table docs (id integer primary key, doc text check (doc is null or jsonschema_matches('{\"type\":\"object\"}', doc)))".to_string()];
        let without = Extras { total: vec![], host: Some(vec![HostFunction { name: "lower".into(), arity: 1, kind: 's', builtin: true }]) };
        for extras in [Extras::default(), without.clone()] {
            let read = analyze_ddl("select id, doc from docs", &ddl, &extras).analysis;
            assert!(read.diagnostics.is_empty(), "{:?}", read.diagnostics);
            assert_eq!(read.columns.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["id", "doc"]);
            let write = analyze_ddl("insert into docs (doc) values (:doc) returning id", &ddl, &extras).analysis;
            assert!(write.diagnostics.is_empty(), "{:?}", write.diagnostics);
            assert_eq!(param(&write, "doc"), "text");
        }
        // A statement that calls the function itself is still refused where the host lacks it.
        let call = analyze_ddl("select jsonschema_matches('{}', doc) as m from docs", &ddl, &without).analysis;
        assert!(!call.diagnostics.is_empty());
    }

    #[test]
    fn columns_from_provenance_and_rules() {
        let a = analysis("select id, name, email, score, length(email) as l, coalesce(email, 'x') as e, id * 2 as d, id / 2 as h from users");
        assert_eq!(col(&a, "id"), ("integer".into(), false));
        assert_eq!(col(&a, "name"), ("text".into(), false));
        assert_eq!(col(&a, "email"), ("text".into(), true));
        assert_eq!(col(&a, "score"), ("real".into(), true));
        assert_eq!(col(&a, "l"), ("integer".into(), true));
        assert_eq!(col(&a, "e"), ("text".into(), false));
        assert_eq!(col(&a, "d"), ("integer".into(), false));
        assert_eq!(col(&a, "h"), ("integer".into(), false));
        assert_eq!(a.cardinality, "many");
    }

    #[test]
    fn a_column_beside_an_aggregate_with_no_group_by_is_null_over_no_rows() {
        // The one row an aggregate with no GROUP BY returns over no rows holds NULL in every
        // column outside an aggregate's arguments, whatever the table declares or the WHERE tests.
        let a = analysis("select id, name, coalesce(email, 'x') as e, id * 2 as d, count(*) as n, count(name) as c, max(id) as m from users where name = 'ada'");
        assert_eq!(col(&a, "id"), ("integer".into(), true));
        assert_eq!(col(&a, "name"), ("text".into(), true));
        assert_eq!(col(&a, "e"), ("text".into(), false));
        assert_eq!(col(&a, "d"), ("integer".into(), true));
        assert_eq!(col(&a, "n"), ("integer".into(), false));
        assert_eq!(col(&a, "c"), ("integer".into(), false));
        assert_eq!(a.cardinality, "one");
        // A group has a row, and an aggregate reads rows that are there.
        let a = analysis("select name, count(*) as n from users group by name");
        assert_eq!(col(&a, "name"), ("text".into(), false));
    }

    #[test]
    fn outer_join_and_subquery_provenance() {
        let a = analysis("select u.id, p.title from users u left join posts p on p.user_id = u.id");
        assert_eq!(col(&a, "title"), ("text".into(), true));
        let a = analysis("select t.id, t.name from (select id, name from users) t where t.id = :id");
        assert_eq!(col(&a, "id"), ("integer".into(), false));
        assert_eq!(col(&a, "name"), ("text".into(), false));
        assert_eq!(param(&a, "id"), "integer");
    }

    #[test]
    fn parameters_from_context() {
        let a = analysis("select id from users where email = :email and score >= :min and id in (:a, :b) and created_at between :from and :to and name like :q and lower(name) = :n limit :lim offset :off");
        assert_eq!(param(&a, "email"), "text");
        assert_eq!(param(&a, "min"), "real");
        assert_eq!(param(&a, "a"), "integer");
        assert_eq!(param(&a, "from"), "text");
        assert_eq!(param(&a, "q"), "text");
        assert_eq!(param(&a, "n"), "text");
        assert_eq!(param(&a, "lim"), "integer");
        assert_eq!(param(&a, "off"), "integer");
        let a = analysis("insert into users (email, name, score) values (:e, upper(:n), :s * 2) returning id");
        assert_eq!(param(&a, "e"), "text");
        assert_eq!(param(&a, "n"), "text");
        assert_eq!(param(&a, "s"), "integer");
        assert_eq!(a.cardinality, "one");
        let a = analysis("update users set name = :name, score = :score where id = :id returning id");
        assert_eq!(param(&a, "name"), "text");
        assert_eq!(param(&a, "score"), "real");
        assert_eq!(param(&a, "id"), "integer");
        assert_eq!(a.cardinality, "at_most_one");
    }

    #[test]
    fn json_each_reads_text() {
        // A list of values in one parameter: the JSON text and the path are text, as written or cast.
        let a = analysis("select id from users where id in (select value from json_each(:ids))");
        assert_eq!(param(&a, "ids"), "text");
        assert!(!a.params.iter().find(|p| p.name == "ids").unwrap().nullable);
        let a = analysis("select key, value from json_tree(:doc, :path)");
        assert_eq!(param(&a, "doc"), "text");
        assert_eq!(param(&a, "path"), "text");
        assert_eq!(param(&analysis("select value from json_each(cast(:ids as text))"), "ids"), "text");
        let a = marked("select value from json_each(coalesce(CAST(:ids AS TEXT), '[]'))", &ddl(), &["ids"]);
        assert_eq!(param(&a, "ids"), "text");
        assert!(a.params.iter().find(|p| p.name == "ids").unwrap().nullable);
        // A parameter beside the call keeps its own context.
        let a = analysis("select users.id from users, json_each(:ids) j where users.id = j.value and users.name = :n");
        assert_eq!(param(&a, "ids"), "text");
        assert_eq!(param(&a, "n"), "text");
    }

    #[test]
    fn cardinality_by_keys() {
        assert_eq!(analysis("select id from users where email = :email").cardinality, "at_most_one");
        assert_eq!(analysis("select id from users where name = :name").cardinality, "many");
        assert_eq!(analysis("select u.id, count(p.id) as n from users u left join posts p on p.user_id = u.id where u.id = :id group by u.id").cardinality, "at_most_one");
        assert_eq!(analysis("select id from users limit 1").cardinality, "at_most_one");
        assert_eq!(analysis("insert or ignore into users (email, name) values (:e, :n) returning id").cardinality, "at_most_one");
        assert_eq!(analysis("insert into users (email, name) values (:e, :n)").cardinality, "none");
        assert_eq!(analysis("delete from users where id = :id returning id").cardinality, "at_most_one");
        assert_eq!(analysis("select id from users union all select user_id from posts").cardinality, "many");
    }

    #[test]
    fn an_aggregate_with_no_group_by_is_one_row_wherever_its_call_is_written() {
        for (sql, cardinality) in [
            ("select count(*) filter (where email is null) as n from users", "one"),
            ("select sum(score) filter (where 0) as s, name from users where id > 5", "one"),
            ("select count(*) filter (where 0) as n", "one"),
            ("select max(1) as n where 0", "one"),
            // The call is the outer query's where it reads only its columns, in the subquery's
            // select list, ORDER BY, HAVING or FILTER alike.
            ("select (select count(u.id) from posts p) as n from users u", "one"),
            ("select (select max(p.id) from posts p order by count(u.id)) as n from users u", "one"),
            ("select (select p.user_id from posts p group by p.user_id having count(u.id) > 0) as n from users u", "one"),
            ("select (select count(*) filter (where u.id > 0) from posts p) as n from users u", "one"),
            ("select (select s.n from (select count(u.id) as n from posts where 0) s) as n from users u", "one"),
            // A HAVING keeps the row or removes it.
            ("select count(email) as n from users having count(email) > 0", "at_most_one"),
            ("select count(*) filter (where email is null) as n from users having count(*) > 0", "at_most_one"),
            ("select max(1) as n having count(*) > 0", "at_most_one"),
            ("select count(*) filter (where 0) as n from users limit 5 offset 1", "at_most_one"),
            ("select count(*) filter (where 0) as n from users intersect select count(*) filter (where 0) from posts", "at_most_one"),
            // A call that reads a subquery's own rows is that subquery's, and a window call is a
            // row per row.
            ("select (select count(*) filter (where p.id > 0) from posts p) as n from users u", "many"),
            ("select (select (select count(p.id) from users x) from posts p) as n from users u", "many"),
            ("select count(*) over () as n from users", "many"),
            ("select count(*) filter (where email is null) over () as n from users", "many"),
            ("select count(*) filter (where 0) as n from users union all select count(*) from posts", "many"),
            ("select sum(count(*)) over () as n from users", "one"),
            ("select max(id) over () as top, count(*) as n from users", "one"),
        ] {
            let a = analysis(sql);
            assert!(a.diagnostics.is_empty(), "{sql}: {:?}", a.diagnostics);
            assert_eq!(a.cardinality, cardinality, "{sql}");
        }
        // One row of its own makes a scalar subquery its value, and a LEFT JOIN of it unpadded.
        assert_eq!(col(&analysis("select u.id, (select count(*) filter (where p.user_id = 1) from posts p) as n from users u"), "n"), ("integer".into(), false));
        assert_eq!(col(&analysis("select u.id, c.n from users u left join (select count(*) filter (where p.id > 0) as n from posts p) c on true"), "n"), ("integer".into(), false));
    }

    #[test]
    fn an_insert_select_returns_a_row_per_row_of_its_select() {
        for (sql, cardinality) in [
            ("insert into users (name) select :n returning id", "one"),
            ("with input as (select :n as n) insert into users (name) select n from input returning id", "one"),
            ("insert into users (name) select max(name) from users returning id", "one"),
            ("insert into users (name) select :n where :ok returning id", "at_most_one"),
            ("insert into users (name) select name from users where id = :id returning id", "at_most_one"),
            ("insert into users (name) select name from users limit 1 returning id", "at_most_one"),
            ("insert into posts (user_id, title) select u.id, :t from users u where u.email = :e returning id", "at_most_one"),
            ("insert into users (name) select :n on conflict (email) do nothing returning id", "at_most_one"),
            ("insert or ignore into users (name) select :n returning id", "at_most_one"),
            ("insert into users (id, name) select :id, :n on conflict (id) do update set name = excluded.name returning id", "one"),
            ("insert into users (name) select name from users returning id", "many"),
            ("insert into users (name) select :a union all select :b returning id", "many"),
            ("insert into users (name) select :n", "none"),
        ] {
            assert_eq!(analysis(sql).cardinality, cardinality, "{sql}");
        }
    }

    #[test]
    fn a_select_with_no_from_returns_one_row_at_most() {
        assert_eq!(analysis("select :n as n where :ok").cardinality, "at_most_one");
        assert_eq!(analysis("select 1 as one where exists (select 1 from users)").cardinality, "at_most_one");
        assert_eq!(analysis("select :n as n").cardinality, "one");
    }

    #[test]
    fn a_key_equated_to_a_subquery_that_reads_nothing_around_it_is_one_value() {
        for (sql, cardinality) in [
            ("select id from users where id = (select user_id from posts where id = :id)", "at_most_one"),
            ("select id from users where id = (select user_id from posts)", "at_most_one"),
            ("select id from users where (select max(user_id) from posts) = id", "at_most_one"),
            ("with input as (select :id as id) select name from users where id = (select id from input)", "at_most_one"),
            ("select id from users where id in (select user_id from posts where id = :id)", "at_most_one"),
            ("select id from users where id in (select user_id from posts limit 1)", "at_most_one"),
            // Correlated: a value per row of `users`.
            ("select id from users u where id = (select user_id from posts p where p.title = u.name)", "many"),
            // Several rows: IN matches each.
            ("select id from users where id in (select user_id from posts)", "many"),
            // A TEXT value compared with a TEXT key of no affinity on its side converts nothing,
            // but a collation of its own would compare more loosely than the key's index.
            ("select id from users where email in (select title collate nocase from posts where id = :id)", "many"),
            ("update users set name = :n where id = (select user_id from posts where id = :id) returning id", "at_most_one"),
            ("update users set name = :n where id in (select user_id from posts where id = :id) returning id", "at_most_one"),
            ("delete from posts where id = (select max(id) from posts) returning id", "at_most_one"),
            ("delete from posts where id in (select id from posts where user_id = :u limit 1) returning id", "at_most_one"),
            ("delete from posts where id = (select max(p.id) from posts p where p.user_id = posts.user_id) returning id", "many"),
            // Correlated through a FILTER, an aggregate's or a window call's.
            ("select id from users u where id = (select max(p.user_id) filter (where p.title = u.name) from posts p)", "many"),
            ("delete from users where id = (select max(p.user_id) filter (where p.title = users.name) from posts p) returning id", "many"),
            ("update users set name = 'x' where id = (select max(p.user_id) filter (where p.title = users.name) from posts p) returning id", "many"),
            ("select id from users u where id in (select max(p.user_id) filter (where p.title = u.name) over () from posts p limit 1)", "many"),
            // A FILTER over the subquery's own columns reads nothing around it.
            ("select id from users where id = (select max(p.user_id) filter (where p.title = 'x') from posts p)", "at_most_one"),
        ] {
            assert_eq!(analysis(sql).cardinality, cardinality, "{sql}");
        }
    }

    #[test]
    fn a_column_sqlite_may_compute_again_for_each_row_pins_no_key() {
        for (sql, cardinality) in [
            ("update users set name = 'x' from (select (random() & 1) + 1 as id from posts where posts.id = 1) x where users.id = x.id returning users.id", "many"),
            ("insert into posts (user_id, title) select u.id, 'x' from users u cross join (select (random() & 1) + 1 as id from posts where posts.id = 1) x where u.id = x.id returning id", "many"),
            ("select u.id from users u, (select abs(random()) % 3 as id) x where u.id = x.id", "many"),
            // An aggregate's value is one value for the statement.
            ("select u.id from users u, (select max(user_id) as id from posts) x where u.id = x.id", "at_most_one"),
            // `'now'` is not, and a column that reads it is no one value: SQLite reads the clock again
            // at each step. The columns beside it are, and so is the row a key finds, which a WHERE that
            // reads the clock keeps or removes.
            ("with input as (select :id as id, datetime('now') as at) update users set name = input.at from input where users.id = input.id returning users.id", "at_most_one"),
            ("with input as (select strftime('%s', 'now') as id) update users set name = 'x' from input where users.id = input.id returning users.id", "many"),
            ("select u.id from users u, (select user_id from posts where id = :id and title < datetime('now')) p where u.id = p.user_id", "at_most_one"),
            ("select u.id from users u, (select user_id, lower(title) as t from posts where id = :id and title < datetime('now') limit 1) p where u.id = p.user_id", "at_most_one"),
            ("select u.id from users u, (select p.user_id, q.name from posts p left join users q on q.id = p.user_id where p.id = :id and p.title < datetime('now')) p where u.id = p.user_id", "at_most_one"),
            ("select u.id from users u, (select user_id, count(*) as n from posts where user_id = :id and title < datetime('now') group by user_id) p where u.id = p.user_id", "at_most_one"),
            ("select u.id from users u, (select user_id, date(title) as day from posts order by id desc limit 1) p where u.id = p.user_id", "at_most_one"),
            // The key may be the query's around it, as of a view that keeps the live rows.
            ("select u.id from users u, (select * from posts where title < datetime('now')) p where p.id = :id and u.id = p.user_id", "at_most_one"),
            ("select u.id from users u, (select p.*, q.name from posts p left join users q on q.id = p.user_id where p.title < datetime('now')) p where p.id = :id and u.id = p.user_id", "at_most_one"),
            // Any other lookup may find another row: SQLite may run one again for each row before it.
            ("select u.id from users u, (select user_id from posts where title < datetime('now', body) order by id desc limit 1) p where u.id = p.user_id", "many"),
            ("select u.id from users u, (select user_id from posts where title < datetime('now', body) order by id desc limit 1) p where u.id = p.user_id limit 1", "at_most_one"),
            ("select distinct p.n from users u join (select user_id, count(*) as n from posts where user_id = 1 and title < datetime('now', body) group by user_id) p", "many"),
            ("select u.id from users u, (select max(user_id) as id from posts where title < datetime('now', body)) p where u.id = p.id", "many"),
            ("select u.id from users u, (select user_id from posts order by random() limit 1) p where u.id = p.user_id", "many"),
            ("select u.id from users u, (select q.id from users q, (select user_id from posts order by random() limit 1) p where q.id = p.user_id) x where u.id = x.id", "many"),
            ("select u.id from users u, (select user_id, count(*) as n from posts where user_id = 2 and title < datetime('now')) p where u.id = coalesce(p.user_id, 1)", "many"),
            // An outer join inside one may find its row beside some rows and none beside others; the row
            // it joins to is the one a key finds.
            ("select u.id, a.title from users u join (select q.id, q.score as boss, p.title from users q left join posts p on p.id = q.id and p.title > datetime('now')) a on u.id = a.id where a.id = 1", "at_most_one"),
            ("select u.id from users u join (select q.id, p.user_id from users q left join posts p on p.id = q.id and p.title > datetime('now')) a on u.id = coalesce(a.user_id, 1) where a.id = 1", "many"),
            ("select u.id from users u join (select q.id, r.user_id from users q left join posts p on p.id = q.id and p.title > datetime('now') left join posts r on r.id = p.user_id) a on u.id = coalesce(a.user_id, 1) where a.id = 1", "many"),
            ("select distinct a.user_id from users u join (select q.id, p.user_id from users q left join posts p on p.id = q.id and p.title > datetime('now')) a where a.id = 1", "many"),
            ("select distinct a.user_id from users u join (select q.id, p.user_id from users q left join posts p on p.id = q.id and p.title > 'a') a where a.id = 1", "at_most_one"),
            ("select distinct p.user_id from users u cross join (select user_id, datetime('now') as at from posts where id = 1) p", "at_most_one"),
            ("select distinct p.at from users u cross join (select user_id, datetime('now') as at from posts where id = 1) p", "many"),
            ("select u.id from users u, (select q.id as id from (select unixepoch() as id, title from posts where id = 1) q) p where u.id = p.id", "many"),
            // A LEFT JOIN's row that a call keeps beside some rows and not beside others is two values.
            ("select u.id from users u left join (select user_id from posts where id = 1 and random() > 0) p on 1 where u.id = coalesce(p.user_id, 1)", "many"),
            ("select u.id from users u left join (select user_id from posts where id = 1 and title > 'a') p on 1 where u.id = coalesce(p.user_id, 1)", "at_most_one"),
        ] {
            assert_eq!(analysis(sql).cardinality, cardinality, "{sql}");
        }
    }

    #[test]
    fn a_call_is_one_value_where_its_functions_flags_say_it_turns_on_its_arguments_alone() {
        let ddl = [
            "create table settings (id integer primary key, shift text, stamp text, banner text)",
            "create table events (id integer primary key, note text)",
            "create table bytes (id blob primary key not null) without rowid",
            "create table words (id text primary key not null) without rowid",
            "create virtual table docs using fts5(body)",
            "create table codes (id integer primary key, exact text, folded text collate nocase, loose, sent text)",
        ]
        .map(String::from);
        let on = |sql: &str, extras: &Extras| {
            let a = analyze_ddl(sql, &ddl, extras).analysis;
            assert!(a.diagnostics.is_empty(), "{sql}: {:?}", a.diagnostics);
            a
        };
        let count = |sql: &str| on(sql, &Extras::default()).cardinality;
        // A one-row lookup joined to every event: DISTINCT keeps one row where its value is one.
        let distinct = |fact: &str| format!("select distinct s.fact from events e cross join (select {fact} as fact from settings where id = 1) s");
        for fact in ["lower(stamp)", "unhex(banner)", "unistr(banner)", "if(stamp is null, 1, 2)", "json_error_position(stamp)", "jsonb_object('x', stamp)", "stamp -> '$.x'", "likely(stamp)", "printf('%s', stamp)"] {
            assert_eq!(count(&distinct(fact)), "at_most_one", "{fact}");
        }
        // SQLite reads the clock again at each step, so a date or time function may give each row
        // another value, constant arguments or not; and `random()`, the counts of rows written,
        // and what SQLite marks as changing between statements are no one value either.
        for fact in ["strftime('%f', 'now', shift)", "strftime('%f', 'now')", "julianday('now')", "unixepoch(stamp, 'subsec')", "timediff('now', stamp)", "current_timestamp", "random()", "randomblob(8)", "changes()", "last_insert_rowid()", "sqlite_version()", "upper(strftime('%f', 'now'))"] {
            assert_eq!(count(&distinct(fact)), "many", "{fact}");
        }
        assert_eq!(count("select distinct s.t from events e left join (select strftime('%f', 'now') as t from settings where id = 1) s on 1"), "many");
        assert_eq!(count("with s as (select date('now', shift) as t from settings where id = 1) select distinct s.t from events e cross join s"), "many");
        // A key equated to a call of one is one value: a BLOB key read from text, a UUID's included.
        for sql in ["select id from bytes where id = unhex(:value)", "select id from bytes where id = unhex(replace(:value, '-', ''))", "select id from bytes where id = unhex(cast(:value as text))", "select id from words where id = unistr(:value)"] {
            assert_eq!(count(sql), "at_most_one", "{sql}");
        }
        assert_eq!(count("select id from words where id = date('now')"), "many");
        // A WHERE holds a grouped column to one value as the clock moves the rows it groups, but not
        // where two values are equal: 'a' and 'A' under NOCASE, or 1 and 1.0 in a column of no type.
        for (column, cardinality) in [("exact", "at_most_one"), ("folded", "many"), ("loose", "many")] {
            assert_eq!(count(&format!("select w.id from words w join (select {column} as c, count(*) as n from codes where {column} = 'a' and sent > datetime('now') group by {column}) x on w.id = x.c")), cardinality, "{column}");
        }
        // One of the row a key finds is the row's, whatever its collation.
        assert_eq!(count("select w.id from words w join (select folded from codes where id = :id and sent > datetime('now') limit 1) x on w.id = x.folded"), "at_most_one");
        // An extension's flags say it of the extension's: libSQL's REGEXP and sqlean's UUIDs. A MATCH
        // is its index's scan, which finds the same rows each time.
        assert_eq!(count("select id from settings where id = regexp('^4', :value)"), "at_most_one");
        assert_eq!(count(&distinct("regexp('^4', stamp)")), "at_most_one");
        assert_eq!(count("select id from bytes where id = uuid_blob(:value)"), "at_most_one");
        assert_eq!(count("select id from bytes where id = uuid_blob(uuid4())"), "many");
        assert_eq!(count("select e.id from events e join (select rowid as id from docs where docs match :q order by rank limit 1) d on d.id = e.id"), "at_most_one");
        // A function the host registers in a built-in's place is the host's code, whatever its name.
        let total = |name: &str, arity: i32| Extras { total: vec![TotalFunction { name: name.into(), arity, returns: Affinity::Blob }], host: None };
        assert_eq!(on("select id from bytes where id = unhex(:value)", &total("unhex", 1)).cardinality, "many");
        assert_eq!(on("select id from bytes where id = unhex(:value)", &total("unhex", -1)).cardinality, "many");
        assert_eq!(on("select id from settings where id = regexp('^4', :value)", &total("regexp", 2)).cardinality, "many");
        // One of another argument count leaves the built-in to the call.
        assert_eq!(on("select id from bytes where id = unhex(:value)", &total("unhex", 2)).cardinality, "at_most_one");
        let lower = |builtin: bool| Extras { total: vec![], host: Some(vec![HostFunction { name: "lower".into(), arity: 1, kind: 's', builtin }]) };
        assert_eq!(on(&distinct("lower(stamp)"), &lower(false)).cardinality, "many");
        assert_eq!(on(&distinct("lower(stamp)"), &lower(true)).cardinality, "at_most_one");
        // A test of a derived column narrows it only where the call is one value each time.
        let typed = |sql: &str| shown(&on(sql, &Extras::default()));
        assert_eq!(typed("select fact from (select unhex(banner) as fact from settings) where fact is not null"), "fact: unknown");
        assert_eq!(typed("select fact from (select strftime('%f', 'now', shift) as fact from settings) where fact is not null"), "fact: string | null");
        assert_eq!(typed("select fact from (select date(stamp) as fact from settings) where fact is not null"), "fact: string | null");
    }

    #[test]
    fn an_update_from_writes_a_target_row_once_whatever_it_joins() {
        for (sql, cardinality) in [
            ("update users set name = 'x' from posts p where p.id = :id and users.id = p.user_id returning users.id", "at_most_one"),
            ("update users set name = 'x' from posts p where users.id = :id and p.user_id = users.id returning users.id", "at_most_one"),
            ("with input as (select :id as id) update users set name = 'x' from input where users.id = input.id returning users.id", "at_most_one"),
            ("update users set name = 'x' from posts p where users.id = p.user_id returning users.id", "many"),
            ("with input as (select :id as id) update users set name = 'x' from input where users.name = input.id returning users.id", "many"),
            ("update users set name = 'x' from (select user_id from posts) p where users.id = p.user_id returning users.id", "many"),
            ("update users set name = 'x' from posts p where users.id = p.user_id", "none"),
        ] {
            assert_eq!(analysis(sql).cardinality, cardinality, "{sql}");
        }
    }

    #[test]
    fn a_partial_unique_index_is_a_key_of_the_rows_its_where_keeps() {
        let ddl: Vec<String> = [
            "create table members (id integer primary key, tenant integer not null, email text not null, code text, status text, active integer, deleted_at integer, notes text)",
            "create unique index members_live on members (tenant, email) where deleted_at is null",
            "create unique index members_code on members (code) where code is not null",
            "create index members_tenant on members (tenant) where deleted_at is null",
            "create unique index members_owner on members (tenant) where status = 'owner' or status = 'admin'",
            "create unique index members_active on members (email) where status = 'active' and active = 1",
            "create unique index members_kept on members (tenant, notes) where status <> 'gone'",
            "create unique index members_lowered on members (notes) where lower(status) = 'x'",
            "create table teams (id integer primary key, tenant integer not null)",
            "create table handles (id integer primary key, handle text collate nocase not null, alias text not null, deleted_at integer)",
            "create unique index handles_binary on handles (handle collate binary) where deleted_at is null",
            "create unique index handles_nocase on handles (alias collate nocase) where deleted_at is null",
            "create view live_members as select * from members where deleted_at is null",
            "create table levels (id integer primary key, tenant integer not null, kind text collate nocase, rank integer, archived integer, shut integer as (archived) virtual)",
            "create unique index levels_kept on levels (tenant) where not archived",
            "create unique index levels_flagged on levels (rank) where archived = true",
            "create unique index levels_kind on levels (rank) where kind = 'top'",
            "create unique index levels_ranked on levels (tenant, kind) where rank > 2",
            "create unique index levels_shut on levels (kind) where shut is null",
        ]
        .map(String::from)
        .to_vec();
        for (sql, cardinality) in [
            // The WHERE holds the index's condition, in any order and by any name of the table.
            ("select id from members where tenant = :t and email = :e and deleted_at is null", "at_most_one"),
            ("select m.id from members m where m.deleted_at is null and m.email = 'x' and m.tenant = 1", "at_most_one"),
            ("select id from members where tenant = :t and status = 'owner'", "at_most_one"),
            ("select id from members where tenant = :t and status in ('admin', 'owner')", "at_most_one"),
            ("select id from members where email = :e and active = 1 and status = 'active'", "at_most_one"),
            ("select id from members where tenant = :t and notes = :n and status = 'open'", "at_most_one"),
            ("select id from levels where tenant = :t and not archived", "at_most_one"),
            ("select id from levels where tenant = :t and archived = 0", "at_most_one"),
            ("select id from levels where rank = :r and archived = 1", "at_most_one"),
            // No NULL equals a value.
            ("select id from members where code = :c", "at_most_one"),
            // Without the condition, with half of it, or with one some other row meets.
            ("select id from members where tenant = :t and email = :e", "many"),
            ("select id from members where tenant = :t and email = :e and deleted_at is not null", "many"),
            ("select id from members where tenant = :t and email = :e and (deleted_at is null or notes = 'x')", "many"),
            ("select id from members where tenant = :t and status in ('owner', 'member')", "many"),
            ("select id from members where email = :e and status = 'active'", "many"),
            ("select id from members where tenant = :t and notes = :n and status is not null", "many"),
            ("select id from members where code is :c", "many"),
            ("select id from levels where tenant = :t and archived", "many"),
            ("select id from levels where tenant = :t and archived <> 1", "many"),
            ("select id from levels where rank = :r and archived", "many"),
            // Without the whole key.
            ("select id from members where tenant = :t and deleted_at is null", "many"),
            // A parameter may be any value, and a comparison under another collation keeps other rows.
            ("select id from members where email = :e and status = :s and active = 1", "many"),
            ("select id from members where tenant = :t and status = 'OWNER' collate nocase", "many"),
            ("select id from levels where rank = :r and kind = 'top'", "at_most_one"),
            ("select id from levels where rank = :r and kind = 'top' collate binary", "many"),
            // A condition that calls a function, orders values or reads a generated column.
            ("select id from members where notes = :n and lower(status) = 'x'", "many"),
            ("select id from levels where tenant = :t and kind = :k and rank > 2", "many"),
            ("select id from levels where kind = :k and shut is null", "many"),
            // A comparison under the column's NOCASE reads values a BINARY index tells apart.
            ("select id from handles where handle = :h and deleted_at is null", "many"),
            ("select id from handles where alias = :a and deleted_at is null", "at_most_one"),
            // Derived tables, WITH queries and views keep the key as their own, and none of what
            // the query around them tests.
            ("select id from (select * from members where deleted_at is null) where tenant = :t and email = :e", "at_most_one"),
            ("with live as (select id, tenant, email from members where deleted_at is null) select id from live where tenant = :t and email = :e", "at_most_one"),
            ("select id from live_members where tenant = :t and email = :e", "at_most_one"),
            ("select id from (select * from members) where tenant = :t and email = :e and deleted_at is null", "many"),
            // Joins, each way: the condition is of the item it reads.
            ("select t.id, m.id as member from teams t join members m on m.tenant = t.tenant and m.deleted_at is null where t.id = :id and m.email = :e", "at_most_one"),
            ("select m.id, t.id as team from members m join teams t on t.id = m.tenant where m.tenant = :t and m.email = :e and m.deleted_at is null", "at_most_one"),
            ("select a.id, b.id as other from members a join members b on b.tenant = a.tenant and b.email = a.email where a.id = :id and b.deleted_at is null", "at_most_one"),
            ("select a.id, b.id as other from members a join members b on b.tenant = a.tenant and b.email = a.email where a.id = :id and a.deleted_at is null", "many"),
            // A LEFT JOIN's own ON keeps its right side's rows, and the WHERE any item's.
            ("select t.id, m.id as member from teams t left join members m on m.tenant = t.tenant and m.email = :e and m.deleted_at is null where t.id = :id", "at_most_one"),
            ("select t.id, m.id as member from teams t left join members m on m.tenant = t.tenant and m.email = :e where t.id = :id and m.deleted_at is null", "at_most_one"),
            ("select t.id, m.id as member from teams t left join members m on m.tenant = t.tenant and m.email = :e where t.id = :id", "many"),
            // It filters no row of the table before it, nor a RIGHT JOIN's any of the table it joins.
            ("select m.id, t.id as team from members m left join teams t on t.id = m.tenant and m.deleted_at is null where m.tenant = :t and m.email = :e", "many"),
            ("select m.id from teams t right join members m on m.tenant = t.tenant and m.deleted_at is null where m.tenant = :t and m.email = :e group by m.id", "many"),
            ("select m.id from teams t full join members m on m.tenant = t.tenant and m.deleted_at is null where m.tenant = :t and m.email = :e group by m.id", "many"),
            // A RIGHT or FULL JOIN adds rows of NULLs, a group of their own, to what an inner join before
            // it kept, by any key. An inner join after it, and a WHERE, keep none of them.
            ("select m.id from teams t join members m on m.tenant = :t and m.email = :e and m.deleted_at is null right join teams u on u.id = t.id group by m.id", "many"),
            ("select m.id from teams t join members m on m.id = :id right join teams u on u.id = t.id group by m.id", "many"),
            ("select t.tenant from teams t join members m on t.tenant = 1 full join teams u on u.id = t.id group by t.tenant", "many"),
            ("select m.id from teams t join members m on m.tenant = t.tenant right join teams u on u.id = t.id where m.id = :id group by m.id", "at_most_one"),
            ("select t.id from teams t right join teams u on u.id = t.tenant join members m on t.id = 1 group by t.id", "at_most_one"),
            // A LEFT JOIN's right side is a row in some rows and NULLs in others: a value of it pins a
            // table only where it is NULL with it, which equals nothing.
            ("select t.id from teams t left join members m on m.tenant = t.id and m.id = 1 where t.id = coalesce(m.active, 1)", "many"),
            ("select t.id from teams t left join members m on m.tenant = t.id and m.email = 'x' and m.tenant = 2 and m.deleted_at is null where t.id = coalesce(m.active, 1)", "many"),
            ("select t.id from teams t left join members m on m.tenant = t.id and m.id = 1 where t.id = case when m.active is null then 1 else m.active end", "many"),
            ("select t.id from teams t left join (select id, tenant from members limit 1) m on m.tenant = t.id where t.id = ifnull(m.id, 1)", "many"),
            ("select u.id from teams t left join members m on m.tenant = t.id and m.id = 1 join teams u on u.id = coalesce(m.active, 1) where t.id = u.id", "many"),
            ("select t.id, u.id as other from teams t left join members m on m.tenant = t.id and m.id = 1 left join teams u on u.id = coalesce(m.active, 1) where t.id = u.tenant", "many"),
            ("select t.id from teams t left join members m on m.tenant = t.id and m.id = 1 where t.id = m.active", "at_most_one"),
            ("select t.id from teams t left join members m on m.tenant = t.id and m.id = 1 where t.id = m.active + 1", "at_most_one"),
            // Where its ON reads only fixed values, or a term rejects its NULLs, it is one or the other.
            ("select t.id, u.id as other from teams t left join members m on m.tenant = t.id and m.id = 1 join teams u on u.id = coalesce(m.active, 1) where t.id = 1", "at_most_one"),
            ("select t.id, u.id as other from teams t left join members m on m.tenant = t.id and m.id = 1 and m.deleted_at > 5 join teams u on u.id = coalesce(m.active, 1) where t.id = 1", "at_most_one"),
            ("select t.id, u.id as other from teams t left join members m on m.tenant = t.id and m.id = 1 and m.active in (select tenant from teams) join teams u on u.id = coalesce(m.active, 1) where t.id = 1", "at_most_one"),
            ("select t.id from teams t left join members m on m.id = 1 where t.id = coalesce(m.active, 1)", "at_most_one"),
            ("select t.id from teams t left join members m on m.id = 1 and m.deleted_at > 5 where t.id = coalesce(m.active, 1)", "at_most_one"),
            // The clock may pass `deleted_at` between two rows, those of an item after it included, which
            // SQLite may read first.
            ("select t.id, u.id as other from teams t left join members m on m.tenant = t.id and m.id = 1 and m.deleted_at > unixepoch() join teams u on u.id = coalesce(m.active, 1) where t.id = 1", "many"),
            ("select t.id, u.id as other from teams t left join members m on m.tenant = t.id and m.id = 1 and m.deleted_at > unixepoch() join teams u on u.id = m.active where t.id = 1", "at_most_one"),
            ("select t.id, u.id as other from teams t left join (select id, tenant, active from members where random() > 0) m on m.tenant = t.id and m.id = 1 join teams u on u.id = coalesce(m.active, 1) where t.id = 1", "many"),
            ("select t.id from teams t left join members m on m.id = 1 and m.deleted_at > unixepoch() where t.id = coalesce(m.active, 1)", "many"),
            // A value of nothing but its columns is NULL with them.
            ("select t.id from teams t left join members m on m.tenant = t.id and m.id = 1 where t.id = coalesce(m.active, ifnull(m.deleted_at, m.id))", "at_most_one"),
            ("select t.id from teams t left join members m on m.tenant = t.id and m.id = 1 where t.id = coalesce(m.active, ifnull(m.deleted_at, t.tenant))", "many"),
            ("select t.id from teams t left join members m on m.id = 1 and random() > 0 where t.id = coalesce(m.active, 1)", "many"),
            ("select t.id from teams t left join members m on m.tenant = t.id where m.id = 1 and t.id = coalesce(m.active, 1)", "at_most_one"),
            ("select t.id from teams t left join members m on m.tenant = t.id and m.id = 1 where t.id = coalesce(m.active, 1) and m.notes is not null", "at_most_one"),
            ("select team from (select t.id as team, m.id as member from teams t left join members m on m.tenant = t.id where t.id = coalesce(m.active, 1)) where member = 1", "at_most_one"),
            // Writes.
            ("update members set notes = :n where tenant = :t and email = :e and deleted_at is null returning id", "at_most_one"),
            ("update members set notes = :n where tenant = :t and email = :e returning id", "many"),
            ("delete from members where tenant = :t and email = :e and deleted_at is null returning id", "at_most_one"),
            ("delete from members where tenant = :t and email = :e returning id", "many"),
            ("delete from members where tenant = :t and email = :e and exists (select 1 from handles where deleted_at is null) returning id", "many"),
            ("update members set notes = 'x' from teams t where t.id = :id and members.tenant = t.tenant and members.email = :e and members.deleted_at is null returning members.id", "at_most_one"),
            ("update members set notes = 'x' from teams t where t.id = :id and members.tenant = t.tenant and members.email = :e returning members.id", "many"),
        ] {
            assert_eq!(analyze_ddl(sql, &ddl, &Extras::default()).analysis.cardinality, cardinality, "{sql}");
        }
    }

    #[test]
    fn a_parameter_coalesce_reaches_is_of_the_type_every_other_argument_gives_it() {
        // `:p` is bound as the NUMERIC column `d` gives it, though no NULL lets coalesce reach that
        // far: the value it hands back may be an INTEGER, or text.
        let priced = vec!["create table priced (d numeric)".to_string()];
        let a = analyze_ddl("select coalesce(1.5 + null, :p, d) as c from priced", &priced, &Extras::default()).analysis;
        assert_eq!(a.columns[0].ty.label.as_deref(), Some("NUMERIC"), "{:?}", a.columns[0].ty);
        // A cast to NUMERIC is a number, whatever it reads, so `:p` is one beside it.
        let a = analyzed("select coalesce(1.5 + null, :p, cast(:q as numeric)) as c from users");
        assert_eq!(affinity_of(&a.columns[0].ty), Some("real"), "{:?}", a.columns[0].ty);
        // With no parameter, what comes after a value never NULL is never reached.
        let b = analyzed("select coalesce(1.5 + null, 2.5, cast(:q as numeric)) as c from users");
        assert_eq!(affinity_of(&b.columns[0].ty), Some("real"), "{:?}", b.columns[0].ty);
    }

    #[test]
    fn a_column_that_hands_back_a_parameter_nothing_typed_may_be_any_value() {
        // Nothing types `:p`: the coalesce beside it has a type only once `:q` has one. Where untyped
        // parameters are allowed it may be bound as any value, which coalesce hands back, an INTEGER
        // or a TEXT as much as the REAL its other argument is.
        let a = analyzed("select coalesce(:p, coalesce(coalesce(null, :q), 1.5)) as c from users");
        assert_eq!((a.params[0].ty.clone(), a.params[1].ty.kind.clone()), (Type::unknown(), analyzed("select :q + 0.5 as c").params[0].ty.kind.clone()));
        assert_eq!(a.columns[0].ty, Type::unknown());
        // A parameter typed beside it is the type it is bound as.
        let b = analyzed("select coalesce(:p, coalesce(:q, 1.5)) as c from users");
        assert_eq!(affinity_of(&b.columns[0].ty), Some("real"), "{:?}", b.columns[0].ty);
    }

    #[test]
    fn a_name_sqlite_draws_for_a_view_s_column_is_refused() {
        // A view of six columns named c0: SQLite names them c0, c0:1 to c0:4, and the sixth with a
        // number it draws each time it reads the schema.
        let ddl = [
            "create table t0 (c0 text not null)",
            "create view v0 as select * from t0 a1 join t0 a2 on a1.c0 = a2.c0 join t0 a3 on a1.c0 = a3.c0",
            "create view v1 as select * from v0 a4 join v0 a6 on a4.c0 = a6.c0",
        ];
        let a = over(&ddl, "select * from v1");
        assert!(a.columns.is_empty(), "{:?}", a.columns);
        assert_eq!(a.diagnostics.len(), 1, "{:?}", a.diagnostics);
        assert!(a.diagnostics[0].message.starts_with("Column 6 is one of several columns named c0, "), "{}", a.diagnostics[0].message);
        // SQLite finds `ID` the same name as `id`, and draws the sixth's number all the same.
        let a = over(&[], "select * from (select 1 as id, 2 as id, 3 as id, 4 as id, 5 as id, 6 as ID)");
        assert!(a.columns.is_empty(), "{:?}", a.columns);
        assert!(a.diagnostics[0].message.starts_with("Column 6 is one of several columns named ID, "), "{}", a.diagnostics[0].message);
    }

    #[test]
    fn a_name_a_statement_writes_is_no_draw() {
        // Aliases by time slot keep the names written, whatever they look like.
        let a = analyzed("select 1 as \"09:00\", 2 as \"09:30\", 3 as \"09:45\"");
        assert!(a.diagnostics.is_empty(), "{:?}", a.diagnostics);
        assert_eq!(a.columns.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["09:00", "09:30", "09:45"]);
        // A name written in quotes doubles a quote it holds.
        let a = over(&["create table slots (\"a\"\"b:00\" text, \"a\"\"b:30\" text)"], "select * from slots");
        assert!(a.diagnostics.is_empty(), "{:?}", a.diagnostics);
        assert_eq!(a.columns.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["a\"b:00", "a\"b:30"]);
    }

    /// The whole path over a schema of the test's own.
    fn over(ddl: &[&str], sql: &str) -> Analysis {
        let rows: Vec<_> = ddl.iter().map(|d| vec![serde_json::Value::String(d.to_string())]).collect();
        let answers = HashMap::from([(format!("query:{DDL_QUERY}|[]"), crate::api::Answer::Rows { rows: rows.into() }), (format!("query:{FUNCTIONS_QUERY}|[]"), functions_answer(&[]))]);
        let host = Host::new(&answers);
        analyze(sql, &lex::lex(sql, Dialect::Sqlite).unwrap(), &host, &[]).expect("the schema and the functions were answered")
    }

    /// The whole path, schema query included, as the host drives it.
    fn analyzed(sql: &str) -> Analysis {
        over(&["create table users (id integer primary key, name text not null, email text unique, score real, avatar blob, created_at text not null default current_timestamp)"], sql)
    }

    /// What a SQLite with none of the optional families lists, as [`FUNCTIONS_QUERY`]'s rows: the
    /// functions the tests call, and `extra` on top.
    fn listed(extra: &[(&str, i32, char)]) -> Vec<Vec<serde_json::Value>> {
        let core = [("count", 0, 'w'), ("count", 1, 'w'), ("max", 1, 'w'), ("max", -3, 's'), ("upper", 1, 's'), ("lower", 1, 's'), ("like", 2, 's'), ("like", 3, 's'), ("glob", 2, 's')];
        let more = [("coalesce", -4, 's'), ("iif", -4, 's'), ("json_extract", -1, 's'), ("->>", 2, 's'), ("current_timestamp", 0, 's'), ("row_number", 0, 'w'), ("group_concat", 1, 'w'), ("abs", 1, 's')];
        core.iter().chain(more.iter()).chain(extra.iter()).map(|(name, narg, kind)| vec![serde_json::json!(name), serde_json::json!(narg), serde_json::json!(kind.to_string())]).collect()
    }

    fn functions_answer(extra: &[(&str, i32, char)]) -> crate::api::Answer {
        crate::api::Answer::Rows { rows: listed(extra).into() }
    }

    /// The direct entry on a host whose SQLite lists [`listed`]'s functions.
    fn on_host(sql: &str, schema: &[String], extra: &[(&str, i32, char)], total: Vec<TotalFunction>) -> Analysis {
        analyze_ddl(sql, schema, &Extras { total, host: host_functions(&listed(extra)) }).analysis
    }

    #[test]
    fn names_fold_ascii_case_as_sqlite_folds_them() {
        let schema: Vec<String> = [
            "create table Books (id integer primary key, Title text not null, ISBN text unique, note text)",
            "create table \"\u{c9}t\u{e9}\" (id integer primary key, v text)",
            "create table wr (K text primary key, v text) without rowid",
            "create table rt (RowId integer, v text)",
            "create table \"my table\" (id integer primary key, v text)",
            "create trigger \"skip one\" before insert on \"BOOKS\" begin select raise(ignore) where new.title = 'x'; end",
            "create trigger skip_two before insert on \"my table\" begin select raise(ignore) where new.v = 'x'; end",
            "create trigger [later] after update of \"on\", v on main . [my table] begin select 1; end",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let a = |sql: &str| analyze_ddl(sql, &schema, &Extras::default()).analysis;
        // The table as the statement spells it, bare, quoted or qualified, is the table the DDL
        // declares, and its keys are that table's.
        for sql in [
            "select * from books where id = :id",
            "select * from BOOKS where ID = :id",
            "select * from \"books\" where \"ID\" = :id",
            "select * from [BOOKS] b where B.Id = :id",
            "select b.* from main.bOOKS b join Books c on c.ID = b.id where C.id = :id",
            "select title from books where isbn = :i",
            "update BOOKS set TITLE = :t where ID = :id returning Title",
            "delete from books where Isbn = :i returning id",
            "select v from WR where k = :k",
            "select v from Rt where _ROWID_ = :r",
        ] {
            let got = a(sql);
            assert!(got.diagnostics.is_empty(), "{sql}: {:?}", got.diagnostics);
            assert_eq!(got.cardinality, "at_most_one", "{sql}: {:?}", got.cardinality_reason);
        }
        // A declared column named rowid in any case hides the rowid, and a table without a rowid
        // has none to name.
        assert_eq!(a("select v from RT where ROWID = :r").cardinality, "many");
        assert_eq!(a("select v from wr where rowid = 1").diagnostics[0].message, "no such column: rowid");
        // A target column in another case is the declared column: its type, and its NOT NULL.
        let insert = a("insert into BOOKS (TITLE, NOTE) values (:t, :n)");
        assert_eq!((param(&insert, "t"), param(&insert, "n")), ("text".into(), "text".into()));
        assert_eq!(insert.params.iter().map(|p| p.nullable).collect::<Vec<_>>(), [false, true]);
        assert_eq!(col(&a("select TITLE, Note from books"), "Title"), ("text".into(), false));
        // The rowid by any of its names, in any case, is the INTEGER PRIMARY KEY column.
        assert_eq!(param(&a("insert into books (ROWID, title) values (:r, :t)"), "r"), "integer");
        assert_eq!(param(&a("insert into rt (_rowid_, v) values (:r, :v)"), "r"), "unknown");
        // SQLite folds ASCII alone: `été` is another name than `Été`, and no table.
        assert_eq!(a("select v from \"\u{c9}t\u{e9}\" where id = :id").cardinality, "at_most_one");
        assert_eq!(a("select v from \"\u{e9}t\u{e9}\" where id = :id").diagnostics[0].message, "no such table: \u{e9}t\u{e9}");
        // A table-valued function in any case is the function.
        assert_eq!(param(&a("select value from JSON_EACH(:ids)"), "ids"), "text");
        // A trigger's table is read as SQLite reads it, quoted and in another case, and so is a
        // trigger whose name or column list holds a keyword.
        assert_eq!(a("insert into books (title) values (:t) returning id").cardinality, "at_most_one");
        assert_eq!(a("insert into \"My Table\" (v) values (:v) returning id").cardinality, "at_most_one");
    }

    #[test]
    fn every_row_of_a_values_list_types_its_parameters() {
        let a = analysis("insert into users (id, name, email) values (:a, :b, :e), (:c, :d, :e2), (:f, upper(:g), 'x') returning id");
        assert!(a.diagnostics.is_empty(), "{:?}", a.diagnostics);
        let got: Vec<(String, String, bool)> = a.params.iter().map(|p| (p.name.clone(), affinity_of(&p.ty).unwrap_or("unknown").to_string(), p.nullable)).collect();
        let want = [("a", "integer", false), ("b", "text", false), ("e", "text", true), ("c", "integer", false), ("d", "text", false), ("e2", "text", true), ("f", "integer", false), ("g", "text", false)];
        assert_eq!(got, want.map(|(n, t, null)| (n.to_string(), t.to_string(), null)));
        assert_eq!((a.cardinality.as_str(), a.cardinality_reason.as_deref()), ("many", Some("a VALUES list of 3 rows returns 3 rows")));
        // A parameter a row does not write whole cannot be null; one written to a nullable column in
        // one row and a NOT NULL one in another is two uses that differ ([`crate::uses`]).
        let a = analysis("insert into users (name, email) values ('a', :x), (:w, 'b'), ('c', lower(:y))");
        assert_eq!(a.params.iter().map(|p| p.nullable).collect::<Vec<_>>(), [true, false, false]);
        assert_eq!(a.cardinality, "none");
        // Without a column list the rows fill the columns in order; under a WITH too.
        let a = analysis("with w as (select 1) insert into posts values (:id, :u, :t, :b), (:id2, :u2, :t2, :b2)");
        assert_eq!(a.params.iter().map(|p| (affinity_of(&p.ty).unwrap_or("unknown"), p.nullable)).collect::<Vec<_>>(), [("integer", false), ("integer", false), ("text", false), ("text", true)].repeat(2));
        // A list of any length: SQLite keeps a row per arm, and the tree nests none of them.
        let rows: Vec<String> = (0..3000).map(|i| format!("(:n{i}, :e{i}, {i})")).collect();
        let a = analysis(&format!("insert into users (name, email, score) values {}", rows.join(", ")));
        assert!(a.diagnostics.is_empty(), "{:?}", a.diagnostics);
        assert_eq!((a.params.len(), param(&a, "n2999"), param(&a, "e2999")), (6000, "text".into(), "text".into()));
        // A VALUES list on its own: a row per row, a column of the type its rows share, NULL where
        // a row has one, and a parameter typed by the rows beside it.
        let a = analysis("values (1, 'a', :p), (2, null, 3), (:q, 'c', 4.5)");
        assert_eq!((col(&a, "column1"), col(&a, "column2")), (("integer".into(), false), ("text".into(), true)));
        assert_eq!((param(&a, "p"), param(&a, "q"), a.cardinality.as_str()), ("real".into(), "integer".into(), "many"));
        assert_eq!(analysis("values (1, 'a')").cardinality, "one");
        assert_eq!(col(&analysis("values (1), ('a')"), "column1").0, "unknown");
        assert_eq!(analysis("select v.column1 from (values (1), (2)) v").cardinality, "many");
        assert_eq!(analysis("select 1 union all values (2), (3)").cardinality, "many");
        assert_eq!(col(&analysis("select (values (1), (2)) as x"), "x"), ("integer".into(), true));
    }

    #[test]
    fn the_select_that_feeds_an_insert_types_its_parameters() {
        let schema = vec!["create table bar (name text not null, ready bool not null, n integer)".to_string(), "create table foo (name text not null, meta text, k integer)".to_string(), "create table foo2 (name text not null, meta text, k integer)".to_string()];
        let a = |sql: &str| {
            let a = analyze_ddl(sql, &schema, &Extras::default()).analysis;
            assert!(a.diagnostics.is_empty(), "{sql}: {:?}", a.diagnostics);
            a
        };
        let params = |a: &Analysis| a.params.iter().map(|p| (affinity_of(&p.ty).unwrap_or("unknown").to_string(), p.nullable)).collect::<Vec<_>>();
        let typed = |types: &[&str]| types.iter().map(|t| (t.to_string(), false)).collect::<Vec<_>>();
        // A select-list parameter takes its target column's type; one the WHERE compares, the
        // column's, by its declared name: `bool` takes the truth value the column returns.
        // A bare one written to a column that may hold NULL takes NULL, as in a VALUES row.
        let got = a("insert into foo (name, meta) select name, ? from bar where ready = ?");
        assert_eq!((got.kind.map_or("", StatementKind::as_str), got.cardinality.as_str()), ("insert", "none"));
        assert_eq!(params(&got), [("text".to_string(), true), ("bool".to_string(), false)]);
        assert_eq!(params(&a("select name from bar where ready = ?")), typed(&["bool"]));
        // Without a column list, through an expression, in every arm of a compound, and under a
        // LIMIT; only a bare column of the one SELECT is a value written whole.
        assert_eq!(params(&a("insert into foo select :n, :m, :k from bar")), [("text".to_string(), false), ("text".to_string(), true), ("integer".to_string(), true)]);
        assert_eq!(params(&a("insert into foo (k, name) select n + :d, upper(:u) from bar limit :l")), typed(&["integer", "text", "integer"]));
        assert_eq!(params(&a("insert into foo (name, k) select name, :a from bar union all select :b, n from bar")), typed(&["integer", "text"]));
        let returning = a("insert into foo (name, meta) select name, :m from bar where n > :n returning name, meta");
        assert_eq!((params(&returning), returning.cardinality.as_str()), (vec![("text".to_string(), true), ("integer".to_string(), false)], "many"));
        // A subquery elsewhere in the statement is not the INSERT's source: one in RETURNING
        // stands in no typed place, and one in a VALUES row is the value written to its own
        // column (k, not the first target column name), as any scalar subquery takes the type of
        // the place it stands in.
        assert_eq!(params(&a("insert into foo (name, meta) select name, 'x' from bar returning (select :p) as p")), typed(&["unknown"]));
        assert_eq!(params(&a("insert into foo (name, k) values ('a', (select :p))")), typed(&["integer"]));
        // A whole-table copy, which SQLite runs without a SELECT, is still an INSERT.
        let copy = a("insert into foo2 select * from foo");
        assert_eq!((copy.kind.map_or("", StatementKind::as_str), copy.cardinality.as_str()), ("insert", "none"));
    }

    #[test]
    fn the_hosts_sqlite_decides_which_functions_exist() {
        // The embedded SQLite has the math functions and `soundex`; a host may have neither.
        let sql = "select id, ACOS(score) as a from users where name = :n";
        let a = on_host(sql, &ddl(), &[], Vec::new());
        assert_eq!(a.diagnostics.len(), 1, "{:?}", a.diagnostics);
        assert_eq!(a.diagnostics[0].message, "no such function: ACOS on this database's SQLite");
        assert_eq!((a.diagnostics[0].start, a.diagnostics[0].length, a.diagnostics[0].code), (sql.find("ACOS").unwrap(), 4, 6));
        assert!(a.columns.is_empty());
        let a = on_host(sql, &ddl(), &[("acos", 1, 's')], Vec::new());
        assert!(a.diagnostics.is_empty(), "{:?}", a.diagnostics);
        assert_eq!(col(&a, "a"), ("real".into(), true));
        let a = on_host("select soundex(name) as s from users where soundex(:x) = 'A000'", &ddl(), &[("SOUNDEX", 1, 's')], Vec::new());
        assert_eq!((col(&a, "s"), param(&a, "x")), (("text".into(), false), "text".into()));
        assert_eq!(on_host("select soundex(name) as s from users", &ddl(), &[], Vec::new()).diagnostics[0].message, "no such function: soundex on this database's SQLite");
        // A host that cannot list its functions keeps every function the embedded SQLite has.
        assert_eq!(col(&analysis("select acos(score) as a, soundex(name) as s from users"), "a"), ("real".into(), true));
        // What every SQLite has stays: operators that are functions underneath, keywords, `*`.
        let a = on_host("select count(*) as n, max(name) as m, coalesce(email, 'x') as e, current_timestamp as t, email ->> '$.a' as j, row_number() over (order by id) as r from users where name like :p and email glob 'a*' and iif(id > 1, true, false)", &ddl(), &[], Vec::new());
        assert!(a.diagnostics.is_empty(), "{:?}", a.diagnostics);
        // A call inside a window definition, a subquery, a WITH query and an ORDER BY is a call.
        for sql in [
            "select row_number() over (order by sqrt(score)) as r from users",
            "select id from users where id in (select id from users where sqrt(score) > 1)",
            "with w as (select sqrt(score) as s from users) select s from w",
            "select id from users order by sqrt(score)",
            "update users set score = sqrt(score) where id = :id",
            "insert into users (name, score) values (:n, sqrt(:s))",
            "delete from users where id = :id returning sqrt(score) as s",
        ] {
            let a = on_host(sql, &ddl(), &[], Vec::new());
            assert_eq!(a.diagnostics.first().map(|d| (d.message.as_str(), d.start)), Some(("no such function: sqrt on this database's SQLite", sql.find("sqrt").unwrap())), "{sql}");
        }
        // A view that calls one fails every statement that reads it, with no place in the
        // statement to point at; the replay itself keeps the view.
        let mut schema = ddl();
        schema.push("create view roots as select id, sqrt(score) as root from users".into());
        let sql = "select root from roots";
        let a = on_host(sql, &schema, &[], Vec::new());
        assert_eq!(a.diagnostics.len(), 1, "{:?}", a.diagnostics);
        assert_eq!((a.diagnostics[0].message.as_str(), a.diagnostics[0].start, a.diagnostics[0].length), ("no such function: sqrt on this database's SQLite (the view roots calls it)", 0, sql.len()));
        assert_eq!(col(&on_host(sql, &schema, &[("sqrt", 1, 's')], Vec::new()), "root"), ("real".into(), true));
        assert!(on_host("select id from users", &schema, &[], Vec::new()).diagnostics.is_empty());
        // A function the host has and the embedded SQLite lacks prepares, with no type; an
        // aggregate is one row, and a window function takes an OVER.
        let extra = [("host_only", 2, 's'), ("host_only", 3, 's'), ("host_agg", 1, 'a'), ("host_win", -1, 'w')];
        let a = on_host("select host_only(name, 1) as two, host_only(name, 1, 2) as three from users where id = :id", &ddl(), &extra, Vec::new());
        assert!(a.diagnostics.is_empty(), "{:?}", a.diagnostics);
        assert_eq!((col(&a, "two"), col(&a, "three"), a.cardinality.as_str()), (("unknown".into(), true), ("unknown".into(), true), "at_most_one"));
        // It may change from row to row, so it pins no key.
        assert_eq!(on_host("select name from users where id = host_only(1, 2)", &ddl(), &extra, Vec::new()).cardinality, "many");
        let a = on_host("select host_agg(score) as total from users", &ddl(), &extra, Vec::new());
        assert_eq!((col(&a, "total"), a.cardinality.as_str()), (("unknown".into(), true), "one"));
        let a = on_host("select host_win(score, 1) over (partition by name) as w, host_win(id) as plain from users", &ddl(), &extra, Vec::new());
        assert!(a.diagnostics.is_empty(), "{:?}", a.diagnostics);
        assert_eq!(on_host("select host_only(name) from users", &ddl(), &extra, Vec::new()).diagnostics[0].message, "wrong number of arguments to function host_only()");
        // A function the host registers on its connection is one it has, listed or not.
        let html = vec![TotalFunction { name: "reylo_html".into(), arity: 1, returns: Affinity::Text }];
        assert_eq!(col(&on_host("select reylo_html(name) as h from users", &ddl(), &[], html), "h"), ("text".into(), false));
        // No list at all is no list: every SQLite has functions.
        assert_eq!(host_functions(&[]), None);
        assert_eq!(host_functions(&[vec![serde_json::json!("abs"), serde_json::json!("1"), serde_json::json!("s")]]), Some(vec![HostFunction { name: "abs".into(), arity: 1, kind: 's', builtin: true }]));
        assert_eq!(host_functions(&[vec![serde_json::json!("lower"), serde_json::json!(1), serde_json::json!("s"), serde_json::json!(0)]]), Some(vec![HostFunction { name: "lower".into(), arity: 1, kind: 's', builtin: false }]));
    }

    #[test]
    fn the_replay_asks_the_host_for_its_functions_with_the_schema() {
        let sql = "select acos(score) as a from users";
        let lexed = lex::lex(sql, Dialect::Sqlite).unwrap();
        let schema = crate::api::Answer::Rows { rows: ddl().iter().map(|d| vec![serde_json::Value::String(d.clone())]).collect::<Vec<_>>().into() };
        let ask = |answers: &HashMap<String, crate::api::Answer>| {
            let host = Host::new(answers);
            let analysis = analyze(sql, &lexed, &host, &[]);
            let needs: Vec<String> = host
                .needs()
                .iter()
                .map(|n| match n {
                    crate::api::Need::Query { sql, scope, .. } => format!("{sql} {scope:?}"),
                    crate::api::Need::Describe { sql, .. } => format!("describe {sql}"),
                })
                .collect();
            (analysis, needs)
        };
        // One round asks both, for the session.
        let mut answers = HashMap::new();
        let (analysis, needs) = ask(&answers);
        assert!(analysis.is_none());
        assert_eq!(needs, [format!("{DDL_QUERY} Session"), format!("{FUNCTIONS_QUERY} Session")]);
        answers.insert(format!("query:{DDL_QUERY}|[]"), schema);
        assert_eq!(ask(&answers).1, [format!("{FUNCTIONS_QUERY} Session")]);
        // The host's list decides.
        answers.insert(format!("query:{FUNCTIONS_QUERY}|[]"), functions_answer(&[]));
        let (analysis, needs) = ask(&answers);
        assert!(needs.is_empty());
        assert_eq!(analysis.unwrap().diagnostics[0].message, "no such function: acos on this database's SQLite");
        answers.insert(format!("query:{FUNCTIONS_QUERY}|[]"), functions_answer(&[("acos", 1, 's')]));
        assert!(ask(&answers).0.unwrap().diagnostics.is_empty());
        // A host whose SQLite refuses the question, or answers nothing, keeps the embedded one's.
        answers.insert(format!("query:{FUNCTIONS_QUERY}|[]"), crate::api::Answer::Error { error: crate::api::DbError { message: "not authorized".into(), code: None, position: None } });
        assert_eq!(col(&ask(&answers).0.unwrap(), "a"), ("real".into(), true));
        answers.insert(format!("query:{FUNCTIONS_QUERY}|[]"), crate::api::Answer::Rows { rows: Vec::new().into() });
        assert_eq!(col(&ask(&answers).0.unwrap(), "a"), ("real".into(), true));
    }

    #[test]
    fn a_table_in_an_attached_database_is_named_as_one() {
        let message = |schema: &str| format!("no such table: {schema}.users: the database has no schema `{schema}`. A database the application attaches at run time (ATTACH ... AS {schema}) is not in the file the type check reads, so a table in it cannot be typed");
        for (sql, reference) in [
            ("select id, name from baz.users where id = :id", "baz.users"),
            ("select u.id from \"baz\".[users] u", "\"baz\".[users]"),
            ("select 1 from users join /* x */ baz . users b on b.id = users.id", "baz . users"),
            ("insert into baz.users (id) values (:id)", "baz.users"),
            ("update baz.users set name = :n where id = :id", "baz.users"),
            ("delete from baz.users where id = :id", "baz.users"),
        ] {
            let a = analysis(sql);
            assert_eq!(a.diagnostics.len(), 1, "{sql}: {:?}", a.diagnostics);
            assert_eq!(a.diagnostics[0].message, message("baz"), "{sql}");
            assert_eq!((a.diagnostics[0].start, a.diagnostics[0].length), (sql.find(reference).unwrap(), reference.len()), "{sql}");
        }
        // The position survives the placeholder rewrite.
        let sql = "select :auth.user_id as u, id from baz.users";
        assert_eq!(analysis(sql).diagnostics[0].start, sql.find("baz").unwrap());
        // A schema the database has, and a name that only holds a dot, are SQLite's own message.
        assert_eq!(analysis("select id from main.nope").diagnostics[0].message, "no such table: main.nope");
        assert_eq!(analysis("select id from temp.nope").diagnostics[0].message, "no such table: temp.nope");
        assert_eq!(analysis("select id from \"baz.users\"").diagnostics[0].message, "no such table: baz.users");
        assert_eq!(analysis("select id from nope").diagnostics[0].message, "no such table: nope");
        assert!(analysis("select main.users.id from main.users").diagnostics.is_empty());
    }

    #[test]
    fn sqlites_own_tables_replay_without_a_note() {
        // `sqlite_schema` lists SQLite's own tables beside the application's: the sequence table
        // an AUTOINCREMENT makes, the statistics ANALYZE writes, a virtual table's shadow tables.
        let schema: Vec<String> = [
            "CREATE TABLE t (id integer primary key autoincrement, v text)",
            "CREATE TABLE sqlite_sequence(name,seq)",
            "CREATE TABLE sqlite_stat1(tbl,idx,stat)",
            "CREATE VIRTUAL TABLE ft USING fts5(body)",
            "CREATE TABLE 'ft_data'(id INTEGER PRIMARY KEY, block BLOB)",
            "CREATE TABLE 'ft_idx'(segid, term, pgno, PRIMARY KEY(segid, term)) WITHOUT ROWID",
            "CREATE TABLE 'ft_content'(id INTEGER PRIMARY KEY, c0)",
            "CREATE TABLE 'ft_docsize'(id INTEGER PRIMARY KEY, sz BLOB)",
            "CREATE TABLE 'ft_config'(k PRIMARY KEY, v) WITHOUT ROWID",
            "CREATE VIRTUAL TABLE rt USING rtree(id, minx, maxx)",
            "CREATE TABLE \"rt_rowid\"(rowid INTEGER PRIMARY KEY,nodeno)",
            "CREATE TABLE \"rt_node\"(nodeno INTEGER PRIMARY KEY,data)",
            "CREATE TABLE \"rt_parent\"(nodeno INTEGER PRIMARY KEY,parentnode)",
            "CREATE VIRTUAL TABLE f4 USING fts4(body)",
            "CREATE TABLE 'f4_content'(docid INTEGER PRIMARY KEY, 'c0body')",
            "CREATE TABLE 'f4_segments'(blockid INTEGER PRIMARY KEY, block BLOB)",
            "CREATE TABLE 'f4_segdir'(level INTEGER,idx INTEGER,start_block INTEGER,leaves_end_block INTEGER,end_block INTEGER,root BLOB,PRIMARY KEY(level, idx))",
            "CREATE TABLE 'f4_docsize'(docid INTEGER PRIMARY KEY, size BLOB)",
            "CREATE TABLE 'f4_stat'(id INTEGER PRIMARY KEY, value BLOB)",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let a = |sql: &str, schema: &[String]| analyze_ddl(sql, schema, &Extras::default()).analysis;
        // An error in the statement is the only thing reported.
        let failed = a("select nope from t", &schema);
        assert_eq!(failed.diagnostics.iter().map(|d| d.message.as_str()).collect::<Vec<_>>(), ["no such column: nope"]);
        for sql in [
            "select name, seq from sqlite_sequence where name = :n",
            "update sqlite_sequence set seq = :s where name = :n",
            "select tbl, idx, stat from sqlite_stat1",
            "select name, sql from sqlite_schema where type = 'table'",
            "select name from sqlite_master",
            "select rowid, body from ft where ft match :q",
            "select id from rt where minx > :x",
            "select docid from f4 where f4 match :q",
            "select block from ft_data where id = :id",
            "insert into t (v) values (:v) returning id",
        ] {
            let got = a(sql, &schema);
            assert!(got.diagnostics.is_empty(), "{sql}: {:?}", got.diagnostics);
        }
        assert_eq!(a("insert into t (v) values (:v) returning id", &schema).cardinality, "one");
        // The schema table itself stays read-only, as on the host.
        assert_eq!(a("delete from sqlite_schema", &schema).diagnostics[0].message, "table sqlite_master may not be modified");
        // A sequence table that outlived its AUTOINCREMENT table, before one made later.
        let later = vec!["CREATE TABLE sqlite_sequence(name,seq)".to_string(), "CREATE TABLE u (id integer primary key autoincrement, v text)".to_string()];
        assert!(a("select seq from sqlite_sequence", &later).diagnostics.is_empty());
        assert_eq!(a("insert into u (v) values (:v) returning id", &later).cardinality, "one");
        assert_eq!(a("select nope from u", &later).diagnostics.len(), 1);
        // A step that really fails is still named beside the statement's error.
        let broken = vec!["CREATE TABLE t (id integer primary key)".to_string(), "CREATE TABLE t (id integer primary key)".to_string(), "CREATE VIEW v AS SELECT".to_string()];
        let notes: Vec<String> = a("select nope from t", &broken).diagnostics.iter().map(|d| d.message.clone()).collect();
        assert_eq!(notes, ["no such column: nope", "The schema replay skipped statement 2: table t already exists", "The schema replay skipped statement 3: incomplete input"]);
    }

    #[test]
    fn a_vacuumed_schema_replays_its_virtual_tables() {
        // `sqlite_schema` by rowid, as SQLite 3.53.4 writes it: each virtual table's shadow tables
        // after it. An FTS4 table with no columns of its own takes those of its content table or
        // view as it is made, and a content table may be named as a shadow table of its FTS table.
        let created = [
            "CREATE TABLE t (id integer primary key autoincrement, v text)",
            "CREATE TABLE sqlite_sequence(name,seq)",
            "CREATE VIRTUAL TABLE ft using fts5(body)",
            "CREATE TABLE 'ft_data'(id INTEGER PRIMARY KEY, block BLOB)",
            "CREATE TABLE 'ft_idx'(segid, term, pgno, PRIMARY KEY(segid, term)) WITHOUT ROWID",
            "CREATE TABLE 'ft_content'(id INTEGER PRIMARY KEY, c0)",
            "CREATE TABLE 'ft_docsize'(id INTEGER PRIMARY KEY, sz BLOB)",
            "CREATE TABLE 'ft_config'(k PRIMARY KEY, v) WITHOUT ROWID",
            "CREATE UNIQUE INDEX \"ft\u{1}body\" on ft_content(c0)",
            "CREATE VIRTUAL TABLE rt using rtree(id, minx, maxx)",
            "CREATE TABLE \"rt_rowid\"(rowid INTEGER PRIMARY KEY,nodeno)",
            "CREATE TABLE \"rt_node\"(nodeno INTEGER PRIMARY KEY,data)",
            "CREATE TABLE \"rt_parent\"(nodeno INTEGER PRIMARY KEY,parentnode)",
            "CREATE VIRTUAL TABLE g using geopoly(name)",
            "CREATE TABLE \"g_rowid\"(rowid INTEGER PRIMARY KEY,nodeno,a0,a1)",
            "CREATE TABLE \"g_node\"(nodeno INTEGER PRIMARY KEY,data)",
            "CREATE TABLE \"g_parent\"(nodeno INTEGER PRIMARY KEY,parentnode)",
            "CREATE VIRTUAL TABLE f3 using fts3(body)",
            "CREATE TABLE 'f3_content'(docid INTEGER PRIMARY KEY, 'c0body')",
            "CREATE TABLE 'f3_segments'(blockid INTEGER PRIMARY KEY, block BLOB)",
            "CREATE TABLE 'f3_segdir'(level INTEGER,idx INTEGER,start_block INTEGER,leaves_end_block INTEGER,end_block INTEGER,root BLOB,PRIMARY KEY(level, idx))",
            "CREATE TABLE notes_content(title, body)",
            "CREATE VIRTUAL TABLE notes using fts4(content=notes_content)",
            "CREATE TABLE 'notes_segments'(blockid INTEGER PRIMARY KEY, block BLOB)",
            "CREATE TABLE 'notes_segdir'(level INTEGER,idx INTEGER,start_block INTEGER,leaves_end_block INTEGER,end_block INTEGER,root BLOB,PRIMARY KEY(level, idx))",
            "CREATE TABLE 'notes_docsize'(docid INTEGER PRIMARY KEY, size BLOB)",
            "CREATE TABLE 'notes_stat'(id INTEGER PRIMARY KEY, value BLOB)",
            "CREATE VIEW published as select id, v as body from t",
            "CREATE VIRTUAL TABLE search using fts4(content=published)",
            "CREATE TABLE 'search_segments'(blockid INTEGER PRIMARY KEY, block BLOB)",
            "CREATE TABLE 'search_segdir'(level INTEGER,idx INTEGER,start_block INTEGER,leaves_end_block INTEGER,end_block INTEGER,root BLOB,PRIMARY KEY(level, idx))",
            "CREATE TABLE 'search_docsize'(docid INTEGER PRIMARY KEY, size BLOB)",
            "CREATE TABLE 'search_stat'(id INTEGER PRIMARY KEY, value BLOB)",
            "CREATE TABLE docs_content(id integer primary key, slug text, body text)",
            "CREATE UNIQUE INDEX docs_slug on docs_content(slug)",
            "CREATE VIRTUAL TABLE docs using fts5(body, content=docs_content, content_rowid=id)",
            "CREATE TABLE 'docs_data'(id INTEGER PRIMARY KEY, block BLOB)",
            "CREATE TABLE 'docs_idx'(segid, term, pgno, PRIMARY KEY(segid, term)) WITHOUT ROWID",
            "CREATE TABLE 'docs_docsize'(id INTEGER PRIMARY KEY, sz BLOB)",
            "CREATE TABLE 'docs_config'(k PRIMARY KEY, v) WITHOUT ROWID",
            // Written by hand: the view calls a function only the application registers, which the
            // FTS4 table reads its columns through as it is made.
            "CREATE TABLE articles(body text)",
            "CREATE VIEW normalized as select rowid, app_normalize(body) as body from articles",
            "CREATE VIRTUAL TABLE wiki using fts4(content=normalized)",
            "CREATE TABLE 'wiki_segments'(blockid INTEGER PRIMARY KEY, block BLOB)",
            "CREATE TABLE 'wiki_segdir'(level INTEGER,idx INTEGER,start_block INTEGER,leaves_end_block INTEGER,end_block INTEGER,root BLOB,PRIMARY KEY(level, idx))",
            "CREATE TABLE 'wiki_docsize'(docid INTEGER PRIMARY KEY, size BLOB)",
            "CREATE TABLE 'wiki_stat'(id INTEGER PRIMARY KEY, value BLOB)",
            // A content view made again after its FTS4 table, so that its row comes after the
            // table's, in either order.
            "CREATE TABLE pages_source(body text)",
            "CREATE VIRTUAL TABLE pages using fts4(content=page_view)",
            "CREATE TABLE 'pages_segments'(blockid INTEGER PRIMARY KEY, block BLOB)",
            "CREATE TABLE 'pages_segdir'(level INTEGER,idx INTEGER,start_block INTEGER,leaves_end_block INTEGER,end_block INTEGER,root BLOB,PRIMARY KEY(level, idx))",
            "CREATE TABLE 'pages_docsize'(docid INTEGER PRIMARY KEY, size BLOB)",
            "CREATE TABLE 'pages_stat'(id INTEGER PRIMARY KEY, value BLOB)",
            "CREATE VIEW page_view as select rowid, body from pages_source",
        ];
        // VACUUM writes the ordinary tables first, then the indexes, then the views, triggers and
        // virtual tables, each group in the order it was in.
        let vacuum = |rows: &[&'static str]| -> Vec<&'static str> {
            let mut rows = rows.to_vec();
            rows.sort_by_key(|sql| if sql.starts_with("CREATE TABLE") { 0 } else if sql.starts_with("CREATE UNIQUE INDEX") { 1 } else { 2 });
            rows
        };
        let a = |rows: &[&str], sql: &str| {
            let schema: Vec<String> = rows.iter().map(|s| s.to_string()).collect();
            analyze_ddl(sql, &schema, &Extras::default()).analysis
        };
        let notes = |rows: &[&str]| -> Vec<String> { a(rows, "select nope from t").diagnostics.iter().map(|d| d.message.clone()).collect() };
        let vacuumed = vacuum(&created);
        for sql in [
            "select rowid, body from ft where ft match :q",
            "insert into ft (body) values (:b) returning rowid",
            "select id from ft_content where c0 = :c",
            "insert into ft_content (c0) values (:c) on conflict (c0) do nothing",
            "select id, minx from rt where maxx > :x",
            "select _shape, name from g",
            "select docid, body from f3 where f3 match :q",
            "select title, body from notes where notes match :q",
            "select id, body from search where search match :q",
            "select rowid, body from docs where docs match :q",
            "insert into docs_content (slug, body) values (:s, :b) on conflict (slug) do update set body = excluded.body returning id",
            "select seq from sqlite_sequence where name = :n",
            "select rowid, body from wiki where wiki match :q",
            "select rowid, body from pages where pages match :q",
        ] {
            let (before, after) = (a(&created, sql), a(&vacuumed, sql));
            assert!(before.diagnostics.is_empty(), "{sql}: {:?}", before.diagnostics);
            assert_eq!(serde_json::to_value(after).unwrap(), serde_json::to_value(before).unwrap(), "{sql}");
        }
        // Every step replayed: a statement's error is reported alone.
        assert_eq!(notes(&created), ["no such column: nope"]);
        assert_eq!(notes(&vacuumed), ["no such column: nope"]);
        // A virtual table the replay can't make, here for a tokenizer only the application has, is
        // reported at its own step, and its shadow tables stay the plain tables their rows make.
        let unmade = created.map(|sql| if sql.starts_with("CREATE VIRTUAL TABLE docs ") { "CREATE VIRTUAL TABLE docs using fts5(body, content=docs_content, content_rowid=id, tokenize='jieba')" } else { sql });
        for rows in [unmade.to_vec(), vacuum(&unmade)] {
            let step = rows.iter().position(|sql| sql.starts_with("CREATE VIRTUAL TABLE docs ")).unwrap() + 1;
            assert_eq!(notes(&rows), ["no such column: nope".to_string(), format!("The schema replay skipped statement {step}: no such tokenizer: jieba")]);
            assert!(a(&rows, "select block from docs_data where id = :id").diagnostics.is_empty());
            assert_eq!(a(&rows, "select id from docs_content where slug = :s").cardinality, "at_most_one");
        }
        // One that fails after some of its shadow tables were replaced, here as an index has the
        // last one's name, leaves them and the indexes on them as their rows made them.
        let rows: Vec<&str> = vacuumed.iter().map(|sql| if sql.starts_with("CREATE TABLE 'ft_config'") { "CREATE INDEX ft_config on t(v)" } else { *sql }).collect();
        let step = rows.iter().position(|sql| sql.starts_with("CREATE VIRTUAL TABLE ft ")).unwrap() + 1;
        assert_eq!(notes(&rows), ["no such column: nope".to_string(), format!("The schema replay skipped statement {step}: fts5: error creating shadow table ft_config: there is already an index named ft_config")]);
        assert!(a(&rows, "select block from ft_data where id = :id").diagnostics.is_empty());
        assert_eq!(a(&rows, "select id from ft_content where c0 = :c").cardinality, "at_most_one");
        // A content table made after its FTS table is named as one of its shadow tables, which
        // SQLite makes only with the schema writable: a function its CHECK calls is stubbed there too.
        let late = [
            "CREATE VIRTUAL TABLE late USING fts5(body, content=late_content, content_rowid=id)",
            "CREATE TABLE 'late_data'(id INTEGER PRIMARY KEY, block BLOB)",
            "CREATE TABLE 'late_idx'(segid, term, pgno, PRIMARY KEY(segid, term)) WITHOUT ROWID",
            "CREATE TABLE 'late_docsize'(id INTEGER PRIMARY KEY, sz BLOB)",
            "CREATE TABLE 'late_config'(k PRIMARY KEY, v) WITHOUT ROWID",
            "CREATE TABLE late_content(id integer primary key, body text check (body is null or jsonschema_matches('{\"type\":\"string\"}', body)))",
        ];
        for rows in [late.to_vec(), vacuum(&late)] {
            let written = a(&rows, "insert into late_content (body) values (:b) returning id");
            assert!(written.diagnostics.is_empty(), "{:?}", written.diagnostics);
        }
    }

    #[test]
    fn a_double_quoted_word_that_names_no_column_is_refused_as_the_drivers_refuse_it() {
        // A schema that holds one replays, as SQLite reads it from a file.
        let schema = vec!["create table t (id integer primary key, v text default \"none\" check (v <> \"bad\"))".to_string()];
        let a = |sql: &str| analyze_ddl(sql, &schema, &Extras::default()).analysis;
        for sql in ["select \"hello\"", "select \"hello\" from t", "select id from t where v = \"x\""] {
            let messages: Vec<String> = a(sql).diagnostics.iter().map(|d| d.message.clone()).collect();
            assert_eq!(messages, [format!("no such column: \"{}\" - should this be a string literal in single-quotes?", if sql.contains("hello") { "hello" } else { "x" })], "{sql}");
        }
        for sql in ["select \"id\", \"v\" from t", "select 'hello'", "insert into t (id) values (1) returning v"] {
            assert!(a(sql).diagnostics.is_empty(), "{sql}: {:?}", a(sql).diagnostics);
        }
    }

    #[test]
    fn the_embedded_sqlite_is_the_release_rusqlite_bundles() {
        // One SQLite release for the whole program: the engine prepares a statement on its own
        // amalgamation, while the program reads the database file, Reylo Migrate runs migrations,
        // the oracle runs every statement and these tests measure the function tables on the
        // SQLite rusqlite bundles. Where the two differ, the engine refuses or types a statement
        // as a release the rest of the program doesn't run. A newer libsqlite3-sys moves the
        // amalgamation `engine/build.sh` fetches with it, and the release the docs name
        // (site/content/docs/sqlite.mdx and turso.mdx).
        assert_eq!(tree::version(), rusqlite::version());
    }

    #[test]
    fn a_parameter_sqlite_reads_and_the_lexer_does_not_is_an_error_at_its_place() {
        let unbound = |sql: &str| analysis(sql).diagnostics.iter().filter(|d| d.code == 1).map(|d| (d.start, d.length, d.message.clone())).collect::<Vec<_>>();
        // SQLite's parameter is `:`, `@` or `$` and any run of name characters, digits and bytes
        // past ASCII among them; the lexer's name is ASCII and starts with no digit.
        for written in [":été", ":1st", "@2x"] {
            let sql = format!("select id from users where name = :n and email = {written}");
            let found = unbound(&sql);
            assert_eq!(found.iter().map(|(s, l, _)| (*s, *l)).collect::<Vec<_>>(), [(sql.find(written).unwrap(), written.len())], "{sql}");
            assert_eq!(found[0].2, format!("SQLite reads {written} as a parameter that Reylo does not bind; name a parameter with the letters a to z, digits and underscores, starting with a letter or an underscore"));
        }
        // The place is the parameter's, not the same text in a string before it.
        let sql = "select ':été' from users where name = :été";
        assert_eq!(unbound(sql).iter().map(|(s, _, _)| *s).collect::<Vec<_>>(), [sql.rfind(":été").unwrap()]);
        // Every parameter the lexer read is one SQLite numbers, in each form, and a bracketed
        // name hides nothing after it.
        for sql in ["select id from users where name = :n and email = :e", "select id from users where name = ?2 and email = ?", "select id as [it's], :n as n from users", "pragma table_info(users)"] {
            assert!(unbound(sql).is_empty(), "{sql}");
        }
        assert_eq!(analysis("select id as [it's], :n as n from users").params.len(), 1);
    }

    /// The identities of a statement's parameters, by name, and of its columns, through the
    /// protocol's whole path, which types the uses of a repeated parameter apart (crate::uses).
    fn identities(sql: &str) -> (Vec<(String, Option<String>)>, Vec<Option<String>>) {
        let ddl = [
            "create table accounts (id integer primary key, name text, handle text unique)",
            "create table events (id integer primary key, owner integer not null references accounts(id), reviewer integer references accounts, other integer, code text references accounts(handle), shared integer references accounts(id) references events(id), alt text references accounts(id))",
            "create table copies (id integer primary key references accounts)",
            "create table notes (id integer primary key, copy integer references copies(id), absent integer references skipped, v integer generated always as (id + 1) references accounts(id))",
            "create table pair (a integer, b integer, primary key (a, b)) without rowid",
            "create table refpair (x integer, y integer, foreign key (x, y) references pair(a, b))",
            "create table \"m.n\" (\"a.b\" text primary key) without rowid",
            "create table Slugs (\"Slug\" text primary key, body text) without rowid",
            "create table child (s text references \"SLUGS\"(\"slug\"))",
            "create table amounts (id numeric primary key)",
            "create table desc_key (id integer primary key desc, owner int references accounts)",
            "create table big (id bigint primary key, owner int references accounts(id))",
            "create table labels (event integer not null references events, tag text not null references slugs, primary key (event, tag))",
            "create view visible as select id, owner from events",
        ];
        let rows: Vec<_> = ddl.iter().map(|d| vec![serde_json::Value::String(d.to_string())]).collect();
        let answers = HashMap::from([(format!("query:{DDL_QUERY}|[]"), crate::api::Answer::Rows { rows: rows.into() }), (format!("query:{FUNCTIONS_QUERY}|[]"), functions_answer(&[]))]);
        let host = Host::new(&answers);
        let a = <crate::api::Sqlite as reylo_engine_core::database::Database>::analyze(sql, &host).expect("answered");
        assert!(a.diagnostics.is_empty(), "{sql}: {:?}", a.diagnostics);
        (a.params.into_iter().map(|p| (p.name, p.identity)).collect(), a.columns.into_iter().map(|c| c.identity).collect())
    }

    #[test]
    fn a_qualified_star_keeps_only_the_key_every_supplier_agrees_on() {
        let ddl = [
            "create table a (id integer primary key)",
            "create table b (id integer primary key)",
            "create table same (id integer references a)",
            "create view v as select a.* from a right join b using (id)",
        ];
        for (i, (sql, key)) in [
            ("select a.* from a right join b using (id)", None),
            ("select a.* from a full join b using (id)", None),
            ("select a.* from a natural right join b", None),
            ("select a.* from a natural full join b", None),
            ("select a.* from a full join (select id from b) x using (id)", None),
            ("select x.* from (select id from a) x right join b using (id)", None),
            ("select a.* from a full join same using (id) full join b using (id)", None),
            ("select a.* from a right join same using (id)", Some("main.a.id")),
            ("select a.* from a full join a x using (id)", Some("main.a.id")),
            ("select a.id from a right join b using (id)", Some("main.a.id")),
            ("select id from v", None),
        ].into_iter().enumerate() {
            let mut schema = ddl.map(String::from).to_vec();
            schema.push(format!("create table schema_{i} (x int)"));
            for read in ["first", "second"] {
                let a = analyze_ddl(sql, &schema, &Extras::default()).analysis;
                assert!(a.diagnostics.is_empty(), "{sql}: {:?}", a.diagnostics);
                assert_eq!(col(&a, "id"), ("integer".into(), true), "{sql}, {read}");
                assert_eq!(a.columns[0].identity.as_deref(), key, "{sql}, {read}");
            }
        }
        for (sql, key) in [
            ("select id from v where id = :x", None),
            ("select id from (select a.* from a right join b using (id)) where id = :x", None),
            ("select a.* from a right join b using (id) where a.id = :x", Some("main.a.id")),
            ("select a.* from a right join b using (id) where id = :x", None),
        ] {
            let a = analyze_ddl(sql, &ddl.map(String::from), &Extras::default()).analysis;
            assert!(a.diagnostics.is_empty(), "{sql}: {:?}", a.diagnostics);
            assert_eq!(a.columns[0].identity, None, "{sql}");
            assert_eq!(a.params[0].identity.as_deref(), key, "{sql}");
        }
        // A bare name, or a bare star's column, that a USING or NATURAL join merges is either side's;
        // one a table names is that table's.
        for (sql, key) in [
            ("select id from a join b using (id) where id = :x", None),
            ("select id from a left join b using (id) where id = :x", None),
            ("select id from a right join b using (id) where id = :x", None),
            ("select id from a natural join b where id = :x", None),
            ("select * from a join b using (id) where id = :x", None),
            ("select * from a right join b using (id) where id = :x", None),
            ("select a.id from a natural join b where a.id = :x", Some("main.a.id")),
            ("select b.id from a left join b using (id) where b.id = :x", Some("main.b.id")),
        ] {
            let a = analyze_ddl(sql, &ddl.map(String::from), &Extras::default()).analysis;
            assert!(a.diagnostics.is_empty(), "{sql}: {:?}", a.diagnostics);
            assert_eq!(a.columns[0].identity.as_deref(), key, "{sql}");
            assert_eq!(a.params[0].identity.as_deref(), key, "{sql}");
        }
    }

    #[test]
    fn a_lookup_by_a_partial_unique_index_returns_one_row_that_keeps_its_ids() {
        let ddl = [
            "create table accounts (id integer primary key)",
            "create table members (id integer primary key, account integer not null references accounts(id), email text not null, deleted text)",
            "create unique index live on members(email) where deleted is null",
            "create unique index live_account on members(account) where deleted is null",
        ]
        .map(String::from);
        let (account, member) = (Some("main.accounts.id"), Some("main.members.id"));
        for (sql, params, columns, cardinality) in [
            ("select id, account from members where email = :email and deleted is null", vec![None], vec![member, account], Cardinality::AtMostOne),
            ("select id, account from members where account = :account and deleted is null", vec![account], vec![member, account], Cardinality::AtMostOne),
            ("select m.id, a.id as owner from accounts a join members m on m.account = a.id and m.deleted is null and a.id = :account", vec![account], vec![member, account], Cardinality::AtMostOne),
            // Without the index's WHERE, its columns are no key.
            ("select id, account from members where account = :account", vec![account], vec![member, account], Cardinality::Many),
        ] {
            let a = analyze_ddl(sql, &ddl, &Extras::default()).analysis;
            assert!(a.diagnostics.is_empty(), "{sql}: {:?}", a.diagnostics);
            assert_eq!(a.cardinality, cardinality, "{sql}");
            assert_eq!(a.params.iter().map(|p| p.identity.as_deref()).collect::<Vec<_>>(), params, "{sql}");
            assert_eq!(a.columns.iter().map(|c| c.identity.as_deref()).collect::<Vec<_>>(), columns, "{sql}");
        }
    }

    #[test]
    fn a_single_column_primary_key_and_a_foreign_key_to_it_name_their_values() {
        let (acct, event) = (Some("main.accounts.id".to_string()), Some("main.events.id".to_string()));
        let id = |s: &str| Some(s.to_string());
        let params = |sql: &str| identities(sql).0;
        let columns = |sql: &str| identities(sql).1;
        // The key, and a foreign key to it by its name or by none; a unique key that is not the
        // primary key, a column of two foreign keys, and text that references an integer key are none.
        assert_eq!(columns("select id, owner, reviewer, other, code, shared, alt from events"), [event.clone(), acct.clone(), acct.clone(), None, None, None, None]);
        assert_eq!(columns("select e.owner as who, a.id from events e join accounts a on a.id = e.owner"), [acct.clone(), acct.clone()]);
        // The rowid by any name is the INTEGER PRIMARY KEY's; a table with none keys no rowid.
        assert_eq!(columns("select rowid as a, _rowid_ as b, oid as c from accounts"), [acct.clone(), acct.clone(), acct.clone()]);
        assert_eq!(columns("select rowid, id, owner from desc_key"), [None, id("main.desc_key.id"), acct.clone()]);
        // A key of a bigint and an int that references an integer key: each holds integers.
        assert_eq!(columns("select id, owner from big"), [id("main.big.id"), acct.clone()]);
        // A key that a foreign key of its own table names, one that references it, a missing
        // table, a generated column, a key of two columns or a foreign key of two, a numeric key:
        // none.
        assert_eq!(columns("select c.id, n.copy, n.absent, n.v from copies c, notes n"), [None, None, None, None]);
        assert_eq!(columns("select p.a, p.b, r.x, r.y, m.id from pair p, refpair r, amounts m"), [None, None, None, None, None]);
        // Names as the DDL spells them, quoted where they are not plain.
        assert_eq!(columns("select \"a.b\" from \"m.n\""), [id("main.\"m.n\".\"a.b\"")]);
        assert_eq!(columns("select SLUG, (select s from child) as sub from slugs"), [id("main.Slugs.Slug"), None]);
        assert_eq!(columns("select s from child"), [id("main.Slugs.Slug")]);
        // A foreign key that is one column of its table's key of several, as a table that links
        // two others has, is that foreign key's.
        assert_eq!(columns("select event, tag from labels"), [event.clone(), id("main.Slugs.Slug")]);
        // A column read apart from its table, or computed from it, keeps none: a view's, a WITH
        // query's of a table's name, a subquery's, a cast, an expression, a compound.
        for sql in [
            "select id, owner from visible",
            "with accounts as (select id from events) select id from accounts",
            "select id from (select id from events)",
            "select cast(id as integer) as a, id + 0 as b, coalesce(owner, 0) as c, id collate binary as d from events",
            "select id from events union all select id from accounts",
            "select id from events union select owner from events",
        ] {
            assert!(columns(sql).iter().all(Option::is_none), "{sql}");
        }
        // RETURNING, starred too.
        assert_eq!(columns("delete from events where id = 1 returning owner, id, other"), [acct.clone(), event.clone(), None]);
        assert_eq!(columns("insert into events (owner) values (1) returning *"), [event.clone(), acct.clone(), acct.clone(), None, None, None, None]);

        // A parameter compared for equality with a key, or in an IN list, or written whole to one.
        assert_eq!(params("select id from events where owner = :a and :e = id and other = :o"), [("a".into(), acct.clone()), ("e".into(), event.clone()), ("o".into(), None)]);
        assert_eq!(params("select id from events where owner in (:x, :y, 3) and id in (:z)"), [("x".into(), acct.clone()), ("y".into(), acct.clone()), ("z".into(), event.clone())]);
        assert_eq!(params("select id from events where owner != :a and id not in (:e, :f) and owner not in (:b) and not (id = :g)"), [("a".into(), acct.clone()), ("e".into(), event.clone()), ("f".into(), event.clone()), ("b".into(), acct.clone()), ("g".into(), event.clone())]);
        assert_eq!(params("update events set owner = :a, other = :o where id = :e"), [("a".into(), acct.clone()), ("o".into(), None), ("e".into(), event.clone())]);
        assert_eq!(params("insert into events (id, owner) values (:e, :a)"), [("e".into(), event.clone()), ("a".into(), acct.clone())]);
        assert_eq!(params("insert into events (id, owner) select :e, :a"), [("e".into(), event.clone()), ("a".into(), acct.clone())]);
        assert_eq!(params("insert into events (id, owner) values (:e, :a), (:f, :a) on conflict (id) do update set reviewer = :r returning id"), [("e".into(), event.clone()), ("a".into(), acct.clone()), ("f".into(), event.clone()), ("r".into(), acct.clone())]);
        assert_eq!(params("update events as q set other = 1 from accounts a where a.id = q.owner and q.id = :e"), [("e".into(), event.clone())]);
        assert_eq!(params("update events as q set owner = :a, other = :o from accounts a where a.id = :b"), [("a".into(), acct.clone()), ("o".into(), None), ("b".into(), acct.clone())]);
        // Anything else is none: a parameter in an expression, cast, compared otherwise or with no
        // key, or written through a view.
        for sql in [
            "select id from events where owner = :p + 0",
            "select id from events where owner = cast(:p as integer)",
            "select id from events where owner > :p",
            "select id from events where code = :p",
            "select id from events where :p in (select owner from events)",
            "select id from visible where owner = :p",
            "with accounts as (select id from events) select id from accounts where id = :p",
            "select id from events where alt = :p",
            "update events set owner = :p + 1",
        ] {
            assert!(params(sql).iter().all(|(_, id)| id.is_none()), "{sql}");
        }

        // A parameter written more than once takes the key every use takes.
        assert_eq!(params("select id from events where owner = :x or reviewer = :x"), [("x".into(), acct.clone())]);
        assert_eq!(params("select id from events where owner in (:x, :x)"), [("x".into(), acct.clone())]);
        assert_eq!(params("insert into events (id, owner) values (:e, :x) on conflict (id) do update set reviewer = :x"), [("e".into(), event.clone()), ("x".into(), acct.clone())]);
        for sql in [
            "select id from events where owner = :x or id = :x",
            "select :x as v from events where owner = :x",
            // One use SQLite copies by its alias to places of other identities, or of none.
            "select :x as v from events where owner = v",
            "select :x as v from events where owner = v or other = v",
            "select :x as v from events e where e.owner = v or e.id is v",
            "select id from events where owner = :x or other = :x",
            "insert into events (id, owner) values (:e, :x) on conflict (id) do update set other = :x",
            // SQLite drops the second use and repeats the first: counting places against uses
            // would take the first's key.
            "select owner = :x as test from events where 0 and id = :x order by test",
            "select owner = :x as test from events where id = :x and 0 order by test",
        ] {
            assert!(params(sql).iter().all(|(name, id)| name != "x" || id.is_none()), "{sql}");
        }
        // A use SQLite repeats, as an ORDER BY repeats the column it names, takes the identity
        // each copy has.
        assert_eq!(params("select owner = :x as test from events order by test"), [("x".into(), acct.clone())]);
        assert_eq!(params("select owner = :x as test from events where owner = :x order by test"), [("x".into(), acct.clone())]);
    }

    #[test]
    fn a_parameter_as_a_whole_sort_or_group_key_is_an_error_at_its_place() {
        // Through the protocol's whole path, which compiles a `::type` cast to SQLite's own.
        let full = |sql: &str| {
            let ddl = ["create table users (id integer primary key, name text not null, email text unique, score real, avatar blob, created_at text not null default current_timestamp)"];
            let rows: Vec<_> = ddl.iter().map(|d| vec![serde_json::Value::String(d.to_string())]).collect();
            let answers = HashMap::from([(format!("query:{DDL_QUERY}|[]"), crate::api::Answer::Rows { rows: rows.into() }), (format!("query:{FUNCTIONS_QUERY}|[]"), functions_answer(&[]))]);
            let host = Host::new(&answers);
            <crate::api::Sqlite as reylo_engine_core::database::Database>::analyze(sql, &host).expect("answered")
        };
        let keys = |sql: &str| full(sql).diagnostics.iter().filter(|d| d.code == 17).map(|d| (d.start, d.length, d.message.clone())).collect::<Vec<_>>();
        let at = |sql: &str, written: &str| sql.find(written).unwrap();
        // A `::type` cast is part of the parameter's place, as on every diagnostic at a cast one.
        for (sql, length) in [("select id from users order by :sort", 5), ("select id from users order by :sort::text desc", 11), ("select id from users order by cast(:sort as text)", 5), ("select id from users order by :sort collate nocase", 5)] {
            let found = keys(sql);
            assert_eq!(found.iter().map(|(s, l, _)| (*s, *l)).collect::<Vec<_>>(), [(at(sql, ":sort"), length)], "{sql}");
            assert_eq!(found[0].2, "order by :sort sorts every row by the same value, since a parameter is a value and not a column's name; choose the column with case :sort when 'name' then name end");
        }
        for (sql, written) in [("select id from users order by ?", "?"), ("select id from users order by ?2", "?2"), ("select id from users order by @s", "@s"), ("select id from users order by $s", "$s")] {
            let found = keys(sql);
            assert_eq!(found.iter().map(|(s, l, _)| (*s, *l)).collect::<Vec<_>>(), [(at(sql, written), written.len())], "{sql}");
            assert!(found[0].2.starts_with(&format!("order by {written} sorts every row")), "{sql}");
        }
        assert_eq!(keys("select id from users order by ?2, ?1").iter().map(|(s, ..)| *s).collect::<Vec<_>>(), [30, 34]);
        assert_eq!(keys("select id from users order by name, ?").len(), 1);
        // GROUP BY, alone and beside another key.
        assert_eq!(keys("select count(*) as n from users group by :g")[0].2, "group by :g puts every row in one group, since a parameter is a value and not a column's name; choose the column with case :g when 'name' then name end");
        assert!(keys("select count(*) as n from users group by name, :g::text")[0].2.starts_with("group by :g groups every row by the same value"));
        // A window's keys, a named window's, and an aggregate's ORDER BY.
        let sql = "select row_number() over (partition by :p order by :o) as n from users";
        let found = keys(sql);
        assert_eq!(found.iter().map(|(s, _, m)| (*s, m.split(',').next().unwrap().to_string())).collect::<Vec<_>>(), [(at(sql, ":p"), "partition by :p puts every row in one partition".to_string()), (at(sql, ":o"), "order by :o sorts every row by the same value".to_string())]);
        assert_eq!(keys("select row_number() over w as n from users window w as (order by :o)").len(), 1);
        assert_eq!(keys("select group_concat(name, ',' order by :o) as names from users").len(), 1);
        // In a subquery, a WITH query (read twice, reported once), an expression's subquery and a
        // set operation's ORDER BY.
        assert_eq!(keys("select id from (select id from users order by :s limit 3) t").len(), 1);
        assert_eq!(keys("with t as (select name from users group by :g, name) select a.name from t a, t b").len(), 1);
        assert_eq!(keys("select id from users where id in (select id from users order by :s limit 3)").len(), 1);
        // SQLite itself refuses a compound's ORDER BY term that names no column of its result.
        let refused = full("select id from users union select id from users order by :s");
        assert_eq!(refused.diagnostics.iter().map(|d| (d.code, d.message.as_str())).collect::<Vec<_>>(), [(6, "1st ORDER BY term does not match any column in the result set")]);
        assert_eq!(keys("insert into users (name) select name from users order by :s").len(), 1);
        // A key that holds a parameter chooses a column with it; a position and a LIMIT are none,
        // and so is a position or an alias of a result column that is a parameter, which SQLite
        // resolves to a copy of the parameter.
        for sql in [
            "select id, :tag as tag from users order by 2",
            "select id, :tag as tag from users order by tag",
            "select :tenant as tenant, name, count(*) as n from users group by 1, 2",
            "select id, name from users order by case :sort when 'name' then name end",
            "select id from users order by case when :desc then id end desc, id",
            "select id from users order by 1 limit :n",
            "select id from users order by lower(:x) || name",
        ] {
            assert_eq!(keys(sql), [], "{sql}");
        }
        // The rest of the statement is typed all the same.
        let a = full("select id from users order by :sort::text");
        assert_eq!(a.columns.len(), 1);
        assert_eq!(affinity_of(&a.params[0].ty), Some("text"));
    }

    #[test]
    fn names_a_column_as_the_statement_is_sent() {
        // The tree is read over `?1`; the statement runs with `?`, and a driver's row holds the name that text gives.
        let names = |sql: &str| analysis(sql).columns.iter().map(|c| c.name.clone()).collect::<Vec<_>>();
        assert_eq!(names("select id + cast(:a as integer), name from users"), ["id + cast(? as integer)", "name"]);
        assert_eq!(names("select * from (select id + cast(:a as integer) from users)"), ["id + cast(? as integer)"]);
        assert_eq!(names("update users set name = name returning id + cast(:a as integer)"), ["id + cast(? as integer)"]);
        assert_eq!(names("select cast(:a as integer) as a"), ["a"]);
    }

    #[test]
    fn prepares_the_numbered_rewrite() {
        // SQLite's own `:auth` would end at the dot; the rewrite keeps the whole name one parameter.
        let a = analyzed("select name from users where email = :auth.email and id = :auth.id and score > :auth.email");
        assert!(a.diagnostics.is_empty(), "{:?}", a.diagnostics);
        assert_eq!(param(&a, "auth.email"), "text");
        assert_eq!(param(&a, "auth.id"), "integer");
        assert_eq!(a.rewritten.sql, "select name from users where email = ? and id = ? and score > ?");
        assert_eq!(a.rewritten.order, ["auth.email", "auth.id", "auth.email"]);
        // Positional forms: SQLite's `?3` is the parameter `3`, and a bare `?` the next number.
        assert_eq!(param(&analyzed("select name from users where id = ?3"), "3"), "integer");
        assert_eq!(param(&analyzed("select name from users where email = ?"), "1"), "text");
        // An error SQLite reports in the rewrite lands on the author's text.
        let sql = "select :auth.user_id, nope from users";
        let a = analyzed(sql);
        assert_eq!(a.diagnostics.len(), 1, "{:?}", a.diagnostics);
        assert_eq!((a.diagnostics[0].start, a.diagnostics[0].length), (sql.find("nope").unwrap(), 4));
    }

    #[test]
    fn a_column_declared_without_a_type_holds_any_value() {
        let ddl = vec!["CREATE TABLE t (a, b TEXT, c ANY)".to_string(), "CREATE TABLE s (x ANY, y INTEGER) STRICT".to_string()];
        let r = analyze_ddl("SELECT t.a, t.b, s.x, s.y FROM t, s WHERE t.a = :a AND s.x = :x", &ddl, &Extras::default());
        let a = &r.analysis;
        assert!(a.diagnostics.is_empty(), "{:?}", a.diagnostics);
        // `t.a = :a` and `s.x = :x` keep NULL out of the rows they return.
        assert_eq!(col(a, "a"), ("unknown".into(), false));
        assert_eq!(col(a, "b"), ("text".into(), true));
        assert_eq!(col(a, "x"), ("unknown".into(), false));
        assert_eq!(col(a, "y"), ("integer".into(), true));
        assert_eq!((param(a, "a"), param(a, "x")), ("unknown".into(), "unknown".into()));
        // In a table that is not STRICT, `ANY` is a declared type with NUMERIC affinity, not a wildcard.
        let r = analyze_ddl("SELECT c FROM t", &ddl, &Extras::default());
        assert_eq!(col(&r.analysis, "c"), ("numeric".into(), true));
    }

    #[test]
    fn the_direct_entry_reads_a_schema_it_is_handed() {
        let ddl = vec![
            "CREATE TABLE todos (id uuid PRIMARY KEY NOT NULL, owner_id text NOT NULL, org_id uuid, title varchar(200) NOT NULL, done boolean NOT NULL DEFAULT 0, UNIQUE (owner_id, title))".to_string(),
            "CREATE INDEX todos_org ON todos (org_id)".to_string(),
        ];
        let sql = "SELECT t.id, t.title, t.org_id, t.done, count(*) OVER () AS n FROM todos t WHERE t.owner_id = :auth.user_id AND t.title = :title";
        let r = analyze_ddl(sql, &ddl, &Extras::default());
        let a = &r.analysis;
        assert!(a.diagnostics.is_empty(), "{:?}", a.diagnostics);
        assert_eq!(a.kind, Some(StatementKind::Select));
        assert!(r.readonly);
        assert_eq!(col(a, "id"), ("numeric".into(), false));
        assert_eq!(col(a, "title"), ("text".into(), false));
        assert_eq!(col(a, "org_id"), ("numeric".into(), true));
        assert_eq!(col(a, "n"), ("integer".into(), false));
        assert_eq!(r.declared, [Some("uuid".to_string()), Some("varchar(200)".into()), Some("uuid".into()), Some("boolean".into()), None]);
        assert_eq!(param(a, "auth.user_id"), "text");
        assert_eq!(param(a, "title"), "text");
        assert_eq!(a.cardinality, "at_most_one");
        assert_eq!(a.rewritten.sql, "SELECT t.id, t.title, t.org_id, t.done, count(*) OVER () AS n FROM todos t WHERE t.owner_id = ? AND t.title = ?");
        // A write: not read-only, and its RETURNING typed from the target.
        let r = analyze_ddl("INSERT INTO todos (id, owner_id, title) VALUES (:id, :owner, :title) RETURNING id, done", &ddl, &Extras::default());
        assert!(r.analysis.diagnostics.is_empty(), "{:?}", r.analysis.diagnostics);
        assert!(!r.readonly);
        assert_eq!((r.analysis.kind.map_or("", StatementKind::as_str), r.analysis.cardinality.as_str()), ("insert", "one"));
        // A column declared BOOLEAN is a boolean to the loader's run time, which refuses a value
        // other than 0 or 1 in it.
        assert_eq!(col(&r.analysis, "done"), ("bool".into(), false));
        // The unique keys of the table it read: the primary key's index and the UNIQUE constraint's.
        assert_eq!(r.unique_keys.len(), 1, "{:?}", r.unique_keys);
        let mut keys = r.unique_keys["todos"].clone();
        keys.sort();
        assert_eq!(keys, [vec!["id".to_string()], vec!["owner_id".into(), "title".into()], vec!["rowid".into()]]);
        // A lex error comes back as the replayed path reports it.
        let r = analyze_ddl("SELECT id FROM todos WHERE id = :a AND title = ?", &ddl, &Extras::default());
        assert_eq!(r.analysis.diagnostics.len(), 1, "{:?}", r.analysis.diagnostics);
        assert!(r.declared.is_empty() && !r.readonly);
    }

    #[test]
    fn the_unique_keys_of_every_table_read() {
        let mut schema = ddl();
        schema.push("create unique index users_lower_name on users (lower(name))".into());
        schema.push("create unique index posts_title on posts (title) where body is not null".into());
        schema.push("create table tags (label text not null, post_id integer not null, primary key (post_id, label)) without rowid".into());
        schema.push("create view titled as select p.id, p.title from posts p".into());
        let r = analyze_ddl("select t.title, (select count(*) from tags g where g.post_id = t.id) as n from titled t where exists (select 1 from users u where u.id = :id)", &schema, &Extras::default());
        assert!(r.analysis.diagnostics.is_empty(), "{:?}", r.analysis.diagnostics);
        let mut tables: Vec<&String> = r.unique_keys.keys().collect();
        tables.sort();
        // The view reads through to `posts`; a view has no keys of its own.
        assert_eq!(tables, ["posts", "tags", "users"]);
        // The INTEGER PRIMARY KEY and the UNIQUE column; an expression index is no key.
        assert_eq!(r.unique_keys["users"], [vec!["id".to_string()], vec!["email".into()]]);
        // A partial index is no key either.
        assert_eq!(r.unique_keys["posts"], [vec!["id".to_string()]]);
        // WITHOUT ROWID: no rowid, only the primary key.
        assert_eq!(r.unique_keys["tags"], [vec!["post_id".to_string(), "label".into()]]);
        // A statement that does not prepare has none.
        assert!(analyze_ddl("select nope from users", &schema, &Extras::default()).unique_keys.is_empty());
    }

    fn html() -> Extras {
        Extras { total: vec![TotalFunction { name: "reylo_html".into(), arity: 1, returns: Affinity::Text }], host: None }
    }

    #[test]
    fn a_host_function_prepares_and_is_typed_from_its_argument() {
        let r = analyze_ddl("select reylo_html(name) as h, reylo_html(email) as e, upper(reylo_html(:q)) as q from users", &ddl(), &html());
        let a = &r.analysis;
        assert!(a.diagnostics.is_empty(), "{:?}", a.diagnostics);
        assert_eq!(col(a, "h"), ("text".into(), false));
        assert_eq!(col(a, "e"), ("text".into(), true));
        // The parameter is a non-null value, so the call over it is too.
        assert_eq!(col(a, "q"), ("text".into(), false));
        assert_eq!(r.declared, [None, None, None]);
        // The same call without the registration, and with the wrong argument count: SQLite's own
        // message, at the call.
        let sql = "select id, reylo_html(name) as h from users";
        for (extras, message) in [(Extras::default(), "no such function: reylo_html"), (Extras { total: vec![TotalFunction { name: "reylo_html".into(), arity: 2, returns: Affinity::Text }], host: None }, "wrong number of arguments to function reylo_html()")] {
            let a = analyze_ddl(sql, &ddl(), &extras).analysis;
            assert_eq!(a.diagnostics.len(), 1, "{:?}", a.diagnostics);
            assert_eq!(a.diagnostics[0].message, message);
            assert_eq!((a.diagnostics[0].start, a.diagnostics[0].code), (sql.find("reylo_html").unwrap(), 6));
            assert!(a.columns.is_empty());
        }
        // Any argument count, and a schema that calls the function replays.
        let any = Extras { total: vec![TotalFunction { name: "reylo_html".into(), arity: -1, returns: Affinity::Text }], host: None };
        let mut schema = ddl();
        schema.push("create view safe_users as select id, reylo_html(name) as name from users".into());
        let a = analyze_ddl("select name, reylo_html(name, name) as twice from safe_users", &schema, &any).analysis;
        assert!(a.diagnostics.is_empty(), "{:?}", a.diagnostics);
        assert_eq!(col(&a, "name"), ("text".into(), false));
        assert_eq!(col(&a, "twice"), ("text".into(), false));
    }

    #[test]
    fn a_scalar_subquery_is_non_null_only_when_it_always_finds_one_row() {
        let a = analysis("select (select count(*) from posts p where p.user_id = u.id) as n, (select max(title) from posts) as top, (select title from posts limit 1) as one, (select count(*) from posts group by user_id) as g, (select 1) as k from users u");
        assert_eq!(col(&a, "n"), ("integer".into(), false));
        assert_eq!(col(&a, "top"), ("text".into(), true));
        assert_eq!(col(&a, "one"), ("text".into(), true));
        assert_eq!(col(&a, "g"), ("integer".into(), true));
        assert_eq!(col(&a, "k"), ("integer".into(), false));
    }

    #[test]
    fn truth_values_are_marked_and_typed_boolean() {
        let r = analyze_ddl(
            "select id = 1 as a, exists (select 1 from posts) as b, name like 'x%' as c, not (score > 1) as d, case when id > 1 then true end as e, coalesce(email is null, false) as f, email in ('a', 'b') as g, id as h, id + 1 as i, (select p.id > 1 from posts p limit 1) as j, iif(id > 1, 0, 1) as k from users",
            &ddl(),
            &Extras::default(),
        );
        assert!(r.analysis.diagnostics.is_empty(), "{:?}", r.analysis.diagnostics);
        assert_eq!(r.booleans, [true, true, true, true, true, true, true, false, false, true, false]);
        // The storage class is an integer, 0 or 1, which the type says is a boolean.
        assert_eq!(col(&r.analysis, "a"), ("bool".into(), false));
        assert_eq!(col(&r.analysis, "b"), ("bool".into(), false));
        assert_eq!(col(&r.analysis, "h"), ("integer".into(), false));
        // Through a subquery's column, and across every arm of a compound.
        let r = analyze_ddl("select t.x, t.y from (select id > 1 as x, id as y from users) t", &ddl(), &Extras::default());
        assert_eq!(r.booleans, [true, false]);
        let r = analyze_ddl("select id > 1 as x from users union all select exists (select 1 from posts) union all select 0", &ddl(), &Extras::default());
        assert_eq!(r.booleans, [false]);
        let r = analyze_ddl("select id > 1 as x from users union all select email is null from users", &ddl(), &Extras::default());
        assert_eq!(r.booleans, [true]);
        // RETURNING, and a statement that does not prepare.
        let r = analyze_ddl("insert into users (name) values ('a') returning id, id > 0 as positive", &ddl(), &Extras::default());
        assert_eq!(r.booleans, [false, true]);
        assert!(analyze_ddl("select nope from users", &ddl(), &Extras::default()).booleans.is_empty());
    }

    #[test]
    fn a_column_declared_boolean_is_typed_boolean_and_no_truth_value() {
        let ddl = vec!["CREATE TABLE flags (id INTEGER PRIMARY KEY, done BOOLEAN NOT NULL, b bool, n INTEGER, t TINYINT(1))".to_string(), "CREATE VIEW v AS SELECT done FROM flags".to_string()];
        let r = analyze_ddl("select f.done, b, n, t, f.done + 0 as plus, coalesce(b, f.done) as either, coalesce(b, 0) as zero, case when n > 0 then f.done end as c, (select done from flags limit 1) as sub, x.done as derived from flags f, (select done from flags) x", &ddl, &Extras::default());
        assert!(r.analysis.diagnostics.is_empty(), "{:?}", r.analysis.diagnostics);
        let types: Vec<String> = r.analysis.columns.iter().map(|c| affinity_of(&c.ty).unwrap_or("?").to_string()).collect();
        // `coalesce(b, 0)` is NUMERIC's number or text: a BOOLEAN column may hold 'yes'.
        assert_eq!(types, ["bool", "bool", "integer", "integer", "number", "bool", "numeric", "bool", "bool", "bool"]);
        // The truth values are the ones SQLite computes alone.
        assert_eq!(r.booleans, [false; 10]);
        // Through a view, and across a compound only where every arm is one.
        let r = analyze_ddl("select done from v", &ddl, &Extras::default());
        assert_eq!(col(&r.analysis, "done"), ("bool".into(), false));
        let r = analyze_ddl("select done from flags union all select 5", &ddl, &Extras::default());
        assert_ne!(affinity_of(&r.analysis.columns[0].ty), Some("bool"));
        let r = analyze_ddl("select done from flags union all select id > 1 from flags", &ddl, &Extras::default());
        assert_eq!(affinity_of(&r.analysis.columns[0].ty), Some("bool"));
    }

    #[test]
    fn a_typeof_check_keeps_a_column_to_one_storage_class() {
        let ddl = vec![
            "CREATE TABLE jobs (id uuid PRIMARY KEY NOT NULL CHECK (typeof(id) = 'blob' AND length(id) = 16), parent uuid CHECK (parent IS NULL OR 'blob' == typeof(parent)), run_at timestamptz NOT NULL CHECK (typeof(run_at) IS 'text'), price numeric, done boolean NOT NULL, loose uuid, one_of uuid, made datetime, cost numeric, token guid, qty decimal CHECK (typeof(qty) = 'integer'), CONSTRAINT whole CHECK (typeof(price) = 'integer'), CHECK (typeof(done) = 'integer'), CHECK (typeof(one_of) = 'blob' OR typeof(one_of) = 'text'), CHECK (typeof(token) = 'blob'))".to_string(),
            "CREATE TABLE runs (job uuid NOT NULL)".to_string(),
        ];
        let analysis = |sql: &str| {
            let a = analyze_ddl(sql, &ddl, &Extras::default()).analysis;
            assert!(a.diagnostics.is_empty(), "{sql}: {:?}", a.diagnostics);
            a
        };
        let name = |t: &Type| {
            let of = match t.kind { Kind::Bytes(_) => "blob", Kind::String(_) => "text", Kind::Integer(_) => "integer", Kind::Union(_) => "any", _ => "other" };
            format!("{} {of}", t.label.as_deref().unwrap_or("-"))
        };
        let params = |sql: &str| analysis(sql).params.iter().map(|p| name(&p.ty)).collect::<Vec<_>>();
        let columns = |sql: &str| analysis(sql).columns.iter().map(|c| name(&c.ty)).collect::<Vec<_>>();
        // The column, and a parameter beside it or written to it, is of that class, under its name. One
        // no check covers, or one a check gives two classes, holds any, and a BOOLEAN is a truth value.
        assert_eq!(columns("select id, parent, run_at, price, done, loose, one_of from jobs"), ["uuid blob", "uuid blob", "timestamptz text", "numeric integer", "boolean any", "uuid any", "uuid any"]);
        assert_eq!(params("select 1 from jobs where id = :id and parent in (:parent) and run_at <= :now and done = :done and loose = :loose"), ["uuid blob", "uuid blob", "timestamptz text", "boolean any", "uuid any"]);
        assert_eq!(params("insert into jobs (id, parent, run_at, price, done) values (:id, :parent, :at, :price, :done)"), ["uuid blob", "uuid blob", "timestamptz text", "numeric integer", "boolean any"]);
        assert_eq!(params("update jobs set parent = :parent where id = :id returning id"), ["uuid blob", "uuid blob"]);
        // So is one read through a subquery, a join and a function that hands one on.
        assert_eq!(columns("with j as (select id, max(run_at) as at from jobs) select j.id, j.at, p.id as up from j left join jobs p on p.parent = j.id"), ["uuid blob", "timestamptz text", "uuid blob"]);
        assert_eq!(columns("select id from jobs union all select parent from jobs"), ["uuid blob"]);
        // A NULL is of no class, so the column and what is written to it take none, but beside its own
        // `is null`.
        let nullable = |sql: &str| { let a = analysis(sql); (a.columns.iter().map(|c| c.nullable).collect::<Vec<_>>(), a.params.iter().map(|p| p.nullable).collect::<Vec<_>>()) };
        assert_eq!(nullable("select price, parent, loose from jobs"), (vec![false, true, true], vec![]));
        assert_eq!(nullable("insert into jobs (id, parent, run_at, price, done, loose, one_of) values (:id, :parent, :at, :price, 1, :loose, :one)"), (vec![], vec![false, true, false, false, true, false]));
        assert_eq!(nullable("select p.price from jobs j left join jobs p on p.parent = j.id"), (vec![true], vec![]));
        // One compared with a column no check covers as well may be of any, in either order.
        assert_eq!(params("select 1 from jobs j, runs r where j.id = :id and r.job = :id"), ["uuid any"]);
        assert_eq!(params("select 1 from jobs j, runs r where r.job = :id and j.id = :id"), ["uuid any"]);
        assert_eq!(columns("select id from jobs union all select job from runs"), ["uuid any"]);
        // So may one compared with a column of another name, or one kept to another class, and a value
        // that is either's: what the tables declare, as with no check.
        assert_eq!(params("select 1 from jobs where run_at >= :x and made >= :x"), ["NUMERIC any"]);
        assert_eq!(params("select 1 from jobs where made >= :x and run_at >= :x"), ["NUMERIC any"]);
        assert_eq!(params("update jobs set run_at = :now, made = :now"), ["NUMERIC any"]);
        assert_eq!(params("select 1 from jobs where id = :x or run_at = :x"), ["NUMERIC any"]);
        assert_eq!(params("select 1 from jobs where :x in (id, loose) or :y in (loose, id) or :z in (run_at, parent, made)"), ["uuid any", "uuid any", "NUMERIC any"]);
        assert_eq!(params("select 1 from jobs where coalesce(made, run_at) <= :now"), ["NUMERIC any"]);
        assert_eq!(columns("select coalesce(made, run_at) as a, max(run_at, made) as b, coalesce(made, 0) as c, case when done then id else loose end as d from jobs"), ["NUMERIC any", "NUMERIC any", "NUMERIC any", "uuid any"]);
        assert_eq!(columns("select run_at from jobs union all select run_at from jobs union all select made from jobs"), ["NUMERIC any"]);
        assert_eq!(params("select 1 from jobs where (:a, :b) between (id, run_at) and (loose, made)"), ["uuid any", "NUMERIC any"]);
        // Two names of one class are that class, under neither.
        assert_eq!(params("select 1 from jobs where id = :x or token = :x"), ["NUMERIC blob"]);
        assert_eq!(params("select 1 from jobs where price = :x or qty = :x or :y between qty and price"), ["NUMERIC integer", "NUMERIC integer"]);
        // A slice of a UUID's bytes is none.
        assert_eq!(columns("select substr(id, 1, 4) as head from jobs"), ["- blob"]);
        // What is computed from a column kept to an INTEGER, and a parameter there, is what it is with no
        // check: one bound as an INTEGER would divide as whole numbers do.
        let same = |checked: &str, plain: &str| assert_eq!(analysis(checked).params[0].ty.kind, analysis(plain).params[0].ty.kind, "{checked}");
        same("select price / :n as each from jobs", "select cost / :n as each from jobs");
        same("select sum(price) / :n as each from jobs", "select sum(cost) / :n as each from jobs");
        same("select 1 from jobs where price + 1 > :n", "select 1 from jobs where cost + 1 > :n");
        assert_eq!(params("select 1 from jobs where price > :n"), ["numeric integer"]);
        // Its bytes are no JSON, as a BLOB column's are not.
        assert!(!analyze_ddl("select json_object('id', id) as doc from jobs", &ddl, &Extras::default()).analysis.diagnostics.is_empty());
    }

    #[test]
    fn a_value_of_a_numeric_column_keeps_the_name_its_table_declares() {
        let ddl = vec![
            "CREATE TABLE events (id uuid PRIMARY KEY NOT NULL, day DATE NOT NULL, at timestamptz NOT NULL, ended timestamptz, price DECIMAL(10, 2), done BOOLEAN NOT NULL)".to_string(),
            "CREATE TABLE owners (id uuid NOT NULL, event uuid, day DATETIME NOT NULL, done bool)".to_string(),
        ];
        let analysis = |sql: &str| {
            let a = analyze_ddl(sql, &ddl, &Extras::default()).analysis;
            assert!(a.diagnostics.is_empty(), "{sql}: {:?}", a.diagnostics);
            a
        };
        let label = |t: &Type| t.label.clone().unwrap_or_default();
        let params = |sql: &str| analysis(sql).params.iter().map(|p| label(&p.ty)).collect::<Vec<_>>();
        let columns = |sql: &str| analysis(sql).columns.iter().map(|c| label(&c.ty)).collect::<Vec<_>>();
        // A parameter is of the column it is compared with or written to, in the name's own case.
        assert_eq!(params("select 1 from events where id = :id and at > :at and day in (:day) and price < :price and done = :done"), ["uuid", "timestamptz", "DATE", "DECIMAL(10, 2)", "BOOLEAN"]);
        assert_eq!(params("select 1 from events where at between :from and :to"), ["timestamptz", "timestamptz"]);
        assert_eq!(params("insert into events (id, day, at, done) values (:id, :day, :at, :done)"), ["uuid", "DATE", "timestamptz", "BOOLEAN"]);
        assert_eq!(params("update events set ended = coalesce(:ended, ended), done = :done"), ["timestamptz", "BOOLEAN"]);
        // One used beside columns of two names is of neither, in either order, and of a name both
        // tables declare in their own case. One arithmetic takes is a number.
        assert_eq!(params("select 1 from events e, owners o where e.day = :day and o.day = :day"), ["NUMERIC"]);
        assert_eq!(params("select 1 from events e, owners o where o.day = :day and e.day = :day"), ["NUMERIC"]);
        assert_eq!(params("select 1 from events e, owners o where e.id = :id and o.event = :id and o.id = :id"), ["uuid"]);
        assert_eq!(params("select day - :days from events"), ["NUMERIC"]);
        // So is one compared with several at once: of the name they share, in either order.
        assert_eq!(params("select 1 from events where :a in (at, ended) and :b between at and ended and :c in (done, null)"), ["timestamptz", "timestamptz", "BOOLEAN"]);
        assert_eq!(params("select 1 from events where :a in (done, price) and :b in (price, done) and :c between day and at"), ["NUMERIC"; 3]);
        assert_eq!(params("select 1 from events where (:a, :b) between (at, day) and (ended, ended)"), ["timestamptz", "NUMERIC"]);
        // So is a value passed on whole; one of two names, or computed, is not.
        assert_eq!(columns("select max(at) as a, coalesce(ended, at) as b, case when done then at end as c, (select at from events) as d from events"), ["timestamptz"; 4]);
        assert_eq!(columns("select at from events union all select ended from events"), ["timestamptz"]);
        assert_eq!(columns("select coalesce(ended, day) as a, coalesce(ended, 0) as b from events"), ["NUMERIC", "NUMERIC"]);
        assert_eq!(columns("select at from events union all select day from owners"), ["NUMERIC"]);
        // A truth value is one by the analysis, so another value of a BOOLEAN column's is a number.
        assert_eq!(columns("select max(done) as m from events"), ["NUMERIC"]);
        // An ID and a declared name are apart: each of a statement's values has its own.
        let ids = vec!["CREATE TABLE tasks (id INTEGER PRIMARY KEY, done BOOLEAN NOT NULL, due DATE)".to_string()];
        for sql in ["select id, done from tasks where id = :id and done = :done", "select id, done from tasks where done = :done and id = :id"] {
            let a = analyze_ddl(sql, &ids, &Extras::default()).analysis;
            assert!(a.diagnostics.is_empty(), "{sql}: {:?}", a.diagnostics);
            let mut found: Vec<_> = a.params.iter().map(|p| (p.name.as_str(), label(&p.ty) == "BOOLEAN", p.identity.as_deref())).collect();
            found.sort();
            assert_eq!(found, [("done", true, None), ("id", false, Some("main.tasks.id"))], "{sql}");
            assert_eq!(a.columns.iter().map(|c| c.identity.as_deref()).collect::<Vec<_>>(), [Some("main.tasks.id"), None], "{sql}");
        }
        // A column merged of two is of a name both declare.
        assert_eq!(columns("select id from events right join owners using (id)"), ["uuid"]);
        assert_eq!(columns("select a.* from (select id from events) a right join (select id from owners) b using (id)"), ["uuid"]);
        assert_eq!(columns("select a.* from (select day from events) a right join (select day from owners) b using (day)"), ["NUMERIC"]);
    }

    /// A type as src/render.ts writes a SQLite one, compactly: the value `.run()` returns at the
    /// top, and what JSON writes inside a document.
    fn ts(t: &Type, in_json: bool) -> String {
        // JSON of no shape is any value, null among them.
        let null = |s: String, nullable: bool| if nullable && s != "null" && s != "unknown" { format!("{s} | null") } else { s };
        let list = |s: String| if s.contains('|') { format!("({s})[]") } else { format!("{s}[]") };
        match &t.kind {
            Kind::JsonEncoded(document) => ts(&document.value.ty, true),
            Kind::Null => "null".into(),
            Kind::Map(m) => format!("{{ [key: string]: {} }}", null(ts(&m.value.ty, true), m.value.nullable)),
            Kind::Struct(r) => {
                let fields: Vec<String> = r.fields.iter().map(|f| format!("{}: {}", f.name, null(ts(&f.ty, true), f.nullable))).collect();
                if fields.is_empty() { "Record<never, never>".into() } else { format!("{{ {} }}", fields.join("; ")) }
            }
            Kind::Tuple(t) => format!("[{}]", t.elements.iter().map(|e| null(ts(&e.ty, true), e.nullable)).collect::<Vec<_>>().join(", ")),
            // Inside a document, each storage class a value may be; a column's is what its declared type is read as.
            Kind::Union(u) if in_json && t.label.is_none() => {
                let mut members: Vec<String> = Vec::new();
                for m in &u.members {
                    let shown = ts(m, true);
                    if !members.contains(&shown) {
                        members.push(shown);
                    }
                }
                members.join(" | ")
            }
            Kind::Array(a) => list(null(ts(&a.element.ty, true), a.element.nullable)),
            Kind::Json(crate::types::JsonType { schema: Some(_), .. }) => schema_ts(&t.schema().unwrap_or(serde_json::Value::Bool(true))),
            _ => match (affinity_of(t).unwrap_or("?"), in_json) {
                ("integer" | "real", _) => "number".into(),
                ("int8", _) => "bigint".into(),
                ("text", _) => "string".into(),
                ("numeric", _) => "number | string".into(),
                ("blob", false) => "Uint8Array".into(),
                ("bool", _) => "boolean".into(),
                _ => "unknown".into(),
            },
        }
    }

    /// The analysis's affinity name for a value of the format's type, as [`descriptor`] wrote it.
    fn affinity_of(t: &Type) -> Option<&'static str> {
        let name = t.label.as_deref().unwrap_or("");
        match &t.kind {
            // The constants a column holds, of their type's affinity.
            Kind::Enum(e) | Kind::Literal(e) => affinity_of(&e.ty),
            Kind::Boolean(_) => Some("bool"),
            Kind::Integer(_) if name == "BIGINT" => Some("int8"),
            Kind::Integer(_) => Some("integer"),
            Kind::Float(_) => Some("real"),
            Kind::String(_) => Some("text"),
            Kind::Bytes(_) => Some("blob"),
            Kind::Union(_) if is_boolean_declared(name) => Some("bool"),
            Kind::Union(_) if t.label.is_none() => Some("number"),
            Kind::Union(_) if affinity(name) == "integer" && sqlite_int8_declared(name) => Some("int8"),
            Kind::Union(_) if affinity(name) == "integer" => Some("integer"),
            // By the narrowest storage class it lists, since a document's leaf leaves out the blob.
            Kind::Union(u) if u.members.iter().any(|m| matches!(m.kind, Kind::Integer(_))) => Some(affinity(name)),
            Kind::Union(u) if u.members.iter().any(|m| matches!(m.kind, Kind::Float(_))) => Some("real"),
            Kind::Union(_) => Some("text"),
            _ => None,
        }
    }

    fn schema_ts(s: &serde_json::Value) -> String {
        if let Some(any) = s["anyOf"].as_array() {
            return any.iter().map(schema_ts).collect::<Vec<_>>().join(" | ");
        }
        let kinds: Vec<&str> = match &s["type"] {
            serde_json::Value::String(k) => vec![k.as_str()],
            serde_json::Value::Array(ks) => ks.iter().filter_map(|k| k.as_str()).collect(),
            _ => return "unknown".into(),
        };
        let one = |kind: &str| match kind {
            "integer" | "number" => "number".to_string(),
            "string" => "string".into(),
            "null" => "null".into(),
            "array" => match s["prefixItems"].as_array() {
                Some(items) => format!("[{}]", items.iter().map(schema_ts).collect::<Vec<_>>().join(", ")),
                None if s["items"] == false => "[]".into(),
                None => {
                    let item = schema_ts(&s["items"]);
                    if item.contains('|') { format!("({item})[]") } else { format!("{item}[]") }
                }
            },
            "object" => match s["properties"].as_object() {
                _ if s["additionalProperties"] == false && s["properties"].as_object().is_none_or(|p| p.is_empty()) => "Record<never, never>".into(),
                Some(p) if !p.is_empty() => format!("{{ {} }}", p.iter().map(|(k, v)| format!("{k}: {}", schema_ts(v))).collect::<Vec<_>>().join("; ")),
                _ => format!("{{ [key: string]: {} }}", schema_ts(&s["additionalProperties"])),
            },
            _ => "unknown".into(),
        };
        kinds.into_iter().map(one).collect::<Vec<_>>().join(" | ")
    }

    /// Each result column as `name: type`, `| null` where it may be NULL.
    fn shown(a: &Analysis) -> String {
        assert!(a.diagnostics.is_empty(), "{:?}", a.diagnostics);
        a.columns.iter().map(|c| format!("{}: {}{}", c.name, ts(&c.ty, false), if c.nullable { " | null" } else { "" })).collect::<Vec<_>>().join("; ")
    }

    fn json_ddl() -> Vec<String> {
        vec![
            "create table users (id integer primary key, name text not null, email text unique, github_id bigint, score real, active boolean not null default 1, avatar blob, doc text, extra, n numeric)".to_string(),
            "create table posts (id integer primary key, user_id integer not null references users(id), title text not null, body text) strict".to_string(),
            "create view titled as select id, json_object('id', id, 'title', title) as post from posts".to_string(),
        ]
    }

    fn json_typed(sql: &str) -> String {
        shown(&analyze_ddl(sql, &json_ddl(), &Extras::default()).analysis)
    }

    #[test]
    fn a_value_inside_a_document_has_the_type_its_column_has() {
        let ddl = vec![
            "create table t (id integer primary key, n integer, big bigint, wide unsigned big int, score real, name text, price decimal(10, 2), any numeric, done boolean, ok bool, day date, key uuid, at timestamptz)".to_string(),
            "create table s (id integer primary key, n integer, r real, name text) strict".to_string(),
            "create view v as select done, day, id > 1 as many from t".to_string(),
        ];
        // What a client tells a type by: its declared name, or its storage class where it has none. A blob
        // is left out of the classes a column may hold, since no document holds one.
        fn told(t: &Type) -> String {
            match &t.kind {
                Kind::Enum(e) | Kind::Literal(e) => told(&e.ty),
                Kind::Union(u) => {
                    let held: Vec<&Type> = u.members.iter().filter(|m| !matches!(m.kind, Kind::Bytes(_))).collect();
                    match (held.as_slice(), t.label.as_deref()) {
                        ([one], _) => told(one),
                        (_, Some(name)) if is_boolean_declared(name) => "boolean".into(),
                        (_, Some(name)) if sqlite_int8_declared(name) => "bigint".into(),
                        (_, name) => name.unwrap_or("number").to_ascii_lowercase(),
                    }
                }
                Kind::Integer(_) => "integer".into(),
                Kind::Float(_) => "real".into(),
                kind => kind.name().into(),
            }
        }
        for (from, values) in [
            ("t", &["id", "n", "big", "wide", "score", "name", "price", "any", "done", "ok", "day", "key", "at", "id > 1", "not done", "name like 'a%'", "exists (select 1)", "true", "coalesce(done, ok)", "coalesce(id > 1, false)", "case when n > 0 then done end", "iif(n > 0, id > 1, false)", "(select done from t limit 1)", "id + 1", "score * 2", "max(id, 2)", "coalesce(day, 'x')", "id || 'x'", "coalesce(done, 'x')"][..]),
            ("s", &["id", "n", "r", "name", "n = 1"][..]),
            ("v", &["done", "day", "many"][..]),
            ("(select done, day, key, id > 1 as many from t) d", &["done", "day", "key", "many"][..]),
            ("t group by done", &["done", "count(*)", "count(*) > 1", "sum(n)", "min(day)"][..]),
        ] {
            for value in values {
                let r = analyze_ddl(&format!("select {value} as plain, json_object('v', {value}) as doc, json_array({value}) as list from {from}"), &ddl, &Extras::default());
                assert!(r.analysis.diagnostics.is_empty(), "{value}: {:?}", r.analysis.diagnostics);
                let [plain, doc, list] = [0, 1, 2].map(|i| &r.analysis.columns[i].ty);
                let (Kind::JsonEncoded(doc), Kind::JsonEncoded(list)) = (&doc.kind, &list.kind) else { panic!("{value}: {doc:?}, {list:?}") };
                let (Kind::Struct(object), Kind::Tuple(array)) = (&doc.value.ty.kind, &list.value.ty.kind) else { panic!("{value}: {doc:?}, {list:?}") };
                assert_eq!([told(&object.fields[0].ty), told(&array.elements[0].ty)], [told(plain), told(plain)], "{value} of {from}");
                assert_eq!(object.fields[0].ty, array.elements[0].ty, "{value} of {from}");
                // A column read as it is has its own type there, less the blob no document holds.
                if ["id", "n", "big", "wide", "score", "name", "price", "day", "key", "at", "r"].contains(value) {
                    assert_eq!(object.fields[0].ty, without_bytes(plain.clone()), "{value} of {from}");
                }
            }
        }
        // Two types at one place are what their storage classes are.
        let r = analyze_ddl("select case when n > 0 then json_object('v', id > 1) else json_object('v', n) end as truth, case when n > 0 then json_object('v', day) else json_object('v', key) end as names from t", &ddl, &Extras::default());
        assert_eq!(shown(&r.analysis), "truth: { v: number | null }; names: { v: number | string | null }");
    }

    #[test]
    fn each_aggregate_names_the_arm_whose_items_it_reads() {
        // SQLite gives an aggregate to the innermost query whose FROM items its arguments read, and
        // one that reads none to the query it is written in: through a compound's arms, each at the
        // compound's depth, a FROM item's subquery, which reads the queries around the one that
        // holds it, a WITH query read twice, a HAVING and an ORDER BY.
        fn walk<'a>(sel: &'a Sel, arms: &mut Vec<&'a Sel>, found: &mut Vec<(Option<u32>, u32, u32)>) {
            for arm in sel.arms() {
                arms.push(arm);
                for item in &arm.from {
                    if let Some(q) = &item.subquery {
                        walk(q, arms, found);
                    }
                }
                let mut nodes: Vec<&Node> = arm.columns.iter().map(|c| &c.expr).chain(&arm.having).chain(&arm.order_by).collect();
                while let Some(n) = nodes.pop() {
                    if n.op == "function" && n.agg {
                        let read = cursors(n).expect("no subquery in an aggregate's arguments");
                        let owner = arms.iter().rev().find(|a| a.from.iter().any(|f| read.contains(&f.cursor))).unwrap_or(&arm);
                        found.push((n.owner, owner.id, arm.id));
                    }
                    if let Some(q) = &n.select {
                        walk(q, arms, found);
                    }
                    nodes.extend(n.left.iter().chain(&n.right).map(|x| &**x).chain(&n.list).chain(&n.args));
                }
                arms.pop();
            }
        }
        for sql in [
            "select (select max(u.id) from posts p group by p.user_id union all select min(p.id) + max(u.id) from posts p) as v from users u",
            "select (select x from (select max(u.id) as x from posts p group by p.user_id)) as v from users u",
            "select (select y from (select x as y from (select max(u.id) + count(*) as x from posts p))) as v from users u",
            "with s as (select user_id, max(id) as top from posts group by user_id) select (select max(a.top) + min(b.top) from s b) as v from s a",
            "select (select json_object('m', min(p.id)) from posts p group by p.user_id having max(u.id) > 0 order by min(u.id)) as doc, count(*) as n from users u",
        ] {
            let t = tree::analyze(&json_ddl(), sql, sql, &[], None).unwrap_or_else(|e| panic!("{sql}: {e}"));
            let mut found = Vec::new();
            walk(t.statement.as_ref().unwrap(), &mut Vec::new(), &mut found);
            assert!(found.iter().any(|(_, owner, at)| owner != at), "{sql}: no aggregate of a query around its own");
            for (got, owner, _) in found {
                assert_eq!(got, Some(owner), "{sql}");
            }
        }
    }

    #[test]
    fn an_aggregate_reads_the_rows_of_the_query_sqlite_gives_it_to() {
        // `max(u.id)` reads only the outer query's rows, so it is the outer query's aggregate: over
        // no users it is NULL in every group the subquery returns, whatever the subquery groups by.
        assert_eq!(json_typed("select (select json_object('n', max(u.id)) from posts p group by p.user_id) as doc from users u"), "doc: { n: number | null } | null");
        assert_eq!(json_typed("select (select (select json_object('n', min(u.id)) from posts p group by p.user_id) from posts q) as doc from users u"), "doc: { n: number | null } | null");
        // So is a query's between them, which it reads alone.
        assert_eq!(json_typed("select (select (select json_object('n', min(q.id)) from posts p group by p.user_id) from posts q where 0) as doc from users u"), "doc: { n: number | null } | null");
        // The subquery's own aggregate reads its groups, and the outer query's reads the outer groups.
        assert_eq!(json_typed("select json_object('n', max(p.id)) as doc from posts p group by p.user_id"), "doc: { n: number }");
        assert_eq!(json_typed("select u.id, (select json_object('n', max(u.id)) from posts p) as doc from users u group by u.id"), "id: number; doc: { n: number } | null");
    }

    #[test]
    fn an_aggregate_has_a_row_where_its_query_fills_every_group() {
        // A group the HAVING keeps has a row, and one with a non-null value of a column it counts,
        // a FILTER's count's too; and so does a query's one row read from no FROM and no WHERE.
        assert_eq!(json_typed("select min(title) as t, max(body) as b from posts having count(*) > 0"), "t: string; b: string | null");
        assert_eq!(json_typed("select max(body) as b, json_object('b', min(body)) as doc from posts having count(body) > 0"), "b: string; doc: { b: string }");
        assert_eq!(json_typed("select count(body) as k, min(body) as b from posts having k between 1 and 2"), "k: number; b: string");
        assert_eq!(json_typed("select min(body) as b from posts group by user_id having 0 < count(body) and count(*) is not 0"), "b: string");
        assert_eq!(json_typed("select min(body) as b, min(title) as t from posts having count(body) filter (where id > 1) > 0"), "b: string; t: string");
        assert_eq!(json_typed("select min(1) as m, max('x') as x, group_concat('a', null) as g"), "m: number; x: string; g: string");
        // Either count may be the positive one, and `count(*) >= 0` holds over no rows.
        assert_eq!(json_typed("select min(body) as b, min(title) as t from posts having count(body) > 0 or count(title) > 0"), "b: string | null; t: string");
        assert_eq!(json_typed("select min(title) as t from posts having count(*) >= 0"), "t: string | null");
        assert_eq!(json_typed("select max(1) as m where 0"), "m: number | null");
        // A count of the outer query's says nothing of the subquery's rows.
        assert_eq!(json_typed("select (select json_object('t', min(p.title)) from posts p having count(u.email) > 0) as doc from users u"), "doc: { t: string | null } | null");
        // Nor does a FILTER keep a row of its own call.
        assert_eq!(json_typed("select max(title) filter (where id > 1) as t from posts group by user_id"), "t: string | null");
        // A column beside the aggregates is a row's where the HAVING keeps only groups that have one.
        assert_eq!(json_typed("select user_id, max(id) as m from posts having count(*) > 0"), "user_id: number; m: number");
        assert_eq!(json_typed("select user_id, max(id) as m from posts"), "user_id: number | null; m: number | null");
    }

    #[test]
    fn a_sum_of_integers_alone_has_a_value_over_a_row() {
        // A STRICT table's INTEGER column, through a subquery too, and a rowid hold integers alone;
        // a REAL may be `1e999` beside `-1e999`, whose sum SQLite stores as NULL.
        assert_eq!(json_typed("select sum(user_id) as s, avg(id) as a, total(id) as t from posts group by title"), "s: number; a: number; t: number");
        assert_eq!(json_typed("select sum(x.user_id) as s from (select user_id from posts) x group by x.user_id"), "s: number");
        assert_eq!(json_typed("select sum(score) as s, avg(score) as a from users group by name"), "s: number | null; a: number | null");
        assert_eq!(json_typed("select sum(user_id) as s from posts"), "s: number | null");
        // A frame that holds the current row has a row; one that may not, none.
        assert_eq!(json_typed("select sum(user_id) over (order by id) as s, sum(user_id) over (order by id rows between 1 following and 2 following) as ahead from posts"), "s: number; ahead: number | null");
    }

    #[test]
    fn json_whose_subtype_is_out_of_sight_is_any_json() {
        // Beside a window call, SQLite reads each aggregate back from a subquery of its own, which
        // drops the subtype: `{"ids":"[1]"}`. An aggregate that builds no JSON keeps its type.
        assert_eq!(
            json_typed("select json_object('ids', json_group_array(id)) as doc, json_array(max(json_object('t', title))) as top, json_object('n', count(*)) as counted, count(*) over () as total from posts group by user_id"),
            "doc: { ids: unknown }; top: [unknown]; counted: { n: number }; total: number"
        );
        assert_eq!(json_typed("select json_object('ids', json_group_array(id)) as doc from posts group by user_id"), "doc: { ids: number[] }");
        // A subquery's own aggregate is read where it is computed.
        assert_eq!(json_typed("select json_object('ids', json((select json_group_array(id) from posts where user_id = u.id))) as doc, rank() over () as r from users u"), "doc: { ids: number[] }; r: number");
        // `json()` is NULL where its argument is, however deep the scalar subquery.
        assert_eq!(json_typed("select json(json((select json_object('a', 1) where 0))) as v"), "v: { a: number } | null");
        assert_eq!(json_typed("select json_object('k', json(jsonb((select json_object('a', 1) where 0)))) as w"), "w: { k: { a: number } | null }");
        // A VIRTUAL generated column is computed where it is read: a JSON function's subtype is
        // still on it, and so it may be on one read from another generated column. A STORED one
        // is read back as the text it is, and so is a VIRTUAL one no function computes.
        let schema = vec!["create table d (id integer primary key, a integer not null, j text as (json_object('a', a)) virtual, js text as (json_object('a', a)) stored, jj text as (j) virtual, label text as ('#' || a) virtual)".to_string()];
        assert_eq!(shown(&analyze_ddl("select json_array(j, js, jj, label) as v from d", &schema, &Extras::default()).analysis), "v: [unknown, string | null, unknown, string | null]");
        assert_eq!(shown(&analyze_ddl("select json_object('j', j) as v from (select j from d)", &schema, &Extras::default()).analysis), "v: { j: unknown }");
        // `json_each`'s and `json_tree`'s `value` carries the subtype where the element is an object
        // or an array, and a cast to text of a text keeps it: `{"k":{"a":1}}`.
        assert_eq!(json_typed("select json_object('k', cast(value as text)) as v from json_tree('{\"a\": 1}')"), "v: { k: unknown }");
        assert_eq!(json_typed("select json_array(cast(e.value as text)) as v from json_each('[{\"a\": 1}]') as e"), "v: [unknown]");
        assert_eq!(json_typed("select json_object('k', cast(e.value as text)) as v from json_each as e where e.json = '[{\"a\": 1}]'"), "v: { k: unknown }");
        // Any other cast makes a number or a blob of the value, which carries none: `{"k":0}`.
        assert_eq!(json_typed("select json_object('k', cast(value as integer), 'j', cast(json_array(1) as real)) as v from json_each('[3]')"), "v: { k: number | null; j: number }");
    }

    #[test]
    fn a_number_beside_a_numeric_value_is_a_number_or_text() {
        let schema = vec!["create table dts (id integer primary key, d date not null, dt datetime, n integer not null, x real not null, ok boolean not null)".to_string()];
        let typed = |sql: &str| col(&analyze_ddl(sql, &schema, &Extras::default()).analysis, "v");
        // A DATE column holds the text '2024-01-01', which no number beside it converts.
        assert_eq!(typed("select ifnull(dt, 0) as v from dts"), ("numeric".into(), false));
        assert_eq!(typed("select case when ok then d else 0 end as v from dts"), ("numeric".into(), false));
        assert_eq!(typed("select coalesce(dt, 1.5) as v from dts"), ("numeric".into(), false));
        assert_eq!(typed("select coalesce(n, 1.5) as v from dts"), ("integer".into(), false));
        // Each arm keeps its own storage class: the INTEGER n where ok holds, the REAL x elsewhere.
        assert_eq!(typed("select iif(ok, n, x) as v from dts"), ("number".into(), false));
    }

    #[test]
    fn a_window_call_is_no_value_every_row_shares() {
        let count = |sql: &str| analyze_ddl(sql, &ddl(), &Extras::default()).analysis.cardinality;
        assert_eq!(count("select distinct min(1) over (order by id rows between 1 preceding and 1 preceding) as m from users"), "many");
        assert_eq!(count("select distinct max(1) filter (where id > 2) over (order by id) as m from users"), "many");
        assert_eq!(count("select distinct 1 as m from users"), "at_most_one");
    }

    fn guarded() -> Vec<String> {
        [
            "create table aa (id integer primary key, g integer not null, v integer, s text) strict",
            "create table bb (id integer primary key, g integer not null, v integer, s text) strict",
            "create view bview as select id, g, v, s from bb",
            "create view bflip as select id, g, case when random() < 0 then id end as v, s from bb",
            "create view bmix as select id, g, v, case when random() < 0 then id end as r from bb",
        ]
        .map(String::from)
        .to_vec()
    }

    #[test]
    fn a_test_narrows_a_value_only_where_every_read_of_it_is_the_same_value() {
        let typed = |sql: &str| shown(&analyze_ddl(sql, &guarded(), &Extras::default()).analysis);
        // SQLite may compute a view's, a subquery's or a WITH query's column again wherever the
        // query reads it, so a test of one evaluation proves nothing of another.
        assert_eq!(typed("select json_group_array(b.v) as doc from bflip b where b.v is not null"), "doc: (number | null)[]");
        assert_eq!(typed("select b.v from bflip b where b.v is not null"), "v: number | null");
        assert_eq!(typed("select b.v as w from bflip b where w is not null"), "w: number | null");
        assert_eq!(typed("select b.v from (select * from bflip) b where b.v is not null"), "v: number | null");
        assert_eq!(typed("select b.v from (select id, v + 0 as v from bflip) b where b.v > 0"), "v: number | null");
        assert_eq!(typed("select b.v from (select id, case when random() < 0 then id end as v from bb) b where (b.v) is not null"), "v: number | null");
        assert_eq!(typed("with f as materialized (select id, case when random() < 0 then id end as v from bb) select f.v from f where f.v is not null"), "v: number | null");
        assert_eq!(typed("select b.v from (select v from bb union all select case when random() < 0 then id end from bb) b where b.v is not null"), "v: number | null");
        assert_eq!(typed("select b.column1 as v from (values (1), (case when random() < 0 then 2 end)) b where b.column1 is not null"), "v: number | null");
        assert_eq!(typed("select b.v + 1 as w from bflip b where b.v + 1 is not null"), "w: number | null");
        assert_eq!(typed("select b.v from aa a join bflip b on b.v = a.v"), "v: number | null");
        assert_eq!(typed("select b.v + b.r as t, b.v from bmix b where b.v is not null and b.r is not null"), "t: number | null; v: number");
        // A null-extended row holds NULL in every column of the item however often it computes
        // it, so the test still proves the row has one.
        assert_eq!(typed("select b.id from aa a left join bflip b on b.g = a.g where b.v is not null"), "id: number");
        // A value computed once, a table's, an aggregate's or a window call's, stays narrowed
        // through any number of queries.
        assert_eq!(typed("select json_group_array(b.v) as doc from bview b where b.v is not null"), "doc: number[]");
        assert_eq!(typed("select b.v from (select id, v + 1 as v from (select * from bview)) b where b.v is not null"), "v: number");
        assert_eq!(typed("select x.m from (select g, max(v) as m from bb group by g) x where x.m is not null"), "m: number");
        assert_eq!(typed("select x.p from (select lag(v) over (order by id) as p from bb) x where x.p is not null"), "p: number");
        assert_eq!(typed("select x.f from (select g, json_group_array(v) ->> '$[0]' as f from bb group by g) x where x.f is not null"), "f: unknown");
        assert_eq!(typed("select j.value as val from json_each('[1, null]') j where j.value is not null"), "val: unknown");
        // SQLite computes each row of a recursive WITH query once, into the queue it reads the
        // rows back from, so its columns are stable, `random()` and all.
        assert_eq!(typed("with recursive r(x) as (select v from bb union all select x - 1 from r where x > 0) select r.x from r where r.x is not null"), "x: number");
        assert_eq!(typed("with recursive r(n, x) as (select 1, case when random() < 0 then 1 end union all select n + 1, x from r where n < 3) select r.x from r where r.x is not null"), "x: number");
        assert_eq!(typed("with recursive r(n, a, b) as (select 1, 1, case when random() < 0 then 1 end union all select n + 1, b, a from r where n < 3 and r.b is not null) select r.a from r where r.a is not null"), "a: number");
    }

    #[test]
    fn a_filter_narrows_the_arguments_of_its_own_aggregate_alone() {
        let typed = |sql: &str| shown(&analyze_ddl(sql, &guarded(), &Extras::default()).analysis);
        assert_eq!(typed("select json_group_array(v) filter (where v is not null) as doc from bb"), "doc: number[]");
        assert_eq!(typed("select json_group_array(v) filter (where v = 1 or v = 2) as doc from bb"), "doc: number[]");
        assert_eq!(typed("select json_group_array(v) filter (where v is not null or g > 0) as doc from bb"), "doc: (number | null)[]");
        assert_eq!(typed("select json_group_object(cast(id as text), v) filter (where v > 0) as doc from bb"), "doc: { [key: string]: number }");
        assert_eq!(typed("select json(jsonb_group_array(v) filter (where not (v is null))) as doc from bb"), "doc: number[]");
        assert_eq!(typed("select json_group_array(v) filter (where v is not null) over (order by id rows between 1 preceding and current row) as doc from bb"), "doc: number[]");
        // A window call's FILTER tests the row it reads, never the group an aggregate inside it reads.
        assert_eq!(typed("select json_group_array(json(json_group_array(v))) filter (where v is not null) over () as doc from bb"), "doc: ((number | null)[])[]");
        assert_eq!(typed("select json_group_object('all', json(json_group_array(v))) filter (where v > 0) over (partition by g) as doc from bb group by g"), "doc: { [key: string]: (number | null)[] }");
        // Its siblings, the outer join's other rows and other queries read rows it never tested.
        assert_eq!(typed("select json_object('some', json_group_array(v) filter (where v is not null), 'all', json_group_array(v)) as doc from bb"), "doc: { some: number[]; all: (number | null)[] }");
        assert_eq!(
            typed("select json_group_array(b.v) filter (where b.v is not null) as some, json_group_array(b.id) filter (where b.v is not null) as ids, json_group_array(b.id) as every from aa a left join bb b on b.g = a.g group by a.id"),
            "some: number[]; ids: number[]; every: (number | null)[]"
        );
        assert_eq!(typed("select json_group_array((select b.v)) filter (where b.v is not null) as doc from bb b"), "doc: (number | null)[]");
        // A subquery whose aggregate is its own is one row, `[]` where no row passes; one whose
        // aggregate is the outer query's is a row per row of its FROM.
        assert_eq!(typed("select (select json_group_array(b.v) filter (where b.v > a.v) from bb b where b.g = a.g) as doc from aa a"), "doc: number[]");
        assert_eq!(typed("select (select json_group_array(a.v) filter (where a.v is not null) from bb b where b.g = a.g) as doc from aa a"), "doc: number[] | null");
        // An aggregate reads the rows of the query it belongs to, where a query around that one
        // may be in the row it returns over no rows.
        assert_eq!(typed("select count(*) as n, (select (select json_group_array(a.id) filter (where b.id = 1)) from bb b) as doc from aa a where 0"), "n: number; doc: (number | null)[]");
        assert_eq!(typed("select count(*) as n, (select (select json_group_array(a.id + b.id)) from bb b) as doc from aa a where 0"), "n: number; doc: (number | null)[]");
        assert_eq!(typed("select json_object('items', json_group_array(json_object('v', v)) filter (where v is not null)) as doc from bb"), "doc: { items: { v: number }[] }");
        // An expression it tests is narrowed where it is stable: `->>` reads JSON's null as SQL's
        // NULL, where `->` keeps it a JSON null, which a test for SQL's NULL keeps.
        assert_eq!(typed("select json_group_array(lower(s ->> '$.k')) filter (where s ->> '$.k' is not null) as doc from bb"), "doc: string[]");
        assert_eq!(typed("select json_group_array(s -> '$.k') filter (where s -> '$.k' is not null) as doc from bb"), "doc: unknown[]");
        assert_eq!(typed("select json_group_array(b.v) filter (where b.v is not null) as doc from bflip b"), "doc: (number | null)[]");
        assert_eq!(typed("select json_group_array(b.r + 1) filter (where b.r + 1 is not null) as doc from bmix b"), "doc: (number | null)[]");
    }

    #[test]
    fn a_date_conversion_newer_than_libsql_s_sqlite_is_nullable() {
        let typed = |sql: &str| col(&analyze_ddl(sql, &ddl(), &Extras::default()).analysis, "v");
        // `%G`, `%g`, `%U`, `%V` and the `floor` and `ceiling` modifiers are new in 3.46.0, and NULL
        // on libSQL's 3.45.1.
        assert_eq!(typed("select strftime('%Y-%m-%d', 'now') as v"), ("text".into(), false));
        assert_eq!(typed("select strftime('%G-W%V', 'now') as v"), ("text".into(), true));
        assert_eq!(typed("select date('now', 'start of month', '+1 month', 'floor') as v"), ("text".into(), true));
    }

    #[test]
    fn a_json_constructor_is_typed_as_the_json_it_builds() {
        // The docs' profile: SQLite answers with the text, which the run time parses. A scalar
        // subquery's JSON nests as JSON in `json()`, on every SQLite.
        let profile = "select json_object('user', json_object('id', u.id, 'name', u.name), 'posts', json((select json_group_array(json_object('id', p.id, 'title', p.title)) from posts p where p.user_id = u.id))) as profile from users u where u.id = :id";
        assert_eq!(json_typed(profile), "profile: { user: { id: number; name: string }; posts: { id: number; title: string }[] }");
        // Without `json()`, SQLite 3.54.1 nests it as its text, and 3.53.4 as JSON.
        let bare = profile.replace("json((select", "((select");
        assert_eq!(json_typed(&bare), "profile: { user: { id: number; name: string }; posts: unknown }");
        // At the top, a scalar subquery's JSON is text either way, which the run time parses.
        assert_eq!(json_typed("select (select json_group_array(id) from posts) as ids"), "ids: number[]");
        assert_eq!(json_typed("select json((select json_object('n', name) from users where id = 1)) as u"), "u: { n: string } | null");
        assert_eq!(json_typed("select json_array((select name from users where id = 1)) as a, json_group_array((select name from users where id = 1)) as g, json_group_object((select name from users where id = 1), id) as o from users"), "a: [string | null]; g: (string | null)[]; o: { [key: string]: number }");
        let a = analyze_ddl(profile, &json_ddl(), &Extras::default()).analysis;
        assert_eq!((a.columns[0].ty.kind.name(), a.cardinality.as_str()), ("json_encoded", "at_most_one"));
        // Each value as SQLite writes it there: an INTEGER as a number (which the run time refuses past
        // 2^53 - 1, where JSON.parse rounds it), a BIGINT column's as the BigInt it is outside a
        // document, a REAL, a TEXT, a NUMERIC as either, NULL as null,
        // and a truth value, 1 or 0, as the boolean it is outside one, a BOOLEAN column's too. A column of no type may hold anything.
        assert_eq!(
            json_typed("select json_object('i', 1, 'id', id, 'big', github_id, 'r', score, 't', name, 'e', email, 'n', n, 'nul', null, 'cmp', id > 1, 'tru', true, 'flag', active, 'any', extra) as o from users"),
            "o: { i: number; id: number; big: bigint | null; r: number | null; t: string; e: string | null; n: number | string | null; nul: null; cmp: boolean; tru: boolean; flag: boolean; any: unknown }"
        );
        // A BLOB stays one inside a document, whether a column's, a literal's or a function's, which
        // core's table of JSON writers refuses: SQLite reads it as JSONB. Its hex() is text.
        for sql in ["select json_object('b', avatar) as o from users", "select json_array(x'01') as o", "select json_group_object(name, randomblob(4)) as o from users"] {
            let a = analyze_ddl(sql, &json_ddl(), &Extras::default()).analysis;
            assert!(reylo_engine_core::schema::refused(&a.columns[0].ty, Dialect::Sqlite).is_some_and(|why| why.contains("hex(value)")), "{sql}");
        }
        // Refused where it is handed to the writer, whatever type the document then takes.
        for sql in ["select json_object('o', case when id > 1 then json_object('b', avatar) else json_object('b', name) end) as o from users", "select json_set('{}', '$.b', avatar) as o from users", "select json_quote(avatar) as q from users", "select coalesce(json_array(avatar), '[]') as a from users",
            "select json_object('i', (select json_object('c', avatar) from users limit 1)) as d from users",
            "select json_object('a', s.x) as d from (select json_array(avatar) as x from users) s",
            "select json_object('w', json_group_array(avatar) over ()) as d from users",
            "select iif(length(json_array(avatar)), 1, 0) as n from users",
            "select json_object('o', iif(length(json_array(avatar)), json_array(1), json_object('b', name))) as d from users",
            "select json_object('o', coalesce(json_extract(doc, '$.x'), json_array(avatar))) as d from users"] {
            let a = analyze_ddl(sql, &json_ddl(), &Extras::default()).analysis;
            assert_eq!(a.diagnostics.iter().map(|d| d.code).collect::<Vec<_>>(), [reylo_engine_core::schema::UNWRITTEN], "{sql}");
        }
        // A write stores the document, which no column of its own shows.
        for sql in ["insert into users (name, doc) values ('a', json_object('hash', x'01'))", "update users set doc = json_object('a', avatar) where id = 1", "insert into users (name, doc) select name, json_array(avatar) from users",
            "insert into users (name, doc) select 'a', json_array(x'01') union all select 'b', json_array(1)"] {
            let a = analyze_ddl(sql, &json_ddl(), &Extras::default()).analysis;
            assert_eq!(a.diagnostics.iter().map(|d| d.code).collect::<Vec<_>>(), [reylo_engine_core::schema::UNWRITTEN], "{sql}");
        }
        // Beside an error that leaves the statement typed.
        let a = analyze_ddl("select json_array(x'00') as doc from users order by :sort", &json_ddl(), &Extras::default()).analysis;
        assert_eq!(a.diagnostics.iter().map(|d| d.code).collect::<Vec<_>>(), [reylo_engine_core::analysis::CONSTANT_KEY, reylo_engine_core::schema::UNWRITTEN]);
        assert!(analyze_ddl("update users set doc = json_object('a', hex(avatar)) where id = 1", &json_ddl(), &Extras::default()).analysis.diagnostics.is_empty());
        assert!(analyze_ddl("insert into users (name, doc) select 'a', json_array(hex(x'01')) union all select 'b', json_array(1)", &json_ddl(), &Extras::default()).analysis.diagnostics.is_empty());
        // A JSONB document a jsonb_*() function built nests as the JSON it is.
        assert!(analyze_ddl("select json_object('j', jsonb_object('n', id), 'k', jsonb('[1]')) as o from users", &json_ddl(), &Extras::default()).analysis.diagnostics.is_empty());
        let hex = analyze_ddl("select json_object('b', hex(avatar)) as o from users", &json_ddl(), &Extras::default()).analysis;
        assert_eq!(reylo_engine_core::schema::refused(&hex.columns[0].ty, Dialect::Sqlite), None);
        // A JSON array of these values is a tuple; an object with a key the statement computes
        // is one of any keys.
        assert_eq!(json_typed("select json_array(id, name, email, json_array(), json_object()) as a from users"), "a: [number, string, string | null, [], Record<never, never>]");
        assert_eq!(json_typed("select json_object(name, id) as o, json_object('id', id, name, score) as m from users"), "o: { [key: string]: number }; m: { [key: string]: number | null }");
        // A key written twice is in the text twice, which the naming rules refuse.
        let twice = analyze_ddl("select json_object('k', id, 'k', name) as o from users", &json_ddl(), &Extras::default()).analysis;
        assert_eq!(twice.diagnostics.iter().map(|d| d.code).collect::<Vec<_>>(), vec![14], "{:?}", twice.diagnostics);
        // The aggregates are `[]` and `{}` over no rows, never NULL, with a FILTER or as a window.
        assert_eq!(json_typed("select json_group_array(email) as e, json_group_object(name, id) as g from users where id < 0"), "e: (string | null)[]; g: { [key: string]: number }");
        // Beside an aggregate, a window call runs over the aggregate's one row, where a bare
        // column is NULL over no rows: `[null]`.
        assert_eq!(json_typed("select json_group_array(id) filter (where id > 1) as f, json_group_array(id) over (order by id) as w from users"), "f: number[]; w: (number | null)[]");
        assert_eq!(
            // The window call makes SQLite read the FILTER aggregate back as text: `{"f":"[2,3]"}`.
            json_typed("select json_object('f', json_group_array(id) filter (where id > 1)) as f, json_object('w', json_group_array(id) over ()) as w from users"),
            "f: { f: unknown }; w: { w: unknown }"
        );
        assert_eq!(
            json_typed("select u.id, (select json_group_array(p.title) from posts p where p.user_id = u.id) as titles, (select json_group_array(p.title) from posts p where p.user_id = u.id group by p.user_id) as grouped from users u"),
            "id: number; titles: string[]; grouped: string[] | null"
        );
        // `json()` of a constructor builds the same; `jsonb_*` is a blob, read as JSON inside a
        // document and by `json()`.
        assert_eq!(json_typed("select json(json_object('a', id)) as j, json(jsonb_object('a', id)) as b, json_object('a', jsonb_array(id), 'b', jsonb(json_array(1))) as o from users"), "j: { a: number }; b: { a: number }; o: { a: [number]; b: [number] }");
        assert_eq!(json_typed("select jsonb(json_array(1)) as b, (select jsonb_group_array(id) from users) as g"), "b: Uint8Array; g: Uint8Array");
        // A column that passes built JSON through is the text, parsed all the same.
        assert_eq!(json_typed("select post from titled"), "post: { id: number; title: string }");
        assert_eq!(json_typed("with t as (select json_array(id) as x from users) select x from t"), "x: [number]");
        assert_eq!(json_typed("select max(json_array(id)) as m from users"), "m: [number] | null");
        assert_eq!(json_typed("insert into posts (user_id, title) values (1, 'a') returning json_object('id', id, 'title', title) as post"), "post: { id: number; title: string }");
    }

    #[test]
    fn a_value_nests_as_json_only_where_it_keeps_sqlites_json_subtype() {
        // Through what kept the subtype on SQLite 3.53.4 a JSON value nests as the JSON it is.
        for (expr, ty) in [
            ("coalesce(json_array(id), 'x')", "[number]"),
            ("ifnull(json_array(id), 'x')", "[number]"),
            ("nullif(json_array(id), 'x')", "[number] | null"),
            ("iif(id > 1, json_array(id), json_array(0))", "[number]"),
            ("case when id > 1 then json_object('x', id) end", "{ x: number } | null"),
            ("case when id > 1 then json_array(id) else json_object('a', 1) end", "[number] | { a: number }"),
            ("json_array(id) collate nocase", "[number]"),
            ("+json_array(id)", "[number]"),
            ("likely(json_array(id))", "[number]"),
            // `json()` marks a scalar subquery's JSON again, NULL where it finds no row.
            ("json((select json_object('n', name) from users u2 where u2.id = users.id))", "{ n: string } | null"),
            ("json((select json_group_array(p.id) from posts p where p.user_id = users.id order by p.id))", "number[]"),
            ("json((select json_array(1)))", "[number]"),
            // Another constructor reads the subquery's NULL as a null, and is never NULL.
            ("json_array((select name from users u2 where u2.id = users.id))", "[string | null]"),
            ("json_group_array((select name from users u2 where u2.id = users.id))", "(string | null)[]"),
            // `coalesce` never reaches an argument after one that is never NULL.
            ("coalesce(json((select json_group_array(p.id) from posts p where p.user_id = users.id)), '[]')", "number[]"),
            ("coalesce(json_object('e', email), json_array())", "{ e: string | null }"),
            ("coalesce(json((select json_group_array(p.id) from posts p where p.user_id = users.id group by p.user_id)), json_array())", "number[]"),
            // A plain value: a TEXT is a string, even one that holds JSON.
            ("doc", "string | null"),
            ("json_array(id) || ''", "string"),
            ("upper(json_array(id))", "string"),
            ("length(json_array(id))", "number"),
            ("json_type(json_array(id))", "string"),
            ("json_array_length(json_array(id))", "number"),
        ] {
            assert_eq!(json_typed(&format!("select json_object('a', {expr}) as o from users")), format!("o: {{ a: {ty} }}"), "{expr}");
        }
        // What dropped it on 3.53.4, or keeps it on one SQLite and not another, and what returns
        // any JSON: any JSON.
        for expr in [
            "x",
            "post",
            // A scalar subquery's JSON kept the subtype on 3.53.4 and lost it on 3.54.1.
            "(select json_object('n', name) from users u2 where u2.id = users.id)",
            "(select json_array(1))",
            "(select json_object('id', id) from users order by name limit 1)",
            "(select distinct json_array(id) from users)",
            "(select json_array(1) union all select json_array(2))",
            "lag(json_array(id)) over (order by id)",
            "max(json_array(id), json_array(0))",
            "cast(json_array(id) as text)",
            "doc ->> '$.a'",
            "json_pretty(json_array(1))",
            "case when id > 1 then json_array(id) else 'x' end",
        ] {
            let sql = format!("select json_object('a', {expr}) as o from (select *, json_array(id) as x from users) users, (select post from titled)");
            assert_eq!(json_typed(&sql), "o: { a: unknown }", "{expr}");
        }
        // Any JSON a function returns, which may be the document `null` itself, however NOT NULL
        // the value it reads (`json(doc)` where `doc` holds `'null'`): a null there too.
        for expr in ["json(doc)", "json_extract(doc, '$.a')", "doc -> '$.a'", "json_set(doc, '$.a', 1)", "json_quote(name)"] {
            assert_eq!(json_typed(&format!("select json_object('a', {expr}) as o from users")), "o: { a: unknown }", "{expr}");
        }
        let not_null = vec!["create table js (id integer primary key, doc text not null check (json_valid(doc)), b blob not null check (json_valid(b, 8)))".to_string()];
        for (expr, ty) in [
            ("json_object('k', json(doc))", "{ k: unknown }"),
            ("json_object('k', doc -> '$')", "{ k: unknown }"),
            ("json_object('k', json_extract(doc, '$'))", "{ k: unknown }"),
            ("json_object('k', json(b))", "{ k: unknown }"),
            ("json_group_array(json(doc))", "unknown[]"),
        ] {
            assert_eq!(shown(&analyze_ddl(&format!("select {expr} as o from js"), &not_null, &Extras::default()).analysis), format!("o: {ty}"), "{expr}");
        }
        // A function the host registers over a built-in is its own, and may set the subtype.
        let host = Extras { total: vec![TotalFunction { name: "json_array".into(), arity: -1, returns: Affinity::Text }, TotalFunction { name: "html".into(), arity: 1, returns: Affinity::Text }], host: None };
        let a = analyze_ddl("select json_array(1) as a, json_object('b', html(name)) as b from users", &json_ddl(), &host).analysis;
        assert_eq!(shown(&a), "a: string; b: { b: unknown }");
    }

    #[test]
    fn a_deep_constructor_is_read_once_per_node() {
        // Each node's shape is worked out once, so a statement as deep as the engine reads takes
        // no longer than its size.
        let ddl = vec!["create table users (id integer primary key, name text not null)".to_string()];
        let deep = |open: &str, close: &str, n: usize| format!("select {}id{} as o from users", open.repeat(n), close.repeat(n));
        let started = std::time::Instant::now();
        for sql in [deep("json_object('a', ", ")", 240), deep("json_array(coalesce(length(json_object('a', ", ")), 1))", 60), deep("coalesce((select json_group_array(", ") from users), 1)", 12)] {
            let a = crate::stack::run(|| analyze_ddl(&sql, &ddl, &Extras::default()).analysis);
            assert!(a.diagnostics.is_empty(), "{:?}", a.diagnostics);
        }
        assert!(started.elapsed() < std::time::Duration::from_secs(10), "{:?}", started.elapsed());
    }

    #[test]
    fn built_json_beside_other_text_is_the_text_it_is() {
        // SQLite returns built JSON as text: where a value may be other text, it is a string.
        assert_eq!(
            json_typed("select coalesce(json_array(id), 'x') as a, case when id > 1 then json_object('a', 1) else 'x' end as b, coalesce(doc, json_array()) as c, iif(id > 1, json_array(id), null) as d from users"),
            "a: [number]; b: string; c: string; d: [number] | null"
        );
        assert_eq!(json_typed("select json_array(id) as a from users union all select 'x'"), "a: string");
        assert_eq!(json_typed("select json_array(id) as a from users union all select null"), "a: [number] | null");
        // A parameter that may be any text the caller passes: `coalesce(:doc::nullable(text),
        // json_array())` is that text, and the parameter is a string.
        let a = marked("select coalesce(CAST(:doc AS TEXT), json_array()) as d, json_object('a', :a) as o from users where json_array(id) = :j", &json_ddl(), &["doc"]);
        assert_eq!(shown(&a), "d: string; o: { a: unknown }");
        assert_eq!(a.params.iter().map(|p| format!("{} {} {}", p.name, ts(&p.ty, false), affinity_of(&p.ty).unwrap_or(""))).collect::<Vec<_>>(), ["doc string text", "a unknown ", "j string text"]);
    }

    #[test]
    fn a_value_that_is_one_of_several_documents_is_typed_as_each() {
        for (expr, ty) in [
            ("case when id > 1 then json_object('a', 1) else json_object('b', 2) end", "{ a: number } | { b: number }"),
            ("iif(id > 1, json_array(id), json_object('n', name))", "[number] | { n: string }"),
            ("coalesce((select json_object('a', 1) where id > 1), json_array(name))", "[string] | { a: number }"),
            ("ifnull((select json_object('a', 1) where id > 1), json_array(name))", "[string] | { a: number }"),
            ("max(json_object('a', id), json_array(id))", "[number] | { a: number }"),
            // A choice among choices lists each document once.
            ("case when id > 2 then json_object('a', 1) when id > 1 then case when id = 2 then json_object('b', 2) else json_array() end else json_object('a', 1) end", "[] | { a: number } | { b: number }"),
            // With no ELSE, NULL where no WHEN holds.
            ("case when id > 1 then json_object('a', 1) when id = 1 then json_array(1) end", "[number] | { a: number } | null"),
            // Through a scalar subquery, which hands its column's text back as it is.
            ("(select case when id > 1 then json_object('a', 1) else json_array(2) end)", "[number] | { a: number }"),
            // Inside a document, where each keeps SQLite's JSON subtype.
            ("json_object('d', case when id > 1 then json_object('a', 1) else json_array(id) end)", "{ d: [number] | { a: number } }"),
            ("json_object('d', coalesce(case when id > 1 then json_object('a', 1) end, json_array(id)))", "{ d: [number] | { a: number } }"),
            ("json_group_array(iif(id > 1, json_object('a', id), json_array(name)))", "([string] | { a: number })[]"),
            // `json()` of one marks it as JSON again, whatever it was read through, NULL where it is.
            ("json(iif(id > 1, json_object('a', id), json_array(name)))", "[string] | { a: number }"),
            ("json_object('d', json((select case when id > 1 then json_object('a', 1) else json_array(2) end)))", "{ d: [number] | { a: number } }"),
            ("json_object('d', json(case when id > 1 then json_object('a', 1) when id = 1 then json_array(2) end))", "{ d: [number] | { a: number } | null }"),
        ] {
            assert_eq!(json_typed(&format!("select {expr} as v from users")), format!("v: {ty}"), "{expr}");
        }
        // An aggregate or a window call that hands one of them back.
        assert_eq!(json_typed("select max(case when id > 1 then json_object('a', id) else json_array(id) end) as v from users"), "v: [number] | { a: number } | null");
        assert_eq!(json_typed("select lag(json_object('p', id), 1, json_array(0)) over (order by id) as v from users"), "v: [number] | { p: number } | null");
        // A compound's arms, and a subquery's or a view's column read whole.
        assert_eq!(json_typed("select json_object('u', id) as v from users union all select json_array(name) from users"), "v: [string] | { u: number }");
        assert_eq!(json_typed("select v from (select case when id > 1 then json_object('a', 1) else json_array(id) end as v from users)"), "v: [number] | { a: number }");
        // Beside text, a value the engine cannot follow, or a document of any JSON, it is the text it is,
        // and any JSON inside a document; so is a choice read back through a column, a scalar subquery or
        // `lag`, which drop the subtype on some SQLite, inside a document.
        for (expr, ty) in [
            ("case when id > 1 then json_object('a', 1) else 'x' end", "string"),
            ("case when id > 1 then json_object('a', 1) else doc end", "string | null"),
            ("case when id > 1 then json_object('a', 1) else json(doc) end", "string | null"),
            ("case when id > 1 then json_object('a', 1) else json_extract(doc, '$') end", "unknown | null"),
            ("json_object('d', case when id > 1 then json_object('a', 1) else 'x' end)", "{ d: unknown }"),
            ("json_object('d', case when id > 1 then json_object('a', 1) else json_extract(doc, '$') end)", "{ d: unknown }"),
            ("json_object('d', (select case when id > 1 then json_object('a', 1) else json_array(2) end))", "{ d: unknown }"),
            ("json_object('d', lag(json_object('p', id), 1, json_array(0)) over (order by id))", "{ d: unknown }"),
            ("json_object('d', max(json_object('a', id), json_array(id)))", "{ d: unknown }"),
            ("json_object('d', cast(case when id > 1 then json_object('a', 1) else json_array(2) end as text))", "{ d: unknown }"),
        ] {
            assert_eq!(json_typed(&format!("select {expr} as v from users")), format!("v: {ty}"), "{expr}");
        }
        assert_eq!(json_typed("select json_object('d', v) as o from (select case when id > 1 then json_object('a', 1) else json_array(id) end as v from users)"), "o: { d: unknown }");
        assert_eq!(json_typed("select json_object('d', json(v)) as o from (select case when id > 1 then json_object('a', 1) else json_array(id) end as v from users)"), "o: { d: [number] | { a: number } }");
        // A chain of queries that each write the one before twice is typed to a size its text bounds.
        let doubled = |k: usize| format!("with q0(v) as materialized (select json_array(1)), {} select v from q{k}", (1..=k).map(|i| format!("q{i}(v) as materialized (select json_array(json(v), json(v)) from q{})", i - 1)).collect::<Vec<_>>().join(", "));
        assert_eq!(json_typed(&doubled(2)), "v: [[[number], [number]], [[number], [number]]]");
        assert!(json_typed(&doubled(12)).len() < 20_000);
        // A recursive query's own document, which each row may nest once more, is any JSON through `json()`.
        assert_eq!(
            json_typed("with recursive r (n, doc) as (select 1, json_object('n', 1) union all select n + 1, iif(n % 2 = 1, json_array(n, json(doc)), json_object('n', n, 'one', json(iif(n > 2, json_array(n), json_object('m', n))))) from r where n < 6) select doc from r"),
            "doc: [number, unknown] | { n: number } | { n: number; one: [number] | { m: number } }"
        );
        // A parameter beside them is bound as the text they are.
        let a = marked("select coalesce(:p, case when id > 1 then json_object('a', 1) else json_array(2) end) as v from users", &json_ddl(), &[]);
        assert_eq!(shown(&a), "v: string");
        assert_eq!(a.params.iter().map(|p| format!("{} {}", p.name, ts(&p.ty, false))).collect::<Vec<_>>(), ["p string"]);
        // A key written twice in one of them is refused as it is in a lone object.
        let refused = |sql: &str| analyze_ddl(sql, &json_ddl(), &Extras::default()).analysis.diagnostics.iter().map(|d| d.code).collect::<Vec<_>>();
        assert!(!refused("select json_object('a', 1, 'a', 2) as v").is_empty());
        assert_eq!(refused("select case when id > 1 then json_object('a', 1, 'a', 2) else json_array(1) end as v from users"), refused("select json_object('a', 1, 'a', 2) as v"));
        // SQLite may read a value from an index on it, as the text the index stored with no subtype:
        // a document it may read so is any JSON inside another, through a choice, an aggregate's
        // argument or itself, an indexed VIRTUAL column's expression included. At the top of a column,
        // and for a value that carries no subtype anyway, the index changes nothing.
        let mut indexed = json_ddl();
        indexed.extend(["create index users_a on users (json_object('a', id))", "create index users_pick on users (case when id > 2 then json_object('p', id) else json_array(name) end)", "create index users_lower on users (lower(name))", "create table gen (id integer primary key, a integer not null, j text as (json_object('g', a)) virtual)", "create index gen_j on gen (j)"].map(String::from));
        let typed = |sql: &str| shown(&analyze_ddl(sql, &indexed, &Extras::default()).analysis);
        for (sql, ty) in [
            ("select json_object('d', case when id > 1 then json_object('a', id) else json_array(name) end) as v from users", "v: { d: unknown }"),
            ("select json_object('d', case when id > 1 then json_object('a', id) else json_object('a', 0) end) as v from users", "v: { d: unknown }"),
            ("select json_object('d', case when id > 2 then json_object('p', id) else json_array(name) end) as v from users", "v: { d: unknown }"),
            ("select json_group_array(json_object('a', id)) as v from users group by id % 2", "v: unknown[]"),
            ("select json_object('d', case when a > 1 then json_object('g', a) else json_array(a) end) as v from gen", "v: { d: unknown }"),
            // A subquery's, a view's or a WITH query's column SQLite may flatten into the expression it stands for.
            ("select json_object('d', case when sid > 1 then json_object('a', sid) else json_array(name) end) as v from (select id as sid, name from users)", "v: { d: unknown }"),
            ("select case when id > 1 then json_object('a', id) else json_array(name) end as v from users", "v: [string] | { a: number }"),
            // Another table's or another column's document no index of these is.
            ("select json_object('d', case when id > 1 then json_object('a', title) else json_array(id) end) as v from posts", "v: { d: [number] | { a: string } }"),
            ("select json_object('d', case when id > 1 then json_object('a', name) else json_array(id) end) as v from users", "v: { d: [number] | { a: string } }"),
            ("select json_object('n', lower(name), 'd', case when id > 1 then json_object('b', id) else json_array(name) end) as v from users", "v: { n: string; d: [string] | { b: number } }"),
        ] {
            assert_eq!(typed(sql), ty, "{sql}");
        }
        // A chain of them, each read through `json()`, is worked out in one pass over it.
        let chain = (0..40).fold("json_array(id)".to_string(), |s, i| format!("json(iif(id > {i}, json_object('a', id), {s}))"));
        assert_eq!(json_typed(&format!("select json_object('d', {chain}) as v from users")), "v: { d: [number] | { a: number } }");
        // Up to 64 documents, counting those of a choice inside one, and the text past them.
        let arms = |k: usize| (0..k).map(|i| format!("when id = {i} then json_object('k{i}', id)")).collect::<Vec<_>>().join(" ");
        assert_eq!(json_typed(&format!("select case {} end as v from users", arms(MAX_DOCUMENTS))).matches("{ k").count(), MAX_DOCUMENTS);
        assert_eq!(json_typed(&format!("select case {} end as v from users", arms(MAX_DOCUMENTS + 1))), "v: string | null");
        let fields = |k: usize| (0..k).map(|i| format!("'f{i}', case when id > {i} then json_object('x', id) else json_array(name) end")).collect::<Vec<_>>().join(", ");
        let wide = |k: usize| json_typed(&format!("select case when id = 1 then json_object({}) else json_array(id) end as v from users", fields(k)));
        assert!(wide(31).starts_with("v: [number] | { f0: [string] | { x: number }"), "{}", wide(31));
        assert_eq!(wide(32), "v: string");
    }

    #[test]
    fn a_json_object_of_an_odd_count_of_arguments_is_built_in_alone() {
        let sql = "select json_object('id', id, 'name') as j from users";
        let odd = |extras: &Extras| analyze_ddl(sql, &ddl(), extras).analysis.diagnostics.iter().filter(|d| d.code == 15).count();
        assert_eq!(odd(&Extras::default()), 1);
        let listed = |arities: &[i32]| Extras { total: vec![], host: Some(arities.iter().map(|&arity| HostFunction { name: "json_object".into(), arity, kind: 's', builtin: true }).collect()) };
        assert_eq!(odd(&listed(&[-1])), 1);
        // A function of the name the host registers is called in the built-in's place.
        assert_eq!(odd(&listed(&[-1, 3])), 0);
        assert_eq!(odd(&Extras { total: vec![TotalFunction { name: "JSON_OBJECT".into(), arity: 3, returns: Affinity::Text }], host: None }), 0);
    }

    #[test]
    fn a_modulo_by_a_fractional_literal_under_one_is_nullable() {
        // SQLite casts both `%` operands to INTEGER, so 0.5 truncates to 0 and the remainder is
        // NULL on every row. `/ 0.5` stays non-null: division keeps the float.
        let schema = vec!["create table items (id integer primary key, qty integer not null)".to_string()];
        let typed = |sql: &str| {
            let a = analyze_ddl(sql, &schema, &Extras::default()).analysis;
            assert!(a.diagnostics.is_empty(), "{sql}: {:?}", a.diagnostics);
            col(&a, "r")
        };
        assert_eq!(typed("select qty % 0.5 as r from items"), ("real".into(), true));
        assert_eq!(typed("select qty % 0.99 as r from items"), ("real".into(), true));
        assert_eq!(typed("select qty % 1e-3 as r from items"), ("real".into(), true));
        assert_eq!(typed("select qty % 2.5 as r from items"), ("real".into(), false));
        assert_eq!(typed("select qty % 2 as r from items"), ("integer".into(), false));
        // The cast saturates: an infinite divisor is the largest INTEGER.
        assert_eq!(typed("select qty % 1e999 as r from items"), ("real".into(), false));
        assert_eq!(typed("select qty / 0.5 as r from items"), ("real".into(), false));
        assert_eq!(typed("select qty / 0 as r from items"), ("integer".into(), true));
    }

    #[test]
    fn sqlite_only_syntax_parses() {
        let a = analysis("select id from users limit :n, :m");
        assert_eq!(param(&a, "n"), "integer");
        assert_eq!(analysis("insert or replace into users (id, name) values (:id, :name) returning id").cardinality, "one");
    }

    #[test]
    fn an_insert_that_leaves_out_a_required_column_is_an_error() {
        let schema = |extra: &[&str]| -> Vec<String> {
            let mut s: Vec<String> = [
                "create table req (id integer primary key not null, name text not null, email text not null, note text)",
                "create table dflt (id integer primary key, name text not null default 'x', nulled text not null default null, made text not null generated always as (id || 'x'))",
                "create table keyed (k text not null, v text, primary key (k)) without rowid",
                "create table plain_key (k int primary key, v text)",
                "create table ign (id integer primary key, name text not null on conflict ignore)",
                "create table rep (id integer primary key, name text not null on conflict replace)",
            ]
            .iter()
            .map(|s| s.to_string())
            .collect();
            s.extend(extra.iter().map(|s| s.to_string()));
            s
        };
        let said = |sql: &str, extra: &[&str]| -> Vec<(String, String)> {
            let a = analyze_ddl(sql, &schema(extra), &Extras::default()).analysis;
            a.diagnostics.iter().filter(|d| d.code == 16).map(|d| (sql[d.start..d.start + d.length].to_string(), d.message.clone())).collect()
        };
        let one = |column: &str, table: &str| format!("Column \"{column}\" of \"{table}\" is NOT NULL with no default, and this insert leaves it out, so SQLite refuses every row it inserts.");
        assert_eq!(said("insert into req (id, name) values (:id, :name)", &[]), [("req".to_string(), one("email", "req"))]);
        assert_eq!(said("insert into req (id) values (1)", &[]), [("req".to_string(), "Columns \"name\", \"email\" of \"req\" are NOT NULL with no default, and this insert leaves them out, so SQLite refuses every row it inserts.".to_string())]);
        assert_eq!(said("insert into req default values", &[]).len(), 1);
        assert_eq!(said("insert into \"req\" (name) select 'a'", &[]).first().map(|d| d.0.as_str()), Some("\"req\""));
        assert_eq!(said("insert into main.req (name) select 'a' union all select 'b'", &[]).first().map(|d| d.0.as_str()), Some("main.req"));
        // OR REPLACE writes the default, and there is none; an upsert's NOT NULL is checked first.
        assert_eq!(said("insert or replace into req (name) values ('a')", &[]).len(), 1);
        assert_eq!(said("replace into req (name) values ('a')", &[]).len(), 1);
        assert_eq!(said("insert into req (id, name) values (1, 'a') on conflict do nothing", &[]).len(), 1);
        assert_eq!(said("insert into rep (id) values (1)", &[]), [("rep".to_string(), one("name", "rep"))]);
        // `default null` writes NULL; a WITHOUT ROWID table's key is NOT NULL, a rowid table's other key is not.
        assert_eq!(said("insert into dflt (id) values (1)", &[]), [("dflt".to_string(), one("nulled", "dflt"))]);
        assert_eq!(said("insert into keyed (v) values ('a')", &[]), [("keyed".to_string(), one("k", "keyed"))]);
        // Written whole, positionally or by name: the rowid's alias, a default and a generated column fill themselves.
        for sql in [
            "insert into req (name, email) values (:name, :email)",
            "insert into req values (1, 'a', 'b', null)",
            "insert into req (NAME, Email) values ('a', 'b'), ('c', 'd')",
            "insert into req select * from req",
            "insert into dflt (nulled) values ('a')",
            "insert into plain_key (v) values ('a')",
            // The row may be skipped rather than refused.
            "insert or ignore into req (id) values (1)",
            "insert into ign (id) values (1)",
            "select 1",
            "update req set name = 'a'",
        ] {
            assert_eq!(said(sql, &[]), Vec::<(String, String)>::new(), "{sql}");
        }
        // A BEFORE trigger can RAISE(IGNORE), and an INSTEAD OF trigger takes a view's write.
        assert!(said("insert into req (id) values (1)", &["create trigger skip before insert on req begin select raise(ignore); end"]).is_empty());
        assert!(said("insert into req (id) values (1)", &["create trigger skip insert on REQ begin select 1; end"]).is_empty());
        assert!(said("insert into v (id) values (1)", &["create view v as select id, name from req", "create trigger vi instead of insert on v begin insert into req (id, name, email) values (new.id, 'a', 'b'); end"]).is_empty());
        assert_eq!(said("insert into req (id) values (1)", &["create trigger later after insert on req begin select 1; end"]).len(), 1);
        assert_eq!(said("insert into req (id) values (1)", &["create trigger other before update on req begin select 1; end"]).len(), 1);
        // A UNIQUE's IGNORE comes after the NOT NULL, and the rowid of a table with no alias is no column.
        assert_eq!(said("insert into uniq (tag) values ('x')", &["create table uniq (required text not null, tag text unique on conflict ignore)"]).len(), 1);
        assert_eq!(said("insert into plain (rowid, tag) values (1, 'x')", &["create table plain (required text not null, tag text)"]).len(), 1);
        assert_eq!(said("insert into ign (id, name) values (1, :name)", &[]).len(), 0);
        // The table's name past comments and around a schema's dot, and no INTO inside a placeholder.
        assert_eq!(said("insert into /* audit */ req default values", &[]).first().map(|d| d.0.as_str()), Some("req"));
        assert_eq!(said("insert into main . req default values", &[]).first().map(|d| d.0.as_str()), Some("main . req"));
        assert_eq!(said("with s as (select :into as name) insert into req (name) select name from s", &[]).first().map(|d| d.0.as_str()), Some("req"));
        // SQLite checks no NOT NULL a virtual table declares, and an EXPLAIN inserts nothing.
        assert!(said("insert into g (_shape) values ('[[0,0],[1,0],[0,1],[0,0]]')", &["create virtual table g using geopoly(name text not null)"]).is_empty());
        assert!(said("explain insert into req (id) values (1)", &[]).is_empty());
        assert!(said("explain query plan insert into req (id) values (1)", &[]).is_empty());
    }

    /// [`NULL_STRICT`] measured against SQLite itself: the SQLite rusqlite bundles, built with the
    /// math, percentile and geopoly functions (`.cargo/config.toml`).
    mod null_strict {
        use super::*;
        use rusqlite::{types::ValueRef, Connection};

        /// The values an argument takes beside a NULL one, as SQL literals: numbers at their
        /// bounds, empty and non-empty text and blobs, JSON documents and paths (a document of
        /// JSON's own subtype too), a polygon, dates, date modifiers, formats and patterns.
        const VALUES: &[&str] = &[
            "NULL", "0", "1", "-1", "2", "3", "0.5", "-0.5", "-0.0", "1e308", "1e999", "-1e999", "9223372036854775807", "-9223372036854775808", "''", "' '", "'a'", "'abc'", "'A'", "'x'", "'ab'", "'b'", "'é'",
            "'%'", "'_'", "'*'", "'1'", "'0'", "'-1'", "'2.5'", "'$'", "'$.a'", "'$[0]'", "'$[#]'", "'$[#-1]'", "'$.\"a\"'", "'\"a\"'", "'[1]'", "'{\"a\":1}'", "'{}'", "'[]'", "'null'", "'true'",
            "'[[0,0],[1,0],[0,1],[0,0]]'", "'now'", "'2020-01-02'", "'2020-01-02 03:04:05'", "'+1 day'", "'unixepoch'", "'subsec'", "'start of month'", "'%Y'", "'%s'", "'%d'",
            "x''", "x'00'", "x'616263'", "x'ffff'", "'\\u0041'", "json('[1]')", "jsonb('{\"a\":1}')",
        ];

        /// Functions whose answers say nothing of a call in a statement: each call a new value or
        /// an effect, and FTS5's helper for the text of a MATCH query.
        const LEFT_OUT: &[&str] = &["random", "randomblob", "changes", "total_changes", "last_insert_rowid", "load_extension", "sqlite_log", "sqlite_offset", "fts5_insttoken"];

        /// Calls this SQLite answers NULL for a NULL argument, which [`NULL_STRICT`] leaves out
        /// since another SQLite a driver runs does not (its comment says which).
        const ELSEWHERE: &[(&str, usize, usize, Strict)] = &[
            ("json_valid", 1, 2, At(&[0])), ("json_extract", 3, 8, Every), ("jsonb", 1, 1, Every), ("json_remove", 2, 8, Every), ("jsonb_remove", 1, 8, Every),
            ("json_insert", 1, 9, At(&[0])), ("json_replace", 1, 9, At(&[0])), ("json_set", 1, 9, At(&[0])), ("jsonb_insert", 1, 9, At(&[0])), ("jsonb_replace", 1, 9, At(&[0])), ("jsonb_set", 1, 9, At(&[0])),
            ("json_array_insert", 1, 9, At(&[0])), ("jsonb_array_insert", 1, 9, At(&[0])),
        ];

        /// `k` arguments from [`VALUES`]: every combination where there are at most 4,000, else
        /// 4,000 drawn from them, the same on every run.
        fn draws(k: usize) -> Vec<Vec<&'static str>> {
            let n = VALUES.len();
            match n.checked_pow(k as u32).filter(|total| *total <= 4_000) {
                Some(total) => (0..total).map(|mut i| (0..k).map(|_| { let v = VALUES[i % n]; i /= n; v }).collect()).collect(),
                None => {
                    let mut seed: u64 = 0x5eed;
                    (0..4_000).map(|_| (0..k).map(|_| { seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407); VALUES[(seed >> 33) as usize % n] }).collect()).collect()
                }
            }
        }

        /// The arguments of calls with `count` of them, argument `i` NULL.
        fn null_at(count: usize, i: usize) -> Vec<Vec<&'static str>> {
            draws(count - 1).into_iter().map(|mut args| { args.insert(i, "NULL"); args }).collect()
        }

        fn call(name: &str, args: &[&str]) -> String {
            match name {
                "->" | "->>" => format!("{} {name} {}", args[0], args[1]),
                _ => format!("\"{name}\"({})", args.join(", ")),
            }
        }

        /// Whether SQLite answers the call with NULL; `None` where it refuses it.
        fn null(db: &Connection, name: &str, args: &[&str]) -> Option<bool> {
            db.query_row(&format!("select {}", call(name, args)), [], |r| Ok(matches!(r.get_ref(0)?, ValueRef::Null))).ok()
        }

        /// SQLite's scalar functions, each with the numbers of arguments it is called with here:
        /// its own, or from 1 to 8 for one that takes any number, but a number of arguments at
        /// which the name is an aggregate's (`max(x)`).
        fn scalars(db: &Connection) -> Vec<(String, Vec<usize>)> {
            let mut listing = db.prepare("select name, narg, type from pragma_function_list").unwrap();
            let listed: Vec<(String, i64, String)> = listing.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, String>(2)?))).unwrap().map(Result::unwrap).collect();
            let aggregate = |name: &str, count: usize| listed.iter().any(|(n, narg, ty)| n == name && *narg == count as i64 && ty != "s");
            let mut out: Vec<(String, Vec<usize>)> = Vec::new();
            for (name, narg, ty) in &listed {
                if ty != "s" || LEFT_OUT.contains(&name.as_str()) {
                    continue;
                }
                let counts: Vec<usize> = if *narg < 0 { (1..=8).collect() } else { vec![*narg as usize] };
                let counts = counts.into_iter().filter(|c| *c > 0 && !aggregate(name, *c)).collect();
                out.push((name.clone(), counts));
            }
            out
        }

        #[test]
        fn the_rows_are_in_lower_case_and_apart() {
            for (i, (name, fewest, most, strict)) in NULL_STRICT.iter().enumerate() {
                assert_eq!(*name, name.to_ascii_lowercase());
                assert!(1 <= *fewest && fewest <= most, "{name}");
                if let At(positions) = strict {
                    assert!(!positions.is_empty() && positions.windows(2).all(|w| w[0] < w[1]) && positions.iter().all(|p| p < fewest), "{name}");
                }
                assert!(NULL_STRICT[i + 1..].iter().all(|(other, lo, hi, _)| other != name || hi < fewest || lo > most), "{name}");
            }
        }

        #[test]
        fn each_row_is_null_for_a_null_argument_as_sqlite_answers() {
            let db = Connection::open_in_memory().unwrap();
            let mut wrong = Vec::new();
            for (name, fewest, most, _) in NULL_STRICT {
                for count in *fewest..=*most {
                    let listed: bool = db.query_row("select count(*) > 0 from pragma_function_list where name = ?1 and type = 's' and (narg = ?2 or narg < 0)", rusqlite::params![name, count as i64], |r| r.get(0)).unwrap();
                    assert!(listed, "{name} of {count} arguments is no scalar function of SQLite {}", rusqlite::version());
                    for i in strict_positions(name, count, None) {
                        if let Some(args) = null_at(count, i).into_iter().find(|args| null(&db, name, args) == Some(false)) {
                            wrong.push(call(name, &args));
                        }
                    }
                }
            }
            // A NULL replacement behind a pattern that is a text literal other than ''.
            for pattern in VALUES.iter().filter(|v| v.starts_with('\'') && **v != "''") {
                for x in VALUES {
                    if null(&db, "replace", &[*x, *pattern, "NULL"]) == Some(false) {
                        wrong.push(call("replace", &[*x, *pattern, "NULL"]));
                    }
                }
            }
            assert!(wrong.is_empty(), "SQLite {} answers these with a value, for a NULL argument the table names: {wrong:#?}", rusqlite::version());
        }

        #[test]
        fn every_argument_sqlite_answers_null_for_is_a_row_s() {
            let db = Connection::open_in_memory().unwrap();
            let mut missing = Vec::new();
            for (name, counts) in scalars(&db) {
                for count in counts {
                    // A function no call of which gives a value here says nothing of its NULLs.
                    if !draws(count).iter().any(|args| !args.contains(&"NULL") && null(&db, &name, args) == Some(false)) {
                        continue;
                    }
                    let strict = strict_positions(&name, count, None);
                    let elsewhere: Vec<usize> = ELSEWHERE.iter().filter(|(f, fewest, most, _)| *f == name && (*fewest..=*most).contains(&count)).flat_map(|(.., s)| match s { Every => (0..count).collect::<Vec<_>>(), At(p) => p.to_vec() }).collect();
                    for i in (0..count).filter(|i| !strict.contains(i) && !elsewhere.contains(i)) {
                        let answers: Vec<Option<bool>> = null_at(count, i).iter().map(|args| null(&db, &name, args)).collect();
                        if answers.contains(&Some(true)) && !answers.contains(&Some(false)) {
                            missing.push(format!("{name} of {count} arguments, argument {i}"));
                        }
                    }
                }
            }
            assert!(missing.is_empty(), "SQLite {} answers NULL for a NULL in each of these, which NULL_STRICT leaves out: {missing:#?}", rusqlite::version());
        }

        /// A date and time function's arguments: time values and modifiers SQLite reads, fails on
        /// or reads as another, `'subsec'` among them at either place.
        const TIMES: &[&str] = &[
            "'now'", "'NOW'", "'subsec'", "'SubSec'", "'subsecond'", "'subsec '", "'2020-01-02'", "'2020-01-02 03:04:05.5'", "'12:30'", "0", "2460000.5", "1700000000", "-1", "1e18", "'a'", "''",
            "current_timestamp", "'unixepoch'", "'utc'", "'+1 day'", "'+0.125 seconds'", "'start of day'", "'localtime'", "'weekday 7'", "'auto'",
        ];

        /// `k` arguments from [`TIMES`]: every combination of up to two, and 400 of three, the
        /// same on every run.
        fn times(k: usize) -> Vec<Vec<&'static str>> {
            let n = TIMES.len();
            let total = n.pow(k as u32);
            let step = (total / 400).max(1);
            (0..total).step_by(step).map(|mut i| (0..k).map(|_| { let v = TIMES[i % n]; i /= n; v }).collect()).collect()
        }

        #[test]
        fn each_date_call_is_typed_as_sqlite_answers_it() {
            let db = Connection::open_in_memory().unwrap();
            let call = |name: &str, args: &[&str]| format!("{name}({})", args.join(", "));
            let mut calls: Vec<String> = Vec::new();
            for name in ["date", "time", "datetime", "julianday", "unixepoch"] {
                for k in 0..=3 {
                    calls.extend(times(k).iter().map(|args| call(name, args)));
                }
            }
            for format in ["'%Y'", "'%f'", "'%s'", "''", "'%Q'"] {
                for k in 0..=2 {
                    calls.extend(times(k).iter().map(|args| call("strftime", &[&[format][..], args].concat())));
                }
            }
            calls.extend(times(2).iter().map(|args| call("timediff", args)));
            let mut wrong = Vec::new();
            for c in calls {
                let Ok(answer) = db.query_row(&format!("select typeof({c})"), [], |r| r.get::<_, String>(0)) else { continue };
                let a = analyze_ddl(&format!("select {c} as v"), &[], &Extras::default()).analysis;
                assert!(a.diagnostics.is_empty(), "{c}: {:?}", a.diagnostics);
                let (ty, nullable) = col(&a, "v");
                let typed = answer == ty || ty == "number" && matches!(answer.as_str(), "integer" | "real");
                if answer == "null" && !nullable || answer != "null" && !typed {
                    wrong.push(format!("{c}: typed {ty}{}, SQLite answers {answer}", if nullable { "?" } else { "" }));
                }
            }
            assert!(wrong.is_empty(), "SQLite {} answers these otherwise: {wrong:#?}", rusqlite::version());
        }

        /// Whether the engine types `u.v` non-null under a WHERE of `test` over a LEFT JOIN that
        /// null-extends `u`; `None` where SQLite refuses the statement.
        fn narrows(test: &str) -> Option<bool> {
            let ddl = vec!["create table t (id integer primary key)".to_string(), "create table u (id integer primary key, v)".to_string()];
            let sql = format!("select u.v as v from t left join u on u.id = t.id where {test}");
            let a = analyze_ddl(&sql, &ddl, &Extras::default()).analysis;
            a.diagnostics.is_empty().then(|| !col(&a, "v").1)
        }

        #[test]
        fn a_where_test_narrows_through_each_argument_a_row_names_and_no_other() {
            for (name, fewest, most, _) in NULL_STRICT {
                for count in *fewest..=*most {
                    let strict = strict_positions(name, count, None);
                    for i in 0..count {
                        // 0.5 elsewhere, since `likelihood` takes a literal real, and refuses a column.
                        let mut args = vec!["0.5"; count];
                        args[i] = "u.v";
                        let test = format!("{} is not null", call(name, &args));
                        match narrows(&test) {
                            Some(narrowed) => assert_eq!(narrowed, strict.contains(&i), "{test}"),
                            None => assert!(*name == "likelihood" && i == 1, "{test} is refused"),
                        }
                    }
                }
            }
            // What another SQLite answers otherwise narrows nothing.
            for (name, fewest, most, _) in ELSEWHERE {
                for count in *fewest..=*most {
                    let strict = strict_positions(name, count, None);
                    for i in (0..count).filter(|i| !strict.contains(i)) {
                        let mut args = vec!["'{}'"; count];
                        args[i] = "u.v";
                        let test = format!("{} is not null", call(name, &args));
                        assert_ne!(narrows(&test), Some(true), "{test}");
                    }
                }
            }
            // Operators, `replace` behind a pattern that is a text literal, and a function inside another's argument.
            for test in [
                "u.v + 1 > 0", "u.v & 1", "1 | u.v", "u.v << 1", "~u.v", "not u.v", "(u.v = 1) = 0", "(u.v < 1) is not null", "-u.v is not null", "+u.v is not null", "cast(u.v as text) is not null",
                "u.v collate nocase is not null", "(u.v between 1 and 2) is not null", "(u.v in (1, 2)) is not null", "abs(sqrt(u.v)) > 0", "date(u.v) = '2020-01-02'", "u.v ->> '$.a' = 1", "json_extract(u.v, '$.a') = 1",
                "'x' like u.v escape '\\'", "'x' like 'x' escape u.v", "nullif(u.v, 1) is not null", "max(u.v, 1) > 0", "iif(u.v, 1)", "replace('x', 'a', u.v) is not null", "1 between u.v and 2", "1 between 0 and u.v",
                "not (u.v like 'a%')", "not (u.v in (1, 2))",
            ] {
                assert_eq!(narrows(test), Some(true), "{test}");
            }
            for test in [
                "(1 between u.v and 0) is not null", "not json_valid(u.v)", "json_extract('{}', '$', u.v) is not null", "json_set(u.v, '$', 1) is not null", "json_remove('{}', u.v) is not null", "jsonb_remove(u.v) is not null", "jsonb(u.v) is not null", "not (1 between u.v and 0)", "not (u.v in (select 1))", "not (u.v is null) is null", "(1 in (u.v, 1)) is not null", "(u.v in (select 1)) is not null", "u.v is not 1", "coalesce(u.v, 1) > 0", "nullif(1, u.v) > 0", "iif(u.v, 1, 2) > 0",
                "json_set('{}', u.v, 1) is not null", "concat_ws(',', u.v) is not null", "printf('%s', u.v) is not null", "replace('x', '', u.v) = 'x'", "((u.v, 1) = (1, 2)) is not null", "(u.v or 1) is not null",
            ] {
                assert_eq!(narrows(test), Some(false), "{test}");
            }
        }

        #[test]
        fn a_call_sqlite_answers_null_for_is_typed_nullable() {
            let db = Connection::open_in_memory().unwrap();
            let ddl = vec!["create table c (n0, n1 integer, n2 real, n3 text, n4 blob)".to_string()];
            let mut wrong = Vec::new();
            for (name, counts) in scalars(&db) {
                for count in counts {
                    for i in 0..count {
                        // A few calls SQLite answers with NULL, with the NULL a nullable column of each type.
                        let (plain, nulls): (Vec<_>, Vec<_>) = null_at(count, i).into_iter().partition(|args| args.iter().filter(|a| **a == "NULL").count() == 1);
                        for args in plain.into_iter().chain(nulls).filter(|args| null(&db, &name, args) == Some(true)).take(5) {
                            for column in ["c.n0", "c.n1", "c.n2", "c.n3", "c.n4"] {
                                let mut args = args.clone();
                                args[i] = column;
                                let sql = format!("select {} as v from c", call(&name, &args));
                                let a = analyze_ddl(&sql, &ddl, &Extras::default()).analysis;
                                if a.diagnostics.is_empty() && !col(&a, "v").1 {
                                    wrong.push(sql);
                                }
                            }
                        }
                    }
                }
            }
            assert!(wrong.is_empty(), "SQLite {} answers NULL for each of these with the column NULL, which the engine types non-null: {wrong:#?}", rusqlite::version());
        }
    }
}
