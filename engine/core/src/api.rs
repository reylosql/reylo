//! The request and response vocabulary every host speaks: the loader's `src/engine.ts` and the
//! oracle.
//!
//! `analyze` is a replay: the host calls it with the answers it has, the engine either returns
//! the analysis or the list of things it still needs — statements to describe, catalog queries
//! to run — and the host calls again with those answered. The engine is pure, so every round
//! starts from the statement text and the answers; nothing is kept between calls.
//!
//! Each artifact serves one database ([`call`] for one [`Database`]): `lex` and `config` are core's
//! and answer for any dialect, `ping` names the database the artifact reads, and an `analyze` for
//! another database's statement is refused by name.

use crate::database::Database;
use crate::dialect::Dialect;
use crate::host::{Holding, Host};
use crate::kept::Readings;
use crate::lex;
use crate::types::{self, Cardinality, DialectVersion, ResultRows, StatementDescriptor, StatementKind, Type};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::any::Any;
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

#[derive(Debug, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase", bound(deserialize = "D: DeserializeOwned"))]
pub enum Request<D> {
    /// Round-trip check: answers with the engine version, its fingerprint and its database.
    Ping,
    /// Placeholders only; no database.
    Lex { sql: String, dialect: Dialect },
    /// The whole analysis, given what the host has answered so far.
    Analyze {
        sql: String,
        dialect: Dialect,
        #[serde(default)]
        answers: Answers<D>,
    },
}

/// What a request asks of its statement: its whole analysis, as every request of a type check, a
/// build or a command does; or the columns of its result alone, for a host that reads the schema
/// through a statement it never runs, as a relation's `SELECT *` or a type's `SELECT NULL::t`. Such
/// a request types the columns as the whole analysis does, and leaves out the reads only the
/// analysis's other facts turn on: the errors the statement may raise, whether it writes nothing,
/// its capabilities, and the keys its row count and result keys are read from. It is answered with
/// [`Columns`], never an analysis. Only a native host's replay asks for it
/// ([`crate::replay::columns_async`], [`crate::replay::columns_concurrent`],
/// [`crate::replay::columns_window`]); a request of the protocol ([`call`]) always asks for the
/// whole analysis.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Asks {
    #[default]
    Analysis,
    Columns,
}

/// What a request for the columns alone ([`Asks::Columns`]) is answered with: the result's columns
/// as the whole analysis types them, the diagnostics that keep the statement from being typed, and
/// what it does beside its rows as its parse reads it ([`Analysis::does`]), which a host that
/// prepares statements on a session it keeps reads to know whether the prepare left anything there.
#[derive(Debug, Clone)]
pub struct Columns {
    pub columns: Vec<Column>,
    pub diagnostics: Vec<Diagnostic>,
    pub does: Option<crate::errors::Does>,
}

impl From<Analysis> for Columns {
    fn from(analysis: Analysis) -> Columns {
        Columns { columns: analysis.columns, diagnostics: analysis.diagnostics, does: analysis.does }
    }
}

/// What a database's `describe` need is answered with ([`Database::Describe`]).
pub trait Describe: DeserializeOwned + Clone + std::fmt::Debug + Send + Sync + 'static {}
impl<T: DeserializeOwned + Clone + std::fmt::Debug + Send + Sync + 'static> Describe for T {}

/// What the host learned for one need, keyed by the need's id. The describe payload is the
/// database's own: Postgres's Parse/Describe, MySQL's prepare metadata, nothing for SQLite.
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum Answer<D> {
    /// `{"describe": …}`. A MySQL host writes `{"mysql": …}`, which reads the same.
    Describe {
        #[serde(alias = "mysql")]
        describe: D,
    },
    Rows { rows: Rows },
    Error { error: DbError },
}

/// The answers of a request, by need id.
pub type Answers<D> = HashMap<String, Answer<D>>;

/// A catalog query's rows, each an array of its values in column order. They never change once
/// answered, so the cache and each statement's answers hold one copy between them, which a reader
/// that takes them with [`Host::rows`] shares too, and what an engine reads from them ([`Reading`])
/// is read once for all of those ([`Host::read`]).
#[derive(Clone, Default, Deserialize)]
#[serde(from = "Vec<Vec<Value>>")]
pub struct Rows(Arc<Answered>);

#[derive(Default)]
struct Answered {
    rows: Vec<Vec<Value>>,
    /// The first reading made of them ([`Rows::reading`]).
    reading: OnceLock<Arc<dyn Any + Send + Sync>>,
}

/// What an engine makes of a catalog query's rows, made once for every holder of the same rows
/// ([`Host::read`]). The type says how it is read, so whichever round or statement reads an answer
/// first, the reading is the same; it reads the rows alone. The rows keep one reading, the first
/// made, for as long as they live, and a cache that keeps them weighs the rows alone
/// ([`crate::replay::AnswerCache`]).
pub trait Reading: Send + Sync + 'static {
    /// The reading of `rows`, or of the database's refusal of the query.
    fn read(rows: Result<&[Vec<Value>], &DbError>) -> Self;
}

impl Rows {
    /// The rows' reading as `T`: the one they keep, made now if none is, else made again for a
    /// reading of another type than the one they keep.
    pub(crate) fn reading<T: Reading>(&self) -> Arc<T> {
        let kept = self.0.reading.get_or_init(|| -> Arc<dyn Any + Send + Sync> { Arc::new(T::read(Ok(&self.0.rows))) });
        Arc::clone(kept).downcast().unwrap_or_else(|_| Arc::new(T::read(Ok(&self.0.rows))))
    }
}

impl From<Vec<Vec<Value>>> for Rows {
    fn from(rows: Vec<Vec<Value>>) -> Rows {
        Rows(Arc::new(Answered { rows, reading: OnceLock::new() }))
    }
}

impl std::ops::Deref for Rows {
    type Target = [Vec<Value>];

    fn deref(&self) -> &[Vec<Value>] {
        &self.0.rows
    }
}

impl std::fmt::Debug for Rows {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.rows.fmt(f)
    }
}

/// The payload of a database that never asks for a describe: SQLite prepares inside the engine.
/// No describe answer reads as one.
#[derive(Debug, Clone, Deserialize)]
pub enum NoDescribe {}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct DbError {
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    /// The 1-based character position the server reported, in the text it was given.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<usize>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Need {
    /// Prepare `sql` and report its parameter types and result columns.
    Describe { id: String, sql: String },
    /// Run `sql` with `params` and hand back the rows as arrays of values.
    Query { id: String, sql: String, params: Vec<Value>, scope: Scope },
}

/// How long an answer stays true: a session answer is about the database as a whole and the
/// host may keep it across statements; a statement one is about this statement's relations.
#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    Session,
    Statement,
}

/// A diagnostic as Reylo's own tools read it: its place in UTF-8 bytes and Reylo's code for it
/// ([`types::Diagnostic`] is the format's, in UTF-16 units and with the database's code).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Diagnostic {
    pub message: String,
    /// Byte offset in the original text.
    pub start: usize,
    pub length: usize,
    pub code: u32,
    /// The database's own code for the error the diagnostic reports (Postgres's SQLSTATE `42703`,
    /// MySQL's `1054`), where the database raised it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_code: Option<String>,
}

/// A statement's parameter: the format's ([`types::Param`]) and what Reylo's run time reads
/// beside it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Param {
    /// The qualified primary key of a direct value, for TypeScript only. Not part of RTD.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<String>,
    pub name: String,
    #[serde(rename = "type")]
    pub ty: Type,
    /// Whether the caller may pass null: the statement tests the parameter for null or
    /// coalesces it, or it is the whole value written to a nullable column.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub nullable: bool,
    /// Whether the caller may leave the parameter out: a typed JSON parameter whose schema has a
    /// `default`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub optional: bool,
    /// The comment the database keeps on the column the parameter is written to (or, on MySQL,
    /// compared with), for the parameter's doc comment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
    /// A typed JSON parameter's JSON Schema as its cast writes it (`:p::jsonb('…')`), which the
    /// run time checks a value against; its type is the schema as the engine reads it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema: Option<Value>,
    /// A `::type` written on MySQL or SQLite as the dialect's own cast, which turns a value it
    /// cannot read into 0, so the run time checks the parameter's value against its type.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cast: Option<String>,
    /// SQL Server's declared length where binding a longer value could change a result's type, or be
    /// refused. UTF-16 code units for Unicode text, a second's digits for a time, bytes otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bind_length: Option<u32>,
    /// What separates the elements of an array parameter's text, where the element type's
    /// `typdelim` is not a comma (`:` for PostGIS's `geometry`, `;` for `box`): the run time
    /// writes the array's text with it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delimiter: Option<String>,
    /// A structured parameter's members as its column list writes them, in the order of its
    /// record's fields ([`crate::structured`]), which the run time checks each value against.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub members: Vec<Member>,
    /// The values the CHECKs list of the column the parameter is compared with, where it is used for
    /// nothing else: what its type is limited to once every use is read ([`crate::uses`]).
    #[serde(skip)]
    pub compared: Option<Vec<crate::literal::Literal>>,
    /// The JSON or text column the parameter is written to whole (`orders.details`), or the table its rows
    /// are inserted into, whose checks its type takes where each of its uses is such a write
    /// ([`crate::uses`]).
    #[serde(skip)]
    pub stored: Option<String>,
}

/// A structured parameter's member as its column list writes it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Member {
    /// The probe column's Postgres type, to compare two uses of the member.
    #[serde(skip)]
    pub pg_type: Option<(u32, i32)>,
    /// The type as the column list writes it (`varchar(32)`, `numeric(12,2)`), for the run time's
    /// messages and the modifiers it checks.
    pub written: String,
    /// A `json('…')` member's JSON Schema as written, which the run time checks a value against.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema: Option<Value>,
}

impl Param {
    /// A parameter of `ty`, with nothing else known of it.
    pub fn new(name: impl Into<String>, ty: Type) -> Param {
        Param { name: name.into(), ty, identity: None, nullable: false, optional: false, comment: None, schema: None, cast: None, bind_length: None, delimiter: None, members: Vec::new(), compared: None, stored: None }
    }

    /// The parameter as the format writes it.
    pub fn descriptor(&self) -> types::Param {
        types::Param { name: self.name.clone(), ty: self.ty.clone(), nullable: self.nullable, optional: self.optional, comment: self.comment.clone() }
    }
}

/// A result column: the format's field of a row ([`types::Field`]) and what Reylo's run time reads beside it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Column {
    /// The base type oid and modifier Postgres describes, for a column list's type check.
    #[serde(skip)]
    pub pg_type: Option<(u32, i32)>,
    /// The qualified primary key of a direct value, for TypeScript only. Not part of RTD.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<String>,
    pub name: String,
    #[serde(rename = "type")]
    pub ty: Type,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub nullable: bool,
    /// The comment the database keeps on the table column the result column reads as it is
    /// (`COMMENT ON COLUMN`, MySQL's `COMMENT '…'`), for the field's doc comment; none for an
    /// expression.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
    /// What separates the elements of an array column's text, where it is not a comma, which the
    /// run time reads the array's text with ([`Param::delimiter`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delimiter: Option<String>,
    /// The column's type as the server names it, on one line (`DateTime64(3, 'UTC')`), where a
    /// result carries its columns' types with its rows, as ClickHouse's does: the run time holds
    /// each result's against it, since a setting of the session that runs the statement can change
    /// a type the analysis read. The format's field leaves it out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub described: Option<String>,
    /// The column's type before a test of the statement left out some of the values it lists
    /// (`status = 'live'`): the one another statement that reads the column gives it, which a type named
    /// after the column takes. Not part of RTD.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub whole: Option<Type>,
}

impl Column {
    /// A column of `ty`, with nothing else known of it.
    pub fn new(name: impl Into<String>, ty: Type, nullable: bool) -> Column {
        Column { name: name.into(), ty, identity: None, nullable, comment: None, delimiter: None, described: None, whole: None, pg_type: None }
    }

    /// The column as the format writes it: a field of the result's record. An enum type is one
    /// type in every statement, by its label, so it has every value here, whichever a test left out.
    pub fn descriptor(&self) -> types::Field {
        let ty = self.whole.as_ref().filter(|whole| whole.label.is_some() && whole.list().is_some()).unwrap_or(&self.ty);
        types::Field { comment: self.comment.clone(), ..types::Field::new(self.name.clone(), ty.clone(), self.nullable) }
    }
}

/// What about a query a query written around it, which filters, sorts and pages its rows, would
/// undo or could not take: an ORDER BY at its outermost level, whose order the query around it need
/// not keep, though the rows a DISTINCT ON keeps by it stay the same; a LIMIT, OFFSET or FETCH there, which would page the rows before the query around it
/// filters them; a locking clause, which would lock every row before the query around it filters
/// and pages them; and a data-modifying WITH, which a database takes only at the top of a statement.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Outer {
    /// It ends with an ORDER BY.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub order: bool,
    /// That ORDER BY says which row of each group a DISTINCT ON or a LIMIT BY keeps.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub picks: bool,
    /// It ends with a LIMIT, an OFFSET or a FETCH.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub limit: bool,
    /// It locks the rows it reads (`FOR UPDATE`, `FOR SHARE`).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub lock: bool,
    /// It writes, in a WITH query that inserts, updates or deletes.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub writes: bool,
    /// Where in the rewritten statement its last token ends, as a byte offset, where comments or
    /// semicolons follow it ([`crate::lex::body_end`]): a query written around the statement takes
    /// it up to there, since a semicolon can't stand inside the parentheses around it and SQLite
    /// reads a block comment left open to the end of the text. Absent where only whitespace follows.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end: Option<usize>,
    /// Where in the rewritten statement the query its leading `with` names tables for starts, as a byte offset, on SQL
    /// Server ([`crate::lex::with_end`]): a query written around the statement goes after its `with`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub with: Option<usize>,
}

/// A statement's analysis, on the wire and in `reylo/.cache/`. Read back, it lacks what no reader of
/// a kept one asks for: the fields never on the wire, and the structured parameters with no lists
/// to write again.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Analysis {
    /// The statement's kind: one of the five, `other` for any other, absent when it did not parse.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<StatementKind>,
    /// The prose written in comments before the statement ([`crate::comment::leading`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
    pub params: Vec<Param>,
    pub columns: Vec<Column>,
    /// How many rows the statement returns.
    pub cardinality: Cardinality,
    /// Why the proof stopped short of `one`, when it did.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cardinality_reason: Option<String>,
    /// The result key: output columns, by name, that identify each row of the result, since no two
    /// rows the statement returns agree on all of them (a NULL counting as equal to another NULL).
    /// Only for a result that can hold more than one row: `None` where the cardinality is `one` or
    /// `at_most_one`, which says as much, and where no key is proven, which is always sound.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key: Option<Vec<String>>,
    /// Every set of output columns no two rows agree on all of, as `key` is, none inside another,
    /// and a table's primary key first where the result holds it. Empty where none is proven.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unique: Vec<Vec<String>>,
    /// The columns of the result its ORDER BY sorts on, as far as its keys are such columns.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub order: Vec<types::SortKey>,
    /// Whether the statement's ORDER BY orders its rows totally: no two rows of any result tie on
    /// every sort key, so the order is the same on every run. Only for a result that can hold more
    /// than one row, as `key` is.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ordered: bool,
    /// For a statement the engine read as a query, what about it a query written around it would
    /// undo or could not take ([`Outer`]); absent for any other statement, and one it could not read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outer: Option<Outer>,
    /// Whether the result is its one column's values, not rows that hold them: the statement's one
    /// column is an expression it gives no name, so the only name it has is one the database makes
    /// up ([`crate::analysis::names`]).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub value: bool,
    pub rewritten: lex::Rewritten,
    /// How the session the statement was read on reads MySQL's strings and double quotes, by its
    /// `sql_mode`, where another mode would read the statement otherwise: its placeholders hold
    /// only for a session that reads it so. Absent where every mode reads it alike, and on every
    /// other database.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sql_mode: Option<lex::MysqlText>,
    pub style: lex::Style,
    pub diagnostics: Vec<Diagnostic>,
    /// Paths inside JSON columns the engine could not type, for a message.
    pub unresolved: Vec<String>,
    /// Each structured parameter in insert position, with the lists of `rewritten` the run time
    /// writes again for a call that leaves keys out ([`crate::structured`]); on the wire only
    /// those that have lists (MySQL's), since a Postgres or SQLite statement copies its defaults.
    #[serde(default, skip_serializing_if = "crate::structured::none_rewritten", serialize_with = "crate::structured::rewritten_only")]
    pub structured: Vec<crate::structured::Info>,
    /// The names each error the statement may raise can carry, where it runs only its database's
    /// own code ([`crate::errors`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub errors: Option<crate::errors::Errors>,
    /// What running the statement may do, an upper bound ([`types::Capabilities`]); absent where
    /// nothing is said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<types::Capabilities>,
    /// Whether a foreign key's action may write a table, as its capabilities say in the engine
    /// ([`types::Capabilities::foreign_key_writes`]), which the format leaves out: for a reader of a
    /// kept analysis that adds its plan's reads to it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub foreign_key_writes: bool,
    /// Whether the engine finds nothing in the statement that could write, so that a caller may run it again after
    /// a lost connection ([`crate::database::Database::read_only`]).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub read_only: bool,
    /// What is worth saying of the statement but fails nothing, for a hover: the type check has no
    /// level below an error.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
    /// The tables the statement reads and writes, as its database's own parse names them
    /// ([`crate::fresh::Tables`]). On the wire only where the analysis read a function's body,
    /// whose tables a parse of the statement as written cannot give: so a server's analysis
    /// carries them to its client.
    #[serde(default, skip_serializing_if = "reads_no_body")]
    pub tables: Option<crate::fresh::Tables>,
    /// What the statement does beside its rows, as the engine read it off the statement's parse
    /// ([`crate::errors::Does`]), for the reads after the analysis: its errors, whether it writes
    /// nothing and its capabilities, which take the most a statement may do where it is absent.
    /// Never on the wire, where the capabilities say it.
    #[serde(skip)]
    pub does: Option<crate::errors::Does>,
    /// By output column, where the statement writes its name ([`crate::reading::places`]), for an
    /// editor; none where the reading finds no name that is the column's.
    #[serde(default, skip_serializing_if = "no_places")]
    pub places: Vec<Option<Place>>,
    /// The columns an upsert's update reads by a table's name, for [`crate::structured`]: MySQL's alone, and never on
    /// the wire.
    #[serde(skip)]
    pub update_reads: Vec<UpdateRead>,
}

/// A column an upsert's update reads by a table's name, `n.role`, where no subquery around it gives that name to a
/// table of its own: so the name is the insert's table's, or its rows'.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateRead {
    pub table: String,
    pub column: String,
    pub start: usize,
    pub end: usize,
}

/// The text of a `.sql` file saved as UTF-8 with a byte order mark, which opens it and is no part of
/// the statement, with the mark read as blank space: three spaces in its three bytes, so that every
/// offset into the text is still one into the file. An analysis and a lex read it so alike.
fn unmarked(sql: &str) -> std::borrow::Cow<'_, str> {
    match sql.strip_prefix('\u{feff}') {
        Some(rest) => format!("   {rest}").into(),
        None => sql.into(),
    }
}

/// Whether the text is only whitespace, comments and semicolons, read as the dialect reads them
/// ([`crate::comment::leading`], to which MySQL's `/*!` and `/*+` are code): a file that holds no
/// statement, which would otherwise be typed as a query of no columns.
fn holds_no_statement(sql: &str, dialect: Dialect) -> bool {
    // A text the lexer refuses, as one whose comment nothing closes, is told why by the lexer.
    if lex::lex(sql, dialect).is_err() {
        return false;
    }
    let rules = crate::lexical::Rules::of(dialect);
    let mut i = 0;
    loop {
        i = rules.skip_spaces(sql.as_bytes(), i + crate::comment::leading(&sql[i..], dialect).end);
        match sql.as_bytes().get(i) {
            Some(b';') => i += 1,
            next => return next.is_none(),
        }
    }
}

impl Analysis {
    /// An error, before the statement runs, where a document it builds holds a value its database
    /// writes no JSON for that a type states ([`crate::schema::refused`]): the first such column's,
    /// beside any other error, since one that leaves the statement typed (a
    /// parameter alone as a sort key) leaves this one true too, and once, where the database's own
    /// engine has not said it already.
    fn refuse_unwritten(&mut self, sql: &str, dialect: Dialect) {
        if self.diagnostics.iter().any(|d| d.code == crate::schema::UNWRITTEN) {
            return;
        }
        if let Some(message) = self.columns.iter().find_map(|c| Some(format!("Column \"{}\": {}", c.name, crate::schema::refused(&c.ty, dialect)?))) {
            self.diagnostics.push(Diagnostic { message, start: 0, length: sql.trim_end().len().max(1), code: crate::schema::UNWRITTEN, server_code: None });
        }
    }
}

/// One round of `D`'s analysis of `sql` over `answers`, and the analysis finished ([`finish`]), on
/// the engine's stack: every walk of an analysis, the check of the documents it builds as much
/// as the passes over the statement's tree, is as deep as the statement nests, so none may run on
/// the stack of whatever thread the host called from (a Windows main thread has 1 MiB). Every host
/// takes a round through here: [`call`]'s requests and [`crate::replay`]'s. The file's text is read
/// as its database reads a statement (a byte order mark as blank space), and refused where it holds
/// none, before the database's own round. A replay hands over what its cache holds as `held`, with
/// how many lookups may take from it, and gets back with the response how many took a held answer
/// first ([`Host::taken`]), for a request that asks what `asks` asks ([`Asks`]). `kept` is what the
/// rounds before it worked out ([`crate::kept`]).
pub(crate) fn round<D: Database>(sql: &str, answers: &Answers<D::Describe>, held: Option<(Holding<'_, D::Describe>, usize)>, asks: Asks, kept: &mut Readings) -> (Response, usize) {
    crate::stack::run(|| kept.during(|| {
        let sql = unmarked(sql);
        let sql = sql.as_ref();
        if holds_no_statement(sql, D::DIALECT) {
            let mut analysis = crate::analysis::bare_of(sql, D::DIALECT, vec![crate::analysis::diag(lex::no_statement(), 0, sql.trim_end().len(), 10)]);
            finish(&mut analysis, sql, D::DIALECT);
            return (Response::Analysis { analysis }, 0);
        }
        let host = Host::holding(answers, held, asks);
        let response = match D::round(sql, &host) {
            Response::Analysis { mut analysis } => {
                finish(&mut analysis, sql, D::DIALECT);
                Response::Analysis { analysis }
            }
            other => other,
        };
        (response, host.taken())
    }))
}

/// What every analysis of `sql` carries beside what its database's engine read: the prose of the
/// comment above the statement, where the statement writes each column's name, why a JSON
/// document the statement builds can't be written, and each such document spelled as the format
/// spells one ([`crate::shape::settled`]).
fn finish(analysis: &mut Analysis, sql: &str, dialect: Dialect) {
    analysis.comment = crate::comment::prose(sql, dialect);
    analysis.refuse_unwritten(sql, dialect);
    for column in &mut analysis.columns {
        column.ty = crate::shape::settled(std::mem::replace(&mut column.ty, Type::unknown()));
    }
    if let Some(outer) = analysis.outer.as_mut() {
        outer.end = crate::lex::body_end(&analysis.rewritten.sql, dialect, analysis.sql_mode);
        outer.with = if dialect == Dialect::Sqlserver { crate::lex::with_end(&analysis.rewritten.sql, dialect) } else { None };
    }
    #[cfg(feature = "reading")]
    {
        let names: Vec<&str> = analysis.columns.iter().map(|c| c.name.as_str()).collect();
        analysis.places = crate::reading::places(sql, dialect, &names, analysis.sql_mode.as_ref());
    }
}

fn no_places(places: &[Option<Place>]) -> bool {
    places.iter().all(Option::is_none)
}

/// Where the statement writes an output column's name, as UTF-8 byte offsets of it: its alias, or
/// the column it reads as it is (`u.email`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Place {
    pub at: (usize, usize),
}

fn reads_no_body(tables: &Option<crate::fresh::Tables>) -> bool {
    tables.as_ref().is_none_or(|t| t.functions.is_empty())
}

impl Analysis {
    /// The statement as the format describes it ([`StatementDescriptor`]): `sql` is the statement
    /// as it was written, which the diagnostics' offsets index, and `dialect` the database and
    /// version the analysis read.
    pub fn descriptor(&self, sql: &str, dialect: DialectVersion) -> StatementDescriptor {
        StatementDescriptor {
            schema: types::SCHEMA.to_string(),
            dialect,
            sql: self.rewritten.sql.clone(),
            // A name the binding order holds twice is a `?` at each use of a parameter.
            binds: self.rewritten.order.iter().enumerate().any(|(k, n)| self.rewritten.order[..k].contains(n)).then(|| self.rewritten.order.clone()),
            kind: self.kind,
            comment: self.comment.clone(),
            params: self.params.iter().map(Param::descriptor).collect(),
            result: ResultRows::new(self.cardinality, self.columns.iter().map(Column::descriptor).collect(), self.unique.clone(), self.order.clone()),
            types: Default::default(),
            capabilities: self.capabilities.clone(),
            diagnostics: self.diagnostics.iter().map(|d| {
                let start = utf16_offset(sql, d.start);
                types::Diagnostic { message: d.message.clone(), start, end: utf16_offset(sql, d.start + d.length).max(start), code: d.server_code.clone() }
            }).collect(),
        }
    }
}

/// The UTF-16 offset of the UTF-8 byte offset `byte` of `text`, as the format counts: a byte
/// inside a character counts from the character's start, and one past the end at the end.
pub fn utf16_offset(text: &str, byte: usize) -> usize {
    let mut at = byte.min(text.len());
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    text[..at].encode_utf16().count()
}

#[derive(Debug, Serialize)]
#[serde(tag = "status", rename_all = "camelCase")]
pub enum Response {
    Ok {
        version: String,
        fingerprint: String,
        /// The database whose statements this artifact reads.
        #[serde(skip_serializing_if = "Option::is_none")]
        database: Option<Dialect>,
    },
    Lexed { lexed: lex::Lexed },
    Config { config: crate::config::Project },
    ConfigError { error: crate::config::ConfigError },
    /// The `.env` files the project file names, `None` where it names none.
    EnvFiles { env: Option<Vec<String>> },
    /// A SQL Server connection, in either spelling ([`crate::url::sqlserver`]): the name the cache
    /// keeps its analyses under, and how a message shows it.
    Connection { name: String, shown: String },
    Need { needs: Vec<Need> },
    Analysis { analysis: Analysis },
    Error { message: String },
}

/// What a request says before its answers are read: what a host that links several databases
/// dispatches on, and what lets [`call`] refuse another database's statement by name.
#[derive(Debug, Deserialize)]
struct Head {
    #[serde(default)]
    op: String,
    #[serde(default)]
    dialect: Option<Dialect>,
}

/// The dialect a request names, if it names one it can be read for.
pub fn dialect_of(request: &str) -> Option<Dialect> {
    serde_json::from_str::<Head>(request).ok()?.dialect
}

/// One request in, one response out, both JSON text, for the database `D`: the only entry point
/// of a database's artifact.
pub fn call<D: Database>(request: &str) -> String {
    crate::stack::run(|| call_here::<D>(request))
}

thread_local! {
    /// The statement [`call`] was last asked a round of on this thread, with what its rounds read of
    /// its texts alone: a host that replays over requests sends the statement again in each, and its
    /// answers may be others.
    static LAST: std::cell::RefCell<(String, Readings)> = Default::default();
}

fn call_here<D: Database>(request: &str) -> String {
    let head = serde_json::from_str::<Head>(request).ok();
    let response = match head {
        Some(Head { op, .. }) if op == "config" || op == "envFiles" || op == "connection" => return project_file(request),
        Some(Head { op, dialect: Some(other) }) if op == "analyze" && other != D::DIALECT => {
            Response::Error { message: format!("this engine reads {} statements, not {} ones", D::DIALECT.name(), other.name()) }
        }
        _ => match serde_json::from_str::<Request<D::Describe>>(request) {
            Ok(Request::Ping) => Response::Ok { version: env!("CARGO_PKG_VERSION").to_string(), fingerprint: D::FINGERPRINT.to_string(), database: Some(D::DIALECT) },
            Ok(Request::Lex { sql, dialect }) => match lex::lex(&unmarked(&sql), dialect) {
                Ok(lexed) => Response::Lexed { lexed },
                Err(e) => Response::Error { message: e.message },
            },
            Ok(Request::Analyze { sql, answers, .. }) => LAST.with(|last| {
                let (text, kept) = last.take();
                let mut kept = if text == sql { kept } else { Readings::default() };
                let (response, _) = round::<D>(&sql, &answers, None, Asks::Analysis, &mut kept);
                // The last round's go with it.
                if matches!(response, Response::Need { .. }) {
                    last.replace((sql, kept.of_texts()));
                }
                response
            }),
            Err(e) => Response::Error { message: format!("bad request: {e}") },
        },
    };
    serde_json::to_string(&response).expect("response serializes")
}

/// A request about the project file, which every artifact answers alike ([`project_file`]): the
/// variables are the host's to read, the process environment and the env files the file names.
#[derive(Debug, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase")]
enum ProjectFile {
    /// The file read with those variables ([`crate::config::read`]).
    Config {
        text: String,
        #[serde(default)]
        environment: HashMap<String, String>,
        #[serde(default)]
        files: HashMap<String, String>,
    },
    /// The env files it names, which its `env` key reads from the environment alone
    /// ([`crate::config::env_files`]).
    EnvFiles {
        text: String,
        #[serde(default)]
        environment: HashMap<String, String>,
    },
    /// A SQL Server connection its `DATABASE_URL` or `direct_url` holds, in either spelling.
    Connection { url: String },
}

/// One request about the project file in, one response out, both JSON text: what [`call`] answers
/// `config`, `envFiles` and `connection` with, and what the migrations' WebAssembly host answers them with.
pub fn project_file(request: &str) -> String {
    let response = match serde_json::from_str::<ProjectFile>(request) {
        Ok(ProjectFile::Config { text, environment, files }) => match crate::config::read(&text, crate::config::Variables { environment: Some(&environment), files: Some(&files) }) {
            Ok(config) => Response::Config { config },
            Err(error) => Response::ConfigError { error },
        },
        Ok(ProjectFile::EnvFiles { text, environment }) => match crate::config::env_files(&text, &environment) {
            Ok(env) => Response::EnvFiles { env },
            Err(error) => Response::ConfigError { error },
        },
        Ok(ProjectFile::Connection { url }) => match crate::url::sqlserver::Connection::parse(&url) {
            Ok(connection) => Response::Connection { name: connection.name(), shown: connection.shown() },
            Err(message) => Response::Error { message },
        },
        Err(e) => Response::Error { message: format!("bad request: {e}") },
    };
    serde_json::to_string(&response).expect("response serializes")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_query_around_a_statement_is_told_reads_back() {
        for outer in [Outer::default(), Outer { order: true, picks: true, ..Outer::default() }, Outer { limit: true, lock: true, writes: true, end: Some(9), with: Some(4), ..Outer::default() }] {
            let json = serde_json::to_string(&outer).unwrap();
            assert_eq!(serde_json::from_str::<Outer>(&json).unwrap(), outer, "{json}");
        }
    }

    #[test]
    fn answers_the_project_file_with_the_hosts_variables() {
        let ask = |request: Value| serde_json::from_str::<Value>(&project_file(&request.to_string())).unwrap();
        let text = "env: [.env.${STAGE}]\nmigrate:\n  strict_checks: ${STRICT}\n";
        assert_eq!(ask(serde_json::json!({ "op": "envFiles", "text": text, "environment": { "STAGE": "test" } })), serde_json::json!({ "status": "envFiles", "env": [".env.test"] }));
        let read = ask(serde_json::json!({ "op": "config", "text": text, "environment": { "STAGE": "test" }, "files": { "STRICT": "false" } }));
        assert_eq!(read, serde_json::json!({ "status": "config", "config": { "env": [".env.test"], "migrate": { "strict_checks": false } } }));
        let refused = ask(serde_json::json!({ "op": "config", "text": text, "environment": { "STAGE": "test" } }));
        assert_eq!((refused["status"].as_str(), &refused["error"]["unset"]), (Some("configError"), &serde_json::json!({ "key": "migrate.strict_checks", "names": ["STRICT"] })));
    }

    #[test]
    fn a_byte_order_mark_is_blank_space_in_its_own_bytes() {
        assert_eq!(unmarked("\u{feff}select 1"), "   select 1");
        assert_eq!(unmarked("\u{feff}select 1").len(), "\u{feff}select 1".len());
        // Only the mark that opens the file is the encoding's; one further in is the statement's.
        assert_eq!(unmarked("select '\u{feff}'"), "select '\u{feff}'");
    }

    #[test]
    fn a_text_of_whitespace_comments_and_semicolons_holds_no_statement() {
        for dialect in [Dialect::Postgres, Dialect::Mysql, Dialect::Sqlite, Dialect::Clickhouse, Dialect::Sqlserver] {
            for none in ["", "  \n\t", "-- later\n", "/* later */", "; ;\n;", "-- a\n;\n/* b */ ;\n", "/* ; */ ; -- ;\n"] {
                assert!(holds_no_statement(none, dialect), "{dialect:?} {none:?}");
            }
            for one in ["select 1", "-- every user\nselect 1;\n", "; select 1", "select ';'"] {
                assert!(!holds_no_statement(one, dialect), "{dialect:?} {one:?}");
            }
        }
        // Each dialect's own comments: MySQL's `#`, and its `--` only before a space.
        assert!(holds_no_statement("# later\n", Dialect::Mysql));
        assert!(!holds_no_statement("--later\n", Dialect::Mysql));
        // MySQL runs the text of a `/*!` comment, which is a statement its analysis refuses by name.
        assert!(!holds_no_statement("/*! select 1 */", Dialect::Mysql));
        // Postgres ends a `--` comment at a carriage return, so what follows it is the statement.
        assert!(!holds_no_statement("-- note\rselect 1", Dialect::Postgres));
        // A comment nothing closes is the lexer's to refuse, where it refuses one: Postgres nests
        // them, so `db/*` opens a second; SQLite reads one to the end of the text.
        assert!(!holds_no_statement("/* every file under db/* */\nselect 1", Dialect::Postgres));
        assert!(holds_no_statement("/* later", Dialect::Sqlite));
    }
}
