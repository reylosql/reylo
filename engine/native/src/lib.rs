//! Reylo's analysis engine for a Rust host, and the engine as a native program.
//!
//! The engine types a SQL statement from the database itself: its parameters, its columns and
//! their nullability, the shapes of the JSON it builds, and how many rows it returns. Its core never
//! opens a connection. It replays an analysis, naming the statements it needs described and the
//! catalog queries it needs run, and a host answers them ([`replay`]).
//!
//! Each database is behind a feature (`postgres`, `sqlite`, `mysql`, `clickhouse`, `sqlserver`),
//! which brings its engine, the answers to its needs over its client (tokio-postgres, rusqlite,
//! mysql_async, ureq for ClickHouse's HTTP interface, or tiberius) with an `analyze` that runs a
//! statement's whole replay on it ([`clients`]), and its program. A host that answers the
//! engine its own way implements [`Answerer`] or [`AsyncAnswerer`] and calls [`replay::run`] or
//! [`replay::run_async`] (or, for a client that takes several requests at once,
//! [`ConcurrentAnswerer`] and [`replay::run_concurrent`]) with its database's engine, from [`engines`]
//! (`replay::run_async::<reylo_engine::engines::postgres::Postgres, _>`): the module of a database's
//! name at the crate's root, `reylo_engine::postgres`, is its program.
//!
//! ```ignore
//! let (client, connection) = tokio_postgres::connect(url, tokio_postgres::NoTls).await?;
//! tokio::spawn(connection);
//! let mut cache = reylo_engine::AnswerCache::default();
//! let analysis = reylo_engine::clients::tokio_postgres::analyze(&client, "select id, name from users where id = :id", &mut cache).await?;
//! assert_eq!(analysis.cardinality, "maybeOne");
//! ```
//!
//! The program reads one JSON request per line on standard input and writes
//! one JSON answer per line on standard output, carrying the request's `id` back. The core answers
//! the requests that need no database (`ping`, `lex`, `config`, and `analyze` with the host's own
//! answers). A database's program also opens connections of its own (`open`, answered with the
//! connection's number and the server's version, as `reylo analyze` reports it), analyzes a statement
//! to its end over one (`run`), runs a query on one (`query`), reads its schema's fingerprint on one
//! (`schema`, [`Schema`]), describes a statement on one (`describe`, on Postgres), forgets the
//! answers it keeps for one when the schema changes (`forget`), and closes it (`close`). Its `ping`
//! answers with the engine's fingerprint and, as `cache`, the one that names the analyses it gives
//! in `reylo/.cache/` ([`Program::fingerprint`]). Each database's WebAssembly component (engine/wasip2) is this
//! program behind two exports, and each binary in `src/bin/` is it as a native executable.
//!
//! `<program> call` answers the one request on standard input and exits, for a host that must have
//! an answer before it can go on, as one reading the project file must.

pub use reylo_engine_core::api::{Analysis, Column, Columns, DbError, Diagnostic, Param};
pub use reylo_engine_core::database::Database;
pub use reylo_engine_core::dialect::Dialect;
pub use reylo_engine_core::replay::{self, AnswerCache, Answerer, AsyncAnswerer, ConcurrentAnswerer, ReplayError};
pub use reylo_engine_core::types::{Field, Type};

/// Each database's engine; its program is the module of its name at the crate's root.
pub mod engines {
    /// The Postgres engine: Postgres's parse tree over the server's describe and catalog.
    #[cfg(feature = "postgres")]
    pub use reylo_engine_postgres as postgres;
    /// The SQLite engine: SQLite's own resolved tree, from the copy of SQLite inside it.
    #[cfg(feature = "sqlite")]
    pub use reylo_engine_sqlite as sqlite;
    /// The MySQL engine: the server's prepare metadata, read with a parse of the statement.
    #[cfg(feature = "mysql")]
    pub use reylo_engine_mysql as mysql;
    /// The SQL Server engine: the server's own describe, read with a parse of the statement.
    #[cfg(feature = "sqlserver")]
    pub use reylo_engine_sqlserver as sqlserver;
    /// The ClickHouse engine: the server's own describe of a statement, and its query tree.
    #[cfg(feature = "clickhouse")]
    pub use reylo_engine_clickhouse as clickhouse;
}

#[cfg(any(feature = "postgres", feature = "sqlite", feature = "mysql", feature = "clickhouse", feature = "sqlserver"))]
pub mod clients;

pub mod cache;

pub mod server_errors;

pub mod scans;
#[cfg(feature = "postgres")]
pub mod reads;

/// Structured schema descriptor (`SchemaDescriptor`) read from a live database session, with RTD
/// types on columns, constraints, triggers, policies, named types, and routines.
pub mod schema;

/// Why a client could not answer the engine at all: a lost connection, a catalog query the
/// database refused, a describe the server failed for a reason of its own rather than the
/// statement's ([`server_errors`]). A describe refused for the statement's reason is not one: the
/// engine reads it as an answer. Every reader decides by its `kind` and `code`, never by its
/// `message`, which is for the person reading it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostError {
    pub kind: HostErrorKind,
    pub message: String,
    /// The server's own code for the error, where it sent one: Postgres's SQLSTATE, MySQL's or
    /// ClickHouse's error number.
    pub code: Option<String>,
}

/// What a [`HostError`] says of the connection and of the next try.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostErrorKind {
    /// What was asked never reached the server, or its answer never came back.
    Lost,
    /// The server ended the session: a FATAL or PANIC error, or one of Postgres's connection
    /// exceptions (class 08), as a restart or an administrator's `pg_terminate_backend` ends it.
    Ended,
    /// Another session's lock on a table the statement names, waited for until the session's
    /// limit (Postgres's and SQL Server's `lock_timeout`, MySQL's `lock_wait_timeout`, ClickHouse's
    /// `lock_acquire_timeout`), or for a second by a plan read for its note; on SQLite, a lock on the
    /// file past the connection's busy timeout, or the write-ahead log's locks moving under every try
    /// (`clients::rusqlite`). The connection may still
    /// have describes queued behind the same lock.
    Locked,
    /// The server failed what it was asked for a reason of its own, as a cancel, a deadlock, its
    /// memory or a replica not serving: the next try may not fail.
    Transient,
    /// The session is shared between clients, as a transaction pooler shares it, so the statements
    /// the client prepares do not stay on it.
    Shared,
    /// A catalog query failed, or the session's role may not read part of the catalog.
    Catalog,
    /// The host could not do what the engine asked of it, as a describe asked of an engine that
    /// prepares statements itself, or a catalog query's value it cannot bind.
    Host,
    /// What was asked went unanswered past its deadline, and its answer may still come: the
    /// connection serves nothing more, and another is opened for what follows.
    Unanswered,
}

impl HostErrorKind {
    /// Whether the connection ended before the server's answer came.
    pub fn gone(self) -> bool {
        matches!(self, HostErrorKind::Lost | HostErrorKind::Ended)
    }
}

impl HostError {
    pub fn new(kind: HostErrorKind, message: impl Into<String>) -> HostError {
        HostError { kind, message: message.into(), code: None }
    }

    /// The error with the server's code for it.
    pub fn code(mut self, code: impl Into<String>) -> HostError {
        self.code = Some(code.into());
        self
    }
}

impl std::fmt::Display for HostError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for HostError {}

use serde_json::{json, Value};
use std::future::Future;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};

/// The hash of the sources that connect to Postgres, MySQL and SQL Server and read their answers (`build.rs`),
/// which the migrations' cache keys its replays by.
#[doc(hidden)]
pub const SOURCE_HASH: &str = env!("REYLO_ENGINE_HASH");

/// The hash of every source of this crate (`build.rs`). Every host's analysis goes through it (the
/// answers to the engine's needs, and what a program adds, as Postgres's DateStyle error), so it is
/// part of the name of each analysis in `reylo/.cache/` ([`Program::fingerprint`]).
const OWN_HASH: u64 = reylo_engine_core::fingerprint::parse_hex(env!("REYLO_ENGINE_NATIVE_HASH"));

/// What names a database's analyses in `reylo/.cache/`, beside the statement and the schema: its
/// engine's fingerprint, this crate's sources, the syntax trees' that place each column's name, and
/// `more` (on SQLite, the functions of the SQLite the host reads the file with), as 16 hex digits.
#[cfg_attr(not(any(feature = "postgres", feature = "sqlite", feature = "mysql", feature = "clickhouse", feature = "sqlserver")), allow(dead_code))]
fn cache_fingerprint(engine: &str, more: &[u64]) -> String {
    let mut parts = vec![reylo_engine_core::fingerprint::parse_hex(engine), OWN_HASH, reylo_engine_core::fingerprint::READING_HASH];
    parts.extend_from_slice(more);
    String::from_utf8_lossy(&reylo_engine_core::fingerprint::combine(&parts)).into_owned()
}

/// A database's schema as `reylo/.cache/` keeps analyses by it: its fingerprint, the answer of its
/// engine's fingerprint query (each engine's `schema_fingerprint`), which changes when anything an
/// analysis reads changes and is the same for two databases built by the same migrations; and,
/// where the database keeps one, a stamp that moves with every change to its schema and never moves
/// back (SQLite's `schema_version`), so that a schema changed and changed back while a statement was
/// analyzed is told from one that never changed. Every host reads it here, so that each reads the
/// entries the others write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Schema {
    pub fingerprint: String,
    pub stamp: Option<i64>,
}

impl Schema {
    /// The schema of a fingerprint query's rows, as 16 hex digits of FNV-1a over their JSON.
    #[cfg_attr(not(any(feature = "postgres", feature = "sqlite", feature = "mysql", feature = "clickhouse", feature = "sqlserver")), allow(dead_code))]
    fn of(rows: &[Vec<Value>], stamp: Option<i64>) -> Schema {
        Schema { fingerprint: format!("{:016x}", fnv(serde_json::to_string(rows).unwrap_or_default().as_bytes())), stamp }
    }

    /// A program's answer to `schema`.
    #[cfg_attr(not(any(feature = "postgres", feature = "sqlite", feature = "mysql", feature = "clickhouse", feature = "sqlserver")), allow(dead_code))]
    fn answer(&self) -> Value {
        json!({ "status": "schema", "fingerprint": self.fingerprint, "stamp": self.stamp })
    }
}

/// FNV-1a, 64-bit.
#[cfg_attr(not(any(feature = "postgres", feature = "sqlite", feature = "mysql", feature = "clickhouse", feature = "sqlserver")), allow(dead_code))]
fn fnv(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf29ce484222325, |hash, b| (hash ^ u64::from(*b)).wrapping_mul(0x100000001b3))
}

/// The answers a program keeps for a connection it opens for its host (`open`), which serves
/// statements for as long as the host runs, as an editor's type check does: until the host says the
/// schema changed (`forget`), within the cache's bounds ([`AnswerCache::new`]). A command line's
/// session, which lives for one run or forgets before each statement, as the language server's does,
/// keeps every answer ([`AnswerCache::until_cleared`]).
#[cfg_attr(not(any(feature = "postgres", feature = "sqlite", feature = "mysql", feature = "clickhouse", feature = "sqlserver")), allow(dead_code))]
fn lasting<D>() -> AnswerCache<D> {
    AnswerCache::new(std::time::Duration::MAX, std::time::Duration::MAX)
}

/// A program's answer for a round that failed with `e` over a connection, `gone` where the
/// connection is: a lock given up on, which [`Failure::Locked`] reads, a connection lost, by its
/// message's first line (a catalog query's text is under it), and anything else as an error. Every
/// round a program runs against its server (a statement's analysis, its plan, the schema's
/// fingerprint, a host's own describe or query) answers a failure here, so a lock waited for reaches
/// the host as one, wherever it was met.
#[cfg_attr(not(any(feature = "postgres", feature = "mysql", feature = "clickhouse", feature = "sqlserver")), allow(dead_code))]
fn failed(e: &ReplayError<HostError>, gone: bool) -> Value {
    match e {
        ReplayError::Host(e) if e.kind == HostErrorKind::Locked => json!({ "status": "locked", "message": e.message, "code": e.code }),
        ReplayError::Host(e) if gone || e.kind.gone() => json!({ "status": "unreachable", "message": e.message.lines().next().unwrap_or_default() }),
        ReplayError::Host(e) => json!({ "status": "error", "message": e.message, "code": e.code }),
        e => json!({ "status": "error", "message": e.to_string() }),
    }
}

/// A request a program answers over one of its connections, by the name the host gives it in `op`:
/// open a connection, analyze a statement over it (its plan's note included, unless the request
/// asks for none: [`plans`]), describe a statement
/// (Postgres), run a host's own query, read the schema's fingerprint, forget what was learned of the
/// schema, close it. Every program matches on all of them, so that one added here is one each
/// program answers or leaves to the core, and one the walk of every request under another session's
/// lock sends (`lock_waits`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    Open,
    Run,
    Describe,
    Query,
    Schema,
    Forget,
    Close,
}

impl Op {
    pub const ALL: [Op; 7] = [Op::Open, Op::Run, Op::Describe, Op::Query, Op::Schema, Op::Forget, Op::Close];

    /// The request's `op`, where it is one a program answers over a connection; any other is the core's.
    pub fn of(request: &Value) -> Option<Op> {
        let name = request["op"].as_str()?;
        Op::ALL.into_iter().find(|op| op.name() == name)
    }

    pub fn name(self) -> &'static str {
        match self {
            Op::Open => "open",
            Op::Run => "run",
            Op::Describe => "describe",
            Op::Query => "query",
            Op::Schema => "schema",
            Op::Forget => "forget",
            Op::Close => "close",
        }
    }
}

/// Whether a `run` request has its statement planned for the tables it reads every row of, which
/// the analysis then carries as notes for the type check's hover ([`scans::note`]): every one but
/// one that says `"scans": false`, as a statement's descriptor asks (src/analyze-api.ts), which
/// holds no notes and so has no use for the plan's round trips.
pub fn plans(request: &Value) -> bool {
    request["scans"].as_bool() != Some(false)
}

/// The project file, `.reylo.yaml`, and the database it names, as every frontend reads them.
pub mod project;
#[cfg(windows)]
pub mod shell;
#[cfg(feature = "clickhouse")]
pub mod clickhouse;
#[cfg(feature = "mysql")]
pub mod mysql;
#[cfg(feature = "postgres")]
pub mod postgres;
#[cfg(test)]
mod lock_waits;
/// Amazon Aurora DSQL's IAM login token, which a connection to its endpoint signs for itself.
#[cfg(all(feature = "postgres", not(target_family = "wasm")))]
pub mod dsql;
#[cfg(feature = "sqlite")]
pub mod sqlite;
#[cfg(feature = "sqlserver")]
pub mod entra;
#[cfg(feature = "sqlserver")]
pub mod sqlserver;
#[cfg(feature = "sqlserver")]
pub mod sqlserver_net;
#[cfg(any(feature = "postgres", feature = "mysql"))]
mod tls;

/// Why a connection could not be opened or kept, by kind, as a command line tells its user: the
/// `status` of a program's failure answer, with its message (for `NotMysql`, the server it found).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    /// The server gave no answer, or went away.
    Unreachable(String),
    /// The server refused the login.
    Refused(String),
    /// A MySQL URL reached a server that is not MySQL: MariaDB, named as its `version()` names it.
    NotMysql(String),
    /// The analysis waited for another session's lock on a table the statement names until the
    /// session's limit, which says nothing of the statement: the next analysis asks again. A SQLite
    /// catalog read that met a lock on the file is read again (`sqlite::Session::catalog`).
    Locked(String),
    /// Anything else: a URL that cannot be read, TLS settings, an error from the server.
    Error(String),
}

impl Failure {
    /// Whether the database gave no answer, so that a command can't tell what it would have said, and
    /// exits with 2: it couldn't be reached, it refused the login, or it isn't the database the URL
    /// names. That is what a failure over an open connection says; one met while opening a connection
    /// is no answer whatever its kind, as where the server has no database of that name.
    pub fn unreachable(&self) -> bool {
        matches!(self, Failure::Unreachable(_) | Failure::Refused(_) | Failure::NotMysql(_))
    }

    /// The failure a program's answer reports.
    #[cfg_attr(not(any(feature = "postgres", feature = "mysql", feature = "clickhouse", feature = "sqlserver")), allow(dead_code))]
    fn of(answer: &Value) -> Failure {
        let message = answer["message"].as_str().unwrap_or_default().to_string();
        match answer["status"].as_str() {
            Some("unreachable") => Failure::Unreachable(message),
            Some("refused") => Failure::Refused(message),
            Some("notMysql") => Failure::NotMysql(answer["server"].as_str().unwrap_or_default().to_string()),
            Some("locked") => Failure::Locked(message),
            _ => Failure::Error(message),
        }
    }
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Failure::Unreachable(m) => write!(f, "cannot reach the database: {m}"),
            Failure::Refused(m) => write!(f, "the database refused the login: {m}"),
            Failure::NotMysql(server) => write!(f, "the URL names a MySQL database, and the server is {server}, which Reylo does not read"),
            Failure::Locked(m) | Failure::Error(m) => f.write_str(m),
        }
    }
}

/// One database's program: the core's own requests, and those that need a connection.
pub trait Program {
    /// The core's answer to a request that needs no database, as the WebAssembly engine gives it.
    fn call(&self, request: &str) -> String;
    /// The answer to a request the core does not know: `None` where this program does not know it either.
    fn serve(&mut self, request: &Value) -> impl Future<Output = Option<Value>>;
    /// What names the program's analyses in `reylo/.cache/` beside the statement and the schema:
    /// the engine's sources, this crate's, and anything else of the host's that an analysis reads.
    /// A `ping` answers with it as `cache`.
    fn fingerprint(&self) -> String;
    /// The answers to `run` requests of one connection that the host sent together
    /// ([`crate::serve`]), one for each, in their order, where the program answers them in fewer
    /// round trips together than in turn, as Postgres's does, or with fewer opens of a file, as
    /// SQLite's does; `None` where it does not, and each is served in turn. A program that wraps
    /// another passes them on to it.
    fn serve_runs(&mut self, requests: &[Value]) -> impl Future<Output = Option<Vec<Value>>>;
}

pub fn main<P: Program>(program: P) {
    serve(program, std::env::args().nth(1).as_deref() == Some("call"));
}

/// Serves requests line by line, or with `call`, answers the one request on standard input.
pub fn serve<P: Program>(mut program: P, call: bool) {
    if call {
        let mut request = String::new();
        let _ = std::io::Read::read_to_string(&mut std::io::stdin(), &mut request);
        println!("{}", core_answer(&program, &serde_json::from_str(&request).unwrap_or(Value::Null), &request));
        return;
    }
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("a runtime");
    runtime.block_on(answer_lines(&mut program, tokio::io::stdin(), tokio::io::stdout()));
}

/// How many `run` requests of one connection are answered together at most ([`answer_lines`]), how
/// many inputs `reylo analyze` and `reylo lint` analyze together, and how many of its statements the
/// Postgres schema reader asks together ([`crate::schema::read_postgres`]): enough that a round's needs
/// fill a round trip to a distant server, few enough that the first answer waits on little. A SQLite
/// file's schema, parsed when it is opened, is so parsed once for many statements, and the file is
/// held by one connection for no more: `reylo generate:typescript` reads it through one for as many
/// statements in a row (`sqlite::Lease`).
#[doc(hidden)]
pub const WINDOW: usize = 8;

/// How much of its input the program reads at once, and so how far past a request it sees the
/// requests sent with it: a window of statements ([`WINDOW`]) a few kibibytes long each.
/// It is more than std's own buffer of standard input holds (8 KiB, 12 KiB on Windows), so that
/// each read passes that buffer by, and every line read is in this one, where the window looks.
const READ_AHEAD: usize = 64 << 10;

/// Answers each line of `input` with one line on `output`, in their order. A `run` is answered
/// together with the `run`s after it that the host sent with it, where the program answers them so
/// ([`Program::serve_runs`]): those of the same connection, planned alike ([`together`]), whose
/// lines are already read in full, up to [`WINDOW`] of them. Nothing waits for a line still
/// on its way, so a request sent alone is answered as soon as it arrives, and an answer the program
/// gives on its own is written as soon as it is given.
async fn answer_lines<P: Program>(program: &mut P, input: impl AsyncRead + Unpin, mut output: impl AsyncWrite + Unpin) {
    let mut input = BufReader::with_capacity(READ_AHEAD, input);
    // A request read ahead that does not go with the ones before it, answered next.
    let mut held = None;
    loop {
        let (line, request) = match held.take() {
            Some(kept) => kept,
            None => match next_line(&mut input).await {
                Some(line) => {
                    let request = read(&line);
                    (line, request)
                }
                None => break,
            },
        };
        let run = Op::of(&request) == Some(Op::Run);
        let (mut texts, mut requests) = (vec![line], vec![request]);
        while run && requests.len() < WINDOW {
            let Some(line) = buffered_line(&mut input) else { break };
            let request = read(&line);
            if !together(&requests[0], &request) {
                held = Some((line, request));
                break;
            }
            texts.push(line);
            requests.push(request);
        }
        // All at once where the program answers them together, else each as soon as it is answered.
        let answered = if requests.len() > 1 { program.serve_runs(&requests).await } else { None };
        let written = match answered {
            Some(answers) => {
                assert_eq!(answers.len(), requests.len(), "one answer for each request");
                write(&mut output, answers.into_iter().zip(&requests).map(|(answer, request)| identified(answer, request))).await
            }
            None => {
                let mut written = true;
                for (line, request) in texts.iter().zip(&requests) {
                    written = write(&mut output, [respond(program, line, request).await]).await;
                    if !written {
                        break;
                    }
                }
                written
            }
        };
        if !written {
            break;
        }
    }
}

/// Writes each answer as a line, and says whether the host is still there to read them.
async fn write(output: &mut (impl AsyncWrite + Unpin), answers: impl IntoIterator<Item = String>) -> bool {
    let mut text = String::new();
    for answer in answers {
        text.push_str(&answer);
        text.push('\n');
    }
    output.write_all(text.as_bytes()).await.is_ok() && output.flush().await.is_ok()
}

/// The next line of `input`, waited for: none at the input's end, at an error reading it, or at a
/// line that is not UTF-8, which ends it.
async fn next_line<R: AsyncRead + Unpin>(input: &mut BufReader<R>) -> Option<String> {
    let mut bytes = Vec::new();
    if input.read_until(b'\n', &mut bytes).await.ok()? == 0 {
        return None;
    }
    line(bytes)
}

/// The next line already read in full, taken from `input`'s buffer without reading more: none at
/// a line not all read yet, or one that is not UTF-8, which [`next_line`] reads as it comes.
fn buffered_line<R: AsyncRead + Unpin>(input: &mut BufReader<R>) -> Option<String> {
    let end = input.buffer().iter().position(|&b| b == b'\n')?;
    let line = line(input.buffer()[..=end].to_vec())?;
    input.consume(end + 1);
    Some(line)
}

/// A line's text without its `\n`, or its `\r\n`: none where it is not UTF-8.
fn line(mut bytes: Vec<u8>) -> Option<String> {
    if bytes.last() == Some(&b'\n') {
        bytes.pop();
        if bytes.last() == Some(&b'\r') {
            bytes.pop();
        }
    }
    String::from_utf8(bytes).ok()
}

/// Whether `request` is answered together with `first`, a `run`: a `run` of the same connection,
/// planned alike ([`plans`]).
fn together(first: &Value, request: &Value) -> bool {
    Op::of(request) == Some(Op::Run) && request["conn"] == first["conn"] && plans(request) == plans(first)
}

/// The answer to one request line, as one line of JSON carrying the request's `id` back: the
/// program's own where it knows the request, else the core's, as [`serve`] answers each request it
/// does not answer together with others. The WebAssembly component (engine/wasip2) answers each of
/// its requests through it.
pub async fn answer<P: Program>(program: &mut P, line: &str) -> String {
    respond(program, line, &read(line)).await
}

/// The request a line holds, or, for a line that holds none, an error the program knows no
/// request by, which the core answers.
fn read(line: &str) -> Value {
    match serde_json::from_str(line) {
        Ok(request) => request,
        Err(e) => json!({ "status": "error", "message": format!("not a request: {e}") }),
    }
}

/// [`answer`], for the request already read from `line`.
async fn respond<P: Program>(program: &mut P, line: &str, request: &Value) -> String {
    let answer = match program.serve(request).await {
        Some(answer) => answer,
        None => serde_json::from_str(&core_answer(program, request, line)).unwrap_or_else(|e| json!({ "status": "error", "message": e.to_string() })),
    };
    identified(answer, request)
}

/// The answer as its line, carrying the request's `id` back.
fn identified(mut answer: Value, request: &Value) -> String {
    if let (Some(answer), Some(id)) = (answer.as_object_mut(), request.get("id")) {
        answer.insert("id".into(), id.clone());
    }
    answer.to_string()
}

/// The core's answer to a request, a `ping`'s with the fingerprint that names the program's
/// analyses ([`Program::fingerprint`]) beside the engine's.
fn core_answer<P: Program>(program: &P, request: &Value, line: &str) -> String {
    let answer = program.call(line);
    if request["op"] != "ping" {
        return answer;
    }
    match serde_json::from_str::<Value>(&answer) {
        Ok(mut ping) if ping["status"] == "ok" => {
            ping["cache"] = json!(program.fingerprint());
            ping.to_string()
        }
        _ => answer,
    }
}

/// A URL parameter's value, percent-decoded.
#[cfg(any(feature = "postgres", feature = "mysql", feature = "sqlserver"))]
pub(crate) fn decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match (bytes[i], bytes.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(std::str::from_utf8(h).ok()?, 16).ok())) {
            (b'%', Some(b)) => {
                out.push(b);
                i += 3;
            }
            (b'+', _) => {
                out.push(b' ');
                i += 1;
            }
            (b, _) => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use serde_json::{json, Value};

    /// The hash that names each analysis in `reylo/.cache/` covers every file of the crate but its
    /// tests, which shape none: one left out would let an analysis the edited code shapes otherwise
    /// keep the name of one it shaped before.
    #[test]
    fn the_cache_fingerprint_hashes_every_source_of_the_crate() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let build = std::fs::read_to_string(root.join("build.rs")).unwrap();
        let list = build.split("emit(\"REYLO_ENGINE_NATIVE_HASH\", &[").nth(1).and_then(|rest| rest.split(']').next()).expect("build.rs hashes the crate's sources");
        let hashed: Vec<&str> = list.split(',').map(|entry| entry.trim().trim_matches('"')).filter(|entry| !entry.is_empty()).collect();
        for entry in std::fs::read_dir(root).unwrap().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') || name == "Cargo.toml" || name == "tests" {
                continue;
            }
            assert!(hashed.contains(&name.as_str()), "{name} is not in the cache fingerprint");
        }
    }

    /// A program that answers each request with what it was asked, and keeps how: alone (`serve`),
    /// or together with others (`serve_runs`, where `together` is set).
    #[derive(Default)]
    struct Kept {
        together: bool,
        asked: Vec<Vec<String>>,
    }

    impl super::Program for Kept {
        fn call(&self, _: &str) -> String {
            json!({ "status": "error", "message": "the core's" }).to_string()
        }
        async fn serve(&mut self, request: &Value) -> Option<Value> {
            super::Op::of(request)?;
            self.asked.push(vec![request["sql"].as_str().unwrap_or_default().to_string()]);
            Some(json!({ "status": "ok", "sql": request["sql"] }))
        }
        fn fingerprint(&self) -> String {
            String::new()
        }
        async fn serve_runs(&mut self, requests: &[Value]) -> Option<Vec<Value>> {
            if !self.together {
                return None;
            }
            self.asked.push(requests.iter().map(|r| r["sql"].as_str().unwrap_or_default().to_string()).collect());
            Some(requests.iter().map(|r| json!({ "status": "ok", "sql": r["sql"] })).collect())
        }
    }

    /// Input that arrives in these pieces, each read on its own, as from a pipe a host writes to.
    struct Pieces(std::collections::VecDeque<Vec<u8>>);

    impl tokio::io::AsyncRead for Pieces {
        fn poll_read(mut self: std::pin::Pin<&mut Self>, _: &mut std::task::Context<'_>, buf: &mut tokio::io::ReadBuf<'_>) -> std::task::Poll<std::io::Result<()>> {
            if let Some(mut piece) = self.0.pop_front() {
                let n = piece.len().min(buf.remaining());
                buf.put_slice(&piece[..n]);
                if n < piece.len() {
                    self.0.push_front(piece.split_off(n));
                }
            }
            std::task::Poll::Ready(Ok(()))
        }
    }

    /// The program's answer lines to `pieces`, and how it was asked for them.
    fn served(together: bool, pieces: &[&[u8]]) -> (Vec<Value>, Vec<Vec<String>>) {
        let mut program = Kept { together, ..Kept::default() };
        let mut out = Vec::new();
        let input = Pieces(pieces.iter().map(|p| p.to_vec()).collect());
        tokio::runtime::Builder::new_current_thread().build().unwrap().block_on(super::answer_lines(&mut program, input, &mut out));
        let lines = String::from_utf8(out).unwrap().lines().map(|line| serde_json::from_str(line).unwrap()).collect();
        (lines, program.asked)
    }

    fn run(id: u64, conn: Value, sql: &str) -> String {
        format!("{}\n", json!({ "op": "run", "conn": conn, "sql": sql, "id": id }))
    }

    /// `run`s of one connection read in full together are answered together, up to a window's
    /// bound, and nothing else is: another connection, another request, a `run` that asks for no
    /// plan, a line that holds no request, or one not all read yet stops the window, and is
    /// answered after it. Each line is answered once, in its order, with its `id`.
    #[test]
    fn runs_read_in_full_together_are_answered_together_and_every_line_once_in_order() {
        let mut input = String::new();
        for id in 0..10 {
            input += &run(id, json!(1), &format!("a{id}"));
        }
        input += &run(10, json!(2), "b");
        input += &run(11, json!(2), "c");
        input += &format!("{}\n", json!({ "op": "schema", "conn": 2, "id": 12 }));
        input += &run(13, json!(2), "d");
        input += &format!("{}\n", json!({ "op": "run", "conn": 2, "sql": "e", "scans": false, "id": 14 }));
        input += &run(15, json!("2"), "f");
        input += &run(16, json!("2"), "g");
        input += "not a request\n";
        input += &run(17, json!(2), "h");
        input += &format!("{}\n", json!({ "op": "run", "conn": 2.0, "sql": "i", "id": 18 }));
        let (lines, asked) = served(true, &[input.as_bytes()]);
        let expected: Vec<Vec<&str>> = vec![vec!["a0", "a1", "a2", "a3", "a4", "a5", "a6", "a7"], vec!["a8", "a9"], vec!["b", "c"], vec![""], vec!["d"], vec!["e"], vec!["f", "g"], vec!["h"], vec!["i"]];
        assert_eq!(asked, expected);
        assert_eq!(lines.len(), 20);
        let ids: Vec<Value> = lines.iter().map(|l| l["id"].clone()).collect();
        let mut want: Vec<Value> = (0..=12).map(|id| json!(id)).collect();
        want.extend([json!(13), json!(14), json!(15), json!(16), Value::Null, json!(17), json!(18)]);
        assert_eq!(ids, want);
        // A line that holds no request is the core's to answer, after those before it.
        assert_eq!(lines[17]["message"], "the core's");

        // A line still on its way stops the window, and is read as it arrives.
        let (first, second) = (run(1, json!(1), "x"), run(2, json!(1), "y"));
        let (lines, asked) = served(true, &[first.as_bytes(), &second.as_bytes()[..10], &second.as_bytes()[10..]]);
        assert_eq!(asked, [vec!["x"], vec!["y"]]);
        assert_eq!(lines.iter().map(|l| l["id"].clone()).collect::<Vec<_>>(), [json!(1), json!(2)]);
        // `\r\n` ends a line as `\n` does.
        let (lines, asked) = served(true, &[format!("{first}{second}").replace('\n', "\r\n").as_bytes()]);
        assert_eq!((asked, lines.len()), (vec![vec!["x".to_string(), "y".to_string()]], 2));
    }

    /// A program that answers each `run` alone gets each alone, with the same answers in the same
    /// order as one that answers them together.
    #[test]
    fn a_program_that_answers_in_turn_gets_each_request_alone() {
        let input: String = (0..3).map(|id| run(id, json!(1), &format!("s{id}"))).collect();
        let (alone, asked) = served(false, &[input.as_bytes()]);
        assert_eq!(asked, [vec!["s0"], vec!["s1"], vec!["s2"]]);
        assert_eq!(alone, served(true, &[input.as_bytes()]).0);
    }

    /// A program that answers each request in turn has each answer written as soon as it is
    /// answered, before the next request it read with it is served.
    #[test]
    fn each_answer_of_a_program_that_answers_in_turn_is_written_before_the_next_is_served() {
        use std::{cell::RefCell, rc::Rc};
        struct Shared(Rc<RefCell<Vec<u8>>>);
        impl tokio::io::AsyncWrite for Shared {
            fn poll_write(self: std::pin::Pin<&mut Self>, _: &mut std::task::Context<'_>, buf: &[u8]) -> std::task::Poll<std::io::Result<usize>> {
                self.0.borrow_mut().extend_from_slice(buf);
                std::task::Poll::Ready(Ok(buf.len()))
            }
            fn poll_flush(self: std::pin::Pin<&mut Self>, _: &mut std::task::Context<'_>) -> std::task::Poll<std::io::Result<()>> {
                std::task::Poll::Ready(Ok(()))
            }
            fn poll_shutdown(self: std::pin::Pin<&mut Self>, _: &mut std::task::Context<'_>) -> std::task::Poll<std::io::Result<()>> {
                std::task::Poll::Ready(Ok(()))
            }
        }
        // How many answers were written when each request was served.
        struct Turn(Rc<RefCell<Vec<u8>>>, Vec<usize>);
        impl super::Program for Turn {
            fn call(&self, _: &str) -> String {
                String::new()
            }
            async fn serve(&mut self, _: &Value) -> Option<Value> {
                self.1.push(self.0.borrow().iter().filter(|&&b| b == b'\n').count());
                Some(json!({ "status": "ok" }))
            }
            fn fingerprint(&self) -> String {
                String::new()
            }
            async fn serve_runs(&mut self, _: &[Value]) -> Option<Vec<Value>> {
                None
            }
        }
        let out = Rc::new(RefCell::new(Vec::new()));
        let mut program = Turn(out.clone(), Vec::new());
        let input: String = (0..3).map(|id| run(id, json!(1), "s")).collect();
        tokio::runtime::Builder::new_current_thread().build().unwrap().block_on(super::answer_lines(&mut program, Pieces([input.into_bytes()].into()), Shared(out)));
        assert_eq!(program.1, [0, 1, 2]);
    }

    /// A line that is not UTF-8 ends the program's input, as it always has: the lines before it,
    /// read ahead with it, are answered first.
    #[test]
    fn a_line_that_is_not_utf8_ends_the_input_after_the_lines_before_it() {
        let mut input = format!("{}{}", run(1, json!(1), "x"), run(2, json!(1), "y")).into_bytes();
        input.extend_from_slice(b"\xff\n");
        input.extend_from_slice(run(3, json!(1), "z").as_bytes());
        let (lines, asked) = served(true, &[&input]);
        assert_eq!(asked, [vec!["x", "y"]]);
        assert_eq!(lines.len(), 2);
    }

    #[test]
    fn a_schema_is_the_digest_of_its_rows() {
        let a = super::Schema::of(&[vec![serde_json::json!("x")]], None);
        assert_eq!(a.fingerprint.len(), 16);
        assert_eq!(a, super::Schema::of(&[vec![serde_json::json!("x")]], None));
        assert_ne!(a.fingerprint, super::Schema::of(&[vec![serde_json::json!("y")]], None).fingerprint);
    }
}
